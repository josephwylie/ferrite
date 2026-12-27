//! A send keeps the whole draft until its admission is known. The Composer
//! hands over a `SentDraft`; the Engine says `Delivered`, `Held` for a
//! Session still starting, `Refused`, or (over a Server link that went
//! quiet) `Unconfirmed`, or the window says `NotSent` of one it held through
//! a restart that did not go through (ADR 0054). Only `Delivered` lets the
//! draft go: a `Refused`, `Unconfirmed` or `NotSent` one goes back to the
//! Composer at once, and a `Held` one
//! waits under its Thread for the prompt to come back if the Session never
//! starts. It belongs to the Thread, not to the Pane that sent it, so
//! switching or closing the Pane does not lose it.
//!
//! The window never waits for the admission (ADR 0041). A sent draft is
//! on its way in `Sends` until the Server answers; a Thread's drafts
//! go one at a time, in the order sent, so each is sent or queued by what
//! the Thread is doing once the one before it is settled. A prompt sent
//! again (`send_again`) goes the same way, with no draft to settle: what
//! follows it hears where it went.
//!
//! None overtakes one before it that no agent got: when one comes back,
//! those behind it come back too, in that order. Escape and Stop, pressed
//! before the Server says it took one, take back that one, if the Server has
//! not sent it yet, and all behind it (`stop`). Behind a running turn both
//! mean "stop, then do these", there as here, and take none back.
//!
//! A draft can go while its files upload. It stands in the chat meanwhile
//! (`Sends::landing`), asked of nobody, and what is sent after it waits
//! behind it. Once its files land it is asked, once; an upload that fails
//! hands it back to the Composer with that file to retry.

mod command_enter;
mod landed;

use super::*;
use command_enter::{Does, Stands};
use landed::{Landed, Shown};
use ferrite_core::prompt_queue::{Admission, FollowUp};
use ferrite_core::draft_content::DraftContent;
use ferrite_core::ThreadKey;
use ferrite_pane::composer::SentDraft;
use ferrite_core::replies::Reply;
use super::model_picker::Tuning;
use super::returns::queued_to_take_back;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How much of a prompt names it in a notice.
const NAMED_CHARS: usize = 48;

/// What the chat calls a draft that waits for files to land, apart from the
/// ids of the Thread's queue.
const LANDING: &str = "landing-";

/// Every Thread's prompts from ↵ until the Thread takes them: those on
/// their way, oldest first (the first is asked of the Server, the rest
/// wait for its answer), and the drafts its Engine holds for a Session
/// still starting, oldest first, kept whole until the Session takes the
/// prompt or hands it back.
#[derive(Default)]
pub(crate) struct Sends {
    on_the_way: HashMap<ThreadKey, VecDeque<Outgoing>>,
    /// Names the next draft shown while its files land.
    next_landing: u64,
    held: HashMap<ThreadKey, Vec<Held>>,
    /// What the last ⌘⏎ went on to.
    landed: Option<Landed>,
}

struct Held {
    draft: SentDraft,
    /// The Thread has been seen holding the prompt, so its absence from the
    /// queue means the Session took it.
    listed: bool,
    /// No Server holds the prompt, so the draft is all that is left of it.
    /// Only then does the window give it back by itself: a prompt a Server
    /// took comes back from the Server alone (`take_handed_back`).
    lost: bool,
}

struct Outgoing {
    /// The prompt as sent: a draft's, trimmed.
    text: String,
    /// What it does if the Thread's turn runs when it is asked.
    follow_up: FollowUp,
    from: Origin,
    /// Its id in the chat, when it waits there for files to land: its own,
    /// or those of a draft ahead of it.
    shown: Option<Rc<str>>,
    asked: Asked,
}

/// Whether the Server was asked to take a prompt: it is no longer the
/// window's to give back then.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    No,
    /// To start a turn with it.
    ToSend,
    /// To steer the running turn with it, or queue it behind that.
    ToQueue,
}

impl Outgoing {
    /// Its files are still on their way: it can be asked of nobody yet.
    fn landing(&self) -> bool {
        matches!(&self.from, Origin::Composer { draft, .. } if draft.landing())
    }
}

/// Where a prompt on its way came from, and so what its answer settles.
enum Origin {
    /// The Composer's ↵: the draft is kept until the Thread takes it.
    Composer { draft: SentDraft, cited: Vec<Reply> },
    /// A prompt sent again: what follows hears where it went.
    Replay(Replayed),
}

/// What follows a prompt sent again: where it went, or why it did not.
type Replayed = Box<dyn FnOnce(&mut CockpitView, Result<Handoff, String>, &mut Context<CockpitView>)>;

impl Sends {
    /// `outgoing` joins `thread`'s prompts on their way. Whether it is the
    /// first, to be asked of the Server now.
    fn send(&mut self, thread: ThreadKey, mut outgoing: Outgoing) -> bool {
        let waiting = self.on_the_way.entry(thread).or_default();
        if outgoing.landing() || waiting.iter().any(Outgoing::landing) {
            self.next_landing += 1;
            outgoing.shown = Some(format!("{LANDING}{}", self.next_landing).into());
        }
        waiting.push_back(outgoing);
        waiting.len() == 1
    }

    /// `thread`'s oldest prompt on its way, to ask, unless its files are
    /// still landing. With none left, the Thread has none on its way.
    fn next(&mut self, thread: ThreadKey) -> Option<(String, FollowUp)> {
        let Some(next) = self.on_the_way.get(&thread).and_then(VecDeque::front) else {
            self.on_the_way.remove(&thread);
            return None;
        };
        (!next.landing()).then(|| (next.text.clone(), next.follow_up))
    }

    /// The Server was asked for `thread`'s oldest prompt on its way.
    fn ask(&mut self, thread: ThreadKey, asked: Asked) {
        if let Some(next) = self.on_the_way.get_mut(&thread).and_then(VecDeque::front_mut) {
            next.asked = asked;
        }
    }

    /// Take `thread`'s prompts on their way that no Server was asked for.
    fn take_unasked(&mut self, thread: ThreadKey) -> Vec<Outgoing> {
        let Some(waiting) = self.on_the_way.get_mut(&thread) else {
            return Vec::new();
        };
        let asked = waiting.iter().take_while(|outgoing| outgoing.asked != Asked::No).count();
        waiting.split_off(asked).into()
    }

    /// Whether `thread`'s oldest prompt on its way is to start a turn.
    fn starts_a_turn(&self, thread: ThreadKey) -> bool {
        self.on_the_way.get(&thread).and_then(VecDeque::front).is_some_and(|next| next.asked == Asked::ToSend)
    }

    /// `thread`'s drafts that wait for files to land, as its chat shows
    /// them. The first can no longer be taken back once it is asked.
    pub(super) fn landing(&self, thread: ThreadKey) -> Vec<ferrite_pane::transcript::Unread> {
        let Some(waiting) = self.on_the_way.get(&thread) else {
            return Vec::new();
        };
        waiting
            .iter()
            .enumerate()
            .filter_map(|(at, outgoing)| {
                let text = match &outgoing.from {
                    Origin::Composer { draft, .. } => draft.shown(),
                    Origin::Replay(_) => outgoing.text.clone(),
                };
                Some(ferrite_pane::transcript::Unread {
                    id: outgoing.shown.clone()?,
                    text: text.trim().into(),
                    steer: false,
                    takes_back: self.can_take_back(thread, at),
                    sends_now: false,
                    uploading: outgoing.landing(),
                })
            })
            .collect()
    }

    /// Whether `thread`'s prompt `at` is a draft not asked of the Server.
    fn can_take_back(&self, thread: ThreadKey, at: usize) -> bool {
        self.on_the_way.get(&thread).and_then(|waiting| waiting.get(at)).is_some_and(|outgoing| {
            matches!(outgoing.from, Origin::Composer { .. }) && outgoing.asked == Asked::No
        })
    }

    /// Take back `thread`'s draft `at`.
    fn take_landing(&mut self, thread: ThreadKey, at: usize) -> Option<SentDraft> {
        if !self.can_take_back(thread, at) {
            return None;
        }
        match self.on_the_way.get_mut(&thread)?.remove(at)?.from {
            Origin::Composer { draft, .. } => Some(draft),
            Origin::Replay(_) => None,
        }
    }

    /// Where the draft is whose file `path` upload `attempt` carries.
    fn uploading(&self, path: &Path, attempt: u64) -> Option<(ThreadKey, usize)> {
        self.on_the_way.iter().find_map(|(&thread, waiting)| {
            let at = waiting.iter().position(|outgoing| {
                matches!(&outgoing.from, Origin::Composer { draft, .. } if draft.uploading_file(path, attempt))
            })?;
            Some((thread, at))
        })
    }

    /// The upload of a file of `thread`'s draft `at` ended. Whether the
    /// draft can still go.
    fn finish_upload(
        &mut self,
        (thread, at): (ThreadKey, usize),
        path: &Path,
        attempt: u64,
        result: Result<PathBuf, String>,
    ) -> bool {
        let Some(outgoing) = self.on_the_way.get_mut(&thread).and_then(|waiting| waiting.get_mut(at)) else {
            return false;
        };
        let Origin::Composer { draft, .. } = &mut outgoing.from else {
            return false;
        };
        let goes = draft.finish_upload(path, attempt, result);
        outgoing.text = draft.prompt().trim().to_string();
        goes
    }

    /// Every draft no Server has answered for, and every one that came back
    /// with no Pane to show it: each Thread's oldest first.
    pub(super) fn unsettled(&self) -> impl Iterator<Item = (ThreadKey, &SentDraft)> {
        let back = self.held.iter().flat_map(|(&thread, held)| {
            held.iter().filter(|held| held.lost).map(move |held| (thread, &held.draft))
        });
        back.chain(self.on_the_way.iter().flat_map(|(&thread, waiting)| {
            waiting.iter().filter_map(move |outgoing| match &outgoing.from {
                Origin::Composer { draft, .. } => Some((thread, draft)),
                Origin::Replay(_) => None,
            })
        }))
    }

    /// The window let go of `gone`: what it had for their Threads is their
    /// drafts' again (`Drafts::draft_unsettled`).
    pub(super) fn let_go(&mut self, gone: &[ferrite_core::MachineId]) {
        self.on_the_way.retain(|thread, _| !gone.contains(&thread.machine()));
        self.held.retain(|thread, _| !gone.contains(&thread.machine()));
    }

    /// `thread`'s oldest prompt on its way, answered.
    fn answered(&mut self, thread: ThreadKey) -> Option<Outgoing> {
        self.on_the_way.get_mut(&thread).and_then(VecDeque::pop_front)
    }

    /// Keep `held` under `thread`, after the drafts it holds already.
    fn hold(&mut self, thread: ThreadKey, held: Held) {
        self.held.entry(thread).or_default().push(held);
    }

    /// The draft `thread` held, when `prompt` is that prompt handed back by
    /// a Session that never started.
    fn take_held(&mut self, thread: ThreadKey, prompt: &str) -> Option<SentDraft> {
        let held = self.held.get_mut(&thread)?;
        let at = held
            .iter()
            .position(|held| held.draft.prompt().trim() == prompt.trim())?;
        let held = held.remove(at).draft;
        if self.held.get(&thread).is_some_and(Vec::is_empty) {
            self.held.remove(&thread);
        }
        Some(held)
    }

    /// Follow each held draft with its prompt: one the Session took is let
    /// go, one still waiting or handed back and not yet collected is kept,
    /// and so is one whose Thread closed under it, until the Thread is open
    /// again and says. A deleted Thread's go. `asked`: the Threads whose
    /// handed-back prompt is on its way here.
    pub(super) fn settle_held(&mut self, cockpit: &Cockpit, asked: &HashSet<ThreadKey>) {
        self.held.retain(|&thread, held| {
            let Some(view) = cockpit.thread(thread) else {
                if cockpit.peek(thread).is_err() {
                    return false;
                }
                let lost = !cockpit.gives_back(thread.machine());
                for held in held {
                    held.listed = true;
                    held.lost |= lost;
                }
                return true;
            };
            let waiting = view.queue();
            let handed_back = view.recovered().is_some() || asked.contains(&thread);
            held.retain_mut(|held| {
                let here = waiting
                    .iter()
                    .any(|queued| queued.text.trim() == held.draft.prompt().trim());
                held.listed |= here;
                here || handed_back || !held.listed || held.lost
            });
            !held.is_empty()
        });
    }

    /// The drafts of `thread` that no Server holds.
    pub(super) fn take_lost(&mut self, thread: ThreadKey) -> Vec<SentDraft> {
        let Some(held) = self.held.get_mut(&thread) else {
            return Vec::new();
        };
        let (lost, kept) = std::mem::take(held).into_iter().partition(|held| held.lost);
        *held = kept;
        if held.is_empty() {
            self.held.remove(&thread);
        }
        lost.into_iter().map(|held: Held| held.draft).collect()
    }

    /// How many of `thread`'s prompts are on their way.
    #[cfg(test)]
    pub(crate) fn on_the_way(&self, thread: ThreadKey) -> usize {
        self.on_the_way.get(&thread).map_or(0, VecDeque::len)
    }

    /// How many drafts `thread` holds.
    #[cfg(test)]
    pub(crate) fn held(&self, thread: ThreadKey) -> usize {
        self.held.get(&thread).map_or(0, Vec::len)
    }
}

/// What the Server said of a draft on its way: sent as a turn, or into
/// the Thread's queue (`Delivered` when the queue took it).
enum Answered {
    Sent(Admission),
    Queued(Admission),
}

impl Answered {
    /// Whether the Thread has the prompt, and so what follows it may go.
    fn taken(&self) -> bool {
        let (Self::Sent(admission) | Self::Queued(admission)) = self;
        matches!(admission, Admission::Delivered | Admission::Held)
    }
}

/// A send's answer as an admission: a link that went before it answered
/// leaves the prompt unconfirmed.
pub(super) fn admission(answer: std::io::Result<Admission>) -> Admission {
    answer.unwrap_or_else(|error| Admission::Unconfirmed(error.to_string()))
}

impl CockpitView {
    /// The Composer's draft goes to `thread`: now, or once the drafts sent
    /// before it are settled.
    pub(super) fn send_draft(
        &mut self,
        thread: ThreadKey,
        draft: SentDraft,
        text: String,
        follow_up: FollowUp,
        cited: Vec<Reply>,
        cx: &mut Context<Self>,
    ) {
        let landing = draft.landing();
        let from = Origin::Composer { draft, cited };
        self.send_in_turn(thread, Outgoing { text, follow_up, from, shown: None, asked: Asked::No }, cx);
        if landing {
            self.keep_draft(PaneIdentity::Thread(thread), cx);
            self.save_drafts(cx);
        }
        if let Some(index) = self.pane_sending(thread, cx).filter(|_| landing) {
            self.scroll_transcript_to_bottom(index, cx);
        }
    }

    /// Upload `attempt` of `path` ended for a draft already sent: ask for
    /// the draft once all its files are in, or hand it back to retry the
    /// one that failed.
    pub(super) fn sent_upload_ended(
        &mut self,
        path: &Path,
        attempt: u64,
        result: Result<PathBuf, String>,
        cx: &mut Context<Self>,
    ) {
        let Some((thread, at)) = self.sends.uploading(path, attempt) else {
            return;
        };
        if !self.sends.finish_upload((thread, at), path, attempt, result) {
            self.return_landing(thread, at, cx);
        } else if at == 0 {
            self.ask_next_send(thread, cx);
        }
        cx.notify();
    }

    /// Whether a sent draft still waits on upload `attempt` of `path`.
    pub(super) fn sent_upload_wanted(&self, path: &Path, attempt: u64) -> bool {
        self.sends.uploading(path, attempt).is_some()
    }

    /// `thread`'s draft `at`, not asked of its Server yet, back into the
    /// Composer; the next one goes.
    fn return_landing(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        if let Some(draft) = self.sends.take_landing(thread, at) {
            self.return_send(thread, draft, cx);
            self.follow_landing(thread, at, cx);
        }
    }

    /// `thread`'s draft `at` is off its way: with the first gone, ask for
    /// the one behind it.
    fn follow_landing(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        if at == 0 {
            self.ask_next_send(thread, cx);
        }
    }

    /// `act` on the draft `id` when it is one that waits for files to land.
    /// Whether `id` named one.
    pub(super) fn act_on_landing(
        &mut self,
        thread: ThreadKey,
        id: &str,
        act: ferrite_pane::cell::QueuedAct,
        cx: &mut Context<Self>,
    ) -> bool {
        use ferrite_pane::cell::QueuedAct;
        if !id.starts_with(LANDING) {
            return false;
        }
        let at = self
            .sends
            .on_the_way
            .get(&thread)
            .and_then(|waiting| waiting.iter().position(|outgoing| outgoing.shown.as_deref() == Some(id)));
        match (act, at) {
            (QueuedAct::Edit, Some(at)) => self.return_landing(thread, at, cx),
            (QueuedAct::Remove, Some(at)) => {
                if self.sends.take_landing(thread, at).is_some() {
                    self.save_drafts(cx);
                    self.follow_landing(thread, at, cx);
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }

    /// Send `prompt` to Pane `index`'s Thread again, queued behind a
    /// running turn. Nothing follows it: a prompt the Thread refuses is
    /// not said.
    pub(super) fn send_again(
        &mut self,
        index: usize,
        thread: ThreadKey,
        prompt: String,
        cx: &mut Context<Self>,
    ) {
        self.send_again_then(index, thread, prompt, |_, _, _| {}, cx);
    }

    /// `send_again`, and `then` hears where the prompt went, or why it
    /// did not, once the Server answers.
    pub(super) fn send_again_then(
        &mut self,
        index: usize,
        thread: ThreadKey,
        prompt: String,
        then: impl FnOnce(&mut Self, Result<Handoff, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.focus_pane(index, cx);
        let outgoing = Outgoing {
            text: prompt,
            follow_up: self.prefs.settings.follow_up,
            from: Origin::Replay(Box::new(then)),
            shown: None,
            asked: Asked::No,
        };
        self.send_in_turn(thread, outgoing, cx);
    }

    /// `outgoing` goes to `thread`: now, or once the prompts sent before it
    /// are settled.
    fn send_in_turn(&mut self, thread: ThreadKey, outgoing: Outgoing, cx: &mut Context<Self>) {
        if self.sends.send(thread, outgoing) {
            self.ask_next_send(thread, cx);
        }
    }

    /// Ask the Server to take `thread`'s oldest draft on its way: steered
    /// into or queued behind a running turn, else sent.
    fn ask_next_send(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some((text, follow_up)) = self.sends.next(thread) else {
            return;
        };
        if self
            .cockpit
            .read(cx)
            .thread(thread)
            .is_some_and(|open| open.needs_queue())
        {
            self.sends.ask(thread, Asked::ToQueue);
            let queued = self.cockpit.update(cx, |cockpit, _| cockpit.follow_up(thread, text, follow_up));
            self.when_answered(
                queued,
                move |view, queued, cx| view.sent(thread, Answered::Queued(admission(queued)), cx),
                cx,
            );
        } else {
            self.sends.ask(thread, Asked::ToSend);
            let sent = self.cockpit.update(cx, |cockpit, _| cockpit.send(thread, text));
            self.when_answered(
                sent,
                move |view, sent, cx| view.sent(thread, Answered::Sent(admission(sent)), cx),
                cx,
            );
        }
    }

    /// The Server answered for `thread`'s oldest prompt on its way: settle
    /// it, and ask for the next.
    fn sent(&mut self, thread: ThreadKey, answered: Answered, cx: &mut Context<Self>) {
        let Some(Outgoing { from, follow_up, .. }) = self.sends.answered(thread) else {
            return;
        };
        let taken = answered.taken();
        match from {
            Origin::Composer { draft, cited } => {
                self.sent_draft(thread, draft, cited, follow_up, answered, cx)
            },
            Origin::Replay(then) => {
                let handoff = self.replayed(thread, answered, cx);
                then(self, handoff, cx);
            }
        }
        if !taken {
            self.return_unasked(thread, cx);
        }
        // A copy on disk of what the Server has now would come back as unsent.
        if self.keep_unsettled(cx) {
            self.save_drafts(cx);
        }
        self.ask_next_send(thread, cx);
    }

    /// Stop `thread`'s turn, or the prompt that is to start one.
    pub(super) fn stop(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.cockpit.update(cx, |cockpit, _| cockpit.interrupt(thread));
        if self.sends.starts_a_turn(thread) {
            self.return_unasked(thread, cx);
            self.save_drafts(cx);
        }
    }

    /// The prompts of `thread` no Server was asked for go to no agent: each
    /// draft is the Composer's again, in the order sent, and what follows a
    /// prompt sent again hears that it was not.
    fn return_unasked(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        for Outgoing { from, .. } in self.sends.take_unasked(thread) {
            match from {
                Origin::Composer { draft, .. } => self.return_send(thread, draft, cx),
                Origin::Replay(then) => then(self, Err("The prompt before it was not sent.".into()), cx),
            }
        }
    }

    /// Settle the Composer's `draft` against its answer, and follow an
    /// admitted prompt.
    fn sent_draft(
        &mut self,
        thread: ThreadKey,
        draft: SentDraft,
        cited: Vec<Reply>,
        follow_up: FollowUp,
        answered: Answered,
        cx: &mut Context<Self>,
    ) {
        let admitted = match answered {
            Answered::Queued(Admission::Delivered | Admission::Held) => {
                self.hold_queued(thread, draft);
                let in_chat = self
                    .cockpit
                    .read(cx)
                    .thread(thread)
                    .is_some_and(|open| open.follow_up(follow_up).is_steer());
                if let Some(index) = self.pane_sending(thread, cx).filter(|_| in_chat) {
                    self.scroll_transcript_to_bottom(index, cx);
                }
                true
            }
            Answered::Queued(admission) => self.settle_send(thread, draft, admission, cx),
            Answered::Sent(admission) => {
                let admitted = self.settle_send(thread, draft, admission, cx);
                if let Some(index) = self.pane_sending(thread, cx).filter(|_| admitted) {
                    self.scroll_transcript_to_new_prompt(index, cx);
                }
                admitted
            }
        };
        if admitted {
            self.keep_cited_sources(thread, &cited, cx);
        }
        self.facts.acted(self.cockpit.read(cx), thread);
        // A first prompt names an untitled Thread.
        self.facts.renamed(self.cockpit.read(cx), thread);
        self.refresh_names(cx);
        cx.notify();
    }

    /// Where a prompt sent again went, by its answer, or why it did not.
    fn replayed(
        &mut self,
        thread: ThreadKey,
        answered: Answered,
        cx: &mut Context<Self>,
    ) -> Result<Handoff, String> {
        let handoff = match answered {
            Answered::Queued(Admission::Delivered | Admission::Held)
            | Answered::Sent(Admission::Held) => Ok(Handoff::Queued),
            Answered::Queued(Admission::Refused(_)) => {
                Err("The agent's queue did not take it.".into())
            }
            Answered::Sent(Admission::Delivered) => {
                if let Some(index) = self.pane_sending(thread, cx) {
                    self.scroll_transcript_to_new_prompt(index, cx);
                }
                Ok(Handoff::Sent)
            }
            Answered::Sent(Admission::Refused(why)) => Err(why),
            Answered::Sent(Admission::Unconfirmed(why))
            | Answered::Queued(Admission::Unconfirmed(why)) => Err(format!(
                "It may or may not have been sent ({why}). Check the transcript before retrying."
            )),
            Answered::Sent(Admission::NotSent(why)) | Answered::Queued(Admission::NotSent(why)) => {
                Err(format!("It was not sent ({why})."))
            }
        };
        self.facts.acted(self.cockpit.read(cx), thread);
        cx.notify();
        handoff
    }

    /// The Pane whose Composer sends to `thread`, while one shows it.
    fn pane_sending(&self, thread: ThreadKey, cx: &gpui::App) -> Option<usize> {
        self.panes
            .iter()
            .position(|pane| pane.read(cx).is_main() && pane.thread() == Some(thread))
    }

    /// A draft `thread` did not take goes back to its Composer, ahead of
    /// newer typing: now while a Pane shows the Thread, else when one does.
    fn return_send(&mut self, thread: ThreadKey, draft: SentDraft, cx: &mut Context<Self>) {
        match self.pane_sending(thread, cx) {
            Some(index) => self.put_back_send(index, draft, cx),
            None => self.sends.hold(thread, Held {
                draft,
                listed: false,
                lost: true,
            }),
        }
    }

    /// Settle `draft` against what became of its send. Whether the prompt
    /// is on its way (the caller then follows it: scroll, title).
    pub(super) fn settle_send(
        &mut self,
        thread: ThreadKey,
        draft: SentDraft,
        admission: Admission,
        cx: &mut Context<Self>,
    ) -> bool {
        match admission {
            Admission::Delivered => true,
            Admission::Held => {
                let listed = self.cockpit.read(cx).thread(thread).is_some_and(|view| {
                    view.queue()
                        .iter()
                        .any(|queued| queued.text.trim() == draft.prompt().trim())
                });
                self.sends.hold(thread, Held {
                    draft,
                    listed,
                    lost: false,
                });
                true
            }
            Admission::Refused(_) => {
                self.return_send(thread, draft, cx);
                false
            }
            Admission::Unconfirmed(reason) => {
                let named = named(draft.line());
                self.cockpit.update(cx, |cockpit, _| cockpit.say(
                    thread,
                    format!(
                        "\"{named}\" may or may not have been sent ({reason}). It is back in the composer: check the transcript before sending it again."
                    ),
                ));
                self.return_send(thread, draft, cx);
                false
            }
            Admission::NotSent(reason) => {
                let named = named(draft.line());
                self.cockpit.update(cx, |cockpit, _| {
                    cockpit.say(thread, format!("\"{named}\" was not sent ({reason}). It is back in the composer."))
                });
                self.return_send(thread, draft, cx);
                false
            }
        }
    }

    /// `draft` back into Pane `index`'s Composer, ahead of newer typing.
    pub(super) fn put_back_send(
        &mut self,
        index: usize,
        draft: SentDraft,
        cx: &mut Context<Self>,
    ) {
        self.panes[index]
            .composer(cx)
            .update(cx, |composer, cx| composer.restore(draft, cx));
        cx.notify();
    }

    /// Keep `draft` under `thread` while its prompt waits in the Thread's
    /// queue, so taking the prompt back to edit gives the draft back whole.
    pub(super) fn hold_queued(&mut self, thread: ThreadKey, draft: SentDraft) {
        self.sends.hold(thread, Held {
            draft,
            listed: true,
            lost: false,
        });
    }

    /// `prompt`, handed back to edit, as typed parts: the draft it was sent
    /// from while this window still holds it, else its text split into
    /// parts.
    pub(super) fn recovered_content(&mut self, thread: ThreadKey, prompt: String) -> DraftContent {
        match self.sends.take_held(thread, &prompt) {
            Some(draft) => draft.content().clone(),
            None => DraftContent::from_prompt(prompt),
        }
    }


}

fn named(prompt: &str) -> String {
    let prompt = prompt.trim();
    match prompt.char_indices().nth(NAMED_CHARS) {
        Some((end, _)) => format!("{}…", &prompt[..end]),
        None => prompt.to_string(),
    }
}

gpui::actions!(
    cockpit,
    [
        /// ⌘⏎: what it does is the Composer's to say (`command_enter`).
        CommandEnter
    ]
);

impl CockpitView {
    pub(super) fn command_enter(&mut self, _: &CommandEnter, window: &mut Window, cx: &mut Context<Self>) {
        let follow_up = self.prefs.settings.follow_up;
        if self.thread_covered(cx) {
            self.submit_as(follow_up, window, cx);
            return;
        }
        match self.composer_stands(window, cx).does() {
            Does::AllowOnce => self.answer_chorded(Answer::Allow, window, cx),
            Does::SendNextStep => {
                if let Some(transcript) = self.panes[self.focused(cx)].read(cx).transcript() {
                    transcript.update(cx, |transcript, cx| transcript.press_first_step(cx));
                }
            }
            Does::SendTheOtherWay => {
                self.submit_as(follow_up.other(), window, cx);
            }
            Does::SendAndOpenNext => {
                // Read first: the send moves this Thread in the list.
                let next = self.thread_to_answer_next(cx);
                if let (true, Some(next)) = (self.submit_as(follow_up, window, cx), next) {
                    self.switch_thread(window, cx, |view, _, cx| view.focus_thread(next, cx));
                    self.land(cx);
                }
            }
            Does::StartAndDraftAnother => {
                let index = self.focused(cx);
                let binding = self.panes[index].read(cx).draft().map(|draft| draft.binding.clone());
                if let (true, Some(binding)) = (self.submit_as(follow_up, window, cx), binding) {
                    self.open_draft_like(binding, cx);
                    self.land(cx);
                }
            }
            Does::Send => {
                self.submit_as(follow_up, window, cx);
            }
        }
    }

    /// The request and the step are answered from where they are drawn: the
    /// keyboard elsewhere in the window reaches neither.
    fn composer_stands(&self, window: &Window, cx: &gpui::App) -> Stands {
        let focus = window.context_stack();
        let within = |name: &str| focus.iter().any(|context| context.contains(name));
        let cockpit = self.cockpit.read(cx);
        let thread = self.focused_thread(cx).and_then(|thread| cockpit.thread(thread));
        if within("Decision") {
            Stands::Decision
        } else if within(ferrite_ui::keymap::NEXT_STEPS) && within("ComposerEmpty") {
            Stands::NextStep
        } else if let Some(thread) = thread {
            match thread.needs_queue() {
                true => Stands::Running,
                // A side chat is beside its Thread: a question there goes on
                // to no other.
                false if self.in_side_chat(cx) => Stands::Elsewhere,
                false => Stands::Idle,
            }
        } else if self.panes.get(self.focused(cx)).is_some_and(|pane| pane.identity.draft().is_some()) {
            Stands::Draft
        } else {
            Stands::Elsewhere
        }
    }
}

impl CockpitView {
    /// What a key now sends or answers.
    fn shown_to_answer(&self, cx: &gpui::App) -> Option<Shown> {
        let pane = self.panes.get(self.focused(cx))?;
        Some(Shown {
            pane: pane.identity,
            request: self.shown_request(pane, cx).map(|request| request.handle),
            words: !pane.read(cx).composer.read(cx).is_empty(),
        })
    }

    /// ⌘⏎ went on to the Pane now shown.
    fn land(&mut self, cx: &gpui::App) {
        self.sends.landed = self.shown_to_answer(cx).map(Landed::on);
    }

    /// A frame draws what the last ⌘⏎ went on to.
    pub(super) fn see_landed(&mut self, cx: &gpui::App) {
        let shown = self.shown_to_answer(cx);
        let landed = self.sends.landed.take().and_then(|landed| landed.follow(shown));
        self.sends.landed = landed.map(|landed| landed.drawn(cx.background_executor().now()));
    }

    /// Whether the key now pressed may not send or answer what is shown: it
    /// is a key held down, or the operator cannot have seen it yet
    /// (`landed`).
    pub(super) fn unread(&mut self, window: &Window, cx: &gpui::App) -> bool {
        let shown = self.shown_to_answer(cx);
        self.sends.landed = self.sends.landed.take().and_then(|landed| landed.follow(shown));
        let now = cx.background_executor().now();
        window.key_is_held() || self.sends.landed.as_ref().is_some_and(|landed| landed.unread(now))
    }

    /// Every key that sends or answers stops at the window's root while what
    /// it would act on is `unread`. A digit answers too, and types then
    /// instead (`pick_or_type`).
    pub(super) fn hold_unread<E: InteractiveElement>(mut root: E, cx: &mut Context<Self>) -> E {
        macro_rules! hold {
            ($($action:ty),+ $(,)?) => {$(
                root = root.capture_action(cx.listener(|view, _: &$action, window, cx| {
                    if view.unread(window, cx) {
                        cx.stop_propagation();
                    }
                }));
            )+};
        }
        hold!(
            Submit,
            CommandEnter,
            ferrite_pane::composer::SendNextStep,
            ferrite_pane::decision::Confirm,
            ferrite_pane::decision::Dismiss,
            Allow,
            AllowOnce,
            Always,
            AlwaysAllow,
            Deny,
            DenyOnce,
        );
        root
    }
}

impl CockpitView {
    pub(super) fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_as(self.prefs.settings.follow_up, window, cx);
    }

    /// ⏎, with what a message does if a turn runs. Whether a message left
    /// the Composer.
    pub(super) fn submit_as(&mut self, follow_up: FollowUp, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.panes.get(self.focused(cx)).map(|pane| pane.read(cx).composer.clone()).is_some_and(|line| line.update(cx, |line, cx| line.holds_send(window, cx))) {
            return false;
        }
        // The card's ↵ is its confirm — but in a machine's folder browser,
        // once it is moved, it adds the folder it shows.
        if let Some(card) = self.project_card(cx) {
            let typed = card.update(cx, |card, cx| card.take_remote_path(window, cx));
            if let Some(path) = typed {
                self.adopt_editor_directory(path, cx);
                return false;
            }
            if card.read(cx).ready() {
                self.confirm_project_editor(cx);
            }
            return false;
        }
        if let Some(sheet) = self.placement_sheet(cx) {
            sheet.update(cx, |sheet, cx| sheet.confirm(cx));
            return false;
        }
        if self.nav_view.read(cx).snooze_line().is_some() {
            self.nav_view.update(cx, |nav, cx| nav.finish_snooze(true, cx));
            return false;
        }
        if self.rename.is_open() {
            self.finish_rename(true, cx);
            return false;
        }
        // The control in focus over the Thread has it instead.
        if self.thread_covered(cx) {
            cx.propagate();
            return false;
        }
        // A draft's ↵ (#29): on a band chip it opens that chip's popover;
        // on the prompt line it is the first send — the bootstrap — or a
        // typed-out `/import`.
        if let Some(band_focus) = self
            .panes
            .get(self.focused(cx))
            .and_then(|pane| pane.read(cx).draft())
            .map(|draft| draft.band_focus)
        {
            match band_focus {
                Some(chip) => self.open_band_menu(chip, cx),
                None if self.typed_import(window, cx) => {}
                None => return self.bootstrap_draft(self.focused(cx), cx),
            }
            return false;
        }
        let Some(thread) = self.focused_thread(cx) else {
            return false;
        };
        if !self.panes[self.focused(cx)].read(cx).is_main() {
            return false;
        }
        // ↵ on an empty line sends a pending question whose every question
        // is answered (digits toggled a multi-select; ↵ sends it).
        let pane = Entity::clone(&self.panes[self.focused(cx)]);
        if pane.read(cx).composer.read(cx).is_empty() && self.send_ready_question(&pane, cx) {
            return false;
        }
        if self.typed_import(window, cx) {
            return false;
        }
        let composer = self.panes[self.focused(cx)].read(cx).composer.clone();
        if !self.admit_files(self.focused(cx), cx) {
            return false;
        }
        let draft = composer.update(cx, |composer, cx| composer.take_draft(cx));
        let text = draft.prompt().trim().to_string();
        let cited = draft.content().replies.clone();
        // `/effort max` and `/model sonnet` typed out are Ferrite's own
        // acts, the same as the pickers: the chip stays truthful, Codex
        // (which has no such command) gets them too, and a level or model
        // Ferrite does not know goes to the provider as text.
        if let Some(handled) = self.typed_tuning(thread, &text, cx) {
            match handled {
                Tuning::Effort(effort) => self.pick_effort(thread, effort, cx),
                Tuning::Model(model) => self.pick_provider(
                    thread,
                    ProviderChoice {
                        provider: self
                            .cockpit
                            .read(cx)
                            .thread(thread)
                            .map(|open| open.provider())
                            .unwrap_or(self.prefs.settings.default_provider),
                        model,
                    },
                    cx,
                ),
            }
            return false;
        }
        if text.is_empty() {
            // Enter on an empty line takes a held prompt back to edit it.
            self.take_back_held(thread, cx);
            return false;
        }
        // Typing does not wait for the agent; sending does.
        self.send_draft(thread, draft, text, follow_up, cited, cx);
        cx.notify();
        true
    }

    /// Backspace on an EMPTY Composer line clears the held prompt — the
    /// `⌫ unqueue` the queued row advertises. With text on the line the
    /// Composer consumes the key first and this never runs.
    pub(super) fn unqueue_from_backspace(
        &mut self,
        _: &ferrite_pane::composer::Backspace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // ⌫ in the palette's line edits the query, never the queue.
        if self.floats.palette.is_some()
            || self.panes.get(self.focused(cx)).is_none_or(|pane| !pane.read(cx).is_main())
        {
            return;
        }
        let Some(thread) = self.focused_thread(cx) else {
            return;
        };
        if !self.panes[self.focused(cx)].read(cx).composer.read(cx).is_empty() {
            return;
        }
        let Some(id) = self
            .cockpit
            .read(cx)
            .thread(thread)
            .and_then(|open| queued_to_take_back(&open))
        else {
            return;
        };
        self.cockpit.update(cx, |cockpit, _| cockpit.remove_queued_item(thread, &id, false));
        cx.notify();
    }

    pub(super) fn interrupt(&mut self, _: &Interrupt, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_popup(cx) {
            return;
        }
        if let Some(transcript) = self.panes.get(self.focused(cx)).and_then(|pane| pane.read(cx).transcript()) {
            if transcript.update(cx, |transcript, cx| transcript.dismiss_offer(cx)) {
                return;
            }
        }
        if self.leave_control(window, cx) {
            return;
        }
        if self.diff_holds_focus(window, cx) {
            self.leave_panel(window, cx);
            return;
        }
        if let Some(connections) = self
            .connections(cx)
            .filter(|connections| connections.read(cx).editing())
        {
            connections.update(cx, |connections, cx| connections.cancel(cx));
            return;
        }
        // The setup sheet's esc closes it; a copy it shows carries on.
        if let Some(sheet) = self.placement_sheet(cx) {
            sheet.update(cx, |sheet, cx| sheet.dismiss(cx));
            return;
        }
        if self.hide_sheet(cx) {
            return;
        }
        if self.nav_view.read(cx).snooze_line().is_some() {
            self.nav_view.update(cx, |nav, cx| nav.finish_snooze(false, cx));
            return;
        }
        if self.rename.is_open() {
            self.finish_rename(false, cx);
            return;
        }
        match self.keyed(cx) {
            Some(keyed) => self.interrupt_thread(keyed, window, cx),
            None => cx.propagate(),
        }
    }

    /// Escape, with nothing else for it to close.
    fn interrupt_thread(&mut self, _: Keyed, window: &mut Window, cx: &mut Context<Self>) {
        if !self.cancel_focused_draft_start(cx) {
            cx.notify();
            return;
        }
        // On a draft, escape returns to the prompt (#29): the band's tab
        // focus clears. (An open band menu holds the ComposerMenu keys, so
        // escape there dismisses through `menu_dismiss` instead.)
        if self.update_focused_draft(cx, |draft| draft.band_focus = None).is_some() {
            cx.notify();
            return;
        }
        // Escape stops what the Pane shows: on Main its turn while one runs
        // (T3's Stop, which ends the Thread's PR watches with it), never the
        // Subagents and background work it started, and nothing at rest;
        // on a Subagent that Subagent alone — and once it has nothing to
        // stop, it goes back to its parent.
        if let Some(thread) = self
            .focused_thread(cx)
            .filter(|thread| !self.machine_lost(thread.machine(), cx))
        {
            let selected = self.panes[self.focused(cx)].read(cx).selected.clone();
            match &selected {
                ferrite_core::activity::Subject::Main => {
                    if self.cockpit.read(cx).thread(thread).is_some_and(|open| turn_running(&open)) {
                        self.stop(thread, cx);
                    }
                }
                ferrite_core::activity::Subject::Subagent(key) => {
                    if !self.stop_subagent(thread, key, cx) {
                        let parent = self
                            .agent_lineage(thread, &selected, cx)
                            .pop()
                            .unwrap_or(ferrite_core::activity::Subject::Main);
                        self.select_subject(thread, parent, window, cx);
                    }
                }
            }
            self.facts.acted(self.cockpit.read(cx), thread);
        }
        cx.notify();
    }

    /// Tab walks a draft's band (#29), or a Thread Pane's rendered tool
    /// disclosures before returning to the Composer.
    /// Tab on an empty Composer that is showing a predicted follow-up puts
    /// that text in the line — editable, unsent. Nothing reaches the provider
    /// without a second, deliberate ↵: ghost text is a guess, and a guess is
    /// not consent to start a turn.
    ///
    /// The condition is `followup::suggest` itself, the same call the idle
    /// line renders from, so the key and the ghost text can never disagree
    /// about whether there is something to accept.
    pub(super) fn accept_suggestion(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.sheet_up(cx)
            || self.rename.is_open()
            || self.nav_view.read(cx).snooze_line().is_some()
            || self.composer_menu.read(cx).is_open()
        {
            return false;
        }
        let Some(thread) = self.focused_thread(cx) else {
            return false;
        };
        let Some(open) = self.cockpit.read(cx).thread(thread) else {
            return false;
        };
        let offered = followup::suggest(
            open.pending().is_some(),
            Some(open.transcript()),
            open.suggestion(),
        );
        let Some(text) = offered.acceptable().map(str::to_string) else {
            return false;
        };
        let Some(composer) = self
            .panes
            .get(self.focused(cx))
            .map(|pane| pane.read(cx).composer.clone())
        else {
            return false;
        };
        // Only Tab from the empty input accepts its suggestion. Tab from a
        // transcript action or attachment continues that control's focus walk.
        if !composer.focus_handle(cx).is_focused(window) || !composer.read(cx).is_empty() {
            return false;
        }
        composer.update(cx, |composer, cx| composer.set(text, cx));
        cx.notify();
        true
    }

    /// A typed-out `/import` (the slash menu muted) opens the import
    /// picker, as its menu row does, rather than going to the provider as
    /// text.
    pub(super) fn typed_import(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.panes.get(self.focused(cx)) else {
            return false;
        };
        let (identity, composer) = (pane.identity, pane.read(cx).composer.clone());
        if composer.read(cx).prompt().trim() != "/import" {
            return false;
        }
        let into = match identity {
            PaneIdentity::Draft(_) => Some(identity),
            PaneIdentity::Thread(_) => {
                composer.update(cx, |composer, cx| composer.take(cx));
                self.import_target(cx)
            }
        };
        self.open_import_palette(into, window, cx);
        true
    }
}

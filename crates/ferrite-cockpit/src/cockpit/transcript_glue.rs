//! The cockpit's side of a transcript: what `sync_transcript` hands each
//! retained `TranscriptView` besides its blocks (its tail row,
//! the call a pending Decision gates, the checkout its paths resolve
//! against, the subagents its calls started), and the commands that act on the transcript the operator is
//! reading — copy and resend the prompt in view, scroll to a target, open a
//! path in a reader.
//!
//! Copy and resend are commands here as well as the bubble's own actions
//! (the palette and the keymap call them), acting on the latest prompt.

use std::path::PathBuf;
use std::sync::Arc;

use ferrite_client::cockpit::ThreadView;
use ferrite_core::activity::{AgentStatus, Drawn, Look};
use ferrite_core::search::{Reply, Request};
use ferrite_core::transcript::{Block, BlockId, Row};
use ferrite_core::ThreadKey;
use ferrite_pane::pane::{AgentClock, AgentFace, AgentFaces, AgentRun};
use ferrite_pane::transcript::{FindQuestion, More, ScrollTarget, TranscriptEvent, TranscriptTail};
use gpui::{App, ClipboardItem, Context, ListOffset, ListState, SharedString, Window};

use super::*;
use ferrite_core::activity::{Subject, ToolTiming};

/// Where a prompt sent again went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handoff {
    /// On the wire: the agent's turn began.
    Sent,
    /// Behind a running turn, or held for a Session still starting.
    Queued,
}

/// Whether a sent prompt's Edit can be asked of `open` now
/// (`TranscriptPresentation::rewind`): not drawn when its agent cannot rewind,
/// disabled with the reason while a turn runs, prompts wait, a request
/// waits for an answer, or the agent is changing — the cut never races
/// them. Core refuses the same, in the same words.
pub(super) fn rewind_gate(
    open: &ferrite_client::cockpit::ThreadView<'_>,
) -> Option<Result<(), SharedString>> {
    if !open.supports_control(ferrite_core::ControlKind::Rewind) {
        return None;
    }
    let why = if open.busy() {
        Some("a turn is running; stop it first")
    } else if !open.queue().is_empty() {
        Some("prompts are queued; send or take them back first")
    } else if open.pending().is_some() {
        Some("a request waits for an answer")
    } else if open.tuning() {
        Some("its agent is changing; try again in a moment")
    } else {
        None
    };
    Some(why.map_or(Ok(()), |why| Err(why.into())))
}

/// The messages on their way to `open`'s agent, as its chat shows them.
pub(super) fn unread(
    open: &ferrite_client::cockpit::ThreadView<'_>,
) -> Vec<ferrite_pane::transcript::Unread> {
    use ferrite_core::prompt_queue::Delivery;
    let running = turn_running(open);
    open.unread()
        .map(|item| ferrite_pane::transcript::Unread {
            id: item.id.as_str().into(),
            text: item.text.as_str().into(),
            steer: running && item.delivery != Delivery::Holding,
            takes_back: pane::queued_takes_back(item),
            // Codex's, by stopping its turn; the others are due next already.
            sends_now: running && item.delivery == Delivery::Steering,
            uploading: false,
        })
        .collect()
}

/// How each subagent stands, by the call that started it, for that call's
/// row (`pane::render_agent`, T3's statuses): running while it starts or
/// works, waiting on the operator, failed, stopped, or done; what it does
/// (its latest progress summary) while it runs or waits; once it has ended,
/// its last words as its result. Every Subject's transcript reads the same
/// faces: a subagent's own agent calls open its children.
pub(super) fn agent_faces(open: &ferrite_client::cockpit::ThreadView<'_>) -> AgentFaces {
    let activity = open.activity();
    let timing = |subject: &_, call: &_| open.timing(subject, call);
    let mut faces = AgentFaces::default();
    for (call, agent) in activity.invocations() {
        let run = agent_run(agent);
        let live = matches!(run, AgentRun::Running | AgentRun::Waiting);
        let transcript = agent.transcript();
        let summary = live
            .then(|| {
                let detail = transcript.progress().detail.trim();
                (!detail.is_empty()).then(|| detail.to_owned())
            })
            .flatten();
        let said = || activity.subject(&agent.subject())?.last_words();
        let result = (!live).then(said).flatten();
        let clock = agent_clock(timing, agent, &call);
        faces.insert(
            call,
            AgentFace {
                run,
                summary,
                result,
                clock,
                on: None,
            },
        );
    }
    faces
}

fn agent_run(agent: ferrite_core::activity::AgentView<'_>) -> AgentRun {
    match agent.status() {
        AgentStatus::Failed | AgentStatus::NotFound => AgentRun::Failed,
        AgentStatus::Waiting if agent.running() => AgentRun::Waiting,
        _ if agent.running() => AgentRun::Running,
        AgentStatus::Interrupted => AgentRun::Stopped,
        _ => AgentRun::Done,
    }
}

/// How long an agent has run, as its card row and its Lineage row both read
/// it: since its turn began while it runs, else its own stored run, else the
/// time `call` (the one that started it) took, as `timing` has it.
pub(super) fn agent_clock(
    timing: impl Fn(&Subject, &str) -> Option<ToolTiming>,
    agent: ferrite_core::activity::AgentView<'_>,
    call: &str,
) -> Option<AgentClock> {
    let live = matches!(agent_run(agent), AgentRun::Running | AgentRun::Waiting);
    match agent.transcript().turn_started() {
        Some(at) if live => Some(AgentClock::Since(at)),
        _ => agent.ran().map(settled_clock),
    }
    .or_else(|| match timing(agent.info().parent.as_ref()?, call)? {
        // No run of its own was observed: a background launch's clock runs on
        // to its handback, which reports the agent's own duration.
        ToolTiming::Done(took) => Some(AgentClock::Took(took)),
        ToolTiming::Running(_) => None,
    })
}

/// Every row `pane` draws of `open`.
pub(super) fn drawn_rows<'a>(pane: &PaneView, open: &ThreadView<'a>) -> Vec<&'a Block> {
    open.drawn(&pane.selected).map_or(Vec::new(), |drawn| drawn.rows().collect())
}

/// The pages a Pane draws of `drawn`, from the row `first` on. One it draws
/// already, of `held`, is the same `Arc`, so that its rows stand as they are.
fn pages_of(drawn: &Drawn, first: Option<BlockId>, held: &[Arc<[Block]>]) -> Vec<Arc<[Block]>> {
    let cut = |rows: &[Block]| first.map_or(0, |first| rows.partition_point(|row| row.id < first));
    let same = |rows: &[Block]| {
        let mut held = held.iter().filter(|page| page.len() == rows.len());
        // From the end: what streams is there.
        held.find(|page| page.iter().rev().eq(rows.iter().rev())).cloned()
    };
    let page = |rows: &[Block]| same(rows).unwrap_or_else(|| rows.into());
    let older = drawn.older.iter().map(|rows| match cut(rows) {
        0 => Arc::clone(rows),
        from => page(&rows[from..]),
    });
    let newest = drawn.newest.iter().map(|rows| page(&rows[cut(rows)..]));
    older.chain(newest).filter(|page| !page.is_empty()).collect()
}

/// A finished run's clock: placed on the wall clock when its end was
/// stamped, else (an older log's `7:31 pm`) only how long it took.
fn settled_clock(ran: ferrite_core::activity::AgentRan) -> AgentClock {
    ran.ended
        .and_then(|to| Some(AgentClock::Ran { from: to.checked_sub(ran.took)?, to }))
        .unwrap_or(AgentClock::Took(ran.took))
}

/// What the failure strip says of a failed turn: the provider's reason,
/// its first line (the strip is one line), in the operator's words where
/// Ferrite wrote it — a Session that closed mid-turn says so plainly.
fn failure_words(message: &str) -> SharedString {
    use ferrite_core::transcript::TurnEnd;
    if message == TurnEnd::UNFINISHED {
        return "The session ended before this turn finished".into();
    }
    match message.lines().map(str::trim).find(|line| !line.is_empty()) {
        Some(line) => line.to_owned().into(),
        None => "This turn failed".into(),
    }
}

impl CockpitView {
    /// The latest prompt the operator sent `thread`, wherever in its history
    /// that stands. A wake is the Server's.
    pub(super) fn latest_sent(&self, thread: ThreadKey, cx: &App) -> Option<BlockId> {
        let rows = self.cockpit.read(cx).thread(thread)?.rows(&Subject::Main);
        rows.iter().rev().find(|row| row.is_prompt() && !row.is_wake()).map(Row::id)
    }

    /// `thread`'s latest prompt a rewind can name.
    pub(super) fn last_prompt(&self, thread: ThreadKey, cx: &App) -> Option<BlockId> {
        let rows = self.cockpit.read(cx).thread(thread)?.rows(&Subject::Main);
        rows.iter().rev().find(|row| row.prompt_id().is_some()).map(Row::id)
    }

    /// The row after a transcript's last (`tail_row`). What the operator
    /// answers in it (a Decision's cards, a Retry) keeps where it is drawn
    /// in the Pane's geometry for the kit's toasts to stand clear of
    /// (`toast_home`): the row clears it as it draws, before its cards
    /// draw; with no row, nothing is kept.
    pub(super) fn transcript_tail(&self, index: usize, cx: &Context<Self>) -> Option<TranscriptTail> {
        use ferrite_pane::pane::PaneGeometry;
        let geometry = self.panes.get(index)?.read(cx).geometry.clone();
        let Some(tail) = self.tail_row(index, cx).filter(|_| self.draws_end(index, cx)) else {
            geometry.set(PaneGeometry { answers: Default::default(), ..geometry.get() });
            return None;
        };
        let row = tail.render;
        Some(TranscriptTail {
            key: tail.key,
            render: std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                use gpui::prelude::*;
                let geometry = geometry.clone();
                let cleared = ferrite_ui::components::on_bounds(gpui::div(), move |_, _, _| {
                    geometry.set(PaneGeometry { answers: Default::default(), ..geometry.get() })
                });
                gpui::div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .child(cleared)
                    .child(row(window, cx))
                    .into_any_element()
            }),
        })
    }

    /// Whether Pane `index` draws the last row there is: what comes after it
    /// stands nowhere else.
    fn draws_end(&self, index: usize, cx: &App) -> bool {
        let pane = self.panes[index].read(cx);
        let open = pane.thread().and_then(|thread| self.cockpit.read(cx).thread(thread));
        open.and_then(|open| open.drawn(&pane.selected)).is_none_or(|drawn| drawn.ends)
    }

    /// The row after a transcript's last: the pending Decision, as its
    /// card is built for the tail (`CockpitView::decision_tail`, the
    /// Decision card's owner), else the failure strip or the
    /// background-work line, under the line that says a Delegate waits on
    /// the operator (T3's `ThreadNow`: the line that needs you first).
    fn tail_row(&self, index: usize, cx: &Context<Self>) -> Option<TranscriptTail> {
        if let Some(decision) = self.panes.get(index).and_then(|pane| self.decision_tail(pane, cx)) {
            return Some(decision);
        }
        let below = self
            .failure_tail(index, cx.weak_entity(), cx)
            .or_else(|| self.background_work_tail(index, cx));
        match (self.delegate_waiting_tail(index, cx), below) {
            (Some(above), Some(below)) => Some(TranscriptTail {
                key: above.key ^ below.key.rotate_left(1),
                render: std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                    use gpui::prelude::*;
                    gpui::div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .child((above.render)(window, cx))
                        .child((below.render)(window, cx))
                        .into_any_element()
                }),
            }),
            (above, below) => above.or(below),
        }
    }

    /// The failure strip (SPEC §5.9 item 4) under Main's transcript when the
    /// Thread's last turn failed: why (`failure_words`; a Session that
    /// closed mid-turn tips its words with the reason it closed), and
    /// `Retry`, which re-sends the failed turn's prompt
    /// (`retry_failed_turn`), a closed Session starting again as any send
    /// starts it. A turn that failed for its CLI not being signed in on
    /// another Machine offers that sign-in beside it (`sign_in_cli`).
    fn failure_tail(&self, index: usize, owner: gpui::WeakEntity<Self>, cx: &App) -> Option<TranscriptTail> {
        use ferrite_core::transcript::Status;
        let pane = self.panes.get(index)?;
        if !pane.read(cx).is_main() {
            return None;
        }
        let thread = pane.thread()?;
        let open = self.cockpit.read(cx).thread(thread)?;
        let turn = open.turn();
        let Some(ferrite_core::TurnOutcome::Error(message)) = &turn.outcome else {
            return None;
        };
        if turn.status == Status::Streaming {
            return None;
        }
        let words = failure_words(message);
        let rows = open.rows(&Subject::Main);
        let end = rows.iter().rposition(|row| row.ends_turn());
        let why = end
            .filter(|_| message == ferrite_core::transcript::TurnEnd::UNFINISHED)
            .and_then(|end| rows.get(end + 1)?.notice())
            .map(|reason| SharedString::from(reason.to_owned()));
        let when = end
            .and_then(|end| rows[end].at())
            .and_then(ferrite_core::clock::parse_local)
            .map(|at| ferrite_core::clock::day_aware_label(at, ferrite_core::clock::now()));
        // What a wake asked is the Server's to send again.
        let last = rows.iter().rev().find(|row| row.is_prompt());
        let retries = last.is_some_and(|row| !row.is_wake());
        let machine = thread.machine();
        let provider = open.provider();
        let sign_in = (self.elsewhere(machine, cx) && ferrite_core::sign_in::signed_out(provider, message))
            .then(|| SharedString::from(format!("Sign in to {provider} on {}", self.place_of(machine, cx))));
        let key = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            ("failure", thread, words.as_ref(), why.as_deref(), sign_in.as_deref(), retries).hash(&mut hasher);
            hasher.finish()
        };
        let geometry = pane.read(cx).geometry.clone();
        Some(TranscriptTail {
            key,
            render: std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                use gpui::prelude::*;
                let strip = thread.thread().get();
                let sign_in = sign_in.clone().map(|label| {
                    let owner = owner.clone();
                    ferrite_pane::pane::strip_button("failure-sign-in", strip, label, cx).on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |view, cx| view.sign_in_cli(machine, provider, cx));
                    })
                });
                let retry = retries.then(|| {
                    let owner = owner.clone();
                    ferrite_pane::pane::strip_button("failure-retry", strip, "Retry", cx).on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |view, cx| view.retry_failed_turn(thread, cx));
                    })
                });
                let presses = {
                    let geometry = geometry.clone();
                    let presses = gpui::div()
                        .flex()
                        .flex_shrink_0()
                        .gap(gpui::px(ferrite_ui::theme::S4))
                        .children(sign_in)
                        .children(retry);
                    // The presses are what the operator answers here.
                    ferrite_ui::components::on_bounds(presses, move |at, _, _| {
                        let kept = geometry.get();
                        let answers = kept.answers.with_cards(at).with_buttons(at);
                        geometry.set(ferrite_pane::pane::PaneGeometry { answers, ..kept })
                    })
                    .into_any_element()
                };
                ferrite_pane::pane::failure_strip(strip, words.clone(), why.clone(), when.clone(), presses)
                    .into_any_element()
            }),
        })
    }

    /// `Retry` on the failure strip: send the failed turn's prompt again,
    /// attachments and all, through the one resend path.
    pub(crate) fn retry_failed_turn(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let failed = move |view: &Self, cx: &App| {
            let rows = view.cockpit.read(cx).thread(thread)?.rows(&Subject::Main);
            let last = rows.iter().rev().find(|row| row.is_prompt())?;
            (!last.is_wake()).then(|| last.id())
        };
        let Some(prompt) = failed(self, cx) else {
            return;
        };
        let retry = move |view: &mut Self, words, cx: &mut Context<Self>| {
            // Another prompt may have gone while this one was read.
            let still = failed(view, cx) == Some(prompt);
            if let Some(index) = view.pane_for(thread).filter(|_| still) {
                view.send_again(index, thread, words, cx);
            }
        };
        self.with_prompt(thread, prompt, "retry", retry, cx);
    }

    /// ⌘-click on a path target: the file in the Thread's preview, in the
    /// Panel (`open_preview`), at the link's line. The transcript's event
    /// carries no window, so the preview opens on the next turn of the
    /// loop, in the window that holds the cockpit.
    pub(super) fn open_preview_from(
        &mut self,
        index: usize,
        path: PathBuf,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let Some(identity) = self.panes.get(index).map(|pane| pane.identity) else {
            return;
        };
        let Some(window) = cx.active_window() else {
            return;
        };
        let cockpit = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = cockpit.update(cx, |view, cx| {
                    let Some(index) = view.index_of(identity) else {
                        return;
                    };
                    view.focus_pane(index, cx);
                    view.open_preview(path, line, window, cx);
                });
            });
        });
    }

    /// `act` on the prompt the operator is reading in Pane `index`: the latest
    /// drawn, else, under a longer turn, the latest there is. Whether there was
    /// one.
    fn with_reading_prompt(
        &mut self,
        index: usize,
        doing: &'static str,
        act: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane) = self.panes.get(index).map(|pane| pane.read(cx)) else {
            return false;
        };
        let (thread, main) = (pane.thread(), pane.is_main());
        let shown = pane.transcript().and_then(|transcript| transcript.read(cx).reading_prompt());
        if let Some(words) = shown {
            act(self, words, cx);
            return true;
        }
        let thread = thread.filter(|_| main);
        let latest = thread.and_then(|thread| Some((thread, self.latest_sent(thread, cx)?)));
        if let Some((thread, prompt)) = latest {
            self.with_prompt(thread, prompt, doing, act, cx);
        }
        latest.is_some()
    }

    /// Copy the prompt being read in Pane `index` (its words, without its
    /// attachments). Whether there was one.
    pub(crate) fn copy_reading_prompt(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let copy = |_: &mut Self, prompt, cx: &mut Context<Self>| {
            let (words, _) = ferrite_core::prompt_files::split(prompt);
            cx.write_to_clipboard(ClipboardItem::new_string(words));
        };
        self.with_reading_prompt(index, "copy", copy, cx)
    }

    /// Send the prompt being read in Pane `index` again, attachments and
    /// all — queued behind a running turn. Only a Thread's Main Subject
    /// takes prompts. Whether there was one to send.
    pub(crate) fn resend_reading_prompt(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        if !self.panes.get(index).is_some_and(|pane| pane.read(cx).is_main()) {
            return false;
        }
        let Some(thread) = self.panes[index].thread() else {
            return false;
        };
        let send = move |view: &mut Self, prompt, cx: &mut Context<Self>| {
            if let Some(index) = view.pane_for(thread) {
                view.send_again(index, thread, prompt, cx);
            }
        };
        self.with_reading_prompt(index, "resend", send, cx)
    }

    /// Take `thread` back to before the prompt Block `block`, its files
    /// too when `files`, its words back in the Composer: a prompt's Edit,
    /// and its Rewind menu's rows. A refusal is said in its Pane.
    pub(super) fn cut_at_prompt(
        &mut self,
        thread: ThreadKey,
        block: BlockId,
        files: bool,
        cx: &mut Context<Self>,
    ) {
        let prompt = self.cockpit.read(cx).thread(thread).and_then(|open| {
            let rows = open.rows(&Subject::Main);
            let row = rows.iter().find(|row| row.id() == block)?;
            row.prompt_id().map(str::to_owned)
        });
        let Some(prompt) = prompt else {
            return self.refuse(thread, "rewind", "its history no longer has that prompt", cx);
        };
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.rewind(thread, &prompt, files, true));
        self.when_answered(
            asked,
            move |view, asked, cx| {
                if let Err(why) = asked {
                    view.refuse(thread, "rewind", &why.to_string(), cx);
                }
                cx.notify();
            },
            cx,
        );
        cx.notify();
    }

    /// A new Thread holding all of `thread`'s conversation; it opens
    /// focused once the agent answers (`Engine::fork`). A refusal is said
    /// in `thread`.
    pub(super) fn fork_thread(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.fork(thread, None, None));
        self.when_answered(
            asked,
            move |view, asked, cx| {
                match asked {
                    Ok(()) => view.panel.side_chat.update(cx, |chat, _| chat.forget_fork(thread)),
                    Err(why) => view.refuse(thread, "fork", &why.to_string(), cx),
                }
                cx.notify();
            },
            cx,
        );
        cx.notify();
    }

    /// Scroll Pane `index`'s transcript to `target`: the top or a turn's
    /// band (a scene's views).
    #[cfg_attr(not(feature = "visual-reference"), allow(dead_code))]
    pub(crate) fn scroll_transcript(
        &mut self,
        index: usize,
        target: ScrollTarget,
        cx: &mut Context<Self>,
    ) {
        if let Some(transcript) = self.panes.get(index).and_then(|pane| pane.read(cx).transcript()) {
            transcript.update(cx, |transcript, cx| transcript.scroll_to(target, cx));
        }
    }
}

/// A read-only body the paging keys move: a scrolled document, or a list of
/// what Files shows: lines, a table's rows or pages.
pub(super) enum Reader {
    Document(ScrollHandle),
    List(ListState),
}

impl CockpitView {
    /// Compare a visible Subject's key every root render, and only then copy
    /// its bounded blocks and timings into its retained entity — with its
    /// tail row, the call a pending Decision gates, and the
    /// checkout its path targets resolve against (`transcript_glue`).
    pub(super) fn sync_transcript(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((thread, subject, namespace, focused, selection_scope, disclosure_revision)) =
            self.panes.get(index).and_then(|pane| {
                pane.thread().map(|thread| {
                    (
                        thread,
                        pane.read(cx).selected.clone(),
                        pane.read(cx).text_namespace(),
                        self.in_use(index, cx),
                        pane.read(cx).selection_scope,
                        pane.read(cx).disclosure_revision(),
                    )
                })
            })
        else {
            return;
        };
        // A transcript begins at the end, wherever one before it was read.
        if self.panes[index].read(cx).transcript().is_none() {
            self.cockpit.update(cx, |cockpit, _| cockpit.look(thread, &subject, Look::End));
        }
        let Some(open) = self.cockpit.read(cx).thread(thread) else {
            return;
        };
        if open.activity().subject(&subject).is_none() {
            return;
        }
        // What it drew stands until the rows it is to draw come.
        let waits = open.awaits(&subject) || open.drawn(&subject).is_none();
        if waits && self.panes[index].read(cx).transcript().is_some_and(|it| it.read(cx).draws_rows()) {
            return;
        }
        // What the root's own reads give, before the model is lent to the
        // transcript's update below.
        // A side chat shows none of the Thread's history its fork began
        // with, and what only the Thread's own Pane can act on is left out.
        let begins = self.side_chat_begins(thread, cx);
        let delegates = self.delegate_faces(thread, &drawn_rows(self.panes[index].read(cx), &open), cx);
        let parent = self.delegator_link(index, cx);
        let tail = self.transcript_tail(index, cx);
        let solo = self.on_plane(thread, cx);
        self.wake_for_background_clock(index, cx);
        let entity = self.panes[index]
            .update(cx, |pane, cx| pane.ensure_transcript(cx))
            .expect("thread Pane has a transcript entity");
        if self.panes[index].hear(entity.entity_id()) {
            cx.subscribe(&entity, Self::transcript_event).detach();
        }
        // One reading size for every transcript, on every board.
        let reading_size = self.prefs.settings.reading_size;
        let reduce_motion = cx.reduce_motion();
        let pane = &self.panes[index];
        // What the transcript's body takes of the Pane, should it build one:
        // read now, as the transcript's update below holds `cx`.
        let (disclosure, preview) = {
            let pane = pane.read(cx);
            (pane.transcript_disclosure_snapshot(), pane.preview.clone())
        };
        let held = entity.read(cx).pages();
        let selection = self.selection.clone();
        self.cockpit.update(cx, |model, cx| {
            let Some(open) = model.thread(thread) else {
                return;
            };
            let Some(subject_view) = open.activity().subject(&subject) else {
                return;
            };
            let drawn = open.drawn(&subject).unwrap_or_default();
            // Nothing of a side chat that was asked nothing is drawn.
            let nothing = begins == Some(None);
            let first = begins.flatten();
            let oldest = drawn.rows().next().map(|row| row.id);
            let begun = nothing || first.is_some_and(|first| oldest.is_some_and(|oldest| oldest <= first));
            let more = match open.history_unread() {
                Some(_) => More::Unread,
                None => More::Coming,
            };
            let above = (!drawn.starts && !waits && !begun).then_some(more);
            let below = (!drawn.ends && !waits && !nothing).then_some(more);
            let sent_above = oldest.filter(|_| begins.is_none()).and_then(|oldest| subject_view.sent_before(oldest));
            let sent_above = sent_above.map(str::to_owned);
            let revision = open.presentation_revision(&subject);
            let status = pane::transcript_status(subject_view.status(), subject_view.fresh());
            // The gated call hides while its Decision waits as the tail row.
            let pending_call = tail
                .as_ref()
                .and_then(|_| open.pending())
                .map(|decision| decision.tool_use_id.clone())
                .filter(|call| !call.is_empty());
            let workspace =
                ferrite_core::checkout::effective_cwd(open.session_project_root(), open.workspace())
                    .map(std::path::Path::to_path_buf);
            // While the turn runs, its header under its prompt and its live
            // row at the tail (`pane::working_tail`), over a Decision that
            // waits.
            let working = pane::working_tail(pane::WorkingFacts {
                transcript: subject_view.transcript(),
                thread: thread.thread(),
                starting: open
                    .starting()
                    .then(|| pane::Start::of(open.waiting(), open.provider(), open.model())),
                solo,
                focused,
                reduce_motion,
            });
            let mut agents = match begins {
                Some(_) => Default::default(),
                None => transcript_glue::agent_faces(&open),
            };
            for (call, face) in delegates {
                agents.insert(call, face);
            }
            let rewind = transcript_glue::rewind_gate(&open).filter(|_| begins.is_none());
            // A subagent's tab draws no Composer to quote into.
            let quotes = pane.read(cx).is_main();
            let unread = match quotes {
                true => transcript_glue::unread(&open).into_iter().chain(self.sends.landing(thread)).collect(),
                false => Vec::new(),
            };
            let queued = open.waiting_turns().count();
            let live = below.is_none();
            let presentation = ferrite_pane::transcript::TranscriptPresentation {
                thread: thread.thread(),
                selection_scope,
                disclosure_focus: pane.read(cx).tool_focus(),
                namespace,
                content_revision: revision,
                display_revision: disclosure_revision,
                focused,
                signal_status: Some(status),
                reading_size,
                working: working.filter(|_| live),
                unread: if live { unread } else { Vec::new() },
                tail,
                pending_call,
                workspace,
                solo,
                agents,
                rewind,
                quotes,
                reply_to: open.provider().to_string().into(),
                skills: open.commands().into(),
                cited: model
                    .saved(thread)
                    .and_then(|saved| self.cited_sources.of(&saved))
                    .map(std::borrow::Cow::Borrowed)
                    .unwrap_or_default(),
                above,
                below,
                newest: subject_view.transcript().blocks().last().map(|block| block.id),
                sent_above,
                parent,
                queued,
            };
            entity.update(cx, |view, cx| {
                view.reconcile(
                    presentation,
                    move || ferrite_pane::transcript::TranscriptBody {
                        pages: if nothing { Vec::new() } else { pages_of(&drawn, first, &held) },
                        preview,
                        expanded: disclosure.0,
                        target: disclosure.1,
                    },
                    selection,
                    cx,
                );
            });
        });
    }

    /// Whether `thread`'s Pane is the window's plane, on its black ground,
    /// rather than drawn by the Factory, which draws a Worker or a
    /// Coordinator on its own ground, or in the Panel, as a side chat is.
    pub(super) fn on_plane(&self, thread: ThreadKey, cx: &gpui::App) -> bool {
        self.factory_worker_drawn(cx) != Some(thread) && !self.panel.side_chat.read(cx).owns(thread)
    }

    pub(super) fn sync_visible_transcripts(&mut self, cx: &mut Context<Self>) {
        let mut shown = self.visible_indices(cx);
        // The Factory draws a Worker or its Coordinator the roster does not
        // show (its Task's Worker tab, the Coordinator surface).
        shown.extend(
            self.factory_worker_drawn(cx)
                .and_then(|thread| self.pane_for(thread))
                .filter(|index| !shown.contains(index)),
        );
        shown.extend(self.side_chat_pane(cx));
        shown.into_iter().for_each(|index| self.sync_transcript(index, cx));
    }

    /// PageUp, PageDown, Home or End on the focused Pane's transcript; the
    /// details card, holding the keyboard, takes them and leaves it be.
    pub(super) fn page_transcript(
        &mut self,
        _: Keyed,
        page: Page,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.details_hold_focus(window, cx) {
            return;
        }
        if let Some(reader) = self.reader(window, cx) {
            Self::scroll_reader(&reader, page);
            cx.notify();
            return;
        }
        if let Some(transcript) = self
            .panes
            .get(self.focused(cx))
            .and_then(|pane| pane.read(cx).transcript())
        {
            transcript.update(cx, |transcript, cx| transcript.page(page, cx));
        }
    }

    /// Move a read-only body by `page`, the way the transcript's own paging does.
    pub(super) fn scroll_reader(reader: &Reader, page: Page) {
        let scroll = match reader {
            Reader::List(list) => {
                let height = list.viewport_bounds().size.height;
                return match page {
                    Page::Top => list.scroll_to(ListOffset::default()),
                    Page::Bottom => list.scroll_to_end(),
                    Page::Up => list.scroll_by(-height),
                    Page::Down => list.scroll_by(height),
                };
            }
            Reader::Document(scroll) => scroll,
        };
        let max = scroll.max_offset().y;
        let step = scroll.bounds().size.height;
        let at = scroll.offset().y;
        let to = match page {
            Page::Top => px(0.),
            Page::Bottom => -max,
            Page::Up => (at + step).min(px(0.)),
            Page::Down => (at - step).max(-max),
        };
        scroll.set_offset(gpui::point(scroll.offset().x, to));
    }

    /// The read-only body the paging keys belong to: the open preview's
    /// document when it holds focus, else the Files tab the panel's keys
    /// are on. Everything else leaves them to the transcript.
    pub(super) fn reader(&self, window: &Window, cx: &gpui::App) -> Option<Reader> {
        let index = self.focused(cx);
        let pane = self.panes.get(index)?;
        if pane.read(cx).preview.focused(window, cx) && self.preview_shown(index, cx) {
            if let Some(scroll) = self.panel.file_surface.read(cx).reader_scroll(pane.identity) {
                return Some(Reader::Document(scroll));
            }
        }
        let thread = pane.thread()?;
        let on_panel = self.panel_control_focused(window, cx) || self.panel_keys_held(window, cx);
        if !on_panel || self.active_surface(thread) != Some(crate::cockpit::surfaces::SurfaceId::Files) {
            return None;
        }
        let files = self.tools.files.read(cx);
        files
            .prose_scroll(thread)
            .map(Reader::Document)
            .or_else(|| files.shown_list(thread, cx).map(Reader::List))
    }

    /// A send in Pane `index`: its prompt, once it arrives, scrolls to the
    /// top of the transcript (`TranscriptView::scroll_to_new_prompt`).
    pub(super) fn scroll_transcript_to_new_prompt(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(transcript) = self.panes[index].read(cx).transcript() {
            transcript.update(cx, |transcript, cx| transcript.scroll_to_new_prompt(cx));
        }
    }

    pub(super) fn scroll_transcript_to_bottom(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(transcript) = self.panes[index].read(cx).transcript() {
            transcript.update(cx, |transcript, cx| transcript.scroll_to_bottom(cx));
        }
    }

    /// The reader looks elsewhere in `subject` of Pane `index` now. A side
    /// chat has nothing before its first row.
    fn look(&mut self, index: usize, subject: &Subject, look: Look, cx: &mut Context<Self>) {
        let Some(thread) = self.panes[index].thread() else {
            return;
        };
        let look = match look {
            Look::To(row) => Look::To(self.side_chat_begins(thread, cx).flatten().map_or(row, |first| row.max(first))),
            look => look,
        };
        if self.cockpit.update(cx, |cockpit, _| cockpit.look(thread, subject, look)) {
            self.sync_transcript(index, cx);
        }
    }

    /// The find bar of `transcript`, Pane `index`'s of `subject`, asks
    /// `question` of a history not all of which is here.
    fn find_within(
        &mut self,
        index: usize,
        subject: Subject,
        transcript: Entity<ferrite_pane::transcript::TranscriptView>,
        question: FindQuestion,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.panes[index].thread() else {
            return;
        };
        let request = Request::Within { thread: thread.thread(), subject, needle: question.needle().clone() };
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.search(thread.machine(), request));
        self.when_answered(
            asked,
            move |view, answer, cx| {
                let told = match answer {
                    Ok(Reply::Within(mut told)) => {
                        if let Some(first) = view.side_chat_begins(thread, cx) {
                            told.rows.retain(|(row, _)| first.is_some_and(|first| *row >= first));
                        }
                        Some(told)
                    }
                    _ => None,
                };
                transcript.update(cx, |transcript, cx| transcript.found(&question, told, cx));
            },
            cx,
        );
    }

    /// The first row of the side chat whose fork `thread` is, once it was asked
    /// something. `None` for any other Thread.
    fn side_chat_begins(&self, thread: ThreadKey, cx: &App) -> Option<Option<BlockId>> {
        let began = self.panel.side_chat.read(cx).began(thread)?;
        let open = self.cockpit.read(cx).thread(thread)?;
        Some(began.first(&open.rows(&Subject::Main)))
    }

    pub(super) fn transcript_event(
        &mut self,
        entity: Entity<ferrite_pane::transcript::TranscriptView>,
        event: &ferrite_pane::transcript::TranscriptEvent,
        cx: &mut Context<Self>,
    ) {
        let Some((index, subject)) = self.panes.iter().enumerate().find_map(|(index, pane)| {
            let mut transcripts = pane.read(cx).transcripts.iter();
            let (subject, _) = transcripts.find(|(_, transcript)| **transcript == entity)?;
            Some((index, subject.clone()))
        }) else {
            return;
        };
        match event {
            TranscriptEvent::Look(look) => self.look(index, &subject, look.clone(), cx),
            TranscriptEvent::Find(question) => self.find_within(index, subject, entity, question.clone(), cx),
            TranscriptEvent::ReadAgain => {
                if let Some(thread) = self.panes[index].thread() {
                    self.cockpit.update(cx, |cockpit, _| cockpit.read_history_again(thread));
                    self.sync_transcript(index, cx);
                }
            }
            TranscriptEvent::MessageGone => {
                if let Some(thread) = self.panes[index].thread() {
                    let gone = "That message is no longer in this thread".into();
                    self.cockpit.update(cx, |cockpit, _| cockpit.say(thread, gone));
                }
            }
            TranscriptEvent::SourceGone(block) => {
                if let Some(thread) = self.panes[index].thread() {
                    let source = ferrite_core::replies::Source { thread: thread.thread(), block: *block };
                    self.panes[index].composer(cx).update(cx, |composer, cx| composer.source_missing(source, cx));
                }
            }
            TranscriptEvent::ToggleDisclosure(call) => {
                // A click just opens or closes the row; the keyboard ring is
                // Tab's alone, so a click never leaves one behind.
                self.focus_pane(index, cx);
                self.panes[index].update(cx, |pane, _| pane.clear_tool_target());
                self.panes[index].update(cx, |pane, _| pane.toggle_tool(call));
                cx.notify();
            }
            TranscriptEvent::HoldOpen(fold) => {
                self.panes[index].update(cx, |pane, _| pane.open_tool(fold));
                cx.notify();
            }
            TranscriptEvent::OpenReader { path, line } => {
                // ⌘-click on a path: the Thread's preview, in the Panel.
                let index = self.panel_owner_of(index, cx);
                self.focus_pane(index, cx);
                self.open_preview_from(index, path.clone(), *line, cx);
            }
            TranscriptEvent::OpenAgent(call) => {
                self.open_agent_from(index, call.clone(), cx);
            }
            TranscriptEvent::Edit(block) => {
                self.focus_pane(index, cx);
                if let Some(thread) = self.panes[index].thread() {
                    self.cut_at_prompt(thread, *block, false, cx);
                }
            }
            TranscriptEvent::Unread(id, act) => {
                if let Some(thread) = self.panes[index].thread() {
                    self.act_on_queued(index, thread, id, *act, cx);
                }
            }
            // The reply waits in the Pane's tray as a quote chip, naming its
            // source; the focus pump hands the Composer the keyboard.
            TranscriptEvent::Reply(reply, block, anchor) => {
                let mut reply = reply.clone();
                if let Some((thread, block)) = self.panes[index].thread().zip(*block) {
                    reply = reply.cited_from(ferrite_core::replies::Source { thread: thread.thread(), block });
                }
                self.focus_pane(index, cx);
                self.panes[index]
                    .composer(cx)
                    .update(cx, |composer, cx| composer.cite_with_comment(reply, anchor.clone(), cx));
                cx.notify();
            }
            TranscriptEvent::AskAside(reply) => {
                if let Some(thread) = self.panes[index].thread() {
                    self.ask_in_side_chat(thread, reply.clone(), cx);
                }
            }
            TranscriptEvent::OpenParent => {
                if let Some(from) = self.panes[index]
                    .thread()
                    .and_then(|thread| self.facts.get(thread)?.delegated_from.clone())
                {
                    self.open_elsewhere(&from.server, from.thread, cx);
                }
            }
            TranscriptEvent::FindPressed => {
                self.focus_pane(index, cx);
                cx.notify();
            }
            // A next step: its words go as the next prompt.
            TranscriptEvent::Send(words) => {
                self.focus_pane(index, cx);
                if let Some(thread) = self.panes[index].thread() {
                    let _ = self.cockpit.update(cx, |cockpit, _| cockpit.send(thread, words.clone()));
                }
                cx.notify();
            }
            TranscriptEvent::OpenThread(thread) => {
                if let Some(here) = self.panes[index].thread() {
                    self.focus_thread(here.sibling(*thread), cx);
                }
            }
            TranscriptEvent::OpenPullRequest { number, url } => {
                let index = self.panel_owner_of(index, cx);
                self.focus_pane(index, cx);
                if let Some(thread) = self.panes[index].thread() {
                    self.open_named_pr(thread, *number, url.clone(), cx);
                }
            }
            TranscriptEvent::OpenBackground => {
                let Some(thread) = self.panes[index].thread() else {
                    return;
                };
                // The Background tab lists its Thread's work, not a side
                // chat's, whose own line does.
                if self.panel.side_chat.read(cx).owns(thread) {
                    self.background.update(cx, |background, cx| background.open_line(thread, cx));
                    self.scroll_transcript_to_bottom(index, cx);
                } else {
                    self.focus_pane(index, cx);
                    self.open_background(thread, cx);
                }
            }
        }
    }

    /// Transcript membership changes only through the pump. Forget the
    /// disclosures nothing names any more here, once per changed Thread,
    /// never per frame. Where only some of the rows are here, the others name
    /// the rest.
    pub(super) fn prune_tool_disclosures(&mut self, thread: ThreadKey, cx: &mut gpui::App) {
        let Some(index) = self.pane_for(thread) else {
            return;
        };
        let pane = self.panes[index].read(cx);
        let mut gone = pane.held_tools();
        if gone.is_empty() {
            return;
        }
        let open = self.cockpit.read(cx).thread(thread);
        // Rows on their way back name what is open among them.
        if open.is_some_and(|open| open.awaits(&pane.selected)) {
            return;
        }
        let drawn = open.and_then(|open| open.drawn(&pane.selected)).unwrap_or_default();
        let mut read = Vec::new();
        for block in drawn.rows() {
            if gone.is_empty() {
                break;
            }
            gone.retain(|id| !id.named_by(block));
            if let Some(id) = &block.prompt_id {
                let id: std::rc::Rc<str> = id.as_str().into();
                if gone.contains(&pane::DisclosureId::Unread(id.clone())) {
                    read.push((id, block.id));
                }
            }
        }
        let queued = open.into_iter().flat_map(|open| open.queue()).map(|item| item.id.as_str().into());
        let landing = self.sends.landing(thread).into_iter().map(|landing| landing.id);
        for waiting in queued.chain(landing).map(pane::DisclosureId::Unread) {
            gone.retain(|id| *id != waiting);
        }
        let undrawn = gone.clone();
        if !(drawn.starts && drawn.ends) {
            gone.retain(|id| matches!(id, pane::DisclosureId::Unread(_)));
        }
        self.panes[index].update(cx, |pane, _| pane.prune_tools(&gone, &undrawn, read));
    }

    /// The Panes on screen, as indices into the mirror — the roster's
    /// `visible`, in its order.
    /// Every Thread whose records this frame draws, which the window
    /// streams whole while it does; every other reads its digest (ADR
    /// 0032, F-A2): the shown Pane's Thread, or the Factory's Worker or
    /// Coordinator in its place, and the fork of the side chat the Panel
    /// shows. A subagent's transcript, the Panel's other Surfaces and a
    /// review beside the Pane read the shown Thread's own records.
    pub(super) fn transcripts_drawn(&self, cx: &gpui::App) -> Vec<ThreadKey> {
        let board = match self.factory_worker_drawn(cx) {
            Some(worker) => vec![worker],
            None => self
                .visible_indices(cx)
                .into_iter()
                .filter_map(|index| self.panes[index].thread())
                .collect(),
        };
        board.into_iter().chain(self.side_chat_drawn(cx)).collect()
    }

    pub(super) fn visible_indices(&self, cx: &gpui::App) -> Vec<usize> {
        self.cockpit
            .read(cx)
            .visible()
            .into_iter()
            .filter_map(|identity| self.index_of(identity))
            .collect()
    }

    pub(super) fn tool_cycle_previous(
        &mut self,
        _: &ToolCyclePrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sheet_up(cx)
            || self
                .focused_thread(cx)
                .and_then(|thread| self.cockpit.read(cx).thread(thread))
                .is_some_and(|thread| {
                    !thread.activity().children().is_empty()
                        || thread
                            .pending_decisions()
                            .iter()
                            .any(|request| asks_in_fields(&request.decision))
                })
        {
            window.focus_prev(cx);
        } else {
            let composer = self
                .panes
                .get(self.focused(cx))
                .map(|pane| pane.read(cx).composer.clone());
            if !composer.is_some_and(|composer| {
                composer.update(cx, |composer, cx| composer.cycle_files(true, window, cx))
            }) {
                self.cycle_tools(true, window, cx);
            }
        }
    }

    pub(super) fn cycle_tools(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.get(self.focused(cx)).is_none_or(|pane| pane.read(cx).draft().is_some()) {
            return;
        }
        let focused = self.focused(cx);
        let calls = self.expandable_tools(focused, cx);
        let transcript = self.panes[focused].read(cx).transcript();
        let tool_focus = self.panes[focused].read(cx).tool_focus();
        let in_controls = ferrite_pane::rich::controls_focused(window);
        let cycle_controls = |from_edge, window: &mut Window, cx: &mut gpui::App| {
            transcript.as_ref().is_some_and(|transcript| {
                transcript.update(cx, |transcript, cx| {
                    transcript.cycle_controls(reverse, from_edge, window, cx)
                })
            })
        };
        // Preserve the existing disclosure walk, then include native actions
        // such as fenced-code Copy/Preview before returning to the composer.
        if in_controls && cycle_controls(false, window, cx) {
            return;
        }
        if reverse
            && !in_controls
            && !tool_focus.is_focused(window)
            && cycle_controls(true, window, cx)
        {
            return;
        }
        let targeted = if in_controls && !reverse {
            false
        } else {
            self.panes[focused].update(cx, |pane, _| pane.cycle_tools(&calls, reverse).is_some())
        };
        if !targeted && !reverse && !in_controls && cycle_controls(true, window, cx) {
            cx.notify();
            return;
        }
        let focus = if targeted {
            tool_focus
        } else {
            self.panes[focused].read(cx).composer.focus_handle(cx)
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    /// ↵ on the keyboard's row: a tool call opens or folds; an agent's row,
    /// which has no details, opens its agent.
    pub(super) fn toggle_tool_action(&mut self, _: &ToggleTool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.focused_thread(cx) else {
            return;
        };
        let Some(call) = self.panes[self.focused(cx)].read(cx).targeted_tool().cloned() else {
            return;
        };
        if let pane::DisclosureId::Tool(agent) = &call {
            if self.targeted_agent(thread, &call, cx).is_some() {
                let index = self.focused(cx);
                self.open_agent_from(index, agent.clone(), cx);
                return;
            }
        }
        self.toggle_tool(thread, &call, window, cx);
    }

    /// The disclosures the Pane's transcript draws, in order: what the
    /// keyboard walks. The rows decide it — a call folded in a shut group
    /// is not a stop — so it is read from the transcript as last drawn.
    pub(super) fn expandable_tools(&self, index: usize, cx: &gpui::App) -> Vec<pane::DisclosureId> {
        if self.panes[index].thread().is_none() {
            return Vec::new();
        }
        self.panes[index]
            .read(cx).transcript()
            .map(|transcript| transcript.read(cx).disclosures())
            .unwrap_or_default()
    }

    /// ⌘F: find in the focused Pane's transcript — or in its preview, when
    /// the preview took the last press or holds the keyboard, or in the
    /// Panel's Files or Terminal with the keyboard there
    /// (`ferrite_pane::find`).
    pub(super) fn open_find(
        &mut self,
        _: Keyed,
        _: &ferrite_pane::find::Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(thread) = self.panel_thread(cx) {
            let on_controls = self.panel_control_focused(window, cx);
            if self.open_files_find(thread, on_controls, window, cx)
                || self.open_terminal_find(thread, on_controls, window, cx)
            {
                return;
            }
        }
        let index = self.focused(cx);
        let Some(pane) = self.panes.get(index) else {
            return;
        };
        let (owner, preview) = (pane.identity, pane.read(cx).preview.clone());
        let reading =
            self.panel.file_surface.read(cx).pressed() == Some(owner) || preview.focused(window, cx);
        if reading
            && self.preview_shown(index, cx)
            && self
                .panel.file_surface
                .update(cx, |files, cx| files.open_find(owner, &preview, window, cx))
        {
            return;
        }
        if let Some(transcript) = self.panes.get(index).and_then(|pane| pane.read(cx).transcript()) {
            transcript.update(cx, |view, cx| view.open_find(window, cx));
        }
    }

    /// Copy the active native selection. Its retained document keeps logical
    /// transcript fragments available even while their rows are offscreen.
    /// With none the key goes on: ctrl-c is a shell's interrupt.
    pub(super) fn copy_selection(&mut self, _: &CopySelection, window: &mut Window, cx: &mut Context<Self>) {
        let text = gpui::base::TextSelection::selected_text(window, cx);
        let text = text.strip_suffix('\n').unwrap_or(&text).to_string();
        if text.is_empty() {
            cx.propagate();
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Cite the selection from the keyboard, as the button beside it does.
    pub(super) fn cite_selection(&mut self, _: Keyed, _: &CiteSelection, window: &mut Window, cx: &mut Context<Self>) {
        if self.cite_open_file(window, cx) {
            return;
        }
        if let Some(transcript) = self.panes.get(self.focused(cx)).and_then(|pane| pane.read(cx).transcript()) {
            transcript.update(cx, |transcript, cx| transcript.cite_selection(window, cx));
        }
    }

    pub(super) fn toggle_tool(
        &mut self,
        thread: ThreadKey,
        call: &pane::DisclosureId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.pane_for(thread) else {
            return;
        };
        self.focus_pane(index, cx);
        gpui::base::TextSelection::clear(window, cx);
        let (rich, namespace) = {
            let pane = self.panes[index].read(cx);
            (pane.rich.clone(), pane.text_namespace())
        };
        rich.clear_output_selection(&namespace, cx);
        self.panes[index].update(cx, |pane, _| pane.toggle_tool(call));
        window.focus(&self.panes[index].read(cx).tool_focus(), cx);
        cx.notify();
    }
}

impl CockpitView {
    /// A quote chip under the pointer: the passage it was cited from is marked,
    /// where that is on screen.
    pub(super) fn composer_comment_opened(&mut self, composer: Entity<Composer>, opened: &ferrite_pane::composer::CommentOpened, cx: &mut Context<Self>) {
        let Some(reply) = composer.read(cx).replies().get(opened.index).cloned() else { return; };
        let Some(source) = reply.source else { return; };
        let Some(transcript) = self.panes.iter().find(|pane| pane.read(cx).composer == composer && pane.thread().is_some_and(|key| key.thread() == source.thread)).and_then(|pane| pane.read(cx).transcript()) else { return; };
        let Some((document, mut keys)) = transcript.read(cx).comment_source(source.block) else { return; };
        let selector = gpui::base::TextSelectionSelector {
            text: reply.quote,
            start: reply.selector.as_ref().map_or(0, |selector| selector.start),
            end: reply.selector.as_ref().map_or(0, |selector| selector.end),
            prefix: reply.selector.as_ref().map_or_else(String::new, |selector| selector.prefix.clone()),
            suffix: reply.selector.as_ref().map_or_else(String::new, |selector| selector.suffix.clone()),
        };
        if let Some(part) = reply.selector.as_ref().map(|selector| selector.part) {
            if part < keys.len() { keys.swap(0, part); }
        }
        let window = opened.window;
        let index = opened.index;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let anchors = keys.iter().filter_map(|key| document.anchor_text(key, &selector, window, cx)).collect::<Vec<_>>();
                if anchors.len() == 1 {
                    composer.update(cx, |composer, cx| composer.highlight_comment_source(index, anchors.into_iter().next().unwrap(), cx));
                }
            });
        });
    }

    /// A quote chip's Go to source: the Pane's transcript goes to the message it
    /// was cited from, or the chip says that message is gone
    /// (`TranscriptEvent::SourceGone`).
    pub(super) fn composer_opens_source(
        &mut self,
        composer: Entity<Composer>,
        OpenSource { source, quote }: &OpenSource,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.panes.iter().position(|pane| pane.read(cx).composer == composer) else {
            return;
        };
        let pane = &self.panes[index];
        let shown = pane.thread().is_some_and(|key| key.thread() == source.thread);
        match pane.read(cx).transcript().filter(|_| shown) {
            Some(transcript) => {
                transcript.update(cx, |transcript, cx| transcript.go_to_cited(source.block, quote, cx))
            }
            None => composer.update(cx, |composer, cx| composer.source_missing(*source, cx)),
        }
    }

    /// Take the offer: the Thread goes on in a fresh conversation, and what
    /// the failed send gave back to the Composer goes out through the same
    /// path ↵ takes.
    pub(super) fn start_fresh_conversation(
        &mut self,
        index: usize,
        thread: ThreadKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.cockpit.read(cx).thread(thread).is_some_and(|open| open.resume_lost()) {
            return;
        }
        let pane = self.panes[index].identity;
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.start_fresh_conversation(thread));
        self.when_answered_in(
            asked,
            window,
            move |view, answered, window, cx| {
                cx.notify();
                if let Err(error) = answered {
                    view.cockpit.update(cx, |cockpit, _| {
                        cockpit.say(thread, format!("could not start a fresh conversation: {error}"))
                    });
                    return;
                }
                let Some(index) = view.index_of(pane) else {
                    return;
                };
                view.focus_pane(index, cx);
                if !view.panes[index].read(cx).composer.read(cx).is_empty() {
                    view.submit(&Submit, window, cx);
                }
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::failure_words;
    use ferrite_core::transcript::TurnEnd;

    #[test]
    fn the_strip_says_why_the_turn_failed() {
        assert_eq!(
            failure_words("API Error: 529 overloaded").as_ref(),
            "API Error: 529 overloaded"
        );
        assert_eq!(
            failure_words("\nAPI Error: 500\n{\"type\":\"error\"}").as_ref(),
            "API Error: 500"
        );
        assert_eq!(failure_words("  ").as_ref(), "This turn failed");
        assert_eq!(
            failure_words(TurnEnd::UNFINISHED).as_ref(),
            "The session ended before this turn finished"
        );
    }
}

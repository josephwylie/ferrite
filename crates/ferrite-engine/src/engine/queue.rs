//! The operator's prompts no agent is known to have read: where each stands,
//! and that the Thread's log holds it (`HeldPrompts`). No dispatch logic.
//!
//! What it holds is written nowhere but in the log, by `log` alone, which
//! compares what is held now with what the log was last told. A prompt goes
//! to no agent before a sync has its line (`saved`), and has it that the
//! prompt goes to that agent (`handed`).
use crate::providers::Readings;
use crate::store::{Receipt, Saved, ThreadWriter};
use ferrite_core::prompt_queue::{mint_prompt_id, Delivery, QueueItem};
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::{Handed, HeldPrompt};
use ferrite_core::{QueueEvent, QueuedPrompt};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::io;
use std::time::{Duration, Instant};

/// How long a prompt's line may be on its way to the disk before whoever
/// sent it has it back: over twice the longest a drive was seen to take and
/// still save one, 13.2 s (ADR 0009).
const SAVE_WITHIN: Duration = Duration::from_secs(30);

/// What becomes of a queued prompt once the provider confirms it took it
/// back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Then {
    /// It is gone.
    Drop,
    /// It goes back to the Composer, ahead of the draft when `prepend`.
    Restore { prepend: bool },
    /// It goes out again at once, the next to go: send now.
    Resend,
}

/// A take-back the provider has not answered yet.
#[derive(Clone, Serialize, Deserialize)]
struct Cancelling {
    id: String,
    /// An earlier Server does not say.
    #[serde(default)]
    client_id: String,
    text: String,
    then: Then,
}

/// A prompt Ferrite holds until its Session can take it, under the
/// client id it will be handed to the provider with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Held {
    pub id: String,
    pub text: String,
}

/// A prompt for the Composer, ahead of its draft or not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Back {
    pub text: String,
    pub prepend: bool,
    /// A Server from before prompts were in the log hands over none.
    #[serde(default = "mint_prompt_id")]
    pub id: String,
    /// What the operator is told as the Composer takes it: why it was not
    /// sent, or that its agent may have it.
    #[serde(default)]
    pub notice: Option<String>,
}

/// What a prompt waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Until {
    /// The running turn's end.
    TurnEnds,
    /// The Session can take it.
    SessionTakes,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Metadata {
    /// Prompts handed to the provider and not seen read, by client id,
    /// oldest first.
    pending: IndexMap<String, String>,
    consumed: Vec<String>,
    /// Prompts for once the running turn ends, oldest first, which no
    /// provider has seen.
    #[serde(default)]
    after_turn: VecDeque<Held>,
}

/// A held prompt's line on its way to the disk.
#[derive(Clone)]
struct Saving {
    receipt: Receipt,
    since: Instant,
    line: Line,
}

/// What a line on its way to the disk says, and so what stands if the disk
/// refuses it.
#[derive(Clone)]
enum Line {
    /// The prompt whoever sent it still has: refused, it is theirs.
    Accepted,
    /// A prompt in place of these, which the log then still holds.
    Replaces(Vec<(String, Option<Handed>)>),
    /// Whom the prompt goes to. The log last said this.
    Handed(Option<Handed>),
}

/// How the lines that were on their way ended (`Queue::settle`).
#[derive(Default)]
pub(super) struct Settled {
    /// One is over, so what it held up can go on.
    pub moved: bool,
    /// The prompts whoever sent them keeps, and why each was refused.
    pub refused: Vec<(String, String)>,
}

/// A restart carries it whole (`handoff`): what the provider holds goes on
/// holding there.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Queue {
    pub items: Vec<QueuedPrompt>,
    metadata: Metadata,
    /// Client ids handed to the provider and not yet acknowledged, oldest
    /// first.
    admitting: Vec<String>,
    cancel: Option<Cancelling>,
    /// Prompts for the Composer, the first to go first, each ahead of its
    /// draft or not. Here until a window takes it (`take_recovered`).
    recovered: Vec<Back>,
    /// Prompts the Session cannot take yet, oldest first: it is starting,
    /// or it cannot queue yet (Claude, before its first turn starts). Each
    /// goes out as a turn when none runs, or into the provider's queue once
    /// it takes them; anything written meanwhile waits behind them. A
    /// restart carries them beside the queue (`ThreadLive`).
    #[serde(skip)]
    awaiting: VecDeque<Held>,
    /// Prompts taken back to go out again at once (`Then::Resend`), for the
    /// Engine to hand over first.
    pub resend: Vec<String>,
    /// Native ids Ferrite let go of itself (an interrupt's resend); their
    /// late cancellation receipts are not the operator's news.
    dropped: HashSet<String>,
    /// Those of `Metadata::pending` whose Session is gone, oldest first, and
    /// what waited behind them: what it was handed was read or was not, and
    /// until that is known they stand in the queue (`settle_gone`).
    #[serde(default)]
    unsettled: Vec<String>,
    /// The prompts the log holds, or will once it is written, and whom each
    /// was handed to. A restart reads them back from there.
    #[serde(skip)]
    logged: IndexMap<String, Option<Handed>>,
    #[serde(skip)]
    saving: IndexMap<String, Saving>,
    /// Since when the prompts that wait for the Session could go to it, but
    /// for a disk that refuses the log.
    #[serde(skip)]
    refused_since: Option<Instant>,
}
pub(super) struct Change {
    pub prompt: Option<String>,
    /// The client id `prompt` was queued under: the id it was sent as.
    pub client_id: Option<String>,
    pub historical: bool,
    pub notice: Option<String>,
}
impl Queue {
    /// The queue of a Thread read from a log that holds `held`, with no
    /// Session: `settle_gone` is to say which were read. `sent` are the ids
    /// of its history's prompts.
    pub fn read(held: Vec<HeldPrompt>, sent: Vec<String>) -> Self {
        let mut queue = Self {
            metadata: Metadata { consumed: sent, ..Metadata::default() },
            ..Self::default()
        };
        for HeldPrompt { id, text, to } in held {
            queue.logged.insert(id.clone(), to);
            queue.metadata.pending.insert(id, text);
        }
        queue.disconnect();
        queue
    }

    /// The queue a restart carried, with what it carried beside it
    /// (`ThreadLive::awaiting`), over a log that holds `held`.
    pub fn carried(self, awaiting: VecDeque<Held>, held: Vec<HeldPrompt>) -> Self {
        let logged = held.into_iter().map(|held| (held.id, held.to)).collect();
        Self { awaiting, logged, ..self }
    }

    /// Hold `held`, which whoever sent it still has: until the receipt is
    /// settled it is not theirs to let go of, and refused, it is gone here.
    /// `to` is whom it goes to as soon as the disk has it.
    pub fn accept(&mut self, held: Held, until: Until, to: Option<Handed>, writer: &mut ThreadWriter) -> io::Result<()> {
        self.log(writer);
        let receipt = writer.hold_prompt(&held.id, &held.text, Vec::new(), to.clone())?;
        self.logged.insert(held.id.clone(), to);
        self.save(held.id.clone(), receipt, Line::Accepted);
        match until {
            Until::TurnEnds => self.metadata.after_turn.push_back(held),
            Until::SessionTakes => self.awaiting.push_back(held),
        }
        Ok(())
    }

    fn save(&mut self, id: String, receipt: Receipt, line: Line) {
        let since = ferrite_core::clock::instant();
        self.saving.insert(id, Saving { receipt, since, line });
    }

    /// Every prompt it holds, by id.
    fn held(&self) -> impl Iterator<Item = (&String, &String)> {
        let waiting = self.awaiting.iter().chain(&self.metadata.after_turn);
        let back = self.recovered.iter().map(|back| (&back.id, &back.text));
        self.metadata.pending.iter().chain(waiting.map(|held| (&held.id, &held.text))).chain(back)
    }

    /// Tell the log what it holds that the log does not, and what it no
    /// longer does. One line takes the place of what it replaces, so no
    /// crash finds a prompt and those it was joined from both held, or none.
    /// Tried again once the disk takes writes, if it refuses them now.
    pub fn log(&mut self, writer: &mut ThreadWriter) {
        let new: Vec<Held> = self
            .held()
            .filter(|(id, _)| !self.logged.contains_key(*id))
            .map(|(id, text)| Held { id: id.clone(), text: text.clone() })
            .collect();
        if !new.is_empty() && writer.failure().is_some() {
            return;
        }
        let held: HashSet<&String> = self.held().map(|(id, _)| id).collect();
        let gone = self.logged.iter().filter(|(id, _)| !held.contains(id));
        let mut gone: Vec<_> = gone.map(|(id, to)| (id.clone(), to.clone())).collect();
        let ids = |gone: &[(String, _)]| gone.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let last = new.len().saturating_sub(1);
        for (at, Held { id, text }) in new.into_iter().enumerate() {
            let replaces = if at == last { std::mem::take(&mut gone) } else { Vec::new() };
            let Ok(receipt) = writer.hold_prompt(&id, &text, ids(&replaces), None) else {
                return;
            };
            self.logged.retain(|logged, _| !replaces.iter().any(|(id, _)| id == logged));
            self.logged.insert(id.clone(), None);
            self.save(id, receipt, Line::Replaces(replaces));
        }
        if !gone.is_empty() {
            self.logged.retain(|logged, _| !gone.iter().any(|(id, _)| id == logged));
            writer.let_go_prompts(ids(&gone));
        }
    }

    /// Whether the disk has it that prompt `id`, which waits for the
    /// Session, goes to `to`. Until it has, that is on its way there for
    /// each prompt that waits.
    pub fn handed(&mut self, id: &str, to: &Handed, writer: &mut ThreadWriter) -> bool {
        let named = |logged: &IndexMap<String, Option<Handed>>, id: &str| {
            logged.get(id).and_then(Option::as_ref).is_some_and(|said| names(said, to))
        };
        if self.saved(id) && named(&self.logged, id) {
            return true;
        }
        if writer.failure().is_some() {
            self.refused_since.get_or_insert_with(ferrite_core::clock::instant);
            return false;
        }
        self.refused_since = None;
        let waiting = self.awaiting.iter().filter(|held| self.saved(&held.id) && !named(&self.logged, &held.id));
        let waiting: Vec<String> = waiting.map(|held| held.id.clone()).collect();
        for id in waiting {
            let Ok(receipt) = writer.hand_prompt(&id, to.clone()) else {
                break;
            };
            let before = self.logged.insert(id.clone(), Some(to.clone())).flatten();
            self.save(id, receipt, Line::Handed(before));
        }
        false
    }

    /// Take what the disk said of the lines handed to it. One it has not
    /// saved in `SAVE_WITHIN` is given up: no agent gets that prompt, and
    /// whoever sent it has it back; so is all that waits for a disk that
    /// refuses the log as long. `failing` is why it does, if it does.
    pub fn settle(&mut self, failing: Option<&str>) -> Settled {
        let mut settled = Settled::default();
        if self.refused_since.is_some_and(overdue) {
            self.refused_since = None;
            let unsent = self.awaiting.drain(..).map(|held| Back { notice: Some(unsent(failing)), ..held.into() });
            self.recovered.extend(unsent);
            settled.moved = true;
        }
        let over: Vec<(String, Option<Saved>)> = self
            .saving
            .iter()
            .map(|(id, saving)| (id, saving.receipt.poll(), overdue(saving.since)))
            .filter(|(_, saved, late)| saved.is_some() || *late)
            .map(|(id, saved, _)| (id.clone(), saved))
            .collect();
        for (id, saved) in over {
            let line = self.saving.shift_remove(&id).expect("it was listed").line;
            settled.moved = true;
            match (saved, line) {
                (Some(Ok(())), _) => {}
                (Some(Err(why)), Line::Accepted) => {
                    self.logged.shift_remove(&id);
                    if self.forget(&id) {
                        settled.refused.push((id, why));
                    }
                }
                (Some(Err(_)), Line::Replaces(replaced)) => {
                    self.logged.shift_remove(&id);
                    self.logged.extend(replaced);
                }
                (Some(Err(_)), Line::Handed(before)) => {
                    self.logged.insert(id, before);
                }
                // Its line may be in the log all the same: `log` says there
                // that it is let go.
                (None, Line::Accepted) => {
                    if self.forget(&id) {
                        settled.refused.push((id, late(failing)));
                    }
                }
                (None, Line::Replaces(_) | Line::Handed(_)) => {
                    if let Some(held) = self.take_held(Some(&id)) {
                        self.recovered.push(Back { notice: Some(unsent(failing)), ..held.into() });
                    }
                }
            }
        }
        settled
    }

    /// Prompt `id` is whoever sent it's, not held here. False where it
    /// was not: taken back meanwhile, a window has its text already.
    fn forget(&mut self, id: &str) -> bool {
        let held = self.holds(id);
        self.awaiting.retain(|held| held.id != id);
        self.metadata.after_turn.retain(|held| held.id != id);
        self.recovered.retain(|back| back.id != id);
        held
    }

    /// Whether the disk has the last line of prompt `id`.
    pub fn saved(&self, id: &str) -> bool {
        self.logged.contains_key(id) && !self.saving.contains_key(id)
    }

    /// Whether the line of any prompt is still on its way to the disk.
    pub fn saves(&self) -> bool {
        !self.saving.is_empty()
    }

    /// Whether any prompt waits for the disk, on its way there or not.
    pub fn waits_for_the_disk(&self) -> bool {
        self.saves() || self.refused_since.is_some()
    }

    /// The save the oldest prompt still on its way to the disk waits for.
    pub fn first_save(&self) -> Option<&Receipt> {
        self.saving.first().map(|(_, saving)| &saving.receipt)
    }

    /// The save prompt `id` waits for, while it does.
    pub fn saving(&self, id: &str) -> Option<&Receipt> {
        self.saving.get(id).map(|saving| &saving.receipt)
    }

    /// Whether any prompt waits: for the running turn's end, or at the
    /// provider.
    pub fn pending(&self) -> bool {
        !self.metadata.after_turn.is_empty() || self.at_provider()
    }
    /// Whether the provider holds a prompt, or is still taking one.
    pub fn at_provider(&self) -> bool {
        !self.items.is_empty() || !self.admitting.is_empty()
    }
    pub fn after_turn(&self) -> &VecDeque<Held> {
        &self.metadata.after_turn
    }
    /// The turn ended: the oldest prompt that waited for that goes to the
    /// Session next.
    pub fn turn_over(&mut self) {
        self.awaiting.extend(self.metadata.after_turn.pop_front());
    }
    /// The prompts the Session cannot take yet, oldest first.
    pub fn awaiting(&self) -> &VecDeque<Held> {
        &self.awaiting
    }
    /// Hold `held` until the Session can take it, ahead of the others.
    pub fn await_session_first(&mut self, held: Held) {
        self.awaiting.push_front(held);
    }
    /// The Session took prompt `id`, or never will: it waits no longer.
    pub fn let_go(&mut self, id: &str) {
        self.awaiting.retain(|held| held.id != id);
    }
    /// Take out every prompt that waits for the Session.
    #[cfg(any(test, feature = "test-support"))]
    pub fn take_awaiting(&mut self) -> VecDeque<Held> {
        std::mem::take(&mut self.awaiting)
    }
    /// Every prompt that waits for the Session goes back to the Composer.
    pub fn give_back_awaiting(&mut self) {
        self.recovered.extend(self.awaiting.drain(..).map(Back::from));
    }
    /// Every prompt still queued goes back to the Composer, oldest first.
    /// The caller owes the provider a cancellation for each answered, as
    /// `flush` says.
    pub fn give_back_queued(&mut self) -> Vec<QueuedPrompt> {
        let items = self.items.iter().map(|item| Back::of_item(item, item.text.clone(), false));
        self.recovered.extend(items);
        let held = self.awaiting.drain(..).chain(self.metadata.after_turn.drain(..));
        self.recovered.extend(held.map(Back::from));
        self.flush()
    }
    /// Give `text`, which no agent was handed, to the Composer.
    pub fn give_back(&mut self, text: String) {
        self.give_back_held(Held { id: mint_prompt_id(), text }, false);
    }
    /// Give `held` back to the Composer, ahead of its draft when `prepend`.
    pub fn give_back_held(&mut self, held: Held, prepend: bool) {
        self.recovered.push(Back { prepend, ..held.into() });
    }
    /// Give back a prompt handed to the provider that no agent will read.
    fn give_back_handed(&mut self, id: &str) {
        if let Some(text) = self.metadata.pending.shift_remove(id) {
            self.recovered.push(Held { id: id.into(), text }.into());
        }
    }
    /// Its provider has prompt `id` after all, which went back to the
    /// Composer because nobody could say so, and which no window took yet.
    fn reclaim(&mut self, id: &str) {
        if let Some(at) = self.recovered.iter().position(|back| back.id == id) {
            let back = self.recovered.remove(at);
            self.metadata.pending.insert(back.id, back.text);
        }
    }
    /// The prompts for the Composer, the first to go first.
    pub fn recovered(&self) -> &[Back] {
        &self.recovered
    }
    /// The Composer takes the first prompt given back: it is the window's.
    pub fn take_recovered(&mut self) -> Option<Back> {
        (!self.recovered.is_empty()).then(|| self.recovered.remove(0))
    }
    /// Take back the prompt `target` names from those Ferrite holds, for
    /// the turn's end or the Session, else the latest.
    pub fn take_held(&mut self, target: Option<&str>) -> Option<Held> {
        [&mut self.metadata.after_turn, &mut self.awaiting].into_iter().find_map(|held| {
            let at = match target {
                Some(target) => held.iter().position(|held| held.id == target)?,
                None => held.len().checked_sub(1)?,
            };
            held.remove(at)
        })
    }
    /// Take back the prompt `target` names, else the latest, from those whose
    /// Session is gone: it goes to the Composer, ahead of its draft when
    /// `prepend`, or, that being `None`, nowhere. False where it names none.
    pub fn take_unsettled(&mut self, target: Option<&str>, prepend: Option<bool>) -> bool {
        self.unsettled_at(target).is_some_and(|(held, to)| {
            let why = |to: Handed| doubt(&format!("{} has not said what it read", to.provider.cli_name()));
            if let Some(prepend) = prepend {
                self.recovered.push(Back { prepend, notice: to.map(why), ..held.into() });
            }
            true
        })
    }
    fn unsettled_at(&mut self, target: Option<&str>) -> Option<(Held, Option<Handed>)> {
        let at = match target {
            Some(target) => self.unsettled.iter().position(|id| id == target)?,
            None => self.unsettled.len().checked_sub(1)?,
        };
        let id = self.unsettled.remove(at);
        let text = self.metadata.pending.shift_remove(&id)?;
        let to = self.logged.get(&id).cloned().flatten();
        Some((Held { id, text }, to))
    }
    /// Whether prompt `id` waits here, or goes back to the Composer.
    pub fn holds(&self, id: &str) -> bool {
        let mut waiting = self.awaiting.iter().chain(&self.metadata.after_turn);
        waiting.any(|held| held.id == id) || self.recovered.iter().any(|back| back.id == id)
    }
    /// Whether a prompt went to the provider under client id `id`: queued,
    /// on its way into the queue, or picked up or sent as a turn.
    pub fn took(&self, id: &str) -> bool {
        self.metadata.pending.contains_key(id)
            || self.admitting.iter().any(|admitting| admitting == id)
            || self.metadata.consumed.iter().any(|consumed| consumed == id)
            || self.items.iter().any(|item| item.client_id == id)
    }
    /// Prompt `id` is about to go into the provider's queue.
    pub fn prepare(&mut self, id: &str, text: &str) {
        self.admitting.push(id.into());
        self.metadata.pending.insert(id.into(), text.into());
    }
    pub fn refused(&mut self, id: &str) {
        self.admitting.retain(|admitting| admitting != id);
        self.metadata.pending.shift_remove(id);
    }
    /// Every prompt not yet picked up, the last to go first: what waits for
    /// the turn's end, what Ferrite holds for the Session, what the
    /// provider is taking, what it has queued, then what a Session that is
    /// gone had. `folds`: its queue joins the running turn
    /// (`Session::queue_folds`).
    pub fn listing(&self, folds: bool) -> Vec<QueueItem> {
        let after_turn = self.metadata.after_turn.iter().rev().map(|held| QueueItem {
            id: held.id.clone(),
            text: held.text.clone(),
            delivery: Delivery::Queued,
        });
        let held = self.awaiting.iter().rev().map(|held| QueueItem {
            id: held.id.clone(),
            text: held.text.clone(),
            delivery: Delivery::Holding,
        });
        let sending = self
            .admitting
            .iter()
            .rev()
            .filter(|id| !self.items.iter().any(|item| &item.client_id == *id))
            .filter_map(|id| {
                Some(QueueItem {
                    id: id.clone(),
                    text: self.metadata.pending.get(id)?.clone(),
                    delivery: Delivery::Sending,
                })
            });
        let queued = self.items.iter().rev().map(|item| QueueItem {
            id: stable_id(item).into(),
            text: item.text.clone(),
            delivery: if crate::providers::is_steer_id(&item.id) {
                Delivery::Steering
            } else if folds {
                Delivery::Folding
            } else {
                Delivery::Queued
            },
        });
        let gone = self.unsettled().rev().map(|(id, text)| QueueItem {
            id: id.clone(),
            text: text.clone(),
            delivery: Delivery::Queued,
        });
        after_turn.chain(held).chain(sending).chain(queued).chain(gone).collect()
    }
    /// The prompts whose Session is gone and whose end is not known yet,
    /// oldest first, by id.
    pub fn unsettled(&self) -> impl DoubleEndedIterator<Item = (&String, &String)> {
        self.unsettled.iter().filter_map(|id| self.metadata.pending.get_key_value(id))
    }
    /// Ask to take back the queued prompt `target` names, else the latest,
    /// to become what `then` says once the provider confirms. Answers the
    /// provider's id to cancel it by.
    pub fn cancellation(&mut self, target: Option<&str>, then: Then) -> Option<String> {
        if self.cancel.is_some() {
            return None;
        }
        let item = match target {
            Some(target) => self.items.iter().find(|item| stable_id(item) == target)?,
            None => self.items.last()?,
        };
        self.cancel = Some(Cancelling {
            id: item.id.clone(),
            client_id: item.client_id.clone(),
            text: item.text.clone(),
            then,
        });
        Some(item.id.clone())
    }
    pub fn cancel_failed(&mut self) {
        self.cancel = None;
    }
    /// Take every mirrored prompt back from the provider, oldest first, so
    /// the caller can resend them as one: an interrupt's "send what I
    /// queued, now". Their client ids are marked consumed, so a late start
    /// notice for one of them cannot insert it a second time; the caller
    /// still owes the provider a cancellation per native id.
    pub fn flush(&mut self) -> Vec<QueuedPrompt> {
        self.cancel = None;
        let items = std::mem::take(&mut self.items);
        for item in &items {
            self.metadata.pending.shift_remove(&item.client_id);
            self.consume(&item.client_id);
            self.dropped.insert(item.id.clone());
        }
        items
    }
    /// A prompt sent as a turn of its own under `client_id`, already
    /// drawn: the provider's start notice for it (Codex keeps the id on
    /// its `userMessage`) is that same prompt, not a queued one starting.
    pub fn sent(&mut self, client_id: &str) {
        self.recorded(client_id);
        self.let_go(client_id);
    }
    /// An agent has the prompt `client_id`, and its log line follows, which
    /// ends its holding.
    fn recorded(&mut self, client_id: &str) {
        self.consume(client_id);
        self.logged.shift_remove(client_id);
        self.unsettled.retain(|id| id != client_id);
    }
    /// Remember `client_id` as picked up, so no start notice for it
    /// inserts its prompt again; only the newest are kept.
    fn consume(&mut self, client_id: &str) {
        self.metadata.consumed.push(client_id.into());
        while self.metadata.consumed.len() > 4096 {
            self.metadata.consumed.remove(0);
        }
    }
    /// The Session went. What it was handed, and what waited behind that for
    /// its turn to end, stands in the queue until `settle_gone`.
    pub fn disconnect(&mut self) {
        self.cancel = None;
        self.dropped.clear();
        self.admitting.clear();
        self.items.clear();
        let waited = self.metadata.after_turn.drain(..).map(|held| (held.id, held.text));
        self.metadata.pending.extend(waited);
        self.unsettled = self.metadata.pending.keys().cloned().collect();
    }
    /// The unsettled prompts that were handed to an agent, and to whom.
    pub fn handed_over(&self) -> Vec<(String, Handed)> {
        let handed = |(id, _): (&String, &String)| Some((id.clone(), self.logged.get(id)?.clone()?));
        self.unsettled().filter_map(handed).collect()
    }
    /// Whether the provider's next Session, on conversation `resume`, says
    /// what became of the unsettled prompts: it keeps its queue with the
    /// conversation, and every one was handed to that.
    pub fn next_session_says(&self, provider: Provider, resume: Option<&str>) -> bool {
        let handed = self.handed_over();
        provider == Provider::Codex
            && resume.is_some()
            && !handed.is_empty()
            && handed.iter().all(|(_, to)| {
                to.provider == provider && (to.session.is_none() || to.session.as_deref() == resume)
            })
    }
    /// Settle the prompts whose Session is gone by what `readings` say of
    /// those it was handed, answering the ones its agent read before Ferrite
    /// heard so. What was not read goes back to the Composer, in the order it
    /// was sent.
    pub fn settle_gone(&mut self, readings: Readings) -> Vec<Held> {
        let mut unheard = Vec::new();
        for id in std::mem::take(&mut self.unsettled) {
            let Some(text) = self.metadata.pending.shift_remove(&id) else {
                continue;
            };
            if readings.read.contains(&id) {
                self.recorded(&id);
                unheard.push(Held { id, text });
                continue;
            }
            let notice = readings.unknown.get(&id).map(|why| doubt(why));
            self.recovered.push(Back { notice, ..Held { id, text }.into() });
        }
        unheard
    }
    /// Settle them with nobody to say what was read, and `why`.
    pub fn settle_unasked(&mut self, why: &str) {
        let unknown = self.handed_over().into_iter().map(|(id, _)| (id, why.to_string())).collect();
        self.settle_gone(Readings { unknown, ..Readings::default() });
    }
    fn raw(&self, item: &mut QueuedPrompt) {
        if let Some(text) = self.metadata.pending.get(&item.client_id) {
            item.text = text.clone();
        }
    }
    pub fn observe(&mut self, event: QueueEvent) -> Change {
        let mut change = Change {
            prompt: None,
            client_id: None,
            historical: false,
            notice: None,
        };
        match event {
            QueueEvent::Snapshot(mut items) => {
                items.retain(|item| !self.metadata.consumed.contains(&item.client_id));
                for item in &mut items {
                    self.reclaim(&item.client_id);
                    self.raw(item);
                }
                // The provider lists no steer, which its turn has.
                items.extend(self.items.drain(..).filter(|item| crate::providers::is_steer_id(&item.id)));
                self.items = items;
                let items = &self.items;
                self.unsettled.retain(|id| !items.iter().any(|item| item.client_id == *id));
                self.settle_gone(Readings::default());
            }
            QueueEvent::Unlisted { error } => self.settle_unasked(&error),
            QueueEvent::Accepted(mut item) => {
                self.admitting.retain(|id| *id != item.client_id);
                if !self.metadata.consumed.contains(&item.client_id) {
                    self.raw(&mut item);
                    if let Some(old) = self.items.iter_mut().find(|old| old.id == item.id) {
                        *old = item;
                    } else {
                        self.items.push(item);
                    }
                }
            }
            QueueEvent::Started {
                client_id,
                text,
                historical,
            } => {
                self.reclaim(&client_id);
                if historical && !self.metadata.pending.contains_key(&client_id) {
                    return change;
                }
                change.historical = historical;
                change.client_id = Some(client_id.clone());
                self.admitting.retain(|id| *id != client_id);
                if !self.metadata.consumed.contains(&client_id) {
                    change.prompt = self
                        .metadata
                        .pending
                        .shift_remove(&client_id)
                        .or_else(|| {
                            self.items
                                .iter()
                                .find(|item| item.client_id == client_id)
                                .map(|item| item.text.clone())
                        })
                        .or(text);
                    self.recorded(&client_id);
                }
                self.items.retain(|item| item.client_id != client_id);
            }
            QueueEvent::Removed { id } => {
                // It can precede the response to what Ferrite asked, and says
                // the same: the prompt becomes what was asked here, so its
                // log goes from one to the other in one step.
                if let Some(at) = self.items.iter().position(|item| item.id == id) {
                    let item = self.items.remove(at);
                    let then = match self.cancel.take_if(|cancel| cancel.id == id) {
                        Some(asked) => {
                            self.dropped.insert(id);
                            asked.then
                        }
                        None => Then::Restore { prepend: false },
                    };
                    self.taken_back(item, then);
                }
            }
            QueueEvent::Cancelled {
                id,
                cancelled,
                error,
            } => {
                if self.dropped.remove(&id) {
                    return change;
                }
                if let Some(asked) = self.cancel.take_if(|asked| asked.id == id).filter(|_| cancelled) {
                    self.items.retain(|item| item.id != id);
                    let Cancelling { id, client_id, text, then } = asked;
                    self.taken_back(QueuedPrompt { id, client_id, text }, then);
                }
                change.notice = error.or_else(|| (!cancelled).then(|| "Queued prompt already started or could not be cancelled; it was not restored.".into()));
            }
            QueueEvent::Failed { client_id, error } => {
                self.admitting.retain(|id| *id != client_id);
                self.give_back_handed(&client_id);
                self.items.retain(|item| item.client_id != client_id);
                change.notice = Some(format!("native queue failed: {error}"));
            }
        }
        change
    }
    /// The provider let `item` go: it becomes what `then` says, under the id
    /// the log holds it by.
    fn taken_back(&mut self, item: QueuedPrompt, then: Then) {
        self.metadata.pending.shift_remove(&item.client_id);
        match then {
            Then::Drop => {}
            Then::Restore { prepend } => {
                let text = item.text.clone();
                self.recovered.push(Back::of_item(&item, text, prepend));
            }
            Then::Resend => self.resend.push(item.text),
        }
    }
}

/// Whether what the log says of a prompt names whom it goes to, `to`. A
/// conversation it could not name is any of that provider's.
fn names(said: &Handed, to: &Handed) -> bool {
    said.provider == to.provider && (said.session.is_none() || said.session == to.session)
}

/// Whether a line handed to the disk at `since` should be there by now.
pub(super) fn overdue(since: Instant) -> bool {
    ferrite_core::clock::instant().duration_since(since) >= SAVE_WITHIN
}

/// Why a prompt the disk has not saved in time is not sent.
pub(super) fn late(failing: Option<&str>) -> String {
    let why = failing.map(|why| format!(" ({why})")).unwrap_or_default();
    format!("the disk did not save it within {} s{why}", SAVE_WITHIN.as_secs())
}

/// What to say of a prompt given back because of that.
fn unsent(failing: Option<&str>) -> String {
    format!("a prompt was not sent, and is back in the Composer: {}", late(failing))
}

/// What to say of a prompt given back that an agent may have.
fn doubt(why: &str) -> String {
    format!("a prompt is back in the Composer, and the agent may already have it: {why}")
}

impl From<Held> for Back {
    fn from(held: Held) -> Self {
        Self { text: held.text, prepend: false, id: held.id, notice: None }
    }
}

impl Back {
    /// `item`, taken back from its provider's queue as `text`.
    fn of_item(item: &QueuedPrompt, text: String, prepend: bool) -> Self {
        let id = if item.client_id.is_empty() { mint_prompt_id() } else { item.client_id.clone() };
        Self { text, prepend, id, notice: None }
    }
}

/// A provider-queued prompt's stable id: the client id it was handed over
/// under, or the provider's own for one Ferrite never handed over.
fn stable_id(item: &QueuedPrompt) -> &str {
    if item.client_id.is_empty() {
        &item.id
    } else {
        &item.client_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use ferrite_core::checkout::WorkspaceBinding;

    fn held(id: &str) -> Held {
        Held { id: id.into(), text: format!("text of {id}") }
    }

    /// A Thread's log in a Store of its own, and that Store.
    fn log(name: &str) -> (Store, ferrite_core::ThreadId, ThreadWriter) {
        let dir = crate::store::compat_tests::scratch(name);
        let store = Store::open(dir).unwrap();
        let main = WorkspaceBinding::Main { checkout: "/fixture/repo".into() };
        let (id, writer) = store.create(Provider::Claude, None, main).unwrap();
        (store, id, writer)
    }

    /// The queue as a Server that starts on the log now reads it.
    fn reopened(store: &Store, id: ferrite_core::ThreadId) -> Queue {
        store.flush().unwrap();
        Queue::read(store.load(id).unwrap().held_prompts(), Vec::new())
    }

    fn back(queue: &Queue) -> Vec<&str> {
        queue.recovered.iter().map(|back| back.text.as_str()).collect()
    }

    fn codex() -> Handed {
        Handed { provider: Provider::Codex, session: Some("conversation".into()) }
    }

    /// The queue of a log that holds `ids`, in that order, each handed to
    /// Codex.
    fn read(ids: &[&str]) -> Queue {
        let held = |id: &&str| HeldPrompt { id: (*id).into(), text: (*id).into(), to: Some(codex()) };
        Queue::read(ids.iter().map(held).collect(), vec!["client".into()])
    }

    /// Whether the log now read holds any prompt.
    fn any_held(store: &Store, id: ferrite_core::ThreadId) -> bool {
        reopened(store, id).unsettled().next().is_some()
    }

    fn accept(queue: &mut Queue, id: &str, until: Until, writer: &mut ThreadWriter) -> Receipt {
        queue.accept(held(id), until, None, writer).unwrap();
        queue.saving(id).unwrap().clone()
    }

    fn at_provider(queue: &mut Queue, id: &str) {
        queue.prepare(id, id);
        queue.observe(QueueEvent::Accepted(QueuedPrompt {
            id: id.into(),
            client_id: id.into(),
            text: id.into(),
        }));
    }

    /// One id from held to queued; each stage says where the prompt stands.
    #[test]
    fn listing_names_each_prompt_by_one_id_and_its_delivery() {
        let mut queue = Queue::default();
        queue.awaiting.push_back(held("held"));
        queue.prepare("sending", "soon");
        queue.prepare("steered", "now");
        queue.observe(QueueEvent::Accepted(QueuedPrompt {
            id: "steer:steered".into(),
            client_id: "steered".into(),
            text: "now".into(),
        }));
        let delivery = |queue: &Queue| {
            queue
                .listing(false)
                .into_iter()
                .map(|item| (item.id, item.delivery))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            delivery(&queue),
            [
                ("held".into(), Delivery::Holding),
                ("sending".into(), Delivery::Sending),
                ("steered".into(), Delivery::Steering),
            ]
        );
        queue.observe(QueueEvent::Accepted(QueuedPrompt {
            id: "native".into(),
            client_id: "sending".into(),
            text: "soon".into(),
        }));
        assert_eq!(
            delivery(&queue),
            [
                ("held".into(), Delivery::Holding),
                ("sending".into(), Delivery::Queued),
                ("steered".into(), Delivery::Steering),
            ],
            "acknowledged, it keeps its id"
        );
        assert_eq!(
            queue
                .cancellation(Some("steered"), Then::Restore { prepend: false })
                .as_deref(),
            Some("steer:steered"),
            "cancel takes the prompt it names, not the latest"
        );
    }
    /// No agent has a prompt before the disk does, and one that waits is
    /// given back once to whoever opens the Thread after a crash.
    #[test]
    fn a_prompt_that_waits_for_its_turn_outlives_the_server() {
        let (store, id, mut writer) = log("queue-waits");
        let mut queue = Queue::default();
        let receipt = accept(&mut queue, "waits", Until::TurnEnds, &mut writer);
        assert!(!queue.saved("waits"));
        receipt.wait().unwrap();
        assert!(queue.settle(None).moved);
        assert!(queue.saved("waits"));

        let mut opened = reopened(&store, id);
        assert!(opened.handed_over().is_empty(), "no agent has it");
        opened.settle_unasked("nobody to ask");
        assert_eq!(opened.recovered, [Back::from(held("waits"))], "with no word of an agent");
        opened.take_recovered().unwrap();
        opened.log(&mut writer);
        assert!(!any_held(&store, id), "the window has it");
    }

    /// What the disk refused is the window's still, and nothing here.
    #[test]
    fn a_prompt_the_disk_refused_is_not_held() {
        use std::sync::atomic::Ordering;
        let (store, id, mut writer) = log("queue-refused");
        let mut queue = Queue::default();
        store.faults().fail_commit.store(true, Ordering::SeqCst);
        let receipt = accept(&mut queue, "refused", Until::SessionTakes, &mut writer);
        assert!(receipt.wait().is_err());
        assert_eq!(queue.settle(None).refused.len(), 1);
        assert!(queue.awaiting().is_empty() && !queue.holds("refused"));
        store.faults().fail_commit.store(false, Ordering::SeqCst);
        queue.log(&mut writer);
        assert!(!any_held(&store, id));
    }

    /// A window that took a prompt back while its line was written has the
    /// text: refused then, whoever sent it is not given it a second time.
    #[test]
    fn a_prompt_taken_back_during_its_save_is_refused_to_nobody() {
        use std::sync::atomic::Ordering;
        let (store, _, mut writer) = log("queue-taken-back");
        let mut queue = Queue::default();
        store.faults().fail_commit.store(true, Ordering::SeqCst);
        let receipt = accept(&mut queue, "back", Until::SessionTakes, &mut writer);
        queue.give_back_awaiting();
        assert_eq!(queue.take_recovered().unwrap().text, "text of back");
        assert!(receipt.wait().is_err());
        assert!(queue.settle(None).refused.is_empty());
    }

    /// No agent is handed a prompt before the disk has it whom it goes to,
    /// and that moves no prompt past another.
    #[test]
    fn the_log_says_whom_a_prompt_goes_to_before_it_goes() {
        let (store, id, mut writer) = log("queue-handed");
        let mut queue = Queue::default();
        for waits in ["one", "two"] {
            accept(&mut queue, waits, Until::SessionTakes, &mut writer).wait().unwrap();
        }
        queue.settle(None);
        assert!(!queue.handed("one", &codex(), &mut writer));
        queue.saving("two").expect("the one behind it goes with it").wait().unwrap();
        queue.settle(None);
        assert!(queue.handed("one", &codex(), &mut writer));
        let other = Handed { session: Some("another".into()), ..codex() };
        assert_eq!(reopened(&store, id).handed_over(), [("one".into(), codex()), ("two".into(), codex())]);
        assert!(!queue.handed("one", &other, &mut writer), "it named another conversation");
    }

    /// Prompts joined into one are held until the one is: no crash finds
    /// both, or neither.
    #[test]
    fn a_prompt_takes_the_place_of_those_it_joins_in_one_line() {
        use std::sync::atomic::Ordering;
        let (store, id, mut writer) = log("queue-joins");
        let mut queue = Queue::default();
        for joins in ["one", "two"] {
            accept(&mut queue, joins, Until::SessionTakes, &mut writer).wait().unwrap();
        }
        queue.settle(None);
        queue.awaiting.clear();
        queue.await_session_first(held("joined"));
        store.faults().fail_commit.store(true, Ordering::SeqCst);
        queue.log(&mut writer);
        assert!(queue.first_save().unwrap().wait().is_err());
        queue.settle(None);
        let texts = |queue: &Queue| queue.metadata.pending.values().cloned().collect::<Vec<_>>();
        assert_eq!(texts(&reopened(&store, id)), ["text of one", "text of two"]);
        assert!(!queue.saved("joined") && queue.awaiting().len() == 1, "it waits for the disk");

        store.faults().fail_commit.store(false, Ordering::SeqCst);
        writer.write_now().unwrap();
        queue.log(&mut writer);
        queue.first_save().unwrap().wait().unwrap();
        queue.settle(None);
        assert!(queue.saved("joined"));
        assert_eq!(texts(&reopened(&store, id)), ["text of joined"]);
    }

    /// What the provider was handed and its agent had not read comes back to
    /// the Composer, in order, ahead of what waited for the turn; what it
    /// had read is history, and comes back nowhere.
    #[test]
    fn a_dead_session_gives_back_what_its_agent_had_not_read() {
        let mut queue = Queue::default();
        queue.metadata.after_turn.push_back(held("waits"));
        for id in ["read", "z", "a"] {
            queue.prepare(id, id);
        }
        queue.disconnect();
        assert_eq!(queue.listing(false).len(), 4, "they stand in the queue until it is known");
        let read = HashSet::from(["read".to_string()]);
        let unheard = queue.settle_gone(Readings { read, ..Readings::default() });
        assert_eq!(unheard, [Held { id: "read".into(), text: "read".into() }]);
        assert_eq!(back(&queue), ["z", "a", "text of waits"]);
    }

    /// A provider that keeps its own queue says after a restart what it
    /// still has. A steer it never read is in neither that nor its history.
    #[test]
    fn a_steer_its_provider_no_longer_has_comes_back() {
        let mut reopened = read(&["kept", "read", "lost"]);
        assert!(reopened.next_session_says(Provider::Codex, Some("conversation")));
        reopened.observe(QueueEvent::Started {
            historical: true,
            client_id: "read".into(),
            text: None,
        });
        let kept = || {
            QueueEvent::Snapshot(vec![QueuedPrompt {
                id: "native".into(),
                client_id: "kept".into(),
                text: "kept".into(),
            }])
        };
        reopened.observe(kept());
        assert_eq!(back(&reopened), ["lost"]);
        reopened.observe(kept());
        assert_eq!(reopened.recovered.len(), 1, "once");
    }

    /// A provider that cannot say what it still has leaves no prompt unseen,
    /// and one it turns out to have is taken from the Composer again.
    #[test]
    fn a_queue_that_cannot_be_listed_gives_its_prompts_back() {
        let mut reopened = read(&["kept", "taken"]);
        reopened.observe(QueueEvent::Unlisted { error: "no answer".into() });
        assert_eq!(back(&reopened), ["kept", "taken"]);
        let warned = |back: &Back| back.notice.as_ref().is_some_and(|said| said.ends_with("may already have it: no answer"));
        assert!(reopened.recovered.iter().all(warned));
        reopened.observe(QueueEvent::Snapshot(vec![QueuedPrompt {
            id: "native".into(),
            client_id: "kept".into(),
            text: "kept".into(),
        }]));
        assert_eq!(back(&reopened), ["taken"]);
        assert_eq!(reopened.items.len(), 1);
    }

    /// A list of what waits for the next turn says nothing of a steer, which
    /// the running one has.
    #[test]
    fn a_list_of_the_queue_keeps_the_steers() {
        let mut queue = Queue::default();
        queue.observe(QueueEvent::Accepted(QueuedPrompt {
            id: "steer:now".into(),
            client_id: "now".into(),
            text: "now".into(),
        }));
        queue.observe(QueueEvent::Snapshot(Vec::new()));
        assert_eq!(queue.items.len(), 1);
    }

    /// Whichever word of a take-back comes first, and whether Ferrite asked
    /// for it or not, the prompt is the Composer's from that word on: a crash
    /// between the two finds it held.
    #[test]
    fn a_prompt_its_provider_removed_is_never_nowhere() {
        let mut queue = Queue::default();
        for id in ["asked", "unasked"] {
            at_provider(&mut queue, id);
        }
        queue.cancellation(Some("asked"), Then::Restore { prepend: false }).unwrap();
        for id in ["asked", "unasked"] {
            queue.observe(QueueEvent::Removed { id: id.into() });
            assert!(queue.held().any(|(held, _)| held == id), "{id} is held");
        }
        queue.observe(QueueEvent::Cancelled { id: "asked".into(), cancelled: true, error: None });
        assert_eq!(back(&queue), ["asked", "unasked"], "each once");
    }

    /// A confirmed take-back becomes what was asked: dropped, back to the
    /// Composer, or out again at once.
    #[test]
    fn a_confirmed_take_back_does_what_it_was_for() {
        let mut queue = Queue::default();
        for (id, then) in [
            ("dropped", Then::Drop),
            ("restored", Then::Restore { prepend: true }),
            ("resent", Then::Resend),
        ] {
            at_provider(&mut queue, id);
            assert_eq!(queue.cancellation(Some(id), then).as_deref(), Some(id));
            queue.observe(QueueEvent::Cancelled {
                id: id.into(),
                cancelled: true,
                error: None,
            });
        }
        let restored = Back { prepend: true, ..Held { id: "restored".into(), text: "restored".into() }.into() };
        assert_eq!(queue.recovered, [restored], "under the id the log holds it by");
        assert_eq!(queue.resend, ["resent"]);
        assert!(queue.items.is_empty());
    }

    #[test]
    fn cancellation_race_never_restores_started_input_and_snapshot_owns_pending() {
        let mut queue = Queue::default();
        assert!(queue
            .observe(QueueEvent::Started {
                historical: true,
                client_id: "external-history".into(),
                text: Some("already imported".into())
            })
            .prompt
            .is_none());
        queue.prepare("client", "raw\n@/tmp/image.png");
        queue.observe(QueueEvent::Accepted(QueuedPrompt {
            id: "native".into(),
            client_id: "client".into(),
            text: "wire".into(),
        }));
        assert_eq!(
            queue
                .cancellation(None, Then::Restore { prepend: false })
                .as_deref(),
            Some("native")
        );
        queue.observe(QueueEvent::Snapshot(Vec::new()));
        assert!(
            !queue.pending(),
            "raw metadata is not another execution queue"
        );
        let started = queue.observe(QueueEvent::Started {
            historical: false,
            client_id: "client".into(),
            text: Some("wire".into()),
        });
        assert_eq!(started.prompt.as_deref(), Some("raw\n@/tmp/image.png"));
        queue.observe(QueueEvent::Cancelled {
            id: "native".into(),
            cancelled: false,
            error: None,
        });
        assert!(queue.recovered.is_empty());
        // Read back from its log, it knows what is history already.
        let mut reopened = read(&["crash-pending"]);
        let recovered = reopened.observe(QueueEvent::Started {
            historical: true,
            client_id: "crash-pending".into(),
            text: Some("wire".into()),
        });
        assert_eq!(recovered.prompt.as_deref(), Some("crash-pending"));
        assert!(recovered.historical);
        assert!(reopened
            .observe(QueueEvent::Started {
                historical: false,
                client_id: "client".into(),
                text: Some("wire".into())
            })
            .prompt
            .is_none());
    }
}

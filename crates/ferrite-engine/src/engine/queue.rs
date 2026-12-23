//! The operator's prompts no agent is known to have read: where each stands,
//! and that the Thread's log holds it (`HeldPrompts`). No dispatch logic.
//!
//! What it holds is written nowhere but in the log, by `log` alone, which
//! compares what is held now with what the log was last told. A prompt goes
//! to no agent before a sync has its line (`saved`).
use crate::store::{Receipt, Saved, ThreadWriter};
use ferrite_core::prompt_queue::{mint_prompt_id, Delivery, QueueItem};
use ferrite_core::thread_log::HeldPrompts;
use ferrite_core::{QueueEvent, QueuedPrompt};
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::io;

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
    /// Whoever sent it is told how that ends, and keeps it if it is refused.
    asked: bool,
    /// The held prompts it goes out in place of.
    replaces: Vec<String>,
}

/// How the lines that were on their way ended (`Queue::settle`).
#[derive(Default)]
pub(super) struct Settled {
    /// One is over, so what it held up can go on.
    pub moved: bool,
    /// Why a prompt whoever sent it keeps was refused.
    pub refused: Option<String>,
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
    /// What a provider that keeps its queue held when its Session went: its
    /// next snapshot says which of them it still has.
    #[serde(default)]
    unsettled: Vec<String>,
    /// The prompts the log holds, or will once it is written. A restart
    /// reads them back from there.
    #[serde(skip)]
    logged: IndexSet<String>,
    #[serde(skip)]
    saving: IndexMap<String, Saving>,
}
pub(super) struct Change {
    pub prompt: Option<String>,
    /// The client id `prompt` was queued under: the id it was sent as.
    pub client_id: Option<String>,
    pub historical: bool,
    pub notice: Option<String>,
}
impl Queue {
    /// The queue of a Thread read from a log that holds `held`: any of them
    /// may have gone to an agent, and `disconnect` finds out which was read.
    /// `sent` are the ids of its history's prompts.
    pub fn read(held: HeldPrompts<String>, sent: Vec<String>) -> Self {
        let pending: IndexMap<String, String> = held.into_iter().collect();
        Self {
            logged: pending.keys().cloned().collect(),
            metadata: Metadata { pending, consumed: sent, ..Metadata::default() },
            ..Self::default()
        }
    }

    /// The queue a restart carried, with what it carried beside it
    /// (`ThreadLive::awaiting`), over a log that holds `held`.
    pub fn carried(self, awaiting: VecDeque<Held>, held: HeldPrompts<String>) -> Self {
        let logged = held.into_iter().map(|(id, _)| id).collect();
        Self { awaiting, logged, ..self }
    }

    /// Hold `held`, which whoever sent it still has: until the receipt is
    /// settled it is not theirs to let go of, and refused, it is gone here.
    pub fn accept(&mut self, held: Held, until: Until, writer: &mut ThreadWriter) -> io::Result<Receipt> {
        self.log(writer);
        let receipt = writer.hold_prompt(&held.id, &held.text, Vec::new())?;
        self.logged.insert(held.id.clone());
        self.saving.insert(
            held.id.clone(),
            Saving { receipt: receipt.clone(), asked: true, replaces: Vec::new() },
        );
        match until {
            Until::TurnEnds => self.metadata.after_turn.push_back(held),
            Until::SessionTakes => self.awaiting.push_back(held),
        }
        Ok(receipt)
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
            .filter(|(id, _)| !self.logged.contains(*id))
            .map(|(id, text)| Held { id: id.clone(), text: text.clone() })
            .collect();
        let held: HashSet<&String> = self.held().map(|(id, _)| id).collect();
        let mut gone: Vec<String> = self.logged.iter().filter(|id| !held.contains(id)).cloned().collect();
        if new.is_empty() && gone.is_empty() || writer.failure().is_some() {
            return;
        }
        let last = new.len().saturating_sub(1);
        for (at, Held { id, text }) in new.into_iter().enumerate() {
            let replaces = if at == last { std::mem::take(&mut gone) } else { Vec::new() };
            let Ok(receipt) = writer.hold_prompt(&id, &text, replaces.clone()) else {
                return;
            };
            self.logged.retain(|logged| !replaces.contains(logged));
            self.logged.insert(id.clone());
            self.saving.insert(id, Saving { receipt, asked: false, replaces });
        }
        if !gone.is_empty() {
            self.logged.retain(|logged| !gone.contains(logged));
            writer.let_go_prompts(gone);
        }
    }

    /// Take what the disk said of the lines handed to it.
    pub fn settle(&mut self) -> Settled {
        let mut settled = Settled::default();
        let over: Vec<(String, Saved)> = self
            .saving
            .iter()
            .filter_map(|(id, saving)| Some((id.clone(), saving.receipt.poll()?)))
            .collect();
        for (id, saved) in over {
            let saving = self.saving.shift_remove(&id).expect("it was polled");
            settled.moved = true;
            let Err(why) = saved else {
                continue;
            };
            self.logged.shift_remove(&id);
            if saving.asked {
                self.awaiting.retain(|held| held.id != id);
                self.metadata.after_turn.retain(|held| held.id != id);
                self.recovered.retain(|back| back.id != id);
                settled.refused = Some(why);
            } else {
                // The log still holds what it was to replace.
                self.logged.extend(saving.replaces);
            }
        }
        settled
    }

    /// Whether the disk has prompt `id`, so that an agent may.
    pub fn saved(&self, id: &str) -> bool {
        self.logged.contains(id) && !self.saving.contains_key(id)
    }

    /// Whether any prompt waits for the disk alone to be over.
    pub fn saves(&self) -> bool {
        !self.saving.is_empty()
    }

    /// The save the oldest prompt still on its way to the disk waits for.
    pub fn first_save(&self) -> Option<&Receipt> {
        self.saving.first().map(|(_, saving)| &saving.receipt)
    }

    /// The save prompt `id` waits for, while it does.
    pub fn saving(&self, id: &str) -> Option<&Receipt> {
        self.saving.get(id).map(|saving| &saving.receipt)
    }

    /// Prompts handed to the provider's queue and not yet seen sent.
    pub fn holds_unsent(&self) -> bool {
        !self.metadata.pending.is_empty()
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
    /// The conversation its provider kept a queue with is gone, and the
    /// queue with it: what was in it goes back to the Composer.
    pub fn give_back_unsettled(&mut self) {
        for id in std::mem::take(&mut self.unsettled) {
            self.give_back_handed(&id);
        }
    }
    /// Give back a prompt handed to the provider that no agent will read.
    fn give_back_handed(&mut self, id: &str) {
        if let Some(text) = self.metadata.pending.shift_remove(id) {
            self.recovered.push(Back { text, prepend: false, id: id.into() });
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
        let held = [&mut self.metadata.after_turn, &mut self.awaiting].into_iter().find_map(|held| {
            let at = match target {
                Some(target) => held.iter().position(|held| held.id == target)?,
                None => held.len().checked_sub(1)?,
            };
            held.remove(at)
        })?;
        Some(held)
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
    /// provider is taking, then what it has queued. `folds`: its queue
    /// joins the running turn (`Session::queue_folds`).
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
        after_turn.chain(held).chain(sending).chain(queued).collect()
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
    }
    /// Remember `client_id` as picked up, so no start notice for it
    /// inserts its prompt again; only the newest are kept.
    fn consume(&mut self, client_id: &str) {
        self.metadata.consumed.push(client_id.into());
        while self.metadata.consumed.len() > 4096 {
            self.metadata.consumed.remove(0);
        }
    }
    /// The Session went, and with it the provider's queue, unless
    /// `provider_keeps` it. What the agent had not read goes back to the
    /// Composer. Answers what it did read before Ferrite heard so, which is
    /// history now: `read` picks those from what it is asked, by client id.
    pub fn disconnect(
        &mut self,
        provider_keeps: bool,
        read: impl FnOnce(&[String]) -> HashSet<String>,
    ) -> Vec<Held> {
        self.cancel = None;
        self.dropped.clear();
        self.admitting.clear();
        self.items.clear();
        let handed_over: Vec<_> = self.metadata.pending.keys().cloned().collect();
        let mut unheard = Vec::new();
        if provider_keeps {
            self.unsettled = handed_over;
        } else if !handed_over.is_empty() {
            let read = read(&handed_over);
            for (id, text) in std::mem::take(&mut self.metadata.pending) {
                if read.contains(&id) {
                    self.recorded(&id);
                    unheard.push(Held { id, text });
                } else {
                    self.recovered.push(Back { text, prepend: false, id });
                }
            }
        }
        self.recovered.extend(self.metadata.after_turn.drain(..).map(Back::from));
        unheard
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
                    self.raw(item);
                }
                self.items = items;
                for id in std::mem::take(&mut self.unsettled) {
                    if !self.items.iter().any(|item| item.client_id == id) {
                        self.give_back_handed(&id);
                    }
                }
            }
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
                // Cancellation lifecycle can precede its control response.
                if let Some(item) = self.items.iter().find(|item| item.id == id) {
                    self.metadata.pending.shift_remove(&item.client_id);
                }
                self.items.retain(|item| item.id != id);
            }
            QueueEvent::Cancelled {
                id,
                cancelled,
                error,
            } => {
                if self.dropped.remove(&id) {
                    return change;
                }
                if let Some(pending) = self.cancel.take() {
                    if pending.id == id && cancelled {
                        let item = self.items.iter().position(|item| item.id == id).map(|at| self.items.remove(at));
                        if let Some(item) = &item {
                            self.metadata.pending.shift_remove(&item.client_id);
                        }
                        match pending.then {
                            Then::Drop => {}
                            Then::Restore { prepend } => self.recovered.push(match &item {
                                Some(item) => Back::of_item(item, pending.text, prepend),
                                None => Back { text: pending.text, prepend, id: mint_prompt_id() },
                            }),
                            Then::Resend => self.resend.push(pending.text),
                        }
                    } else if pending.id != id {
                        self.cancel = Some(pending);
                    }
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
}

impl From<Held> for Back {
    fn from(held: Held) -> Self {
        Self { text: held.text, prepend: false, id: held.id }
    }
}

impl Back {
    /// `item`, taken back from its provider's queue as `text`.
    fn of_item(item: &QueuedPrompt, text: String, prepend: bool) -> Self {
        let id = if item.client_id.is_empty() { mint_prompt_id() } else { item.client_id.clone() };
        Self { text, prepend, id }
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
    use ferrite_core::provider::Provider;
    use ferrite_core::thread_log::Record;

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

    /// The queue of a log that holds `ids`, in that order.
    fn read(ids: &[&str]) -> Queue {
        let mut log = HeldPrompts::default();
        for id in ids {
            let record = Record::PromptHeld { id: (*id).into(), text: (*id).into(), replaces: Vec::new() };
            log.observe(&record, str::to_string);
        }
        Queue::read(log, vec!["client".into()])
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
        let receipt = queue.accept(held("waits"), Until::TurnEnds, &mut writer).unwrap();
        assert!(!queue.saved("waits"));
        receipt.wait().unwrap();
        assert!(queue.settle().moved);
        assert!(queue.saved("waits"));

        let mut opened = reopened(&store, id);
        assert!(opened.disconnect(false, |_| HashSet::new()).is_empty());
        assert_eq!(back(&opened), ["text of waits"]);
        opened.take_recovered().unwrap();
        opened.log(&mut writer);
        assert!(!reopened(&store, id).holds_unsent(), "the window has it");
    }

    /// What the disk refused is the window's still, and nothing here.
    #[test]
    fn a_prompt_the_disk_refused_is_not_held() {
        use std::sync::atomic::Ordering;
        let (store, id, mut writer) = log("queue-refused");
        let mut queue = Queue::default();
        store.faults().fail_commit.store(true, Ordering::SeqCst);
        let receipt = queue.accept(held("refused"), Until::SessionTakes, &mut writer).unwrap();
        assert!(receipt.wait().is_err());
        assert!(queue.settle().refused.is_some());
        assert!(queue.awaiting().is_empty() && !queue.holds("refused"));
        store.faults().fail_commit.store(false, Ordering::SeqCst);
        queue.log(&mut writer);
        assert!(!reopened(&store, id).holds_unsent());
    }

    /// Prompts joined into one are held until the one is: no crash finds
    /// both, or neither.
    #[test]
    fn a_prompt_takes_the_place_of_those_it_joins_in_one_line() {
        use std::sync::atomic::Ordering;
        let (store, id, mut writer) = log("queue-joins");
        let mut queue = Queue::default();
        for joins in ["one", "two"] {
            queue.accept(held(joins), Until::SessionTakes, &mut writer).unwrap().wait().unwrap();
        }
        queue.settle();
        queue.awaiting.clear();
        queue.await_session_first(held("joined"));
        store.faults().fail_commit.store(true, Ordering::SeqCst);
        queue.log(&mut writer);
        assert!(queue.first_save().unwrap().wait().is_err());
        queue.settle();
        let texts = |queue: &Queue| queue.metadata.pending.values().cloned().collect::<Vec<_>>();
        assert_eq!(texts(&reopened(&store, id)), ["text of one", "text of two"]);
        assert!(!queue.saved("joined") && queue.awaiting().len() == 1, "it waits for the disk");

        store.faults().fail_commit.store(false, Ordering::SeqCst);
        writer.write_now().unwrap();
        queue.log(&mut writer);
        queue.first_save().unwrap().wait().unwrap();
        queue.settle();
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
        let read = queue.disconnect(false, |asked| {
            assert_eq!(asked, ["read", "z", "a"]);
            HashSet::from(["read".to_string()])
        });
        assert_eq!(read, [Held { id: "read".into(), text: "read".into() }]);
        assert_eq!(back(&queue), ["z", "a", "text of waits"]);
    }

    /// A provider that keeps its own queue says after a restart what it
    /// still has. A steer it never read is in neither that nor its history.
    #[test]
    fn a_steer_its_provider_no_longer_has_comes_back() {
        let mut reopened = read(&["kept", "read", "lost"]);
        assert!(reopened.disconnect(true, |_| unreachable!("its provider says")).is_empty());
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
            queue.prepare(id, id);
            queue.observe(QueueEvent::Accepted(QueuedPrompt {
                id: id.into(),
                client_id: id.into(),
                text: id.into(),
            }));
            assert_eq!(queue.cancellation(Some(id), then).as_deref(), Some(id));
            queue.observe(QueueEvent::Cancelled {
                id: id.into(),
                cancelled: true,
                error: None,
            });
        }
        let restored = Back { text: "restored".into(), prepend: true, id: "restored".into() };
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

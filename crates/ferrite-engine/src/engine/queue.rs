//! Acknowledged native queue view and raw-input correlation; no dispatch logic.
use crate::store::Receipt;
use ferrite_core::disk::pump;
use ferrite_core::prompt_queue::{Delivery, QueueItem};
use ferrite_core::{QueueEvent, QueuedPrompt};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::io::{self, Write};
use std::path::PathBuf;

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

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Metadata {
    /// Prompts handed to the provider and not seen read, by client id,
    /// oldest first.
    pending: IndexMap<String, String>,
    consumed: Vec<String>,
    /// Prompts for once the running turn ends, oldest first, which no
    /// provider has seen. Saved, so a Server that dies gives them back.
    #[serde(default)]
    after_turn: VecDeque<Held>,
}

/// The queue as its file holds it: every prompt of the operator's that no
/// agent has read, so a Server that dies loses none.
#[derive(Serialize)]
struct Saving<'a> {
    #[serde(flatten)]
    metadata: &'a Metadata,
    awaiting: &'a VecDeque<Held>,
    recovered: &'a [(String, bool)],
}

#[derive(Default, Deserialize)]
struct Saved {
    #[serde(flatten)]
    metadata: Metadata,
    #[serde(default)]
    awaiting: VecDeque<Held>,
    #[serde(default)]
    recovered: Vec<(String, bool)>,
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
    path: PathBuf,
    /// The making of a new Thread's directory: before it is over nothing can
    /// be saved there, and `settle` saves what is queued by then.
    #[serde(skip)]
    making: Option<Receipt>,
    cancel: Option<Cancelling>,
    /// Prompts for the Composer, the first to go first, each ahead of its
    /// draft or not. Here until a window takes it (`take_recovered`).
    recovered: Vec<(String, bool)>,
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
    /// Why the saved queue could not be read, until said once: at the
    /// Thread's start, so never by the time a restart carries it.
    #[serde(skip)]
    unreadable: Option<String>,
}
pub(super) struct Change {
    pub prompt: Option<String>,
    /// The client id `prompt` was queued under: the id it was sent as.
    pub client_id: Option<String>,
    pub historical: bool,
    pub notice: Option<String>,
}
impl Queue {
    /// The queue of a new Thread, whose directory is there once `making` is
    /// over.
    pub fn new(path: PathBuf, making: Receipt) -> Self {
        Self { path, making: Some(making), ..Self::default() }
    }

    /// Save what was queued before the Thread's directory was made, once it
    /// is.
    pub fn settle(&mut self) {
        if !matches!(self.making.as_ref().and_then(Receipt::poll), Some(Ok(()))) {
            return;
        }
        self.making = None;
        if self.metadata != Metadata::default() || !self.awaiting.is_empty() || !self.recovered.is_empty() {
            self.save_or_log();
        }
    }

    /// The queue saved beside a Thread's log. A missing one is an empty
    /// queue; one that cannot be read starts empty too, but says so
    /// (`take_unreadable`) rather than drop what it held without a word.
    pub fn open(path: PathBuf) -> Self {
        pump::waits();
        let read: Result<Saved, String> = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(error) => Err(error.to_string()),
        };
        let (saved, unreadable) = match read {
            Ok(saved) => (saved, None),
            Err(error) => (Saved::default(), Some(error)),
        };
        let mut metadata = saved.metadata;
        // The Session they waited for is gone: they wait with the rest,
        // ahead of it, and `disconnect` gives them all back. One its
        // provider was being handed is among `pending` already.
        for held in saved.awaiting.into_iter().rev() {
            if !metadata.pending.contains_key(&held.id) {
                metadata.after_turn.push_front(held);
            }
        }
        Self {
            metadata,
            recovered: saved.recovered,
            unreadable,
            path,
            ..Self::default()
        }
    }

    /// The Notice an unreadable saved queue owes the operator, once.
    pub fn take_unreadable(&mut self) -> Option<String> {
        self.unreadable.take().map(|error| {
            format!(
                "the queued prompts saved for this Thread could not be read ({error}); \
                 the queue starts empty"
            )
        })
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
    /// Hold `held` until the running turn ends.
    pub fn wait(&mut self, held: Held) -> io::Result<()> {
        self.metadata.after_turn.push_back(held);
        self.save().inspect_err(|_| {
            self.metadata.after_turn.pop_back();
        })
    }
    pub fn after_turn(&self) -> &VecDeque<Held> {
        &self.metadata.after_turn
    }
    /// The turn ended: the oldest prompt that waited for that goes to the
    /// Session next.
    pub fn turn_over(&mut self) {
        self.awaiting.extend(self.metadata.after_turn.pop_front());
        self.save_or_log();
    }
    /// The prompts the Session cannot take yet, oldest first.
    pub fn awaiting(&self) -> &VecDeque<Held> {
        &self.awaiting
    }
    /// Hold `held` until the Session can take it, behind the others.
    pub fn await_session(&mut self, held: Held) {
        self.awaiting.push_back(held);
        self.save_or_log();
    }
    /// Hold `held` until the Session can take it, ahead of the others.
    pub fn await_session_first(&mut self, held: Held) {
        self.awaiting.push_front(held);
        self.save_or_log();
    }
    /// The queue a restart carried, with what it carried beside it
    /// (`ThreadLive::awaiting`).
    pub fn with_awaiting(self, awaiting: VecDeque<Held>) -> Self {
        Self { awaiting, ..self }
    }
    /// The Session took prompt `id`, or never will: it waits no longer.
    pub fn let_go(&mut self, id: &str) {
        let held = self.awaiting.len();
        self.awaiting.retain(|held| held.id != id);
        if self.awaiting.len() != held {
            self.save_or_log();
        }
    }
    /// Take out every prompt that waits for the Session.
    #[cfg(any(test, feature = "test-support"))]
    pub fn take_awaiting(&mut self) -> VecDeque<Held> {
        let awaiting = std::mem::take(&mut self.awaiting);
        if !awaiting.is_empty() {
            self.save_or_log();
        }
        awaiting
    }
    /// Every prompt that waits for the Session goes back to the Composer.
    pub fn give_back_awaiting(&mut self) {
        if !self.awaiting.is_empty() {
            self.recovered.extend(self.awaiting.drain(..).map(|held| (held.text, false)));
            self.save_or_log();
        }
    }
    /// Every prompt still queued goes back to the Composer, oldest first.
    /// The caller owes the provider a cancellation for each answered, as
    /// `flush` says.
    pub fn give_back_queued(&mut self) -> Vec<QueuedPrompt> {
        let held = self.awaiting.drain(..).chain(self.metadata.after_turn.drain(..)).map(|held| held.text);
        let texts = self.items.iter().map(|item| item.text.clone()).chain(held);
        self.recovered.extend(texts.map(|text| (text, false)));
        self.flush()
    }
    /// Give `text` back to the Composer, ahead of its draft when `prepend`.
    pub fn give_back(&mut self, text: String, prepend: bool) {
        self.recovered.push((text, prepend));
        self.save_or_log();
    }
    /// The prompts for the Composer, the first to go first.
    pub fn recovered(&self) -> &[(String, bool)] {
        &self.recovered
    }
    /// The Composer takes the first prompt given back: it is the window's.
    pub fn take_recovered(&mut self) -> Option<(String, bool)> {
        if self.recovered.is_empty() {
            return None;
        }
        let taken = self.recovered.remove(0);
        self.save_or_log();
        Some(taken)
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
        self.save_or_log();
        Some(held)
    }
    /// Whether a prompt went to the provider under client id `id`: queued,
    /// on its way into the queue, or picked up or sent as a turn.
    pub fn took(&self, id: &str) -> bool {
        self.metadata.pending.contains_key(id)
            || self.admitting.iter().any(|admitting| admitting == id)
            || self.metadata.consumed.iter().any(|consumed| consumed == id)
            || self.metadata.after_turn.iter().any(|held| held.id == id)
            || self.items.iter().any(|item| item.client_id == id)
    }
    pub fn prepare(&mut self, id: &str, text: &str) -> io::Result<()> {
        self.admitting.push(id.into());
        self.metadata.pending.insert(id.into(), text.into());
        self.save()
    }
    pub fn refused(&mut self, id: &str) {
        self.admitting.retain(|admitting| admitting != id);
        self.metadata.pending.shift_remove(id);
        self.save_or_log();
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
        self.save_or_log();
        items
    }
    /// A prompt sent as a turn of its own under `client_id`, already
    /// drawn: the provider's start notice for it (Codex keeps the id on
    /// its `userMessage`) is that same prompt, not a queued one starting.
    pub fn sent(&mut self, client_id: &str) {
        self.consume(client_id);
        self.let_go(client_id);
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
    /// Composer. Answers what it did read before Ferrite heard so: `read`
    /// picks those from what it is asked, by client id.
    pub fn disconnect(
        &mut self,
        provider_keeps: bool,
        read: impl FnOnce(&[String]) -> HashSet<String>,
    ) -> Vec<String> {
        self.cancel = None;
        self.dropped.clear();
        self.admitting.clear();
        self.items.clear();
        let handed_over: Vec<_> = self.metadata.pending.keys().cloned().collect();
        let mut unheard = Vec::new();
        let settles = !provider_keeps && !handed_over.is_empty();
        if provider_keeps {
            self.unsettled = handed_over;
        } else if settles {
            let read = read(&handed_over);
            for (id, text) in std::mem::take(&mut self.metadata.pending) {
                if read.contains(&id) {
                    self.consume(&id);
                    unheard.push(text);
                } else {
                    self.recovered.push((text, false));
                }
            }
        }
        let waited = std::mem::take(&mut self.metadata.after_turn);
        if settles || !waited.is_empty() {
            self.recovered.extend(waited.into_iter().map(|held| (held.text, false)));
            self.save_or_log();
        }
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
                    if self.items.iter().any(|item| item.client_id == id) {
                        continue;
                    }
                    if let Some(text) = self.metadata.pending.shift_remove(&id) {
                        self.recovered.push((text, false));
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
                    self.consume(&client_id);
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
                        match pending.then {
                            Then::Drop => {}
                            Then::Restore { prepend } => {
                                self.recovered.push((pending.text, prepend));
                            }
                            Then::Resend => self.resend.push(pending.text),
                        }
                        if let Some(item) = self.items.iter().find(|item| item.id == id) {
                            self.metadata.pending.shift_remove(&item.client_id);
                        }
                        self.items.retain(|item| item.id != id);
                    } else if pending.id != id {
                        self.cancel = Some(pending);
                    }
                }
                change.notice = error.or_else(|| (!cancelled).then(|| "Queued prompt already started or could not be cancelled; it was not restored.".into()));
            }
            QueueEvent::Failed { client_id, error } => {
                self.admitting.retain(|id| *id != client_id);
                if let Some(text) = self.metadata.pending.shift_remove(&client_id) {
                    self.recovered.push((text, false));
                }
                self.items.retain(|item| item.client_id != client_id);
                change.notice = Some(format!("native queue failed: {error}"));
            }
        }
        if let Err(error) = self.save() {
            change.notice = Some(format!("queue metadata could not be saved: {error}"));
        }
        change
    }
    /// `save`, where a failure refuses nothing: memory is right, and the
    /// file is behind until a later save, so a Server that dies before one
    /// gives back what the file says.
    fn save_or_log(&self) {
        if let Err(error) = self.save() {
            ferrite_core::log!(
                "queue {}: a change was not saved: {error}",
                self.path.display()
            );
        }
    }

    /// Saved beside and renamed over, behind a barrier: the queue is whole
    /// on disk before the rename can be, without waiting on the drive's
    /// cache for every prompt queued (ADR 0009).
    fn save(&self) -> io::Result<()> {
        if self.making.as_ref().is_some_and(|making| making.poll().is_none()) {
            return Ok(());
        }
        let temporary = self.path.with_extension("queue.tmp");
        #[cfg(any(test, feature = "test-support"))]
        let creating = ferrite_core::disk::slow::call(ferrite_core::disk::slow::Call::Create);
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec(&Saving {
            metadata: &self.metadata,
            awaiting: &self.awaiting,
            recovered: &self.recovered,
        })?)?;
        #[cfg(any(test, feature = "test-support"))]
        drop(creating);
        pump::excused(pump::Excuse::Queue, || ferrite_core::disk::sync_ordered(&file))?;
        std::fs::rename(temporary, &self.path)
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

    /// One id from held to queued; each stage says where the prompt stands.
    #[test]
    fn listing_names_each_prompt_by_one_id_and_its_delivery() {
        let path =
            std::env::temp_dir().join(format!("ferrite-queue-listing-{}.json", std::process::id()));
        let mut queue = Queue::open(path.clone());
        queue.await_session(Held {
            id: "held".into(),
            text: "later".into(),
        });
        queue.prepare("sending", "soon").unwrap();
        queue.prepare("steered", "now").unwrap();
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
        let _ = std::fs::remove_file(path);
    }
    /// What waits for its turn is on disk: a Server that died hands it back
    /// to the Composer when the Thread opens again.
    #[test]
    fn a_prompt_that_waits_for_its_turn_outlives_the_server() {
        let path =
            std::env::temp_dir().join(format!("ferrite-queue-waits-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let held = Held {
            id: "waits".into(),
            text: "then this".into(),
        };
        Queue::open(path.clone()).wait(held).unwrap();
        let mut reopened = Queue::open(path.clone());
        assert_eq!(reopened.listing(true)[0].delivery, Delivery::Queued);
        assert!(reopened.disconnect(false, |_| HashSet::new()).is_empty());
        assert_eq!(reopened.recovered, [("then this".to_string(), false)]);
        assert!(!Queue::open(path.clone()).pending(), "given back once");
        let _ = std::fs::remove_file(path);
    }
    /// What the provider was handed and its agent had not read comes back to
    /// the Composer, in order, ahead of what waited for the turn; what it
    /// had read is history, and comes back nowhere.
    #[test]
    fn a_dead_session_gives_back_what_its_agent_had_not_read() {
        let path =
            std::env::temp_dir().join(format!("ferrite-queue-dead-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut queue = Queue::open(path.clone());
        queue.wait(Held { id: "waits".into(), text: "waits".into() }).unwrap();
        for id in ["read", "z", "a"] {
            queue.prepare(id, id).unwrap();
        }
        let mut reopened = Queue::open(path.clone());
        let read = reopened.disconnect(false, |asked| {
            assert_eq!(asked, ["read", "z", "a"]);
            HashSet::from(["read".to_string()])
        });
        assert_eq!(read, ["read"]);
        let back = ["z", "a", "waits"].map(|text| (text.to_string(), false));
        assert_eq!(reopened.recovered, back);
        assert!(!Queue::open(path.clone()).holds_unsent(), "given back once");
        let _ = std::fs::remove_file(path);
    }

    /// A provider that keeps its own queue says after a restart what it
    /// still has. A steer it never read is in neither that nor its history.
    #[test]
    fn a_steer_its_provider_no_longer_has_comes_back() {
        let path =
            std::env::temp_dir().join(format!("ferrite-queue-kept-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut queue = Queue::open(path.clone());
        for id in ["kept", "read", "lost"] {
            queue.prepare(id, id).unwrap();
        }
        let mut reopened = Queue::open(path.clone());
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
        assert_eq!(reopened.recovered, [("lost".to_string(), false)]);
        reopened.observe(kept());
        assert_eq!(reopened.recovered.len(), 1, "once");
        let _ = std::fs::remove_file(path);
    }

    /// A confirmed take-back becomes what was asked: dropped, back to the
    /// Composer, or out again at once.
    #[test]
    fn a_confirmed_take_back_does_what_it_was_for() {
        let path =
            std::env::temp_dir().join(format!("ferrite-queue-then-{}.json", std::process::id()));
        let mut queue = Queue::open(path.clone());
        for (id, then) in [
            ("dropped", Then::Drop),
            ("restored", Then::Restore { prepend: true }),
            ("resent", Then::Resend),
        ] {
            queue.prepare(id, id).unwrap();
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
        assert_eq!(queue.recovered, [("restored".to_string(), true)]);
        assert_eq!(queue.resend, ["resent"]);
        assert!(queue.items.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cancellation_race_never_restores_started_input_and_snapshot_owns_pending() {
        let path =
            std::env::temp_dir().join(format!("ferrite-native-mirror-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut queue = Queue::open(path.clone());
        assert!(queue
            .observe(QueueEvent::Started {
                historical: true,
                client_id: "external-history".into(),
                text: Some("already imported".into())
            })
            .prompt
            .is_none());
        queue.prepare("client", "raw\n@/tmp/image.png").unwrap();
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
        queue.prepare("crash-pending", "raw recovered").unwrap();
        let mut reopened = Queue::open(path.clone());
        let recovered = reopened.observe(QueueEvent::Started {
            historical: true,
            client_id: "crash-pending".into(),
            text: Some("wire".into()),
        });
        assert_eq!(recovered.prompt.as_deref(), Some("raw recovered"));
        assert!(recovered.historical);
        assert!(reopened
            .observe(QueueEvent::Started {
                historical: false,
                client_id: "client".into(),
                text: Some("wire".into())
            })
            .prompt
            .is_none());
        let _ = std::fs::remove_file(path);
    }
}

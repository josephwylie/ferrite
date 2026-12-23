//! One open Thread as a window holds it (ADR 0025): an Activity built from
//! exactly the inputs the Engine applied, as its messages carry them, and
//! the Thread's state from its latest `thread` message. What `ThreadView`
//! reads, the window draws.

use std::collections::HashMap;
use std::time::Instant;

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, ActivityView, DecisionHandle, Subject,
};
use ferrite_core::digest::Digest;
use ferrite_core::pane_update::{event_changes_content, PaneUpdate};
use ferrite_core::protocol::{self, ServerMessage, ThreadState, WireInput};
use ferrite_core::transcript::Input;
use ferrite_core::ThreadId;

mod view;
pub use view::ThreadView;
use view::{Facts, HeldDigest};

pub(crate) struct Mirror {
    activity: Activity,
    /// What its Activity retains: the Engine's.
    limits: ActivityLimits,
    /// The Session generation the last `Connect` named: what attributed
    /// inputs are applied under, as the Engine applied them.
    generation: u64,
    /// The last input applied.
    pub(crate) seq: u64,
    facts: Option<Facts>,
    /// What every window reads of the Thread away from its Transcript.
    digest: Option<HeldDigest>,
    /// Whether this window streams the Thread's Activity (ADR 0032).
    watched: bool,
    /// Whether the Activity holds the stream: what a view reads first, the
    /// digest standing in until it does.
    loaded: bool,
    /// A history on its way, held until the whole has arrived: the Pane
    /// draws it at once, never its oldest pieces first.
    arriving: Option<Vec<WireInput>>,
    /// Server identities survive a history rebuild; local replay counters do not.
    decision_handles: HashMap<String, DecisionHandle>,
}

impl Mirror {
    fn new(limits: ActivityLimits) -> Self {
        Self {
            activity: Activity::new(limits),
            limits,
            generation: 0,
            seq: 0,
            facts: None,
            digest: None,
            watched: true,
            loaded: false,
            arriving: None,
            decision_handles: HashMap::new(),
        }
    }

    /// An empty Activity: what a history rebuilds from, and what a window
    /// holds of a Thread it lets go. It keeps what the digest said the
    /// Server holds of it, which no history carries.
    fn start_over(&mut self) {
        self.activity = Activity::new(self.limits);
        self.generation = 0;
        self.server_holds_from_digest();
    }

    /// What the Server holds of the Thread, its PR watches (ADR 0046) and
    /// its Delegates (ADR 0047), comes with its digest, never with its
    /// inputs.
    fn server_holds_from_digest(&mut self) {
        if let Some(held) = &self.digest {
            self.activity.set_watching(held.digest.watching.clone());
            self.activity.set_delegating(held.digest.delegating.clone());
        }
    }

    fn apply(&mut self, input: ActivityInput, update: &mut PaneUpdate) {
        let content_changed = match &input {
            ActivityInput::Main {
                input: Input::Event(event),
                ..
            } => event_changes_content(event),
            ActivityInput::Observe { event, .. } => {
                event_changes_content(&ferrite_core::SessionEvent::Activity(event.clone()))
            }
            ActivityInput::Main { .. }
            | ActivityInput::Replay(_)
            | ActivityInput::ReplayEvent(_)
            | ActivityInput::Running { .. } => true,
            _ => false,
        };
        if let ActivityInput::Connect { generation, .. } = input {
            self.generation = generation;
        }
        update.absorb(self.activity.apply(input), content_changed);
        self.restore_decision_handles(update);
    }

    fn restore_decision_handles(&mut self, update: &mut PaneUpdate) {
        for handle in self.decision_handles.values() {
            update.activity_changed |= self.activity.restore_decision_handle(handle);
        }
    }

    fn apply_wire(&mut self, input: &WireInput, at: Instant, update: &mut PaneUpdate) {
        if let Some(input) = protocol::incoming(input, self.generation, at) {
            self.apply(input, update);
        }
    }
}

/// The open Threads' mirrors, fed from the Engine's messages.
#[derive(Default)]
pub struct Mirrors {
    /// The boot of the Server every mirror's `seq` counts in; `None` for an
    /// Engine in this process. A resume names it, so a Server is never
    /// asked to resume from another boot's `seq`.
    boot: Option<String>,
    threads: std::collections::BTreeMap<ThreadId, Mirror>,
    /// What changed for each Pane since the window last asked.
    updates: Vec<PaneUpdate>,
    /// Threads whose Activity started over: every Block is new to the Pane.
    restarted: Vec<ThreadId>,
    /// A Session announced other models, or a Thread's model or effort
    /// moved, since the window last asked: an open model picker's ✓.
    models_changed: bool,
    /// Whether the Engine sends digests: only then can a window hold less
    /// than every open Thread whole.
    digested: bool,
    /// What each mirror's Activity retains: what the Engine's does, or the
    /// mirrors drift from it.
    limits: ActivityLimits,
}

impl Mirrors {
    /// No mirrors yet, each to retain what `limits` allow.
    pub(crate) fn retaining(limits: ActivityLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Attached to a Server on `boot_id`: on the boot the mirrors count in,
    /// a restart that handed the boot on included, they carry on; on any
    /// other they start over.
    pub(crate) fn attached_to(&mut self, boot_id: &str) {
        if self.boot.as_deref() != Some(boot_id) {
            *self = Self {
                boot: Some(boot_id.to_owned()),
                ..Self::retaining(self.limits)
            };
        }
    }

    /// Apply one message. `boot` is the Engine's clock zero on this side.
    pub fn receive(&mut self, message: ServerMessage, boot: Instant) {
        let limits = self.limits;
        match message {
            ServerMessage::History { thread, .. }
            | ServerMessage::HistoryEnd { thread, .. }
            | ServerMessage::Input { thread, .. }
            | ServerMessage::ToolDraft { thread, .. }
                if self
                    .threads
                    .get(&thread)
                    .is_some_and(|mirror| !mirror.watched) => {}
            ServerMessage::History {
                thread,
                after,
                inputs,
            } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                if after == 0 {
                    mirror.arriving = Some(Vec::new());
                }
                // A piece that does not follow the one held is the rest of
                // a history this window let go: it goes, and its end with it.
                match &mut mirror.arriving {
                    Some(arriving) if arriving.len() as u64 == after => arriving.extend(inputs),
                    _ => mirror.arriving = None,
                }
            }
            ServerMessage::HistoryEnd { thread, seq, live } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                if let Some(history) = mirror.arriving.take() {
                    mirror.start_over();
                    self.restarted.push(thread);
                    mirror.seq = seq;
                    mirror.loaded = true;
                    let update = updated(&mut self.updates, thread);
                    for input in &history {
                        mirror.apply_wire(input, boot, update);
                    }
                    for input in &live {
                        mirror.apply_wire(input, ferrite_core::clock::instant(), update);
                    }
                }
            }
            ServerMessage::Input {
                thread,
                seq,
                at_ms,
                input,
            } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                mirror.seq = seq;
                mirror.loaded = true;
                let update = updated(&mut self.updates, thread);
                mirror.apply_wire(&input, protocol::instant_at(at_ms, boot), update);
            }
            ServerMessage::ToolDraft {
                thread,
                id,
                name,
                input,
            } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                let update = updated(&mut self.updates, thread);
                mirror.apply(
                    ActivityInput::Main {
                        input: Input::Event(ferrite_core::SessionEvent::ToolDraft { id, name, input }),
                        at: ferrite_core::clock::instant(),
                    },
                    update,
                );
            }
            ServerMessage::Thread { state, .. } => {
                let thread = state.thread;
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                let facts = Facts::from(state);
                self.models_changed |= mirror.facts.as_ref().is_none_or(|before| {
                    (&before.models, &before.model, &before.effort)
                        != (&facts.models, &facts.model, &facts.effort)
                });
                mirror.facts = Some(facts);
                updated(&mut self.updates, thread).activity_changed = true;
            }
            ServerMessage::Digest { thread, digest } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                mirror.digest = Some(HeldDigest::of(digest, boot));
                mirror.server_holds_from_digest();
                self.digested = true;
                updated(&mut self.updates, thread).activity_changed = true;
            }
            ServerMessage::Decision { thread, handle, .. } => {
                let mirror = self
                    .threads
                    .entry(thread)
                    .or_insert_with(|| Mirror::new(limits));
                let handle: DecisionHandle = (&handle).into();
                mirror
                    .decision_handles
                    .insert(handle.request_id.clone(), handle);
                mirror.restore_decision_handles(updated(&mut self.updates, thread));
            }
            ServerMessage::DecisionClosed { thread, handle, .. } => {
                if let Some(mirror) = self.threads.get_mut(&thread) {
                    let handle: DecisionHandle = (&handle).into();
                    if mirror.decision_handles.get(&handle.request_id) == Some(&handle) {
                        mirror.decision_handles.remove(&handle.request_id);
                    }
                }
            }
            ServerMessage::Roster { roster, .. } => {
                self.threads
                    .retain(|thread, _| roster.open.contains(thread));
            }
            _ => {}
        }
    }

    /// A reconnect's snapshot precedes history and may already name a
    /// pending request. Keep those identities when the history resets Activity.
    pub(crate) fn restore_decisions(&mut self, pending: &[protocol::PendingEntry]) {
        for mirror in self.threads.values_mut() {
            mirror.decision_handles.clear();
        }
        for entry in pending {
            self.receive(
                ServerMessage::Decision {
                    thread: entry.thread,
                    subject: entry.subject.clone(),
                    handle: entry.handle.clone(),
                    decision: entry.decision.clone(),
                },
                ferrite_core::clock::instant(),
            );
        }
    }

    /// Each mirror's highlighter answers, as the Engine drains its own.
    pub(crate) fn drain_highlights(&mut self) {
        for (&thread, mirror) in &mut self.threads {
            let update = updated(&mut self.updates, thread);
            mirror.apply(ActivityInput::DrainHighlights, update);
        }
    }

    pub(crate) fn take_models_changed(&mut self) -> bool {
        std::mem::take(&mut self.models_changed)
    }

    /// What changed for each Pane since the last call.
    pub(crate) fn take_updates(&mut self) -> Vec<PaneUpdate> {
        for thread in std::mem::take(&mut self.restarted) {
            if let Some(mirror) = self.threads.get(&thread) {
                let update = updated(&mut self.updates, thread);
                update.dirty = mirror
                    .activity
                    .view()
                    .main()
                    .transcript()
                    .blocks()
                    .iter()
                    .map(|block| block.id)
                    .collect();
                update.activity_changed = true;
            }
        }
        std::mem::take(&mut self.updates)
            .into_iter()
            .filter(|update| {
                update.activity_changed || !update.dirty.is_empty() || !update.subjects.is_empty()
            })
            .collect()
    }

    /// The last input this window applied to a Thread: where a resume
    /// picks up. None for a Thread it does not hold: its history comes
    /// whole.
    pub fn seq(&self, thread: ThreadId) -> Option<u64> {
        self.threads
            .get(&thread)
            .filter(|mirror| mirror.watched && mirror.loaded)
            .map(|mirror| mirror.seq)
    }

    /// Where a Server's stream of `thread` picks up: after its `seq`, on
    /// the boot that counts it.
    pub(crate) fn resume(&self, thread: ThreadId) -> Option<protocol::Resume> {
        Some(protocol::Resume {
            boot_id: self.boot.clone()?,
            after: self.seq(thread)?,
        })
    }

    /// A Server's snapshot: whether it sends digests, and each open
    /// Thread's.
    pub(crate) fn attached(&mut self, digests: Option<Vec<protocol::ThreadDigest>>, boot: Instant) {
        self.digested = digests.is_some();
        for protocol::ThreadDigest { thread, digest } in digests.unwrap_or_default() {
            self.receive(ServerMessage::Digest { thread, digest }, boot);
        }
    }

    /// The Threads whose digest says the Server holds them at work.
    pub(crate) fn at_work(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.threads
            .iter()
            .filter(|(_, mirror)| {
                mirror
                    .digest
                    .as_ref()
                    .is_some_and(|held| held.digest.at_work)
            })
            .map(|(&thread, _)| thread)
    }

    /// Whether this window streams `thread` (`Mirrors::watch_only`): what
    /// an Engine in this process streams a fresh watch from.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn watched(&self, thread: ThreadId) -> bool {
        self.threads
            .get(&thread)
            .is_some_and(|mirror| mirror.watched)
    }

    /// Whether the Engine sends digests.
    pub(crate) fn digested(&self) -> bool {
        self.digested
    }

    /// Stream only these Threads: the rest let go of their Activity and
    /// read from their digests.
    pub(crate) fn watch_only(&mut self, watched: &[ThreadId]) {
        for (&thread, mirror) in &mut self.threads {
            let wanted = watched.contains(&thread);
            if mirror.watched && !wanted {
                mirror.start_over();
                mirror.seq = 0;
                mirror.loaded = false;
                mirror.arriving = None;
                updated(&mut self.updates, thread).activity_changed = true;
            }
            mirror.watched = wanted;
        }
    }

    /// Only these Threads are open: the rest go.
    pub(crate) fn retain(&mut self, open: &[ThreadId]) {
        self.threads.retain(|thread, _| open.contains(thread));
    }

    pub(crate) fn threads(&self) -> Vec<ThreadId> {
        self.threads.keys().copied().collect()
    }

    /// Whether a Draft's first send is starting this Thread.
    pub(crate) fn for_draft(&self, thread: ThreadId) -> bool {
        self.facts(thread).is_some_and(|facts| facts.for_draft)
    }

    /// Whether some Thread's binding waits on a fresh worktree listing.
    pub(crate) fn wants_listing(&self) -> bool {
        self.threads
            .values()
            .filter_map(|mirror| mirror.facts.as_ref())
            .any(|facts| facts.wants_listing)
    }

    /// Why a Subagent's history could not be read back, if it could not.
    pub(crate) fn history_error(&self, thread: ThreadId, subject: &Subject) -> Option<&str> {
        let mirror = self.threads.get(&thread)?;
        let Subject::Subagent(key) = mirror.activity.view().canonical_subject(subject) else {
            return None;
        };
        mirror
            .facts
            .as_ref()?
            .history_errors
            .get(key.as_str())
            .map(String::as_str)
    }

    fn facts(&self, thread: ThreadId) -> Option<&Facts> {
        self.threads.get(&thread)?.facts.as_ref()
    }

    pub fn view(&self, thread: ThreadId) -> Option<ThreadView<'_>> {
        let mirror = self.threads.get(&thread)?;
        Some(ThreadView {
            thread,
            activity: mirror.activity.view(),
            facts: mirror.facts.as_ref()?,
            stand_in: mirror.digest.as_ref().filter(|_| !mirror.loaded),
            digest: mirror.digest.as_ref().map(|held| &held.digest),
            loaded: mirror.loaded,
        })
    }
}

fn updated(updates: &mut Vec<PaneUpdate>, thread: ThreadId) -> &mut PaneUpdate {
    let index = match updates.iter().position(|update| update.thread == thread) {
        Some(index) => index,
        None => {
            updates.push(PaneUpdate::new(thread));
            updates.len() - 1
        }
    };
    &mut updates[index]
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::Mirrors;
    use ferrite_core::activity::ActivityInput;
    use ferrite_core::protocol::{self, Outgoing, ServerMessage, WireInput};
    use ferrite_core::transcript::Input;
    use ferrite_core::{SessionEvent, ThreadId};

    fn said(text: &str) -> WireInput {
        let input = ActivityInput::Main {
            input: Input::Event(SessionEvent::TextDelta {
                text: format!("{text}\n\n"),
            }),
            at: Instant::now(),
        };
        match protocol::outgoing(&input, None) {
            Outgoing::Input(input) => input,
            _ => unreachable!("a text delta crosses as an input"),
        }
    }

    fn shows(mirrors: &Mirrors, thread: ThreadId, text: &str) -> bool {
        mirrors.threads[&thread]
            .activity
            .view()
            .main()
            .transcript()
            .blocks()
            .iter()
            .any(|block| format!("{:?}", block.body).contains(text))
    }

    /// A window that lets a Thread go while its history crosses, and
    /// watches it again, draws none of the history it let go: its last
    /// pieces and end arrive ahead of the new history, and are dropped.
    #[test]
    fn a_history_let_go_while_crossing_draws_nothing() {
        let thread = ThreadId::new(1);
        let boot = Instant::now();
        let mut mirrors = Mirrors::default();
        mirrors.receive(
            ServerMessage::History {
                thread,
                after: 0,
                inputs: vec![said("oldest")],
            },
            boot,
        );
        mirrors.watch_only(&[]);
        mirrors.watch_only(&[thread]);
        mirrors.receive(
            ServerMessage::History {
                thread,
                after: 1,
                inputs: vec![said("tail of the old")],
            },
            boot,
        );
        mirrors.receive(
            ServerMessage::HistoryEnd {
                thread,
                seq: 2,
                live: Vec::new(),
            },
            boot,
        );
        assert!(!shows(&mirrors, thread, "tail of the old"));

        for (after, text) in [(0, "oldest"), (1, "latest")] {
            mirrors.receive(
                ServerMessage::History {
                    thread,
                    after,
                    inputs: vec![said(text)],
                },
                boot,
            );
        }
        mirrors.receive(
            ServerMessage::HistoryEnd {
                thread,
                seq: 2,
                live: Vec::new(),
            },
            boot,
        );
        assert!(shows(&mirrors, thread, "oldest") && shows(&mirrors, thread, "latest"));
    }
}

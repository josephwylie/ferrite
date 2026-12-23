//! Replay bases (ADR 0009): where the replay a window is sent may start, and
//! the earlier lines that must still come first. A base is a turn start far
//! enough back that the window's Activity retains nothing from before it; the
//! carry is what a full replay would know from there: the newest of each
//! latest-wins kind, and every identity a child was given.

use ferrite_core::thread_log::activity::{Execution, PersistedActivity};
use ferrite_core::thread_log::{PersistedProgress, Record};
use std::collections::{BTreeMap, VecDeque};

use super::Run;

/// Why a record before a base still matters to a replay from it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    /// Only the newest of a kind: the runtime it sets is latest-wins.
    Latest(&'static str),
    /// Only the newest of a kind for one child.
    Child(&'static str, String),
}

/// What a record means to a replay that starts after it.
enum Carry {
    Slot(Slot),
    /// A child's identity: every introduction and alias is kept.
    Identity,
    /// A full task (or background) list: the deltas before it are spent.
    Snapshot(&'static str),
    /// A task (or background) delta, folded onto the newest snapshot.
    Delta(&'static str),
    /// Content: what a replay needs only inside the retained window.
    None,
}

fn progress(event: &PersistedProgress) -> Carry {
    match event {
        PersistedProgress::Plan { .. } => Carry::Snapshot("plan"),
        PersistedProgress::PlanSteps { .. } | PersistedProgress::PlanSettled => {
            Carry::Delta("plan")
        }
        PersistedProgress::TasksSnapshot { .. } => Carry::Snapshot("tasks"),
        PersistedProgress::Task { .. } => Carry::Delta("tasks"),
        PersistedProgress::BackgroundSnapshot { .. } => Carry::Snapshot("background"),
        PersistedProgress::Background { .. } => Carry::Delta("background"),
        // These end with the turn they belong to; a compaction is a row.
        PersistedProgress::Phase { .. }
        | PersistedProgress::Tool { .. }
        | PersistedProgress::Compacted { .. } => Carry::None,
    }
}

/// The latest-wins runtime an execution event sets, by its kind.
fn execution(event: &Execution) -> Option<&'static str> {
    Some(match event {
        Execution::TokenUsage { .. } => "token_usage",
        Execution::ContextUsage { .. } => "context_usage",
        Execution::UsageDetails { .. } => "usage_details",
        Execution::TurnEnded { .. } => "turn_ended",
        Execution::TurnDiff { .. } => "turn_diff",
        _ => return None,
    })
}

fn classify(record: &Record) -> Carry {
    let latest = |kind| Carry::Slot(Slot::Latest(kind));
    match record {
        Record::Init { .. } => latest("init"),
        Record::ConversationReset { .. } => latest("reset"),
        Record::Handover { .. } => latest("handover"),
        Record::ModelChanged { .. } => latest("model_changed"),
        Record::TokenUsage { .. } => latest("token_usage"),
        Record::ContextUsage { .. } => latest("context_usage"),
        Record::UsageDetails { .. } => latest("usage_details"),
        Record::ContextDetails { .. } => latest("context_details"),
        Record::RunState { .. } => latest("run_state"),
        Record::TurnEnded { .. } => latest("turn_ended"),
        Record::TurnDiff { .. } => latest("turn_diff"),
        Record::Closed { .. } => latest("closed"),
        Record::ContentBoundary { over: Some(_), .. } => latest("session_over"),
        Record::ResumeAt { .. } => latest("resume_at"),
        Record::Progress { event } => progress(event),
        Record::Activity { observation, .. } => match observation {
            PersistedActivity::MainContent { event, .. } => match event {
                Execution::Progress { event } => progress(event),
                event => execution(event).map_or(Carry::None, latest),
            },
            PersistedActivity::BackgroundTurnEnded { .. } => latest("background_turn_ended"),
            PersistedActivity::Discovered { .. } | PersistedActivity::Alias { .. } => {
                Carry::Identity
            }
            PersistedActivity::Status { key, .. } => {
                Carry::Slot(Slot::Child("status", key.clone()))
            }
            PersistedActivity::Coverage { key, .. } => {
                Carry::Slot(Slot::Child("coverage", key.clone()))
            }
            PersistedActivity::Detached { key } => {
                Carry::Slot(Slot::Child("detached", key.clone()))
            }
            PersistedActivity::Content { key, event, .. }
            | PersistedActivity::HistoryContent { key, event, .. } => execution(event)
                .map_or(Carry::None, |kind| {
                    Carry::Slot(Slot::Child(kind, key.clone()))
                }),
            PersistedActivity::CompletionObservation { subject, .. } => match subject.key() {
                Some(key) => Carry::Slot(Slot::Child("completion", key.to_string())),
                None => Carry::None,
            },
        },
        _ => Carry::None,
    }
}

/// What a record costs Activity's Main window, in Activity's own measure:
/// a base must have at least twice the Main budget of this after it.
fn main_cost(record: &Record) -> u64 {
    let input = match record {
        Record::Facts { .. } | Record::Mark { .. } | Record::ResumeAt { .. } => return 0,
        Record::Activity { observation, .. } => match observation {
            // A retraction removes content; it adds none.
            PersistedActivity::MainContent {
                event: Execution::Retract { .. },
                ..
            } => return 0,
            PersistedActivity::MainContent { event, .. } => event.live().into_input(),
            _ => return 0,
        },
        record => record.input(),
    };
    ferrite_core::activity::input_bytes(&input) as u64
}

/// A turn start, and the lines before it that a replay from there needs
/// first, in log order.
#[derive(Debug, Clone)]
pub(super) struct Base {
    pub at: u64,
    pub carry: Vec<Run>,
}

/// One not yet far enough back.
#[derive(Debug)]
struct Candidate {
    base: Base,
    cost: u64,
}

/// Follows a log line by line and answers the newest base (`base`).
#[derive(Debug)]
pub(super) struct Bases {
    slots: BTreeMap<Slot, Run>,
    identity: Vec<Run>,
    snapshots: BTreeMap<&'static str, Run>,
    deltas: BTreeMap<&'static str, Vec<Run>>,
    /// Main cost of everything observed.
    cost: u64,
    /// Whether Main is mid-turn: a prompt then is queued, not a turn start.
    busy: bool,
    candidates: VecDeque<Candidate>,
    /// The Main cost a base must have after it.
    needed: u64,
}

impl Bases {
    /// `needed`: twice what a window's Activity retains of Main.
    pub(super) fn new(needed: u64) -> Self {
        Self {
            slots: BTreeMap::new(),
            identity: Vec::new(),
            snapshots: BTreeMap::new(),
            deltas: BTreeMap::new(),
            cost: 0,
            busy: false,
            candidates: VecDeque::new(),
            needed,
        }
    }

    /// The lines a replay starting now would need first.
    fn carry(&self) -> Vec<Run> {
        let mut carry: Vec<Run> = self
            .slots
            .values()
            .chain(&self.identity)
            .chain(self.snapshots.values())
            .chain(self.deltas.values().flatten())
            .copied()
            .collect();
        carry.sort_unstable();
        carry.dedup();
        carry
    }

    /// `record`, the line at `line`, comes next.
    pub(super) fn observe(&mut self, line: Run, record: &Record) {
        if matches!(record, Record::Prompt { .. }) && !self.busy {
            self.pass();
            let (at, carry) = (line.at, self.carry());
            self.candidates.push_back(Candidate {
                base: Base { at, carry },
                cost: self.cost,
            });
        }
        match record {
            Record::Prompt { .. } => self.busy = true,
            Record::TurnEnded { .. }
            | Record::Closed { .. }
            | Record::ContentBoundary { over: Some(_), .. }
            | Record::ConversationReset { .. } => self.busy = false,
            Record::Activity {
                observation:
                    PersistedActivity::MainContent {
                        event: Execution::TurnEnded { .. },
                        ..
                    },
                ..
            } => self.busy = false,
            // Every turn start so far may be one it dropped.
            Record::Rewind { .. } => self.candidates.clear(),
            _ => {}
        }
        self.cost += main_cost(record);
        self.note(line, record);
    }

    fn note(&mut self, at: Run, record: &Record) {
        match classify(record) {
            Carry::Slot(slot) => {
                self.slots.insert(slot, at);
            }
            Carry::Identity => self.identity.push(at),
            Carry::Snapshot(kind) => {
                self.snapshots.insert(kind, at);
                self.deltas.remove(kind);
            }
            Carry::Delta(kind) => self.deltas.entry(kind).or_default().push(at),
            Carry::None => {}
        }
    }

    /// The newest turn start with enough Main cost after it, if there is one.
    pub(super) fn base(&self) -> Option<Base> {
        let far = self.far_enough()?;
        Some(self.candidates[far].base.clone())
    }

    fn far_enough(&self) -> Option<usize> {
        let mut candidates = self.candidates.iter();
        candidates.rposition(|candidate| self.cost - candidate.cost >= self.needed)
    }

    /// Forget the turn starts before the newest that is far enough back.
    fn pass(&mut self) {
        if let Some(far) = self.far_enough() {
            self.candidates.drain(..far);
        }
    }
}

//! One Thread's attributed execution history and pending Decisions.
//!
//! Providers own wire attribution. This module owns presentation-independent
//! state; Main and each child cross the same transcript seam.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{mpsc::Receiver, Arc};
use std::time::{Duration, Instant, SystemTime};

use crate::provider::Provider;
use crate::transcript::{self, BlockId, Input, Lexer, Transcript, TurnState};
use crate::{Decision, SessionEvent, ToolResult, TurnOutcome};

mod decisions;
mod execution;
mod gone;
mod ids;
mod paged;
mod pass;
mod reader;
mod records;
mod subject;
mod tree;
mod view;

pub use execution::ExecutionEvent;
pub use gone::{Gone, RewindTarget};
use ids::Ids;
pub use paged::{Live, Roster};
pub use pass::{Carried, Effect, Pass, Standing, Took};
pub use reader::Reader;
pub use records::input_bytes;
use records::*;
use subject::*;
pub use view::{ActivityView, AgentView, SubjectView};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub struct AgentKey(String);

impl AgentKey {
    pub fn new(provider: Provider, root: &str, native: &str) -> Self {
        Self(serde_json::to_string(&(provider, root, native)).expect("string tuple serializes"))
    }
    pub fn from_stored(value: String) -> Self {
        Self(value)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn is_claudes(&self) -> bool {
        serde_json::from_str::<(Provider, String, String)>(&self.0)
            .is_ok_and(|(provider, ..)| provider == Provider::Claude)
    }
    /// The provider's own id this key was made from (`new`'s `native`):
    /// for a Claude agent, the tool call that started it.
    fn native(&self) -> Option<String> {
        #[cfg(test)]
        KEY_READS.set(KEY_READS.get() + 1);
        serde_json::from_str::<(serde_json::Value, String, String)>(&self.0)
            .ok()
            .map(|(_, _, native)| native)
    }
}

#[cfg(test)]
thread_local! {
    static KEY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize)]
pub enum Subject {
    Main,
    Subagent(AgentKey),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TranscriptCoverage {
    #[default]
    Unavailable,
    ToolActivity,
    /// Observed live messages; earlier/hidden history may be missing.
    Live,
    Partial,
    Complete,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentStatus {
    #[default]
    Unknown,
    Pending,
    Working,
    Waiting,
    Idle,
    Paused,
    Interrupted,
    Failed,
    Shutdown,
    NotFound,
    NotLoaded,
}

impl AgentStatus {
    /// How a turn ends when its agent comes to stand this way; `None` for a
    /// standing that ends no turn.
    pub fn turn_outcome(self) -> Option<TurnOutcome> {
        match self {
            Self::Idle => Some(TurnOutcome::Completed),
            Self::Interrupted | Self::Shutdown => Some(TurnOutcome::Interrupted),
            Self::Failed => Some(TurnOutcome::Error("Subagent failed".into())),
            _ => None,
        }
    }
}

/// A subagent's last finished run as its Server saw it end: how long it
/// took and, when its stamp can be read, the wall time it ended (T3's
/// `startedAt` and `completedAt`). Kept with the agent, not its transcript,
/// so it outlives the transcript's eviction and comes back on replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentRan {
    pub took: Duration,
    pub ended: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentInfo {
    pub key: AgentKey,
    pub parent: Option<Subject>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub coverage: TranscriptCoverage,
}

impl AgentInfo {
    pub fn new(key: AgentKey) -> Self {
        Self {
            key,
            parent: None,
            name: None,
            description: None,
            kind: None,
            coverage: TranscriptCoverage::Unavailable,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActivityEvent {
    Discovered(AgentInfo),
    Status {
        key: AgentKey,
        state: AgentStatus,
    },
    Content {
        key: AgentKey,
        id: Option<String>,
        event: ExecutionEvent,
    },
    /// Settled history read while connected; never changes current runtime state.
    HistoryContent {
        key: AgentKey,
        id: Option<String>,
        event: ExecutionEvent,
    },
    Coverage {
        key: AgentKey,
        coverage: TranscriptCoverage,
    },
    /// Provider metadata disproved membership of this child in the owning tree.
    Detached {
        key: AgentKey,
    },
    /// Main content with identity; do not also emit its unscoped equivalent.
    MainContent {
        id: Option<String>,
        event: ExecutionEvent,
    },
    /// Autonomous provider turn; settles Main but cannot release operator input.
    BackgroundTurnEnded {
        outcome: TurnOutcome,
        cost_usd: Option<f64>,
    },
    CompletionObservation {
        subject: Subject,
        elapsed_ms: u64,
        completed_at: String,
        /// The turn's token counts as observed; `None` in older logs.
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    /// None retains a visible connection-owned request with unresolved owner.
    Decision {
        subject: Option<Subject>,
        decision: Decision,
    },
    /// The provider acknowledged or rejected an asynchronously submitted answer.
    DecisionReply {
        id: String,
        error: Option<String>,
    },
    DecisionCancelled {
        id: String,
    },
    /// Explicit provider evidence that two provisional keys identify one child.
    Alias {
        from: AgentKey,
        to: AgentKey,
    },
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct DecisionHandle {
    pub generation: u64,
    pub serial: u64,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PendingDecision {
    pub handle: DecisionHandle,
    pub subject: Option<Subject>,
    pub decision: Decision,
    pub submitting: bool,
    pub reply_error: Option<String>,
}

/// Which running clocks a stop stops: a turn's end leaves background work's
/// running on to its handback.
#[derive(Clone, Copy)]
enum Timings {
    Foreground,
    All,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum ToolTiming {
    Running(#[serde(with = "crate::clock::carried")] Instant),
    Done(Duration),
}
impl ToolTiming {
    /// How long the call has run (live, off `clock::instant`, so a fixture
    /// freezes it) or ran.
    pub fn elapsed(&self) -> Duration {
        match self {
            Self::Running(at) => crate::clock::instant().saturating_duration_since(*at),
            Self::Done(total) => *total,
        }
    }

    /// The call ends at `at`, if it runs: how long it ran.
    fn stop(&mut self, at: Instant) -> Option<Duration> {
        let Self::Running(since) = *self else {
            return None;
        };
        let ran = at.saturating_duration_since(since);
        *self = Self::Done(ran);
        Some(ran)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ActivityInput {
    Main {
        input: Input,
        at: Instant,
    },
    Observe {
        generation: u64,
        event: ActivityEvent,
        at: Instant,
    },
    Replay(Input),
    ReplayEvent(ActivityEvent),
    Connect {
        generation: u64,
        at: Instant,
    },
    Disconnect {
        at: Instant,
    },
    /// A question that waited already as this Activity was opened, which its
    /// history says all there is to say of.
    Pending {
        subject: Option<Subject>,
        decision: Decision,
    },
    /// The turn that runs in this Subject has its prompt: what a window that
    /// attaches is told, once a `Connect` has ended what its log ran.
    Prompted(Subject),
    AnswerSubmitted {
        handle: DecisionHandle,
    },
    Answered {
        handle: DecisionHandle,
        allowed: bool,
        at: Instant,
    },
    RestoreTimings {
        subject: Subject,
        timings: HashMap<String, Duration>,
    },
    /// How long the turn of `subject` that runs at `at` has run, and the
    /// calls it has open, each with how long: what a replay of the log
    /// cannot say.
    Running {
        subject: Subject,
        turn: Option<Duration>,
        calls: HashMap<String, Duration>,
        at: Instant,
    },
    /// Keep this projection resident before replaying its stored content.
    Retain(Subject),
    /// Forget only the rendered projection; identity/runtime/Decisions survive.
    Evict(Subject),
    DrainHighlights,
}

impl ActivityInput {
    /// A Session starts now.
    pub fn connect(generation: u64) -> Self {
        let at = crate::clock::instant();
        Self::Connect { generation, at }
    }

    /// No Session is there any more.
    pub fn disconnect() -> Self {
        let at = crate::clock::instant();
        Self::Disconnect { at }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ActivityLimits {
    pub max_children: usize,
    pub blocks_per_subject: usize,
    pub content_bytes_per_subject: usize,
    pub dedup_ids_per_subject: usize,
}
impl ActivityLimits {
    /// Nothing falls away.
    pub const NONE: Self = Self {
        max_children: usize::MAX,
        blocks_per_subject: usize::MAX,
        content_bytes_per_subject: usize::MAX,
        dedup_ids_per_subject: usize::MAX,
    };
}

impl Default for ActivityLimits {
    fn default() -> Self {
        Self {
            max_children: 128,
            blocks_per_subject: 2000,
            content_bytes_per_subject: 4 * 1024 * 1024,
            dedup_ids_per_subject: 8192,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ActivityUpdate {
    pub changed: Vec<Subject>,
    pub blocks: Vec<(Subject, transcript::Update)>,
    /// What was live and taken, and what Ferrite said of it: the Store logs it.
    pub accepted: Vec<ActivityEvent>,
    /// Duration of this input's accepted live tool completion, for persistence.
    /// It survives removal of the completed clock from the transcript cache.
    pub completed_tool_duration: Option<Duration>,
    /// The calls this ended with no result, whose they are and how long each
    /// ran, for persistence too.
    pub stopped: Vec<(Subject, String, Duration)>,
    pub main_turn_ended: bool,
    /// A live Main turn ended this frame and settled Main — the root
    /// signal, or an autonomous turn's end that was not undone by a
    /// foreground operator turn. `main_turn_ended` is the narrower fact
    /// that releases operator input; this one is what Notifications reads.
    pub main_settled: bool,
    pub attention_changed: bool,
    pub order_changed: bool,
    pub rejected: bool,
    /// What this ended that no other line says: what a live Session that is
    /// over still ran (`Input::Retired`, `Input::Revived`), or Main's wait on
    /// a question that was taken back (`SessionEvent::RunState`).
    pub over: Option<Input>,
    pub redirects: Vec<(AgentKey, AgentKey)>,
}


/// What an Activity holds that its log does not: each subject's runtime
/// (what `replay_event` keeps across a rebuild), the pending Decisions
/// under their handles, and the Session generation it hears. A restart
/// carries it to an Activity
/// replayed from the same log (`Activity::restore_runtime`), which then
/// reads as the one it was taken from.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ActivityRuntime {
    generation: u64,
    connected: bool,
    next_decision: u64,
    main: RuntimeState,
    agents: Vec<(AgentKey, RuntimeState)>,
    pending: Vec<PendingDecision>,
    /// The calls still being written, which the log has nothing of.
    #[serde(default)]
    drafts: Vec<Draft>,
}

/// A call of Main's still being written (`SessionEvent::ToolDraft`).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Draft {
    id: String,
    name: String,
    input: serde_json::Value,
}

struct AgentState {
    info: AgentInfo,
    state: SubjectState,
    discovered: u64,
    last_heard: u64,
    /// Whether this agent sorted as working when the order was last settled.
    sorted_working: bool,
    ran: Option<AgentRan>,
}

impl AgentState {
    /// Working agents sort first; see `Activity::settle_order`.
    fn working(&self) -> bool {
        self.state.fresh && self.state.status == AgentStatus::Working
    }
}

pub struct Activity {
    main: SubjectState,
    agents: BTreeMap<AgentKey, AgentState>,
    aliases: BTreeMap<AgentKey, AgentKey>,
    /// `aliases` inverted: each key the aliases resolve to, with every key
    /// that resolves to it.
    aliased_by: BTreeMap<AgentKey, Vec<AgentKey>>,
    /// Main's subagents, working first, each group in discovery order.
    order: Vec<AgentKey>,
    /// An agent arrived, a parent or alias moved, or a reset emptied the tree
    /// since the order was last settled. Set only where the tree changes.
    tree_changed: bool,
    pending: Vec<PendingDecision>,
    limits: ActivityLimits,
    generation: u64,
    next_decision: u64,
    sequence: u64,
    connected: bool,
    limited: bool,
    /// It lives on from pages (`Activity::open`).
    paged: bool,
    /// It folds one page by itself (`Activity::alone`), whose lines the
    /// whole Thread took.
    alone: bool,
    /// Where the last line it was told of stands in the log (`hear`).
    said: u64,
    /// What the Server's PR watching holds of the Thread (ADR 0046): not
    /// the provider's word, so no input carries it. Its owner sets it
    /// (`set_watching`): the Engine from the Thread's watches, a window
    /// from the digest.
    watching: crate::pull_request::Watching,
    /// What the Server holds of the Delegates the Thread started (ADR
    /// 0047), set as `watching` is (`set_delegating`).
    delegating: crate::delegate::Delegating,
}

impl Default for Activity {
    fn default() -> Self {
        Self::new(ActivityLimits::default())
    }
}

impl Activity {
    pub fn new(limits: ActivityLimits) -> Self {
        Self {
            main: SubjectState::new(limits, false),
            agents: BTreeMap::new(),
            aliases: BTreeMap::new(),
            aliased_by: BTreeMap::new(),
            order: Vec::new(),
            tree_changed: false,
            pending: Vec::new(),
            limits,
            generation: 0,
            next_decision: 0,
            sequence: 0,
            connected: false,
            limited: false,
            paged: false,
            alone: false,
            said: 0,
            watching: Default::default(),
            delegating: Default::default(),
        }
    }

    /// Say what the Server's watching holds of the Thread. Answers whether
    /// it moved.
    pub fn set_watching(&mut self, watching: crate::pull_request::Watching) -> bool {
        let moved = self.watching != watching;
        self.watching = watching;
        moved
    }

    /// Say what the Server holds of the Thread's Delegates. Answers whether
    /// it moved.
    pub fn set_delegating(&mut self, delegating: crate::delegate::Delegating) -> bool {
        let moved = self.delegating != delegating;
        self.delegating = delegating;
        moved
    }

    pub fn view(&self) -> ActivityView<'_> {
        ActivityView { activity: self }
    }

    /// What this Activity holds beyond its log (`ActivityRuntime`).
    pub fn runtime(&self) -> ActivityRuntime {
        ActivityRuntime {
            generation: self.generation,
            connected: self.connected,
            next_decision: self.next_decision,
            main: RuntimeState::capture(&self.main),
            agents: self
                .agents
                .iter()
                .map(|(key, agent)| (key.clone(), RuntimeState::capture(&agent.state)))
                .collect(),
            pending: self.pending.clone(),
            drafts: self.main.drafts().collect(),
        }
    }

    /// Take up `runtime` over this Activity's replay of the same log, with
    /// no `Connect` between: a connect would retire what runs.
    pub fn restore_runtime(&mut self, runtime: ActivityRuntime) {
        self.generation = runtime.generation;
        self.connected = runtime.connected;
        self.next_decision = runtime.next_decision;
        for draft in runtime.drafts {
            let Draft { id, name, input } = draft;
            let draft = Input::Event(SessionEvent::ToolDraft { id, name, input });
            let (at, limits) = (crate::clock::instant(), self.limits);
            self.main
                .append(draft, None, None, self.sequence, at, true, limits);
        }
        runtime.main.restore(&mut self.main);
        for (key, state) in runtime.agents {
            if let Some(agent) = self.agents.get_mut(&key) {
                state.restore(&mut agent.state);
            }
        }
        self.pending = runtime.pending;
        self.tree_changed = true;
        self.settle_order();
    }

    /// A window rebuilds Activity without the requests already answered on
    /// the Server. Its local counter cannot recover their serials, so bind
    /// each live request to the exact handle the Server supplied.
    pub fn restore_decision_handle(&mut self, handle: &DecisionHandle) -> bool {
        if handle.generation != self.generation {
            return false;
        }
        let Some(pending) = self.pending.iter_mut().find(|pending| {
            pending.handle.generation == handle.generation
                && pending.handle.request_id == handle.request_id
        }) else {
            return false;
        };
        self.next_decision = self.next_decision.max(handle.serial);
        if pending.handle == *handle {
            return false;
        }
        pending.handle = handle.clone();
        true
    }

    pub fn apply(&mut self, input: ActivityInput) -> ActivityUpdate {
        debug_assert!(!self.paged, "it hears by place (`hear`)");
        self.sequence = self.sequence.wrapping_add(1);
        self.take(input)
    }

    /// Take `input`, which `sequence` orders among all others.
    fn take(&mut self, input: ActivityInput) -> ActivityUpdate {
        let mut update = self.take_in(input);
        for subject in update.changed.clone() {
            if let Some(state) = self.state_mut(&subject) {
                let stopped = std::mem::take(&mut state.stopped).into_iter();
                let stopped = stopped.map(|(call, ran)| (subject.clone(), call, ran));
                update.stopped.extend(stopped);
            }
        }
        update
    }

    fn take_in(&mut self, input: ActivityInput) -> ActivityUpdate {
        let mut update = match input {
            ActivityInput::Main { input, at } => self.main_input(input, at, true),
            ActivityInput::Observe {
                generation,
                event,
                at,
            } => {
                if !self.connected || generation != self.generation {
                    return ActivityUpdate {
                        rejected: true,
                        ..ActivityUpdate::default()
                    };
                }
                self.event(event, at, true)
            }
            ActivityInput::Replay(input) => self.replay(input),
            ActivityInput::ReplayEvent(event) => self.replay_event(event),
            ActivityInput::Connect { generation, at } => {
                self.generation = generation;
                self.connected = true;
                self.session_over(Input::Retired, at, true)
            }
            ActivityInput::Disconnect { at } => {
                self.connected = false;
                self.session_over(Input::Retired, at, true)
            }
            ActivityInput::Pending { subject, decision } => self.pending(subject, decision),
            ActivityInput::Prompted(subject) => {
                if let Some(state) = self.state_mut(&subject) {
                    state.transcript.mark_prompted();
                }
                ActivityUpdate {
                    changed: vec![subject],
                    ..ActivityUpdate::default()
                }
            }
            ActivityInput::AnswerSubmitted { handle } => {
                if let Some(pending) = self.pending.iter_mut().find(|p| p.handle == handle) {
                    pending.submitting = true;
                    pending.reply_error = None;
                }
                ActivityUpdate {
                    attention_changed: true,
                    ..ActivityUpdate::default()
                }
            }
            ActivityInput::Answered {
                handle,
                allowed,
                at,
            } => self.answered(handle, allowed, at),
            ActivityInput::RestoreTimings { subject, timings } => {
                let connected = self.connected;
                if let Some(state) = self.state_mut(&subject) {
                    let mut timings_changed = false;
                    for (id, elapsed) in timings {
                        if state.retained
                            && (!connected || !state.timings.contains_key(&id))
                            && !matches!(state.timings.get(&id), Some(ToolTiming::Running(_)))
                            && !matches!(state.timings.get(&id), Some(ToolTiming::Done(total)) if *total == elapsed)
                        {
                            state.timings.insert(id, ToolTiming::Done(elapsed));
                            timings_changed = true;
                        }
                    }
                    if timings_changed {
                        state.timings_revision = state.timings_revision.saturating_add(1);
                    }
                    ActivityUpdate {
                        changed: vec![subject],
                        ..ActivityUpdate::default()
                    }
                } else {
                    ActivityUpdate {
                        rejected: true,
                        ..ActivityUpdate::default()
                    }
                }
            }
            ActivityInput::Running { subject, turn, calls, at } => {
                let Some(state) = self.state_mut(&subject) else {
                    return ActivityUpdate {
                        rejected: true,
                        ..ActivityUpdate::default()
                    };
                };
                let since = |elapsed| at.checked_sub(elapsed).unwrap_or(at);
                if let Some(elapsed) = turn {
                    state.transcript.resume_turn(since(elapsed));
                }
                let mut blocks = transcript::Update::default();
                for (call, elapsed) in calls {
                    if let Some(resumed) = state.transcript.resume_tool(&call) {
                        blocks.dirty.extend(resumed.dirty);
                        state.timings.insert(call, ToolTiming::Running(since(elapsed)));
                    }
                }
                state.timings_revision = state.timings_revision.saturating_add(1);
                ActivityUpdate {
                    changed: vec![subject.clone()],
                    blocks: vec![(subject, blocks)],
                    ..ActivityUpdate::default()
                }
            }
            ActivityInput::Retain(subject) => self.retain(subject),
            ActivityInput::Evict(subject) => self.evict(subject),
            ActivityInput::DrainHighlights => self.drain_highlights(),
        };
        update.order_changed |= self.settle_order();
        update
    }

    /// Hear one thing a log says again.
    fn replay(&mut self, input: Input) -> ActivityUpdate {
        match input {
            Input::Event(SessionEvent::Activity(event)) => self.replay_event(event),
            input => self.main_input(input, crate::clock::instant(), false),
        }
    }

    fn replay_event(&mut self, event: ActivityEvent) -> ActivityUpdate {
        let subject = match &event {
            ActivityEvent::Content { key, .. }
            | ActivityEvent::HistoryContent { key, .. }
            | ActivityEvent::Status { key, .. } => Some(Subject::Subagent(self.resolve(key))),
            ActivityEvent::MainContent { .. }
            | ActivityEvent::BackgroundTurnEnded { .. }
            | ActivityEvent::CompletionObservation {
                subject: Subject::Main,
                ..
            } => Some(Subject::Main),
            ActivityEvent::CompletionObservation { subject, .. } => Some(subject.clone()),
            _ => None,
        };
        let previous = if self.connected {
            subject
                .as_ref()
                .and_then(|subject| self.state_mut(subject))
                .map(|state| RuntimeState::capture(state))
        } else {
            None
        };
        let update = self.event(event, crate::clock::instant(), false);
        if let (Some(previous), Some(subject)) = (previous, subject) {
            if let Some(state) = self.state_mut(&subject) {
                previous.restore(state);
            }
        }
        update
    }

    fn retain(&mut self, subject: Subject) -> ActivityUpdate {
        let Subject::Subagent(key) = self.resolve_subject(&subject) else {
            return ActivityUpdate::default();
        };
        self.ensure_agent(key.clone());
        if self.agents[&key].state.retained {
            return ActivityUpdate::default();
        }
        let mut update = ActivityUpdate::default();
        // The selected view can always be retained, even with a zero configured
        // background-cache budget. Decisions are stored outside these caches.
        if let Some(evict) = self
            .agents
            .iter()
            .filter(|(candidate, agent)| **candidate != key && agent.state.retained)
            .min_by_key(|(_, agent)| (agent.working(), agent.discovered))
            .map(|(candidate, _)| candidate.clone())
        {
            update = self.evict(Subject::Subagent(evict));
        }
        let agent = self.agents.get_mut(&key).expect("retained child exists");
        agent.state.retained = true;
        agent.state.truncated = false;
        agent.state.seen = Ids::default();
        agent.state.coverage = TranscriptCoverage::Partial;
        update.changed.push(Subject::Subagent(key));
        update
    }

    fn evict(&mut self, subject: Subject) -> ActivityUpdate {
        let Subject::Subagent(key) = self.resolve_subject(&subject) else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        let Some(agent) = self.agents.get_mut(&key) else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        agent.state.records.clear();
        agent.state.bytes = 0;
        agent.state.seen = Ids::default();
        agent.state.retained = false;
        // Keep only clocks that began before eviction and are still running.
        // Release the completed entries and their table allocation with history.
        agent
            .state
            .timings
            .retain(|_, timing| matches!(timing, ToolTiming::Running(_)));
        agent.state.timings.shrink_to_fit();
        agent.state.truncated = true;
        agent.state.coverage = TranscriptCoverage::Partial;
        let blocks = agent.state.rebuild(self.limits);
        let subject = Subject::Subagent(key);
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Whether what is heard tells how the Thread stands: live, or from its
    /// log as it is read whole. A replay into a connected Thread is of
    /// before all it holds.
    fn is_now(&self, live: bool) -> bool {
        live || !self.connected
    }

    /// Nothing of the last Session runs any more, as `over` says.
    fn session_over(&mut self, over: Input, at: Instant, live: bool) -> ActivityUpdate {
        let mut changed = vec![Subject::Main];
        self.main.fresh = false;
        self.main.busy = false;
        self.main.stop_timings(at, Timings::All);
        let main = self.main.retire(over.clone(), self.sequence);
        let mut ended = main.ended || !self.main.stopped.is_empty();
        let mut blocks = vec![(Subject::Main, main.update)];
        for (key, agent) in &mut self.agents {
            agent.state.fresh = false;
            agent.state.busy = false;
            agent.state.stop_timings(at, Timings::All);
            let retired = agent.state.retire(Input::Retired, self.sequence);
            ended |= retired.ended || !agent.state.stopped.is_empty();
            blocks.push((Subject::Subagent(key.clone()), retired.update));
            changed.push(Subject::Subagent(key.clone()));
        }
        let attention_changed = !self.pending.is_empty();
        self.pending.clear();
        ActivityUpdate {
            changed,
            blocks,
            attention_changed,
            over: (live && ended).then_some(over),
            ..ActivityUpdate::default()
        }
    }

    fn main_input(&mut self, input: Input, at: Instant, live: bool) -> ActivityUpdate {
        if let Input::Event(SessionEvent::ConversationReset { session_id }) = input {
            return self.conversation_reset(session_id, at, live);
        }
        if matches!(input, Input::Retired | Input::Revived) {
            return self.session_over(input, at, live);
        }
        if let Input::Rewind { prompt, dropped } = input {
            let blocks = self.main.rewind(prompt, dropped, self.sequence);
            return ActivityUpdate {
                changed: vec![Subject::Main],
                blocks: vec![(Subject::Main, blocks)],
                ..ActivityUpdate::default()
            };
        }
        if let Input::Event(SessionEvent::DecisionRequested { decision }) = input {
            return self.event(
                ActivityEvent::Decision {
                    subject: Some(Subject::Main),
                    decision,
                },
                at,
                live,
            );
        }
        if let Input::Event(SessionEvent::Activity(event)) = input {
            return self.event(event, at, live);
        }
        if let Input::Event(SessionEvent::ControlRefused {
            control: crate::SessionControl::SetPermissionMode { .. },
            message,
        }) = input
        {
            let mut update = ActivityUpdate::default();
            if live {
                let notice = ExecutionEvent::Notice { text: message };
                self.say(&Subject::Main, notice, at, &mut update);
            }
            return update;
        }
        // Its line says it as content, and it is heard as its line is. One read
        // from a log is of a line that says no content: a switch.
        if let (Input::Notice(text), true) = (&input, live) {
            let notice = ExecutionEvent::Notice { text: text.clone() };
            return self.execution(Subject::Main, None, notice, at, live, false);
        }
        // A wake starts a Main turn as the operator's prompt does.
        let prompt = matches!(input, Input::Prompt(_) | Input::Wake(_));
        let previous_busy = self.main.busy;
        let ended = matches!(input, Input::Event(SessionEvent::TurnEnded { .. }));
        let closed = matches!(input, Input::Event(SessionEvent::Closed { .. }));
        let mut update = ActivityUpdate {
            changed: vec![Subject::Main],
            completed_tool_duration: live
                .then(|| self.main.completed_tool_duration(&input, at))
                .flatten(),
            main_turn_ended: live && ended,
            main_settled: live && ended,
            ..ActivityUpdate::default()
        };
        if live && ended {
            self.remove_subject_decisions(&Subject::Main, &mut update);
        }
        // A prompt a replay adds to a connected Thread is of before.
        self.main.past = prompt && !self.is_now(live);
        let blocks = self
            .main
            .append(input, None, None, self.sequence, at, live, self.limits);
        self.main.past = false;
        if prompt {
            self.main.busy = previous_busy;
        }
        update.blocks.push((Subject::Main, blocks));
        // After the append: the transcript must see the close while its turn
        // is still running, so a mid-turn close ends that turn as failed.
        // A replay hears the close too, and nothing runs on after it either.
        if closed && self.is_now(live) {
            let invalid = self.session_over(Input::Retired, at, false);
            update.changed.extend(invalid.changed);
            update.blocks.extend(invalid.blocks);
            update.attention_changed |= invalid.attention_changed;
            self.connected &= !live;
        }
        update
    }

    fn conversation_reset(
        &mut self,
        session_id: String,
        at: Instant,
        live: bool,
    ) -> ActivityUpdate {
        let mut changed = vec![Subject::Main];
        let mut evicted: Vec<_> = self
            .main
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        for key in self.agents.keys() {
            changed.push(Subject::Subagent(key.clone()));
        }
        let model = self.main.transcript.model().unwrap_or_default().to_owned();
        self.main = SubjectState::new(self.limits, self.main.placed);
        let blocks = self.main.append(
            Input::Event(SessionEvent::Init { session_id, model }),
            None,
            None,
            self.sequence,
            at,
            live,
            self.limits,
        );
        evicted.extend(blocks.evicted);
        self.agents.clear();
        self.aliases.clear();
        self.aliased_by.clear();
        self.tree_changed = true;
        self.pending.clear();
        self.limited = false;
        ActivityUpdate {
            changed,
            blocks: vec![(Subject::Main, transcript::Update { evicted, ..blocks })],
            attention_changed: true,
            ..ActivityUpdate::default()
        }
    }

    fn event(&mut self, event: ActivityEvent, at: Instant, live: bool) -> ActivityUpdate {
        let mut update = ActivityUpdate::default();
        if self.only_a_call(&event) {
            update.rejected = true;
            return update;
        }
        match &event {
            ActivityEvent::Discovered(info) => {
                let key = self.resolve(&info.key);
                if self.would_cycle(&key, info.parent.as_ref()) {
                    update.rejected = true;
                    return update;
                }
                if !self.ensure_agent(key.clone()) {
                    update.rejected = true;
                    return update;
                }
                let agent = self.agents.get_mut(&key).expect("ensured child");
                if let Some(parent) = info
                    .parent
                    .as_ref()
                    .filter(|parent| agent.info.parent.as_ref() != Some(*parent))
                {
                    agent.info.parent = Some(parent.clone());
                    self.tree_changed = true;
                }
                if info.name.is_some() {
                    agent.info.name.clone_from(&info.name);
                }
                if info.description.is_some() {
                    agent.info.description.clone_from(&info.description);
                }
                if info.kind.is_some() {
                    agent.info.kind.clone_from(&info.kind);
                }
                if info.coverage != TranscriptCoverage::Unavailable {
                    agent.info.coverage = info.coverage;
                    agent.state.coverage = info.coverage;
                }
                update.changed.push(Subject::Subagent(key));
            }
            ActivityEvent::Status { key, state } => {
                let key = self.resolve(key);
                if !self.ensure_agent(key.clone()) {
                    update.rejected = true;
                    return update;
                }
                let subject = Subject::Subagent(key.clone());
                let agent = self.agents.get_mut(&key).expect("ensured child");
                let settled = agent.state.last_status == Some(*state);
                agent.state.tell(*state);
                agent.state.fresh = live && *state != AgentStatus::NotLoaded;
                agent.state.busy =
                    live && matches!(state, AgentStatus::Working | AgentStatus::Pending);
                if matches!(state, AgentStatus::Working | AgentStatus::Pending)
                    && agent.state.transcript.progress().phase.is_none()
                {
                    let works = Input::Event(SessionEvent::Progress {
                        event: crate::progress::ProgressEvent::Phase {
                            phase: crate::progress::Phase::Working,
                            detail: String::new(),
                        },
                    });
                    let blocks = agent.state.apply_at(works, at);
                    update.blocks.push((subject.clone(), blocks));
                }
                if !settled {
                    if let Some(outcome) = state.turn_outcome() {
                        let blocks = agent.state.append(
                            Input::Event(SessionEvent::TurnEnded {
                                outcome,
                                cost_usd: None,
                            }),
                            None,
                            None,
                            self.sequence,
                            at,
                            live,
                            self.limits,
                        );
                        // Keep provider distinctions after the Transcript consumes the outcome.
                        agent.state.tell(*state);
                        update.blocks.push((subject.clone(), blocks));
                    }
                }
                if !matches!(
                    state,
                    AgentStatus::Working | AgentStatus::Pending | AgentStatus::Waiting
                ) {
                    agent.state.stop_timings(at, Timings::All);
                    let blocks = agent.state.retire(Input::Retired, self.sequence).update;
                    if !blocks.dirty.is_empty() {
                        update.blocks.push((subject.clone(), blocks));
                    }
                }
                if live
                    && matches!(
                        state,
                        AgentStatus::Idle
                            | AgentStatus::Interrupted
                            | AgentStatus::Failed
                            | AgentStatus::Shutdown
                            | AgentStatus::NotFound
                    )
                {
                    self.remove_subject_decisions(&subject, &mut update);
                }
                update.changed.push(subject);
            }
            ActivityEvent::HistoryContent { key, id, event } => {
                let key = self.resolve(key);
                self.ensure_agent(key.clone());
                let state = &mut self.agents.get_mut(&key).expect("ensured child").state;
                let old = RuntimeState::capture(state);
                state.past = true;
                update = self.execution(
                    Subject::Subagent(key.clone()),
                    id.clone(),
                    event.clone(),
                    at,
                    false,
                    false,
                );
                let state = &mut self.agents.get_mut(&key).expect("ensured child").state;
                state.past = false;
                old.restore(state);
            }
            ActivityEvent::Coverage { key, coverage } => {
                let key = self.resolve(key);
                self.ensure_agent(key.clone());
                let agent = self.agents.get_mut(&key).expect("ensured child");
                agent.info.coverage = *coverage;
                agent.state.coverage = *coverage;
                update.changed.push(Subject::Subagent(key));
            }
            ActivityEvent::Detached { key } => {
                let key = self.resolve(key);
                if let Some(agent) = self.agents.get_mut(&key) {
                    agent.info.parent = None;
                    self.tree_changed = true;
                    agent.state.fresh = false;
                    agent.state.busy = false;
                    agent.state.coverage = TranscriptCoverage::Unavailable;
                    agent.state.stop_timings(at, Timings::All);
                    let blocks = agent.state.retire(Input::Retired, self.sequence).update;
                    update.blocks.push((Subject::Subagent(key.clone()), blocks));
                    update.changed.push(Subject::Subagent(key));
                }
            }
            ActivityEvent::Content { key, id, event } => {
                let key = self.resolve(key);
                if !self.ensure_agent(key.clone()) {
                    update.rejected = true;
                    return update;
                }
                update = self.execution(
                    Subject::Subagent(key),
                    id.clone(),
                    event.clone(),
                    at,
                    live,
                    true,
                );
            }
            ActivityEvent::MainContent { id, event } => {
                update = self.execution(Subject::Main, id.clone(), event.clone(), at, live, true);
            }
            ActivityEvent::BackgroundTurnEnded { outcome, cost_usd } => {
                let preserve_foreground = self.main.transcript.prompted();
                let runtime = preserve_foreground.then(|| RuntimeState::capture(&self.main));
                let pending = self.pending.clone();
                self.main.past = preserve_foreground;
                update = self.execution(
                    Subject::Main,
                    None,
                    ExecutionEvent::TurnEnded {
                        outcome: outcome.clone(),
                        cost_usd: *cost_usd,
                    },
                    at,
                    live,
                    false,
                );
                self.main.past = false;
                self.pending = pending;
                if let Some(runtime) = runtime {
                    let stopped = std::mem::take(&mut self.main.stopped);
                    runtime.restore(&mut self.main);
                    // A call it ended all the same runs no longer.
                    for (call, ran) in stopped {
                        let tool = self.main.transcript.tool(&call);
                        if !tool.is_some_and(|tool| tool.state == transcript::ToolState::Running) {
                            self.main.timings.insert(call.clone(), ToolTiming::Done(ran));
                            self.main.stopped.push((call, ran));
                        }
                    }
                    update.main_settled = false;
                }
                update.attention_changed = false;
            }
            ActivityEvent::CompletionObservation {
                subject,
                elapsed_ms,
                completed_at,
                input_tokens,
                output_tokens,
            } => {
                let subject = self.resolve_subject(subject);
                if let Subject::Subagent(key) = &subject {
                    self.ensure_agent(key.clone());
                    if let Some(agent) = self.agents.get_mut(key) {
                        agent.ran = Some(AgentRan {
                            took: Duration::from_millis(*elapsed_ms),
                            ended: crate::clock::parse_stamp(completed_at),
                        });
                    }
                }
                let sequence = self.sequence;
                let limits = self.limits;
                let Some(state) = self.state_mut(&subject) else {
                    update.rejected = true;
                    return update;
                };
                let blocks = state.append(
                    Input::CompletionObservation {
                        elapsed_ms: *elapsed_ms,
                        completed_at: completed_at.clone(),
                        input_tokens: *input_tokens,
                        output_tokens: *output_tokens,
                        account: None,
                    },
                    None,
                    None,
                    sequence,
                    at,
                    live,
                    limits,
                );
                update.changed.push(subject.clone());
                update.blocks.push((subject, blocks));
            }
            ActivityEvent::Decision { subject, decision } => {
                if !live {
                    return update;
                }
                let subject = subject
                    .as_ref()
                    .map(|subject| self.resolve_subject(subject));
                if let Some(index) = self
                    .pending
                    .iter()
                    .position(|pending| pending.decision.id == decision.id)
                {
                    let existing = &mut self.pending[index];
                    if existing.subject.is_none() && subject.is_some() {
                        existing.subject = subject.clone();
                    }
                    existing.decision = decision.clone();
                    let owner = existing.subject.clone();
                    update.attention_changed = true;
                    if let Some(owner) = owner {
                        if let Subject::Subagent(key) = &owner {
                            self.ensure_agent(key.clone());
                        }
                        self.refresh_waiting(&owner);
                        if let Some(state) = self.state_mut(&owner) {
                            state.fresh = true;
                        }
                        update.changed.push(owner);
                    }
                    return update;
                }
                self.wait_on(subject.clone(), decision.clone());
                if let Some(subject) = subject {
                    if !decision.blocks_execution() {
                        let text = decision.description.clone();
                        self.say(&subject, ExecutionEvent::Notice { text }, at, &mut update);
                    }
                    self.ask(subject, decision.clone(), at, &mut update);
                }
                update.attention_changed = true;
            }
            ActivityEvent::DecisionReply { id, error } => {
                if live {
                    if let Some(pending) = self.pending.iter_mut().find(|p| p.decision.id == *id) {
                        if let Some(error) = error {
                            pending.submitting = false;
                            pending.reply_error = Some(error.clone());
                            update.attention_changed = true;
                        } else {
                            let handle = pending.handle.clone();
                            return self.answered(handle, true, at);
                        }
                    }
                }
            }
            ActivityEvent::DecisionCancelled { id } => {
                if live {
                    let owners: Vec<_> = self
                        .pending
                        .iter()
                        .filter(|pending| &pending.decision.id == id)
                        .filter_map(|pending| {
                            let waited = pending.decision.blocks_execution();
                            Some((pending.subject.clone()?, waited))
                        })
                        .collect();
                    let before = self.pending.len();
                    self.pending.retain(|pending| &pending.decision.id != id);
                    update.attention_changed = before != self.pending.len();
                    for (subject, waited) in owners {
                        if waited && !self.asks(&subject) {
                            self.withdrawn(&subject, at, &mut update);
                        }
                        update.changed.push(subject);
                    }
                }
            }
            ActivityEvent::Alias { from, to } => update = self.alias(from, to),
        }
        // Which of two names was heard last decides how they join: a replay
        // must know it as the live Thread did.
        if !update.rejected && self.is_now(live) {
            let key = match &event {
                ActivityEvent::Content { key, .. } | ActivityEvent::Status { key, .. } => Some(key),
                _ => None,
            };
            if let Some(key) = key {
                let key = self.resolve(key);
                if let Some(agent) = self.agents.get_mut(&key) {
                    agent.last_heard = self.sequence;
                }
            }
            if live {
                update.accepted.push(event);
            }
        }
        update
    }

    fn execution(
        &mut self,
        subject: Subject,
        id: Option<String>,
        event: ExecutionEvent,
        at: Instant,
        live: bool,
        root_signal: bool,
    ) -> ActivityUpdate {
        let sequence = self.sequence;
        let limits = self.limits;
        let ended = matches!(event, ExecutionEvent::TurnEnded { .. });
        let Some(state) = self.state_mut(&subject) else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        if let ExecutionEvent::Retract { ids } = &event {
            let blocks = state.retract(ids, limits);
            return ActivityUpdate {
                changed: vec![subject.clone()],
                blocks: vec![(subject, blocks)],
                ..ActivityUpdate::default()
            };
        }
        if id.as_ref().is_some_and(|id| state.retracted.contains(id)) {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        }
        if let Some(delivery) = delivery_id(&event, id.as_deref()) {
            if !state.seen.insert(&delivery, limits.dedup_ids_per_subject) {
                return ActivityUpdate {
                    rejected: true,
                    ..ActivityUpdate::default()
                };
            }
        }
        if state.coverage == TranscriptCoverage::Unavailable {
            state.coverage = TranscriptCoverage::Live;
        }
        let mut completed_tool_duration = None;
        let blocks = match event {
            ExecutionEvent::TextSnapshot { text } => {
                state.snapshot(id, text, false, sequence, at, live, limits)
            }
            ExecutionEvent::ThinkingSnapshot { text } => {
                state.snapshot(id, text, true, sequence, at, live, limits)
            }
            event => {
                let stream = match &event {
                    ExecutionEvent::TextDelta { .. } => id.clone().map(|id| (id, false)),
                    ExecutionEvent::ThinkingDelta { .. }
                    | ExecutionEvent::ReasoningSummaryDelta { .. } => {
                        id.clone().map(|id| (id, true))
                    }
                    _ => None,
                };
                let input = event.into_input();
                if live {
                    completed_tool_duration = state.completed_tool_duration(&input, at);
                }
                state.append(input, stream, id, sequence, at, live, limits)
            }
        };
        let mut update = ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject.clone(), blocks)],
            completed_tool_duration,
            main_turn_ended: live && root_signal && ended && subject == Subject::Main,
            main_settled: live && ended && subject == Subject::Main,
            ..ActivityUpdate::default()
        };
        if live && ended {
            self.remove_subject_decisions(&subject, &mut update);
        }
        self.refresh_waiting(&subject);
        update
    }

    /// Whether `event` names an agent nothing has shown to be one.
    /// Ferrite once took a Claude call's heartbeat for an agent's word, and
    /// logs keep what it wrote then: a key with nothing said of it, the
    /// heartbeat, and the end of the call's own task. An agent's first word,
    /// its work or a fact about it is none of these, and introduces it.
    fn only_a_call(&self, event: &ActivityEvent) -> bool {
        let key = match event {
            ActivityEvent::Discovered(info) if *info == AgentInfo::new(info.key.clone()) => {
                &info.key
            }
            ActivityEvent::Status { key, state }
                if !matches!(
                    state,
                    AgentStatus::Pending | AgentStatus::Working | AgentStatus::Waiting
                ) =>
            {
                key
            }
            ActivityEvent::Content { key, event, .. }
            | ActivityEvent::HistoryContent { key, event, .. }
                if matches!(
                    event,
                    ExecutionEvent::Notice { .. }
                        | ExecutionEvent::Progress {
                            event: crate::progress::ProgressEvent::Tool { .. }
                        }
                ) =>
            {
                key
            }
            ActivityEvent::CompletionObservation {
                subject: Subject::Subagent(key),
                ..
            } => key,
            _ => return false,
        };
        !self.alone && !self.agents.contains_key(&self.resolve(key)) && key.is_claudes()
    }

    fn ensure_agent(&mut self, key: AgentKey) -> bool {
        if self.agents.contains_key(&key) {
            return true;
        }
        let retained = self
            .agents
            .values()
            .filter(|agent| agent.state.retained)
            .count()
            < self.limits.max_children;
        let mut state = SubjectState::new(self.limits, self.main.placed);
        state.retained = retained;
        state.hidden = self.paged;
        if !retained {
            state.truncated = true;
            state.coverage = TranscriptCoverage::Partial;
            self.limited = true;
        }
        self.agents.insert(
            key.clone(),
            AgentState {
                info: AgentInfo::new(key),
                state,
                discovered: self.sequence,
                last_heard: 0,
                sorted_working: false,
                ran: None,
            },
        );
        self.tree_changed = true;
        true
    }


    fn state_mut(&mut self, subject: &Subject) -> Option<&mut SubjectState> {
        match subject {
            Subject::Main => Some(&mut self.main),
            Subject::Subagent(key) => {
                let key = self.resolve(key);
                self.agents.get_mut(&key).map(|agent| &mut agent.state)
            }
        }
    }


    fn drain_highlights(&mut self) -> ActivityUpdate {
        fn drain(state: &mut SubjectState) -> transcript::Update {
            let mut update = transcript::Update::default();
            while let Ok(answer) = state.highlights.try_recv() {
                update = merge_updates(update, state.transcript.apply(answer));
            }
            update
        }
        let mut update = ActivityUpdate::default();
        let main = drain(&mut self.main);
        if !main.dirty.is_empty() {
            update.changed.push(Subject::Main);
            update.blocks.push((Subject::Main, main));
        }
        for (key, agent) in &mut self.agents {
            let blocks = drain(&mut agent.state);
            if !blocks.dirty.is_empty() {
                let subject = Subject::Subagent(key.clone());
                update.changed.push(subject.clone());
                update.blocks.push((subject, blocks));
            }
        }
        update
    }
}

#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod retention_tests;
#[cfg(test)]
mod running_tests;


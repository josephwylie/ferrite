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

mod gone;
mod ids;
mod paged;
mod pass;
mod reader;

pub use gone::RewindTarget;
use ids::Ids;
pub use paged::{Roster, ToldIds};
pub use pass::{Carried, Effect, Heard, Pass, Standing};
pub use reader::Reader;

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

/// Deliberately nonrecursive: execution cannot initialize or close a Session.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecutionEvent {
    Progress {
        event: crate::progress::ProgressEvent,
    },
    ContentBoundary,
    ReasoningSummaryPart {
        item_id: String,
        summary_index: u64,
        text: String,
        snapshot: bool,
    },
    ToolOutputDelta {
        id: String,
        text: String,
    },
    FileChanges {
        id: String,
        edits: Vec<crate::FileEdit>,
    },
    TurnDiff {
        turn_id: String,
        diff: String,
    },
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ReasoningSummaryDelta {
        text: String,
        summary_index: u64,
    },
    /// Completed block. Content.id identifies the delivery frame, not message.id.
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    /// Authoritative completed item. Content.id matches the delta stream/item.
    TextSnapshot {
        text: String,
    },
    ThinkingSnapshot {
        text: String,
    },
    /// Removes previously attributed content by its provider-owned identity.
    Retract {
        ids: Vec<String>,
    },
    Prompt {
        text: String,
    },
    Notice {
        text: String,
    },
    /// The operator's answer to a Decision that held the work.
    Answered {
        allowed: bool,
        tool_name: String,
    },
    ToolStarted {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolCompleted {
        id: String,
        output: String,
        is_error: bool,
        result: ToolResult,
    },
    TurnEnded {
        outcome: TurnOutcome,
        cost_usd: Option<f64>,
    },
    TokenUsage {
        total_tokens: u64,
        input_tokens: u64,
        cached_input_tokens: u64,
        output_tokens: u64,
        reasoning_output_tokens: u64,
        context_window: Option<u64>,
    },
    ContextUsage {
        total_tokens: u64,
        context_window: Option<u64>,
    },
    UsageDetails {
        details: crate::UsageDetails,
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
    },
    Disconnect,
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

struct Record {
    sequence: u64,
    /// This prompt joined a turn that had one.
    steer: bool,
    /// Its Session ended inside a turn here (`SubjectState::cuts_turn`).
    cut_turn: bool,
    /// Said of what is over (`SubjectState::past`).
    past: bool,
    /// The last of the deltas that joined it.
    last: u64,
    stream: Option<(String, bool)>, // item identity, thinking versus answer
    content_id: Option<String>,
    input: Input,
    bytes: usize,
    /// Order among this Subject's records, renumbered by every rebuild.
    serial: u64,
    /// The newest Block this record wrote. Trimming the record drops every
    /// Block up to the newest that any trimmed record wrote.
    reach: Option<BlockId>,
    /// Set once two names of the Subject join, on what settled one of them:
    /// what of the other it did not end.
    spares: Option<transcript::Spared>,
    /// What of its turn ran after it.
    turn_state: TurnState,
}

impl Record {
    /// Another name of the Subject joins at `join`, which started `calls`.
    /// `turn_state`: what of its turn ran once the line at a place was heard.
    fn spare(&mut self, calls: &BTreeSet<String>, turn_state: impl Fn(u64) -> TurnState, join: u64) {
        match &mut self.input {
            Input::Retired | Input::Event(SessionEvent::TurnEnded { .. }) => {
                let spares = self.spares.get_or_insert_default();
                for call in calls {
                    spares.calls.entry(call.clone()).or_insert(join);
                }
                spares.turn_state = spares.turn_state.and(turn_state(self.sequence));
            }
            Input::Joined { turn_state, .. } => *turn_state = None,
            _ => {}
        }
    }
}

/// What the end of a Session did to one Subject (`SubjectState::retire`).
struct Retired {
    update: transcript::Update,
    /// Whether anything still ran.
    ended: bool,
}

/// What trimming the records to their limits asks of the projection.
enum Trimmed {
    Nothing,
    /// Whole records left the front, `through` the last of them by serial;
    /// `reach` is the newest Block any of them wrote.
    Front {
        through: u64,
        reach: Option<BlockId>,
    },
    /// The newest record alone exceeded the limit and was shortened.
    Oversized,
}

/// The first line of a page, and how its Subject stood there.
#[derive(Clone)]
struct Start {
    at: u64,
    standing: Standing,
}

struct SubjectState {
    transcript: Transcript,
    highlights: Receiver<Input>,
    records: VecDeque<Record>,
    bytes: usize,
    /// The serial the next record takes.
    serials: u64,
    /// For each Block, the serial of the last record that gave it content:
    /// created it, or streamed into it. A Block another record only settled (a tool's
    /// result, a prompt's time) is not that record's. Kept past the
    /// Transcript's own eviction until the record that began the Block is
    /// trimmed: a later record's part of it outlives the Block itself.
    authors: BTreeMap<BlockId, u64>,
    /// What was delivered (`delivery_id`), so that it is taken once.
    seen: Ids,
    /// The items taken back.
    retracted: Ids,
    timings: HashMap<String, ToolTiming>,
    /// The calls that just ended with no result, and how long each ran, until
    /// an update says so.
    stopped: Vec<(String, Duration)>,
    status: AgentStatus,
    /// The status it has but for a question that waits, while one does.
    covered: Option<AgentStatus>,
    fresh: bool,
    busy: bool,
    /// The status it was last told to have, until it says more. Live that
    /// makes it work again; a replay leaves the status as told.
    last_status: Option<AgentStatus>,
    /// The item it said last, and whether that is a thought. Its whole text
    /// may yet come where its rows are not held.
    last_item: Option<(String, bool)>,
    coverage: TranscriptCoverage,
    last_outcome: Option<TurnOutcome>,
    /// What is said now is of what is over, not of the turn that runs, and
    /// leaves how the Subject stands as it is: `ActivityEvent::HistoryContent`,
    /// or the end of a background turn while the operator's runs.
    past: bool,
    timings_revision: u64,
    /// History-rebuild generation. It is intentionally distinct from the
    /// transcript and timing presentation revisions.
    revision: u64,
    retained: bool,
    // A per-subject disk replay receives new in-memory sequence numbers. They cannot order this prefix
    // against another subject's live records when the identities join; reload their combined stored stream.
    rehydrated: bool,
    truncated: bool,
    /// Where the content held begins, when the history before it is not
    /// here: records before it draw unseen rows, there for what lands on them.
    start: Option<Start>,
    gone: gone::Gone,
    /// Nobody reads it: it goes on from the end of its history, and what it
    /// draws is cut away again (`Activity::hide`).
    hidden: bool,
    /// The last line of the log it heard, or read with its page.
    heard: u64,
    /// Whether its sequences are places in a log, which name its rows.
    placed: bool,
}

impl SubjectState {
    fn new(limits: ActivityLimits, placed: bool) -> Self {
        let (lexer, highlights) = Lexer::new();
        Self {
            transcript: Transcript::with_capacity(Arc::new(lexer), limits.blocks_per_subject),
            highlights,
            records: VecDeque::new(),
            bytes: 0,
            serials: 0,
            authors: BTreeMap::new(),
            seen: Ids::default(),
            retracted: Ids::default(),
            timings: HashMap::new(),
            stopped: Vec::new(),
            status: AgentStatus::Unknown,
            covered: None,
            fresh: false,
            busy: false,
            last_status: None,
            last_item: None,
            coverage: TranscriptCoverage::Unavailable,
            last_outcome: None,
            past: false,
            timings_revision: 0,
            revision: 0,
            retained: true,
            rehydrated: false,
            truncated: false,
            start: None,
            gone: gone::Gone::default(),
            hidden: false,
            heard: 0,
            placed,
        }
    }

    /// What of its turn runs now that the record at `at` is applied. What is
    /// said of what is over leaves that as it was.
    fn turn_state_after(&self, at: usize) -> TurnState {
        match at.checked_sub(1) {
            _ if !self.records[at].past => self.transcript.turn_state(),
            Some(before) => self.records[before].turn_state,
            None => TurnState::default(),
        }
    }

    /// What of its turn ran once the line at `at` was heard.
    fn turn_state_at(&self, at: u64) -> TurnState {
        let heard = self.records.partition_point(|record| record.sequence <= at);
        let before = heard.checked_sub(1).map(|last| self.records[last].turn_state);
        let start = self.start.as_ref().filter(|start| start.at <= at);
        let start = start.map(|start| start.standing.transcript.turn_state());
        before.or(start).unwrap_or_default()
    }

    /// What the Transcript takes next is the line at `sequence`.
    fn begin(&mut self, sequence: u64) {
        if self.placed {
            self.transcript.begin(sequence);
        }
    }

    fn tell(&mut self, status: AgentStatus) {
        self.status = status;
        self.last_status = Some(status);
    }

    /// It goes on: its turn, if settled, runs again.
    fn goes_on(&mut self, status: AgentStatus, live: bool) {
        self.last_status = None;
        if live {
            self.status = status;
            self.busy = true;
        }
    }

    fn bookkeeping(&mut self, input: &Input, at: Instant, live: bool) {
        match input {
            Input::Prompt(_)
            | Input::Wake(_)
            | Input::Event(SessionEvent::TextDelta { .. })
            | Input::Event(SessionEvent::ThinkingDelta { .. })
            | Input::Event(SessionEvent::ReasoningSummaryDelta { .. })
            | Input::Event(SessionEvent::ReasoningSummaryPart {
                snapshot: false, ..
            })
            | Input::Answered { .. } => self.goes_on(AgentStatus::Working, live),
            Input::Event(SessionEvent::ToolOutputDelta { id, .. }) => {
                // Background work's output is not the agent working.
                if !self.in_background(id) && self.transcript.tool(id).is_some_and(|tool| tool.state == transcript::ToolState::Running) {
                    self.goes_on(AgentStatus::Working, live);
                }
            }
            Input::Event(SessionEvent::Progress { event: crate::progress::ProgressEvent::Phase { phase, .. } }) => {
                let waits = *phase == crate::progress::Phase::Waiting;
                self.goes_on(if waits { AgentStatus::Waiting } else { AgentStatus::Working }, live);
            }
            Input::Event(SessionEvent::ToolStarted { id, .. }) => {
                self.goes_on(AgentStatus::Working, live);
                if live && self.retained {
                    self.timings
                        .entry(id.clone())
                        .or_insert(ToolTiming::Running(at));
                }
            }
            // A launch into the background: its clock counts from here to
            // the handback, not from the call, which an approval may hold.
            Input::Event(SessionEvent::ToolCompleted {
                id,
                result: ToolResult::Background { .. },
                ..
            }) => {
                let launches = self
                    .transcript
                    .tool(id)
                    .is_some_and(|tool| tool.state == transcript::ToolState::Running && tool.background.is_none());
                if live && launches {
                    self.timings.insert(id.clone(), ToolTiming::Running(at));
                }
            }
            Input::Event(SessionEvent::ToolCompleted { id, result, .. }) => {
                if !self.retained {
                    // Completed timings belong to cached transcript history.
                    // An evicted child still publishes durable facts and status.
                    self.timings.remove(id);
                } else if let Some(duration) = self.completed_tool_duration(input, at) {
                    self.timings.insert(id.clone(), ToolTiming::Done(duration));
                }
                // An edit seen landing live keeps its time for the hover
                // card's age; replay never stamps one.
                if live && matches!(result, ToolResult::FileEdit { .. } | ToolResult::FileEdits { .. })
                {
                    self.transcript
                        .note_settled_at(id, crate::clock::system_time());
                }
            }
            Input::Event(SessionEvent::TurnEnded { outcome, .. }) => {
                self.tell(match outcome {
                    TurnOutcome::Completed => AgentStatus::Idle,
                    TurnOutcome::Interrupted => AgentStatus::Interrupted,
                    TurnOutcome::Error(_) => AgentStatus::Failed,
                });
                self.last_outcome = Some(outcome.clone());
                self.busy = false;
                self.stop_timings(at, Timings::Foreground);
            }
            Input::Event(SessionEvent::ToolDenied { id }) => {
                let ran = self.timings.get_mut(id).and_then(|it| it.stop(at));
                self.stopped.extend(ran.map(|ran| (id.clone(), ran)));
            }
            Input::Event(SessionEvent::RunState { state }) => {
                self.tell(match state {
                    crate::RunState::Running => AgentStatus::Working,
                    crate::RunState::RequiresAction => AgentStatus::Waiting,
                    crate::RunState::Idle => AgentStatus::Idle,
                });
                self.busy = live && !matches!(state, crate::RunState::Idle);
            }
            Input::Event(SessionEvent::Closed { .. }) => {
                self.tell(AgentStatus::Unknown);
                self.fresh = false;
                self.busy = false;
                self.stop_timings(at, Timings::All);
            }
            _ => {}
        }
        if live
            && !matches!(
                input,
                Input::Highlighted { .. } | Input::Event(SessionEvent::Closed { .. })
            )
        {
            self.fresh = true;
        }
        if !live {
            self.fresh = false;
            self.busy = false;
        }
    }

    fn completed_tool_duration(&self, input: &Input, at: Instant) -> Option<Duration> {
        let Input::Event(SessionEvent::ToolCompleted { id, result, .. }) = input else {
            return None;
        };
        if matches!(result, ToolResult::Background { .. }) {
            return None;
        }
        result.duration_ms().map(Duration::from_millis).or_else(|| {
            self.timings.get(id).map(|timing| match timing {
                ToolTiming::Running(since) => at.saturating_duration_since(*since),
                ToolTiming::Done(total) => *total,
            })
        })
    }

    /// The calls that run at `at`, and for how long each has.
    fn running_calls(&self, at: Instant) -> HashMap<String, Duration> {
        self.transcript
            .blocks()
            .iter()
            .filter_map(|block| match &block.body {
                transcript::Body::Tool(tool) if tool.state == transcript::ToolState::Running => {
                    match self.timings.get(&tool.call)? {
                        ToolTiming::Running(since) => {
                            Some((tool.call.clone(), at.saturating_duration_since(*since)))
                        }
                        ToolTiming::Done(_) => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    /// Whether `call` launched background work that has not reported back.
    fn in_background(&self, call: &str) -> bool {
        self.transcript.running_in_background(call)
    }

    fn stop_timings(&mut self, at: Instant, stop: Timings) {
        let background: Vec<String> = match stop {
            Timings::Foreground => self
                .transcript
                .background_calls()
                .filter(|tool| tool.in_background())
                .map(|tool| tool.call.clone())
                .collect(),
            Timings::All => Vec::new(),
        };
        for (call, timing) in self.timings.iter_mut() {
            if background.contains(call) {
                continue;
            }
            let ran = timing.stop(at);
            self.stopped.extend(ran.map(|ran| (call.clone(), ran)));
        }
        if !self.retained {
            self.timings = HashMap::new();
        }
    }

    fn append(
        &mut self,
        input: Input,
        stream: Option<(String, bool)>,
        content_id: Option<String>,
        sequence: u64,
        at: Instant,
        live: bool,
        limits: ActivityLimits,
    ) -> transcript::Update {
        let separates_item = stream.as_ref().is_some_and(|stream| {
            let mut said = self.records.iter().rev();
            said.find(|record| record.reach.is_some() || !reports(&record.input))
                .and_then(|record| record.stream.as_ref())
                .is_some_and(|previous| previous != stream)
        });
        if separates_item {
            self.append(
                Input::Event(SessionEvent::ContentBoundary),
                None,
                None,
                sequence,
                at,
                live,
                limits,
            );
        }
        self.bookkeeping(&input, at, live);
        if stream.is_some() {
            self.last_item.clone_from(&stream);
        }
        if !self.retained {
            if !self.past {
                self.transcript.hear_unshown(&input);
            }
            return transcript::Update::default();
        }
        let cut_turn = self.cuts_turn(&input);
        let undrafted = self.settle_drafts(&input);
        let newest = self.transcript.blocks().last().map(|block| block.id);
        let grown = self.grow_last(&input, &stream, &content_id, sequence);
        self.begin(grown.map_or(sequence, |at| self.records[at].sequence));
        if self.past {
            self.transcript.swap_past();
        }
        let mut update = self.transcript.apply(input.clone());
        if self.past {
            self.transcript.swap_past();
        }
        if !update.evicted.is_empty() {
            self.truncated = true;
        }
        update.evicted.extend(undrafted);
        if matches!(input, Input::Highlighted { .. }) || unlogged(&input) {
            return update;
        }
        let input = held_input(input, &self.transcript);
        // A report repeating the last record replays as nothing after its
        // twin; the live view above has taken it already.
        if update.dirty.is_empty()
            && reports(&input)
            && self.records.back().is_some_and(|last| last.input == input)
        {
            return update;
        }
        let steer = self.transcript.steered(&input);
        let at = grown.unwrap_or_else(|| {
            let bytes = input_bytes(&input);
            self.bytes += bytes;
            self.records.push_back(Record {
                sequence,
                steer,
                cut_turn,
                past: self.past,
                last: sequence,
                stream,
                content_id,
                input,
                bytes,
                serial: self.serials,
                reach: None,
                spares: None,
                turn_state: TurnState::default(),
            });
            self.serials += 1;
            self.records.len() - 1
        });
        let turn_state = self.turn_state_after(at);
        let record = &mut self.records[at];
        record.turn_state = turn_state;
        let reach = attribute(
            &mut self.authors,
            &self.transcript,
            record.serial,
            &record.input,
            &update,
            newest,
        );
        record.reach = record.reach.max(reach);
        adopt_orphans(&mut self.records, at);
        let update = self.keep_to(limits, update);
        self.prune_timings(limits);
        update
    }

    /// Have the last record say `input` too, where that goes on from it, and
    /// answer where that record is. A streamed item is retained as one
    /// growing record, not one allocation per token, even with reports
    /// between its deltas: they write no Block, so the item's words replay
    /// the same ahead of them, and trim as the one stream they are. A page
    /// joins them alike, so what a later delta begins has the same name there
    /// (`BlockId`).
    fn grow_last(
        &mut self,
        input: &Input,
        stream: &Option<(String, bool)>,
        content_id: &Option<String>,
        sequence: u64,
    ) -> Option<usize> {
        if reports(input) {
            return None;
        }
        let between = self
            .records
            .iter()
            .rev()
            .take_while(|record| record.reach.is_none() && reports(&record.input))
            .count();
        let at = self.records.len().checked_sub(between + 1)?;
        let last = &mut self.records[at];
        if last.stream != *stream || last.content_id != *content_id || last.past != self.past {
            return None;
        }
        let bytes = input_bytes(input);
        if redraft(&mut last.input, input) {
            self.bytes -= last.bytes;
            last.bytes = bytes;
        } else if append_delta(&mut last.input, input) {
            last.bytes += bytes;
            last.last = sequence;
        } else {
            return None;
        }
        self.bytes += bytes;
        Some(at)
    }

    /// Let the oldest records over `limits` go. `update` is what the newest
    /// did.
    fn keep_to(
        &mut self,
        limits: ActivityLimits,
        mut update: transcript::Update,
    ) -> transcript::Update {
        match self.trim(limits) {
            Trimmed::Nothing => {}
            Trimmed::Front { through, reach } => {
                let generation = self.revision;
                let trimmed = self.evict_trimmed(through, reach, limits);
                if self.revision == generation {
                    // Only the oldest Blocks went; nothing this input
                    // changed among them is still there to draw.
                    if let Some(last) = trimmed.evicted.last() {
                        update.dirty.retain(|id| id > last);
                    }
                }
                update = merge_updates(update, trimmed);
            }
            Trimmed::Oversized => update = merge_updates(update, self.rebuild(limits)),
        }
        update
    }

    fn retract(&mut self, ids: &[String], limits: ActivityLimits) -> transcript::Update {
        for id in ids {
            self.retracted.insert(id, limits.dedup_ids_per_subject);
        }
        self.gone.retract(ids);
        let before = self.records.len();
        self.records.retain(|record| {
            !record
                .content_id
                .as_ref()
                .is_some_and(|id| self.retracted.contains(id))
        });
        if self.records.len() == before {
            return transcript::Update::default();
        }
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.rebuild(limits)
    }

    fn trim(&mut self, limits: ActivityLimits) -> Trimmed {
        let max_records = limits.blocks_per_subject.saturating_mul(8).max(1);
        let mut trimmed = Trimmed::Nothing;
        while self.records.len() > 1
            && (self.bytes > limits.content_bytes_per_subject || self.records.len() > max_records)
        {
            if let Some(old) = self.records.pop_front() {
                self.bytes = self.bytes.saturating_sub(old.bytes);
                let reach = match trimmed {
                    Trimmed::Front { reach, .. } => reach.max(old.reach),
                    _ => old.reach,
                };
                trimmed = Trimmed::Front {
                    through: old.serial,
                    reach,
                };
            }
        }
        // Bound a single enormous text/tool event too. The original accepted event
        // still reaches the owning Store; only this rendering projection is shortened.
        if self.bytes > limits.content_bytes_per_subject {
            if let Some(last) = self.records.back_mut() {
                let preview = bounded_input(&last.input, limits.content_bytes_per_subject);
                last.bytes = input_bytes(&preview);
                last.input = preview;
                last.stream = None;
                self.bytes = last.bytes;
                trimmed = Trimmed::Oversized;
            }
        }
        // Records that drew no row, or one of before the page, take nothing
        // away from what shows.
        let start = self.start.as_ref().map(|start| start.at);
        let shown = |row: BlockId| start.is_none_or(|start| row.line().offset() >= start);
        let dropped = match trimmed {
            Trimmed::Nothing => false,
            Trimmed::Front { reach, .. } => reach.is_some_and(shown),
            Trimmed::Oversized => true,
        };
        if dropped {
            self.truncated = true;
            self.coverage = TranscriptCoverage::Partial;
        }
        trimmed
    }

    /// Drop the Blocks of records trimmed off the front without replaying
    /// the rest. Only a Block a surviving record gave content to needs the
    /// replay: without its beginning, that record's part would stand alone.
    /// A survivor that only settled a trimmed Block (a tool's result) would
    /// find nothing to settle in a replay either.
    fn evict_trimmed(
        &mut self,
        through: u64,
        reach: Option<BlockId>,
        limits: ActivityLimits,
    ) -> transcript::Update {
        let Some(reach) = reach else {
            return transcript::Update::default();
        };
        if self
            .authors
            .range(..=reach)
            .any(|(_, last)| *last > through)
        {
            return self.rebuild(limits);
        }
        self.authors.retain(|id, _| *id > reach);
        self.transcript.evict_through(reach)
    }

    /// Go back to before the prompt `prompt` names
    /// (`Transcript::truncate_from`). The rewind is itself a record, so a
    /// rebuild cuts there again and comes to the same. Of the dropped turns
    /// only what gave their own Blocks words goes: the rest set the state
    /// they left, or landed on rows that stay. A prompt no longer retained
    /// came before everything that is.
    fn rewind(&mut self, prompt: String, dropped: u64, sequence: u64) -> transcript::Update {
        let cut = self
            .records
            .iter()
            .position(|record| {
                matches!(&record.input, Input::PromptObservation { prompt_id: Some(id), .. } if *id == prompt)
            })
            .and_then(|at| {
                self.records
                    .range(..at)
                    .rposition(|record| matches!(record.input, Input::Prompt(_) | Input::Wake(_)))
            })
            .unwrap_or(0);
        self.gone.rewind(&prompt, &self.transcript);
        let input = Input::Rewind { prompt, dropped };
        self.begin(sequence);
        let update = self.transcript.apply(input.clone());
        self.forget_authors(&update);
        let transcript = &self.transcript;
        let first = update.evicted.first().copied();
        let gone = |reach: Option<BlockId>| first.zip(reach).is_some_and(|(first, reach)| reach >= first);
        let mut at = 0;
        self.records.retain(|record| {
            at += 1;
            at <= cut
                || match &record.input {
                    Input::Prompt(_)
                    | Input::Wake(_)
                    | Input::PromptObservation { .. }
                    | Input::Event(
                        SessionEvent::TurnEnded { .. }
                        | SessionEvent::Closed { .. }
                        | SessionEvent::Progress { .. },
                    )
                    | Input::Retired
                    | Input::Revived => true,
                    // Without the row it captioned it would find another.
                    Input::Event(SessionEvent::ToolSummary { .. }) => {
                        record.reach.is_some() && !gone(record.reach)
                    }
                    Input::Event(
                        SessionEvent::ToolStarted { id, .. }
                        | SessionEvent::ToolOutputDelta { id, .. }
                        | SessionEvent::FileChanges { id, .. }
                        | SessionEvent::ToolCompleted { id, .. },
                    ) => transcript.draws(id),
                    _ => !gone(record.reach),
                }
        });
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.record(input, sequence, None);
        self.busy = false;
        self.revision = self.revision.wrapping_add(1);
        update
    }

    /// The Blocks a rewind took have no authors any more.
    fn forget_authors(&mut self, rewound: &transcript::Update) {
        if let Some(first) = rewound.evicted.first() {
            self.authors.retain(|block, _| block < first);
        }
    }

    /// Nothing this Subject ran runs any more, as `over` says. Kept even when
    /// nothing did: another name's records may yet join these
    /// (`Input::Joined`).
    fn retire(&mut self, over: Input, sequence: u64) -> Retired {
        let ran = self.transcript.ran();
        let cut_turn = self.cuts_turn(&over);
        let undrafted = self.settle_drafts(&over);
        let newest = self.transcript.blocks().last().map(|block| block.id);
        self.begin(sequence);
        let mut update = self.transcript.apply(over.clone());
        update.evicted.extend(undrafted);
        let ended = !update.dirty.is_empty() || update.unseen.is_some() || self.transcript.ran() != ran;
        if self.retained {
            let reach = attribute(
                &mut self.authors,
                &self.transcript,
                self.serials,
                &over,
                &update,
                newest,
            );
            self.record(over, sequence, reach);
            self.records.back_mut().expect("just recorded").cut_turn = cut_turn;
        }
        Retired { update, ended }
    }

    /// What a call still being written shows is of no line. The line that
    /// starts it draws its own row, and one that ends the turn first leaves
    /// none, so that the row stands where a replay draws it. Answers the
    /// rows that went.
    fn settle_drafts(&mut self, input: &Input) -> Vec<BlockId> {
        let drafts = self.transcript.drafts();
        if drafts.is_empty() || self.past {
            return Vec::new();
        }
        let settled: Vec<String> = match input {
            Input::Event(SessionEvent::ToolStarted { id, .. }) => {
                drafts.get(id).into_iter().cloned().collect()
            }
            Input::Retired
            | Input::Revived
            | Input::Event(SessionEvent::TurnEnded { .. } | SessionEvent::Closed { .. }) => {
                drafts.iter().cloned().collect()
            }
            _ => return Vec::new(),
        };
        self.records.retain(|record| {
            let gone = drafted(&record.input).is_some_and(|id| settled.contains(id));
            self.bytes -= if gone { record.bytes } else { 0 };
            !gone
        });
        let rows = self.transcript.undraw(&settled);
        self.authors.retain(|row, _| !rows.contains(row));
        rows
    }

    /// Whether `over` ends a Session inside a turn, which leaves a row. A
    /// rebuild cannot tell: words told whole since stand where their item
    /// began, and so may no longer show that the turn ran.
    fn cuts_turn(&self, over: &Input) -> bool {
        let ends = matches!(over, Input::Revived | Input::Event(SessionEvent::Closed { .. }));
        ends && self.transcript.turn_state().runs()
    }

    /// Keep an input the Transcript has taken, for a rebuild to take again.
    fn record(&mut self, input: Input, sequence: u64, reach: Option<BlockId>) {
        let bytes = input_bytes(&input);
        self.records.push_back(Record {
            sequence,
            steer: false,
            cut_turn: false,
            past: false,
            last: sequence,
            stream: None,
            content_id: None,
            input,
            bytes,
            serial: self.serials,
            reach,
            spares: None,
            turn_state: self.transcript.turn_state(),
        });
        self.serials += 1;
        self.bytes += bytes;
    }

    fn rebuild(&mut self, limits: ActivityLimits) -> transcript::Update {
        let runtime = self.transcript.runtime();
        let evicted = self
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        let (lexer, highlights) = Lexer::new();
        let mut start = self.start.clone();
        let drawn = Transcript::with_capacity(Arc::new(lexer), limits.blocks_per_subject);
        let was = std::mem::replace(&mut self.transcript, drawn);
        self.highlights = highlights; // drops answers for the old content revision
        self.authors.clear();
        for at in 0..self.records.len() {
            let sequence = self.records[at].sequence;
            if let Some(start) = start.take_if(|start| start.at <= sequence) {
                self.transcript.set_unseen();
                self.transcript.go_on_from(start.standing.transcript);
            }
            self.begin(sequence);
            let serial = at as u64;
            let record = &mut self.records[at];
            let before = record.past.then(|| self.transcript.runtime());
            if record.past {
                self.transcript.swap_past();
            }
            if record.cut_turn {
                self.transcript.run();
            }
            let newest = self.transcript.blocks().last().map(|block| block.id);
            let update = match &record.spares {
                Some(spares) => self.transcript.apply_sparing(record.input.clone(), spares),
                None => self.transcript.apply(record.input.clone()),
            };
            let rewound = matches!(record.input, Input::Rewind { .. });
            if !rewound && !update.evicted.is_empty() {
                self.truncated = true;
            }
            if record.steer {
                self.transcript.mark_steer();
            }
            record.serial = serial;
            record.reach = attribute(
                &mut self.authors,
                &self.transcript,
                serial,
                &record.input,
                &update,
                newest,
            );
            if let Some(before) = before {
                self.transcript.swap_past();
                self.transcript.restore_runtime(before);
            }
            self.records[at].turn_state = self.turn_state_after(at);
            adopt_orphans(&mut self.records, at);
            if rewound {
                self.forget_authors(&update);
            }
        }
        if let Some(start) = start {
            self.transcript.set_unseen();
            self.transcript.go_on_from(start.standing.transcript);
        }
        self.serials = self.records.len() as u64;
        self.transcript
            .set_earlier_dropped(self.truncated || self.start.is_some());
        self.transcript.restore_runtime(runtime);
        self.transcript.drawn_again(&was);
        self.revision = self.revision.wrapping_add(1);
        transcript::Update {
            dirty: self
                .transcript
                .blocks()
                .iter()
                .map(|block| block.id)
                .collect(),
            evicted,
            ..Default::default()
        }
    }

    fn snapshot(
        &mut self,
        id: Option<String>,
        text: String,
        thinking: bool,
        sequence: u64,
        at: Instant,
        live: bool,
        limits: ActivityLimits,
    ) -> transcript::Update {
        let input = if thinking {
            Input::Event(SessionEvent::ThinkingDelta { text })
        } else {
            Input::Event(SessionEvent::TextDelta { text })
        };
        if !self.retained {
            self.bookkeeping(&input, at, live);
            return transcript::Update::default();
        }
        let stream = id.clone().map(|id| (id, thinking));
        if let Some(identity) = stream.as_ref() {
            if let Some(first) = self
                .records
                .iter()
                .position(|record| record.stream.as_ref() == Some(identity))
            {
                let old_sequence = self.records[first].sequence;
                let old_input = &self.records[first].input;
                if old_input == &input
                    && self
                        .records
                        .iter()
                        .filter(|record| record.stream.as_ref() == Some(identity))
                        .count()
                        == 1
                {
                    return transcript::Update::default();
                }
                let bytes = input_bytes(&input);
                let own = self.records.iter().filter(|record| record.stream.as_ref() == Some(identity));
                let reach = own.filter_map(|record| record.reach).max();
                let mut kept = VecDeque::new();
                for (index, record) in self.records.drain(..).enumerate() {
                    if index == first {
                        // Serials and reach are renumbered by the rebuild below.
                        kept.push_back(Record {
                            sequence: old_sequence,
                            steer: false,
                            cut_turn: false,
                            past: self.past,
                            last: sequence,
                            stream: stream.clone(),
                            content_id: id.clone(),
                            input: input.clone(),
                            bytes,
                            serial: 0,
                            reach: None,
                            spares: None,
                            // The rebuild below says.
                            turn_state: TurnState::default(),
                        });
                    }
                    if record.stream.as_ref() != Some(identity) {
                        kept.push_back(record);
                    }
                }
                // Whether trimming it takes a row away.
                kept[first].reach = reach;
                self.records = kept;
                self.bytes = self.records.iter().map(|record| record.bytes).sum();
                self.bookkeeping(&input, at, live);
                self.trim(limits);
                return self.rebuild(limits);
            }
            // Its row is of a page not here.
            if self.last_item == stream {
                self.bookkeeping(&input, at, live);
                return transcript::Update::default();
            }
        } else {
            self.coverage = TranscriptCoverage::Partial;
        }
        self.append(input, stream, id, sequence, at, live, limits)
    }

    fn coverage(&self) -> TranscriptCoverage {
        if self.truncated && self.coverage != TranscriptCoverage::Unavailable {
            TranscriptCoverage::Partial
        } else {
            self.coverage
        }
    }

    fn prune_timings(&mut self, limits: ActivityLimits) {
        if self.timings.len() <= limits.blocks_per_subject.max(1) {
            return;
        }
        let visible: BTreeSet<&str> = self
            .transcript
            .blocks()
            .iter()
            .filter_map(|block| {
                if let transcript::Body::Tool(tool) = &block.body {
                    Some(tool.call.as_str())
                } else {
                    None
                }
            })
            .collect();
        self.timings.retain(|id, timing| {
            visible.contains(id.as_str()) || matches!(timing, ToolTiming::Running(_))
        });
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct RuntimeState {
    transcript: transcript::Runtime,
    status: AgentStatus,
    #[serde(default)]
    covered: Option<AgentStatus>,
    fresh: bool,
    busy: bool,
    #[serde(default)]
    last_status: Option<AgentStatus>,
    #[serde(default)]
    last_item: Option<(String, bool)>,
    outcome: Option<TurnOutcome>,
    timings: HashMap<String, ToolTiming>,
}
impl RuntimeState {
    fn capture(state: &SubjectState) -> Self {
        Self {
            transcript: state.transcript.runtime(),
            status: state.status,
            covered: state.covered,
            fresh: state.fresh,
            busy: state.busy,
            last_status: state.last_status,
            last_item: state.last_item.clone(),
            outcome: state.last_outcome.clone(),
            timings: state.timings.clone(),
        }
    }
    fn restore(self, state: &mut SubjectState) {
        state.transcript.restore_runtime(self.transcript);
        state.status = self.status;
        state.covered = self.covered;
        state.fresh = self.fresh;
        state.busy = self.busy;
        state.last_status = self.last_status;
        state.last_item = self.last_item;
        state.last_outcome = self.outcome;
        state.timings = self.timings;
        // They run on, as the timings say.
        state.stopped.clear();
    }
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
        }
    }

    /// Take up `runtime` over this Activity's replay of the same log, with
    /// no `Connect` between: a connect would retire what runs.
    pub fn restore_runtime(&mut self, runtime: ActivityRuntime) {
        self.generation = runtime.generation;
        self.connected = runtime.connected;
        self.next_decision = runtime.next_decision;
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
            ActivityInput::Connect { generation } => {
                self.generation = generation;
                self.connected = true;
                self.session_over(Input::Retired, crate::clock::instant(), true)
            }
            ActivityInput::Disconnect => {
                self.connected = false;
                self.session_over(Input::Retired, crate::clock::instant(), true)
            }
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
        agent.state.rehydrated = true;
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
                    let blocks = agent.state.transcript.apply(works);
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
                    runtime.restore(&mut self.main);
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
                self.next_decision = self.next_decision.wrapping_add(1);
                self.pending.push(PendingDecision {
                    handle: DecisionHandle {
                        generation: self.generation,
                        serial: self.next_decision,
                        request_id: decision.id.clone(),
                    },
                    subject: subject.clone(),
                    decision: decision.clone(),
                    submitting: false,
                    reply_error: None,
                });
                if let Some(subject) = subject {
                    if let Subject::Subagent(key) = &subject {
                        self.ensure_agent(key.clone());
                    }
                    let sequence = self.sequence;
                    let limits = self.limits;
                    if !decision.blocks_execution() {
                        let text = decision.description.clone();
                        self.say(&subject, ExecutionEvent::Notice { text }, at, &mut update);
                    }
                    if let Some(state) = self.state_mut(&subject) {
                        let blocks = state.append(
                            Input::Event(SessionEvent::DecisionRequested {
                                decision: decision.clone(),
                            }),
                            None,
                            None,
                            sequence,
                            at,
                            true,
                            limits,
                        );
                        update.blocks.push((subject.clone(), blocks));
                    }
                    self.refresh_waiting(&subject);
                    update.changed.push(subject);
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
        !self.agents.contains_key(&self.resolve(key)) && key.is_claudes()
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

    fn remove_subject_decisions(&mut self, subject: &Subject, update: &mut ActivityUpdate) {
        let before = self.pending.len();
        self.pending.retain(|pending| {
            pending.subject.as_ref() != Some(subject) || !pending.decision.blocks_execution()
        });
        update.attention_changed |= before != self.pending.len();
    }

    fn answered(&mut self, handle: DecisionHandle, allowed: bool, at: Instant) -> ActivityUpdate {
        if !self.connected || handle.generation != self.generation {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        }
        let Some(index) = self
            .pending
            .iter()
            .position(|pending| pending.handle == handle)
        else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        let pending = self.pending.remove(index);
        let mut update = ActivityUpdate {
            attention_changed: true,
            ..ActivityUpdate::default()
        };
        let blocking = pending.decision.blocks_execution();
        if let Some(subject) = pending.subject {
            let event = if blocking {
                ExecutionEvent::Answered {
                    allowed,
                    tool_name: pending.decision.tool_name,
                }
            } else {
                ExecutionEvent::Notice {
                    text: "Answer delivered".into(),
                }
            };
            self.say(&subject, event, at, &mut update);
            self.refresh_waiting(&subject);
        }
        update
    }

    /// Say `event`, which is Ferrite's own word and not a provider's, in the
    /// conversation of `subject`.
    fn say(
        &mut self,
        subject: &Subject,
        event: ExecutionEvent,
        at: Instant,
        update: &mut ActivityUpdate,
    ) {
        let said = self.execution(subject.clone(), None, event.clone(), at, true, false);
        update.blocks.extend(said.blocks);
        update.changed.push(subject.clone());
        if let Subject::Subagent(key) = subject {
            if let Some(agent) = self.agents.get_mut(&self.resolve(key)) {
                agent.last_heard = self.sequence;
            }
        }
        update.accepted.push(match subject {
            Subject::Main => ActivityEvent::MainContent { id: None, event },
            Subject::Subagent(key) => ActivityEvent::Content {
                key: key.clone(),
                id: None,
                event,
            },
        });
    }

    /// The last question that `subject` waited on is taken back, so it goes
    /// on. A provider that said it waits does not say so: Ferrite does.
    fn withdrawn(&mut self, subject: &Subject, at: Instant, update: &mut ActivityUpdate) {
        let Some(state) = self.state_mut(subject) else {
            return;
        };
        if state.status == AgentStatus::Waiting {
            state.status = state.covered.take().unwrap_or(AgentStatus::Unknown);
        }
        state.transcript.set_attention(false, state.busy);
        if state.last_status != Some(AgentStatus::Waiting) {
            return;
        }
        let (sequence, limits) = (self.sequence, self.limits);
        match subject {
            Subject::Main => {
                let runs = Input::Event(SessionEvent::RunState {
                    state: crate::RunState::Running,
                });
                update.over = Some(runs.clone());
                self.main
                    .append(runs, None, None, sequence, at, true, limits);
            }
            Subject::Subagent(key) => {
                let (key, state) = (key.clone(), AgentStatus::Working);
                let runs = self.event(ActivityEvent::Status { key, state }, at, true);
                update.accepted.extend(runs.accepted);
            }
        }
    }

    /// Whether a question of `subject` waits that it cannot go on without.
    fn asks(&self, subject: &Subject) -> bool {
        self.pending.iter().any(|pending| {
            pending.subject.as_ref() == Some(subject) && pending.decision.blocks_execution()
        })
    }

    fn refresh_waiting(&mut self, subject: &Subject) {
        let asks = self.asks(subject);
        let Some(state) = self.state_mut(subject) else {
            return;
        };
        if !asks {
            state.covered = None;
            return;
        }
        if state.status != AgentStatus::Waiting || state.covered.is_none() {
            state.covered = Some(state.status);
        }
        state.status = AgentStatus::Waiting;
        state.transcript.set_attention(true, state.busy);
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

    fn resolve(&self, key: &AgentKey) -> AgentKey {
        #[cfg(test)]
        KEY_READS.set(KEY_READS.get() + 1);
        let mut key = key.clone();
        for _ in 0..=self.aliases.len() {
            let Some(next) = self.aliases.get(&key) else {
                break;
            };
            key = next.clone();
        }
        key
    }
    fn resolve_subject(&self, subject: &Subject) -> Subject {
        match subject {
            Subject::Main => Subject::Main,
            Subject::Subagent(key) => Subject::Subagent(self.resolve(key)),
        }
    }

    fn would_cycle(&self, key: &AgentKey, parent: Option<&Subject>) -> bool {
        let mut parent = parent.cloned();
        let mut visited = BTreeSet::new();
        while let Some(Subject::Subagent(candidate)) = parent {
            let candidate = self.resolve(&candidate);
            if &candidate == key || !visited.insert(candidate.clone()) {
                return true;
            }
            parent = self
                .agents
                .get(&candidate)
                .and_then(|agent| agent.info.parent.clone());
        }
        false
    }

    fn belongs(&self, key: &AgentKey) -> bool {
        let mut parent = self
            .agents
            .get(key)
            .and_then(|agent| agent.info.parent.clone());
        for _ in 0..=self.agents.len() {
            match parent {
                Some(Subject::Main) => return true,
                Some(Subject::Subagent(ref candidate)) => {
                    parent = self
                        .agents
                        .get(&self.resolve(candidate))
                        .and_then(|agent| agent.info.parent.clone());
                }
                None => return false,
            }
        }
        false
    }

    /// Re-sort Main's subagents if what the order depends on moved since it
    /// was last settled — the tree, or an agent's working flag — and report
    /// whether the order changed. Most inputs move neither, so they cost a
    /// scan of the agents' working flags rather than a sort.
    fn settle_order(&mut self) -> bool {
        let stale = std::mem::take(&mut self.tree_changed)
            || self
                .agents
                .values()
                .any(|agent| agent.sorted_working != agent.working());
        if !stale {
            debug_assert_eq!(self.order, self.sorted_order(), "order missed a change");
            return false;
        }
        for agent in self.agents.values_mut() {
            agent.sorted_working = agent.working();
        }
        let order = self.sorted_order();
        let changed = order != self.order;
        self.order = order;
        changed
    }

    fn sorted_order(&self) -> Vec<AgentKey> {
        let mut keys: Vec<_> = self
            .agents
            .keys()
            .filter(|key| self.belongs(key))
            .cloned()
            .collect();
        keys.sort_by_key(|key| {
            let agent = &self.agents[key];
            (!agent.working(), agent.discovered)
        });
        keys
    }

    fn alias(&mut self, from: &AgentKey, to: &AgentKey) -> ActivityUpdate {
        let from = self.resolve(from);
        let to = self.resolve(to);
        if from == to {
            return ActivityUpdate::default();
        }
        // An identity join cannot equate an ancestor with its own descendant.
        // Retain the last coherent tree when provider evidence is contradictory.
        if self.would_cycle(&from, Some(&Subject::Subagent(to.clone())))
            || self.would_cycle(&to, Some(&Subject::Subagent(from.clone())))
        {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        }
        self.tree_changed = true;
        let mut update = ActivityUpdate::default();
        if let Some(mut source) = self.agents.remove(&from) {
            if let Some(target) = self.agents.get_mut(&to) {
                target.discovered = target.discovered.min(source.discovered);
                let source_is_newer = source.last_heard > target.last_heard;
                let (newer, older) = if source_is_newer {
                    (&source.state, &target.state)
                } else {
                    (&target.state, &source.state)
                };
                let mut runtime = RuntimeState::capture(newer);
                runtime.transcript.join(older.transcript.runtime());
                let turn_state = Some(runtime.transcript.turn_state());
                let calls = [&target.state, &source.state].map(|state| state.transcript.calls());
                for record in &mut source.state.records {
                    record.spare(&calls[0], |at| target.state.turn_state_at(at), self.sequence);
                }
                for record in &mut target.state.records {
                    record.spare(&calls[1], |at| source.state.turn_state_at(at), self.sequence);
                }
                target.ran = if source_is_newer {
                    source.ran.or(target.ran)
                } else {
                    target.ran.or(source.ran)
                };
                target.last_heard = target.last_heard.max(source.last_heard);
                target.state.retained |= source.state.retained;
                target.state.rehydrated |= source.state.rehydrated;
                target.state.truncated |= source.state.truncated;
                target.state.start = target.state.start.take().or(source.state.start.take());
                target.state.gone.join(source.state.gone);
                target.state.hidden &= source.state.hidden;
                target.state.heard = target.state.heard.max(source.state.heard);
                if target.state.coverage == TranscriptCoverage::Unavailable {
                    target.state.coverage = source.state.coverage;
                }
                for delivery in source.state.seen.iter() {
                    let most = self.limits.dedup_ids_per_subject;
                    target.state.seen.insert(delivery, most);
                }
                if target.info.name.is_none() {
                    target.info.name = source.info.name;
                }
                if target.info.description.is_none() {
                    target.info.description = source.info.description;
                }
                if target.info.kind.is_none() {
                    target.info.kind = source.info.kind;
                }
                if target.info.parent.is_none() {
                    target.info.parent = source.info.parent;
                }
                target.state.records.append(&mut source.state.records);
                let mut records: Vec<_> = target.state.records.drain(..).collect();
                records.sort_by_key(|record| record.sequence);
                target.state.records = records.into();
                target.state.bytes = target.state.records.iter().map(|record| record.bytes).sum();
                let join = self.sequence;
                let joined = Input::Joined { turn_state, join };
                target.state.record(joined, self.sequence, None);
                target.state.trim(self.limits);
                let blocks = target.state.rebuild(self.limits);
                for (id, timing) in source.state.timings {
                    if source_is_newer || !target.state.timings.contains_key(&id) {
                        target.state.timings.insert(id, timing);
                    }
                }
                // Keep timings from both provisional observations while choosing
                // the latest provider runtime state, independent of key ordering.
                let timings = std::mem::take(&mut target.state.timings);
                runtime.restore(&mut target.state);
                target.state.timings = timings;
                update.blocks.push((Subject::Subagent(to.clone()), blocks));
            } else {
                source.info.key = to.clone();
                self.agents.insert(to.clone(), source);
            }
        }
        self.aliases.insert(from.clone(), to.clone());
        let mut joined = self.aliased_by.remove(&from).unwrap_or_default();
        joined.push(from.clone());
        self.aliased_by
            .entry(to.clone())
            .or_default()
            .append(&mut joined);
        for agent in self.agents.values_mut() {
            if agent.info.parent.as_ref() == Some(&Subject::Subagent(from.clone())) {
                agent.info.parent = Some(Subject::Subagent(to.clone()));
            }
        }
        for pending in &mut self.pending {
            if pending.subject.as_ref() == Some(&Subject::Subagent(from.clone())) {
                pending.subject = Some(Subject::Subagent(to.clone()));
            }
        }
        self.refresh_waiting(&Subject::Subagent(to.clone()));
        update.changed.push(Subject::Subagent(to.clone()));
        update.redirects.push((from, to));
        update.attention_changed = true;
        update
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

#[derive(Clone, Copy)]
pub struct ActivityView<'a> {
    activity: &'a Activity,
}
impl<'a> ActivityView<'a> {
    /// Resolve durable provider aliases without exposing their representation.
    pub fn canonical_subject(self, subject: &Subject) -> Subject {
        self.activity.resolve_subject(subject)
    }
    /// Whether a prompt went out under `id` (its `prompt_id`), as far back
    /// as the Activity still holds.
    pub fn sent_prompt(self, id: &str) -> bool {
        self.activity.main.records.iter().rev().any(|record| {
            matches!(&record.input, Input::PromptObservation { prompt_id: Some(sent), .. } if sent == id)
        })
    }
    pub fn main(self) -> SubjectView<'a> {
        SubjectView {
            state: &self.activity.main,
        }
    }
    pub fn subject(self, subject: &Subject) -> Option<SubjectView<'a>> {
        match subject {
            Subject::Main => Some(self.main()),
            Subject::Subagent(key) => {
                self.activity
                    .agents
                    .get(&self.activity.resolve(key))
                    .map(|agent| SubjectView {
                        state: &agent.state,
                    })
            }
        }
    }
    pub fn children(self) -> Vec<AgentView<'a>> {
        self.activity
            .order
            .iter()
            .map(|key| AgentView {
                agent: &self.activity.agents[key],
            })
            .collect()
    }
    /// Each subagent by the provider id its key was made from, aliases
    /// included: a Claude agent is keyed by the `Agent` call that started it
    /// (aliased to it once resumed), so this is how a call finds its agent.
    /// A Codex agent is keyed by its own thread, which no call names.
    pub fn invocations(self) -> impl Iterator<Item = (String, AgentView<'a>)> {
        let activity = self.activity;
        activity.agents.iter().flat_map(move |(key, agent)| {
            std::iter::once(key)
                .chain(activity.aliased_by.get(key).into_iter().flatten())
                .filter_map(move |name| Some((name.native()?, AgentView { agent })))
        })
    }
    /// Each subagent still running (`AgentView::running`), with every
    /// provider id that names it: its key's and its aliases' (a Claude
    /// agent's `Agent` call, its task, its agent id).
    pub fn running_agents(self) -> impl Iterator<Item = (Vec<String>, AgentView<'a>)> {
        let activity = self.activity;
        activity
            .agents
            .iter()
            .map(|(key, agent)| (key, AgentView { agent }))
            .filter(|(_, agent)| agent.running())
            .map(move |(key, agent)| {
                let names = std::iter::once(key)
                    .chain(activity.aliased_by.get(key).into_iter().flatten())
                    .filter_map(AgentKey::native)
                    .collect();
                (names, agent)
            })
    }
    pub fn pending_decisions(self) -> &'a [PendingDecision] {
        &self.activity.pending
    }
    pub fn decisions(self) -> &'a [PendingDecision] {
        self.pending_decisions()
    }
    pub fn generation(self) -> u64 {
        self.activity.generation
    }
    pub fn limited(self) -> bool {
        self.activity.limited
    }
    /// What the Server's PR watching holds of the Thread (ADR 0046).
    pub fn watching(self) -> &'a crate::pull_request::Watching {
        &self.activity.watching
    }
    /// What the Server holds of the Thread's Delegates (ADR 0047).
    pub fn delegating(self) -> &'a crate::delegate::Delegating {
        &self.activity.delegating
    }
    pub fn working_descendants(self) -> usize {
        self.activity
            .order
            .iter()
            .filter(|key| self.activity.agents[*key].working())
            .count()
    }
    /// Whether work goes on behind Main: what runs behind it
    /// ([`Self::running_behind`]), a PR watch that holds the Thread (T3's
    /// awaited watch task, ADR 0046), or Delegates it waits on (ADR 0047).
    /// The Notice waits for it, and the nav counts it as working.
    pub fn background_work(self) -> bool {
        self.running_behind() || self.activity.watching.holds() || self.activity.delegating.holds
    }
    /// Whether something runs behind Main: a Subagent, or a background task
    /// (a shell, a monitor) of Main's transcript. Unlike a watch, this cuts
    /// off if its Session goes.
    pub fn running_behind(self) -> bool {
        self.working_descendants() > 0
            || self.main().transcript().progress().working_background() > 0
    }
    /// What runs right now, as the inputs that say so: Main's turn, its
    /// background tasks (shells, monitors), each live Subagent's status,
    /// whose turn has its prompt, and how long each one's turn and open
    /// calls have run.
    /// A replay never reads anything as running and a `Connect` retires
    /// what it did read, so a watcher fed the log is told these after.
    pub fn now(self, at: Instant) -> Vec<ActivityInput> {
        use transcript::Status;
        let transcript = self.main().transcript();
        let run = match transcript.status() {
            Status::Streaming => Some(crate::RunState::Running),
            Status::Blocked => Some(crate::RunState::RequiresAction),
            Status::Idle | Status::Closed => None,
        };
        let tasks = transcript.progress().background();
        let main = run
            .map(|state| SessionEvent::RunState { state })
            .into_iter()
            .chain((!tasks.is_empty()).then(|| SessionEvent::Progress {
                event: crate::progress::ProgressEvent::BackgroundSnapshot {
                    tasks: tasks.to_vec(),
                },
            }))
            .map(|event| ActivityInput::Main {
                input: Input::Event(event),
                at,
            });
        let agents = self
            .activity
            .agents
            .iter()
            .filter(|(_, agent)| agent.state.fresh)
            .map(|(key, agent)| ActivityInput::Observe {
                generation: self.activity.generation,
                event: ActivityEvent::Status {
                    key: key.clone(),
                    state: agent.state.status,
                },
                at,
            });
        let subagents = self.activity.agents.iter();
        let prompted = subagents
            .map(|(key, agent)| (Subject::Subagent(key.clone()), &agent.state))
            .chain([(Subject::Main, &self.activity.main)])
            .filter(|(_, state)| state.transcript.prompted())
            .map(|(subject, _)| ActivityInput::Prompted(subject));
        let open = std::iter::once((Subject::Main, &self.activity.main))
            .chain(
                self.activity
                    .agents
                    .iter()
                    .filter(|(_, agent)| agent.state.fresh)
                    .map(|(key, agent)| (Subject::Subagent(key.clone()), &agent.state)),
            )
            .filter_map(|(subject, state)| {
                let turn = state
                    .transcript
                    .turn_started()
                    .map(|started| at.saturating_duration_since(started));
                let calls = state.running_calls(at);
                (turn.is_some() || !calls.is_empty())
                    .then_some(ActivityInput::Running { subject, turn, calls, at })
            });
        // These last: a status starts a turn's clock, or retires calls.
        main.chain(agents).chain(prompted).chain(open).collect()
    }
    /// Is an operator prompt out and unanswered — from the live prompt
    /// until the root turn end that answers it? True before the provider
    /// has streamed a byte, which `SubjectView::busy` is not.
    pub fn main_operator_turn(self) -> bool {
        self.activity.main.transcript.prompted()
    }
    /// Is a live Session feeding this Activity?
    pub fn connected(self) -> bool {
        self.activity.connected
    }
}

#[derive(Clone, Copy)]
pub struct SubjectView<'a> {
    state: &'a SubjectState,
}
impl<'a> SubjectView<'a> {
    pub fn transcript(self) -> &'a Transcript {
        &self.state.transcript
    }
    pub fn timings(self) -> &'a HashMap<String, ToolTiming> {
        &self.state.timings
    }
    pub fn tool_timings(self) -> &'a HashMap<String, ToolTiming> {
        self.timings()
    }
    pub fn status(self) -> AgentStatus {
        self.state.status
    }
    pub fn fresh(self) -> bool {
        self.state.fresh
    }
    pub fn busy(self) -> bool {
        self.state.busy
    }
    pub fn coverage(self) -> TranscriptCoverage {
        self.state.coverage()
    }
    pub fn last_outcome(self) -> Option<&'a TurnOutcome> {
        self.state.last_outcome.as_ref()
    }
    pub fn revision(self) -> u64 {
        self.state.revision
    }
    /// Presentation revisions for the transcript body and restored tool timings.
    /// This excludes `revision()`, which only tracks history rebuilds.
    pub fn presentation_revision(self) -> (u64, u64) {
        (
            self.state.transcript.revision(),
            self.state.timings_revision,
        )
    }
    pub fn alias_needs_history(self) -> bool {
        !self.state.retained || self.state.rehydrated
    }
    pub fn retained(self) -> bool {
        self.state.retained && !self.state.hidden
    }
}

#[derive(Clone, Copy)]
pub struct AgentView<'a> {
    agent: &'a AgentState,
}
impl<'a> AgentView<'a> {
    pub fn info(self) -> &'a AgentInfo {
        &self.agent.info
    }
    pub fn key(self) -> &'a AgentKey {
        &self.agent.info.key
    }
    pub fn subject(self) -> Subject {
        Subject::Subagent(self.agent.info.key.clone())
    }
    pub fn transcript(self) -> &'a Transcript {
        &self.agent.state.transcript
    }
    pub fn timings(self) -> &'a HashMap<String, ToolTiming> {
        &self.agent.state.timings
    }
    pub fn tool_timings(self) -> &'a HashMap<String, ToolTiming> {
        self.timings()
    }
    pub fn status(self) -> AgentStatus {
        self.agent.state.status
    }
    /// Its last finished run, when one was observed.
    pub fn ran(self) -> Option<AgentRan> {
        self.agent.ran
    }
    /// When the agent was first seen, on the activity's own sequence: its
    /// start order among its siblings (larger is newer).
    pub fn discovered(self) -> u64 {
        self.agent.discovered
    }
    pub fn fresh(self) -> bool {
        self.agent.state.fresh
    }
    /// Working now: what `ActivityView::working_descendants` counts.
    pub fn working(self) -> bool {
        self.agent.working()
    }
    /// Live and not settled: working, or held on a Decision, or not yet
    /// heard from.
    pub fn running(self) -> bool {
        self.fresh()
            && matches!(
                self.status(),
                AgentStatus::Working
                    | AgentStatus::Pending
                    | AgentStatus::Waiting
                    | AgentStatus::Unknown
            )
    }
    pub fn coverage(self) -> TranscriptCoverage {
        self.agent.state.coverage()
    }
    pub fn retained(self) -> bool {
        self.agent.state.retained && !self.agent.state.hidden
    }
    pub fn last_outcome(self) -> Option<&'a TurnOutcome> {
        self.agent.state.last_outcome.as_ref()
    }
}

impl ExecutionEvent {
    pub fn from_session(event: &SessionEvent) -> Option<Self> {
        Some(match event {
            SessionEvent::Progress { event } => Self::Progress {
                event: event.clone(),
            },
            SessionEvent::ContentBoundary => Self::ContentBoundary,
            SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            } => Self::ReasoningSummaryPart {
                item_id: item_id.clone(),
                summary_index: *summary_index,
                text: text.clone(),
                snapshot: *snapshot,
            },
            SessionEvent::ToolOutputDelta { id, text } => Self::ToolOutputDelta {
                id: id.clone(),
                text: text.clone(),
            },
            SessionEvent::FileChanges { id, edits } => Self::FileChanges {
                id: id.clone(),
                edits: edits.clone(),
            },
            SessionEvent::TurnDiff { turn_id, diff } => Self::TurnDiff {
                turn_id: turn_id.clone(),
                diff: diff.clone(),
            },
            SessionEvent::TextDelta { text } => Self::TextDelta { text: text.clone() },
            SessionEvent::ThinkingDelta { text } => Self::ThinkingDelta { text: text.clone() },
            SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            } => Self::ReasoningSummaryDelta {
                text: text.clone(),
                summary_index: *summary_index,
            },
            SessionEvent::ToolStarted { id, name, input } => Self::ToolStarted {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            },
            SessionEvent::ToolCompleted {
                id,
                output,
                is_error,
                result,
            } => Self::ToolCompleted {
                id: id.clone(),
                output: output.clone(),
                is_error: *is_error,
                result: result.clone(),
            },
            SessionEvent::TurnEnded { outcome, cost_usd } => Self::TurnEnded {
                outcome: outcome.clone(),
                cost_usd: *cost_usd,
            },
            SessionEvent::TokenUsage {
                total_tokens,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
                context_window,
            } => Self::TokenUsage {
                total_tokens: *total_tokens,
                input_tokens: *input_tokens,
                cached_input_tokens: *cached_input_tokens,
                output_tokens: *output_tokens,
                reasoning_output_tokens: *reasoning_output_tokens,
                context_window: *context_window,
            },
            SessionEvent::ContextUsage {
                total_tokens,
                context_window,
            } => Self::ContextUsage {
                total_tokens: *total_tokens,
                context_window: *context_window,
            },
            SessionEvent::UsageDetails { details } => Self::UsageDetails {
                details: details.clone(),
            },
            _ => return None,
        })
    }

    pub fn into_input(self) -> Input {
        Input::Event(match self {
            Self::Progress { event } => SessionEvent::Progress { event },
            Self::ContentBoundary => SessionEvent::ContentBoundary,
            Self::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            } => SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            },
            Self::ToolOutputDelta { id, text } => SessionEvent::ToolOutputDelta { id, text },
            Self::FileChanges { id, edits } => SessionEvent::FileChanges { id, edits },
            Self::TurnDiff { turn_id, diff } => SessionEvent::TurnDiff { turn_id, diff },
            Self::TextDelta { text } | Self::TextSnapshot { text } => {
                SessionEvent::TextDelta { text }
            }
            Self::Text { text } => SessionEvent::TextDelta {
                text: format!("{text}\n\n"),
            },
            Self::ThinkingDelta { text }
            | Self::Thinking { text }
            | Self::ThinkingSnapshot { text } => SessionEvent::ThinkingDelta { text },
            Self::Retract { .. } => unreachable!("retractions are folded before transcript input"),
            Self::ReasoningSummaryDelta {
                text,
                summary_index,
            } => SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            },
            Self::Prompt { text } => return Input::Prompt(text),
            Self::Notice { text } => return Input::Notice(text),
            Self::Answered { allowed, tool_name } => {
                return Input::Answered { allowed, tool_name }
            }
            Self::ToolStarted { id, name, input } => SessionEvent::ToolStarted { id, name, input },
            Self::ToolCompleted {
                id,
                output,
                is_error,
                result,
            } => SessionEvent::ToolCompleted {
                id,
                output,
                is_error,
                result,
            },
            Self::TurnEnded { outcome, cost_usd } => SessionEvent::TurnEnded { outcome, cost_usd },
            Self::TokenUsage {
                total_tokens,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
                context_window,
            } => SessionEvent::TokenUsage {
                total_tokens,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
                context_window,
            },
            Self::ContextUsage {
                total_tokens,
                context_window,
            } => SessionEvent::ContextUsage {
                total_tokens,
                context_window,
            },
            Self::UsageDetails { details } => SessionEvent::UsageDetails { details },
        })
    }
}

fn delivery_id(event: &ExecutionEvent, id: Option<&str>) -> Option<String> {
    let kind = match event {
        ExecutionEvent::Text { .. } => "text",
        ExecutionEvent::Thinking { .. } => "thinking",
        ExecutionEvent::Prompt { .. } => "prompt",
        ExecutionEvent::Notice { .. } | ExecutionEvent::Answered { .. } => "notice",
        ExecutionEvent::ToolStarted { .. } => "tool-start",
        ExecutionEvent::ToolCompleted { .. } => "tool-end",
        ExecutionEvent::TurnEnded { .. } => "turn-end",
        _ => return None,
    };
    id.map(|id| format!("{kind}:{id}"))
}

/// Note what one record's input wrote, for trimming it later: name it the
/// author of every Block it gave content, and answer the newest Block it
/// wrote at all. `newest` is the newest Block before the input applied.
///
/// The record is its `serial`.
fn attribute(
    authors: &mut BTreeMap<BlockId, u64>,
    transcript: &Transcript,
    serial: u64,
    input: &Input,
    update: &transcript::Update,
    newest: Option<BlockId>,
) -> Option<BlockId> {
    let extends = extends(input);
    for id in &update.dirty {
        if extends || newest.is_none_or(|newest| *id > newest) {
            authors.insert(*id, serial);
        }
    }
    // A repeated start, or a summary part's unchanged snapshot, changes
    // nothing here; a replay without the Block it found would begin one.
    let consulted = match input {
        _ if !update.dirty.is_empty() => None,
        Input::Event(SessionEvent::ToolStarted { id, .. }) => transcript
            .blocks()
            .iter()
            .rev()
            .find(|block| matches!(&block.body, transcript::Body::Tool(tool) if &tool.call == id))
            .map(|block| block.id),
        Input::Event(SessionEvent::ReasoningSummaryPart {
            item_id,
            summary_index,
            ..
        }) => transcript.reasoning_part(item_id, *summary_index),
        _ => None,
    };
    if let Some(id) = consulted {
        authors.insert(id, serial);
    }
    let drawn = update.dirty.iter().copied().max().max(consulted);
    drawn.or(update.unseen)
}

/// A result that came before its call's row wrote nothing; the start that
/// settles it writes the row for both. The result reaches that row too, so
/// trimming it rebuilds instead of leaving the row settled by a record no
/// longer retained. The transcript holds such a result for the turn only.
fn adopt_orphans(records: &mut VecDeque<Record>, at: usize) {
    let Record {
        input: Input::Event(SessionEvent::ToolStarted { id: call, .. }),
        reach: Some(reach),
        ..
    } = &records[at]
    else {
        return;
    };
    let (call, reach) = (call.clone(), *reach);
    for record in records.range_mut(..at).rev() {
        match &record.input {
            Input::Event(SessionEvent::TurnEnded { .. } | SessionEvent::Closed { .. }) => break,
            Input::Event(SessionEvent::ToolCompleted { id, .. })
                if *id == call && record.reach.is_none() =>
            {
                record.reach = Some(reach);
            }
            _ => {}
        }
    }
}

/// What a live Session says and no log keeps, that draws no row. It is no
/// record either: a rebuild goes on without it, as a reload does.
fn unlogged(input: &Input) -> bool {
    matches!(
        input,
        Input::Event(
            SessionEvent::DecisionRequested { .. }
                | SessionEvent::HookRan { .. }
                | SessionEvent::ThinkingTokens { .. }
                | SessionEvent::RateLimits(_)
                | SessionEvent::AccountLabel(_)
                | SessionEvent::Handshake { .. }
                | SessionEvent::ControlRefused { .. }
                | SessionEvent::Commands { .. }
                | SessionEvent::PermissionMode { .. }
                | SessionEvent::Models { .. }
                | SessionEvent::McpServers { .. }
                | SessionEvent::McpAuthorization { .. }
                | SessionEvent::Queue(_)
                | SessionEvent::ScheduledWork { .. }
        )
    )
}

/// Whether `input` only reports on the run (its phase, its token usage)
/// and so can never write a Block when it carries none.
fn reports(input: &Input) -> bool {
    matches!(
        input,
        Input::Event(
            SessionEvent::Progress { .. }
                | SessionEvent::TokenUsage { .. }
                | SessionEvent::UsageDetails { .. }
                | SessionEvent::ContextUsage { .. }
                | SessionEvent::ContextDetails { .. }
        )
    )
}

/// Whether `input` can grow a Block an earlier record began (streamed
/// prose, a thought, a summary, a turn's completion stamp) rather than
/// only settle it. Replayed without that Block, it would begin its own.
fn extends(input: &Input) -> bool {
    matches!(
        input,
        Input::CompletionObservation { .. }
            | Input::Event(
                SessionEvent::TextDelta { .. }
                    | SessionEvent::ThinkingDelta { .. }
                    | SessionEvent::ReasoningSummaryDelta { .. }
                    | SessionEvent::ReasoningSummaryPart { .. }
            )
    )
}

/// The call `input` says is being written.
fn drafted(input: &Input) -> Option<&String> {
    match input {
        Input::Event(SessionEvent::ToolDraft { id, .. }) => Some(id),
        _ => None,
    }
}

/// Take `next` in place of `previous`, when both are drafts of one call: each
/// is all that is written so far.
fn redraft(previous: &mut Input, next: &Input) -> bool {
    let same = drafted(previous).is_some() && drafted(previous) == drafted(next);
    if same {
        previous.clone_from(next);
    }
    same
}

fn append_delta(previous: &mut Input, next: &Input) -> bool {
    match (previous, next) {
        (
            Input::Event(SessionEvent::ToolOutputDelta { id, text }),
            Input::Event(SessionEvent::ToolOutputDelta {
                id: next,
                text: more,
            }),
        ) if id == next => {
            text.push_str(more);
            true
        }
        (
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot: false,
            }),
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id: next,
                summary_index: part,
                text: more,
                snapshot: false,
            }),
        ) if item_id == next && summary_index == part => {
            text.push_str(more);
            true
        }
        (
            Input::Event(SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            }),
            Input::Event(SessionEvent::ReasoningSummaryDelta {
                text: more,
                summary_index: part,
            }),
        ) if summary_index == part => {
            text.push_str(more);
            true
        }
        (
            Input::Event(SessionEvent::TextDelta { text: a }),
            Input::Event(SessionEvent::TextDelta { text: b }),
        )
        | (
            Input::Event(SessionEvent::ThinkingDelta { text: a }),
            Input::Event(SessionEvent::ThinkingDelta { text: b }),
        ) => {
            a.push_str(b);
            true
        }
        _ => false,
    }
}

pub fn input_bytes(input: &Input) -> usize {
    match input {
        Input::Prompt(text) | Input::Notice(text) => text.len(),
        Input::Wake(wake) => wake.text.len() + wake.summary.len(),
        Input::Event(event) => match event {
            SessionEvent::ReasoningSummaryPart { item_id, text, .. } => item_id.len() + text.len(),
            SessionEvent::ToolOutputDelta { id, text } => id.len() + text.len(),
            SessionEvent::Progress { event } => event.retained_bytes(),
            SessionEvent::TextDelta { text }
            | SessionEvent::ThinkingDelta { text }
            | SessionEvent::ReasoningSummaryDelta { text, .. } => text.len(),
            SessionEvent::ToolStarted { id, name, input } => {
                id.len() + name.len() + input.to_string().len()
            }
            SessionEvent::ToolCompleted {
                id, output, result, ..
            } => {
                id.len()
                    + output.len()
                    + match result {
                        ToolResult::Command { stdout, stderr, .. } => stdout.len() + stderr.len(),
                        ToolResult::Structured { value, .. } => value.to_string().len(),
                        ToolResult::Preview {
                            preview,
                            result_line,
                            ..
                        } => {
                            preview.as_ref().map_or(0, |preview| preview.text.len())
                                + result_line.as_ref().map_or(0, String::len)
                        }
                        ToolResult::FileEdit { path, hunks } => {
                            path.len()
                                + hunks
                                    .iter()
                                    .flat_map(|hunk| &hunk.lines)
                                    .map(String::len)
                                    .sum::<usize>()
                        }
                        ToolResult::FileEdits { edits } => edits
                            .iter()
                            .map(|edit| {
                                edit.path.len()
                                    + edit
                                        .hunks
                                        .iter()
                                        .flat_map(|hunk| &hunk.lines)
                                        .map(String::len)
                                        .sum::<usize>()
                            })
                            .sum(),
                        ToolResult::Background { task } => task.len(),
                        ToolResult::Opaque | ToolResult::Image => 0,
                    }
            }
            _ => 64,
        },
        _ => 64,
    }
}

/// What a record keeps of an input the row has taken: a settled call's
/// provider payload only as the row holds it (`ToolResult::Preview`), so a
/// rebuild reads the same row without the payload (ADR 0032).
fn held_input(input: Input, transcript: &Transcript) -> Input {
    let Input::Event(SessionEvent::ToolCompleted {
        id,
        output,
        is_error,
        result: ToolResult::Structured { value, duration_ms },
    }) = input
    else {
        return input;
    };
    let result = match transcript.tool(&id) {
        Some(row) => ToolResult::Preview {
            preview: row.structured_preview.clone(),
            result_line: row.result_line.clone(),
            duration_ms,
        },
        None => ToolResult::Structured { value, duration_ms },
    };
    Input::Event(SessionEvent::ToolCompleted {
        id,
        output,
        is_error,
        result,
    })
}

fn bounded_input(input: &Input, capacity: usize) -> Input {
    fn tail(text: &str, capacity: usize) -> String {
        let mut start = text.len().saturating_sub(capacity);
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        text[start..].to_string()
    }
    match input {
        Input::Event(SessionEvent::TextDelta { text }) => Input::Event(SessionEvent::TextDelta {
            text: tail(text, capacity),
        }),
        Input::Event(SessionEvent::ThinkingDelta { text }) => {
            Input::Event(SessionEvent::ThinkingDelta {
                text: tail(text, capacity),
            })
        }
        Input::Prompt(text) => Input::Prompt(tail(text, capacity)),
        Input::Wake(wake) => Input::Wake(crate::wake::Wake {
            text: tail(&wake.text, capacity),
            ..wake.clone()
        }),
        Input::Notice(text) => Input::Notice(tail(text, capacity)),
        _ => Input::Notice(
            "Earlier output omitted from the live view"
                .chars()
                .take(capacity)
                .collect(),
        ),
    }
}

fn merge_updates(mut first: transcript::Update, second: transcript::Update) -> transcript::Update {
    first.dirty.extend(second.dirty);
    first.evicted.extend(second.evicted);
    first.boundary = second.boundary.or(first.boundary);
    first
}

#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod retention_tests;
#[cfg(test)]
mod running_tests;


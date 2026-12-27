//! The automation API (ADR 0027): how a script, the `ferrite` CLI or an
//! agent in one Thread starts, prompts and waits on other Threads. One
//! JSON object per line on a socket of its own beside the windows'
//! (`api.sock`), in Herdr's request shape:
//!
//! - request `{"id":"1","method":"agent.prompt","params":{…}}`
//! - success `{"id":"1","result":{…}}`
//! - failure `{"id":"1","error":{"code":"agent_blocked","message":"…"}}`
//! - event   `{"id":"1","event":{"event":"attention",…}}`, after a
//!   subscription's success, under its id
//!
//! Each operation is declared once, in [`schema`]. A connection may ask
//! several things; a wait holds its own answer, not the connection. A
//! connection that closes ends its waits and subscriptions.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ferrite_core::checkout::WorkspaceBinding;
use crate::connection;
use crate::engine::Engine;
use ferrite_core::link::{self, TryClone};
use ferrite_core::project::{Project, ProjectId};
use ferrite_core::protocol::{
    self, ClosedBy, ErrorCode, PendingEntry, ServerMessage, WireError, WireHandle,
};
use ferrite_core::provider::Provider;
use ferrite_core::{Attention, ThreadId};

pub mod cli;
mod client;
pub mod mcp;
pub mod schema;
pub mod tools;

pub use schema::Method;

/// How long a prompt sent with `wait` may go without its agent seen at
/// work, once its Session is up, before the wait gives up
/// `agent_prompt_stalled` (Herdr's five seconds).
pub const STALL: Duration = Duration::from_secs(5);

/// API connections are numbered apart from windows' (from 1): a Decision's
/// `answered {client}` names either.
const FIRST_CALLER: CallerId = 1 << 32;

/// What every Session's agent is told about where it runs: its own Thread,
/// and, where the Server takes API connections, the socket and the binary
/// that speaks to it — the bundle's executable is rarely on `PATH`.
pub fn caller_environment(thread: ThreadId, socket: Option<&Path>) -> Vec<(&'static str, OsString)> {
    let mut env = vec![("FERRITE_THREAD_ID", thread.to_string().into())];
    if let Some(socket) = socket {
        env.push(("FERRITE_SOCKET", socket.into()));
        if let Ok(bin) = std::env::current_exe() {
            env.push(("FERRITE_BIN", bin.into()));
        }
    }
    env
}

// ------------------------------------------------------------- the wire

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Request {
    /// The caller's own name for the request: its answer, and a
    /// subscription's events, carry it back.
    pub id: String,
    #[serde(flatten)]
    pub method: Method,
    /// The Thread the call runs in (`FERRITE_THREAD_ID`), when it runs in
    /// one: what it may call is its operation's [`schema::Callers`], and a
    /// report or proposal is that Thread's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Response {
    Result { id: String, result: Value },
    Error { id: String, error: ApiError },
    Event { id: String, event: Event },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiError {
    pub code: Code,
    pub message: String,
    /// The Thread a refusal leaves behind (`agent_not_ready`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
}

impl ApiError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            thread: None,
        }
    }

    pub fn on(self, thread: ThreadId) -> Self {
        Self {
            thread: Some(thread),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The line is not a request, or its parameters are not valid.
    InvalidRequest,
    UnknownMethod,
    /// No Thread has that id: the Store never held it, or it was deleted
    /// (Herdr's `pane_not_found`). A parked one is `thread_parked`.
    UnknownThread,
    /// No Project has that id.
    ProjectNotFound,
    /// The Thread has no pending Decision with that id.
    UnknownDecision,
    /// A Decision waits on the Thread: the prompt was not sent.
    AgentBlocked,
    /// The agent was not seen at work within [`STALL`] of its prompt. The
    /// prompt may still have arrived.
    AgentPromptStalled,
    /// A Thread started with `ready` is blocked, or was not up in time. It
    /// stays; the refusal names it.
    AgentNotReady,
    /// The Thread works in no worktree, or its worktree is gone.
    WorktreeNotFound,
    /// The worktree holds modified or untracked files: nothing was removed.
    DirtyWorktreeRequiresForce,
    /// The caller's timeout ran out. Nothing was undone.
    Timeout,
    /// The Thread closed (parked or deleted) while the wait ran.
    ThreadClosed,
    /// No `ferrite --headless` window is attached to take a `window.*`
    /// action.
    NoHeadlessWindow,
    AlreadyAnswered,
    InvalidAnswer,
    /// No Task has that id.
    UnknownTask,
    /// No Workflow has that id.
    UnknownWorkflow,
    /// The Workflow has no Step with that id.
    UnknownStep,
    /// A report from a Thread that is no Task's Worker.
    NotAWorker,
    /// The Task's state does not allow it.
    NotNow,
    /// No proposal has that id (#224).
    UnknownProposal,
    /// A proposal from a Thread that is no Project's Coordinator.
    NotACoordinator,
    Failed,
    /// The CLI's own: no Server answers at the socket.
    ServerUnavailable,
    /// A Coordinator's Thread asked for what only the operator does: it
    /// raises a proposal instead (#224).
    ProposeInstead,
    /// The Thread is parked, not gone: the refusal names it.
    ThreadParked,
    /// A Thread from another machine (`delegated_from`), or a Delegate
    /// to start, while this machine's Settings › Labs › Linked machines is
    /// off.
    LinkedMachinesOff,
    /// A capped Thread (`thread.start`'s `mode`) was asked to carry or
    /// take what would widen how far its agent goes without asking: an
    /// argument, or an answer that remembers a choice. The refusal names it; nothing was started or answered.
    WidensCap,
    /// The Thread started no Delegate with that id (T3's
    /// `task_not_found`).
    UnknownDelegate,
    /// The Thread started no managed Subagent with that id.
    UnknownSubagent,
    /// A `delegate.start` left out what it must name there, its `project`
    /// or `model`; the refusal says which (T3's `target_required`).
    TargetRequired,
}

impl From<crate::factory::Refusal> for ApiError {
    fn from(refusal: crate::factory::Refusal) -> Self {
        use crate::factory::RefusalCode;
        let code = match refusal.code {
            RefusalCode::UnknownTask => Code::UnknownTask,
            RefusalCode::UnknownWorkflow => Code::UnknownWorkflow,
            RefusalCode::UnknownStep => Code::UnknownStep,
            RefusalCode::NotAWorker => Code::NotAWorker,
            RefusalCode::NotNow => Code::NotNow,
            RefusalCode::UnknownProposal => Code::UnknownProposal,
            RefusalCode::NotACoordinator => Code::NotACoordinator,
            RefusalCode::Invalid => Code::InvalidRequest,
            RefusalCode::Failed => Code::Failed,
        };
        Self::new(code, refusal.message)
    }
}

impl From<WireError> for ApiError {
    fn from(error: WireError) -> Self {
        let code = match error.code {
            ErrorCode::UnknownThread => Code::UnknownThread,
            ErrorCode::AlreadyAnswered => Code::AlreadyAnswered,
            ErrorCode::InvalidAnswer => Code::InvalidAnswer,
            _ => Code::Failed,
        };
        Self::new(code, error.message)
    }
}

/// One open Thread, as every answer about one names it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThreadInfo {
    pub thread: ThreadId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub provider: Provider,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub attention: Attention,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Shown in the focused Pane of the window that has the operator's
    /// focus.
    pub focused: bool,
    /// The Project it belongs to, by `project.list`'s `id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The provider's own id for the conversation, which it resumes from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_session: Option<String>,
    /// The change its Attention was last counted at, one count for every
    /// Thread this boot: a higher number means something happened since.
    pub attention_seq: u64,
    /// `attention_seq` when its last turn ended (its Attention came to
    /// rest from work): Herdr's `completion_seq`. Absent until a turn has
    /// ended since it last opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_seq: Option<u64>,
    /// The Server's boot those two count in: another after a restart, when
    /// they start over.
    pub boot: String,
    /// A prompt is held for its starting Session.
    pub held_prompt: bool,
    /// Prompts waiting in the provider's queue.
    pub queued_prompts: u32,
    /// A window's Composer for it holds text not yet sent.
    pub draft: bool,
    /// The worktree it works in, when it works in one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<PathBuf>,
    /// Whose it is when not the operator's (ADR 0037).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<schema::Owner>,
    /// The branch of that worktree, when Ferrite made it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The Thread on another machine that delegated it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegated_from: Option<ferrite_core::DelegatedFrom>,
    /// How its latest turn ended, once it has and nothing follows it
    /// (`Engine::ended_turn`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<Outcome>,
}

/// How a turn ended, as the API says it (T3 Code's turn states).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Failed,
    Interrupted,
}

impl From<&ferrite_core::TurnOutcome> for Outcome {
    fn from(outcome: &ferrite_core::TurnOutcome) -> Self {
        match outcome {
            ferrite_core::TurnOutcome::Completed => Self::Completed,
            ferrite_core::TurnOutcome::Error(_) => Self::Failed,
            ferrite_core::TurnOutcome::Interrupted => Self::Interrupted,
        }
    }
}

/// `agent.result`'s answer: how `thread`'s latest turn ended and its
/// final reply in full, or a failed turn's error in its place.
pub fn turn_answer(
    thread: ThreadId,
    outcome: Option<&ferrite_core::TurnOutcome>,
    reply: Option<String>,
    parked: bool,
) -> Value {
    let text = match outcome {
        Some(ferrite_core::TurnOutcome::Error(error)) => Some(error.clone()),
        _ => reply,
    };
    json!({
        "thread": thread,
        "outcome": outcome.map(Outcome::from),
        "text": text,
        "parked": parked,
    })
}

pub fn thread_info(engine: &Engine, thread: ThreadId) -> Option<ThreadInfo> {
    let view = engine.thread(thread)?;
    let worktree = match view.workspace() {
        Some(WorkspaceBinding::Worktree { path, .. }) => Some(path),
        _ => None,
    };
    Some(ThreadInfo {
        thread,
        title: view.title().map(Into::into),
        provider: view.provider(),
        model: view.model().map(Into::into),
        effort: view.effort().map(Into::into),
        attention: engine.attention(thread)?,
        cwd: view.workspace().map(|binding| binding.cwd().to_path_buf()),
        focused: engine.focused_thread() == Some(thread),
        project: engine.project_id(thread).map(project_id),
        provider_session: view.provider_session().map(Into::into),
        attention_seq: engine.attention_seq(thread),
        completion_seq: engine.completion_seq(thread),
        boot: engine.boot_id().into(),
        held_prompt: engine.holds_prompt(thread),
        queued_prompts: view.provider_queue_len().try_into().unwrap_or(u32::MAX),
        draft: engine.composing(thread),
        worktree: worktree.cloned(),
        branch: worktree
            .and_then(|path| engine.registry().branch_for(path))
            .map(Into::into),
        owner: view.owner().map(owner),
        delegated_from: view.delegated_from().cloned(),
        turn: engine.ended_turn(thread).as_ref().map(Outcome::from),
    })
}

/// A Thread's owner as the API spells it.
pub fn owner(owner: &ferrite_core::ThreadOwner) -> schema::Owner {
    match owner {
        ferrite_core::ThreadOwner::Task(task) => schema::Owner::Task(task.clone()),
        ferrite_core::ThreadOwner::Factory(project) => schema::Owner::Factory(project_id(*project)),
    }
}

/// A Project's id as the API spells it: a string, as Herdr's workspace
/// ids are.
pub fn project_id(project: ProjectId) -> String {
    project.get().to_string()
}

/// One Project (Herdr's Space), as every answer about one names it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectInfo {
    pub id: String,
    /// What the nav calls it.
    pub label: String,
    /// It holds the Thread the operator is looking at.
    pub focused: bool,
    /// Its open Threads.
    pub thread_count: usize,
    /// Its first directory, where its Threads work.
    pub directory: PathBuf,
    /// The git checkout its first directory is; `None` outside git.
    pub worktree: Option<ProjectCheckout>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectCheckout {
    /// The repository's main checkout, which every worktree of it shares.
    pub repo_key: PathBuf,
    pub checkout_path: PathBuf,
    /// The directory is a linked worktree, not the main checkout.
    pub is_linked_worktree: bool,
    /// Which repository it is on every machine, `host/owner/name` of its
    /// primary remote (`repository::repository_key`, T3 Code's repository
    /// identity); absent with no remote on a host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

/// Every Project, as `project.list` answers: `project_info` of each. Each
/// open Thread's Project is read once.
pub fn project_infos(engine: &Engine) -> Vec<ProjectInfo> {
    let threads = threads_by_project(engine);
    engine.registry().projects().iter().map(|project| info(engine, project, &threads)).collect()
}

/// One Project, as every operation on it answers. Its folder is looked at
/// first (`Looked`).
pub fn project_info(engine: &Engine, project: ProjectId) -> Option<ProjectInfo> {
    let project = engine.registry().project(project)?;
    Some(info(engine, project, &threads_by_project(engine)))
}

/// How many open Threads each Project has.
fn threads_by_project(engine: &Engine) -> BTreeMap<ProjectId, usize> {
    let mut threads: BTreeMap<ProjectId, usize> = BTreeMap::new();
    for thread in engine.open_threads() {
        if let Some(project) = engine.project_id(*thread) {
            *threads.entry(project).or_default() += 1;
        }
    }
    threads
}

fn info(engine: &Engine, project: &Project, threads: &BTreeMap<ProjectId, usize>) -> ProjectInfo {
    let focused = engine
        .focused_thread()
        .and_then(|thread| engine.project_id(thread));
    let looked = engine.registry().looked();
    ProjectInfo {
        id: project_id(project.id),
        label: project.title.clone(),
        focused: focused == Some(project.id),
        thread_count: threads.get(&project.id).copied().unwrap_or(0),
        directory: project.root.clone(),
        worktree: looked.checkout_of(&project.root).map(|checkout| ProjectCheckout {
            repo_key: checkout.repo,
            checkout_path: project.root.clone(),
            is_linked_worktree: checkout.linked,
            repository: looked.repository_key(&project.root),
        }),
    }
}

/// `{"thread": …}`: what every operation on one Thread answers.
pub fn thread_result(engine: &Engine, thread: ThreadId) -> Result<Value, ApiError> {
    thread_info(engine, thread)
        .map(|info| json!({ "thread": info }))
        .ok_or_else(unknown_thread)
}

pub fn unknown_thread() -> ApiError {
    ApiError::new(Code::UnknownThread, "no Thread has that id")
}

/// `thread` is parked, not gone: its history stays, and `thread.revive`
/// starts it again.
pub fn thread_parked(thread: ThreadId) -> ApiError {
    ApiError::new(
        Code::ThreadParked,
        format!("Thread {thread} is parked: its history stays (thread.revive starts it again)"),
    )
    .on(thread)
}

/// What a subscription hears.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    ThreadOpened {
        thread: ThreadInfo,
    },
    /// Parked or deleted.
    ThreadClosed {
        thread: ThreadId,
    },
    Attention {
        thread: ThreadId,
        attention: Attention,
    },
    DecisionRequested {
        decision: PendingEntry,
    },
    DecisionClosed {
        thread: ThreadId,
        handle: WireHandle,
        by: ClosedBy,
    },
}

impl Event {
    fn thread(&self) -> ThreadId {
        match self {
            Event::ThreadOpened { thread } => thread.thread,
            Event::ThreadClosed { thread }
            | Event::Attention { thread, .. }
            | Event::DecisionClosed { thread, .. } => *thread,
            Event::DecisionRequested { decision } => decision.thread,
        }
    }
}

/// A line as a request, or the error that answers it: an unknown method
/// is told apart from a malformed request. An id that is not a string (so
/// refused) comes back as its JSON text, for the caller to match.
pub fn decode(line: &[u8]) -> Result<Request, Response> {
    serde_json::from_slice(line).map_err(|error| {
        let value: Value = serde_json::from_slice(line).unwrap_or_default();
        let id = match &value["id"] {
            Value::String(id) => id.clone(),
            Value::Null => String::new(),
            id => id.to_string(),
        };
        let known = value["method"]
            .as_str()
            .map(|method| Method::OPERATIONS.iter().any(|op| op.name == method));
        let code = match known {
            Some(false) => Code::UnknownMethod,
            _ => Code::InvalidRequest,
        };
        Response::Error {
            id,
            error: ApiError::new(code, error.to_string()),
        }
    })
}

// ------------------------------------------------------------ waiting

/// How long `thread.start --ready` gives its agent when not told: Herdr's
/// `agent start --timeout 20000`.
pub const READY: Duration = Duration::from_secs(20);

/// What a wait waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Until {
    /// Idle, done or blocked: anything but working.
    Settled,
    Attention(Attention),
    /// Any one of these (`agent.prompt --until working --until blocked`).
    AnyOf(Vec<Attention>),
    /// Up and ready for a prompt: its Session started, and idle or done.
    Ready,
    /// Up and at work on the prompt it started with: working, blocked on
    /// a Decision, or done (`thread.start --ready --prompt`).
    Taken,
    /// Its latest turn ended and nothing follows it (`Seen::ended`).
    TurnEnded,
}

impl Until {
    fn reached(&self, seen: Seen) -> bool {
        match self {
            Until::Settled => seen.attention != Attention::Working,
            Until::Attention(wanted) => seen.attention == *wanted,
            Until::AnyOf(wanted) => wanted.contains(&seen.attention),
            Until::Ready => {
                !seen.starting && matches!(seen.attention, Attention::Idle | Attention::Done)
            }
            Until::Taken => !seen.starting,
            Until::TurnEnded => seen.ended,
        }
    }
}

/// What a wait sees of its Thread on one pass.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    pub attention: Attention,
    /// Its Session is starting: a prompt sent now is held until it is up.
    pub starting: bool,
    /// Its latest turn ended and nothing follows it (`Engine::ended_turn`):
    /// never for a blocked turn or a Thread never prompted.
    pub ended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    Reached,
    Stalled,
    TimedOut,
    /// A wait for `Ready` found the agent blocked, or ran out of time.
    NotReady,
}

/// `agent.wait`, and `agent.prompt` with `wait`, as Herdr waits: a prompt's
/// wait settles only once its agent was seen working (or blocked), so the
/// idle it was sent from never answers it, and it gives up
/// `agent_prompt_stalled` when the agent shows no work within [`STALL`] of
/// its Session being up.
#[derive(Debug, Clone)]
pub struct Wait {
    until: Until,
    deadline: Option<Instant>,
    /// A prompt's: the agent has not yet been seen at work.
    unseen: bool,
    /// When the stall clock started: the first pass the agent was still
    /// unseen with its Session up.
    stall_from: Option<Instant>,
}

impl Wait {
    pub fn until(until: Until, timeout: Option<Duration>, now: Instant) -> Self {
        Self {
            until,
            deadline: timeout.map(|timeout| now + timeout),
            unseen: false,
            stall_from: None,
        }
    }

    pub fn after_prompt(timeout: Option<Duration>, now: Instant) -> Self {
        Self::after_prompt_until(Until::Settled, timeout, now)
    }

    /// A prompt's wait for `until` rather than for its agent to settle:
    /// still never answered by what the agent was before the prompt.
    pub fn after_prompt_until(until: Until, timeout: Option<Duration>, now: Instant) -> Self {
        Self {
            unseen: true,
            ..Self::until(until, timeout, now)
        }
    }

    /// One pass: the answer once there is one.
    pub fn observe(&mut self, seen: Seen, now: Instant) -> Option<Settled> {
        if matches!(seen.attention, Attention::Working | Attention::Blocked) {
            self.unseen = false;
        }
        if !self.unseen && self.until.reached(seen) {
            return Some(Settled::Reached);
        }
        let ready = matches!(self.until, Until::Ready | Until::Taken);
        if self.until == Until::Ready && seen.attention == Attention::Blocked {
            return Some(Settled::NotReady);
        }
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            return Some(if ready {
                Settled::NotReady
            } else {
                Settled::TimedOut
            });
        }
        if self.unseen && !seen.starting {
            let from = *self.stall_from.get_or_insert(now);
            if now.duration_since(from) >= STALL {
                return Some(Settled::Stalled);
            }
        }
        None
    }
}

// ------------------------------------------------------------ transport

/// An API connection's number.
pub type CallerId = u64;

/// What the Server hears from API connections, in arrival order, on the
/// same channel as its windows.
pub enum Heard {
    /// A connection opened: where its answers go, one encoded line each.
    /// Always heard before anything it asks.
    Joined(CallerId, Sender<Vec<u8>>),
    Request(CallerId, Request),
    /// The connection asks nothing more: its reading side closed. It may
    /// still be listening (`echo … | nc -U` half-closes once it has asked).
    Hungup(CallerId),
}

/// Serve every API connection `listener`, listening at `address`, accepts,
/// for as long as the pump listens or until `Accepting::stop`.
pub fn accept_all(
    listener: link::Listener,
    address: &Path,
    heard: Sender<connection::Heard>,
) -> io::Result<Accepting> {
    let mut accepting = Accepting {
        address: address.to_owned(),
        heard,
        next: Arc::new(AtomicU64::new(FIRST_CALLER)),
        taking: None,
    };
    accepting.take(listener)?;
    Ok(accepting)
}

/// The API's connections, taken as they come (`accept_all`), but while a
/// restart hands over (`stop`): then a caller is refused, as in the gap
/// before its successor listens, and asks again, rather than being heard by
/// a Server that will not answer it.
pub struct Accepting {
    address: PathBuf,
    heard: Sender<connection::Heard>,
    /// The next connection's number, counting on across a `stop`.
    next: Arc<AtomicU64>,
    /// The thread that takes them, while it may; `None` once it has gone.
    taking: Option<Taking>,
}

struct Taking {
    /// `TAKING`, `STOPPING` once asked to stop, `GONE` once the thread
    /// has stopped taking.
    state: Arc<AtomicU8>,
    thread: std::thread::JoinHandle<()>,
}

/// How many of `stop`'s wake connections it holds open: one for each
/// instance a Windows listener may have waiting, and to spare.
const WAKES: usize = 4;
/// How long `stop` gives a wake connection to reach the accept before it
/// sends another.
const WAKE_WAIT: Duration = Duration::from_millis(10);

const TAKING: u8 = 0;
const STOPPING: u8 = 1;
const GONE: u8 = 2;

impl Accepting {
    fn take(&mut self, listener: link::Listener) -> io::Result<()> {
        let state = Arc::new(AtomicU8::new(TAKING));
        let (taking, next, heard) = (
            Arc::clone(&state),
            Arc::clone(&self.next),
            self.heard.clone(),
        );
        let thread = std::thread::Builder::new()
            .name("ferrite-api-accept".into())
            .spawn(move || {
                let take = |stream| {
                    let caller = next.fetch_add(1, Ordering::Relaxed);
                    if let Err(error) = serve(caller, stream, heard.clone()) {
                        ferrite_core::log!("api: a connection could not be served: {error}");
                    }
                };
                loop {
                    let stream = match listener.accept() {
                        Ok(stream) => stream,
                        Err(error) => {
                            ferrite_core::log!("api: stopped accepting: {error}");
                            taking.store(GONE, Ordering::SeqCst);
                            return;
                        }
                    };
                    let stopped = taking
                        .compare_exchange(STOPPING, GONE, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok();
                    // What woke it may be a caller that came just before the
                    // stop, so it is served, as is any behind it. The stop's
                    // own connection asks nothing and hangs up.
                    take(stream);
                    if stopped {
                        listener.close().into_iter().for_each(take);
                        return;
                    }
                }
            })?;
        self.taking = Some(Taking { state, thread });
        Ok(())
    }

    /// Take no more connections: the listener goes, so a caller is
    /// refused. Those connected already are served on, taken yet or not. A
    /// thread that cannot be woken from its accept takes connections still,
    /// and `resume` finds it so.
    pub fn stop(&mut self) {
        let Some(taking) = self.taking.take() else {
            return;
        };
        taking.state.store(STOPPING, Ordering::SeqCst);
        // A connection of its own wakes the thread from its accept, held
        // open until it has: one closed first is skipped by a Windows
        // accept. A Windows listener also keeps a spare instance, which a
        // connection may reach instead of the one the accept waits on; a
        // second then reaches that one.
        let mut wakes = Vec::new();
        while !taking.thread.is_finished() {
            match link::connect_now(&self.address) {
                Ok(Some(wake)) if wakes.len() < WAKES => wakes.push(wake),
                Ok(_) => {}
                Err(error) => {
                    let unwoken = taking
                        .state
                        .compare_exchange(STOPPING, TAKING, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok();
                    if unwoken {
                        ferrite_core::log!("api: still taking connections: {error}");
                        self.taking = Some(taking);
                        return;
                    }
                }
            }
            std::thread::sleep(WAKE_WAIT);
        }
        let _ = taking.thread.join();
    }

    /// Take connections again, after `stop`.
    pub fn resume(&mut self) -> io::Result<()> {
        if self.taking.is_some() {
            return Ok(());
        }
        self.take(link::listen_again(&self.address)?)
    }
}

/// A reader thread that hands each request to the pump (and answers a line
/// that is not one itself), and a writer thread that sends each answer
/// until neither the pump nor the reader holds its channel.
fn serve(caller: CallerId, stream: link::Stream, heard: Sender<connection::Heard>) -> io::Result<()> {
    let (answers, outgoing) = mpsc::channel::<Vec<u8>>();
    let mut writer = stream.try_clone()?;
    std::thread::Builder::new()
        .name(format!("ferrite-api-{caller}-out"))
        .spawn(move || {
            for line in outgoing {
                if writer
                    .write_all(&line)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
            let _ = writer.shutdown();
        })?;
    if heard
        .send(connection::Heard::Api(Heard::Joined(caller, answers.clone())))
        .is_err()
    {
        return Ok(());
    }
    std::thread::Builder::new()
        .name(format!("ferrite-api-{caller}-in"))
        .spawn(move || {
            let mut lines = link::Lines::new(stream);
            while let Ok(Some(line)) = lines.next_line() {
                match decode(&line) {
                    Ok(request) => {
                        if heard
                            .send(connection::Heard::Api(Heard::Request(caller, request)))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(refusal) => {
                        let _ = answers.send(protocol::encode(&refusal));
                    }
                }
            }
            let _ = heard.send(connection::Heard::Api(Heard::Hungup(caller)));
        })?;
    Ok(())
}

// ---------------------------------------------------------- the Server's

struct Waiting {
    caller: CallerId,
    id: String,
    thread: ThreadId,
    wait: Wait,
}

struct Subscription {
    caller: CallerId,
    id: String,
    /// Every Thread's when empty.
    threads: Vec<ThreadId>,
}

impl Subscription {
    fn wants(&self, thread: ThreadId) -> bool {
        self.threads.is_empty() || self.threads.contains(&thread)
    }
}

/// The Server's side of the API connections: who is connected, the waits
/// still running and the subscriptions, and what the subscribers were last
/// told, so each pass tells them only what changed.
#[derive(Default)]
pub struct Api {
    callers: BTreeMap<CallerId, Sender<Vec<u8>>>,
    waits: Vec<Waiting>,
    subscriptions: Vec<Subscription>,
    open: Vec<ThreadId>,
    attention: BTreeMap<ThreadId, Attention>,
    /// Callers that ask nothing more, kept while a wait, a subscription
    /// or an answer still owes them lines.
    hung_up: BTreeSet<CallerId>,
    /// The requests not answered yet ([`Api::hold`]), by caller and
    /// request id.
    owed: BTreeSet<(CallerId, String)>,
}

impl Api {
    pub fn join(&mut self, caller: CallerId, answers: Sender<Vec<u8>>) {
        self.callers.insert(caller, answers);
    }

    /// The connection asks nothing more: it is let go once nothing it
    /// asked still owes it an answer. A subscription keeps it until an
    /// event cannot be written.
    pub fn hang_up(&mut self, caller: CallerId) {
        self.hung_up.insert(caller);
        self.release_hung_up();
    }

    /// `caller` asked `id`: it is kept until [`Api::reply`] answers that,
    /// though it hangs up first, as an agent's tool call does at once.
    pub fn hold(&mut self, caller: CallerId, id: &str) {
        self.owed.insert((caller, id.to_owned()));
    }

    fn release_hung_up(&mut self) {
        let owed = |caller: &CallerId| {
            self.waits.iter().any(|waiting| waiting.caller == *caller)
                || self.owed.iter().any(|(owed, _)| owed == caller)
                || self
                    .subscriptions
                    .iter()
                    .any(|subscription| subscription.caller == *caller)
        };
        let done: Vec<CallerId> = self
            .hung_up
            .iter()
            .copied()
            .filter(|caller| !owed(caller))
            .collect();
        for caller in done {
            self.leave(caller);
        }
    }

    /// The connection is gone: so are its waits and subscriptions.
    fn leave(&mut self, caller: CallerId) {
        self.callers.remove(&caller);
        self.hung_up.remove(&caller);
        self.owed.retain(|(owed, _)| *owed != caller);
        self.waits.retain(|waiting| waiting.caller != caller);
        self.subscriptions
            .retain(|subscription| subscription.caller != caller);
    }

    pub fn reply(&mut self, caller: CallerId, id: String, result: Result<Value, ApiError>) {
        let was_owed = self.owed.remove(&(caller, id.clone()));
        let response = match result {
            Ok(result) => Response::Result { id, result },
            Err(error) => Response::Error { id, error },
        };
        self.send(caller, &response);
        if was_owed {
            self.release_hung_up();
        }
    }

    fn send(&mut self, caller: CallerId, response: &Response) {
        let sent = self
            .callers
            .get(&caller)
            .is_some_and(|answers| answers.send(protocol::encode(response)).is_ok());
        if !sent {
            self.leave(caller);
        }
    }

    /// Start a wait on an open Thread, looking at it at once: a prompt just
    /// delivered shows its agent working now, and a turn could end before
    /// the next pass sees it.
    pub fn wait(
        &mut self,
        engine: &Engine,
        caller: CallerId,
        id: String,
        thread: ThreadId,
        wait: Wait,
    ) {
        let mut waiting = Waiting {
            caller,
            id,
            thread,
            wait,
        };
        match settle(engine, &mut waiting, Instant::now()) {
            Some(result) => self.reply(caller, waiting.id, result),
            None => self.waits.push(waiting),
        }
    }

    /// Subscribe, then answer with the Threads and Decisions as they are:
    /// subscribed before the snapshot is read, so no change after it is
    /// missed (one may be told twice).
    pub fn subscribe(
        &mut self,
        engine: &Engine,
        caller: CallerId,
        id: String,
        threads: Vec<ThreadId>,
    ) {
        let subscription = Subscription {
            caller,
            id: id.clone(),
            threads,
        };
        let infos: Vec<ThreadInfo> = engine
            .open_threads()
            .iter()
            .filter(|thread| subscription.wants(**thread))
            .filter_map(|thread| thread_info(engine, *thread))
            .collect();
        let decisions: Vec<PendingEntry> = engine
            .pending_decisions()
            .into_iter()
            .filter(|pending| subscription.wants(pending.thread))
            .collect();
        self.subscriptions.push(subscription);
        self.reply(
            caller,
            id,
            Ok(json!({ "threads": infos, "decisions": decisions })),
        );
    }

    /// A Decision the windows are told of, told to the subscribers too.
    pub fn relay(&mut self, message: &ServerMessage) {
        let event = match message {
            ServerMessage::Decision {
                thread,
                subject,
                handle,
                decision,
            } => Event::DecisionRequested {
                decision: PendingEntry {
                    thread: *thread,
                    subject: subject.clone(),
                    handle: handle.clone(),
                    decision: decision.clone(),
                },
            },
            ServerMessage::DecisionClosed { thread, handle, by } => Event::DecisionClosed {
                thread: *thread,
                handle: handle.clone(),
                by: by.clone(),
            },
            _ => return,
        };
        self.publish(event);
    }

    /// One pass, after the Engine's: tell the subscribers which Threads
    /// opened, closed or changed Attention, and answer the waits that
    /// settled.
    pub fn pump(&mut self, engine: &Engine) {
        let open = engine.open_threads().to_vec();
        let mut events: Vec<Event> = open
            .iter()
            .filter(|thread| !self.open.contains(thread))
            .filter_map(|thread| thread_info(engine, *thread))
            .map(|thread| Event::ThreadOpened { thread })
            .collect();
        events.extend(
            self.open
                .iter()
                .filter(|thread| !open.contains(thread))
                .map(|thread| Event::ThreadClosed { thread: *thread }),
        );
        self.attention.retain(|thread, _| open.contains(thread));
        for &thread in &open {
            let Some(attention) = engine.attention(thread) else {
                continue;
            };
            if self
                .attention
                .insert(thread, attention)
                .is_some_and(|before| before != attention)
            {
                events.push(Event::Attention { thread, attention });
            }
        }
        self.open = open;
        for event in &events {
            self.publish(event.clone());
        }
        let now = Instant::now();
        for mut waiting in std::mem::take(&mut self.waits) {
            match settle(engine, &mut waiting, now) {
                Some(result) => self.reply(waiting.caller, waiting.id, result),
                None => self.waits.push(waiting),
            }
        }
        self.release_hung_up();
    }

    fn publish(&mut self, event: Event) {
        let thread = event.thread();
        let told: Vec<(CallerId, String)> = self
            .subscriptions
            .iter()
            .filter(|subscription| subscription.wants(thread))
            .map(|subscription| (subscription.caller, subscription.id.clone()))
            .collect();
        for (caller, id) in told {
            self.send(
                caller,
                &Response::Event {
                    id,
                    event: event.clone(),
                },
            );
        }
    }
}

/// A wait's answer, once it has one.
fn settle(engine: &Engine, waiting: &mut Waiting, now: Instant) -> Option<Result<Value, ApiError>> {
    let (Some(view), Some(attention)) = (
        engine.thread(waiting.thread),
        engine.attention(waiting.thread),
    ) else {
        return Some(Err(ApiError::new(
            Code::ThreadClosed,
            "the Thread closed while the wait ran",
        )));
    };
    let seen = Seen {
        attention,
        starting: view.session_starting(),
        ended: engine.ended_turn(waiting.thread).is_some(),
    };
    Some(match waiting.wait.observe(seen, now)? {
        Settled::Reached => thread_result(engine, waiting.thread),
        Settled::Stalled => Err(ApiError::new(
            Code::AgentPromptStalled,
            "the agent showed no work within 5 s of its prompt; the prompt may still \
             have arrived: read the Thread before sending it again",
        )),
        Settled::TimedOut => Err(ApiError::new(
            Code::Timeout,
            "the timeout ran out; this does not mean the prompt was not delivered",
        )),
        Settled::NotReady => Err(ApiError::new(
            Code::AgentNotReady,
            format!(
                "Thread {} started, but its agent is {}; the Thread stays",
                waiting.thread,
                match attention {
                    Attention::Blocked => "blocked: a Decision waits",
                    _ => "not ready in time",
                }
            ),
        )
        .on(waiting.thread)),
    })
}

#[cfg(test)]
mod tests;

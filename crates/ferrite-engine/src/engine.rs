//! The Engine (ADR 0025): everything that keeps running without a window.
//! The Store and its claim, every Session and its writer, the prompt
//! queue, pending Decisions, Notices, the registry, and every
//! policy — Handover, the memory watchdog, ending idle Sessions, the titler,
//! suggestions, deferred finish. The Server owns one; a window reads it
//! through its client, `ferrite_client::cockpit::Cockpit`, and changes it only by its acts.
//!
//! What it shares of the Roster is which Threads are open, in the order
//! they opened (`open_threads`). Focus and Drafts are each window's own.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use ferrite_core::account::{runs_on, Account, ActiveAccounts};
use ferrite_core::endpoint::{GivenBack, Served};
use ferrite_core::disk::pump;
use ferrite_core::doorbell::Sender;
use ferrite_core::git_read;

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, ActivityUpdate, ActivityView, AgentKey,
    DecisionHandle, PendingDecision, Subject, ToolTiming,
};
use ferrite_core::digest::{title_from_prompt, Digest};
use ferrite_core::header::LoadError;
use ferrite_core::memory::Restart;
use ferrite_core::notifications::{DecisionNoticeId, Frame, NoticeId, Notifications};
use ferrite_core::checkout::{self, WorkspaceBinding, WorkspaceChoice};
use ferrite_core::pane_update::{event_changes_content, PaneUpdate};
use ferrite_core::project::ProjectId;
use ferrite_core::prompt_history::{HistoryDirection, PromptHistory};
use ferrite_core::prompt_queue::{Admission, Delivery, FollowUp, QueueItem};
use ferrite_core::protocol::{self, Outgoing, ServerMessage, SharedRoster};
use ferrite_core::provider::{Provider, ProviderChoice};
use crate::providers::{ResumeFailure, Session, SettingAck};
use ferrite_core::roster::{BootstrapResult, Bootstrapped, DraftId};
use crate::session::SessionLifecycle;
use crate::store::{wait_all, Receipt, Settles, Store, ThreadWriter};
use ferrite_core::thread_log::{Facts, PersistedBinding};
use crate::suggest::Suggestion;
use ferrite_core::transcript::{Input, Transcript, Update};
use crate::workspace;
use crate::workspace::follow::{Follow, Move};
use crate::workspace::registry::{self, Registry};
use ferrite_core::{Decision, DecisionAnswer, ModelInfo, SessionEvent, ThreadId};

#[cfg(test)]
mod account_tests;
mod announced;
mod commands;
pub use commands::Sent;
#[cfg(test)]
mod delete_tests;
mod events;
mod handoff;
#[cfg(test)]
mod disk_tests;
#[cfg(test)]
mod handoff_tests;
mod history;
#[cfg(any(test, feature = "test-support"))]
mod probe;
mod launch_args;
mod parked;
#[cfg(test)]
mod prompt_tests;
mod queue;
mod read_back;
mod reopen;
mod rewind;
mod stop;
mod subagents;
mod threads;
mod titles;
mod usage;
mod windows;

use threads::Threads;

pub use handoff::{
    BootIdentity, EngineHandoff, Frozen, Given, ThawFailure, ThreadHandoff, Unfreezable,
};
pub use read_back::{ReadBack, ReadThread};
pub use reopen::{Reopen, Reopened};
pub use subagents::{ManagedStatus, ManagedSubagentInfo, ManagedSubagentSpec};
pub use windows::WindowId;

/// How a Thread's first Session starts, beyond its provider and checkout
/// (`thread.start`, ADR 0030), or a parked one's next (`thread.revive`,
/// ADR 0031).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// The Provider these overrides were written for. On revival after a
    /// handover, foreign overrides leave the current conversation intact.
    pub launch_provider: Option<Provider>,
    /// Extra arguments for the provider's CLI, after Ferrite's own, for
    /// every Session of that provider while the Thread is open.
    pub args: Vec<String>,
    /// The provider's own id of a conversation to carry on.
    pub resume: Option<String>,
    /// The Project the Thread joins when its checkout is a directory inside
    /// one rather than one of its roots (`thread.start --project --cwd`, as
    /// Herdr starts a tab in its cwd); `None` is the checkout's own Project.
    pub project: Option<ProjectId>,
    /// Whose the Thread is when not the operator's (ADR 0037): written
    /// with it at its start. A revive keeps the one it has.
    pub owner: Option<ferrite_core::ThreadOwner>,
    /// The Thread on another machine that delegated it, kept like the
    /// owner.
    pub delegated_from: Option<ferrite_core::DelegatedFrom>,
    /// The key of the `thread.start` that opens it (`Engine::started_by`).
    pub request: Option<String>,
    /// The mode its agent was given and the most it may do without asking
    /// (`thread.start`'s `mode`), kept for its life: every Session starts
    /// at it, or within it at a mode of its own.
    pub cap: Option<ferrite_core::runtime_mode::RuntimeMode>,
    /// The permission mode the Session starts in (a draft's picker);
    /// `None` starts at the cap, else follows the machine's defaults.
    pub permission_mode: Option<String>,
    /// The account it is pinned to from its start, as a Thread Ferrite
    /// starts for a parent is (ADR 0055); `None` follows its provider's
    /// active account.
    pub pin: Option<Account>,
}

/// Everything one spawn needs, in one struct: every path that starts a
/// Session (open, revive, send-respawn, sweep) reads the Thread's stored
/// choice through it, so a new fact travels to all of them at once (#25).
pub struct SpawnRequest<'a> {
    /// The Thread it serves: told to the agent (`FERRITE_THREAD_ID`) so it can
    /// name its own Thread to the API (ADR 0027). `None` for ephemeral
    /// thread-less sessions such as remote hosted subagents.
    pub thread: Option<ThreadId>,
    pub provider: Provider,
    /// Whose credential the Session runs on (ADR 0055). Always the
    /// Machine's own CLI sign-in until Ferrite holds accounts.
    pub account: Account,
    /// The Thread's chosen model, verbatim as the provider announced it.
    /// `None` is the provider's own default.
    pub model: Option<&'a str>,
    /// The Thread's chosen reasoning effort, in the provider's own word.
    /// `None` is the operator's default for the provider (Settings), which
    /// the spawner applies — or the provider's own when there is none.
    pub effort: Option<&'a str>,
    /// The provider-native id of a Thread being revived, which the provider
    /// reloads its own history from.
    pub resume: Option<&'a str>,
    /// With `resume`: where in that conversation to take it up, when not
    /// at its end, and whether as a fork of it (a rewind or a fork the
    /// provider could not make in place).
    pub resume_at: Option<&'a crate::store::ResumePoint>,
    /// The permission mode the Thread's last agent ran in, in the
    /// provider's own word (ADR 0032). `None` is the `cap` under one, else
    /// the operator's default for the provider (Settings).
    pub permission_mode: Option<&'a str>,
    /// The Thread's title, for the provider's own session list. `None`
    /// until the operator names the Thread.
    pub name: Option<&'a str>,
    /// The Thread's workspace binding resolved to the directory the Session
    /// works in; `None` only for a Thread from before bindings were
    /// recorded.
    pub cwd: Option<&'a Path>,
    /// Other roots in the same Project. Providers expose these alongside
    /// `cwd`; they never change which directory the Session starts in.
    pub additional_directories: Vec<PathBuf>,
    /// What the Thread was started with beyond Ferrite's own
    /// (`thread.start`).
    pub launch: AgentLaunch<'a>,
    /// Whose the Thread is when not the operator's: a Worker's and a
    /// Coordinator's Session are offered their Factory tools
    /// (`api::tools`).
    pub owner: Option<&'a ferrite_core::ThreadOwner>,
    /// The mode the agent was given and the most it may do without
    /// asking: the spawner starts it here, or at its own
    /// `permission_mode` held under it, never at the machine's default.
    pub cap: Option<ferrite_core::runtime_mode::RuntimeMode>,
    /// The Thread on another machine that delegated this one, whose agent
    /// reads its replies.
    pub delegated_from: Option<&'a ferrite_core::DelegatedFrom>,
}

/// What a Session starts with beyond Ferrite's own (`thread.start --args`,
/// ADR 0030).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentLaunch<'a> {
    /// Extra arguments for the provider's CLI, after Ferrite's own: what
    /// the operator's safety settings add, a model flag.
    pub args: &'a [String],
}

fn project_additional_directories(
    registry: &Registry,
    project: Option<ProjectId>,
    cwd: Option<&Path>,
) -> Vec<PathBuf> {
    let cwd = cwd.map(|cwd| dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()));
    project
        .and_then(|project| registry.project(project))
        .into_iter()
        .flat_map(|project| project.directories())
        .filter(|directory| !cwd.as_deref().is_some_and(|cwd| cwd.starts_with(directory)))
        .map(Path::to_path_buf)
        .collect()
}

/// How a Session is started. Injected so the cockpit can be driven with
/// scripted Sessions in tests — nothing below this line spawns a process.
pub trait Spawner {
    /// The provider sessions under `roots`, newest first, at most `cap`,
    /// and the roots it looked in; none, this adapter cannot list them.
    fn discover_sessions(
        &mut self,
        _roots: Vec<(Provider, PathBuf)>,
        _cap: usize,
    ) -> Option<Receiver<io::Result<ferrite_core::session_file::Found>>> {
        None
    }

    /// Metadata only: discover the selected workspace's effective commands.
    fn discover_commands(
        &mut self,
        _provider: Provider,
        _cwd: &std::path::Path,
    ) -> Option<ferrite_core::Discovery> {
        None
    }

    /// Discover provider menus off-thread, without creating a Session or
    /// sending a prompt. Unsupported adapters keep the fallback catalog.
    fn discover_models(&mut self) -> Option<Receiver<(Provider, Vec<ModelInfo>)>> {
        None
    }

    /// Optional background prediction. Scripted/demo adapters do nothing;
    /// production delegates to the provider one-shot module.
    fn suggest(&mut self, _request: crate::suggest::Request, _replies: Sender<Suggestion>) {}

    /// Write a Thread's title from its first prompt, off the caller's
    /// thread, and answer it to `replies` once. Scripted and demo adapters
    /// write none, at once; production runs the Provider's CLI
    /// (`titler::write`).
    fn title(&mut self, job: crate::titler::Job, replies: Sender<crate::titler::Titled>) {
        let _ = replies.send(crate::titler::Titled {
            thread: job.thread,
            title: None,
        });
    }

    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>>;

    /// The Session `handoff` froze (`Session::freeze`), running on: built
    /// from `request` as `spawn` builds it, but around the process the
    /// hand-off holds, so no CLI is started and none is initialized.
    /// Refused, the process is ended.
    fn thaw(
        &mut self,
        _request: SpawnRequest,
        handoff: crate::providers::handoff::SessionHandoff,
    ) -> io::Result<Box<dyn Session>> {
        handoff.end();
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this adapter cannot take a Session over",
        ))
    }

    /// The operator's effort for `provider`, as it stands now: what a live
    /// Session is set to when its Thread's choice is cleared. `None` is the
    /// provider's own.
    fn default_effort(&self, _provider: Provider) -> Option<String> {
        None
    }

    /// A ready adapter completes synchronously; production overrides this
    /// to start off-thread. Only readiness, never queue admission, is success.
    fn start(&mut self, request: SpawnRequest) -> io::Result<SessionLifecycle> {
        self.spawn(request).map(SessionLifecycle::ready)
    }

    /// `start`, once `prepare` has run (ADR 0018). A scripted adapter (a
    /// test's, the demo's) runs it here, on the caller's thread; production
    /// runs it first on the thread it starts the CLI on, so the caller waits
    /// for neither.
    fn start_after(
        &mut self,
        prepare: Preparation,
        request: SpawnRequest,
    ) -> io::Result<SessionLifecycle> {
        pump::excused(pump::Excuse::Scripted, prepare)?;
        self.start(request)
    }
}

/// Work a Session's start waits on and its caller should not: the git
/// calls that make a Thread's checkout ready, new or revived.
pub type Preparation = Box<dyn FnOnce() -> io::Result<()> + Send>;

/// Resident memory per Session, injected. The cockpit never shells out for
/// this itself: a test drives the watchdog by saying what the number is.
pub trait RssSampler {
    /// Bytes resident for the Session serving `thread`, or None when it
    /// cannot be measured. `pid` is the Session's process where it has one.
    fn sample(&mut self, thread: ThreadId, pid: Option<u32>) -> Option<u64>;
}

/// What `Engine::send_wake` did with a server wake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeTaken {
    /// On the wire, as a turn of its own.
    Taken,
    /// The Thread cannot take it yet: a Decision waits, a turn runs, or
    /// its Session is starting. Its sender tries again.
    NotYet,
    /// The Thread is not open.
    Gone,
    /// It cannot be sent: the words say why.
    Refused(String),
}

/// Re-aiming a Thread's provider, model or effort failed — and changed
/// nothing: the old Session keeps serving and the header on disk is
/// untouched.
#[derive(Debug)]
pub enum ProvisionError {
    /// The first prompt has gone out and the Thread is parked: a switch
    /// needs the live conversation to hand over, so it waits for a revive.
    /// A live Thread is never locked — its provider switches with the
    /// earlier conversation carried as context (#25, #29).
    Locked,
    /// A turn is running: changing the Session now would cut it short.
    Busy,
    /// The last model or effort change waits on the provider's answer.
    Tuning,
    /// The new provider's CLI would not spawn. The words are the
    /// provider's own.
    Spawn(io::Error),
    /// The live Session refused an in-place setting change.
    Tune(io::Error),
    /// The durable header rewrite failed.
    Store(LoadError),
    /// A restart is pending (`Engine::hold_for_restart`): the change would
    /// keep the Thread from going on in the Server that follows.
    Restarting,
}

impl std::fmt::Display for ProvisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProvisionError::Locked => {
                write!(
                    f,
                    "the first prompt was sent; reopen the thread to switch its provider"
                )
            }
            ProvisionError::Busy => write!(f, "a turn is running; change the model when it ends"),
            ProvisionError::Tuning => write!(f, "the last change is waiting on the provider"),
            ProvisionError::Spawn(e) => write!(f, "{e}"),
            ProvisionError::Tune(e) => write!(f, "{e}"),
            ProvisionError::Store(e) => write!(f, "{e}"),
            ProvisionError::Restarting => write!(f, "{}", handoff::RESTARTING),
        }
    }
}

impl std::error::Error for ProvisionError {}

enum ReplacementKind {
    Fresh,
    Handover,
    Retune,
}

/// What waits for a Thread's Session to take it (ADR 0032), besides the
/// prompts (`Queue::awaiting`).
#[derive(Default)]
struct Awaiting {
    /// Controls asked while it starts, in order: run once it is up.
    controls: Vec<ferrite_core::SessionControl>,
    /// The file search asked while it starts, the latest only: asked of it
    /// once it is up.
    search: Option<(String, crate::providers::FileSearchReply)>,
}

impl Awaiting {
    fn asks(&self) -> bool {
        !self.controls.is_empty() || self.search.is_some()
    }
}

struct Replacement {
    /// None for a Thread with no Session (ADR 0032): the change starts no
    /// agent, and the next start is made with it.
    session: Option<SessionLifecycle>,
    provider: Provider,
    model: Option<String>,
    effort: Option<String>,
    kind: ReplacementKind,
    stage: Replacing,
}

/// How far a replacement has come. From `Reading` on the old Session's
/// events wait, so none lands between what is read and the switch's line.
enum Replacing {
    /// Its Session starts.
    Starting,
    /// A handover's exchanges are read from the log.
    Reading(crate::store::ExchangeRead),
    /// The switch is in the log's hands, and can no longer be called off.
    /// With what the next prompt owes, for a handover.
    Saving(Option<Receipt>, Option<crate::store::Handover>),
}

impl Replacement {
    fn settling(&self) -> bool {
        !matches!(self.stage, Replacing::Starting)
    }

    fn saving(&self) -> bool {
        matches!(self.stage, Replacing::Saving(..))
    }
}

/// A Thread that changes its provider, and what goes with it: a pin is an
/// account of the provider it was made on.
fn retarget(facts: &mut Facts, provider: Provider, model: Option<String>, effort: Option<String>) {
    if facts.provider != provider {
        facts.pin = None;
    }
    facts.provider = provider;
    facts.model = model;
    facts.effort = effort;
}

/// A model or effort change the live Session has asked its provider for.
/// The Thread's choice and its header move only once the provider accepts
/// it (`settle_tuning`).
struct Tuning {
    change: Tune,
    ack: SettingAck,
    asked: Instant,
}

enum Tune {
    Model(Option<String>),
    Effort(Option<String>),
}

impl Tune {
    /// What the change is to, as the transcript names it.
    fn noun(&self) -> &'static str {
        match self {
            Tune::Model(_) => "model",
            Tune::Effort(_) => "effort",
        }
    }
}

/// How long a provider has to accept a setting change before it counts as
/// refused.
const TUNE_TIMEOUT: Duration = Duration::from_secs(5);

/// A prompt whoever sent it has not been told of, and how to tell them.
struct Asked {
    thread: ThreadId,
    id: String,
    /// Its line's save, which alone answers once the Thread is let go of or
    /// deleted.
    saved: Receipt,
    since: Instant,
    taken: Settles,
}

struct PendingBootstrap {
    prompt: String,
    draft: Option<DraftId>,
}

/// A Thread's Activity, and every input applied to it since the Engine
/// last published: what its clients' mirrors apply, in the same order.
/// Each input's instant is put on the millisecond grid of the Engine's boot,
/// the precision the wire carries, so a mirror applies exactly it.
struct Journaled {
    activity: Activity,
    /// What each Activity it makes retains: the Store's.
    limits: ActivityLimits,
    boot: Instant,
    applied: Vec<ActivityInput>,
    /// The Activity was replaced since the last publish: mirrors start over.
    reset: bool,
}

impl Journaled {
    /// A new Activity: its mirrors start from nothing.
    fn new(boot: Instant, limits: ActivityLimits) -> Self {
        Self {
            activity: Activity::new(limits),
            limits,
            boot,
            applied: Vec::new(),
            reset: true,
        }
    }

    fn apply(&mut self, mut input: ActivityInput) -> ActivityUpdate {
        if let ActivityInput::Main { at, .. }
        | ActivityInput::Observe { at, .. }
        | ActivityInput::Answered { at, .. } = &mut input
        {
            *at = ferrite_core::protocol::instant_at(ferrite_core::protocol::ms_since(*at, self.boot), self.boot);
        }
        let update = self.activity.apply(input.clone());
        // The highlighter is each side's own: a mirror drains its own.
        if !matches!(input, ActivityInput::DrainHighlights) {
            self.applied.push(input);
        }
        update
    }

    fn view(&self) -> ActivityView<'_> {
        self.activity.view()
    }

    /// Forget the Activity without telling the mirrors: a Thread let go to
    /// its digest (`Engine::let_go_unused`).
    fn forget(&mut self) {
        self.activity = Activity::new(self.limits);
        self.applied.clear();
        self.reset = false;
    }

    /// What was applied since the last publish is not news: an Activity
    /// read back as every window was already told it (`Engine::hold`).
    fn settle(&mut self) {
        self.applied.clear();
    }

    /// A fresh Activity, for a Session that starts the conversation over.
    fn replace(&mut self) {
        self.activity = Activity::new(self.limits);
        self.applied.clear();
        self.reset = true;
    }
}

struct Thread {
    activity: Journaled,
    generation: u64,
    store_error: Option<String>,
    /// Its provider answered a resume that it holds no conversation under
    /// `resume`. No start tries again until `start_fresh_conversation`
    /// replaces the conversation.
    resume_lost: bool,
    history: HashMap<AgentKey, history::Pending>,
    history_errors: HashMap<AgentKey, String>,
    /// The live Session, or None while the Thread is not in use (ADR 0032).
    session: Option<SessionLifecycle>,
    replacement: Option<Replacement>,
    writer: ThreadWriter,
    provider: Provider,
    /// The account its Session runs on (ADR 0055), or with none, the one
    /// its next turn runs on: its readings and label are this account's,
    /// and so is each turn its log records. Never chosen here: it is the
    /// pin, else its provider's active account, read as a turn starts
    /// (`Engine::follow_account`).
    account: Account,
    /// The account it is pinned to, a fact of its log; `None` follows its
    /// provider's active account on this machine.
    pin: Option<Account>,
    /// The model this Thread chose before its first prompt (#25), verbatim
    /// as the provider announced it. `None` — most Threads — is the
    /// provider's default. Every respawn reads it, so the choice holds for
    /// the Thread's whole life.
    model: Option<String>,
    /// The reasoning effort this Thread chose, in the provider's own word.
    /// `None` is the operator's default for the provider. Read by every
    /// respawn, like the model.
    effort: Option<String>,
    title: Option<String>,
    snooze: Option<ferrite_core::snooze::Snooze>,
    /// Whose the Thread is when not the operator's (ADR 0037).
    owner: Option<ferrite_core::ThreadOwner>,
    /// The Thread on another machine that delegated it.
    delegated_from: Option<ferrite_core::DelegatedFrom>,
    /// The most its agent may do without asking.
    cap: Option<ferrite_core::runtime_mode::RuntimeMode>,
    /// The PRs its agent watches (ADR 0046), as its log holds them.
    pr_watch: ferrite_core::pull_request::WatchFact,
    /// The Threads it started on other machines (ADR 0047), as its log
    /// holds them.
    delegates: ferrite_core::delegate::Delegates,
    /// Ferrite-managed subagents owned by this Thread (local cross-provider
    /// or remote), rendered inside its `Activity` without creating a Thread.
    managed_subagents: BTreeMap<String, subagents::ManagedSubagent>,
    next_subagent: u64,
    /// A server wake waits to be sent to it (`Engine::send_wake`).
    wake_waiting: bool,
    /// What waits for the Session to take it.
    awaiting: Awaiting,
    /// The Session was started for use (ADR 0032) rather than asked for:
    /// it shows as starting only once a prompt waits for it.
    woken: bool,
    /// Since when its Session has been at rest, or last used at rest;
    /// `None` while it is not at rest.
    settled_at: Option<Instant>,
    /// Its Session said it holds work it will start itself
    /// (`SessionEvent::ScheduledWork`).
    scheduled_work: bool,
    /// Whether the Engine holds its Activity. One with no Session that no
    /// window watches is let go to its digest, and read back from its log
    /// when used (ADR 0032).
    held: bool,
    /// When it was last read back: it is not let go again within
    /// `HOLD_AT_LEAST`.
    read_back_at: Option<Instant>,
    native_queue: queue::Queue,
    /// An interrupt was sent while prompts were mirrored: when the turn
    /// ends, everything held goes out as one prompt — Escape means "stop,
    /// and do what I queued now". Claude's CLI does this itself; Codex
    /// drops un-consumed steers on interrupt, so Ferrite resends them.
    resend_held_on_turn_end: bool,
    prompt_history: PromptHistory,
    /// The provider-native id a replacement Session resumes from — the latest
    /// the provider announced. Held here rather than read back from the log,
    /// which has not necessarily flushed when the watchdog acts.
    resume: Option<String>,
    /// Whether its Session said that it is on `resume`: one that has just
    /// started may be on another it makes of that, a fork's.
    resume_said: bool,
    /// What became of the prompts a Session that is gone was handed, being
    /// read (`ask_what_was_read`).
    unread: Option<Receiver<crate::providers::Readings>>,
    /// The checkout this Thread works in — what the Pane's chrome shows and
    /// what every replacement Session spawns into. `None` only for a Thread
    /// from before bindings were recorded.
    workspace: Option<WorkspaceBinding>,
    /// The git repo inside the binding where work should happen (#24).
    /// `None` — today's behavior — means work in the binding itself. Never
    /// changes under a live Session: the setter ends the Session first.
    session_project_root: Option<PathBuf>,
    /// The branch its checkout is on, as its Server last read it
    /// (`set_branch`): its digest carries it to the windows.
    branch: Option<String>,
    /// What Main has been seen doing that bears on where it works: the
    /// binding follows it (`workspace::follow`).
    follow: Follow,
    /// Armed whenever a Session is constructed or attached (open, revive,
    /// send-respawn, sweep-respawn); taken by the first prompt that goes
    /// out, which is the one that carries the hidden session-context
    /// preface when a root is set.
    preface_pending: bool,
    /// The earlier conversation, digested, owed to a Provider this Thread
    /// switched to after its first prompt: the next prompt out carries it
    /// once, ahead of the operator's text. Set by the switch (and by a
    /// revive that finds the switch's carry undelivered), taken by the
    /// first prompt that goes out.
    carry: Option<String>,
    /// What its agent last said of itself (ADR 0032): the command menu
    /// (#23), models (#25), permission mode and modes, controls and MCP
    /// servers. Offered while the Thread has no Session as well as while it
    /// has one; forgotten when it changes Provider.
    announced: announced::Announced,
    /// The lock every pre-prompt control reads (#25, #29): armed by the
    /// first operator prompt that goes out, and on revive when the replayed
    /// history holds one. Never disarmed — nothing re-aims a Thread the
    /// operator has spoken in.
    first_prompt_sent: bool,
    /// Where its title from the first prompt is (`titles`).
    titling: titles::Titling,
    /// The follow-up predicted for this Thread's last response (`suggest`),
    /// or None while nothing has been predicted — before the first turn ends,
    /// for the ~seconds a prediction is in flight, and whenever the one that
    /// came back was refused. Never persisted: it describes a response, and
    /// a later completed turn requests a fresh prediction.
    suggestion: Option<String>,
    suggestion_revision: u64,
    /// A model or effort change waiting on the provider. Session state: a
    /// replacement Session drops it, since its answer would be the old
    /// Session's.
    tuning: Option<Tuning>,
    /// The extra CLI arguments the Thread was started with, and the Provider they were written for
    /// (`thread.start`). Every Session of that Provider starts with them;
    /// saved, so a revive does too (`launch_args`).
    agent_args: Option<launch_args::LaunchArgs>,
    /// The Project it was created in: a header fact no amendment changes.
    project: Option<ProjectId>,
    /// Its state may differ from what its windows were last told
    /// (`Threads`).
    state_changed: bool,
    /// What its start waited on at the last pump, which is what its windows
    /// are told: the start itself moves on at any moment.
    shown_wait: Option<protocol::WireWait>,
    /// Where the next Session takes up the conversation when not at the
    /// end `resume` names: a rewind or a fork its provider could not make
    /// in place (`ThreadSnapshot::resume_at`).
    resume_at: Option<crate::store::ResumePoint>,
    /// A rewind or fork asked of its agent and not yet answered.
    rewinding: Option<rewind::Rewinding>,
    /// The worktree this Thread registered for its first start to make,
    /// until that start settles (`Engine::forget_unmade`).
    reserved_worktree: Option<PathBuf>,
}

impl Thread {
    /// The account a Session of `provider` on `model` runs on for this
    /// Thread: a served model's Endpoint; else on its Provider its own
    /// account, unless that is its Endpoint, when its pin or the active
    /// one; else, for another Provider, whose accounts are its own, that
    /// Provider's active one. A Subagent runs on it too (ADR 0055, ADR
    /// 0056).
    fn account_for(&self, provider: Provider, model: Option<&str>, active: &ActiveAccounts) -> Account {
        let standing = if provider != self.provider {
            None
        } else if self.on_endpoint() {
            self.pin.as_ref()
        } else {
            Some(&self.account)
        };
        runs_on(provider, model, standing, active)
    }

    /// Whether its model is served by an Endpoint (ADR 0056).
    fn on_endpoint(&self) -> bool {
        matches!(Served::of(self.provider, self.model.as_deref()), Ok(Some(_)))
    }

    /// The account its next turn runs on (ADR 0055, ADR 0056): its served
    /// model's Endpoint, else its pin, else its provider's active account
    /// on this machine.
    fn next_account(&self, active: &ActiveAccounts) -> Account {
        runs_on(self.provider, self.model.as_deref(), self.pin.as_ref(), active)
    }

    /// Run its next Session on the account its next turn runs on, when it
    /// has no Session now: one running keeps its own.
    fn follow(&mut self, active: &ActiveAccounts) {
        let account = self.next_account(active);
        if self.session.is_none() && self.replacement.is_none() && self.account != account {
            self.account = account;
            self.state_changed = true;
        }
    }

    /// What a Session of `provider` starts with beyond Ferrite's own: what
    /// the Thread was started with, for its Provider only.
    fn agent_launch(&self, provider: Provider) -> AgentLaunch<'_> {
        launch_args::for_provider(self.agent_args.as_ref(), provider)
    }

    /// What a Session of Thread `id` starts from: its Provider, choices and
    /// conversation, working in `cwd` (its `effective_cwd`) beside
    /// `additional_directories`. Every start reads them here, and so does a
    /// thaw, which builds the Session a start would around a running CLI.
    fn spawn_request<'a>(
        &'a self,
        id: ThreadId,
        cwd: Option<&'a Path>,
        additional_directories: Vec<PathBuf>,
        launch: AgentLaunch<'a>,
    ) -> SpawnRequest<'a> {
        SpawnRequest {
            thread: Some(id),
            provider: self.provider,
            account: self.account.clone(),
            model: self.model.as_deref(),
            effort: self.effort.as_deref(),
            resume: self.resume.as_deref(),
            resume_at: self.resume_at.as_ref(),
            permission_mode: self.announced.permission_mode(),
            cwd,
            name: self.title.as_deref(),
            additional_directories,
            launch,
            owner: self.owner.as_ref(),
            cap: self.cap,
            delegated_from: self.delegated_from.as_ref(),
        }
    }

    /// The model it runs: its own choice, which its launch arguments may
    /// have made, else what its Session announced, the provider's default.
    /// A window names it as its Composer's footer does
    /// (`mirror::ThreadView::running_model`).
    fn running_model(&self) -> Option<&str> {
        self.model.as_deref().or(self.transcript().model())
    }

    /// A Thread as its log says it is, ready to serve from `start`, and its
    /// Session when it starts with one.
    fn fresh(
        start: Start,
        session: Option<SessionLifecycle>,
        writer: ThreadWriter,
        resume: Option<String>,
    ) -> Self {
        let Facts {
            provider,
            workspace,
            session_project_root,
            model,
            project_id,
            title,
            snooze,
            effort,
            owner,
            delegated_from,
            request: _,
            cap,
            pr_watch,
            delegates,
            pin,
        } = writer.facts();
        let Start {
            generation,
            activity,
            native_queue,
            announced,
        } = start;
        Self {
            activity,
            generation,
            store_error: None,
            resume_lost: false,
            history: HashMap::new(),
            history_errors: HashMap::new(),
            session,
            replacement: None,
            writer,
            provider,
            account: Account::Cli,
            pin,
            model,
            effort,
            title,
            snooze,
            owner,
            delegated_from,
            cap,
            pr_watch,
            delegates,
            managed_subagents: BTreeMap::new(),
            next_subagent: 0,
            wake_waiting: false,
            awaiting: Awaiting::default(),
            woken: false,
            settled_at: None,
            scheduled_work: false,
            held: true,
            read_back_at: None,
            native_queue,
            resend_held_on_turn_end: false,
            prompt_history: PromptHistory::new(Vec::new()),
            resume,
            resume_said: false,
            unread: None,
            workspace: workspace.as_ref().map(PersistedBinding::live),
            session_project_root,
            branch: None,
            follow: Follow::default(),
            preface_pending: true,
            carry: None,
            announced,
            first_prompt_sent: false,
            titling: titles::Titling::default(),
            suggestion: None,
            suggestion_revision: 0,
            tuning: None,
            agent_args: None,
            project: project_id,
            state_changed: true,
            shown_wait: None,
            resume_at: None,
            rewinding: None,
            reserved_worktree: None,
        }
    }
}

/// What a Thread starts from, before anything runs in it: a fresh Activity
/// at a new generation, and the queue and announcements its directory
/// keeps. Unlike a Thread it holds no Session, so a reopening makes it on
/// any thread (`Reopen::read`).
struct Start {
    generation: u64,
    activity: Journaled,
    native_queue: queue::Queue,
    announced: announced::Announced,
}

impl Start {
    /// A new Thread's, whose directory keeps nothing yet.
    fn new(boot: Instant, store: &Store, thread: ThreadId) -> Self {
        Self::with(
            Journaled::new(boot, store.activity_limits()),
            queue::Queue::default(),
            announced::Announced::new(store, thread),
        )
    }

    /// What the directory of `thread` keeps, read from the disk, its log
    /// read already.
    fn read(boot: Instant, store: &Store, read: &crate::store::ThreadSnapshot) -> Self {
        let mut start = Self::with(
            Journaled::new(boot, store.activity_limits()),
            queue::Queue::read(read.held_prompts(), read.prompt_ids()),
            announced::Announced::open(store, read.id),
        );
        if let Some(kept) = store.unread_queue(read.id) {
            start.say(format!(
                "the prompts queued before Ferrite was updated could not be read; they are kept in {}",
                kept.display()
            ));
        }
        start
    }

    fn with(activity: Journaled, native_queue: queue::Queue, announced: announced::Announced) -> Self {
        let generation = next_generation();
        let mut start = Self { generation, activity, native_queue, announced };
        start.activity.apply(ActivityInput::Connect { generation });
        start
    }

    /// Say `notice` in Main's transcript, as `Thread::apply` would.
    fn say(&mut self, notice: String) {
        self.activity.apply(ActivityInput::Main {
            input: Input::Notice(notice),
            at: ferrite_core::clock::instant(),
        });
    }
}

// A park/revive creates a new Activity; generation must still distinguish old UI handles.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// What every window shares, as the Engine last told its clients.
#[derive(Default)]
struct PublishedShared {
    registry: Option<serde_json::Value>,
    notices: Option<Vec<protocol::WireNotice>>,
    providers: Option<Vec<protocol::ProviderState>>,
    parked: Option<Vec<protocol::ParkedThread>>,
}

/// `now`, when it is not what was last published: it is from here on.
fn changed<T: Clone + PartialEq>(published: &mut Option<T>, now: T) -> Option<T> {
    if published.as_ref() == Some(&now) {
        return None;
    }
    *published = Some(now.clone());
    Some(now)
}

/// What a Thread's clients were last told. A restart carries it: the
/// Server that follows tells them only what is new to them.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Published {
    /// The Thread's last input this boot, counted across every reset and
    /// reopen, so a `seq` names one moment of one Activity.
    seq: u64,
    state: Option<protocol::ThreadState>,
    digest: Option<Digest>,
    /// When the digest last refolded: a stream refolds it once per
    /// `DIGEST_REFOLD`.
    #[serde(skip)]
    digest_at: Option<Instant>,
    /// Inputs applied since the digest last refolded.
    digest_owed: bool,
}

/// How long a Thread read back from its log is held before it may be let
/// go again, so a Thread read often reads its log at most once a minute. A
/// revive counts as a read back: the window that revived a Thread watches
/// it next, and finds it still held.
const HOLD_AT_LEAST: Duration = Duration::from_secs(60);

/// What a read back applies to a Thread's Activity: its log's `inputs`,
/// then what the last Session announced still stands (ADR 0032).
fn read_back_inputs(
    inputs: Vec<ActivityInput>,
    servers: Vec<ferrite_core::McpServer>,
    at: Instant,
) -> impl Iterator<Item = ActivityInput> {
    let main = move |input| ActivityInput::Main { input, at };
    let announced = (!servers.is_empty())
        .then(|| main(Input::Event(SessionEvent::McpServers { servers })));
    std::iter::once(ActivityInput::Disconnect)
        .chain(inputs)
        .chain(std::iter::once(main(Input::Revived)))
        .chain(announced)
}

/// How often a streaming Thread's digest may refold: four times a second.
/// The fold walks every Block the Thread holds (and its Subagents', for the
/// changed files) while the pump drains a stream up to 125 times a second;
/// a Wall card a quarter second behind is still ahead of the eye.
const DIGEST_REFOLD: Duration = Duration::from_millis(250);

impl Thread {
    /// What a window reads of this Thread beyond its Activity. Whether a
    /// Draft is starting it is the Engine's to say (`Engine::thread_state`).
    fn wire_state(&self, id: ThreadId) -> protocol::ThreadState {
        let announced = &self.announced;
        protocol::ThreadState {
            thread: id,
            generation: self.generation,
            provider: self.provider,
            project: self.project,
            model: self.model.clone(),
            effort: self.effort.clone(),
            title: self.title.clone(),
            snooze: self.snooze,
            owner: self.owner.clone(),
            workspace: self.workspace.as_ref().map(Into::into),
            session_project_root: self.session_project_root.clone(),
            account: (&self.account).into(),
            pin: self.pin.as_ref().map(Into::into),
            first_prompt_sent: self.first_prompt_sent,
            has_prompt_history: self.prompt_history.has_entries(),
            starting: self.starting(),
            waiting: self.starting().then(|| self.shown_wait.clone()).flatten(),
            working: self.busy(),
            tuning: self.tuning.is_some(),
            native_queue_pending: self.native_queue.pending(),
            steers: Some(self.steers()),
            queued: self.held_back().map(str::to_string).collect(),
            queue: self.queue_listing(),
            suggestion: self.suggestion.clone(),
            commands: announced.commands().iter().map(Into::into).collect(),
            models: announced.models().to_vec(),
            permission_mode: announced.permission_mode().map(str::to_string),
            sandbox: announced.sandbox().map(str::to_string),
            permission_modes: announced
                .permission_modes()
                .iter()
                .map(|mode| protocol::WirePermissionMode {
                    value: mode.value.clone(),
                    label: mode.label.clone(),
                })
                .collect(),
            controls: announced.controls().iter().map(Into::into).collect(),
            store_error: self.store_error.clone(),
            resume_lost: self.resume_lost,
            for_draft: false,
            recovered: self
                .native_queue
                .recovered()
                .iter()
                .map(|back| protocol::WireRecovered {
                    text: back.text.clone(),
                    prepend: back.prepend,
                })
                .collect(),
            wants_listing: self.follow.wants_listing(),
            history_errors: {
                let mut errors: Vec<_> = self
                    .history_errors
                    .iter()
                    .map(|(key, error)| protocol::WireHistoryError {
                        agent: key.as_str().to_string(),
                        error: error.clone(),
                    })
                    .collect();
                errors.sort_by(|a, b| a.agent.cmp(&b.agent));
                errors
            },
            titling: self.titling.writing(),
        }
    }

    fn apply(&mut self, input: Input) -> Update {
        let applied = self.activity.apply(ActivityInput::Main {
            input,
            at: ferrite_core::clock::instant(),
        });
        let mut update = Update::default();
        for (subject, changed) in applied.blocks {
            if subject == Subject::Main {
                update.dirty.extend(changed.dirty);
                update.evicted.extend(changed.evicted);
                update.boundary = changed.boundary.or(update.boundary);
            }
        }
        update
    }

    fn transcript(&self) -> &Transcript {
        self.activity.view().main().transcript()
    }
    fn busy(&self) -> bool {
        self.activity.view().main().busy()
    }

    /// The queue as the window shows it (`Queue::listing`).
    fn queue_listing(&self) -> Vec<QueueItem> {
        let folds = self
            .session
            .as_ref()
            .and_then(SessionLifecycle::session)
            .is_some_and(|session| session.queue_folds());
        self.native_queue.listing(folds)
    }

    /// The text of every prompt held back, the last to go first.
    fn held_back(&self) -> impl Iterator<Item = &str> {
        let ferrites = self.native_queue.after_turn().iter().rev().chain(self.native_queue.awaiting().iter().rev());
        ferrites
            .map(|held| held.text.as_str())
            .chain(self.native_queue.items.iter().rev().map(|item| item.text.as_str()))
            .chain(self.native_queue.unsettled().rev().map(|(_, text)| text.as_str()))
    }

    /// Whether what is sent while its turn runs can join that turn.
    fn steers(&self) -> bool {
        self.session
            .as_ref()
            .and_then(SessionLifecycle::session)
            .map_or_else(|| crate::providers::steers(self.provider), |session| session.steers())
    }

    /// Whether a prompt that waited for the turn to end can go now: nothing
    /// runs or waits before it, and the Session can take it.
    fn waited_turn_over(&self) -> bool {
        !self.native_queue.after_turn().is_empty()
            && !self.turn_ahead()
            && self.native_queue.awaiting().is_empty()
            && self.replacement.is_none()
            && self.session.as_ref().is_some_and(|session| session.session().is_some())
    }

    /// Whether a window shows the Session starting: a replacement, or a
    /// start it was asked for. A wake shows only once a prompt waits on it.
    fn starting(&self) -> bool {
        self.replacement.is_some()
            || self.session_starting() && (!self.woken || !self.native_queue.awaiting().is_empty())
    }

    fn session_starting(&self) -> bool {
        self.session.as_ref().is_some_and(SessionLifecycle::is_starting)
    }

    /// What its start waits on before its CLI can start (ADR 0057), while
    /// a window shows it starting.
    fn waiting(&self) -> Option<protocol::WireWait> {
        if !self.starting() {
            return None;
        }
        let replacing = self.replacement.as_ref().and_then(|replacement| replacement.session.as_ref());
        replacing.or(self.session.as_ref()).and_then(SessionLifecycle::waiting)
    }

    /// Whether what its start waits on moved since the last pump.
    fn wait_moved(&mut self) -> bool {
        let waiting = self.waiting();
        let moved = waiting != self.shown_wait;
        self.shown_wait = waiting;
        moved
    }

    /// End a Session started unseen that nothing waits on yet: nothing of
    /// it reached a window, so the generation stands. Answers whether it
    /// did.
    fn drop_unseen_start(&mut self) -> bool {
        let unseen = self.woken
            && self.replacement.is_none()
            && self
                .session
                .as_ref()
                .is_some_and(SessionLifecycle::is_starting)
            && self.native_queue.awaiting().is_empty()
            && !self.awaiting.asks();
        if unseen {
            self.end_session();
        }
        unseen
    }

    /// The Session, once it can take what is asked of it: started, not
    /// being replaced, and no rewind before it. Nor is one while what the
    /// Session before it read is not known: that comes first in the history.
    fn ready_session(&mut self) -> Option<&mut (dyn Session + 'static)> {
        if self.behind_a_rewind() || self.unread.is_some() {
            return None;
        }
        self.started_session()
    }

    fn started_session(&mut self) -> Option<&mut (dyn Session + 'static)> {
        if self.replacement.is_some() {
            return None;
        }
        self.session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
    }

    /// Whether a rewind waits on its agent: a prompt sent before the answer
    /// would be cut away with the rest, so it waits for it too.
    fn behind_a_rewind(&self) -> bool {
        self.rewinding.as_ref().is_some_and(rewind::Rewinding::holds)
    }

    /// Take `text` from the operator, under the client id its agent will be
    /// handed it by: the window's (`id`), else a new one. It goes on once
    /// the disk has it (`Engine::settle_prompts`), and its line says at once
    /// whom to, where it has nothing else to wait for.
    fn hold(&mut self, text: String, id: Option<&str>, until: queue::Until) -> io::Result<String> {
        let id = id.map_or_else(|| client_id(self.generation), str::to_string);
        let held = queue::Held { id: id.clone(), text };
        let goes = until == queue::Until::SessionTakes
            && self.native_queue.awaiting().is_empty()
            && self.ready_session().is_some();
        let to = goes.then(|| self.addressee());
        self.native_queue.accept(held, until, to, &mut self.writer)?;
        Ok(id)
    }

    /// What became of the prompt the window sent under `id`, when this
    /// Thread took it: held, or handed to its provider, as a turn or into
    /// its queue. A restart hands over each of these (ADR 0054), so a
    /// successor answers as the Server it replaces.
    fn took(&self, id: &str) -> Option<Admission> {
        if self.native_queue.holds(id) {
            return Some(Admission::Held);
        }
        (self.native_queue.took(id) || self.activity.view().sent_prompt(id))
            .then_some(Admission::Delivered)
    }

    /// Its agent could not start: prompts that waited for it go back to the
    /// Composer; the controls and file search that did are dropped.
    fn give_up_awaiting(&mut self) {
        self.awaiting = Awaiting::default();
        self.native_queue.give_back_awaiting();
    }

    /// A prompt that could not be delivered goes back to the Composer, so
    /// the operator can send it again; nothing retries it unasked.
    fn undelivered(&mut self, held: queue::Held, error: io::Error) -> Update {
        self.native_queue.give_back_held(held, false);
        self.apply(Input::Notice(format!("send failed: {error}")))
    }

    /// Whether a prompt sent now would wait behind a turn: one runs, or
    /// the provider still holds or takes queued prompts.
    fn turn_ahead(&self) -> bool {
        self.busy() || self.activity.view().main_operator_turn() || self.native_queue.at_provider()
    }

    /// Tell its Activity what the Server holds of it: its PR watches and
    /// waiting wake (ADR 0046) and its Delegates (ADR 0047). A new Activity
    /// knows nothing of them. Answers whether that moved.
    fn sync_server_holds(&mut self) -> bool {
        let (watching, delegating) = self.server_holds();
        let activity = &mut self.activity.activity;
        activity.set_watching(watching) | activity.set_delegating(delegating)
    }

    /// What the Server holds of it, as its digest says it.
    fn server_holds(&self) -> (ferrite_core::pull_request::Watching, ferrite_core::delegate::Delegating) {
        (
            self.pr_watch.watching(self.wake_waiting),
            ferrite_core::delegate::Delegating::of(&self.delegates),
        )
    }

    /// Whether work goes on behind Main: its Subagents, its transcript's
    /// background tasks, or a PR watch that holds the Thread.
    fn background_work(&self) -> bool {
        self.activity.view().background_work()
    }

    /// At rest: no turn, no starting or replacement Session, no change
    /// waiting on the provider, no working Subagent or background task, no
    /// Decision and nothing in the provider's queue. What a Session may be
    /// replaced at without cutting anything off: a PR watch is the
    /// Server's, so it goes on whatever the Session does.
    fn settled(&self) -> bool {
        self.settled_but_for_subagents()
            && !self.has_active_managed_subagents()
            && !self.activity.view().running_behind()
    }

    /// Settled but for the Subagents the Engine runs for it: each runs on a
    /// Session of its own, and wakes it when it ends.
    fn settled_but_for_subagents(&self) -> bool {
        let view = self.activity.view();
        let managed = |key: &AgentKey| self.managed_subagents.values().any(|managed| managed.key == *key);
        !self
            .session
            .as_ref()
            .is_some_and(SessionLifecycle::is_starting)
            && self.replacement.is_none()
            && self.tuning.is_none()
            && !self.busy()
            && !view.main_operator_turn()
            && view.main().transcript().progress().working_background() == 0
            && !view.children().into_iter().any(|agent| agent.working() && !managed(agent.key()))
            && view.decisions().is_empty()
            && !self.native_queue.pending()
    }

    /// Whether it works with nobody needed: a turn no Decision stops, or a
    /// Subagent working. A background shell or monitor does not count, being
    /// as often a dev server as a wait, nor does a Delegate: its own machine
    /// runs it.
    fn at_work_unattended(&self) -> bool {
        let view = self.activity.view();
        let turn = self.turn_ahead() || !self.native_queue.awaiting().is_empty();
        (turn && !self.main_stopped()) || view.working_descendants() > 0
    }

    /// Whether a Decision stops Main: its own, or a Subagent's that Main
    /// waits for, and no other call of Main's runs meanwhile. One behind
    /// Main asks alone beside a turn of Main's; with no turn, Main reads as
    /// busy only because its Session waits on it.
    fn main_stopped(&self) -> bool {
        use ferrite_core::transcript::{tools::awaits_subagent, Body, ToolState};
        let view = self.activity.view();
        let transcript = view.main().transcript();
        let calls = || {
            transcript.blocks().iter().filter_map(|block| match &block.body {
                Body::Tool(tool) if tool.state == ToolState::Running && !tool.in_background() => Some(tool),
                _ => None,
            })
        };
        let awaits_subagent_now = || calls().any(|tool| awaits_subagent(&tool.name));
        // Claude keeps a call back behind one that asks, and it reads as
        // running all the same: only its progress says it runs. An MCP
        // server's question names no call, so it may be any.
        let asks = |call: &str| {
            view.decisions().iter().any(|pending| {
                let asking = &pending.decision.tool_use_id;
                pending.decision.blocks_execution() && (asking.is_empty() || asking == call)
            })
        };
        let runs_a_call = || {
            calls().any(|tool| {
                transcript.progress().tool(&tool.call).is_some()
                    && !awaits_subagent(&tool.name)
                    && !asks(&tool.call)
            })
        };
        let has_turn = view.main_operator_turn() || view.main().status() == ferrite_core::activity::AgentStatus::Working;
        view.decisions().iter().any(|pending| {
            pending.decision.blocks_execution()
                && (!matches!(pending.subject, Some(Subject::Subagent(_)))
                    || !has_turn
                    || awaits_subagent_now())
        }) && !runs_a_call()
    }

    fn has_active_managed_subagents(&self) -> bool {
        self.managed_subagents
            .values()
            .any(|managed| !managed.status.is_terminal())
    }

    pub(super) fn ensure_activity_connected(&mut self) {
        if self.generation == 0 {
            self.generation = 1;
            self.activity.apply(ActivityInput::Connect {
                generation: self.generation,
            });
        }
    }

    /// Its Activity as its log says it, with no Session running: what the
    /// last one announced still stands (ADR 0032).
    /// `session` serves it from now on. A fresh Session knows nothing:
    /// its first prompt carries the session-context preface again, and it
    /// has scheduled nothing yet.
    fn begin_session(&mut self, session: SessionLifecycle) {
        self.session = Some(session);
        self.resume_said = false;
        self.preface_pending = true;
        self.scheduled_work = false;
    }

    /// Its Session ends; the Thread keeps everything else.
    fn end_session(&mut self) {
        self.session = None;
    }

    /// At rest, and nothing waits for a Session to take it: what the
    /// Server may stop at, and what a Session may end at.
    fn at_rest(&self) -> bool {
        self.settled() && self.native_queue.awaiting().is_empty()
    }

    /// Asked of its Session: it is in use, so its time at rest counts
    /// again from now.
    fn used(&mut self) {
        self.settled_at = Some(ferrite_core::clock::instant());
    }

    /// At work: not at rest, or holding work it will start itself. What
    /// keeps its Session, and what every window holds its transcript for
    /// (ADR 0032).
    fn at_work(&self) -> bool {
        self.scheduled_work || !self.at_rest()
    }

    /// Whether its Session has outlived its use at `now` (ADR 0032): not
    /// at work for `HELD_AT_REST`, or at all on a `stale` CLI or one whose
    /// place on its self-hosted server another wants (ADR 0057). A place
    /// wanted is given back between turns though the Subagents the Engine
    /// runs for it work on: one may wait in line for that very place, and
    /// each wakes it when it ends, as any rested Thread is woken. One a
    /// wake still waits for keeps its place until the wake is its turn: a
    /// Session started for that wake is not ended before it. Starts the
    /// count on the first call at rest.
    fn outlived_use(&mut self, now: Instant, stale: bool) -> bool {
        let Some(session) = &self.session else {
            self.settled_at = None;
            return false;
        };
        if self.at_work() {
            self.settled_at = None;
            let between_turns = !self.scheduled_work && self.native_queue.awaiting().is_empty() && self.settled_but_for_subagents();
            return between_turns && !self.wake_waiting && session.place_wanted();
        }
        let since = *self.settled_at.get_or_insert(now);
        stale || (!self.wake_waiting && session.rested(Some(since), now))
    }

    /// Whether the model and effort can change now: not mid-turn, not
    /// while the Session starts or is being replaced, and not while the
    /// last change waits on the provider.
    fn tunable(&self) -> Result<(), ProvisionError> {
        if self.tuning.is_some() {
            return Err(ProvisionError::Tuning);
        }
        if self.busy()
            || self.replacement.is_some()
            || self
                .session
                .as_ref()
                .is_some_and(SessionLifecycle::is_starting)
        {
            return Err(ProvisionError::Busy);
        }
        Ok(())
    }
    fn invalidate_suggestion(&mut self) {
        self.suggestion = None;
        self.suggestion_revision = self.suggestion_revision.wrapping_add(1);
    }

    fn replace_generation(&mut self) {
        self.queue_gone();
        if let Some(tuning) = self.tuning.take() {
            self.apply(Input::Notice(format!(
                "{} unchanged: the session restarted before accepting it",
                tuning.change.noun()
            )));
        }
        self.invalidate_suggestion();
        self.history.clear();
        self.history_errors.clear();
        self.generation = next_generation();
        self.activity.apply(ActivityInput::Connect {
            generation: self.generation,
        });
    }

    /// Whether what its Session says waits, in the bounded channel its
    /// provider fills: the disk refuses the log or is far behind with it, a
    /// history is being read, or a switch or a cut is on its way to the log,
    /// and what is heard now would be told on its wrong side.
    fn waits_to_hear(&self) -> bool {
        self.store_error.is_some()
            || self.writer.behind()
            || self.history_backpressure()
            || self.replacement.as_ref().is_some_and(Replacement::settling)
            || self.rewinding.as_ref().is_some_and(rewind::Rewinding::cutting)
    }

    /// Hear what the disk says of the log: a reason it is not being written
    /// is said once. Whether that moved.
    fn heed_store(&mut self) -> bool {
        let failure = self.writer.failure();
        if failure == self.store_error {
            return false;
        }
        if let Some(message) = &failure {
            self.apply(Input::Notice(format!("history could not be saved: {message}")));
        }
        self.store_error = failure;
        true
    }
}

pub struct Engine {
    threads: Threads,
    store: Store,
    /// The workspace registry (#29): registered projects and their
    /// worktrees, living beside the Thread logs. The selector reads it; the
    /// bootstrap places worktrees through it.
    registry: Registry,
    /// The open Threads, in the order they opened: the shared half of the
    /// Roster, which each window follows (`open_threads`).
    open: Vec<ThreadId>,
    /// When this Engine started: the zero of every `at_ms` it publishes.
    boot: Instant,
    /// This boot's identity (`boot_id`).
    boot_id: String,
    /// What the Engine has told its clients and not yet handed over
    /// (`take_messages`), and the state each Thread's last `thread`
    /// message carried.
    outbox: Vec<ServerMessage>,
    /// The Threads asked to be shown (and the Thread each was forked from),
    /// told after what `publish` adds: a window can land only on a Thread
    /// its Roster already carries.
    asked_focus: Vec<(ThreadId, Option<ThreadId>)>,
    published: BTreeMap<ThreadId, Published>,
    published_open: Vec<ThreadId>,
    published_shared: PublishedShared,
    parked_listing: parked::ParkedListing,
    /// New Threads whose logs are being made: one the disk refuses is gone.
    creates: Vec<(ThreadId, Receipt)>,
    /// Deletes under way: a Thread the disk will not let go of is listed
    /// again.
    deletes: Vec<Receipt>,
    /// Imports whose Threads are not on disk yet, so not listed.
    imports: Vec<Receipt>,
    /// Let-go Threads being read back (`Engine::ready`).
    readings: BTreeMap<ThreadId, read_back::Reading>,
    /// Parked Threads that may not open yet (`Engine::shut`).
    shut: BTreeMap<ThreadId, Receipt>,
    /// The worktree removals under way (`Engine::removing_worktree`).
    removals: Vec<Receipt>,
    /// The parked Threads being read to open (`Engine::revive`).
    openings: BTreeMap<ThreadId, reopen::Opening>,
    revision: u64,
    spawner: Box<dyn Spawner>,
    /// Whoever gave it Sessions it did not start: it thaws those through
    /// them, and ends through them each hand-off it does not thaw
    /// (`thaw_given_with`).
    given: Box<dyn Given>,
    model_discovery: Option<Receiver<(Provider, Vec<ModelInfo>)>>,
    model_cache: crate::providers::model_cache::ModelCache,
    /// The last subscription windows each provider reported — an account
    /// fact the transcript log deliberately does not replay.
    limit_cache: crate::providers::limits::LimitCache,
    /// The use, in percent, at which a window rising past it warns the
    /// operator (`Settings::allowance_warnings`); and the warnings due.
    allowance_thresholds: Vec<u8>,
    /// Each provider's active account on this machine (ADR 0055), as its
    /// Server keeps it: what a Thread that pins none runs on.
    active_accounts: ActiveAccounts,
    /// The Endpoints this machine holds, each with the models it served
    /// when last asked (ADR 0056), as its Server keeps them: their rows
    /// join Claude's catalog.
    endpoints: Vec<(ferrite_core::endpoint::EndpointName, Vec<String>)>,
    allowance_warnings: Vec<ferrite_core::allowance::AllowanceWarning>,
    /// The accounts' usage read with no Thread.
    usage_reads: usage::UsageReads,
    models_changed: bool,
    /// The prompts whoever sent them has not been told of.
    asked: Vec<Asked>,
    bootstraps: HashMap<ThreadId, PendingBootstrap>,
    bootstrap_results: Vec<BootstrapResult>,
    history_loader: Option<history::Loader>,
    /// What every Thread has to tell the operator once they look away:
    /// the Notices, and the per-Thread deferrals behind them.
    notifications: Notifications,
    /// The Subject the window has actually selected in each open Thread.
    /// Main is implicit until the renderer records a child selection.
    visible_subjects: BTreeMap<ThreadId, Subject>,
    /// The Threads a Server's windows watch; `None` with no Server telling
    /// (`set_watched`): every Thread is then held.
    watched: Option<BTreeSet<ThreadId>>,
    sampler: Option<Box<dyn RssSampler>>,
    /// Bytes one Session may hold before the watchdog replaces it.
    limit: u64,
    /// Where finished follow-up predictions come back. One channel for every
    /// Thread: the reply names the Thread and the generation it was asked
    /// for, so a Pane that has since been parked or re-aimed drops it.
    suggestions: (Sender<Suggestion>, Receiver<Suggestion>),
    /// Whether completed turns may ask for and show predicted follow-ups.
    suggestions_enabled: bool,
    /// The titles being written from first prompts.
    titles: titles::Titles,
    /// Threads whose Session runs a CLI since replaced on disk. Each is
    /// restarted on its own conversation at the first frame it is idle.
    stale_sessions: BTreeSet<ThreadId>,
    /// What the windows said of themselves, for the API (ADR 0030).
    windows: windows::Windows,
    /// Each open Thread's Attention changes, counted for the API.
    attention_count: windows::AttentionCount,
    /// The live Sessions as reviewr's turn tracking last heard of them,
    /// and this Engine's feed into it.
    turn_agents: Vec<ferrite_reviewr::ferrite::Agent>,
    turns: ferrite_reviewr::ferrite::TurnSource,
    /// A restart is pending (`hold_for_restart`): nothing starts that
    /// would keep a Thread from being frozen.
    restarting: bool,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) refuse_park: std::collections::HashSet<ThreadId>,
    /// How many Thread states `publish` has built (`states_built`).
    #[cfg(any(test, feature = "test-support"))]
    states_built: usize,
}

/// A boot's identity, unlike every other boot's.
fn boot_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{:x}-{:x}", std::process::id(), nanos)
}

/// How long quitting waits for the drive to take every log's final sync.
/// The writes themselves are always waited for.
const QUIT_SYNC_DEADLINE: Duration = Duration::from_millis(500);

impl Engine {
    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn try_new(store: Store, mut spawner: Box<dyn Spawner>) -> io::Result<Self> {
        let registry = Registry::open(&store)?;
        let model_discovery = spawner.discover_models();
        let model_cache = crate::providers::model_cache::ModelCache::load(&store);
        let limit_cache = crate::providers::limits::LimitCache::load(&store);
        Ok(Self {
            threads: Threads::default(),
            store,
            registry,
            open: Vec::new(),
            boot: ferrite_core::clock::instant(),
            boot_id: boot_id(),
            outbox: Vec::new(),
            asked_focus: Vec::new(),
            published: BTreeMap::new(),
            published_open: Vec::new(),
            published_shared: PublishedShared::default(),
            parked_listing: parked::ParkedListing::default(),
            creates: Vec::new(),
            deletes: Vec::new(),
            imports: Vec::new(),
            readings: BTreeMap::new(),
            shut: BTreeMap::new(),
            removals: Vec::new(),
            openings: BTreeMap::new(),
            revision: 0,
            spawner,
            given: Box::new(handoff::RefuseGiven),
            model_discovery,
            model_cache,
            limit_cache,
            allowance_thresholds: Vec::new(),
            active_accounts: ActiveAccounts::default(),
            endpoints: Vec::new(),
            allowance_warnings: Vec::new(),
            usage_reads: usage::UsageReads::default(),
            models_changed: false,
            asked: Vec::new(),
            bootstraps: HashMap::new(),
            bootstrap_results: Vec::new(),
            history_loader: None,
            notifications: Notifications::default(),
            visible_subjects: BTreeMap::new(),
            watched: None,
            sampler: None,
            limit: u64::MAX,
            suggestions: ferrite_core::doorbell::channel(),
            suggestions_enabled: true,
            titles: titles::Titles::default(),
            stale_sessions: BTreeSet::new(),
            windows: Default::default(),
            attention_count: Default::default(),
            turn_agents: Vec::new(),
            turns: Default::default(),
            restarting: false,
            #[cfg(any(test, feature = "test-support"))]
            refuse_park: std::collections::HashSet::new(),
            #[cfg(any(test, feature = "test-support"))]
            states_built: 0,
        })
    }

    /// Test and embedding convenience. The application uses `try_new` so a
    /// protected or incompatible registry is reported instead of replaced.
    pub fn new(store: Store, spawner: Box<dyn Spawner>) -> Self {
        Self::try_new(store, spawner).expect("the workspace registry opens")
    }

    /// Run `act` and wait for the disk to have all of it, for a host with
    /// nothing else to serve: a save refused is `act` refused, as `refusal`
    /// words it.
    pub fn saved<T, E>(
        &mut self,
        refusal: impl FnOnce(String) -> E,
        act: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let documents = self.store.documents().clone();
        let act = documents.owing(|| act(self));
        self.await_openings();
        self.await_asked();
        let over = act.wait(refusal);
        self.settle_saves();
        over
    }

    /// Whether a prompt, a provider switch or a rewind waits for its log
    /// alone.
    pub fn saves_a_change(&self) -> bool {
        self.threads.values().any(|state| {
            state.native_queue.saves()
                || state.replacement.as_ref().is_some_and(Replacement::settling)
                || state.rewinding.as_ref().is_some_and(rewind::Rewinding::answered)
        })
    }

    /// Take what the disk said of what was handed to it: a change it
    /// refused is withdrawn.
    pub fn settle_saves(&mut self) {
        self.registry.settle();
        self.settle_openings();
        self.settle_readings();
        let creates = std::mem::take(&mut self.creates);
        for (id, made) in creates {
            let over = made.poll();
            match over {
                None => self.creates.push((id, made)),
                Some(Ok(())) => {}
                Some(Err(_)) => self.forget_unmade_thread(id),
            }
        }
        let deletes = std::mem::take(&mut self.deletes);
        for gone in deletes {
            match gone.poll() {
                None => self.deletes.push(gone),
                Some(Ok(())) => {}
                Some(Err(_)) => self.parked_listing.moved(),
            }
        }
        let importing = self.imports.len();
        self.imports.retain(|made| made.poll().is_none());
        if self.imports.len() != importing {
            self.parked_listing.moved();
        }
        let refused: Vec<(ThreadId, String)> = self
            .threads
            .walk_mut()
            .filter_map(|(&id, thread)| Some((id, thread.writer.withdrawn()?)))
            .collect();
        for (thread, why) in refused {
            self.withdraw(thread, &why);
        }
        self.settle_prompts();
    }

    /// Tell each Thread's log what became of the prompts it holds.
    fn log_prompts(&mut self) {
        for (_, thread) in self.threads.walk_mut() {
            thread.native_queue.log(&mut thread.writer);
        }
    }

    /// Hand over the prompts the disk has now, before whoever sent them is
    /// told.
    fn settle_prompts(&mut self) {
        self.log_prompts();
        let mut moved = Vec::new();
        for (&id, thread) in self.threads.walk_mut() {
            if thread.native_queue.waits_for_the_disk() {
                let failing = thread.writer.failure();
                let settled = thread.native_queue.settle(failing.as_deref());
                if settled.moved {
                    moved.push((id, settled.refused));
                }
            }
        }
        for (id, refused) in moved {
            self.threads.mark_changed(id);
            for (prompt, why) in refused {
                if self.bootstraps.contains_key(&id) {
                    self.settle_bootstrap(id, Err(io::Error::other(why)));
                } else if let Some(asked) = self.asked.extract_if(.., |asked| asked.thread == id && asked.id == prompt).next() {
                    asked.taken.settle(Err(why));
                }
            }
            if self.threads.contains_key(&id) {
                self.serve_awaiting(id);
            }
        }
        for asked in std::mem::take(&mut self.asked) {
            let over = match self.threads.get(&asked.thread) {
                Some(state) => state.native_queue.saving(&asked.id).is_none().then_some(Ok(())),
                None => asked.saved.poll().or_else(|| queue::overdue(asked.since).then(|| Err(queue::late(None)))),
            };
            match over {
                Some(over) => asked.taken.settle(over),
                None => self.asked.push(asked),
            }
        }
    }

    /// Whoever asked for prompt `id` waits until the disk has it, and to
    /// hear whether its agent refused it then (`settle_prompts`).
    fn owe_prompt(&mut self, thread: ThreadId, id: String) {
        let state = self.threads.get(&thread).expect("it holds the prompt");
        let saved = state.native_queue.saving(&id).expect("just handed to the disk").clone();
        let (taken, told) = Settles::pending();
        self.store.documents().owe(told);
        self.asked.push(Asked { thread, id, saved, since: ferrite_core::clock::instant(), taken });
    }

    /// Wait until the prompts asked for are taken or refused.
    fn await_asked(&mut self) {
        while let Some(Asked { thread, id, saved, .. }) = self.asked.first() {
            let saving = self.threads.get(thread).and_then(|state| state.native_queue.saving(id));
            let _ = saving.unwrap_or(saved).wait();
            self.settle_saves();
        }
    }

    /// Change what the log says of `thread`, open, opening or parked. Whatever
    /// answers the act that asked waits for the disk (`owed`).
    fn amend(
        &mut self,
        thread: ThreadId,
        change: impl FnOnce(&mut Facts) + Send + 'static,
    ) -> io::Result<()> {
        if let Some(saved) = self.store.amend(thread, change)? {
            self.store.documents().owe(saved);
        }
        Ok(())
    }

    /// The disk refused a change of `thread`'s facts: it stands again as its
    /// log says, and its Session is told so.
    fn withdraw(&mut self, thread: ThreadId, why: &str) {
        let state = self.threads.get_mut(&thread).expect("listed above");
        let facts = state.writer.facts();
        let workspace = facts.workspace.as_ref().map(PersistedBinding::live);
        let retuned = (state.provider, &state.model, &state.effort)
            != (facts.provider, &facts.model, &facts.effort);
        let stands = !retuned
            && state.title == facts.title
            && state.snooze == facts.snooze
            && state.pin == facts.pin
            && state.pr_watch == facts.pr_watch
            && state.delegates == facts.delegates
            && state.workspace == workspace;
        if stands {
            return;
        }
        state.title = facts.title;
        state.snooze = facts.snooze;
        state.pin = facts.pin;
        state.pr_watch = facts.pr_watch;
        state.delegates = facts.delegates;
        state.workspace = workspace;
        state.model = facts.model;
        state.effort = facts.effort;
        if state.provider != facts.provider {
            // An agent started since is the other provider's.
            state.provider = facts.provider;
            state.announced.forget();
            state.end_session();
        }
        state.apply(Input::Notice(format!(
            "a change could not be saved, and is undone: {why}"
        )));
        if retuned {
            self.tell_tuning(thread);
        }
        self.server_holds_moved(thread);
    }

    /// Set the running Session, unanswered, to the model and effort the
    /// Thread has.
    fn tell_tuning(&mut self, thread: ThreadId) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let Some(session) = state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
        else {
            return;
        };
        if let Ok(told) = session_model(state.provider, state.model.as_deref()) {
            let _ = session.set_model(told);
        }
        let effort = state
            .effort
            .clone()
            .or_else(|| self.spawner.default_effort(state.provider));
        let _ = session.set_effort(effort.as_deref());
    }

    /// The workspace registry, for the selector's rows (#29). Read-only:
    /// registration goes through `register_project`, and worktree entries
    /// are the bootstrap's own bookkeeping.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Which repository each Project is, read when the answer is called: a
    /// `repositories` ask, answered off the thread that holds the Engine,
    /// since it reads each Project's git config.
    pub fn repositories(&self) -> impl FnOnce() -> protocol::Repositories + Send + 'static {
        let roots: Vec<(ProjectId, PathBuf)> = self
            .registry
            .projects()
            .iter()
            .map(|project| (project.id, project.root.clone()))
            .collect();
        move || {
            roots
                .iter()
                .filter_map(|(id, root)| Some((*id, ferrite_core::repository::repository_key(root)?)))
                .collect()
        }
    }

    /// Register a Project over these roots (idempotent, canonicalized).
    pub fn register_project_directories(&mut self, roots: &[PathBuf]) -> io::Result<ProjectId> {
        self.registry.register_directories(roots)
    }

    pub fn add_project_directories(
        &mut self,
        project: ProjectId,
        roots: &[PathBuf],
    ) -> io::Result<()> {
        self.registry.add_directories(project, roots)
    }

    pub fn replace_project_directory(
        &mut self,
        project: ProjectId,
        index: usize,
        root: &Path,
    ) -> io::Result<()> {
        self.registry.replace_directory(project, index, root)
    }

    pub fn remove_project_directory(&mut self, project: ProjectId, index: usize) -> io::Result<()> {
        self.registry.remove_directory(project, index)
    }

    /// Forget a registered Project. Refused while any Thread, open or
    /// parked, records it — the Threads would lose their name and their
    /// filter — so removal is for a root that nothing works in any more.
    pub fn remove_project(&mut self, project: ProjectId) -> io::Result<()> {
        let recorded = self
            .store
            .thread_ids()?
            .into_iter()
            .any(|thread| self.project_id(thread) == Some(project));
        if recorded {
            return Err(io::Error::other("Threads still record this project"));
        }
        self.registry.remove_project(project)
    }

    /// Retitle a registered Project.
    pub fn rename_project(&mut self, project: ProjectId, title: &str) -> io::Result<()> {
        self.registry.rename_project(project, title)
    }

    /// Watch Session memory. Off until asked for: the operator's budget is
    /// theirs to set, and a cockpit with no sampler never restarts anything.
    pub fn watch_memory(&mut self, sampler: Box<dyn RssSampler>, limit: u64) {
        self.sampler = Some(sampler);
        self.limit = limit;
    }

    /// Replace any Session that has grown past the limit. The Thread keeps its
    /// transcript and its log; only the process is new, and the Pane says so.
    pub fn sweep(&mut self) -> Vec<Restart> {
        let Some(sampler) = self.sampler.as_mut().filter(|_| !self.restarting) else {
            return Vec::new();
        };
        let over: Vec<(ThreadId, u64)> = self
            .threads
            .iter()
            .filter_map(|(id, thread)| {
                let session = thread.session.as_ref()?;
                Some((*id, sampler.sample(*id, session.session()?.pid())?))
            })
            .filter(|(_, rss)| *rss > self.limit)
            .collect();

        let mut restarts = Vec::new();
        for (id, rss) in over {
            let note = match self.respawn(id) {
                None => continue,
                Some(Ok(())) => {
                    format!("restarted — the Session had grown to {}", megabytes(rss))
                }
                Some(Err(e)) => format!("restart failed after {}: {e}", megabytes(rss)),
            };
            ferrite_core::log!("thread {id}: session {note}");
            if let Some(thread) = self.threads.get_mut(&id) {
                thread.apply(Input::Notice(note));
            }
            restarts.push(Restart { thread: id, rss });
        }
        restarts
    }

    /// Replace `id`'s Session with a fresh one on the same conversation.
    /// `None` when there is no such Thread.
    fn respawn(&mut self, id: ThreadId) -> Option<io::Result<()>> {
        self.stale_sessions.remove(&id);
        self.visible_subjects.remove(&id);
        let project = self.project_id(id);
        let thread = self.threads.get_mut(&id)?;
        let cwd = checkout::effective_cwd(
            thread.session_project_root.as_deref(),
            thread.workspace.as_ref(),
        )
        .map(Path::to_path_buf);
        // Drop the old Session before asking for a new one: the old
        // process must not outlive its replacement.
        thread.end_session();
        thread.replacement = None;
        thread.replace_generation();
        let spawned = self.spawner.start_after(
            placement(
                &self.registry,
                self.store.dir(),
                thread.workspace.as_ref(),
                id,
                thread.writer.unsaved(),
            ),
            thread.spawn_request(
                id,
                cwd.as_deref(),
                project_additional_directories(&self.registry, project, cwd.as_deref()),
                thread.agent_launch(thread.provider),
            ),
        );
        Some(spawned.map(|session| thread.begin_session(session)))
    }

    /// The provider's CLI was replaced on disk: every Session of
    /// `provider` ends once it is settled, so the next one runs the new
    /// release — see `end_unused_sessions`.
    pub fn end_stale_sessions(&mut self, provider: Provider) {
        let live = self.threads.iter().filter(|(_, state)| {
            state.provider == provider && (state.session.is_some() || state.replacement.is_some())
        });
        self.stale_sessions.extend(live.map(|(id, _)| *id));
    }

    /// `account` went from this machine: each Session on it ends once it
    /// is settled, as a stale one does, and its Thread's next start fails
    /// rather than run on another account.
    pub fn end_account_sessions(&mut self, account: &Account) {
        let live = self.threads.iter().filter(|(_, state)| {
            state.account == *account && (state.session.is_some() || state.replacement.is_some())
        });
        self.stale_sessions.extend(live.map(|(id, _)| *id));
    }

    /// Each provider's active account on this machine, as its Server
    /// keeps it (ADR 0055): every Thread that pins none runs on it from its
    /// next turn, and a Session running keeps the one it has.
    pub fn set_active_accounts(&mut self, active: ActiveAccounts) {
        self.active_accounts = active;
        for (_, state) in self.threads.walk_mut() {
            state.follow(&self.active_accounts);
        }
    }

    /// The Endpoint `account` is, if it is one held here.
    pub(crate) fn endpoint_named(&self, account: &Account) -> Option<&ferrite_core::endpoint::EndpointName> {
        let Account::Held(id) = account else {
            return None;
        };
        self.endpoints.iter().map(|(name, _)| name).find(|name| name.account_id() == *id)
    }

    /// Why `pin` is no pin when it names an Endpoint this machine holds: a
    /// Thread runs on one by picking one of its models.
    fn refuse_endpoint_pin(&self, pin: Option<&Account>) -> io::Result<()> {
        match pin.and_then(|pin| self.endpoint_named(pin)) {
            Some(name) => Err(io::Error::other(format!(
                "{name} is a self-hosted server: a Thread runs there by picking one of its models, not by a pin."
            ))),
            None => Ok(()),
        }
    }

    /// The Endpoints this machine holds and what each serves, as its
    /// Server keeps them (ADR 0056): Claude's catalog lists their models.
    pub fn set_endpoints(&mut self, endpoints: Vec<(ferrite_core::endpoint::EndpointName, Vec<String>)>) {
        if self.endpoints != endpoints {
            self.endpoints = endpoints;
            self.models_changed = true;
        }
    }

    /// Pin `thread` to `pin` from its next turn, or with `None` let it
    /// follow its provider's active account again (ADR 0055): a fact of
    /// its log, as its model is. A turn running finishes on the account it
    /// started on.
    pub fn pin_account(&mut self, thread: ThreadId, pin: Option<Account>) -> Result<(), LoadError> {
        self.refuse_endpoint_pin(pin.as_ref()).map_err(LoadError::Io)?;
        if self.threads.get(&thread).is_some_and(|state| state.pin == pin) {
            return Ok(());
        }
        let pinned = pin.clone();
        self.amend(thread, move |facts| facts.pin = pinned)
            .map_err(LoadError::Io)?;
        let Some(state) = self.threads.get_mut(&thread) else {
            return Ok(());
        };
        state.pin = pin;
        state.state_changed = true;
        state.follow(&self.active_accounts);
        Ok(())
    }

    /// A turn of `thread` starts (ADR 0055): a Session at rest on another
    /// account than the turn's ends, as an unused one does (ADR 0032), so
    /// the start that follows resumes its conversation on the turn's
    /// account. A Session at work keeps its own, and takes the turn.
    fn follow_account(&mut self, thread: ThreadId) {
        let Some(state) = self.threads.get_mut(&thread) else {
            return;
        };
        if state.account == state.next_account(&self.active_accounts)
            || state.replacement.is_some()
            || state.session.as_ref().is_some_and(|_| state.at_work())
        {
            return;
        }
        if state.session.is_some() {
            ferrite_core::log!("thread {thread}: session ended: its account changed");
            state.end_session();
            self.stale_sessions.remove(&thread);
        }
        state.follow(&self.active_accounts);
    }

    /// End each Session its Thread has no use for (ADR 0032), and each
    /// finished managed Subagent's holding a place that has rested its span
    /// (ADR 0057). Nothing shows it: the Thread keeps its transcript, status
    /// and generation, and its next use starts a Session on the same
    /// conversation.
    fn end_unused_sessions(&mut self) {
        let now = ferrite_core::clock::instant();
        for (id, thread) in self.threads.walk_mut() {
            if thread.outlived_use(now, self.stale_sessions.contains(id)) {
                ferrite_core::log!("thread {id}: session ended, settled");
                thread.state_changed = true;
                thread.end_session();
                self.stale_sessions.remove(id);
            }
            for (sub_id, managed) in &mut thread.managed_subagents {
                // One holding no place rests no span: it lives as long as
                // its parent.
                let rested = |session: &SessionLifecycle| session.rested(managed.ended_at.filter(|_| session.holds_place()), now);
                if managed.status.is_terminal() && managed.session.as_ref().is_some_and(rested) {
                    ferrite_core::log!("thread {id}: subagent {sub_id}: session ended, its place rested");
                    managed.session = None;
                    thread.state_changed = true;
                }
            }
        }
        // A stale Session parked, deleted or already ended needs nothing:
        // the next one starts on the new CLI anyway.
        let threads = &self.threads;
        self.stale_sessions.retain(|id| {
            threads
                .get(id)
                .is_some_and(|state| state.session.is_some() || state.replacement.is_some())
        });
    }

    /// Start a Thread: a durable log, a workspace to work in, and a Session
    /// serving it. Called at first send (#29) — the draft Pane's bootstrap —
    /// through `bootstrap_draft`, which rolls back any failed first send.
    /// Direct callers receive a provisional id during startup; a later
    /// failure leaves its open Thread showing the error for retry.
    ///
    /// The choice's repo registers as a project (idempotent — this is how
    /// the registry grows as Threads bind roots); a new worktree is placed
    /// inside the project (`Registry::place`) on a branch it mints; an existing
    /// worktree passes the adoption conflict check and skips creation.
    pub fn open(&mut self, provider: Provider, workspace: WorkspaceChoice) -> io::Result<ThreadId> {
        self.open_with(provider, workspace, Launch::default())
    }

    /// `open`, its first Session started as `launch` says
    /// (`thread.start --args --resume`).
    pub fn open_with(
        &mut self,
        provider: Provider,
        workspace: WorkspaceChoice,
        launch: Launch,
    ) -> io::Result<ThreadId> {
        self.open_choice(
            ProviderChoice {
                provider,
                model: None,
            },
            workspace,
            None,
            launch,
            MakeCheckout::BeforeReply,
        )
    }

    /// Where a new worktree of `repo` on `branch` goes, as the registry
    /// places its own: its Project and path. Whoever asked makes it, off
    /// this thread, and says so (`worktree_made`).
    pub fn place_worktree(&mut self, repo: &Path, branch: &str) -> io::Result<(ProjectId, PathBuf)> {
        let project = self.registry.register(repo)?;
        Ok((project, self.registry.place(project, branch)))
    }

    /// The worktree `place_worktree` placed is made: the registry holds it.
    pub fn worktree_made(&mut self, project: ProjectId, branch: &str, path: &Path) -> io::Result<()> {
        self.registry.register_worktree(project, branch, path)
    }

    /// What `thread`'s last change waits for, if it is not on disk: its
    /// first is that it exists.
    pub fn unsaved(&self, thread: ThreadId) -> Option<Receipt> {
        self.threads.get(&thread)?.writer.unsaved()
    }

    /// Whether `thread` is still being made: settled once it is, its
    /// checkout too, or could not be.
    pub fn making(&self, thread: ThreadId) -> Option<Receipt> {
        let (_, made) = self.creates.iter().find(|(id, _)| *id == thread)?;
        Some(made.clone())
    }

    /// `making`, of the Thread the worktree at `path` is made for.
    pub fn making_worktree(&self, path: &Path) -> Option<Receipt> {
        let (_, made) = self.creates.iter().find(|(id, _)| {
            self.threads.get(id).is_some_and(|state| {
                state.workspace.as_ref().is_some_and(|bound| bound.cwd() == path)
            })
        })?;
        Some(made.clone())
    }

    /// `effort` is the Thread's own reasoning level from its first breath
    /// (a draft's chip); None is the operator's default for the provider.
    /// A Factory Step's Worker and a Coordinator open this way (ADR 0037).
    /// `make` says whether whoever asked waits for the branch switch or
    /// worktree the choice asks for (`owed`, ADR 0018).
    /// Every new Thread starts here, so here a pending restart refuses it
    /// (`hold_for_restart`).
    pub fn open_choice(
        &mut self,
        choice: ProviderChoice,
        workspace: WorkspaceChoice,
        effort: Option<String>,
        launch: Launch,
        make: MakeCheckout,
    ) -> io::Result<ThreadId> {
        self.refuse_while_restarting()?;
        let ProviderChoice { provider, model } = choice;
        let mut first_args = launch_args::LaunchArgs::of(provider, &launch);
        // What the launch names wins, as on the CLI's command line, where
        // its arguments come after Ferrite's own.
        let named = first_args
            .as_mut()
            .map(launch_args::LaunchArgs::take_choice)
            .unwrap_or_default();
        let model = named.model.or(model);
        let effort = named.effort.or(effort);
        // A served model names its account: a delegated start that carries
        // it, so that a machine lacking it refuses, pins nothing.
        let served = Served::of(provider, model.as_deref()).ok().flatten().map(|served| served.account());
        let agent_args = first_args.clone().and_then(launch_args::LaunchArgs::later);
        let Launch {
            resume,
            project,
            owner,
            delegated_from,
            request,
            cap,
            permission_mode,
            pin,
            ..
        } = launch;
        let pin = pin.filter(|pin| Some(pin) != served.as_ref());
        self.refuse_endpoint_pin(pin.as_ref())?;
        let account = runs_on(provider, model.as_deref(), pin.as_ref(), &self.active_accounts);
        let root =
            match &workspace {
                WorkspaceChoice::Main { checkout } => checkout,
                WorkspaceChoice::Branch { checkout, .. }
                | WorkspaceChoice::NewBranch { checkout } => checkout,
                WorkspaceChoice::NewWorktree { repo }
                | WorkspaceChoice::NamedWorktree { repo, .. } => repo,
                WorkspaceChoice::ExistingWorktree { repo, .. } => repo,
            };
        let project = match project {
            Some(project) => project,
            None => self.registry.register(root)?,
        };
        let (binding, reserved, first) = match workspace {
            WorkspaceChoice::Main { checkout } => (WorkspaceBinding::Main { checkout }, None, None),
            WorkspaceChoice::Branch { checkout, branch } => (
                WorkspaceBinding::Main {
                    checkout: checkout.clone(),
                },
                None,
                Some(FirstCheckout::Switch {
                    checkout,
                    branch,
                    new: false,
                }),
            ),
            WorkspaceChoice::NewBranch { checkout } => {
                let branch = self.registry.reserve_branch(project)?;
                (
                    WorkspaceBinding::Main {
                        checkout: checkout.clone(),
                    },
                    None,
                    Some(FirstCheckout::Switch {
                        checkout,
                        branch,
                        new: true,
                    }),
                )
            }
            WorkspaceChoice::NewWorktree { repo } => {
                let entry = self.registry.reserve_worktree(project)?;
                let path = entry.path;
                (
                    WorkspaceBinding::Worktree {
                        repo,
                        path: path.clone(),
                    },
                    Some(path),
                    None,
                )
            }
            WorkspaceChoice::NamedWorktree { repo, branch, base } => {
                let owner = self.registry.register(&repo)?;
                let path = self.registry.place(owner, &branch);
                let reserved = self.registry.branch_for(&path).is_none().then(|| path.clone());
                self.registry.register_worktree(owner, &branch, &path)?;
                (
                    WorkspaceBinding::Worktree {
                        repo: repo.clone(),
                        path: path.clone(),
                    },
                    reserved,
                    Some(FirstCheckout::Add {
                        repo,
                        path,
                        branch,
                        base,
                    }),
                )
            }
            WorkspaceChoice::ExistingWorktree { repo, path } => {
                (WorkspaceBinding::Worktree { repo, path }, None, None)
            }
        };
        let begun = self.store.begin(
            Facts {
                workspace: Some(PersistedBinding::from_live(&binding)),
                model: model.clone(),
                effort: effort.clone(),
                project_id: Some(project),
                owner: owner.clone(),
                delegated_from: delegated_from.clone(),
                request,
                cap,
                pin: pin.clone(),
                ..Facts::of(provider)
            },
            true,
            self.registry.unsaved(),
        );
        let (id, writer, made) = match begun {
            Ok(begun) => begun,
            Err(error) => {
                self.forget_unmade(reserved);
                return Err(error);
            }
        };
        let mut saves = vec![made.clone()];
        if agent_args.is_some() {
            let path = launch_args::path(self.store.dir(), id);
            let saved = launch_args::change(agent_args.as_ref())
                .and_then(|change| self.store.documents().promise(path, change, vec![made.clone()]));
            match saved {
                Ok(saved) => saves.push(saved),
                Err(error) => {
                    self.undo_new(id, reserved);
                    return Err(error);
                }
            }
        }
        let place = placement(&self.registry, self.store.dir(), Some(&binding), id, None);
        let (told, prepared) = Settles::pending();
        let prepare: Preparation = Box::new(move || {
            // Its log first: no agent starts for a Thread a crash would lose.
            let ready = wait_all(&saves).map_err(io::Error::other).and_then(|()| {
                if let Some(first) = first {
                    first.run().map_err(io::Error::other)?;
                }
                place()
            });
            told.settle(ready.as_ref().map(drop).map_err(io::Error::to_string));
            ready
        });
        let request = SpawnRequest {
            thread: Some(id),
            provider,
            account: account.clone(),
            model: model.as_deref(),
            effort: effort.as_deref(),
            resume: resume.as_deref(),
            resume_at: None,
            permission_mode: permission_mode.as_deref(),
            cwd: checkout::effective_cwd(None, Some(&binding)),
            name: None,
            additional_directories: project_additional_directories(
                &self.registry,
                Some(project),
                Some(binding.cwd()),
            ),
            launch: launch_args::for_provider(first_args.as_ref(), provider),
            owner: owner.as_ref(),
            cap,
            delegated_from: delegated_from.as_ref(),
        };
        let session = match self.spawner.start_after(prepare, request) {
            Ok(session) => session,
            // The bootstrap's failure contract: no Thread. A worktree made
            // already stays (real, registered, adoptable); one never made
            // is forgotten.
            Err(e) => {
                self.undo_new(id, reserved);
                return Err(e);
            }
        };
        let done = match make {
            MakeCheckout::BeforeReply => prepared,
            MakeCheckout::InFirstStart => made.clone(),
        };
        self.creates.push((id, done.clone()));
        self.store.documents().owe(done);
        self.threads.insert(
            id,
            Thread::fresh(
                Start::new(self.boot, &self.store, id),
                Some(session),
                writer,
                resume,
            ),
        );
        if let Some(state) = self.threads.get_mut(&id) {
            state.agent_args = agent_args;
            state.account = account;
            state.reserved_worktree = reserved;
        }
        self.note_open(id);
        Ok(id)
    }

    /// A new Thread that cannot start leaves nothing.
    fn undo_new(&mut self, id: ThreadId, reserved: Option<PathBuf>) {
        if let Err(error) = self.delete_log(id) {
            ferrite_core::log!("thread {id}: it could not be deleted: {error}");
        }
        self.forget_unmade(reserved);
    }

    /// Delete a Thread's files. Whatever answers the act that asked waits
    /// for them to be gone.
    fn delete_log(&mut self, id: ThreadId) -> io::Result<()> {
        let gone = self.store.begin_delete(id)?;
        self.deletes.push(gone.clone());
        self.store.documents().owe(gone);
        Ok(())
    }

    /// The disk refused `id`'s log, or git its checkout: nothing of the
    /// Thread is left. A first send's start fails with it, and hands its
    /// prompt back itself.
    fn forget_unmade_thread(&mut self, id: ThreadId) {
        if self.bootstraps.contains_key(&id) {
            return;
        }
        let reserved = self.threads.remove(&id).and_then(|state| state.reserved_worktree);
        self.open.retain(|open| *open != id);
        self.undo_new(id, reserved);
    }

    /// A worktree a new Thread registered whose tree never came to stand is
    /// forgotten once its first start fails: no later start remakes it on a
    /// branch git refused or the operator never chose.
    fn forget_unmade(&mut self, reserved: Option<PathBuf>) {
        let Some(path) = reserved.filter(|path| !path.join(".git").exists()) else {
            return;
        };
        if let Err(error) = self.registry.remove_worktree(&path) {
            ferrite_core::log!("could not forget the unmade worktree {}: {error}", path.display());
        }
    }

    /// Start the first send. The returned id is provisional while startup
    /// is pending; `take_bootstrap_results` reports its delivery or rollback.
    /// Ready adapters complete before this returns, which waits for the disk.
    ///
    /// Turn one draft into a live, locked Thread. The Thread log and Session
    /// are implementation details of this transaction: if the first prompt
    /// cannot reach the Session, both are removed and the caller still owns
    /// the exact prompt and draft choices.
    pub fn bootstrap(
        &mut self,
        choice: ProviderChoice,
        workspace: WorkspaceChoice,
        prompt: &str,
    ) -> io::Result<ThreadId> {
        let id = self.begin_bootstrap(choice, workspace, prompt, None, Launch::default())?;
        self.await_first_prompt(id);
        if self.bootstraps.contains_key(&id) {
            return Ok(id);
        }
        let settled = self.bootstrap_results.pop().expect("it settled");
        settled.result.map(|started| started.thread)
    }

    fn begin_bootstrap(
        &mut self,
        choice: ProviderChoice,
        workspace: WorkspaceChoice,
        prompt: &str,
        effort: Option<String>,
        launch: Launch,
    ) -> io::Result<ThreadId> {
        let id = self.open_choice(choice, workspace, effort, launch, MakeCheckout::InFirstStart)?;
        let prompt = prompt.to_string();
        self.bootstraps.insert(id, PendingBootstrap { prompt, draft: None });
        self.threads.mark_changed(id);
        if !self.threads[&id].session_starting() {
            self.hold_first_prompt(id);
        }
        Ok(id)
    }

    /// The Session `id`'s first prompt waits for has started: it is held as
    /// any prompt is, and goes out once the disk has it (`release_prompts`).
    fn hold_first_prompt(&mut self, id: ThreadId) {
        let prompt = self.bootstraps[&id].prompt.clone();
        let state = self.threads.get_mut(&id).expect("pending Thread exists");
        // Its Session ended before it took the prompt, and this is another.
        if !state.native_queue.awaiting().is_empty() {
            return;
        }
        if let Some(binding) = &state.workspace {
            state.apply(Input::Notice(format!(
                "{}{}",
                ferrite_core::transcript::OPENED_IN,
                binding.cwd().display()
            )));
        }
        if let Err(error) = state.hold(prompt, None, queue::Until::SessionTakes) {
            self.settle_bootstrap(id, Err(error));
        }
    }

    /// The first send that began `id` is over: refused, the Thread goes and
    /// its Draft keeps the prompt.
    fn settle_bootstrap(&mut self, id: ThreadId, delivered: io::Result<()>) {
        let Some(pending) = self.bootstraps.remove(&id) else {
            return;
        };
        let result = match delivered {
            // A draft's own slot is its window's: `Cockpit::pump` completes
            // it.
            Ok(()) => Ok(Bootstrapped { thread: id }),
            Err(error) => match self.rollback_bootstrap(id) {
                Ok(()) => Err(error),
                Err(rollback) => Err(io::Error::other(format!(
                    "{error}; rollback failed: {rollback}"
                ))),
            },
        };
        self.bootstrap_results.push(BootstrapResult {
            draft: pending.draft,
            prompt: pending.prompt,
            result,
        });
    }

    /// Wait for the disk, where it alone holds up the first send that began
    /// `id`: for a host with nothing else to serve.
    pub fn await_first_prompt(&mut self, id: ThreadId) {
        while self.bootstraps.contains_key(&id) {
            let Some(saving) = self.threads.get(&id).and_then(|state| state.native_queue.first_save().cloned()) else {
                return;
            };
            let _ = saving.wait();
            self.settle_saves();
        }
    }

    fn rollback_bootstrap(&mut self, id: ThreadId) -> io::Result<()> {
        self.threads.remove(&id);
        self.open.retain(|open| *open != id);
        self.delete_log(id)
    }

    // Legacy #24 fixtures exercise persisted `session_project_root` loading.
    // No production writer exists after the #29 lock.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_session_project_root(
        &mut self,
        thread: ThreadId,
        root: Option<PathBuf>,
    ) -> Result<(), LoadError> {
        self.visible_subjects.remove(&thread);
        match self.threads.get_mut(&thread) {
            Some(state) => {
                state.end_session();
                state.replacement = None;
                state.replace_generation();
                state.session_project_root = root.clone();
            }
            None => {}
        }
        self.amend(thread, |facts| facts.session_project_root = root)?;
        let awaiting = self
            .threads
            .get_mut(&thread)
            .map(|state| state.native_queue.take_awaiting())
            .unwrap_or_default();
        for held in awaiting {
            let _ = self.send(thread, held.text);
        }
        Ok(())
    }

    /// Re-aim a Thread onto a provider (and optionally a model) (#25).
    /// `Ok` accepts the request; `ThreadView::starting` reports a deferred
    /// replacement. A later refusal is a Notice, leaving the prior choices
    /// and Session intact. Ready adapters still settle before returning.
    /// Spawn-new-first, swap second: a CLI that fails to spawn leaves the
    /// old Session serving and the header untouched, and the error carries
    /// the provider's words. Durable before anything in memory changes, so
    /// a parked-never-prompted Thread revives onto its choice.
    ///
    /// Before the first prompt the swap is a fresh Transcript — nothing
    /// operator-authored exists pre-lock, so the old Init and model must
    /// not linger — and, when an agent runs, an eager respawn: the new
    /// Provider's commands and models arrive while the operator is still
    /// choosing. Works on a parked Thread too: only the store is touched.
    /// A Thread with no agent running starts none (ADR 0032): its next
    /// start is on the new Provider.
    ///
    /// After the first prompt the Transcript and history stay: the new
    /// Provider starts fresh (the old one's id means nothing to it) and the
    /// next prompt carries the earlier conversation, digested, ahead of the
    /// operator's text — once. The switch is a `handover` record in the
    /// log, so a revive knows the last Init is nobody's to resume and
    /// whether the carry still owes. Mid-turn the switch is refused rather
    /// than cutting the turn; a parked Thread that has spoken waits for its
    /// revive (`Locked`), because the carry needs the live conversation.
    /// The effort resets to the new Provider's default: the old one's word
    /// may mean nothing to it.
    pub fn set_provider(
        &mut self,
        thread: ThreadId,
        choice: ProviderChoice,
    ) -> Result<(), ProvisionError> {
        self.past_unseen_start(thread, |engine| engine.change_provider(thread, choice))
    }

    fn change_provider(
        &mut self,
        thread: ThreadId,
        choice: ProviderChoice,
    ) -> Result<(), ProvisionError> {
        Served::of(choice.provider, choice.model.as_deref()).map_err(|words| ProvisionError::Tune(io::Error::other(words)))?;
        self.parked_listing.reread(thread);
        let Some(state) = self.threads.get(&thread) else {
            // Parked: the lock is whether a prompt was ever sent, which the
            // log's tail says without a full load.
            if self.store.prompted(thread).map_err(ProvisionError::Store)? {
                return Err(ProvisionError::Locked);
            }
            let standing = self.store.facts(thread).map_err(ProvisionError::Store)?;
            let effort = (standing.provider == choice.provider).then_some(standing.effort).flatten();
            return self
                .amend(thread, move |facts| {
                    retarget(facts, choice.provider, choice.model, effort)
                })
                .map_err(|error| ProvisionError::Store(error.into()));
        };
        if state.provider == choice.provider && state.model == choice.model {
            return self.keep_session(thread);
        }
        if state.first_prompt_sent {
            return self.hand_over(thread, choice);
        }
        // The effort is a word of the provider's: it stays across a model
        // change and resets across a provider change.
        let effort = if state.provider == choice.provider {
            state.effort.clone()
        } else {
            None
        };
        self.provision(thread, choice.provider, choice.model, effort)
    }

    fn provision(
        &mut self,
        thread: ThreadId,
        provider: Provider,
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<(), ProvisionError> {
        self.replace_session(thread, provider, model, effort, ReplacementKind::Fresh)
    }

    /// Continue a Thread whose provider lost its conversation on a fresh
    /// one in place: the transcript stays, and the earlier turns go with
    /// the next prompt as context, once, as a provider switch's do. Only a
    /// start the provider refused as missing offers it, and with none
    /// lost this does nothing: a conversation in
    /// use elsewhere is not lost, and a fresh one beside it would fork.
    pub fn start_fresh_conversation(&mut self, thread: ThreadId) -> Result<(), ProvisionError> {
        let state = self.threads.get(&thread).ok_or(ProvisionError::Locked)?;
        if !state.resume_lost {
            return Ok(());
        }
        let (provider, model, effort) = (state.provider, state.model.clone(), state.effort.clone());
        self.replace_session(thread, provider, model, effort, ReplacementKind::Handover)
    }

    fn hand_over(
        &mut self,
        thread: ThreadId,
        choice: ProviderChoice,
    ) -> Result<(), ProvisionError> {
        self.replace_session(
            thread,
            choice.provider,
            choice.model,
            None,
            ReplacementKind::Handover,
        )
    }

    /// The old Session and durable choices stay authoritative until startup
    /// succeeds. All replacement paths share this transaction. A Thread
    /// with no Session gets no new one: the change is recorded for its next.
    fn replace_session(
        &mut self,
        thread: ThreadId,
        provider: Provider,
        model: Option<String>,
        effort: Option<String>,
        kind: ReplacementKind,
    ) -> Result<(), ProvisionError> {
        if self.restarting {
            return Err(ProvisionError::Restarting);
        }
        let project = self.project_id(thread);
        let state = self.threads.get(&thread).expect("checked by caller");
        if state.tuning.is_some() {
            return Err(ProvisionError::Tuning);
        }
        if state.native_queue.pending()
            || (state.busy() && !matches!(kind, ReplacementKind::Fresh))
            || state.replacement.is_some()
            || self.bootstraps.contains_key(&thread)
        {
            return Err(ProvisionError::Busy);
        }
        let cwd = checkout::effective_cwd(
            state.session_project_root.as_deref(),
            state.workspace.as_ref(),
        );
        let account = state.account_for(provider, model.as_deref(), &self.active_accounts);
        let session = if state.session.is_none() {
            None
        } else {
            let resume = match kind {
                ReplacementKind::Retune => {
                    Some(state.resume.as_deref().ok_or(ProvisionError::Locked)?)
                }
                _ => None,
            };
            let started = self.spawner.start_after(
                placement(
                    &self.registry,
                    self.store.dir(),
                    state.workspace.as_ref(),
                    thread,
                    state.writer.unsaved(),
                ),
                SpawnRequest {
                    thread: Some(thread),
                    provider,
                    account: account.clone(),
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    resume,
                    resume_at: None,
                    // Another Provider's word means nothing to the next.
                    permission_mode: (provider == state.provider)
                        .then(|| state.announced.permission_mode())
                        .flatten(),
                    cwd,
                    name: state.title.as_deref(),
                    additional_directories: project_additional_directories(
                        &self.registry,
                        project,
                        cwd,
                    ),
                    launch: state.agent_launch(provider),
                    owner: state.owner.as_ref(),
                    cap: state.cap,
                    delegated_from: state.delegated_from.as_ref(),
                },
            );
            Some(started.map_err(ProvisionError::Spawn)?)
        };
        let replacement = Replacement {
            session,
            provider,
            model,
            effort,
            kind,
            stage: Replacing::Starting,
        };
        self.advance_replacement(thread, replacement).map(drop)
    }

    /// The Thread's own choice is chosen again: a replacement for another is
    /// called off, unless its log has it.
    fn keep_session(&mut self, thread: ThreadId) -> Result<(), ProvisionError> {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        if state.replacement.as_ref().is_some_and(Replacement::saving) {
            return Err(ProvisionError::Busy);
        }
        state.replacement = None;
        Ok(())
    }

    /// Carry a replacement as far as it can come now: its Session up, a
    /// handover's exchanges read whole (invariant 3), its line on disk, and
    /// then the swap. It waits on the Thread for what is still to come.
    /// Answers whether it is made.
    fn advance_replacement(
        &mut self,
        thread: ThreadId,
        mut replacement: Replacement,
    ) -> Result<bool, ProvisionError> {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        if let Replacing::Starting = replacement.stage {
            if let Some(session) = &mut replacement.session {
                let started = session.is_starting();
                if !session.poll().map_err(ProvisionError::Spawn)? {
                    state.replacement = Some(replacement);
                    return Ok(false);
                }
                // Its title may have changed since it was asked for.
                if let (true, Some(title), Some(session)) =
                    (started, state.title.as_deref(), session.session_mut())
                {
                    let _ = session.set_name(title);
                }
            }
            replacement.stage = if matches!(replacement.kind, ReplacementKind::Handover) {
                // Everything the old Session said is in the log before it is
                // read.
                state.writer.flush();
                Replacing::Reading(self.store.read_exchanges(thread))
            } else {
                let (provider, model, effort) = (
                    replacement.provider,
                    replacement.model.clone(),
                    replacement.effort.clone(),
                );
                let saved = state
                    .writer
                    .amend(move |facts| retarget(facts, provider, model, effort))
                    .map_err(|error| ProvisionError::Store(error.into()))?;
                match saved {
                    // No Session runs on the choice: it is shown now, and
                    // the next one starts once it is saved.
                    Some(saved) if replacement.session.is_none() => {
                        self.store.documents().owe(saved);
                        Replacing::Saving(None, None)
                    }
                    saved => Replacing::Saving(saved, None),
                }
            };
        }
        if let Replacing::Reading(read) = &replacement.stage {
            let exchanges = match read.try_recv() {
                Ok(read) => read.map_err(ProvisionError::Store)?,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    state.replacement = Some(replacement);
                    return Ok(false);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(ProvisionError::Store(
                        io::Error::other("the read of the switch's exchanges stopped").into(),
                    ));
                }
            };
            let (handover, saved) = state
                .writer
                .commit_handover(replacement.provider, replacement.model.clone(), exchanges)
                .map_err(|error| ProvisionError::Store(error.into()))?;
            replacement.stage = Replacing::Saving(Some(saved), Some(handover));
        }
        if let Replacing::Saving(Some(saved), _) = &replacement.stage {
            match saved.poll() {
                None => {
                    state.replacement = Some(replacement);
                    return Ok(false);
                }
                Some(Err(why)) => {
                    return Err(ProvisionError::Store(io::Error::other(why).into()));
                }
                Some(Ok(())) => {}
            }
        }
        self.finish_replacement(thread, replacement);
        Ok(true)
    }

    /// The switch is on disk: the new Session serves the Thread.
    fn finish_replacement(&mut self, thread: ThreadId, replacement: Replacement) {
        self.visible_subjects.remove(&thread);
        let Replacement {
            session,
            provider,
            model,
            effort,
            kind,
            stage,
        } = replacement;
        let handover = match stage {
            Replacing::Saving(_, handover) => handover,
            Replacing::Starting | Replacing::Reading(_) => None,
        };
        let state = self.threads.get_mut(&thread).expect("checked");
        match kind {
            ReplacementKind::Fresh => {
                state.activity.replace();
                state.resume = None;
                state.resume_lost = false;
                state.carry = None;
            }
            ReplacementKind::Handover => {
                let handover = handover.expect("committed with header");
                state.carry = Some(carry_digest(handover.from, &handover.exchanges));
                state.resume = None;
                state.resume_lost = false;
                state.apply(Input::Notice(ferrite_core::thread_log::handover_notice(
                    provider,
                    model.as_deref(),
                )));
            }
            ReplacementKind::Retune => {
                if state.model != model {
                    let label = ferrite_core::models::label(
                        model.as_deref().unwrap_or("default"),
                        state.announced.models(),
                    );
                    state.apply(Input::Notice(format!("model changed to {label}")));
                }
                if state.effort != effort {
                    state.apply(Input::Notice(ferrite_core::models::effort_notice(effort.as_deref())));
                }
            }
        }
        if state.session.is_some() {
            let why = match kind {
                ReplacementKind::Fresh => "replaced by a fresh conversation".to_string(),
                ReplacementKind::Handover => format!("handed over to {provider}"),
                ReplacementKind::Retune => "replaced to change model or effort".to_string(),
            };
            ferrite_core::log!("thread {thread}: session ended: {why}");
        }
        if state.provider != provider {
            state.announced.forget();
        }
        match session {
            Some(session) => state.begin_session(session),
            None => state.end_session(),
        }
        if state.provider != provider {
            // A pin is an account of the provider it was made on.
            state.pin = None;
        }
        state.account = state.account_for(provider, model.as_deref(), &self.active_accounts);
        state.provider = provider;
        state.model = model;
        state.effort = effort;
        state.replace_generation();
    }

    pub fn project_id(&self, thread: ThreadId) -> Option<ProjectId> {
        self.try_project_id(thread).ok().flatten()
    }

    /// An open Thread's from memory; a parked one's from its log.
    pub fn try_project_id(&self, thread: ThreadId) -> Result<Option<ProjectId>, LoadError> {
        match self.threads.get(&thread) {
            Some(state) => Ok(state.project),
            None => self.store.facts(thread).map(|meta| meta.project_id),
        }
    }

    /// Delete a Thread for good: its log and directory. The worktree it
    /// works in stays, for the others there and for the worktree menu.
    /// A Thread whose log does not read is deleted once its directory went.
    pub fn delete(&mut self, thread: ThreadId) -> io::Result<()> {
        self.parked_listing.moved();
        if self.bootstraps.contains_key(&thread) {
            return self.park(thread);
        }
        if self.threads.remove(&thread).is_some_and(|state| state.session.is_some()) {
            ferrite_core::log!("thread {thread}: session ended: deleted");
        }
        self.visible_subjects.remove(&thread);
        self.open.retain(|open| *open != thread);
        self.notifications.forget(thread);
        self.delete_log(thread)
    }

    /// The worktree `thread` was made with before Projects kept them, which
    /// goes with it.
    pub fn own_worktree(&self, thread: ThreadId) -> Option<PathBuf> {
        let (project, workspace) = match self.threads.get(&thread) {
            Some(state) => (state.project, state.workspace.clone()),
            None => self.store.facts(thread).ok().map(|facts| (facts.project_id, facts.workspace))?,
        };
        match workspace? {
            WorkspaceBinding::Worktree { path, .. } if project.is_none() => Some(path),
            _ => None,
        }
    }

    /// Close a Pane: the Session ends, the log is flushed, and the Thread
    /// keeps nothing in memory until it is opened again.
    pub fn park(&mut self, thread: ThreadId) -> io::Result<()> {
        if self
            .threads
            .get(&thread)
            .is_some_and(|state| state.snooze.is_some())
        {
            self.snooze_thread(thread, None)?;
        }
        // A parked Thread watches nothing: T3's settle ends every watch.
        self.end_pr_watches(thread)?;
        // And it waits on no Delegate: T3's archive stops them there.
        self.stop_delegates(thread)?;
        // Its Subagents' places too: one may hold the only place on its
        // server while Main gave its own back between turns.
        self.stop_all_managed_subagents(thread, GivenBack::Parked);
        if let Some(pending) = self.bootstraps.remove(&thread) {
            self.rollback_bootstrap(thread)?;
            self.bootstrap_results.push(BootstrapResult {
                draft: pending.draft,
                prompt: pending.prompt,
                result: Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Session startup cancelled",
                )),
            });
            return Ok(());
        }
        let Some(state) = self.threads.get_mut(&thread) else {
            return Ok(());
        };
        // The parked row's subagent count, from the Activity that knows it;
        // let go, its log has it from the last turn.
        if state.held {
            state
                .writer
                .note_subagents(state.activity.view().children().len());
        }
        // A log the disk refuses keeps the live owner of what waits for it.
        state.heed_store();
        if let Some(why) = &state.store_error {
            return Err(io::Error::other(why.clone()));
        }
        let mut state = self.threads.remove(&thread).expect("checked");
        state.native_queue.log(&mut state.writer);
        // Its log moved while it was open, and a read begun before it was
        // revived would bring back the row it had then.
        self.parked_listing.reread(thread);
        self.count_closed(thread);
        if state.session.is_some() {
            ferrite_core::log!("thread {thread}: session ended: parked");
        }
        // The rest (what is not written yet, the open marker, a final mark, a
        // sync through the drive's cache) is the store's; a revive waits for
        // it.
        state.writer.park();
        self.notifications.disconnect(thread);
        self.visible_subjects.remove(&thread);
        self.open.retain(|open| *open != thread);
        // Each place its Sessions hold is given back as parked: a server
        // they leave unused is rested at once (ADR 0058).
        let replaced = state.replacement.take().and_then(|replacement| replacement.session);
        for session in state.session.take().into_iter().chain(replaced) {
            session.end(GivenBack::Parked);
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.refuse_park.contains(&thread) {
            return Err(io::Error::other("stub refused to park"));
        }
        Ok(())
    }

    /// Adopt a CLI session file, read (`import::read`), as a Thread of this
    /// Engine's (#11), parked: `revive` opens it like any other, history
    /// replayed and the Session resuming the file's own session id. Whoever
    /// asked is owed that it is durable.
    pub fn import(&mut self, session: crate::import::Imported) -> io::Result<ThreadId> {
        let (thread, made) = session.adopt(&self.store, &mut self.registry)?;
        self.store.documents().owe(made.clone());
        self.imports.push(made);
        Ok(thread)
    }

    /// `send_as`, waiting for the disk: what became of the prompt then.
    #[cfg(any(test, feature = "test-support"))]
    pub fn send(&mut self, thread: ThreadId, text: String) -> Admission {
        let sent = self.saved(Admission::Refused, |engine| match engine.send_as(thread, text, None) {
            refused @ Admission::Refused(_) => Err(refused),
            admission => Ok(admission),
        });
        match sent {
            Ok(Admission::Held) if !self.still_holds(thread, None) => Admission::Delivered,
            Ok(admission) | Err(admission) => admission,
        }
    }

    /// Send a prompt: held in the log, then, once the disk has it, on the
    /// wire and in the transcript. Whoever asked is owed that save, and
    /// `still_holds` says after it whether an agent has it. A Thread with no
    /// Session starts one here through the same resume path a revive uses,
    /// which re-arms the preface. One that closed starts afresh on Main; one
    /// that ended unseen (ADR 0032) keeps what its window shows.
    ///
    /// `id` is the one the window made for the prompt (`Op::Send`'s
    /// `prompt_id`), which its provider is handed it under. A prompt the
    /// Thread took under that id already is answered as it was then and
    /// not sent again: a window sends again what a restart cut off. An id
    /// that is not UUID-shaped is no id.
    pub fn send_as(&mut self, thread: ThreadId, text: String, id: Option<&str>) -> Admission {
        let id = id.filter(|id| ferrite_core::prompt_queue::is_prompt_id(id));
        if let Some(took) = id.and_then(|id| self.took_already(thread, id)) {
            return took;
        }
        if self
            .threads
            .get(&thread)
            .is_some_and(|state| state.snooze.is_some())
        {
            if let Err(error) = self.snooze_thread(thread, None) {
                ferrite_core::log!("thread {thread}: could not wake: {error}");
            }
        }
        if self.bootstraps.contains_key(&thread) {
            let refusal = "the Thread is still starting; nothing was sent".to_string();
            if let Some(state) = self.threads.get_mut(&thread) {
                state.apply(Input::Notice(refusal.clone()));
            }
            return Admission::Refused(refusal);
        }
        if self
            .threads
            .get(&thread)
            .is_some_and(|state| state.session.is_none() && !state.activity.view().connected())
        {
            self.visible_subjects.remove(&thread);
        }
        self.follow_account(thread);
        let Some(state) = self.threads.get_mut(&thread) else {
            return Admission::Refused("no such Thread".into());
        };
        state.prompt_history.reset();
        // Guarded before anything spawns: a refused send must not leave a
        // fresh provider process behind. `deliver` guards again for the
        // sends that never pass through here.
        if let Some(refusal) = vanished_root_refusal(state) {
            state.apply(Input::Notice(refusal.clone()));
            return Admission::Refused(refusal);
        }
        if let Err(refusal) = self.start_session_or_say(thread, "send failed") {
            return Admission::Refused(refusal);
        }
        let state = self.threads.get_mut(&thread).expect("checked");
        match state.hold(text, id, queue::Until::SessionTakes) {
            Ok(id) => {
                self.owe_prompt(thread, id);
                Admission::Held
            }
            Err(error) => {
                let refusal = format!("send failed: {error}");
                state.apply(Input::Notice(refusal.clone()));
                Admission::Refused(refusal)
            }
        }
    }

    /// What `thread` took `id` as, if it did: whoever asks again is owed
    /// what the first is.
    fn took_already(&self, thread: ThreadId, id: &str) -> Option<Admission> {
        let state = self.threads.get(&thread)?;
        let asked = self.asked.iter().find(|asked| asked.thread == thread && asked.id == id);
        if let Some(asked) = asked {
            self.store.documents().owe(asked.taken.receipt());
        }
        state.took(id)
    }

    /// Whether `thread` still holds the prompt it was sent under `id`, or
    /// any where it had none: one the disk alone held up has gone to its
    /// agent by the time its save is over.
    pub fn still_holds(&self, thread: ThreadId, id: Option<&str>) -> bool {
        self.threads.get(&thread).is_some_and(|state| match id {
            Some(id) => state.native_queue.holds(id),
            None => !state.native_queue.awaiting().is_empty(),
        })
    }

    /// `start_session` for something the operator asked of the Thread: a
    /// start that fails says so on it, `what` naming what failed.
    fn start_or_say(&mut self, thread: ThreadId, what: &str) -> bool {
        self.start_session_or_say(thread, what).is_ok()
    }

    /// `start_or_say`, handing back the words it said on a failed start.
    fn start_session_or_say(&mut self, thread: ThreadId, what: &str) -> Result<(), String> {
        let Err(error) = self.start_session(thread, None) else {
            return Ok(());
        };
        let words = format!("{what}: {error}");
        // A Thread whose resume is lost already has its offer on screen:
        // the refusal of a send says nothing the offer has not.
        if let Some(state) = self.threads.get_mut(&thread).filter(|state| !state.resume_lost) {
            state.apply(Input::Notice(words.clone()));
        }
        Err(words)
    }

    /// Start an open Thread's Session where its conversation left off, the
    /// one way any does (ADR 0032), unless it has one running or starting.
    /// `first`: arguments for this start only; otherwise the saved ones.
    /// Refused while its session project root is gone. A worktree deleted
    /// while the Thread was parked is recreated on its own branch before
    /// anything spawns into it; the git calls never hold the caller, they
    /// run where the spawner starts the CLI (`Spawner::start_after`).
    fn start_session(
        &mut self,
        thread: ThreadId,
        first: Option<&launch_args::LaunchArgs>,
    ) -> io::Result<()> {
        self.hold(thread);
        let project = self.project_id(thread);
        let Some(state) = self.threads.get_mut(&thread) else {
            return Ok(());
        };
        if state.session.is_some() || state.replacement.is_some() {
            return Ok(());
        }
        if self.restarting {
            return Err(io::Error::other(handoff::RESTARTING));
        }
        if let Some(refusal) = vanished_root_refusal(state) {
            return Err(io::Error::new(io::ErrorKind::NotFound, refusal));
        }
        if state.resume_lost {
            return Err(io::Error::other(
                "the provider cannot resume this conversation: start a fresh one to go on",
            ));
        }
        // After a close, or with no Session yet, this start begins a new
        // generation. After one ended unseen, nothing a window holds is
        // invalidated: the start is unseen too (ADR 0032).
        if !state.activity.view().connected() {
            state.replace_generation();
        }
        let cwd = checkout::effective_cwd(
            state.session_project_root.as_deref(),
            state.workspace.as_ref(),
        )
        .map(Path::to_path_buf);
        let additional_directories =
            project_additional_directories(&self.registry, project, cwd.as_deref());
        let place = placement(
            &self.registry,
            self.store.dir(),
            state.workspace.as_ref(),
            thread,
            state.writer.unsaved(),
        );
        state.follow(&self.active_accounts);
        let launch = match first {
            Some(args) => launch_args::for_provider(Some(args), state.provider),
            None => state.agent_launch(state.provider),
        };
        let session = self.spawner.start_after(
            place,
            state.spawn_request(thread, cwd.as_deref(), additional_directories, launch),
        )?;
        state.begin_session(session);
        state.woken = true;
        Ok(())
    }

    /// Stop the running turn.
    pub fn interrupt(&mut self, thread: ThreadId) {
        if self.bootstraps.contains_key(&thread) {
            let _ = self.park(thread);
            return;
        }
        let Some(state) = self.threads.get_mut(&thread) else {
            return;
        };
        // A start the operator sees (prompts wait on it) is what Escape
        // stops: what waited goes back to the Composer. An unseen one is
        // not theirs to stop.
        if state.starting()
            && state
                .session
                .as_ref()
                .is_some_and(SessionLifecycle::is_starting)
        {
            state.end_session();
            state.replace_generation();
            state.give_up_awaiting();
            self.visible_subjects.remove(&thread);
        }
        let _ = self.keep_session(thread);
        let state = self.threads.get_mut(&thread).expect("checked");
        // With no turn to stop, what has not gone out yet is what Escape
        // stops. Behind a turn it is what the operator wants done next.
        if !state.turn_ahead() {
            state.native_queue.give_back_awaiting();
        }
        if let Some(session) = state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
        {
            match session.interrupt() {
                Ok(()) => {
                    // Escape with prompts held means "stop, then do these":
                    // Claude's CLI runs its surviving queue itself; Codex
                    // discards un-consumed steers, so the resend is ours.
                    state.resend_held_on_turn_end =
                        state.provider == Provider::Codex && state.native_queue.pending();
                }
                Err(e) => {
                    state.apply(Input::Notice(format!("interrupt failed: {e}")));
                }
            }
        }
    }

    /// Answer exactly the request the operator saw. A tab change cannot
    /// redirect it, and an old Session's handle cannot match its replacement.
    /// A failed write retains the Decision so the operator can retry.
    pub fn respond_decision(
        &mut self,
        thread: ThreadId,
        handle: &DecisionHandle,
        answer: DecisionAnswer,
    ) -> io::Result<bool> {
        let Some(state) = self.threads.get_mut(&thread) else {
            return Ok(false);
        };
        let Some(pending) = state
            .activity
            .view()
            .decisions()
            .iter()
            .find(|pending| pending.handle == *handle)
            .cloned()
        else {
            return Ok(false);
        };
        if handle.generation != state.generation {
            return Ok(false);
        }
        if pending.submitting {
            return Ok(false);
        }
        let allowed = !matches!(answer, DecisionAnswer::Deny { .. });
        let delivery = match Self::respond_managed_decision(state, &pending.decision.id, answer.clone()) {
            Some(result) => result,
            None => {
                let Some(session) = state
                    .session
                    .as_mut()
                    .and_then(SessionLifecycle::session_mut)
                else {
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        "Session is not available",
                    ));
                };
                session.respond_to_decision(&pending.decision.id, answer)
            }
        };
        if let Err(error) = delivery {
            state.apply(Input::Notice(format!("answer failed: {error}")));
            return Err(error);
        }
        if !pending.decision.blocks_execution() {
            state.activity.apply(ActivityInput::AnswerSubmitted {
                handle: handle.clone(),
            });
            return Ok(true);
        }
        state.activity.apply(ActivityInput::Answered {
            handle: handle.clone(),
            allowed,
            at: ferrite_core::clock::instant(),
        });
        state.writer.flush();
        Ok(true)
    }

    /// Something Ferrite itself needs to say in a Pane.
    pub fn apply_input(&mut self, thread: ThreadId, input: Input) {
        if let Some(state) = self.threads.get_mut(&thread) {
            state.apply(input);
        }
    }

    /// One open Thread, read through one handle: everything a Pane, a nav
    /// row or a menu asks about a Thread this Cockpit holds live. `None` is
    /// the one "is it open?" answer; every read after it is infallible and
    /// borrows the Cockpit, not the handle.
    pub fn thread(&self, thread: ThreadId) -> Option<ThreadView<'_>> {
        self.threads.get(&thread).map(|state| ThreadView { state })
    }

    pub fn discover_sessions(
        &mut self,
        roots: Vec<(Provider, PathBuf)>,
        cap: usize,
    ) -> Option<Receiver<io::Result<ferrite_core::session_file::Found>>> {
        self.spawner.discover_sessions(roots, cap)
    }

    /// Ask the Thread's agent for files matching `query`, starting it if it
    /// is not running (ADR 0032): asked once it is up.
    pub fn search_files(
        &mut self,
        thread: ThreadId,
        query: &str,
    ) -> io::Result<Receiver<io::Result<Vec<ferrite_core::prompt_files::FileSuggestion>>>> {
        let state = self.wake_for(thread)?;
        let (reply, answer) = ferrite_core::doorbell::sync_channel(1);
        match state.ready_session() {
            Some(session) => session.search_files(query, reply)?,
            None => state.awaiting.search = Some((query.to_string(), reply)),
        }
        Ok(answer)
    }

    /// Route a provider-native control to the Thread's agent, starting it if
    /// it is not running (ADR 0032): refused at once if the agent last said
    /// it does not offer it, else run once it is up, a failure then said on
    /// the Thread. Controls never replace a Session and never alter
    /// Activity.
    pub fn control(&mut self, thread: ThreadId, action: ferrite_core::SessionControl) -> io::Result<()> {
        if self
            .threads
            .get(&thread)
            .is_some_and(|state| !state.announced.supports(control_kind(&action)))
        {
            return Err(unsupported_control());
        }
        let state = self.wake_for(thread)?;
        match state.ready_session() {
            Some(session) => run_control(session, action),
            None => {
                state.awaiting.controls.push(action);
                Ok(())
            }
        }
    }

    /// An open Thread whose agent is running or starting, for asking it
    /// something. The ask is use: its time at rest counts again.
    fn wake_for(&mut self, thread: ThreadId) -> io::Result<&mut Thread> {
        if !self.threads.contains_key(&thread) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Thread is not open",
            ));
        }
        self.start_session(thread, None)?;
        let state = self.threads.get_mut(&thread).expect("checked");
        state.used();
        Ok(state)
    }

    /// What was asked of `thread`'s agent while it started, besides
    /// prompts, goes to it once it is up.
    fn release_asks(&mut self, thread: ThreadId) {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        if !state.awaiting.asks() || state.ready_session().is_none() {
            return;
        }
        let controls = std::mem::take(&mut state.awaiting.controls);
        let search = state.awaiting.search.take();
        let session = state.ready_session().expect("checked");
        let failed: Vec<io::Error> = controls
            .into_iter()
            .filter_map(|action| run_control(session, action).err())
            .collect();
        if let Some((query, reply)) = search {
            let unanswered = reply.clone();
            if let Err(error) = session.search_files(&query, reply) {
                let _ = unanswered.try_send(Err(error));
            }
        }
        for error in failed {
            state.apply(Input::Notice(format!("control failed: {error}")));
        }
    }

    /// Stop one Subagent of `thread`; Main's turn and the others run on.
    /// A failure is said in the transcript, as an interrupt's is.
    pub fn stop_subagent(&mut self, thread: ThreadId, key: &AgentKey) {
        if self.stop_managed_subagent_by_key(thread, key) {
            return;
        }
        let Some(state) = self.threads.get_mut(&thread) else {
            return;
        };
        let Some(session) = state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
        else {
            return;
        };
        if let Err(e) = session.stop_subagent(key) {
            state.apply(Input::Notice(format!("stop failed: {e}")));
        }
    }

    /// The Thread a `thread.start` carrying `request` opened, open or
    /// parked, while the Store holds it (`Store::started_by`).
    pub fn started_by(&self, request: &str) -> Option<ThreadId> {
        self.store.started_by(request)
    }

    /// The most `thread`'s agent may do without asking, open or parked,
    /// when it was started capped, and the Provider it runs on.
    pub fn cap(&self, thread: ThreadId) -> Option<(Provider, ferrite_core::runtime_mode::RuntimeMode)> {
        match self.threads.get(&thread) {
            Some(state) => state.cap.map(|cap| (state.provider, cap)),
            None => {
                let meta = self.store.facts(thread).ok()?;
                meta.cap.map(|cap| (meta.provider, cap))
            }
        }
    }

    /// How `thread`'s latest turn ended, once it has and nothing follows
    /// it: no Decision, prompt or queued prompt waits, no Delegate it
    /// started is open or still to wake it (T3's
    /// `untilDelegatedWorkSettled`), and its agent is not at work. Work in
    /// the background is not the turn's. `None` while a
    /// turn runs or is blocked, and for a Thread never prompted. A let-go
    /// Thread answers from the digest it was let go with.
    pub fn ended_turn(&self, thread: ThreadId) -> Option<ferrite_core::TurnOutcome> {
        let view = self.thread(thread)?;
        let busy = view.pending().is_some()
            || view.working()
            || view.activity().main_operator_turn()
            || view.queue_pending()
            || view.state.delegates.holding()
            || self.holds_prompt(thread);
        if busy {
            return None;
        }
        match view.state.held {
            true => view.transcript().turn_outcome().cloned(),
            false => self
                .published
                .get(&thread)?
                .digest
                .as_ref()?
                .outcome
                .as_ref()
                .and_then(|outcome| outcome.try_into().ok()),
        }
    }

    /// Threads the store holds that no Pane is showing — what a restart finds,
    /// and what "reopen" reopens.
    pub fn parked(&self) -> io::Result<Vec<ThreadId>> {
        parked_ids(&self.store, &self.threads, &self.openings)
    }

    /// A parked Thread's binding, read from its log's header; `None` for an
    /// open Thread (its view has it) or one the Store cannot read.
    pub fn parked_workspace(&self, thread: ThreadId) -> Option<WorkspaceBinding> {
        if self.threads.contains_key(&thread) {
            return None;
        }
        self.store.facts(thread).ok()?.workspace
    }

    /// A parked Thread whose worktree at `path` was removed for good
    /// (`worktree.remove`) is bound to its repo's main checkout, so a
    /// revive does not rebuild the tree on demand, and the worktree menu
    /// forgets the tree. Refused for an open Thread: its Session works
    /// there.
    pub fn retire_worktree(&mut self, thread: ThreadId, repo: PathBuf, path: &Path) -> io::Result<()> {
        if self.threads.contains_key(&thread) {
            return Err(io::Error::other("the Thread is open"));
        }
        self.parked_listing.reread(thread);
        let main = PersistedBinding::from_live(&WorkspaceBinding::Main { checkout: repo });
        self.amend(thread, |facts| facts.workspace = Some(main))?;
        self.registry.remove_worktree(path)
    }

    /// Every Thread, open or parked, working in the worktree at `path`,
    /// however the path is spelled, with its own repo and path: what
    /// `worktree.remove` parks and retires. Asked while the tree is still on
    /// disk, off this thread where one is to spare.
    pub fn threads_in_worktree(
        &self,
        path: &Path,
    ) -> impl FnOnce() -> io::Result<Vec<(ThreadId, PathBuf, PathBuf)>> + Send + 'static {
        let open: BTreeMap<ThreadId, Option<WorkspaceBinding>> = self
            .threads
            .iter()
            .map(|(thread, state)| (*thread, state.workspace.clone()))
            .collect();
        let (store, path) = (self.store.clone(), path.to_path_buf());
        move || {
            let parked: Vec<_> = store
                .thread_ids()?
                .into_iter()
                .filter(|thread| !open.contains_key(thread))
                .map(|thread| (thread, store.facts(thread).ok().and_then(|meta| meta.workspace)))
                .collect();
            Ok(open
                .into_iter()
                .chain(parked)
                .filter_map(|(thread, bound)| match bound? {
                    WorkspaceBinding::Worktree { repo, path: bound } => {
                        workspace::same_dir(&bound, &path).then_some((thread, repo, bound))
                    }
                    WorkspaceBinding::Main { .. } => None,
                })
                .collect())
        }
    }

    /// The registry forgets the worktree at `path`, removed for good with
    /// no Thread bound to it (`retire_worktree` forgets the others').
    pub fn forget_worktree(&mut self, path: &Path) -> io::Result<()> {
        self.registry.remove_worktree(path)
    }

    /// Whether some Thread's Main just finished making a worktree and is
    /// waiting on a fresh listing to name it — the driver's cue to list
    /// now rather than on its next tick.
    pub fn wants_worktree_listing(&self) -> bool {
        self.threads
            .values()
            .any(|state| state.follow.wants_listing())
    }

    /// Git's worktree list for a Thread's repo (`git_read::worktree_paths`
    /// of the binding's `repo`), as the driver read it off the frame — the
    /// cockpit never runs git in its pump — and `taken_at`, the driver's
    /// clock from before it asked git, so a listing that was already being
    /// read when a creation finished is not mistaken for one that could
    /// name it. Answers whether the Thread's
    /// binding moved: into a worktree its agent made or has been working
    /// in, or back to main when a worktree the agent adopted is gone. A
    /// worktree Ferrite minted is never abandoned for vanishing — revive
    /// recreates those on their branch.
    pub fn worktrees_listed(
        &mut self,
        thread: ThreadId,
        listed: Vec<PathBuf>,
        taken_at: Instant,
    ) -> bool {
        let Some(state) = self.threads.get_mut(&thread) else {
            return false;
        };
        let adopted = match &state.workspace {
            Some(WorkspaceBinding::Worktree { path, .. })
                if self.registry.branch_for(path).is_none() =>
            {
                Some(path.clone())
            }
            _ => None,
        };
        let Some(moved) = state
            .follow
            .observe_listing(listed, taken_at, adopted.as_deref())
        else {
            return false;
        };
        apply_move(state, moved)
    }

    pub fn threads(&self) -> Vec<ThreadId> {
        self.threads.keys().copied().collect()
    }

    /// The process is quitting: end every Session now, replacements and
    /// pending startups included, so no provider process outlives Ferrite.
    /// A Codex app-server left running holds its thread's writer lock until
    /// it notices its stdin is gone; the next launch's resume would meet it.
    /// Threads stay as they are — their logs are durable — and the Cockpit
    /// is not used again.
    pub fn halt_sessions(&mut self) {
        let live = self
            .threads
            .values()
            .filter(|state| state.session.is_some())
            .count();
        ferrite_core::log!("quitting: {live} sessions ended");
        self.bootstraps.clear();
        for state in self.threads.values_mut() {
            state.native_queue.log(&mut state.writer);
            state.replacement = None;
            state.end_session();
        }
        // reviewr's private index copies leave each checkout's git dir.
        ferrite_reviewr::git::end_sessions();
        self.quit();
    }

    /// The process is quitting, its Sessions ended (`halt_sessions`) or
    /// handed over (`freeze`): every record accepted is written before
    /// Ferrite goes (E1); only the final syncs are bounded.
    pub fn quit(&mut self) {
        self.store.quit(QUIT_SYNC_DEADLINE);
    }

    pub fn snooze_thread(
        &mut self,
        thread: ThreadId,
        until: Option<std::time::SystemTime>,
    ) -> io::Result<()> {
        let now = ferrite_core::clock::system_time();
        if until.is_some_and(|until| until <= now) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Snooze must end in the future",
            ));
        }
        let snooze = until.map(|until| ferrite_core::snooze::Snooze {
            started: now,
            until,
        });
        if !self.threads.contains_key(&thread) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Thread is not open"));
        }
        self.amend(thread, move |facts| facts.snooze = snooze)?;
        self.threads.get_mut(&thread).expect("checked").snooze = snooze;
        Ok(())
    }

    /// Every open Thread's PR watches, as their logs hold them.
    pub fn pr_watches(&self) -> impl Iterator<Item = (ThreadId, &ferrite_core::pull_request::WatchFact)> {
        self.threads
            .iter()
            .map(|(id, state)| (*id, &state.pr_watch))
    }

    /// An open Thread's PR watches.
    pub fn pr_watch(&self, thread: ThreadId) -> Option<&ferrite_core::pull_request::WatchFact> {
        self.threads.get(&thread).map(|state| &state.pr_watch)
    }

    /// Save an open Thread's PR watches. A watch is saved before anything
    /// acts on it (persist, then act), so a restart repeats no news.
    pub fn set_pr_watch(
        &mut self,
        thread: ThreadId,
        pr_watch: ferrite_core::pull_request::WatchFact,
    ) -> io::Result<()> {
        let state = self
            .threads
            .get(&thread)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Thread is not open"))?;
        if state.pr_watch == pr_watch {
            return Ok(());
        }
        let watched = pr_watch.clone();
        self.amend(thread, move |facts| facts.pr_watch = watched)?;
        self.threads.get_mut(&thread).expect("checked").pr_watch = pr_watch;
        self.server_holds_moved(thread);
        Ok(())
    }

    /// A Thread's watches, its waiting wake or its Delegates moved: its
    /// digest is refolded at once when what it says of them moved, a
    /// let-go Thread's held again for it.
    fn server_holds_moved(&mut self, thread: ThreadId) {
        let Some(state) = self.threads.get(&thread) else {
            return;
        };
        let told = self
            .published
            .get(&thread)
            .and_then(|published| published.digest.as_ref())
            .map(|digest| (digest.watching.clone(), digest.delegating.clone()));
        if !state.held && told == Some(state.server_holds()) {
            return;
        }
        // Read back, it tells them.
        if self.ready(thread).is_none() {
            self.tell_server_holds(thread);
        }
    }

    fn tell_server_holds(&mut self, thread: ThreadId) {
        if self
            .threads
            .get_mut(&thread)
            .is_some_and(Thread::sync_server_holds)
        {
            self.published.entry(thread).or_default().digest_owed = true;
        }
    }

    /// Whose servers `thread`'s are, to be read away from here: a system
    /// can take a while to list them.
    pub fn local_servers(&self, thread: ThreadId) -> crate::providers::local_servers::Owner {
        let session = self
            .threads
            .get(&thread)
            .and_then(|state| state.session.as_ref())
            .and_then(SessionLifecycle::session);
        crate::providers::local_servers::Owner {
            cli: session.and_then(|session| session.pid()),
            #[cfg(windows)]
            job: session.and_then(|session| session.job()),
            #[cfg(not(windows))]
            thread,
            #[cfg(not(windows))]
            socket: ferrite_core::link::api_address(self.store.dir()),
        }
    }

    /// Stop watching `target` for `thread`, keeping what its watch told as
    /// the PR's ended watch (T3's unwatch). Answers whether it was watched.
    pub fn unwatch_pr(&mut self, thread: ThreadId, target: &ferrite_core::pull_request::Target) -> io::Result<bool> {
        let mut fact = self
            .pr_watch(thread)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Thread is not open"))?
            .clone();
        let was = fact.end(&target.repository, target.number, None, None);
        self.set_pr_watch(thread, fact)?;
        Ok(was)
    }

    /// End every PR watch on `thread` with no wake, as stopping or parking
    /// it does (T3's Stop and settle).
    fn end_pr_watches(&mut self, thread: ThreadId) -> io::Result<()> {
        let Some(mut fact) = self.threads.get(&thread).map(|state| state.pr_watch.clone()) else {
            return Ok(());
        };
        if fact.end_all() {
            self.set_pr_watch(thread, fact)?;
        }
        Ok(())
    }

    /// Every open Thread that started a Delegate, with its Delegates as
    /// its log holds them.
    pub fn all_delegates(
        &self,
    ) -> impl Iterator<Item = (ThreadId, &ferrite_core::delegate::Delegates)> {
        self.threads
            .iter()
            .map(|(id, state)| (*id, &state.delegates))
            .filter(|(_, delegates)| !delegates.is_empty())
    }

    /// A Thread's Delegates, open or parked.
    pub fn delegates(&self, thread: ThreadId) -> io::Result<ferrite_core::delegate::Delegates> {
        match self.threads.get(&thread) {
            Some(state) => Ok(state.delegates.clone()),
            None => self
                .store
                .facts(thread)
                .map(|meta| meta.delegates)
                .map_err(io::Error::other),
        }
    }

    /// Change a Thread's Delegates, open or parked, and save them before
    /// anything acts on the change (persist, then act), so a restarted
    /// Server follows and stops what the log says. `change` answers
    /// whether it changed anything; so does this.
    pub fn amend_delegates(
        &mut self,
        thread: ThreadId,
        change: impl FnOnce(&mut ferrite_core::delegate::Delegates) -> bool,
    ) -> io::Result<bool> {
        let mut delegates = self.delegates(thread)?;
        if !change(&mut delegates) {
            return Ok(false);
        }
        let saved = delegates.clone();
        self.amend(thread, move |facts| facts.delegates = saved)?;
        let Some(state) = self.threads.get_mut(&thread) else {
            return Ok(true);
        };
        state.delegates = delegates;
        // What it waits on decides its Attention.
        state.state_changed = true;
        self.server_holds_moved(thread);
        Ok(true)
    }

    /// Stop every Delegate `thread` started, as stopping or parking it does
    /// (T3's `stopDelegatedTasks`); the Server carries each stop there.
    fn stop_delegates(&mut self, thread: ThreadId) -> io::Result<()> {
        self.amend_delegates(thread, ferrite_core::delegate::Delegates::stop_with_parent)
            .map(drop)
    }

    /// Whether a Decision waits on the operator in `thread`.
    pub fn decision_pending(&self, thread: ThreadId) -> bool {
        self.threads
            .get(&thread)
            .is_some_and(|state| !state.activity.view().decisions().is_empty())
    }

    /// Send a server wake (`ferrite_core::wake`) as a turn of its own, if the
    /// Thread can take one now: no Decision waits, no turn runs or waits,
    /// and its Session is up. One with no Session starts it, and the wake
    /// waits with its sender for the next try.
    pub fn send_wake(&mut self, thread: ThreadId, wake: &ferrite_core::wake::Wake) -> WakeTaken {
        let taken = self.try_wake(thread, wake);
        self.set_wake_waiting(thread, taken == WakeTaken::NotYet);
        taken
    }

    /// Whether a server wake still waits for `thread`: its sender says
    /// when it dropped one that went stale.
    pub fn set_wake_waiting(&mut self, thread: ThreadId, waiting: bool) {
        let Some(state) = self.threads.get_mut(&thread) else {
            return;
        };
        if state.wake_waiting != waiting {
            state.wake_waiting = waiting;
            self.server_holds_moved(thread);
        }
    }

    fn try_wake(&mut self, thread: ThreadId, wake: &ferrite_core::wake::Wake) -> WakeTaken {
        let Some(state) = self.threads.get(&thread) else {
            return WakeTaken::Gone;
        };
        if self.bootstraps.contains_key(&thread)
            || self.decision_pending(thread)
            || state.turn_ahead()
            || state.native_queue.pending()
            || !state.native_queue.awaiting().is_empty()
            || state.replacement.is_some()
        {
            return WakeTaken::NotYet;
        }
        if self.ready(thread).is_some() {
            return WakeTaken::NotYet;
        }
        self.follow_account(thread);
        let state = self.threads.get(&thread).expect("checked");
        if state.session.is_none() {
            return match self.start_session_or_say(thread, "wake failed") {
                Ok(()) => WakeTaken::NotYet,
                Err(refusal) => WakeTaken::Refused(refusal),
            };
        }
        if state.snooze.is_some() {
            if let Err(error) = self.snooze_thread(thread, None) {
                ferrite_core::log!("thread {thread}: could not wake: {error}");
            }
        }
        let state = self.threads.get_mut(&thread).expect("checked");
        if state.ready_session().is_none() {
            return WakeTaken::NotYet;
        }
        match deliver(state, Said::Server(wake.clone()), self.suggestions_enabled) {
            Ok(_) => WakeTaken::Taken,
            Err(error) => {
                let refusal = format!("wake failed: {error}");
                state.apply(Input::Notice(refusal.clone()));
                WakeTaken::Refused(refusal)
            }
        }
    }

    fn wake_snoozed(&mut self) {
        // A restart pending wakes none: the Engine that follows does.
        if self.restarting {
            return;
        }
        let wake: Vec<_> = self
            .threads
            .iter()
            .filter_map(|(&id, thread)| {
                thread
                    .snooze
                    .filter(|snooze| snooze.should_wake(id, &self.notifications))
                    .map(|_| id)
            })
            .collect();
        for thread in wake {
            if let Err(error) = self.snooze_thread(thread, None) {
                ferrite_core::log!("thread {thread}: could not wake: {error}");
            }
        }
    }

    pub fn rename_thread(&mut self, thread: ThreadId, title: &str) -> io::Result<()> {
        let title = title.trim();
        if title.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Thread title cannot be blank",
            ));
        }
        self.parked_listing.reread(thread);
        let titled = title.to_string();
        self.amend(thread, move |facts| facts.title = Some(titled))?;
        if let Some(state) = self.threads.get_mut(&thread) {
            state.title = Some(title.to_string());
            // The live Session's own list follows, where its wire allows;
            // a refusal is cosmetic and the next spawn carries the title
            // anyway.
            if let Some(session) = state
                .session
                .as_mut()
                .and_then(SessionLifecycle::session_mut)
            {
                let _ = session.set_name(title);
            }
        }
        Ok(())
    }

    /// Settle startup transactions before reading provider events. Background
    /// workers only construct Sessions; all delivery and durable changes
    /// happen here, under the same owner as synchronous adapters.
    fn advance_startups(&mut self) -> Vec<PaneUpdate> {
        let mut changed = Vec::new();
        let ids: Vec<_> = self.threads.keys().copied().collect();
        // Only a Thread with something under way is touched: the rest are
        // as their windows were told (`Threads`).
        for id in ids {
            let replacement = self
                .threads
                .get_mut_if(&id, |state| state.replacement.is_some())
                .and_then(|state| state.replacement.take());
            if let Some(replacement) = replacement {
                match self.advance_replacement(id, replacement) {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(error) => {
                        ferrite_core::log!("thread {id}: session change failed: {error}");
                        self.threads
                            .get_mut(&id)
                            .expect("exists")
                            .apply(Input::Notice(format!("Session change failed: {error}")));
                    }
                }
                if self.composing(id) {
                    self.wake(id);
                }
                changed.push(id);
            }
            let starting = self.threads.get_mut_if(&id, |state| {
                state
                    .session
                    .as_ref()
                    .is_some_and(SessionLifecycle::is_starting)
            });
            if let Some(state) = starting {
                let result = state.session.as_mut().expect("exists").poll();
                if matches!(result, Ok(false)) {
                    continue;
                }
                let reserved = state.reserved_worktree.take();
                if result.is_err() {
                    self.forget_unmade(reserved);
                }
                if self.bootstraps.contains_key(&id) {
                    match result {
                        Ok(_) => self.hold_first_prompt(id),
                        Err(error) => self.settle_bootstrap(id, Err(error)),
                    }
                    changed.push(id);
                    continue;
                }
                let state = self.threads.get_mut(&id).expect("exists");
                match result {
                    Ok(_) => {
                        if let (Some(title), Some(session)) = (
                            &state.title,
                            state
                                .session
                                .as_mut()
                                .and_then(SessionLifecycle::session_mut),
                        ) {
                            let _ = session.set_name(title);
                        }
                    }
                    Err(error) => {
                        state.end_session();
                        state.replace_generation();
                        ferrite_core::log!("thread {id}: session could not start: {error}");
                        let returned = !state.native_queue.awaiting().is_empty();
                        let notice = match ResumeFailure::of(&error) {
                            Some(ResumeFailure::SessionGone) => {
                                state.resume_lost = true;
                                let back = if returned { " Your prompt is back in the Composer." } else { "" };
                                format!("could not start: {error}.{back}")
                            }
                            Some(ResumeFailure::InUse) => {
                                let back = if returned {
                                    "; your prompt is back in the Composer, to send once it is free"
                                } else {
                                    ""
                                };
                                format!(
                                    "could not start: {error}. The conversation is in use elsewhere{back}"
                                )
                            }
                            None => format!("could not start: {error}"),
                        };
                        state.apply(Input::Notice(notice));
                        if state.unread.is_none() {
                            state.native_queue.settle_unasked(&could_not_start(state.provider));
                        }
                        state.give_up_awaiting();
                    }
                }
                changed.push(id);
            }
            if let Some(state) = self.threads.get_mut_if(&id, Thread::waited_turn_over) {
                state.native_queue.turn_over();
            }
            if self
                .threads
                .get(&id)
                .is_none_or(|state| state.native_queue.awaiting().is_empty() && !state.awaiting.asks())
            {
                continue;
            }
            if self.serve_awaiting(id) {
                changed.push(id);
            }
        }
        changed.sort_unstable();
        changed.dedup();
        changed
            .into_iter()
            .map(|thread| PaneUpdate {
                thread,
                dirty: self
                    .threads
                    .get(&thread)
                    .map(|state| {
                        state
                            .transcript()
                            .blocks()
                            .iter()
                            .map(|block| block.id)
                            .collect()
                    })
                    .unwrap_or_default(),
                evicted: Vec::new(),
                subjects: Vec::new(),
                activity_changed: true,
                redirects: Vec::new(),
            })
            .collect()
    }

    /// One frame: drain every live Session, fold what arrived, and write it
    /// down. What comes back is only the Panes that actually changed.
    pub fn pump(&mut self) -> Vec<PaneUpdate> {
        self.poll_model_discovery();
        // Predictions that finished between frames. Collected before the
        // Thread walk so a landing suggestion repaints in the same frame.
        let landed = self.poll_suggestions();
        let mut frame = self.advance_startups();
        self.pump_managed_subagents(&mut frame);
        self.pump_usage_reads();
        // Threads whose Main turn ended this frame, and which therefore owe
        // themselves a fresh prediction. Gathered here and asked after the
        // walk: the walk holds `threads` mutably.
        let mut ended: Vec<ThreadId> = Vec::new();
        frame.extend(self.advance_history());
        let mut history_reloads = Vec::new();
        // A Thread is told again when the walk hears from its Session or
        // says its Pane changed (below, after the walk).
        for (id, thread) in self.threads.walk_mut() {
            let mut update = PaneUpdate::new(*id);
            if thread.held && thread.sync_server_holds() {
                self.published.entry(*id).or_default().digest_owed = true;
            }
            if let Some(session) = thread.session.as_ref().and_then(SessionLifecycle::session) {
                thread.state_changed |= thread.announced.ask(session);
            }
            thread.state_changed |= thread.wait_moved();
            // Fold answers from the previous frame before asking the Lexer
            // for new work; highlighted Blocks remain an explicit next-frame wake.
            let highlighted = thread.activity.apply(ActivityInput::DrainHighlights);
            update.absorb(highlighted, false);
            update.activity_changed |= thread.heed_store();
            for applied in thread.hear_what_was_read() {
                update.absorb(applied, true);
                update.activity_changed = true;
            }
            if thread.waits_to_hear() {
                if update.activity_changed {
                    frame.push(update);
                }
                continue;
            }
            let mut heard = events::Heard::default();
            let mut hearing = events::Hearing {
                limit_cache: &mut self.limit_cache,
                allowance_thresholds: &self.allowance_thresholds,
                allowance_warnings: &mut self.allowance_warnings,
                model_cache: &mut self.model_cache,
                models_changed: &mut self.models_changed,
                history_reloads: &mut history_reloads,
            };
            for _ in 0..256 {
                if thread.writer.behind() || thread.history_backpressure() {
                    break;
                }
                let Some(event) = thread
                    .session
                    .as_ref()
                    .and_then(SessionLifecycle::session)
                    .and_then(|session| session.events().try_recv().ok())
                else {
                    break;
                };
                hearing.take(*id, thread, event, &mut update, &mut heard);
            }
            if heard.turn_ended && std::mem::take(&mut thread.resend_held_on_turn_end) {
                resend_held(thread);
                update.activity_changed = true;
            }
            if heard.closed {
                thread.session_closed(&mut update);
                self.visible_subjects.remove(id);
            }
            // Every frame, every Thread it holds: the deferral's grace is a
            // clock only the pump ticks.
            if thread.held {
                let born = self.notifications.observe(
                    *id,
                    Frame {
                        activity: thread.activity.view(),
                        settled: heard.settled,
                        resumed: thread.native_queue.pending(),
                        delegated: thread.delegates.holding(),
                    },
                    ferrite_core::clock::instant(),
                );
                update.activity_changed |= born.is_some();
            }
            if heard.turn_ended && thread.provider == Provider::Claude {
                thread.invalidate_suggestion();
            }
            if let Some(session) = thread
                .session
                .as_mut()
                .and_then(SessionLifecycle::session_mut)
            {
                if let Some(text) = session.take_suggestion() {
                    if self.suggestions_enabled
                        && !thread.busy()
                        && !thread.native_queue.pending()
                        && !thread.activity.view().main_operator_turn()
                        && thread.transcript().status() == ferrite_core::transcript::Status::Idle
                    {
                        thread.suggestion = Some(text);
                        update.activity_changed = true;
                    }
                }
            }
            if heard.turn_ended {
                ended.push(*id);
                thread
                    .writer
                    .note_subagents(thread.activity.view().children().len());
            }
            if update.activity_changed || !update.dirty.is_empty() || !update.subjects.is_empty() {
                frame.push(update);
            }
        }
        // After the walk: whatever the provider said before its answer to a
        // setting change is in the transcript ahead of the change's line.
        frame.extend(self.settle_tuning());
        frame.extend(self.settle_rewinds());
        // After the walk: a Thread settles on the frame its last event lands.
        self.end_unused_sessions();
        // A landed prediction changes only the Composer's idle line, so it
        // owes its Pane a repaint and nothing else.
        for id in landed {
            if !frame.iter().any(|update| update.thread == id) {
                let mut update = PaneUpdate::new(id);
                update.activity_changed = true;
                frame.push(update);
            }
        }
        for id in ended {
            self.request_suggestion(id);
        }
        self.publish_turn_agents();
        for (thread, subject) in history_reloads {
            if let Err(error) = self.ensure_subject_history(thread, &subject) {
                if let (Some(state), Subject::Subagent(key)) =
                    (self.threads.get_mut(&thread), subject)
                {
                    state.history_errors.insert(key, error.to_string());
                }
            }
        }
        for update in &frame {
            self.threads.mark_changed(update.thread);
        }
        self.log_prompts();
        frame
    }

    /// Tell reviewr's turn tracking where each live Session works and
    /// whether it is working, when that changed: a review's last turn is
    /// the checkout since the latest turn that changed it began (ADR 0021).
    fn publish_turn_agents(&mut self) {
        use ferrite_core::transcript::Status as Turn;
        use ferrite_reviewr::turn::Status;
        let agents: Vec<_> = self
            .threads
            .iter()
            // A Session ended unseen, or let go to its digest, is still the
            // Thread's agent (ADR 0032).
            .filter(|(_, state)| {
                state.session.is_some() || !state.held || state.activity.view().connected()
            })
            .filter_map(|(id, state)| {
                let cwd = ferrite_core::checkout::effective_cwd(
                    state.session_project_root.as_deref(),
                    state.workspace.as_ref(),
                )?;
                let status = match state.transcript().status() {
                    Turn::Idle => Status::Idle,
                    Turn::Streaming => Status::Working,
                    Turn::Blocked => Status::Blocked,
                    Turn::Closed => Status::Done,
                };
                Some(ferrite_reviewr::ferrite::Agent {
                    thread: id.to_string(),
                    cwd: cwd.to_path_buf(),
                    status,
                })
            })
            .collect();
        if agents != self.turn_agents {
            self.turn_agents = agents.clone();
            self.turns.agents_changed(agents, ferrite_core::clock::instant());
        }
    }

    /// `queue_as` to steer, waiting for the disk.
    #[cfg(any(test, feature = "test-support"))]
    pub fn queue(&mut self, thread: ThreadId, text: String) -> bool {
        let queued = self.saved(|_| (), |engine| {
            engine.queue_as(thread, text, None, FollowUp::Steer).then_some(()).ok_or(())
        });
        queued.is_ok()
    }

    /// Whether `thread` took a prompt the window sent under `id` already
    /// (`send_as`, `queue_as`).
    pub fn took_prompt(&self, thread: ThreadId, id: &str) -> bool {
        self.threads
            .get(&thread)
            .is_some_and(|state| state.took(id).is_some())
    }

    /// Hand a prompt to the provider's queue once the disk has it, under the
    /// window's id, as `send_as`. One the provider cannot take yet waits in
    /// `Queue::awaiting`. False leaves the caller's draft intact. A
    /// `FollowUp::Queue` prompt waits here for the running turn to end,
    /// whatever the provider does with its own queue.
    pub fn queue_as(&mut self, thread: ThreadId, text: String, id: Option<&str>, follow_up: FollowUp) -> bool {
        let id = id.filter(|id| ferrite_core::prompt_queue::is_prompt_id(id));
        if id.is_some_and(|id| self.took_already(thread, id).is_some()) {
            return true;
        }
        if self
            .threads
            .get(&thread)
            .is_some_and(|state| state.snooze.is_some())
        {
            if let Err(error) = self.snooze_thread(thread, None) {
                ferrite_core::log!("thread {thread}: could not wake: {error}");
            }
        }
        let Some(state) = self.threads.get_mut(&thread) else {
            return false;
        };
        state.prompt_history.reset();
        if let Some(refusal) = vanished_root_refusal(state) {
            state.apply(Input::Notice(refusal));
            return false;
        }
        if !self.start_or_say(thread, "queue failed") {
            return false;
        }
        let state = self.threads.get_mut(&thread).expect("checked");
        let waits = state.turn_ahead() || !state.native_queue.awaiting().is_empty();
        let until = match follow_up {
            FollowUp::Queue if waits => queue::Until::TurnEnds,
            _ => queue::Until::SessionTakes,
        };
        state.invalidate_suggestion();
        match state.hold(text, id, until) {
            Ok(id) => {
                self.owe_prompt(thread, id);
                true
            }
            Err(error) => {
                state.apply(Input::Notice(format!("the message could not be queued: {error}")));
                false
            }
        }
    }

    /// Hand `text` to the provider's queue under client id `id`. False
    /// where it cannot queue yet: nothing was sent, and the prompt waits
    /// (`Queue::awaiting`).
    fn enqueue(&mut self, thread: ThreadId, id: &str, text: &str) -> bool {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        state.native_queue.prepare(id, text);
        let result = state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Session is still starting; retry when ready",
                )
            })
            .and_then(|session| {
                session.set_suggestions_enabled(self.suggestions_enabled)?;
                session.enqueue(id, text)
            });
        if let Err(error) = result {
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::NotConnected
            ) {
                state.native_queue.refused(id);
                return false;
            }
            // A partial pipe write might have reached the provider, so
            // nothing resends it. It stays handed over: a pipe breaks when
            // its agent ends, and that settles whether it was read.
            ferrite_core::log!("thread {thread}: a queued prompt may not have reached its agent: {error}");
        }
        state.invalidate_suggestion();
        true
    }

    /// Each frame, what waits for `thread`'s Session goes to it once it can
    /// take it. Answers whether any prompt went out, or back to the
    /// Composer.
    fn serve_awaiting(&mut self, thread: ThreadId) -> bool {
        if self.start_for_awaiting(thread) {
            return true;
        }
        self.release_asks(thread);
        self.release_prompts(thread)
    }

    /// Prompts sent while a change was recorded for no Session start the
    /// next; if it cannot start they go back to the Composer, and the
    /// answer is that they did.
    fn start_for_awaiting(&mut self, thread: ThreadId) -> bool {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        if state.session.is_some()
            || state.replacement.is_some()
            || state.native_queue.awaiting().is_empty()
            || self.start_or_say(thread, "send failed")
        {
            return false;
        }
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        state.give_up_awaiting();
        self.settle_bootstrap(thread, Err(io::Error::other("its agent could not start")));
        true
    }

    /// Prompts that waited for `thread`'s Session go out once it can take
    /// them and the disk has them, oldest first: as a turn when none runs or
    /// waits, else into the provider's queue. One the provider cannot queue
    /// yet waits for the next frame, and everything behind it with it.
    /// Answers whether any went out.
    fn release_prompts(&mut self, thread: ThreadId) -> bool {
        let mut released = false;
        loop {
            let state = self.threads.get_mut(&thread).expect("checked by caller");
            if state.ready_session().is_none() {
                return released;
            }
            let to = state.addressee();
            let front = state.native_queue.awaiting().front().cloned();
            let Some(held) = front.filter(|held| state.native_queue.handed(&held.id, &to, &mut state.writer)) else {
                return released;
            };
            if state.turn_ahead() {
                if !self.enqueue(thread, &held.id, &held.text) {
                    return released;
                }
                let state = self.threads.get_mut(&thread).expect("checked");
                state.native_queue.let_go(&held.id);
                released = true;
                continue;
            }
            released = true;
            let sent = deliver(state, Said::Operator(held.clone()), self.suggestions_enabled);
            if self.bootstraps.contains_key(&thread) {
                self.settle_bootstrap(thread, sent.map(drop));
                return released;
            }
            if let Err(error) = sent {
                let state = self.threads.get_mut(&thread).expect("checked");
                state.native_queue.let_go(&held.id);
                let asked = self.asked.iter().position(|asked| asked.thread == thread && asked.id == held.id);
                match asked.map(|at| self.asked.remove(at)) {
                    // Whoever sent it has it still, and hears why.
                    Some(asked) => {
                        let refusal = format!("send failed: {error}");
                        state.apply(Input::Notice(refusal.clone()));
                        asked.taken.settle(Err(refusal));
                    }
                    None => {
                        state.undelivered(held, error);
                    }
                }
            }
        }
    }

    /// Empty-Composer Enter requests cancellation; retrieval arrives via the pump.
    pub fn unqueue(&mut self, thread: ThreadId) -> Option<String> {
        if let Some(state) = self.threads.get_mut(&thread) {
            if let Some(held) = state.native_queue.take_held(None) {
                return Some(held.text);
            }
        }
        self.cancel_queued(thread, None, true);
        None
    }

    /// Take back the queued prompt `target` names (`QueueItem::id`), else
    /// the latest.
    pub fn cancel_queued(&mut self, thread: ThreadId, target: Option<&str>, restore: bool) {
        let then = if restore {
            queue::Then::Restore { prepend: false }
        } else {
            queue::Then::Drop
        };
        self.cancel_queue(thread, target, then);
    }

    /// Up edits a queued prompt — `target`'s, else the latest — ahead of
    /// the current draft.
    pub fn edit_queued(&mut self, thread: ThreadId, target: Option<&str>) {
        self.cancel_queue(thread, target, queue::Then::Restore { prepend: true });
    }

    /// Send the queued prompt `target` names next, ahead of the rest.
    /// Ferrite still holding it, it moves to the front of what it holds,
    /// past the running turn's end if it waited for that.
    /// In the provider's queue: with no turn running, or with one running
    /// on a provider that steers (`Session::steers`), it is taken back and
    /// handed over again at once — joining the running turn without
    /// stopping it. Otherwise the turn is interrupted, Escape's "stop, and
    /// do what I queued now", as is a prompt already steering one.
    pub fn send_queued_now(&mut self, thread: ThreadId, target: &str) {
        let Some(state) = self.threads.get(&thread) else {
            return;
        };
        let delivery = state
            .queue_listing()
            .into_iter()
            .find(|item| item.id == target)
            .map(|item| item.delivery);
        let running = state.busy() || state.activity.view().main_operator_turn();
        let steers = state.steers();
        let waits = state.native_queue.after_turn().iter().any(|held| held.id == target);
        match delivery {
            Some(Delivery::Holding) => self.cancel_queue(thread, Some(target), queue::Then::Resend),
            // Folding into the running turn, handed over again, it still
            // joins that turn: never an interrupt.
            Some(Delivery::Folding) => self.cancel_queue(thread, Some(target), queue::Then::Resend),
            Some(Delivery::Queued) if !running || steers => {
                self.cancel_queue(thread, Some(target), queue::Then::Resend);
            }
            Some(Delivery::Queued) if waits => {
                self.cancel_queue(thread, Some(target), queue::Then::Resend);
                self.interrupt(thread);
            }
            Some(Delivery::Queued | Delivery::Steering) if running => self.interrupt(thread),
            _ => {}
        }
    }

    fn cancel_queue(&mut self, thread: ThreadId, target: Option<&str>, then: queue::Then) {
        let Some(state) = self.threads.get_mut(&thread) else {
            return;
        };
        state.prompt_history.reset();
        // Input still waiting for the turn's end or the Session never
        // reached the provider and can be taken back locally.
        if let Some(held) = state.native_queue.take_held(target) {
            match then {
                queue::Then::Drop => {}
                queue::Then::Restore { prepend } => state.native_queue.give_back_held(held, prepend),
                // The first of what it holds goes first.
                queue::Then::Resend => state.native_queue.await_session_first(held),
            }
            return;
        }
        if state.unread.is_none() && state.native_queue.items.is_empty() {
            // Its provider sends it itself once it runs, if it has it still.
            if then == queue::Then::Resend {
                self.start_or_say(thread, "send failed");
                return;
            }
            let prepend = match then {
                queue::Then::Restore { prepend } => Some(prepend),
                _ => None,
            };
            if state.native_queue.take_unsettled(target, prepend) {
                return;
            }
        }
        let Some(id) = state.native_queue.cancellation(target, then) else {
            return;
        };
        let result = state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
            .ok_or_else(|| io::Error::other("no live Session to cancel queued input"))
            .and_then(|session| session.cancel_queued(&id));
        if let Err(error) = result {
            state.native_queue.cancel_failed();
            state.apply(Input::Notice(format!(
                "native cancellation failed: {error}"
            )));
        }
    }

    pub fn take_retrieved_prompt(&mut self, thread: ThreadId) -> Option<(String, bool)> {
        let state = self.threads.get_mut(&thread)?;
        let back = state.native_queue.take_recovered()?;
        if let Some(notice) = back.notice {
            state.apply(Input::Notice(notice));
        }
        Some((back.text, back.prepend))
    }

    pub fn recall_prompt(
        &mut self,
        thread: ThreadId,
        direction: HistoryDirection,
        current_draft: &str,
    ) -> Option<String> {
        self.threads
            .get_mut(&thread)?
            .prompt_history
            .recall(direction, current_draft)
    }

    /// Take the pending Decision, if `id` is really what this Thread is
    /// waiting on. False means the answer is stale — the request was already
    /// answered, or the turn ended under it — and must not reach the provider,
    /// which would either ignore it or, worse, apply it to the next request.
    pub fn answer(&mut self, thread: ThreadId, id: &str) -> bool {
        let Some(state) = self.threads.get_mut(&thread) else {
            return false;
        };
        let Some(handle) = state
            .activity
            .view()
            .decisions()
            .iter()
            .find(|pending| pending.decision.id == id)
            .map(|pending| pending.handle.clone())
        else {
            return false;
        };
        state.activity.apply(ActivityInput::Observe {
            generation: state.generation,
            event: ActivityEvent::DecisionCancelled {
                id: handle.request_id,
            },
            at: ferrite_core::clock::instant(),
        });
        state.writer.flush();
        true
    }

    /// Fold in whatever predictions finished since the last frame.
    ///
    /// A reply is dropped unless it still names a live Thread at the
    /// generation it was asked for: a park, revive or provider switch since
    /// the ask means it is answering a conversation that is gone.
    fn poll_suggestions(&mut self) -> Vec<ThreadId> {
        let mut landed = Vec::new();
        while let Ok(reply) = self.suggestions.1.try_recv() {
            if !self.suggestions_enabled {
                continue;
            }
            let Some(thread) = self.threads.get_mut(&reply.thread) else {
                continue;
            };
            if thread.generation != reply.generation
                || thread.suggestion_revision != reply.revision
                || thread.native_queue.pending()
            {
                continue;
            }
            thread.suggestion = Some(reply.text);
            landed.push(reply.thread);
        }
        landed
    }

    /// Ask for the follow-up to this Thread's just-finished response.
    ///
    /// Called exactly once per finished turn. The old prediction is dropped
    /// first: it described the previous response, and showing it beside a new
    /// one would be worse than the generic line the Thread falls back to for
    /// the seconds the ask takes.
    fn request_suggestion(&mut self, id: ThreadId) {
        let Some(thread) = self.threads.get_mut(&id) else {
            return;
        };
        if thread.provider == Provider::Claude {
            return;
        }
        thread.invalidate_suggestion();
        if !self.suggestions_enabled || thread.native_queue.pending() {
            return;
        }
        let Some(context) = crate::suggest::context(thread.transcript()) else {
            return;
        };
        let request = crate::suggest::Request {
            thread: id,
            generation: thread.generation,
            revision: thread.suggestion_revision,
            provider: thread.provider,
            context,
        };
        self.spawner.suggest(request, self.suggestions.0.clone());
    }

    /// Land a prediction as if the predictor had just answered, stamped with
    /// the Thread's current generation.
    ///
    /// The renderer's seam for anything that produces a follow-up without
    /// going through a provider run — today, the tests that cover the
    /// Composer's accept key end to end.
    pub fn deliver_suggestion(&self, thread: ThreadId, text: String) {
        let Some(state) = self.threads.get(&thread) else {
            return;
        };
        let _ = self.suggestions.0.send(Suggestion {
            thread,
            generation: state.generation,
            revision: state.suggestion_revision,
            text,
        });
    }

    /// Enable or disable predicted Composer follow-ups. Disabling is
    /// immediate: visible predictions are cleared and late replies are
    /// discarded by `poll_suggestions`.
    pub fn set_suggestions_enabled(&mut self, enabled: bool) {
        self.suggestions_enabled = enabled;
        for thread in self.threads.values_mut() {
            if !enabled {
                thread.invalidate_suggestion();
            }
            if let Some(session) = thread
                .session
                .as_mut()
                .and_then(SessionLifecycle::session_mut)
            {
                let _ = session.set_suggestions_enabled(enabled);
            }
        }
    }

    fn poll_model_discovery(&mut self) {
        loop {
            let Some(receiver) = &self.model_discovery else {
                return;
            };
            match receiver.try_recv() {
                Ok((provider, models)) => {
                    self.models_changed |= self.model_cache.remember(provider, &models);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.model_discovery = None;
                    return;
                }
            }
        }
    }

    /// A provider menu changed, including before there is a Pane Session
    /// to repaint. The view also refreshes any already-open model picker.
    pub fn take_models_changed(&mut self) -> bool {
        std::mem::take(&mut self.models_changed)
    }

    /// Ask the provider menus again, as at startup — after a CLI upgrade,
    /// whose new release may announce models the old one did not.
    pub fn rediscover_models(&mut self) {
        self.model_discovery = self.spawner.discover_models();
    }

    /// How many Threads on `provider` hold a Session, running, starting or
    /// being replaced. A CLI upgrade waits for none, so it never swaps a
    /// binary out from under a live Session (Windows refuses to, mid-run).
    pub fn live_sessions(&self, provider: Provider) -> usize {
        self.threads
            .values()
            .filter(|state| {
                state.provider == provider
                    && (state.session.is_some() || state.replacement.is_some())
            })
            .count()
    }

    /// The last usable provider announcement, including one saved in an
    /// earlier launch. Fresh discovery or Session announcements replace it.
    pub fn announced_models(&self, provider: Provider) -> Vec<ModelInfo> {
        self.model_cache.get(provider).to_vec()
    }

    /// The subscription windows in force for one account of `provider` —
    /// the live Session's latest report, else the one a previous Session
    /// or launch left behind, and unknown once a remembered window has
    /// rolled over. Every Thread on the account reads the same meter.
    pub fn account_limits(
        &self,
        provider: Provider,
        account: &Account,
    ) -> ferrite_core::RateLimits {
        self.limit_cache.get(provider, account)
    }

    /// What the settings say of the Engine: whether completed turns
    /// predict a follow-up, whether first prompts title their Threads, and
    /// the use, in percent, at which a rising window warns the operator
    /// (none turns the warnings off).
    pub fn apply_settings(&mut self, settings: &ferrite_core::settings::Settings) {
        self.set_suggestions_enabled(settings.placeholder_suggestions);
        self.titles.on = settings.auto_title;
        self.allowance_thresholds = settings.allowance_warnings.clone();
    }

    /// Request workspace commands without creating a Thread or Session.
    pub fn discover_commands(
        &mut self,
        provider: Provider,
        cwd: &std::path::Path,
    ) -> Option<ferrite_core::Discovery> {
        self.spawner.discover_commands(provider, cwd)
    }

    /// What windows and the Factory are sent of the provider's models:
    /// what its agents announced, and for Claude each Endpoint's rows
    /// after the announced-or-fallback ones. With no Endpoint rows, what
    /// was announced alone, nothing until then: a window applies the
    /// fallback itself, and a Factory check leaves an unlisted provider
    /// unchecked. Endpoint rows never stand in for the fallback, so a
    /// window from before them still lists Claude's own models.
    pub fn listed_models(&self, provider: Provider) -> Vec<ModelInfo> {
        let announced = self.announced_models(provider);
        let served: Vec<ModelInfo> = match provider {
            Provider::Claude => self
                .endpoints
                .iter()
                .flat_map(|(name, models)| ferrite_core::endpoint::rows(name, models))
                .collect(),
            _ => Vec::new(),
        };
        if served.is_empty() {
            return announced;
        }
        let mut rows = ferrite_core::models::catalog(provider, &announced);
        rows.extend(served);
        rows
    }

    /// The provider's listed rows, the fallback catalog standing in for
    /// what no agent announced: what agents and the titler read.
    pub fn model_catalog(&self, provider: Provider) -> Vec<ModelInfo> {
        ferrite_core::models::catalog(provider, &self.listed_models(provider))
    }

    /// Change an idle Thread's model through its live native Session control.
    /// Unsupported controls fall back to resuming the same conversation;
    /// provider refusals preserve the current Session and durable choice.
    /// A provider that answers later holds the change pending
    /// (`settle_tuning`): nothing moves until it accepts.
    pub fn set_model(
        &mut self,
        thread: ThreadId,
        model: Option<String>,
    ) -> Result<(), ProvisionError> {
        self.past_unseen_start(thread, |engine| engine.change_model(thread, model))
    }

    fn change_model(
        &mut self,
        thread: ThreadId,
        model: Option<String>,
    ) -> Result<(), ProvisionError> {
        if let Some(provider) = self.crossing(thread, model.as_deref())? {
            return self.change_provider(thread, ProviderChoice { provider, model });
        }
        let effort = self.tuning(thread)?.1;
        if model.as_deref().is_some_and(Served::written) {
            // A Session on a server was started on its model, its aliases
            // and its place there: one at rest ends, and the next turn
            // resumes the conversation on the new model, asked of the
            // server first.
            if let Some(state) = self.threads.get_mut(&thread) {
                state.tunable()?;
                if state.session.is_some() {
                    if state.at_work() {
                        return Err(ProvisionError::Busy);
                    }
                    ferrite_core::log!("thread {thread}: session ended: its served model changed");
                    state.end_session();
                }
            }
            return self.retune(thread, model, effort);
        }
        let Some(state) = self.threads.get_mut(&thread) else {
            return self
                .amend(thread, move |facts| {
                    facts.model = model;
                    facts.effort = effort;
                })
                .map_err(|error| ProvisionError::Store(error.into()));
        };
        state.tunable()?;
        if state.model == model && model.is_some() {
            return Ok(());
        }
        let told = session_model(state.provider, model.as_deref())?;
        let native = state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
            .map(|session| session.set_model(told));
        match native {
            Some(Ok(ack)) => self.await_tuning(thread, Tune::Model(model), ack),
            Some(Err(error)) if error.kind() != io::ErrorKind::Unsupported => {
                Err(ProvisionError::Tune(error))
            }
            None | Some(Err(_)) => self.retune(thread, model, effort),
        }
    }

    /// Change the next turn's effort on the existing Session. A turn or
    /// Session startup/replacement must finish first; refusal preserves its
    /// submitted choices and prompts. No Session is replaced by this action.
    /// `None` is the operator's default for the provider.
    pub fn set_effort(
        &mut self,
        thread: ThreadId,
        effort: Option<String>,
    ) -> Result<(), ProvisionError> {
        self.past_unseen_start(thread, |engine| engine.change_effort(thread, effort))
    }

    fn change_effort(
        &mut self,
        thread: ThreadId,
        effort: Option<String>,
    ) -> Result<(), ProvisionError> {
        let Some(state) = self.threads.get_mut(&thread) else {
            return self
                .amend(thread, move |facts| facts.effort = effort)
                .map_err(|error| ProvisionError::Store(error.into()));
        };
        state.tunable()?;
        if state.effort == effort && effort.is_some() {
            return Ok(());
        }
        match state
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
        {
            Some(session) => {
                let wanted = effort
                    .clone()
                    .or_else(|| self.spawner.default_effort(state.provider));
                let ack = session
                    .set_effort(wanted.as_deref())
                    .map_err(ProvisionError::Tune)?;
                self.await_tuning(thread, Tune::Effort(effort), ack)
            }
            None => self.commit_tuning(thread, Tune::Effort(effort)),
        }
    }

    /// Commit `change` once the provider accepts it: now, when it already
    /// has, else on the pump that finds its answer.
    fn await_tuning(
        &mut self,
        thread: ThreadId,
        change: Tune,
        ack: SettingAck,
    ) -> Result<(), ProvisionError> {
        match ack.try_recv() {
            Ok(answer) => {
                answer.map_err(ProvisionError::Tune)?;
                self.commit_tuning(thread, change)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                let state = self.threads.get_mut(&thread).expect("checked by caller");
                state.tuning = Some(Tuning {
                    change,
                    ack,
                    asked: ferrite_core::clock::instant(),
                });
                Ok(())
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(ProvisionError::Tune(
                io::Error::other(format!("{} change was not acknowledged", change.noun())),
            )),
        }
    }

    /// The provider took `change`: the Thread's choice and header follow,
    /// and the transcript says so. A header that cannot be written puts
    /// the Session back as it was.
    fn commit_tuning(&mut self, thread: ThreadId, change: Tune) -> Result<(), ProvisionError> {
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let (model, effort) = match &change {
            Tune::Model(model) => (model.clone(), state.effort.clone()),
            // Re-selecting Default reapplies the latest Settings even when
            // the durable choice was already None; the header stays.
            Tune::Effort(effort) if *effort == state.effort => return Ok(()),
            Tune::Effort(effort) => (state.model.clone(), effort.clone()),
        };
        let tuned = (model.clone(), effort.clone());
        let amended = self.amend(thread, move |facts| (facts.model, facts.effort) = tuned);
        if let Err(error) = amended {
            self.tell_tuning(thread);
            return Err(ProvisionError::Store(error.into()));
        }
        let state = self.threads.get_mut(&thread).expect("checked by caller");
        let notice = match change {
            Tune::Model(_) => format!(
                "model changed to {}",
                ferrite_core::models::label(
                    model.as_deref().unwrap_or("default"),
                    state.announced.models()
                )
            ),
            Tune::Effort(_) => ferrite_core::models::effort_notice(effort.as_deref()),
        };
        state.apply(Input::Notice(notice));
        state.model = model;
        state.effort = effort;
        Ok(())
    }

    /// Settle the setting changes their providers have answered, or have
    /// left unanswered too long: committed, or refused in the transcript.
    fn settle_tuning(&mut self) -> Vec<PaneUpdate> {
        let waiting: Vec<ThreadId> = self
            .threads
            .iter()
            .filter(|(_, state)| state.tuning.is_some())
            .map(|(id, _)| *id)
            .collect();
        let mut settled = Vec::new();
        for id in waiting {
            let state = self.threads.get_mut(&id).expect("listed above");
            let tuning = state.tuning.as_ref().expect("listed above");
            let answer = match tuning.ack.try_recv() {
                Ok(answer) => answer,
                Err(std::sync::mpsc::TryRecvError::Empty)
                    if ferrite_core::clock::instant().duration_since(tuning.asked) < TUNE_TIMEOUT =>
                {
                    continue;
                }
                Err(_) => Err(io::Error::other(format!(
                    "{} change was not acknowledged",
                    tuning.change.noun()
                ))),
            };
            let change = state.tuning.take().expect("listed above").change;
            let noun = change.noun();
            let result = answer
                .map_err(ProvisionError::Tune)
                .and_then(|()| self.commit_tuning(id, change));
            let state = self.threads.get_mut(&id).expect("listed above");
            if let Err(error) = result {
                state.apply(Input::Notice(format!("{noun} unchanged: {error}")));
            }
            let mut update = PaneUpdate::new(id);
            update.activity_changed = true;
            settled.push(update);
        }
        settled
    }

    /// Make `change` to `thread` as if the agent it started unseen (ADR
    /// 0032), and nothing yet waits on, had not started: a change is
    /// recorded for the next agent rather than refused while one starts.
    /// The next starts at once if the operator is still writing.
    fn past_unseen_start(
        &mut self,
        thread: ThreadId,
        change: impl FnOnce(&mut Self) -> Result<(), ProvisionError>,
    ) -> Result<(), ProvisionError> {
        if self.restarting && self.threads.contains_key(&thread) {
            return Err(ProvisionError::Restarting);
        }
        let dropped = self
            .threads
            .get_mut(&thread)
            .is_some_and(Thread::drop_unseen_start);
        let changed = change(self);
        if dropped && self.composing(thread) {
            self.wake(thread);
        }
        changed
    }

    /// The Provider of `thread` when `model` is served by another backend
    /// than its model now: an Endpoint where it has none, none where it has
    /// one, or another Endpoint. Such a change is a Provider change's: no
    /// conversation is replayed to another backend, whose context window
    /// differs and which cannot read another's thinking.
    fn crossing(&self, thread: ThreadId, model: Option<&str>) -> Result<Option<Provider>, ProvisionError> {
        let (provider, standing) = match self.threads.get(&thread) {
            Some(state) => (state.provider, state.model.clone()),
            None => {
                let meta = self.store.facts(thread).map_err(ProvisionError::Store)?;
                (meta.provider, meta.model)
            }
        };
        let endpoint = |model| Served::of(provider, model).map(|served| served.map(|served| served.endpoint));
        let to = endpoint(model).map_err(|words| ProvisionError::Tune(io::Error::other(words)))?;
        Ok((endpoint(standing.as_deref()).ok().flatten() != to).then_some(provider))
    }

    /// A Thread's current model and effort, live or off the header.
    fn tuning(&self, thread: ThreadId) -> Result<(Option<String>, Option<String>), ProvisionError> {
        match self.threads.get(&thread) {
            Some(state) => Ok((state.model.clone(), state.effort.clone())),
            None => {
                let meta = self.store.facts(thread).map_err(ProvisionError::Store)?;
                Ok((meta.model, meta.effort))
            }
        }
    }

    /// Model changes: the header always; pre-lock the
    /// eager respawn; post-lock a respawn resuming the same conversation,
    /// refused mid-turn (`Busy`) and when the Session never named itself
    /// (`Locked` — nothing to resume). With no agent running, no respawn:
    /// the next start takes the change. The transcript says what changed.
    fn retune(
        &mut self,
        thread: ThreadId,
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<(), ProvisionError> {
        let Some(state) = self.threads.get(&thread) else {
            return self
                .amend(thread, move |facts| {
                    facts.model = model;
                    facts.effort = effort;
                })
                .map_err(|error| ProvisionError::Store(error.into()));
        };
        if state.model == model && state.effort == effort {
            return self.keep_session(thread);
        }
        if !state.first_prompt_sent {
            let provider = state.provider;
            return self.provision(thread, provider, model, effort);
        }
        let provider = state.provider;
        self.replace_session(thread, provider, model, effort, ReplacementKind::Retune)
    }
}

/// `model` as a Session is told it (`endpoint::to_session`): a served
/// model's id on its server. One written wrong never reaches a Session.
fn session_model(provider: Provider, model: Option<&str>) -> Result<Option<&str>, ProvisionError> {
    model
        .map(|model| ferrite_core::endpoint::to_session(provider, model))
        .transpose()
        .map_err(|words| ProvisionError::Tune(io::Error::other(words)))
}

impl Engine {
    /// Every Notice, and each Thread's deferral behind it — read-only.
    pub fn notifications(&self) -> &Notifications {
        &self.notifications
    }

    /// How long Main may sit idle after its last child settles before a
    /// deferred finish is called: a provider that never resumes Main on
    /// its own is given this much to prove it. Tests set it to zero.
    pub fn set_notification_grace(&mut self, grace: Duration) {
        self.notifications = Notifications::with_grace(grace);
    }

    /// The operator opened a Notice: it is read. Its Thread, or None when
    /// it is gone; landing on it is the window's (`Cockpit::open_notice`).
    pub fn open_notice(&mut self, id: NoticeId) -> Option<ThreadId> {
        self.notifications.open(id)
    }

    pub fn dismiss_notice(&mut self, id: NoticeId) -> bool {
        self.notifications.dismiss(id)
    }

    /// Open one live Decision attention record, and show the Subject that
    /// asked. Its handle remains resolved through Activity, so opening it
    /// cannot complete a turn or release a queued prompt.
    pub fn open_decision_notice(&mut self, id: &DecisionNoticeId) -> Option<ThreadId> {
        let subject = self
            .notifications
            .decision(id)?
            .subject
            .clone()
            .unwrap_or(Subject::Main);
        let thread = self.notifications.open_decision(id)?;
        self.set_visible_subject(thread, subject);
        Some(thread)
    }

    pub fn dismiss_decision_notice(&mut self, id: &DecisionNoticeId) -> bool {
        self.notifications.dismiss_decision(id)
    }

    pub fn clear_notices(&mut self) {
        self.notifications.clear();
    }

    /// The bell's `mark all read`: every Notice and live request read,
    /// none removed (`Notifications::mark_all_read`).
    pub fn mark_notices_read(&mut self) {
        self.notifications.mark_all_read();
    }

    /// `Notifications::mark_unread`.
    pub fn mark_unread(&mut self, thread: ThreadId) -> bool {
        self.notifications.mark_unread(thread)
    }

    /// Fixtures only (the parity scenes): date a Thread's notification
    /// records (`Notifications::fixture_backdate`).
    pub fn fixture_backdate_notices(&mut self, thread: ThreadId, at: std::time::SystemTime) {
        self.notifications.fixture_backdate(thread, at);
    }

    /// Fixtures only: `thread` was delegated from `from` (ADR 0047), as
    /// its open would have said. Its next digest says so at once.
    pub fn fixture_delegated_from(&mut self, thread: ThreadId, from: ferrite_core::DelegatedFrom) {
        let Some(state) = self.threads.get_mut(&thread) else {
            return;
        };
        state.delegated_from = Some(from);
        if let Some(published) = self.published.get_mut(&thread) {
            published.digest = None;
        }
        self.hold(thread);
    }

    /// Fixtures only (the mockups): `thread`'s log was last written at
    /// `at`, as its digest says from the next pump (`Digest::written_ms`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_written(&mut self, thread: ThreadId, at: std::time::SystemTime) {
        if let Some(state) = self.threads.get(&thread) {
            state.writer.fixture_written(at);
        }
        if let Some(published) = self.published.get_mut(&thread) {
            published.digest = None;
        }
        self.hold(thread);
    }

    /// Fixtures only (the parity scenes): a Notice for `thread`, born now
    /// (`Notifications::fixture_push`).
    pub fn fixture_notice(&mut self, thread: ThreadId, outcome: ferrite_core::TurnOutcome) {
        self.notifications.fixture_push(thread, outcome);
    }

    /// A focused window shows these Threads: each one's Notices are read,
    /// and so are the live Decisions of the Subject its Pane shows. True
    /// when anything was read.
    pub fn acknowledge_seen(&mut self, shown: &[ThreadId]) -> bool {
        let mut read = false;
        for &thread in shown {
            let subject = self
                .visible_subjects
                .get(&thread)
                .map(|subject| {
                    self.threads
                        .get(&thread)
                        .map(|state| state.activity.view().canonical_subject(subject))
                        .unwrap_or(Subject::Main)
                })
                .filter(|subject| {
                    self.threads
                        .get(&thread)
                        .is_some_and(|state| state.activity.view().subject(subject).is_some())
                })
                .unwrap_or(Subject::Main);
            if subject == Subject::Main {
                self.visible_subjects.remove(&thread);
            }
            read |= self.notifications.acknowledge_subject(thread, &subject);
        }
        read
    }

    /// Whether every Thread is at rest and nothing waits to be sent: what
    /// the Server may stop or restart at without cutting an agent off.
    pub fn idle(&self) -> bool {
        self.bootstraps.is_empty()
            && self.openings.is_empty()
            && self.threads.values().all(Thread::at_rest)
    }

    /// Whether any agent works with nobody needed.
    pub fn agents_at_work(&self) -> bool {
        !self.bootstraps.is_empty() || self.threads.values().any(Thread::at_work_unattended)
    }

    /// An open Thread's Attention, as the Server knows it (ADR 0015): a
    /// Decision waiting, any work running or in the provider's queue, an
    /// unseen Notice, else idle. A prompt not yet answered counts as work —
    /// sent before the provider streams a byte, the provider's queued one,
    /// or one Ferrite holds for its Session or the disk: until it runs, the
    /// agent is not at rest.
    pub fn attention(&self, thread: ThreadId) -> Option<ferrite_core::Attention> {
        use ferrite_core::Attention;
        let view = self.thread(thread)?;
        Some(if view.pending().is_some() {
            Attention::Blocked
        } else if view.working()
            || view.activity().main_operator_turn()
            || view.queue_pending()
            || view.background_work()
            || view.state.delegates.holding()
            || self.holds_prompt(thread)
        {
            Attention::Working
        } else if self.notifications.attention(thread) {
            Attention::Done
        } else {
            Attention::Idle
        })
    }

    /// Everything a window draws before any transcript (ADR 0025).
    pub fn snapshot(&mut self) -> protocol::Snapshot {
        self.publish();
        protocol::Snapshot {
            boot_id: self.boot_id.clone(),
            revision: self.revision,
            threads: self
                .threads
                .iter()
                .map(|(&id, _)| self.thread_state(id))
                .collect(),
            roster: SharedRoster {
                open: self.open.clone(),
                parked: self.parked().unwrap_or_default(),
            },
            decisions: self.pending_decisions(),
            groups: None,
            registry: self.published_shared.registry.clone(),
            notices: self.published_shared.notices.clone(),
            providers: self.published_shared.providers.clone(),
            parked: self.published_shared.parked.clone(),
            digests: Some(
                self.threads
                    .keys()
                    .filter_map(|&thread| {
                        let digest = self.published.get(&thread)?.digest.clone()?;
                        Some(protocol::ThreadDigest { thread, digest })
                    })
                    .collect(),
            ),
            factory: None,
        }
    }

    /// Every open Thread's pending Decisions.
    pub fn pending_decisions(&self) -> Vec<protocol::PendingEntry> {
        self.decisions_where(|_| true)
    }

    /// The pending Decisions still waiting for an answer: one whose answer
    /// is being submitted (an async question's) is answered already.
    pub fn unanswered_decisions(&self) -> Vec<protocol::PendingEntry> {
        self.decisions_where(|pending| !pending.submitting)
    }

    fn decisions_where(
        &self,
        wanted: impl Fn(&PendingDecision) -> bool + Copy,
    ) -> Vec<protocol::PendingEntry> {
        self.threads
            .iter()
            .flat_map(|(&thread, state)| {
                state
                    .activity
                    .view()
                    .decisions()
                    .iter()
                    .filter(move |pending| wanted(pending))
                    .map(move |pending| protocol::PendingEntry {
                        thread,
                        subject: pending.subject.as_ref().map(Into::into),
                        handle: (&pending.handle).into(),
                        decision: (&pending.decision).into(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// A Thread's state as last published, whole, for a window that has
    /// just started watching it.
    pub fn published_thread(&self, id: ThreadId) -> Option<ServerMessage> {
        Some(ServerMessage::Thread {
            revision: self.revision,
            state: self.published.get(&id)?.state.clone()?,
        })
    }

    fn thread_state(&self, id: ThreadId) -> protocol::ThreadState {
        let mut state = self.threads[&id].wire_state(id);
        state.for_draft = self.starting_for_draft(id);
        state
    }

    /// What a window shows of each provider.
    fn provider_states(&self) -> Vec<protocol::ProviderState> {
        Provider::ALL.into_iter()
            .map(|provider| protocol::ProviderState {
                provider,
                live_sessions: self.live_sessions(provider),
                models: self.listed_models(provider),
                limits: Some(self.account_limits(provider, &Account::Cli)),
                accounts: self.account_states(provider),
            })
            .collect()
    }

    /// A Thread's history for a watcher that has none of it: its log as a
    /// reopen would replay it, read later off the pump thread up to a
    /// checkpoint taken now, then the live state the log never holds —
    /// the Session's connection, pending Decisions, MCP state, limits.
    /// Everything published so far is in it; inputs continue after `seq`.
    pub fn history(&mut self, thread: ThreadId) -> Option<History> {
        use protocol::{Live, WireInput};
        // Its watcher holds it from here, before the Server next says so.
        if let Some(watched) = &mut self.watched {
            watched.insert(thread);
        }
        self.hold(thread);
        self.publish();
        let state = self.threads.get_mut(&thread)?;
        let log = self.store.log_at(thread, &mut state.writer);
        let state = &self.threads[&thread];
        let view = state.activity.view();
        let transcript = view.main().transcript();
        let mut live = vec![WireInput::Live(Live::Connect {
            generation: state.generation,
        })];
        live.extend(view.decisions().iter().map(|pending| {
            WireInput::Live(match &pending.subject {
                Some(Subject::Main) => Live::DecisionRequested {
                    decision: (&pending.decision).into(),
                },
                subject => Live::Decision {
                    subject: subject.as_ref().map(Into::into),
                    decision: (&pending.decision).into(),
                },
            })
        }));
        live.push(WireInput::Live(Live::McpServers {
            servers: transcript.mcp_servers().iter().map(Into::into).collect(),
        }));
        live.push(WireInput::Live(Live::RateLimits {
            limits: transcript.rate_limits().clone(),
        }));
        if let Some(name) = transcript.plan() {
            live.push(WireInput::Live(Live::AccountPlan { name: name.into() }));
        }
        // What runs now: the log never says, and the `Connect` above
        // retires what it read.
        live.extend(view.now(ferrite_core::clock::instant()).iter().filter_map(|input| {
            match protocol::outgoing(input, None) {
                protocol::Outgoing::Input(input) => Some(input),
                _ => None,
            }
        }));
        Some(History {
            thread,
            log,
            live,
            seq: self
                .published
                .get(&thread)
                .map_or(0, |published| published.seq),
        })
    }

    /// When this Engine started: the zero of the `at_ms` it publishes.
    pub fn boot(&self) -> Instant {
        self.boot
    }

    /// This boot's identity: a resume names it, and the API's Attention
    /// counts are of it. A Server that restarted has another, so no client
    /// resumes into a stream that is not there, nor reads a count as one
    /// it has seen.
    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// How many Thread states have been built to publish: one per Thread
    /// that may have changed, never one per Thread open.
    #[cfg(any(test, feature = "test-support"))]
    pub fn states_built(&self) -> usize {
        self.states_built
    }

    /// How many bytes of Thread logs this Engine has read.
    #[cfg(any(test, feature = "test-support"))]
    pub fn log_bytes_read(&self) -> u64 {
        self.store.bytes_read()
    }

    /// The open Threads, in the order they opened.
    pub fn open_threads(&self) -> &[ThreadId] {
        &self.open
    }

    /// Everything the Engine has to tell its clients since it was last
    /// asked, in order (ADR 0025): each open Thread's applied inputs, its
    /// state when that changed, and the open Threads when they changed.
    pub fn take_messages(&mut self) -> Vec<ServerMessage> {
        self.publish();
        let asked = self.asked_focus.drain(..);
        self.outbox
            .extend(asked.map(|(thread, fork_of)| ServerMessage::Focus { thread, fork_of }));
        std::mem::take(&mut self.outbox)
    }

    /// Ask every window to show `thread`, once they have heard of it.
    pub fn ask_focus(&mut self, thread: ThreadId, fork_of: Option<ThreadId>) {
        self.asked_focus.push((thread, fork_of));
    }

    fn publish(&mut self) {
        self.count_attention();
        self.forget_closed_composing();
        let now = protocol::ms_since(ferrite_core::clock::instant(), self.boot);
        for (&id, thread) in self.threads.walk_mut() {
            let published = self.published.entry(id).or_default();
            // What its Activity applied may change what it is doing.
            thread.state_changed |= thread.activity.reset || !thread.activity.applied.is_empty();
            if std::mem::take(&mut thread.activity.reset) {
                // The reset takes a `seq` of its own, so a client that saw
                // it is told apart from one that did not.
                published.seq += 1;
                self.outbox.push(ServerMessage::History {
                    thread: id,
                    after: 0,
                    inputs: Vec::new(),
                });
                self.outbox.push(ServerMessage::HistoryEnd {
                    thread: id,
                    seq: published.seq,
                    live: Vec::new(),
                });
            }
            let applied = std::mem::take(&mut thread.activity.applied);
            published.digest_owed |= !applied.is_empty();
            // Taken, not drained: a revive's replay grows the journal to its
            // whole history, and a drained Vec keeps that capacity for good.
            for input in applied {
                let at_ms = match &input {
                    ActivityInput::Main { at, .. }
                    | ActivityInput::Observe { at, .. }
                    | ActivityInput::Answered { at, .. } => protocol::ms_since(*at, self.boot),
                    _ => now,
                };
                match protocol::outgoing(&input, None) {
                    Outgoing::Input(input) => {
                        published.seq += 1;
                        self.outbox.push(ServerMessage::Input {
                            thread: id,
                            seq: published.seq,
                            at_ms,
                            input,
                        });
                    }
                    Outgoing::ToolDraft {
                        id: tool,
                        name,
                        input,
                    } => self.outbox.push(ServerMessage::ToolDraft {
                        thread: id,
                        id: tool,
                        name,
                        input,
                    }),
                    Outgoing::Local => {}
                }
            }
        }
        self.title_first_prompts();
        self.wake_snoozed();
        self.publish_digests();
        self.let_go_unused();
        #[cfg(debug_assertions)]
        self.check_told();
        let states: Vec<_> = self
            .threads
            .take_changed()
            .into_iter()
            .map(|id| self.thread_state(id))
            .collect();
        #[cfg(any(test, feature = "test-support"))]
        {
            self.states_built += states.len();
        }
        for state in states {
            let published = self.published.entry(state.thread).or_default();
            if published.state.as_ref() != Some(&state) {
                self.revision += 1;
                published.state = Some(state.clone());
                self.outbox.push(ServerMessage::Thread {
                    revision: self.revision,
                    state,
                });
            }
        }
        if self.open != self.published_open {
            // A Thread that closed keeps counting where it left off, so no
            // `seq` of its earlier life names one of a later life.
            for (id, published) in &mut self.published {
                if !self.threads.contains_key(id) {
                    published.state = None;
                    published.digest = None;
                    published.digest_at = None;
                }
            }
            self.published_open = self.open.clone();
            self.parked_listing.moved();
            self.revision += 1;
            self.outbox.push(ServerMessage::Roster {
                revision: self.revision,
                roster: SharedRoster {
                    open: self.open.clone(),
                    parked: self.parked().unwrap_or_default(),
                },
            });
        }
        let shared = &mut self.published_shared;
        if let Some(registry) = changed(&mut shared.registry, self.registry.to_wire()) {
            self.revision += 1;
            self.outbox.push(ServerMessage::Registry {
                revision: self.revision,
                registry,
            });
        }
        if let Some(notices) = changed(&mut shared.notices, self.notifications.to_wire()) {
            self.revision += 1;
            self.outbox.push(ServerMessage::Notices {
                revision: self.revision,
                notices,
            });
        }
        for warning in self.allowance_warnings.drain(..) {
            let (window, other) = protocol::WireLimitWindow::of(&warning.window);
            self.outbox.push(ServerMessage::AllowanceWarning {
                provider: warning.provider,
                account: (&warning.account).into(),
                name: warning.name,
                window,
                other,
                threshold: warning.threshold,
                used_fraction: warning.used_fraction,
            });
        }
        let providers = self.provider_states();
        if let Some(providers) = changed(&mut self.published_shared.providers, providers) {
            self.revision += 1;
            self.outbox.push(ServerMessage::Providers {
                revision: self.revision,
                providers,
            });
        }
        self.publish_parked();
    }

    /// Every Thread not marked changed is as its windows were last told:
    /// a change made without saying so (`Threads`) would never reach them.
    #[cfg(debug_assertions)]
    fn check_told(&self) {
        for (&id, thread) in self.threads.iter() {
            if thread.state_changed {
                continue;
            }
            let told = self.published.get(&id).and_then(|told| told.state.as_ref());
            debug_assert_eq!(
                told,
                Some(&self.thread_state(id)),
                "thread {id} changed without saying so"
            );
        }
    }

    /// Let go of the Activity of each Thread with no Session that no window
    /// watches, once at rest and its digest says so: that is all anyone
    /// reads of it until it is used (`hold`). Only while a Server says what
    /// its windows watch (`set_watched`).
    fn let_go_unused(&mut self) {
        let Some(watched) = &self.watched else {
            return;
        };
        let now = ferrite_core::clock::instant();
        for (id, thread) in self.threads.walk_mut() {
            let current = self
                .published
                .get(id)
                .is_some_and(|published| published.digest.is_some() && !published.digest_owed);
            if thread.held
                && current
                && !watched.contains(id)
                && thread.session.is_none()
                && thread.replacement.is_none()
                && thread.at_rest()
                && thread
                    .read_back_at
                    .is_none_or(|at| now.saturating_duration_since(at) >= HOLD_AT_LEAST)
            {
                thread.activity.forget();
                thread.history.clear();
                thread.held = false;
                thread.state_changed = true;
            }
        }
    }

    /// What a Server's windows watch now. A Thread newly watched is held
    /// again; one nobody watches may be let go (`let_go_unused`).
    pub fn set_watched(&mut self, watched: BTreeSet<ThreadId>) {
        for &thread in &watched {
            self.hold(thread);
        }
        self.watched = Some(watched);
    }

    /// Where each open Thread works: what a Server reads for its branch.
    pub fn checkouts(&self) -> Vec<(ThreadId, PathBuf)> {
        self.threads
            .iter()
            .filter_map(|(id, thread)| {
                let cwd = checkout::effective_cwd(
                    thread.session_project_root.as_deref(),
                    thread.workspace.as_ref(),
                )?;
                Some((*id, cwd.to_path_buf()))
            })
            .collect()
    }

    /// Each open Thread whose agent runs: its title and its process.
    pub fn agent_processes(&self) -> Vec<(ThreadId, Option<String>, u32)> {
        self.threads
            .iter()
            .filter_map(|(id, thread)| {
                let pid = thread.session.as_ref()?.session()?.pid()?;
                let title = self.thread(*id).and_then(|open| open.title().map(str::to_string));
                Some((*id, title, pid))
            })
            .collect()
    }

    /// The branch `thread`'s checkout is on: its digest says so, and sends
    /// nothing while it stays.
    pub fn set_branch(&mut self, thread: ThreadId, branch: Option<String>) {
        if let Some(state) = self
            .threads
            .get_mut_if(&thread, |state| state.branch != branch)
        {
            state.branch = branch;
        }
    }

    /// Refold each digest its Thread's inputs left owing: at once when Main
    /// started or ended a turn, a Decision came or went, or the windows
    /// show another Subject; else once its `DIGEST_REFOLD` is up, the last
    /// thing streamed included. A branch or model that moved goes at once;
    /// a let-go Thread's branch on the digest its windows hold: it has no
    /// Activity to fold.
    fn publish_digests(&mut self) {
        let now = ferrite_core::clock::instant();
        for (&id, thread) in self.threads.iter() {
            let published = self.published.entry(id).or_default();
            if !thread.held {
                if let Some(digest) = published
                    .digest
                    .as_mut()
                    .filter(|digest| digest.branch != thread.branch)
                {
                    digest.branch = thread.branch.clone();
                    let digest = digest.clone();
                    self.outbox
                        .push(ServerMessage::Digest { thread: id, digest });
                }
                continue;
            }
            let shown = self.visible_subjects.get(&id);
            let at_work = thread.at_work();
            let model = thread.running_model();
            let current = published.digest.as_ref().is_some_and(|digest| {
                digest.shows(shown)
                    && digest.at_work == at_work
                    && digest.branch == thread.branch
                    && digest.model.as_deref() == model
            });
            if !published.digest_owed && current {
                continue;
            }
            let activity = thread.activity.view();
            let due = published.digest.as_ref().is_none_or(|digest| {
                digest.outdated_by(activity, shown)
                    || digest.at_work != at_work
                    || digest.branch != thread.branch
                    || digest.model.as_deref() != model
            }) || published
                .digest_at
                .is_none_or(|at| now.saturating_duration_since(at) >= DIGEST_REFOLD);
            if !due {
                continue;
            }
            published.digest_owed = false;
            // A Thread's first digest starts no throttle: what streams next
            // lands at once.
            published.digest_at = published.digest.is_some().then_some(now);
            let digest = Digest {
                at_work,
                delegated_from: thread.delegated_from.clone(),
                branch: thread.branch.clone(),
                model: model.map(str::to_string),
                written_ms: thread
                    .writer
                    .written()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|since| since.as_millis() as i64),
                ..Digest::of(id, activity, shown, self.boot)
            };
            if published.digest.as_ref() != Some(&digest) {
                published.digest = Some(digest.clone());
                self.outbox
                    .push(ServerMessage::Digest { thread: id, digest });
            }
        }
    }

    /// Read the parked Threads' rows on the caller's thread: an Engine its
    /// window pumps, which must list a park at once.
    pub fn read_parked_in_place(&mut self) {
        self.parked_listing.read_in_place();
    }

    /// Publish the parked Threads' rows once they are all read: only the
    /// rows of Threads that changed are read again.
    fn publish_parked(&mut self) {
        let (store, threads, openings) = (&self.store, &self.threads, &self.openings);
        let parked = || parked_ids(store, threads, openings).unwrap_or_default();
        let Some(rows) = self.parked_listing.poll(store, parked) else {
            return;
        };
        if let Some(threads) = changed(&mut self.published_shared.parked, rows) {
            self.revision += 1;
            self.outbox.push(ServerMessage::Parked {
                revision: self.revision,
                threads,
            });
        }
    }

    fn note_open(&mut self, thread: ThreadId) {
        if !self.open.contains(&thread) {
            self.open.push(thread);
        }
    }

    /// Record the Subject the renderer is actually showing. Invalid or stale
    /// children fall back to Main, so a replacement Session cannot suppress a
    /// later Main request with an old selection.
    pub fn set_visible_subject(&mut self, thread: ThreadId, subject: Subject) {
        let subject = self
            .threads
            .get(&thread)
            .map(|state| state.activity.view().canonical_subject(&subject))
            .filter(|subject| {
                self.threads
                    .get(&thread)
                    .is_some_and(|state| state.activity.view().subject(subject).is_some())
            })
            .unwrap_or(Subject::Main);
        if subject == Subject::Main {
            self.visible_subjects.remove(&thread);
        } else {
            self.visible_subjects.insert(thread, subject);
        }
    }

    /// A Draft's first send: the Thread it becomes. The result arrives
    /// through `take_bootstrap_results`, tagged with `draft`. `launch`
    /// carries the draft's permission mode and pin.
    pub fn bootstrap_draft(
        &mut self,
        draft: DraftId,
        choice: ProviderChoice,
        workspace: WorkspaceChoice,
        prompt: &str,
        effort: Option<String>,
        launch: Launch,
    ) -> io::Result<ThreadId> {
        let thread = self.begin_bootstrap(choice, workspace, prompt, effort, launch)?;
        if let Some(pending) = self.bootstraps.get_mut(&thread) {
            pending.draft = Some(draft);
        }
        self.threads.mark_changed(thread);
        Ok(thread)
    }

    /// Cancel a submitted startup before changing a draft's choices. The
    /// draft slot and Composer remain; cancellation emits no completion.
    pub fn cancel_draft_start(&mut self, draft: DraftId) -> io::Result<bool> {
        let Some(thread) = self.draft_thread(draft) else {
            return Ok(false);
        };
        self.bootstraps.remove(&thread);
        self.rollback_bootstrap(thread)?;
        Ok(true)
    }

    /// Whether a prompt waits on `thread`'s Session: one written while it
    /// starts or before it can queue, one for after the running turn, or a
    /// new Thread's first prompt.
    pub fn holds_prompt(&self, thread: ThreadId) -> bool {
        self.bootstraps.contains_key(&thread)
            || self
                .threads
                .get(&thread)
                .is_some_and(|state| {
                    !state.native_queue.awaiting().is_empty() || !state.native_queue.after_turn().is_empty()
                })
    }

    /// Whether `thread` is a Draft's first send still starting: its Pane is
    /// the Draft's until it settles.
    pub fn starting_for_draft(&self, thread: ThreadId) -> bool {
        self.bootstraps
            .get(&thread)
            .is_some_and(|pending| pending.draft.is_some())
    }

    /// The Thread `draft`'s first send is starting, while it starts.
    pub fn draft_thread(&self, draft: DraftId) -> Option<ThreadId> {
        self.bootstraps
            .iter()
            .find_map(|(thread, pending)| (pending.draft == Some(draft)).then_some(*thread))
    }

    /// The result of `draft`'s first send, if it is over.
    pub fn take_bootstrap_result(&mut self, draft: DraftId) -> Option<BootstrapResult> {
        let at = self.bootstrap_results.iter().position(|settled| settled.draft == Some(draft))?;
        Some(self.bootstrap_results.remove(at))
    }

    pub fn take_bootstrap_results(&mut self) -> Vec<BootstrapResult> {
        std::mem::take(&mut self.bootstrap_results)
    }
}

/// How much of a history one `history` message carries, encoded: a log of
/// any size crosses the link in pieces no reader refuses.
const HISTORY_CHUNK: usize = 1 << 20;

/// A watched Thread rebuilt from its log (`history` … `history_end`),
/// read and sent off the pump thread (`Engine::history`).
pub struct History {
    thread: ThreadId,
    log: crate::store::LogAt,
    live: Vec<protocol::WireInput>,
    seq: u64,
}

impl History {
    /// The last `seq` this history covers: the Thread's inputs continue after it.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Read the log and hand `send` its `history` pieces, then
    /// `history_end`. A log that cannot be read leaves the history empty:
    /// the watcher still gets the live state and what follows.
    pub fn send(self, send: &mut dyn FnMut(ServerMessage) -> io::Result<()>) -> io::Result<()> {
        let thread = self.thread;
        let replay = match self.log.load() {
            Ok(replay) => replay.activity_inputs(),
            Err(error) => {
                ferrite_core::log!("thread {thread}: its history could not be read: {error:?}");
                Vec::new()
            }
        };
        let inputs = std::iter::once(ActivityInput::Disconnect)
            .chain(replay)
            .filter_map(|input| match protocol::outgoing(&input, None) {
                Outgoing::Input(input) => Some(input),
                _ => None,
            });
        let mut chunk = Vec::new();
        let mut bytes = 0;
        let mut after = 0;
        for input in inputs {
            bytes += protocol::encode(&input).len();
            chunk.push(input);
            if bytes >= HISTORY_CHUNK {
                let inputs = std::mem::take(&mut chunk);
                let sent = inputs.len() as u64;
                send(ServerMessage::History {
                    thread,
                    after,
                    inputs,
                })?;
                after += sent;
                bytes = 0;
            }
        }
        if after == 0 || !chunk.is_empty() {
            send(ServerMessage::History {
                thread,
                after,
                inputs: chunk,
            })?;
        }
        send(ServerMessage::HistoryEnd {
            thread,
            seq: self.seq,
            live: self.live,
        })
    }
}

/// An open Thread's facts, read through `Engine::thread`. Every accessor
/// hands back a borrow of the Engine itself (`'a`), so a caller keeps the
/// facts it read after the handle is gone.
#[derive(Clone, Copy)]
pub struct ThreadView<'a> {
    state: &'a Thread,
}

impl<'a> ThreadView<'a> {
    /// Changes whenever this Thread receives a replacement Session.
    pub fn generation(&self) -> u64 {
        self.state.generation
    }

    /// Whether its agent offers the control `kind`, as it last said
    /// (ADR 0032): running it starts the agent if it is not.
    pub fn supports_control(&self, kind: ferrite_core::ControlKind) -> bool {
        self.state.announced.supports(kind)
    }

    pub fn permission_modes(&self) -> Vec<ferrite_core::PermissionModeChoice> {
        self.state.announced.permission_modes().to_vec()
    }
    pub fn activity(&self) -> ActivityView<'a> {
        self.state.activity.view()
    }

    /// Whether a Session serves it, or one replacing it is on the way.
    pub fn has_session(&self) -> bool {
        self.state.session.is_some() || self.state.replacement.is_some()
    }

    pub fn store_error(&self) -> Option<&'a str> {
        self.state.store_error.as_deref()
    }

    pub fn transcript(&self) -> &'a Transcript {
        self.state.transcript()
    }

    /// Which backend serves this Thread.
    pub fn provider(&self) -> Provider {
        self.state.provider
    }

    /// The account its Session runs on, or with none, the one its next
    /// turn runs on (ADR 0055).
    pub fn account(&self) -> &'a Account {
        &self.state.account
    }

    /// What a plain child of this Thread runs on, when it is on its
    /// provider: the account this Thread runs on, unless that is its served
    /// model's Endpoint, which never takes a plain model; then its pin, or
    /// with none its provider's active account (`None`), as a managed
    /// Subagent's (`Thread::account_for`).
    pub fn plain_account(&self) -> Option<&'a Account> {
        match self.state.on_endpoint() {
            true => self.state.pin.as_ref(),
            false => Some(&self.state.account),
        }
    }

    /// The model this Thread chose, in the window or by its launch
    /// arguments (#25) — the ✓ in the provider picker. `None` is the
    /// provider's default.
    pub fn model(&self) -> Option<&'a str> {
        self.state.model.as_deref()
    }

    /// The model it runs (`Thread::running_model`).
    pub fn running_model(&self) -> Option<&'a str> {
        self.state.running_model()
    }

    /// The reasoning effort this Thread chose, in the provider's own word.
    /// `None` is the operator's default for the provider.
    pub fn effort(&self) -> Option<&'a str> {
        self.state.effort.as_deref()
    }

    /// The durable operator title, as this open Thread holds it.
    pub fn title(&self) -> Option<&'a str> {
        self.state.title.as_deref()
    }

    /// Whose the Thread is when not the operator's (ADR 0037).
    pub fn owner(&self) -> Option<&'a ferrite_core::ThreadOwner> {
        self.state.owner.as_ref()
    }

    /// The Thread on another machine that delegated it.
    pub fn delegated_from(&self) -> Option<&'a ferrite_core::DelegatedFrom> {
        self.state.delegated_from.as_ref()
    }

    /// The follow-up predicted for this Thread's last response, if one has
    /// landed and survived the filter. What the Composer's idle line offers
    /// and what Tab accepts.
    pub fn suggestion(&self) -> Option<&'a str> {
        self.state.suggestion.as_deref()
    }

    /// What this Thread is blocked on, if anything.
    pub fn pending(&self) -> Option<&'a Decision> {
        self.state
            .activity
            .view()
            .decisions()
            .first()
            .map(|pending| &pending.decision)
    }

    /// The prompt held back while the turn runs — the latest, which is
    /// the one `⌫ unqueue` and Up act on.
    pub fn queued(&self) -> Option<&'a str> {
        self.state.held_back().next()
    }

    /// Every prompt not yet picked up, newest first, with where each
    /// stands and the id that cancel and edit take.
    pub fn queue(&self) -> Vec<QueueItem> {
        self.state.queue_listing()
    }

    /// Every prompt held back, newest first: the latest sits on top of the
    /// pile and what was said before it reads underneath.
    pub fn queued_all(&self) -> Vec<&'a str> {
        self.state.held_back().collect()
    }

    /// A replacement is pending, or a start that shows: its choices and
    /// first prompt have not committed yet. Ready adapters never enter this
    /// state, and a wake shows only once a prompt waits on it (ADR 0032).
    pub fn starting(&self) -> bool {
        self.state.starting()
    }

    /// Its Session starts, shown or not: a prompt sent now waits for it.
    pub fn session_starting(&self) -> bool {
        self.state.replacement.is_some() || self.state.session_starting()
    }

    /// Is a turn running, or a start that shows? A prompt written now has
    /// to wait for it.
    pub fn busy(&self) -> bool {
        self.state.busy() || self.starting()
    }

    /// Is the agent mid-turn? Unlike `busy`, a Session still starting
    /// (a launch's revival, a model or provider change) is not working.
    pub fn working(&self) -> bool {
        self.state.busy()
    }

    /// Whether work goes on behind Main: its Subagents, its transcript's
    /// background tasks, or a PR watch that holds the Thread.
    pub fn background_work(&self) -> bool {
        self.state.background_work()
    }

    /// Whether a model or effort change waits on the provider's answer:
    /// the pickers hold until it lands.
    pub fn tuning(&self) -> bool {
        self.state.tuning.is_some()
    }

    pub fn needs_queue(&self) -> bool {
        self.starting() || self.state.turn_ahead() || self.state.native_queue.pending()
    }

    /// Whether the provider holds a queued prompt, or is still taking one.
    pub fn queue_pending(&self) -> bool {
        self.state.native_queue.pending()
    }

    /// How many prompts wait in the provider's own queue.
    pub fn provider_queue_len(&self) -> usize {
        self.state.native_queue.items.len()
    }

    /// The provider's own id for the conversation, which it resumes from:
    /// the latest its Session announced.
    pub fn provider_session(&self) -> Option<&'a str> {
        self.state.resume.as_deref()
    }

    /// The checkout this Thread works in — what the Pane's chrome shows.
    pub fn workspace(&self) -> Option<&'a WorkspaceBinding> {
        self.state.workspace.as_ref()
    }

    /// Where inside the binding its work happens (#24). `None` means the
    /// binding itself — today's behavior, and every Thread's starting point.
    pub fn session_project_root(&self) -> Option<&'a Path> {
        self.state.session_project_root.as_deref()
    }

    /// Whether the first operator prompt has gone out — the one lock every
    /// pre-prompt control reads (#25, #29). Armed by `send`, and on revive
    /// or import when the replayed history contains an operator prompt.
    pub fn first_prompt_sent(&self) -> bool {
        self.state.first_prompt_sent
    }

    pub fn has_prompt_history(&self) -> bool {
        self.state.prompt_history.has_entries()
    }

    /// The wall clocks of this Thread's tool calls, keyed by call id — the
    /// calls the Cockpit ingested live, plus the ones its log recorded a
    /// duration for. Never a guess: a call with no measured clock is absent.
    pub fn tool_timings(&self) -> &'a HashMap<String, ToolTiming> {
        self.state.activity.view().main().tool_timings()
    }

    /// Its agent's command menu (#23), as it last said: what `/` offers in
    /// this Thread's Composer. Empty until an agent announces one — never a
    /// static list.
    pub fn commands(&self) -> &'a [ferrite_core::SessionCommand] {
        self.state.announced.commands()
    }

    /// The models its agent's install offers (#25), as it last said: the
    /// provider picker's model rows. Empty until an agent announces a list
    /// — never a static one.
    pub fn models(&self) -> &'a [ModelInfo] {
        self.state.announced.models()
    }

    /// Its agent's permission mode (#23), as it last said: the meta row's
    /// mode chip. None until an agent announces one — a chip is never
    /// invented.
    pub fn permission_mode(&self) -> Option<&'a str> {
        self.state.announced.permission_mode()
    }

    /// The sandbox its agent runs in, as its provider announced it.
    pub fn sandbox(&self) -> Option<&'a str> {
        self.state.announced.sandbox()
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes / (1024 * 1024))
}

/// A fresh client id, UUID-shaped as the providers expect: what a queued
/// prompt is held, handed over and addressed under.
fn client_id(generation: u64) -> String {
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        std::process::id(),
        generation & 0xffff,
        (generation >> 16) & 0xfff,
        next_generation() & 0xfff,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            & 0xffffffffffff
    )
}

/// Why nobody can say what a Session of `provider` that is gone has read.
fn could_not_start(provider: Provider) -> String {
    format!("{} could not start to say so", provider.cli_name())
}

/// The #24 guard: a session project root that no longer exists on disk
/// refuses the send — readably, naming the path and the remedy — never a
/// silent fallback to working in the binding.
fn vanished_root_refusal(state: &Thread) -> Option<String> {
    let root = state.session_project_root.as_ref()?;
    #[cfg(any(test, feature = "test-support"))]
    let _disk = ferrite_core::disk::slow::call(ferrite_core::disk::slow::Call::Look);
    if root.exists() {
        return None;
    }
    Some(format!(
        "send refused: session project root {} no longer exists — re-pick it",
        root.display()
    ))
}

/// Who a prompt is from: the operator, held under its id, or the Server on
/// its own.
enum Said {
    Operator(queue::Held),
    Server(ferrite_core::wake::Wake),
}

/// One operator prompt onto the wire, into the log, onto the Pane. The
/// Session's first prompt is prefaced — on the wire only — with the hidden
/// session-context block when a root is set: the transcript and the log
/// carry the operator's raw text, displayed ≠ sent. Answers what the
/// transcript changed.
fn deliver(state: &mut Thread, said: Said, suggestions_enabled: bool) -> io::Result<Update> {
    let (text, prompt_id) = match &said {
        Said::Operator(held) => (held.text.clone(), held.id.clone()),
        Said::Server(wake) => (wake.text.clone(), client_id(state.generation)),
    };
    if let Some(refusal) = vanished_root_refusal(state) {
        return Err(io::Error::new(io::ErrorKind::NotFound, refusal));
    }
    let Some(session) = state
        .session
        .as_mut()
        .and_then(SessionLifecycle::session_mut)
    else {
        return Err(io::Error::new(io::ErrorKind::NotConnected, "no Session"));
    };
    let prefaced = match (&state.session_project_root, &state.workspace) {
        (Some(root), Some(binding)) if state.preface_pending => Some(format!(
            "<ferrite-session-context>\n\
             Agent workspace root: {}\n\
             Session project root: {}\n\
             Run edits, commands, tests, builds, and Git operations from the \
             session project root. Use the agent workspace root only for \
             broader workspace context.\n\
             </ferrite-session-context>\n\
             {}",
            binding.cwd().display(),
            root.display(),
            text
        )),
        _ => None,
    };
    // A Provider switched to mid-Thread is owed the earlier conversation:
    // it rides between the preface and the operator's text, this once.
    let mut wire = prefaced.unwrap_or_else(|| text.clone());
    if let Some(carry) = &state.carry {
        let operator = wire.len() - text.len();
        wire.insert_str(operator, &format!("{carry}\n\n"));
    }
    session.set_suggestions_enabled(suggestions_enabled)?;
    // The id it goes under is what a rewind or a fork names it by.
    session.send_as(&prompt_id, &wire)?;
    state.native_queue.sent(&prompt_id);
    // An in-place resume point is taken by the first prompt after it: the
    // conversation branches there for good.
    if state.resume_at.as_ref().is_some_and(|point| !point.fork) {
        state.resume_at = None;
    }
    state.invalidate_suggestion();
    state.carry = None;
    // The Session's first prompt has gone out; every later one is bare.
    state.preface_pending = false;
    // And the Thread's first locks its provider for good (#25, #29), and
    // is what its title is written from.
    if !state.first_prompt_sent && matches!(said, Said::Operator(_)) {
        state.titling = titles::Titling::Owed(text.clone());
    }
    state.first_prompt_sent = true;
    let wake = match said {
        Said::Operator(_) => None,
        Said::Server(wake) => Some(wake),
    };
    if let Some(wake) = wake {
        // The Server's, not the operator's: no prompt record, no history,
        // and no id, since nothing rewinds to it.
        state.writer.record_wake(&wake);
        return Ok(state.apply(Input::Wake(wake)));
    }
    // When it went out, kept beside it so replay draws the same `7:31 pm`.
    let sent_at = ferrite_core::clock::now_stamp();
    state.record_prompt(&prompt_id, &text);
    state.writer.record_prompt_observation(&sent_at, Some(&prompt_id));
    let mut update = state.apply(Input::Prompt(text));
    update.dirty.extend(
        state
            .apply(Input::PromptObservation {
                sent_at,
                prompt_id: Some(prompt_id),
            })
            .dirty,
    );
    Ok(update)
}

/// Everything the mirror held goes back to the provider as one prompt,
/// oldest first — what Escape promised: the next to go, once the log has it
/// in place of the ones it joins. Each native id is cancelled first so the
/// provider's own queue cannot run it a second time; a steer has no handle
/// to cancel, and that refusal is not news.
fn resend_held(state: &mut Thread) {
    let held = state.native_queue.flush();
    if held.is_empty() {
        return;
    }
    if let Some(session) = state
        .session
        .as_mut()
        .and_then(SessionLifecycle::session_mut)
    {
        for item in &held {
            let _ = session.cancel_queued(&item.id);
        }
    }
    let texts: Vec<&str> = held.iter().map(|item| item.text.as_str()).collect();
    let (id, text) = (client_id(state.generation), texts.join("\n\n"));
    state.native_queue.await_session_first(queue::Held { id, text });
}

/// How much of the earlier conversation a Provider switch hands over:
/// the last `CARRY_PAIRS` prompt/answer pairs, within `CARRY_CHARS`
/// characters — enough to continue, never the whole log.
const CARRY_PAIRS: usize = 12;
pub const CARRY_CHARS: usize = 6_000;

/// The earlier conversation as the next Provider reads it: the newest
/// pairs that fit the budget, oldest first, each `User:`/`Assistant:`
/// pair as it was said (an answer that never came is left out). One pair
/// too long for the whole budget keeps its head and says so.
/// The model a start's launch arguments name for `provider`, as its
/// first Session takes it: Claude's `--model`, Codex's `-m` too.
pub fn launch_model(provider: Provider, args: &[String]) -> Option<String> {
    let mut launch = launch_args::LaunchArgs {
        provider,
        args: args.to_vec(),
    };
    launch.take_choice().model
}

pub fn carry_digest(from: Provider, exchanges: &[(String, String)]) -> String {
    let mut entries: Vec<String> = exchanges
        .iter()
        .rev()
        .take(CARRY_PAIRS)
        .map(|(prompt, answer)| {
            let mut entry = format!("User: {}", prompt.trim());
            let answer = answer.trim();
            if !answer.is_empty() {
                entry.push_str("\nAssistant: ");
                entry.push_str(answer);
            }
            entry
        })
        .collect();
    let mut total: usize = entries.iter().map(|entry| entry.len() + 2).sum();
    while entries.len() > 1 && total > CARRY_CHARS {
        let dropped = entries.pop().expect("more than one");
        total -= dropped.len() + 2;
    }
    if let Some(only) = entries.first_mut() {
        if only.len() > CARRY_CHARS {
            let mut cut = CARRY_CHARS;
            while !only.is_char_boundary(cut) {
                cut -= 1;
            }
            only.truncate(cut);
            only.push('…');
        }
    }
    entries.reverse();
    format!(
        "Earlier in this Thread (on {from}):\n\n{}",
        entries.join("\n\n")
    )
}

/// The branch a Thread's worktree at `path` is (re)made on.
fn worktree_branch(registry: &Registry, path: &Path, thread: ThreadId) -> String {
    registry
        .branch_for(path)
        .map(str::to_string)
        .unwrap_or_else(|| branch_name(thread))
}

/// What every start of a Thread's Session waits on (ADR 0018): the change
/// of the Thread the disk does not have yet, `unsaved`, and its worktree
/// checked if standing, or made if missing and Ferrite's own
/// (registered, or pre-registry under the store). A new Thread's first
/// start, a revive's and any later one alike, so a worktree a revival
/// could not place is tried again on the next send rather than spawned
/// into while missing. The branch is looked up here; the git calls run
/// wherever the spawner runs the preparation.
fn placement(
    registry: &Registry,
    store_dir: &Path,
    workspace: Option<&WorkspaceBinding>,
    thread: ThreadId,
    unsaved: Option<Receipt>,
) -> Preparation {
    let worktree = match workspace {
        Some(WorkspaceBinding::Worktree { repo, path })
            if path.exists()
                || registry.branch_for(path).is_some()
                || path.starts_with(store_dir) =>
        {
            Some((
                repo.clone(),
                path.clone(),
                worktree_branch(registry, path, thread),
            ))
        }
        _ => None,
    };
    Box::new(move || {
        if let Some(unsaved) = unsaved {
            unsaved.wait().map_err(io::Error::other)?;
        }
        match worktree {
            Some((repo, path, branch)) => {
                place_worktree(&repo, &path, &branch).map_err(io::Error::other)
            }
            None => Ok(()),
        }
    })
}

/// A Thread's worktree made real, or the tree standing there checked: the
/// git half of `placement`, which needs no registry.
fn place_worktree(repo: &Path, path: &Path, branch: &str) -> Result<(), git_read::GitError> {
    // Anything already standing at the path must BE the worktree — a
    // directory that merely exists there (squatting where one was, or was
    // never) must not be silently rebuilt over or spawned into.
    if path.exists() {
        return registry::adoption_check(repo, path);
    }
    workspace::ensure_worktree(repo, path, branch)
}

/// What a new Thread owes whoever asked for it. Its checkout is made off
/// the loop either way, by its first start: before the reply, for a caller
/// whose reply says whether it could be (`thread.start`, a Factory Worker),
/// or after it, for a first send, whose rollback reports a refusal
/// (`take_bootstrap_results`).
pub enum MakeCheckout {
    BeforeReply,
    InFirstStart,
}

/// The git a new Thread's choice asks of its checkout before the first
/// Session, ahead of its `placement`: the branch switched to, or the
/// worktree added on a branch git must not already have.
enum FirstCheckout {
    Switch {
        checkout: PathBuf,
        branch: String,
        new: bool,
    },
    Add {
        repo: PathBuf,
        path: PathBuf,
        branch: String,
        base: Option<String>,
    },
}

impl FirstCheckout {
    fn run(self) -> Result<(), git_read::GitError> {
        match self {
            Self::Switch {
                checkout,
                branch,
                new: false,
            } => workspace::checkout_existing_branch(&checkout, &branch),
            Self::Switch {
                checkout,
                branch,
                new: true,
            } => workspace::checkout_new_branch(&checkout, &branch),
            Self::Add {
                repo,
                path,
                branch,
                base,
            } => workspace::add_worktree(&repo, &path, &branch, base.as_deref()),
        }
    }
}

/// The branch a Thread's worktree lives on. Named for the Thread so the
/// operator can read `git branch` and know whose work each one is.
fn branch_name(thread: ThreadId) -> String {
    format!("ferrite/thread-{thread}")
}

/// Run `action` on `session`, if it offers it.
fn run_control(session: &mut dyn Session, action: ferrite_core::SessionControl) -> io::Result<()> {
    if !session.supports_control(control_kind(&action)) {
        return Err(unsupported_control());
    }
    session.control(action)
}

fn unsupported_control() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Session does not support that control",
    )
}

fn control_kind(action: &ferrite_core::SessionControl) -> ferrite_core::ControlKind {
    match action {
        ferrite_core::SessionControl::RefreshContext => ferrite_core::ControlKind::RefreshContext,
        ferrite_core::SessionControl::RefreshMcp => ferrite_core::ControlKind::RefreshMcp,
        ferrite_core::SessionControl::ReconnectMcp { .. } => ferrite_core::ControlKind::ReconnectMcp,
        ferrite_core::SessionControl::LoginMcp { .. } => ferrite_core::ControlKind::LoginMcp,
        ferrite_core::SessionControl::ReloadMcp => ferrite_core::ControlKind::ReloadMcp,
        ferrite_core::SessionControl::StopTask { .. } => ferrite_core::ControlKind::StopTask,
        ferrite_core::SessionControl::BackgroundTasks => ferrite_core::ControlKind::BackgroundTasks,
        ferrite_core::SessionControl::SetPermissionMode { .. } => ferrite_core::ControlKind::SetPermissionMode,
    }
}

/// Rebind a live Thread where `follow` says its agent went. The header is
/// rewritten first, so a Thread parked a moment later revives there too;
/// a refused rewrite leaves the binding as it was — the log and the live
/// state never disagree. The live Session is not restarted: the agent
/// already works there by its own paths, and the next spawn (revive,
/// watchdog restart) lands in the new cwd through the one cwd chain.
fn apply_move(state: &mut Thread, moved: Move) -> bool {
    let Some(binding) = state.workspace.clone() else {
        return false;
    };
    let repo = binding.repo().to_path_buf();
    let next = match moved {
        Move::ToMain => WorkspaceBinding::Main { checkout: repo },
        Move::Into(path) if git_read::canonical(&path) == git_read::canonical(&repo) => {
            WorkspaceBinding::Main { checkout: repo }
        }
        Move::Into(path) => WorkspaceBinding::Worktree { repo, path },
    };
    if next == binding {
        return false;
    }
    let bound = PersistedBinding::from_live(&next);
    if let Err(error) = state.writer.amend(|facts| facts.workspace = Some(bound)) {
        state.apply(Input::Notice(format!(
            "that its agent moved could not be saved: {error}"
        )));
        return false;
    }
    state.workspace = Some(next);
    state.follow.reset();
    true
}

/// The Threads `store` holds that are not `open`, in creation order: one
/// that is opening is among them, but for a fork, which was never parked.
fn parked_ids(
    store: &Store,
    open: &Threads,
    openings: &BTreeMap<ThreadId, reopen::Opening>,
) -> io::Result<Vec<ThreadId>> {
    Ok(store
        .thread_ids()?
        .into_iter()
        .filter(|id| !open.contains_key(id) && openings.get(id).is_none_or(reopen::Opening::listed))
        .collect())
}

/// Each of `threads`' row, as a window lists it: a header line, the
/// log's tail and a `stat` each.
fn parked_rows(store: &Store, threads: Vec<ThreadId>) -> Vec<protocol::ParkedThread> {
    threads
        .into_iter()
        .map(|thread| {
            // The last prompt or turn, not the log's write time: Ferrite's
            // own marks move that (`Store::last_activity`).
            let last_used_ms = store
                .last_activity(thread)
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|since| since.as_millis() as u64);
            let Ok(meta) = store.peek(thread) else {
                return protocol::ParkedThread {
                    thread,
                    provider: None,
                    title: None,
                    prompt_title: None,
                    workspace: None,
                    session_project_root: None,
                    project: None,
                    last_used_ms,
                    turns: None,
                    subagents: None,
                    owner: None,
                };
            };
            let prompt_title = match meta.title {
                Some(_) => None,
                None => store
                    .peek_first_prompt(thread)
                    .ok()
                    .flatten()
                    .map(|text| title_from_prompt(&text)),
            };
            let summary = store.summary(thread, replayed_subagents).ok();
            protocol::ParkedThread {
                thread,
                provider: Some(meta.provider),
                title: meta.title,
                prompt_title,
                workspace: meta.workspace.as_ref().map(Into::into),
                session_project_root: meta.session_project_root,
                project: meta.project_id,
                last_used_ms,
                turns: summary.as_ref().map(|summary| summary.turns),
                subagents: summary.and_then(|summary| summary.subagents),
                owner: meta.owner,
            }
        })
        .collect()
}

/// The subagents a full replay of a snapshot knows: what a pre-13 log's
/// parked row is counted from, once.
fn replayed_subagents(snapshot: &crate::store::ThreadSnapshot) -> usize {
    let mut activity = Activity::default();
    for input in snapshot.activity_inputs() {
        activity.apply(input);
    }
    activity.view().children().len()
}

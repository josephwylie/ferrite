//! The client contract, generation 1 (ADR 0025): what a window and its
//! Server say to each other, one JSON object per line. No I/O here.
//!
//! The rules, frozen with generation 1:
//!
//! - Fields are never removed, renamed or retyped. New fields are optional
//!   (`#[serde(default)]`); unknown fields are ignored — nothing in this
//!   module denies them.
//! - Every enum that crosses the wire has an `Unknown` fallback. An unknown
//!   message is ignored; an unknown command is answered `unsupported`.
//! - Optional behaviour is negotiated by name in `capabilities`.
//! - A change these rules cannot carry is generation 2, offered beside 1.
//!
//! Durable history crosses in the log's own schema ([`LogRecord`]): the
//! log's lines, not a second encoding of them. What the log never keeps —
//! Decisions, menus, connection state — crosses as the small [`Live`]
//! vocabulary. Fixtures for every message are in `protocol/fixtures/gen1`
//! and are append-only.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::activity::{ActivityEvent, ActivityInput, AgentKey, DecisionHandle, Subject};
use crate::checkout::{WorkspaceBinding, WorkspaceChoice};
use crate::project::ProjectId;
use crate::prompt_queue::FollowUp;
use crate::provider::Provider;
use crate::thread_log::LogRecord;
use crate::transcript::Input;
use crate::{SessionEvent, ThreadId};
use ferrite_reviewr::ferrite::Read;
use ferrite_reviewr::model::CommitPick;

mod review;
pub use review::*;

/// The only generation this build speaks.
pub const GENERATION: u32 = 1;

/// The title of the `notification` a Server sends its windows when a
/// restart it began does not happen, its `body` the reason (ADR 0054). A
/// window seeing a restart through reads it as failed.
pub const NOT_RESTARTED: &str = "Ferrite did not restart";

// ------------------------------------------------------- client → server

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// The first line of every connection, and nothing before it.
    Hello {
        generation: u32,
        client: Peer,
        #[serde(default)]
        capabilities: Vec<Capability>,
    },
    /// Stream this Thread's inputs: from `resume` when this boot still holds
    /// it, otherwise from its history.
    Watch {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<Resume>,
    },
    Unwatch {
        thread: ThreadId,
    },
    Command(Command),
    BrowserReply {
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        boot_id: Option<String>,
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
        revision: u64,
        outcome: crate::browser::Outcome,
    },
    BrowserPage {
        thread: ThreadId,
        owner: crate::browser::Owner,
        page: crate::browser::PageState,
    },
    /// The answer to a `render`.
    Rendered {
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        png: Option<WirePng>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The answer to a `drive`.
    Driven {
        request: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<crate::drive::Answer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Who is speaking: a name and its version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// This client can draw Visuals for an agent.
    RenderVisual,
    ConversationBrowser,
    /// Browser controls require a server grant at the native Ready boundary.
    BrowserDispatch,
    /// This client lists the Server's parked Threads off its `parked`
    /// message: a window holding a machine, whose logs stay there (ADR 0026).
    ParkedThreads,
    /// This client is a `ferrite --headless` window: the API's `window.*`
    /// actions are for it (ADR 0038).
    Driven,
    /// This Server's `focus` for a fork that has opened names the Thread
    /// it was made from in `fork_of`; a Server without it sends that
    /// `focus` with no `fork_of`.
    ForkOf,
    /// This Server takes a `send` or `queue` whose `prompt_id` it has
    /// taken before as the first, and sends it no second time.
    PromptIds,
    /// This Server starts a `bootstrap` pinned to the `account` it names.
    BootstrapAccount,
    /// This Server holds Endpoints (ADR 0056): it keeps one `put` with its
    /// `endpoint`, and runs a model written `@<name>/<model>` on it alone.
    /// A Server without it would keep an Endpoint as a Claude subscription,
    /// so no window puts one there.
    Endpoints,
    /// This Server gives back each prompt it took that no agent read, a
    /// parked Thread's too (`ThreadState::recovered`). A Server without it
    /// loses a parked Thread's, so the window gives back its own copy.
    GivesBack,
    #[serde(other)]
    Unknown,
}

/// Where a reconnecting watcher left off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub boot_id: String,
    /// The last `seq` the client applied.
    pub after: u64,
}

/// A rendered Visual: base64 PNG and the size it was taken at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePng {
    pub base64: String,
    pub width: u32,
    pub height: u32,
}

/// One act that changes shared or durable state. Exactly one `reply`
/// answers each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub id: u64,
    #[serde(flatten)]
    pub op: Op,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Attachment { request: crate::attachment_transfer::Request },
    /// A directory tree's op on the Server's computer (ADR 0048), on a
    /// connection of its own. Only a Server answers. Replied `tree`.
    Tree { request: crate::tree::Request },
    Changes { request: crate::changes::Request },
    /// Search this Server's past Threads (ADR 0060). Replied `search`. A
    /// Server from before it answers `unsupported`.
    Search { request: crate::search::Request },
    FileOperation {
        request: crate::file_operations::Request,
    },
    BrowserDispatch {
        request: u64,
        boot_id: String,
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
        revision: u64,
    },
    BrowserCapture {
        thread: ThreadId,
        owner: crate::browser::Owner,
        lease: crate::browser::Lease,
        capture: crate::browser_annotations::Capture,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        png: Option<WirePng>,
    },
    BrowserCaptureImage {
        thread: ThreadId,
        hash: String,
    },
    BrowserProtect {
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
        protection: crate::browser::Protection,
    },
    BrowserRelease {
        thread: ThreadId,
        owner: crate::browser::Owner,
        lease: crate::browser::Lease,
    },
    BrowserReclaim {
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
    },
    BrowserReclaimed {
        thread: ThreadId,
        owner: crate::browser::Owner,
        lease: crate::browser::Lease,
        released: bool,
    },
    BrowserPage {
        thread: ThreadId,
        owner: crate::browser::Owner,
        page: crate::browser::PageState,
    },
    BrowserSettled {
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
        revision: u64,
    },
    BrowserInput {
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
    },
    BrowserAttach {
        thread: ThreadId,
    },
    Browser {
        thread: ThreadId,
        action: crate::browser::Action,
    },
    Open {
        provider: Provider,
        workspace: WireChoice,
    },
    /// A Draft's first prompt: the Thread is created by sending it.
    Bootstrap {
        provider: Provider,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<String>,
        /// The account the Thread is pinned to from its first Session (ADR
        /// 0055); none follows its provider's active account. A Server that
        /// welcomes with `Capability::BootstrapAccount` reads it; any other
        /// ignores it, so a window sends one only there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<WireAccount>,
        workspace: WireChoice,
        prompt: String,
        /// Retired with Groups: never sent, and ignored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<GroupId>,
        /// Retired with Groups: never sent, and ignored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_group_with: Option<ThreadId>,
    },
    /// Take back a `bootstrap` still starting: no Thread is left of it,
    /// and that command is answered by this one's reply.
    CancelBootstrap {
        request: u64,
    },
    /// `prompt_id`: the window's id for this prompt
    /// (`prompt_queue::mint_prompt_id`). A Server that welcomes with
    /// `Capability::PromptIds` hands the prompt to its provider under it,
    /// and takes a second `send` or `queue` with an id it has taken as the
    /// first, sending nothing again: a window resends what a restart cut
    /// off (ADR 0054). Any other Server ignores it.
    Send {
        thread: ThreadId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_id: Option<String>,
    },
    /// `prompt_id`: as `send`'s. A Server older than `follow_up` steers
    /// either way.
    Queue {
        thread: ThreadId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_id: Option<String>,
        #[serde(default, skip_serializing_if = "FollowUp::is_steer")]
        follow_up: FollowUp,
    },
    Unqueue {
        thread: ThreadId,
    },
    CancelQueued {
        thread: ThreadId,
        restore: bool,
        /// Up's edit: the prompt goes back ahead of the Composer's draft.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        edit: bool,
        /// The prompt to take back (`QueueItem::id`); none takes the latest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<String>,
    },
    /// Send the queued prompt `item` names next (`QueueItem::id`):
    /// `Engine::send_queued_now`.
    SendQueuedNow {
        thread: ThreadId,
        item: String,
    },
    /// Hand a prompt the provider gave back to the Composer
    /// (`ThreadState::recovered`): it leaves the Thread.
    TakeRecovered {
        thread: ThreadId,
    },
    /// Go back to before the prompt `prompt` names (its `Block::prompt_id`):
    /// it and everything after it leave the conversation. `files` restores
    /// the files its provider checkpointed to how they were then; `edit`
    /// hands the prompt back to the Composer (`TakeRecovered`). The reply
    /// says only whether the rewind was asked for: the provider's answer
    /// arrives as the cut, or as a Notice saying why not.
    Rewind {
        thread: ThreadId,
        prompt: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        files: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        edit: bool,
    },
    /// A new Thread holding this one's conversation up to the prompt
    /// `prompt` names, without it — all of it when there is none — and
    /// `draft` in its Composer. The reply says only whether the fork was
    /// asked for: the new Thread opens, focused, once the agent answers.
    Fork {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        draft: Option<String>,
    },
    /// Up or Down through the Thread's sent prompts.
    Recall {
        thread: ThreadId,
        direction: WireDirection,
        draft: String,
    },
    Interrupt {
        thread: ThreadId,
    },
    /// Stop one Subagent, named by its `WireSubject` key; Main's turn and
    /// the other Subagents run on.
    StopSubagent {
        thread: ThreadId,
        key: String,
    },
    /// Names the handle the client drew: a request id is unique only
    /// within one provider process.
    Answer {
        thread: ThreadId,
        handle: WireHandle,
        answer: WireAnswer,
    },
    Control {
        thread: ThreadId,
        control: WireControl,
    },
    SetModel {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    SetEffort {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    /// Pin a Thread to `account` from its next turn (ADR 0055); none
    /// clears the pin, and it follows its provider's active account again.
    PinAccount {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<WireAccount>,
    },
    SetProvider {
        thread: ThreadId,
        provider: Provider,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// Start a fresh native conversation for a Thread whose provider can no
    /// longer resume its own (`ThreadState::resume_lost`).
    StartFresh {
        thread: ThreadId,
    },
    Snooze {
        thread: ThreadId,
        until: Option<std::time::SystemTime>,
    },
    Rename {
        thread: ThreadId,
        title: String,
    },
    Park {
        thread: ThreadId,
    },
    Revive {
        thread: ThreadId,
    },
    /// Retired with Groups: answered `unsupported`.
    ReviveGroup {
        group: GroupId,
    },
    Delete {
        thread: ThreadId,
    },
    Import {
        path: PathBuf,
    },
    /// Retired with Groups: answered `unsupported`.
    Group {
        change: WireGroupChange,
    },
    /// Retired with Groups: answered `unsupported`.
    Layout {
        group: GroupId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tree: Option<crate::layout::Tree>,
    },
    Project {
        action: ProjectAction,
    },
    /// A Factory command (ADR 0037), as a window asks it.
    Task {
        action: TaskAction,
    },
    /// A Workflow authoring command (ADR 0037, #221), as a window asks it.
    Workflow {
        action: WorkflowAction,
    },
    /// What the operator's `gh` login lists for a GitHub start's pickers
    /// (#225), read where the Server runs. Replied `names`.
    GitHub {
        ask: GitHubAsk,
    },
    /// A Project's Coordinator and its proposals (#224), as a window asks.
    Coordinator {
        action: CoordinatorAction,
    },
    Notice {
        action: NoticeAction,
    },
    /// Settings changed on disk: reread them for the next Session.
    SettingsChanged,
    /// The Server's own defaults (`ServerDefaults`): read from its
    /// `settings.json`, or, with `set`, written there and read back. Either
    /// way replied `server_defaults`, as the file now says.
    ServerDefaults {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set: Option<crate::settings::ServerDefaults>,
    },
    /// What the provider CLIs are on the machine the Server runs on, and
    /// the one update that would replace one of them.
    Cli {
        action: CliAction,
    },
    /// A provider's CLI was replaced on disk: its Sessions restart on the
    /// new release as they idle, and its models are asked for again.
    CliReplaced {
        provider: Provider,
    },
    /// Sign `provider`'s CLI in on the machine the Server runs on, a step
    /// at a time (ADR 0051): the CLI's own sign-in runs there, and only the
    /// client that started one finishes or cancels it.
    SignIn {
        provider: Provider,
        step: SignInStep,
    },
    /// The accounts the Server's machine holds a credential for (ADR 0055),
    /// a step at a time. Only a window asks it: no API method reaches it,
    /// since `take` answers with a token.
    Accounts {
        step: AccountsStep,
    },
    /// Git's worktree list for a Thread's repo, read `age_ms` before it was
    /// sent: a binding follows its agent into a worktree it made.
    WorktreesListed {
        thread: ThreadId,
        listed: Vec<PathBuf>,
        age_ms: u64,
    },
    /// Read an evicted Subagent's history back from the log; `retry`
    /// forgets a failed read first.
    LoadSubject {
        thread: ThreadId,
        subject: WireSubject,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        retry: bool,
    },
    /// Main's whole transcript as plain text, replayed from the log under
    /// no Block limit: what Copy conversation copies once a window's view
    /// dropped its earliest Blocks (ADR 0049). Replied `text`.
    ReadTranscript {
        thread: ThreadId,
    },
    /// The Subject a window's Pane shows: its Decisions are the ones read
    /// when the window is looked at.
    ShowSubject {
        thread: ThreadId,
        subject: WireSubject,
    },
    /// A line Ferrite itself says in a Thread's Pane.
    Say {
        thread: ThreadId,
        text: String,
    },
    SearchFiles {
        thread: ThreadId,
        query: String,
    },
    /// The Thread this window's focused Pane shows while the window has the
    /// operator's focus; none once it lost it (a Thread's `focused` in the
    /// API, ADR 0030). Only a Server hears it: it names the window.
    Focused {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread: Option<ThreadId>,
    },
    /// Whether this window's Composer for a Thread holds text not yet sent
    /// (a Thread's `draft` in the API). Only a Server hears it.
    Composing {
        thread: ThreadId,
        unsent: bool,
    },
    /// A directory's entries on the Server's computer, `~` its home: how a
    /// window on a machine browses the machine's folders (ADR 0026).
    /// Replied `listing`.
    ListDir {
        path: PathBuf,
    },
    /// What a Project's repo holds for a Draft's workspace chip, read by
    /// git on the Server's computer: how a window holding a machine offers the
    /// machine's worktrees and branches (ADR 0026). Replied `repo_listing`.
    ListRepo {
        project: ProjectId,
    },
    /// How loaded the Server's computer is, read there. Replied
    /// `machine_load`.
    MachineLoad,
    /// Which repository each of the Server's Projects is, read where it
    /// runs: how a window finds a Project's counterpart on a machine
    /// (ADR 0048). Replied `repositories`.
    Repositories,
    /// The commands `provider`'s CLI on the Server's computer finds in
    /// `cwd`, there: what a Draft's `/` menu and a Step's skills list
    /// before a Session runs (ADR 0049). Replied `commands`.
    ListCommands {
        provider: Provider,
        cwd: PathBuf,
    },
    /// The provider sessions on the Server's computer to import, newest
    /// first, at most `cap` (ADR 0022, 0049). Replied `sessions`.
    ListSessions {
        cap: usize,
    },
    /// What the provider CLIs on the Server's computer spent, from their
    /// history files there, as far as it has counted. Asking starts a read
    /// of what is new, so a count with files `unread` is asked for again.
    /// Replied `usage_history`.
    UsageHistory,
    /// A review's git scope of the checkout at `path`, read by git on the
    /// Server's computer (ADR 0021). Replied `diff`: what a window from
    /// before `review_read` reviews with.
    ReviewDiff {
        path: PathBuf,
        scope: WireScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
    },
    /// A review's scope of the checkout at `path`, read by the review core
    /// on the Server's computer: how a window reviews a Thread's checkout,
    /// on this computer or a machine (ADR 0021). Replied `review`.
    ReviewRead {
        path: PathBuf,
        scope: WireScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        /// With `commit`, the oldest commit of a run of them: the scope is
        /// the run's changes together. Absent for one commit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    /// The published diff of one pull request in `path`'s repository. Replied `review`.
    ReviewPullRequestDiff {
        path: PathBuf,
        number: u64,
        /// That pull request's address, which names its repository: a
        /// fork's clone has two.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    /// The branch's commits since its base at `path`, for a review's
    /// commits scope (ADR 0021). Replied `commits`.
    ListCommits {
        path: PathBuf,
    },
    /// Files and lines matching `query` in the checkout at `path`, from
    /// the Server's search index of it (ADR 0021). Replied `found`.
    SearchRepo {
        path: PathBuf,
        query: String,
    },
    /// The worktree file `file` (relative) of the checkout at `path`, for
    /// a review's file view (ADR 0021). Replied `text`.
    ReadFile {
        path: PathBuf,
        file: String,
    },
    /// The pull request of the branch checked out at `path`, whole, as its
    /// forge's CLI reads it for a review (ADR 0021). Replied
    /// `review_pull_request`.
    ReviewPullRequest {
        path: PathBuf,
        /// Pull request `number` of the checkout's repository instead of
        /// the branch's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u64>,
        /// That pull request's address, which names its repository: a
        /// fork's clone has two.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    /// `write` done once by `gh`, from the checkout at `path`, to the pull
    /// request at `url`. Replied `changed`, or refused in `gh`'s words.
    WritePullRequest {
        path: PathBuf,
        url: String,
        write: crate::pull_request::PrWrite,
    },
    /// The end of the log of the failed check whose run `url` opens, read
    /// from the checkout at `path`. Replied `check_log`.
    ReadCheckLog {
        path: PathBuf,
        url: String,
    },
    /// The pull requests of the repository the checkout at `path` belongs
    /// to, the newest first, as `filter` admits them. Replied
    /// `review_pull_requests`.
    ListPullRequests {
        path: PathBuf,
        #[serde(default)]
        filter: review::WirePrFilter,
    },
    /// Every file of the checkout at `path`, for a review's all-files
    /// list (ADR 0021). Replied `all_files`.
    ListFiles {
        path: PathBuf,
    },
    /// The branches a review's branch scope can read the checkout at
    /// `path` against, and the base it reads against now (ADR 0021).
    /// Replied `bases`.
    ListBases {
        path: PathBuf,
    },
    /// Make `base` (a branch, or any revision git resolves) the base the
    /// branch scope reads the checkout at `path` against: reviewr's
    /// per-worktree pick (ADR 0021). Replied `changed`.
    PickBase {
        path: PathBuf,
        base: String,
    },
    /// The PR of the branch checked out at `path`, read by `gh` on the
    /// Server's computer, where the checkout is: what a Thread row's PR
    /// label says. Replied `pull_request`.
    PullRequest {
        path: PathBuf,
    },
    /// Watch the PR at `url` for `thread`'s agent, or stop watching it,
    /// as T3 Code's details card and PR menu do (ADR 0046). A new watch
    /// is read fresh first, so a PR already merged or closed is refused.
    /// Replied `pr_watch`.
    WatchPr {
        thread: ThreadId,
        url: String,
        watching: bool,
    },
    /// Cancel `thread`'s Delegate `delegate` as `delegate.cancel` does
    /// (ADR 0047): the operator's press on its Lineage row. Only a Server
    /// follows Delegates. Replied `changed`.
    CancelDelegate {
        thread: ThreadId,
        delegate: crate::delegate::DelegateId,
    },
    /// The servers `thread`'s agent has listening on the Server's
    /// computer, read now. Replied `local_servers`.
    LocalServers {
        thread: ThreadId,
    },
    Restart {
        when: When,
    },
    Stop {
        when: When,
    },
    #[serde(other)]
    Unknown,
}

impl Op {
    /// The Thread this act is on, if it names one. Every act is listed, so
    /// a new one is placed here on purpose.
    pub fn thread(&self) -> Option<ThreadId> {
        match self {
            Op::BrowserDispatch { thread, .. }
            | Op::BrowserCapture { thread, .. }
            | Op::BrowserCaptureImage { thread, .. }
            | Op::BrowserProtect { thread, .. }
            | Op::BrowserRelease { thread, .. }
            | Op::BrowserReclaim { thread, .. }
            | Op::BrowserReclaimed { thread, .. }
            | Op::BrowserPage { thread, .. }
            | Op::BrowserSettled { thread, .. }
            | Op::BrowserInput { thread, .. }
            | Op::BrowserAttach { thread }
            | Op::Browser { thread, .. }
            | Op::Send { thread, .. }
            | Op::Queue { thread, .. }
            | Op::Unqueue { thread, .. }
            | Op::CancelQueued { thread, .. }
            | Op::SendQueuedNow { thread, .. }
            | Op::TakeRecovered { thread, .. }
            | Op::Rewind { thread, .. }
            | Op::Fork { thread, .. }
            | Op::Recall { thread, .. }
            | Op::Interrupt { thread, .. }
            | Op::StopSubagent { thread, .. }
            | Op::Answer { thread, .. }
            | Op::Control { thread, .. }
            | Op::SetModel { thread, .. }
            | Op::SetEffort { thread, .. }
            | Op::PinAccount { thread, .. }
            | Op::SetProvider { thread, .. }
            | Op::StartFresh { thread, .. }
            | Op::Snooze { thread, .. }
            | Op::Rename { thread, .. }
            | Op::Park { thread, .. }
            | Op::Revive { thread, .. }
            | Op::Delete { thread, .. }
            | Op::WorktreesListed { thread, .. }
            | Op::LoadSubject { thread, .. }
            | Op::ReadTranscript { thread }
            | Op::ShowSubject { thread, .. }
            | Op::Say { thread, .. }
            | Op::SearchFiles { thread, .. }
            | Op::WatchPr { thread, .. }
            | Op::CancelDelegate { thread, .. }
            | Op::LocalServers { thread }
            | Op::Composing { thread, .. } => Some(*thread),
            Op::Open { .. }
            | Op::Bootstrap { .. }
            | Op::CancelBootstrap { .. }
            | Op::ReviveGroup { .. }
            | Op::Import { .. }
            | Op::Group { .. }
            | Op::Layout { .. }
            | Op::Project { .. }
            | Op::Task { .. }
            | Op::Workflow { .. }
            | Op::GitHub { .. }
            | Op::Coordinator { .. }
            | Op::Notice { .. }
            | Op::SettingsChanged
            | Op::ServerDefaults { .. }
            | Op::Cli { .. }
            | Op::CliReplaced { .. }
            | Op::SignIn { .. }
            | Op::Accounts { .. }
            | Op::Focused { .. }
            | Op::ListDir { .. }
            | Op::FileOperation { .. }
            | Op::Attachment { .. }
            | Op::Tree { .. }
            | Op::Changes { .. }
            | Op::Search { .. }
            | Op::ListRepo { .. }
            | Op::MachineLoad
            | Op::Repositories
            | Op::ListCommands { .. }
            | Op::ListSessions { .. }
            | Op::UsageHistory
            | Op::ReviewDiff { .. }
            | Op::ReviewRead { .. }
            | Op::ReviewPullRequestDiff { .. }
            | Op::ListCommits { .. }
            | Op::SearchRepo { .. }
            | Op::ReadFile { .. }
            | Op::ReviewPullRequest { .. }
            | Op::WritePullRequest { .. }
            | Op::ReadCheckLog { .. }
            | Op::ListPullRequests { .. }
            | Op::ListFiles { .. }
            | Op::ListBases { .. }
            | Op::PickBase { .. }
            | Op::PullRequest { .. }
            | Op::Restart { .. }
            | Op::Stop { .. }
            | Op::Unknown => None,
        }
    }

    /// Whether this act is done all the same once the window that asked it
    /// has closed: it changes a Thread, a Project or the machine. The rest
    /// says something of the window itself, hands it something, or only
    /// answers it. Every act is listed, so a new one is placed here on
    /// purpose.
    pub fn outlives_its_window(&self) -> bool {
        match self {
            Op::Open { .. }
            | Op::Bootstrap { .. }
            | Op::CancelBootstrap { .. }
            | Op::Send { .. }
            | Op::Queue { .. }
            | Op::CancelQueued { .. }
            | Op::SendQueuedNow { .. }
            | Op::Rewind { .. }
            | Op::Fork { .. }
            | Op::Interrupt { .. }
            | Op::StopSubagent { .. }
            | Op::Answer { .. }
            | Op::Control { .. }
            | Op::SetModel { .. }
            | Op::SetEffort { .. }
            | Op::PinAccount { .. }
            | Op::SetProvider { .. }
            | Op::StartFresh { .. }
            | Op::Snooze { .. }
            | Op::Rename { .. }
            | Op::Park { .. }
            | Op::Revive { .. }
            | Op::ReviveGroup { .. }
            | Op::Delete { .. }
            | Op::Import { .. }
            | Op::Group { .. }
            | Op::Layout { .. }
            | Op::Project { .. }
            | Op::Task { .. }
            | Op::Workflow { .. }
            | Op::Coordinator { .. }
            | Op::Notice { .. }
            | Op::SettingsChanged
            | Op::ServerDefaults { .. }
            | Op::Cli { .. }
            | Op::CliReplaced { .. }
            | Op::WorktreesListed { .. }
            | Op::Say { .. }
            | Op::FileOperation { .. }
            | Op::Changes { .. }
            | Op::WritePullRequest { .. }
            | Op::PickBase { .. }
            | Op::WatchPr { .. }
            | Op::CancelDelegate { .. }
            | Op::Restart { .. }
            | Op::Stop { .. } => true,
            // One that takes text back for its Composer would lose it.
            Op::Unqueue { .. } | Op::TakeRecovered { .. } | Op::Recall { .. } => false,
            // The rest of a sign-in or a new account is the window's to do.
            Op::SignIn { .. } => false,
            Op::Accounts { step } => matches!(
                step,
                AccountsStep::Put { .. } | AccountsStep::Remove { .. } | AccountsStep::Activate { .. }
            ),
            Op::Focused { .. }
            | Op::Composing { .. }
            | Op::ShowSubject { .. }
            | Op::LoadSubject { .. }
            | Op::Attachment { .. }
            | Op::Tree { .. }
            | Op::BrowserDispatch { .. }
            | Op::BrowserCapture { .. }
            | Op::BrowserCaptureImage { .. }
            | Op::BrowserProtect { .. }
            | Op::BrowserRelease { .. }
            | Op::BrowserReclaim { .. }
            | Op::BrowserReclaimed { .. }
            | Op::BrowserPage { .. }
            | Op::BrowserSettled { .. }
            | Op::BrowserInput { .. }
            | Op::BrowserAttach { .. }
            | Op::Browser { .. }
            | Op::GitHub { .. }
            | Op::ListDir { .. }
            | Op::Search { .. }
            | Op::SearchFiles { .. }
            | Op::ReadTranscript { .. }
            | Op::ListRepo { .. }
            | Op::MachineLoad
            | Op::Repositories
            | Op::ListCommands { .. }
            | Op::ListSessions { .. }
            | Op::UsageHistory
            | Op::ReviewDiff { .. }
            | Op::ReviewRead { .. }
            | Op::ReviewPullRequestDiff { .. }
            | Op::ListCommits { .. }
            | Op::SearchRepo { .. }
            | Op::ReadFile { .. }
            | Op::ReviewPullRequest { .. }
            | Op::ReadCheckLog { .. }
            | Op::ListPullRequests { .. }
            | Op::ListFiles { .. }
            | Op::ListBases { .. }
            | Op::PullRequest { .. }
            | Op::LocalServers { .. }
            | Op::Unknown => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireDirection {
    Older,
    Newer,
    #[serde(other)]
    Unknown,
}

/// What a `review_read` (or `review_diff`) reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireScope {
    Uncommitted,
    Branch,
    /// The command's `commit`.
    Commit,
    /// Since the checkout's snapshot when its latest turn began.
    LastTurn,
    #[serde(other)]
    Unknown,
}

impl Op {
    pub fn review_read(path: &Path, read: &Read) -> Op {
        let (scope, commit, since) = match read {
            Read::Uncommitted => (WireScope::Uncommitted, None, None),
            Read::Branch => (WireScope::Branch, None, None),
            Read::LastTurn => (WireScope::LastTurn, None, None),
            Read::Commits(pick) => (
                WireScope::Commit,
                Some(pick.newest.clone()),
                (!pick.is_single()).then(|| pick.oldest.clone()),
            ),
        };
        Op::ReviewRead {
            path: path.to_path_buf(),
            scope,
            commit,
            since,
        }
    }

    /// The `review_diff` a Server from before `review_read` reads `read`
    /// with, unless it cannot: a last turn, or a run of commits.
    pub fn review_diff(path: &Path, read: &Read) -> Option<Op> {
        let (scope, commit) = match read {
            Read::Uncommitted => (WireScope::Uncommitted, None),
            Read::Branch => (WireScope::Branch, None),
            Read::Commits(pick) if pick.is_single() => {
                (WireScope::Commit, Some(pick.newest.clone()))
            }
            Read::LastTurn | Read::Commits(_) => return None,
        };
        Some(Op::ReviewDiff {
            path: path.to_path_buf(),
            scope,
            commit,
        })
    }
}

impl WireScope {
    /// The read it names, unless this Server does not know it (or a
    /// commit scope names no commit id: never an option or a revision
    /// range). `since`, the oldest of a run of commits, must be an id too.
    pub fn read(self, commit: Option<String>, since: Option<String>) -> Option<Read> {
        let is_id = |id: &str| !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit());
        match (self, commit) {
            (WireScope::Uncommitted, _) => Some(Read::Uncommitted),
            (WireScope::Branch, _) => Some(Read::Branch),
            (WireScope::LastTurn, _) => Some(Read::LastTurn),
            (WireScope::Commit, Some(newest)) if is_id(&newest) => match since {
                None => Some(Read::Commits(CommitPick::single(&newest))),
                Some(oldest) if is_id(&oldest) => {
                    Some(Read::Commits(CommitPick { oldest, newest }))
                }
                Some(_) => None,
            },
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// Once no agent works, nothing is queued and no Decision waits.
    Idle,
    Now,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireChoice {
    Main {
        checkout: PathBuf,
    },
    Branch {
        checkout: PathBuf,
        branch: String,
    },
    NewBranch {
        checkout: PathBuf,
    },
    NewWorktree {
        repo: PathBuf,
    },
    ExistingWorktree {
        repo: PathBuf,
        path: PathBuf,
    },
    NamedWorktree {
        repo: PathBuf,
        branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireControl {
    RefreshContext,
    RefreshMcp,
    ReconnectMcp {
        server: String,
    },
    LoginMcp {
        server: String,
    },
    ReloadMcp,
    StopTask {
        id: String,
    },
    BackgroundTasks,
    SetPermissionMode {
        mode: String,
    },
    #[serde(other)]
    Unknown,
}

/// A Group's number. Groups are gone; generation 1 still spells the
/// commands and messages that named one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GroupId(u64);

impl GroupId {
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

/// Retired with Groups: `Op::Group`'s change, decoded and refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGroupChange {
    Create {
        first: ThreadId,
        second: ThreadId,
    },
    Join {
        thread: ThreadId,
        group: GroupId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    Include {
        thread: ThreadId,
        group: GroupId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    Leave {
        thread: ThreadId,
    },
    ReorderMember {
        group: GroupId,
        thread: ThreadId,
        index: usize,
    },
    MoveGroup {
        group: GroupId,
        index: usize,
    },
    Rename {
        group: GroupId,
        title: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectAction {
    Register {
        roots: Vec<PathBuf>,
    },
    AddDirectories {
        project: ProjectId,
        roots: Vec<PathBuf>,
    },
    ReplaceDirectory {
        project: ProjectId,
        index: usize,
        root: PathBuf,
    },
    RemoveDirectory {
        project: ProjectId,
        index: usize,
    },
    Remove {
        project: ProjectId,
    },
    Rename {
        project: ProjectId,
        title: String,
    },
    #[serde(other)]
    Unknown,
}

/// What a window asks of a Project's Factory (ADR 0037).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskAction {
    /// A Task with these instructions: one-off, or on `workflow`'s
    /// latest saved version. `request` names the ask, so asking again is
    /// the same Task.
    Start {
        project: ProjectId,
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workflow: Option<String>,
        /// Its pull request: `owner/repository#number` or a URL (#223).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pr: Option<String>,
    },
    Stop {
        task: String,
    },
    Resume {
        task: String,
    },
    Delete {
        task: String,
    },
    /// Answer the Task's question (`question`, its id).
    Answer {
        task: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<u64>,
    },
    Approve {
        task: String,
    },
    /// Rework with `feedback`, to `to` (the Workflow's recipient when
    /// none).
    Rework {
        task: String,
        feedback: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<crate::factory_board::Destination>,
    },
    /// One Task's direction; the saved Workflow is unchanged.
    Redirect {
        task: String,
        direction: crate::factory_board::Override,
    },
    /// The Completed column's Clear: the Project's Completed Tasks go to
    /// its Archive (#226).
    Clear {
        project: ProjectId,
    },
    #[serde(other)]
    Unknown,
}

/// What a window asks of a Project's Workflows (ADR 0037, #221).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkflowAction {
    Create {
        project: ProjectId,
        template: crate::factory_board::Template,
    },
    Rename {
        workflow: String,
        name: String,
    },
    AddStep {
        workflow: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    EditStep {
        workflow: String,
        step: String,
        change: crate::factory_board::StepChange,
    },
    MoveStep {
        workflow: String,
        step: String,
        to: usize,
    },
    DeleteStep {
        workflow: String,
        step: String,
    },
    /// Save the draft as the next version. `skills` are the ones this
    /// window found installed, per Provider, so the Server can flag a
    /// missing one too.
    Save {
        workflow: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<(crate::provider::Provider, Vec<String>)>,
    },
    /// Who approves the draft's results, and what follows (#222).
    EditApproval {
        workflow: String,
        change: crate::factory_board::ApprovalChange,
    },
    /// How the draft's Tasks start (#225), whole.
    EditStart {
        workflow: String,
        start: crate::factory_board::Start,
    },
    /// Turn automatic starts on, pause, resume or off.
    Automation {
        workflow: String,
        turn: crate::factory_board::Turn,
    },
    /// Take what already matched when a GitHub start was turned on, or
    /// pass it over.
    Backlog {
        workflow: String,
        take: bool,
    },
    #[serde(other)]
    Unknown,
}

/// What a window asks of a Project's Coordinator (#224).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CoordinatorAction {
    /// The operator's words; the Coordinator starts on the first.
    Say {
        project: ProjectId,
        text: String,
    },
    /// Its Provider, model and effort, from its next turn.
    Agent {
        project: ProjectId,
        agent: crate::factory_board::Agent,
    },
    /// Run a proposal's act as the operator's. `skills`, as a save's are.
    Accept {
        proposal: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<(Provider, Vec<String>)>,
    },
    Dismiss {
        proposal: String,
    },
    #[serde(other)]
    Unknown,
}

/// What a `cli` command asks of the machine the Server runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CliAction {
    /// Which copy of each CLI the machine runs.
    Versions,
    /// `Versions`, and what the registry says is newest. Reaches the
    /// network from that machine.
    Check,
    /// Install the newest release of `provider`'s CLI on that machine.
    Update {
        provider: Provider,
    },
    #[serde(other)]
    Unknown,
}

/// One step of a `sign_in` (ADR 0051), each answered by one reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignInStep {
    /// Whether the CLI is signed in there. Replied `sign_in_status`.
    Status,
    /// End any sign-in of the provider running there and start the CLI's
    /// own. Replied `sign_in_page` once the CLI says where to sign in.
    Start,
    /// Hand the CLI the code its page showed, when it reads one, and wait
    /// for it to end signed in. Replied `signed_in`.
    Finish {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<Withheld>,
    },
    /// Stop the CLI and all it started. Replied `changed`: whether one of
    /// this client's was running.
    Cancel,
    #[serde(other)]
    Unknown,
}

/// One step of an `accounts` (ADR 0055), each answered by one reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountsStep {
    /// The accounts held there. Replied `held_accounts`.
    List,
    /// End any account being added there and start `claude setup-token`
    /// for an account the operator calls `name`. Replied `sign_in_page`
    /// once the CLI says where to sign in. A Server before `name` ignores
    /// it and adds the account unnamed.
    Start {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Hand the CLI the code its page showed and keep the token it makes,
    /// under a new id. Replied `account_added`, or `code_refused`.
    Finish {
        code: Withheld,
    },
    /// Stop the CLI and all it started. Replied `changed`.
    Cancel,
    /// An account's token, for the window to put on another machine.
    /// Replied `account_token`.
    Take {
        id: crate::account::AccountId,
    },
    /// Keep `token` as the account `id`, unless its record there changed
    /// later. Replied `changed`: whether it was kept.
    Put {
        id: crate::account::AccountId,
        provider: Provider,
        #[serde(default)]
        label: crate::account::AccountLabel,
        /// When the token was made, in milliseconds since the epoch.
        made_ms: i64,
        token: Withheld,
        /// When its record last changed, as the window carries it from
        /// another machine. Absent: now, a change made there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changed_ms: Option<i64>,
        /// Present for an Endpoint (ADR 0056), whose `token` is its key:
        /// where it is and what it serves. Absent: a subscription. A
        /// Server before Endpoints ignores it, so a window puts one only
        /// on a Server that welcomes with `endpoints`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint: Option<WireEndpoint>,
    },
    /// Remove the account there: its token is deleted, its Sessions there
    /// end, and a marker of the removal stays so it reaches every machine.
    /// Replied `changed`: whether it was taken.
    Remove {
        id: crate::account::AccountId,
        /// When it was removed, as the window carries it from another
        /// machine, which marks it removed there even if never held.
        /// Absent: now, and only an account held there is removed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        changed_ms: Option<i64>,
    },
    /// Make `account` `provider`'s active one there, unless a later
    /// setting stands: what each Thread that pins none runs on from its
    /// next turn. `cli` is each machine's own sign-in. Replied `changed`.
    Activate {
        provider: Provider,
        account: WireAccount,
        /// When it was set, as the window carries it from another machine.
        /// Absent: now, a change made there, and a held account it does
        /// not hold is refused by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set_ms: Option<i64>,
    },
    /// End any account being added there and start `claude setup-token`
    /// for a new token of the account `id`, which `finish` keeps in its
    /// place. Replied `sign_in_page`. A Server before it answers
    /// `unsupported`.
    Renew {
        id: crate::account::AccountId,
    },
    /// Read the usage of each account that can run there and whose last
    /// try is five minutes old: Settings › Accounts or Usage opened.
    /// Replied `changed`: whether a read started. A Server before it
    /// answers `unsupported`.
    ReadUsage,
    /// Whose `address` is, as that computer tells from its own addresses,
    /// asking nothing of what listens there (ADR 0057). Replied `whose`. A
    /// Server before it answers `unsupported`.
    Whose {
        address: String,
    },
    /// Find the model servers listening on that computer (ADR 0058),
    /// asking each port it listens on at loopback, with no key, what it
    /// serves. Replied `servers_found`. A Server before it answers `unsupported`,
    /// which a window counts as none found.
    Find,
    /// Hold the model server the operator hosts at `address` as the
    /// Endpoint `name` (ADR 0056), its name made lowercase words joined by
    /// hyphens, once it answers what it serves, with this Server as its
    /// home (ADR 0057). A blank or absent `key` is kept as the word `none`.
    /// `context` is its context window in tokens; `hosting`, how its home
    /// runs it. A name held already is refused. Replied `endpoint`, or
    /// refused in words a sheet shows as they are: `unreached` when the
    /// address did not answer from there, naming that computer when the
    /// address is its own. A Server before it answers `unsupported`.
    Connect {
        name: String,
        address: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<Withheld>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hosting: Option<WireHosting>,
    },
    /// Ask the Endpoint `id` again what it serves, and keep the list.
    /// Replied `endpoint`. A Server before it answers `unsupported`.
    Refresh {
        id: crate::account::AccountId,
    },
    /// Change the Endpoint `id` this Server is home to (ADR 0057): its
    /// address, its key (a blank or absent one keeps the key it has), its
    /// context window, and how it is hosted, all as given, asked again as
    /// a new one is. Replied `endpoint`, or refused in words. A Server
    /// before it answers `unsupported`.
    Edit {
        id: crate::account::AccountId,
        address: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<Withheld>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<u32>,
        hosting: WireHosting,
    },
    #[serde(other)]
    Unknown,
}

/// Where an Endpoint is and what it serves, as its record says (ADR 0056):
/// never its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEndpoint {
    /// `http(s)://host[:port]`, without `/v1`.
    pub address: String,
    /// The model ids it served when last asked.
    #[serde(default)]
    pub models: Vec<String>,
    /// Its context window in tokens, when the operator gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    /// The Server that keeps it, and decides its wake, rest and slots.
    pub home: crate::server::ServerId,
}

/// An Endpoint a machine holds, as a window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHeldEndpoint {
    pub id: crate::account::AccountId,
    #[serde(flatten)]
    pub endpoint: WireEndpoint,
    /// When it was added, in milliseconds since the epoch.
    pub made_ms: i64,
    /// When its record last changed.
    pub changed_ms: i64,
    /// How its home runs it: told by its home alone, never carried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosting: Option<WireHosting>,
    /// What its server said of itself when its home last asked: told by
    /// its home alone, and only what it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported: Option<WireReported>,
    /// Where its server stands toward being rested: told by its home
    /// alone, while it knows (ADR 0058).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resting: Option<crate::endpoint::Resting>,
}

/// What an Endpoint's server said of itself (`Reported`), as its home
/// tells it and keeps it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireReported {
    /// Which server it is: a kind this build does not know is none.
    #[serde(default, with = "crate::endpoint::kind_on_the_wire", skip_serializing_if = "Option::is_none")]
    pub kind: Option<crate::endpoint::Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<u32>,
    /// Ferrite can have it unload its models (ADR 0058).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unloads: bool,
}

impl From<WireReported> for crate::endpoint::Reported {
    fn from(reported: WireReported) -> Self {
        Self {
            kind: reported.kind,
            context: reported.context.filter(|context| *context > 0),
            slots: reported.slots.and_then(std::num::NonZeroU32::new),
            unloads: reported.unloads,
        }
    }
}

impl From<crate::endpoint::Reported> for WireReported {
    fn from(reported: crate::endpoint::Reported) -> Self {
        Self {
            kind: reported.kind,
            context: reported.context,
            slots: reported.slots.map(std::num::NonZeroU32::get),
            unloads: reported.unloads,
        }
    }
}

/// How an Endpoint's home runs it (ADR 0057), as the operator types it:
/// `Hosting::parse` makes it whole or refuses it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHosting {
    /// How many Sessions use it at once; absent, as many as its server
    /// says it serves (`reported`), else no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<u32>,
    /// The home's shell line that starts its server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// The home's shell line that stops it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// How long it is unused before `stop` runs, or its models unload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
    /// Ferrite has it unload its models once idle, and no command runs
    /// (ADR 0058). A Server before it takes the idle minutes alone, and
    /// refuses them as needing a stop command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unloads: bool,
}

impl WireHosting {
    /// The hosting it says, or why it is none: a server Ferrite unloads
    /// runs none of the operator's commands.
    pub fn to_core(&self) -> Result<crate::endpoint::Hosting, String> {
        use crate::endpoint::Hosting;
        let typed = |line: &Option<String>| line.as_deref().is_some_and(|line| !line.trim().is_empty());
        match self.unloads {
            true if typed(&self.start) || typed(&self.stop) => {
                Err("Ferrite frees the GPU itself, with no start or stop command: give one or the other.".into())
            }
            true => Hosting::unloading(self.slots, self.idle_minutes),
            false => Hosting::parse(self.slots, self.start.as_deref(), self.stop.as_deref(), self.idle_minutes),
        }
    }
}

impl From<&crate::endpoint::Hosting> for WireHosting {
    fn from(hosting: &crate::endpoint::Hosting) -> Self {
        use crate::endpoint::Power;
        let slots = hosting.slots.map(std::num::NonZeroU32::get);
        match &hosting.power {
            None => Self { slots, ..Self::default() },
            Some(Power::Unload { idle_minutes }) => Self {
                slots,
                idle_minutes: Some(idle_minutes.get()),
                unloads: true,
                ..Self::default()
            },
            Some(Power::Commands { start, stop }) => Self {
                slots,
                start: Some(start.to_string()),
                stop: stop.as_ref().map(|stop| stop.command.to_string()),
                idle_minutes: stop.as_ref().map(|stop| stop.idle_minutes.get()),
                unloads: false,
            },
        }
    }
}

/// A provider's active account on a machine, as it was set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireActiveAccount {
    pub provider: Provider,
    pub account: WireAccount,
    /// When it was set, in milliseconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_ms: Option<i64>,
}

/// An account a machine holds, as a window shows it: never its token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHeldAccount {
    pub id: crate::account::AccountId,
    pub provider: Provider,
    #[serde(default)]
    pub label: crate::account::AccountLabel,
    /// When its token was made, in milliseconds since the epoch.
    pub made_ms: i64,
    /// When its token stops working, likewise.
    pub expires_ms: i64,
    /// How its token stands there: this machine's own.
    pub status: WireHeldStatus,
    /// When its record last changed. Absent: when its token was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_ms: Option<i64>,
}

/// An account removed from the set every machine holds, kept as a marker
/// so the removal reaches each one: never with a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRemovedAccount {
    pub id: crate::account::AccountId,
    /// When it was removed, in milliseconds since the epoch.
    pub changed_ms: i64,
}

/// How a held account's token stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireHeldStatus {
    Active,
    /// It expires within the first warning's days.
    Expiring,
    Expired,
    #[serde(other)]
    Unknown,
}

/// A code a sign-in passes on: what the operator pasted, or what the page
/// asks for; or a held account's token. Its `Debug` withholds it, so no
/// log shows one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Withheld(String);

impl Withheld {
    pub fn new(code: impl Into<String>) -> Self {
        Self(code.into())
    }

    /// The code itself, for the one place that hands it on or shows it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Withheld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Withheld")
    }
}

/// The copy of a provider CLI a machine runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliBinary {
    pub version: String,
    pub path: PathBuf,
}

/// One provider's CLI as a machine has it: the copy it runs (none when no
/// copy answers) and, for a `check`, how that compares to the newest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliReport {
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<CliBinary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<CliStatus>,
}

/// What a check found, as it crosses the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CliStatus {
    Missing,
    UpToDate {
        current: String,
    },
    Available {
        current: String,
        latest: String,
        #[serde(default)]
        upgrade: Option<crate::cli_update::Upgrade>,
    },
    #[serde(other)]
    Unknown,
}

impl From<crate::cli_update::Status> for CliStatus {
    fn from(status: crate::cli_update::Status) -> Self {
        use crate::cli_update::Status;
        match status {
            Status::Missing => CliStatus::Missing,
            Status::UpToDate { current } => CliStatus::UpToDate { current },
            Status::Available {
                current,
                latest,
                upgrade,
            } => CliStatus::Available {
                current,
                latest,
                upgrade,
            },
        }
    }
}

impl CliStatus {
    /// The check's finding, or `None` for one this build does not know.
    pub fn known(self) -> Option<crate::cli_update::Status> {
        use crate::cli_update::Status;
        match self {
            CliStatus::Missing => Some(Status::Missing),
            CliStatus::UpToDate { current } => Some(Status::UpToDate { current }),
            CliStatus::Available {
                current,
                latest,
                upgrade,
            } => Some(Status::Available {
                current,
                latest,
                upgrade,
            }),
            CliStatus::Unknown => None,
        }
    }
}

/// What a GitHub start's pickers list (#225).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitHubAsk {
    /// Every repository the login reaches, `owner/name`.
    Repositories,
    Labels {
        repository: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoticeAction {
    Open {
        notice: u64,
    },
    Dismiss {
        notice: u64,
    },
    OpenDecision {
        thread: ThreadId,
        handle: WireHandle,
    },
    DismissDecision {
        thread: ThreadId,
        handle: WireHandle,
    },
    /// Every Notice read, as the bell does when it opens.
    Read,
    Clear,
    /// A focused window has this Thread on screen.
    Seen {
        thread: ThreadId,
    },
    /// The operator marked this Thread unread (`Notifications::mark_unread`).
    Unseen {
        thread: ThreadId,
    },
    #[serde(other)]
    Unknown,
}

// ------------------------------------------------------- server → client

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    BrowserRequest {
        request: u64,
        thread: ThreadId,
        owner: crate::browser::Owner,
        document: crate::browser::Document,
        revision: u64,
        control: crate::browser::Control,
        /// A dispatch-capable server's boot identity. Absent on legacy peers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dispatch: Option<String>,
    },
    Browser {
        thread: ThreadId,
        /// True only for the connection that actually owns this state.
        owned: bool,
        owner: Option<crate::browser::Owner>,
        state: crate::browser::State,
        action: Option<crate::browser::Action>,
    },
    Welcome {
        generation: u32,
        server: ServerInfo,
        boot_id: String,
        #[serde(default)]
        capabilities: Vec<Capability>,
        /// Set when the generations do not meet; the Server then closes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
        /// The Server's clock now, as `at_ms` counts it: a window offsets
        /// every `at_ms` by it, so working timers agree across windows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uptime_ms: Option<u64>,
        /// Which Server this is, on every route to it. Absent from a
        /// Server from before every Server had one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_id: Option<crate::server::ServerId>,
        /// The Server's wall clock now, in milliseconds since the epoch: a
        /// window reads the Server's wall times through the offset it
        /// measures from it (`clock::ServerClock`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        now_ms: Option<i64>,
        /// This Server process, unlike every other: a restart that hands
        /// the boot to its successor keeps `boot_id` and changes this.
        /// Absent from a Server from before restarts did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance: Option<String>,
        /// How long this Server process has run: the executable it runs
        /// is the one on disk then. A restart that hands the boot on keeps
        /// `uptime_ms` and starts this again. Absent from a Server from
        /// before restarts did, whose process runs as long as its boot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance_uptime_ms: Option<u64>,
    },
    Snapshot(Snapshot),
    /// A watched Thread's log, from its start or after `after`.
    History {
        thread: ThreadId,
        after: u64,
        inputs: Vec<WireInput>,
    },
    /// The history is complete up to `seq`; `live` rebuilds what the log
    /// never holds and is still in effect. Inputs continue after `seq`.
    HistoryEnd {
        thread: ThreadId,
        seq: u64,
        live: Vec<WireInput>,
    },
    /// One input the Server applied to a watched Thread, in order.
    Input {
        thread: ThreadId,
        seq: u64,
        /// The Server's monotonic clock since its boot.
        at_ms: u64,
        input: WireInput,
    },
    Decision {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<WireSubject>,
        handle: WireHandle,
        decision: WireDecision,
    },
    DecisionClosed {
        thread: ThreadId,
        handle: WireHandle,
        by: ClosedBy,
    },
    Reply {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<Done>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
    },
    /// The Thread a window's first send (`Op::Bootstrap`, its command
    /// `request`) is starting, said to that window alone as it begins, so
    /// its draft shows what the start waits on. Its reply still settles it.
    Starting {
        request: u64,
        thread: ThreadId,
    },
    /// Everything a window reads of one Thread that is not its Activity.
    Thread {
        revision: u64,
        state: ThreadState,
    },
    /// What every window reads of one Thread it does not draw (ADR 0032);
    /// latest wins.
    Digest {
        thread: ThreadId,
        digest: crate::digest::Digest,
    },
    /// A tool call's input as far as it has streamed; latest wins.
    ToolDraft {
        thread: ThreadId,
        id: String,
        name: String,
        input: serde_json::Value,
    },
    Roster {
        revision: u64,
        roster: SharedRoster,
    },
    /// Retired with Groups: never sent, and ignored.
    Groups {
        revision: u64,
        groups: serde_json::Value,
    },
    /// Retired with Groups: never sent, and ignored.
    Dissolved {
        group: GroupId,
        survivor: ThreadId,
    },
    Registry {
        revision: u64,
        registry: serde_json::Value,
    },
    Notices {
        revision: u64,
        notices: Vec<WireNotice>,
    },
    Providers {
        revision: u64,
        providers: Vec<ProviderState>,
    },
    /// The Threads not open, as the Store says them (ADR 0026): what a
    /// window on a machine lists, whose logs stay there.
    Parked {
        revision: u64,
        threads: Vec<ParkedThread>,
    },
    /// A provider's allowance rose past one of the operator's thresholds,
    /// on one of its accounts (ADR 0055).
    AllowanceWarning {
        provider: Provider,
        /// Absent from a Server before accounts: the CLI's own sign-in.
        #[serde(default, skip_serializing_if = "WireAccount::is_cli")]
        account: WireAccount,
        /// The account's name, when its CLI reported one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        window: WireLimitWindow,
        /// Which window, where `window` has no word for it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        other: Option<crate::LimitWindow>,
        /// The highest threshold crossed, in percent.
        threshold: u8,
        used_fraction: f32,
    },
    /// The accounts this machine holds (ADR 0055), and each provider's
    /// active account there: its copy of the set every machine holds,
    /// sent as a window connects and whenever it changes.
    HeldAccounts {
        accounts: Vec<WireHeldAccount>,
        /// Each provider that was set. A Server before it sends none:
        /// every provider is on `cli` there.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        active: Vec<WireActiveAccount>,
        /// The accounts removed, kept as markers. A Server that sends it,
        /// empty or not, shares its set; one before it sends none and is
        /// left to its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        removed: Option<Vec<WireRemovedAccount>>,
        /// The Endpoints it holds (ADR 0056), apart from `accounts`, so a
        /// window before them never takes one for a subscription.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        endpoints: Vec<WireHeldEndpoint>,
    },
    /// A held account's token expires within `days`: said once per
    /// threshold, the Server remembering it across restarts.
    AccountExpiring {
        id: crate::account::AccountId,
        provider: Provider,
        /// The account's name, when its CLI reported one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        expires_ms: i64,
        days: u16,
    },
    /// A Visual to draw, for the one `render_visual` client chosen.
    Render {
        request: u64,
        id: String,
        title: String,
        html: String,
    },
    /// An API caller's `window.*` action, for the one `driven` client
    /// chosen (ADR 0038).
    Drive {
        request: u64,
        #[serde(flatten)]
        action: crate::drive::Action,
    },
    /// An API caller asked the windows to land on this Thread
    /// (`thread.focus`, ADR 0027), or a fork has opened: `fork_of` names
    /// the Thread it was made from, so the window that asked for it as a
    /// side chat takes it there instead.
    Focus {
        thread: ThreadId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fork_of: Option<ThreadId>,
    },
    /// An API caller's toast (`notification.show`, ADR 0027), or the
    /// Server's own: [`NOT_RESTARTED`].
    Notification {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "WireSound::is_none")]
        sound: WireSound,
        /// Left up until dismissed, rather than fading.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        important: bool,
    },
    /// Every Factory's Tasks (ADR 0037), whenever they change; latest
    /// wins.
    Factory {
        revision: u64,
        board: crate::factory_board::Board,
    },
    /// A Task needs the operator, stopped or completed: a toast, a chime
    /// and a system notification. It follows the board that shows the
    /// Task in `status`.
    TaskAlert {
        project: ProjectId,
        task: String,
        status: crate::factory_board::Status,
        title: String,
        /// What the event said: the result, or why.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// The Server is about to restart: reconnect.
    Restarting {
        when: When,
    },
    Stopping,
    #[serde(other)]
    Unknown,
}

/// Which chime an API caller's toast rings: a request's (the operator is
/// needed) or a finish's, or none.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WireSound {
    #[default]
    None,
    Request,
    Done,
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

impl WireSound {
    pub fn is_none(&self) -> bool {
        *self == WireSound::None
    }

    /// The chime to play; one this window does not know rings none.
    pub fn sound(self) -> Option<crate::sound::Sound> {
        match self {
            WireSound::Request => Some(crate::sound::Sound::NeedsYou),
            WireSound::Done => Some(crate::sound::Sound::Done),
            WireSound::None | WireSound::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub version: String,
    /// The Server restarts into this path: a client asks for an upgrade
    /// only when it is its own executable.
    pub executable: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub boot_id: String,
    pub revision: u64,
    pub threads: Vec<ThreadState>,
    pub roster: SharedRoster,
    pub decisions: Vec<PendingEntry>,
    /// Retired with Groups: never sent, and ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<serde_json::Value>,
    /// `registry.json`, as the Store writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notices: Option<Vec<WireNotice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub providers: Option<Vec<ProviderState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<Vec<ParkedThread>>,
    /// Every open Thread's digest. A Server that sends none mirrors every
    /// open Thread whole to its windows, as generation 1 began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digests: Option<Vec<ThreadDigest>>,
    /// Every Factory's Tasks (ADR 0037).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factory: Option<crate::factory_board::Board>,
}

/// One open Thread's digest, as the snapshot lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadDigest {
    pub thread: ThreadId,
    pub digest: crate::digest::Digest,
}

/// A Thread not open, in creation order: what its log's header and tail
/// say, read where the log is. `provider` is absent when the log could not
/// be read; the row then claims nothing but its age.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedThread {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its first prompt, shortened as `title_from_prompt` does: what a
    /// Thread with no title is called.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WireBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_project_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// When its log was last written, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ms: Option<u64>,
    /// Prompts since its last conversation reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagents: Option<usize>,
    /// Whose it is when not the operator's (ADR 0037).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<crate::ThreadOwner>,
}

/// One pending Decision, as the snapshot lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingEntry {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<WireSubject>,
    pub handle: WireHandle,
    pub decision: WireDecision,
}

/// The shared half of the Roster: which Threads are open, in order, and
/// the order they were parked in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRoster {
    pub open: Vec<ThreadId>,
    pub parked: Vec<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    pub code: ErrorCode,
    pub message: String,
}

impl From<WireError> for std::io::Error {
    fn from(error: WireError) -> Self {
        match error.code {
            ErrorCode::Unsupported => std::io::Error::new(std::io::ErrorKind::Unsupported, error.message),
            ErrorCode::Unreached => std::io::Error::new(std::io::ErrorKind::HostUnreachable, error.message),
            _ => std::io::Error::other(error.message),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    AlreadyAnswered,
    InvalidAnswer,
    UnknownThread,
    Unsupported,
    /// Not carried out: the window held it for a restart that did not go
    /// through (ADR 0054). Never sent by a Server.
    Restarting,
    Failed,
    UnsupportedGeneration,
    /// The client fell more than the reliable queue's bound behind.
    Lagged,
    /// The act may or may not have happened: no reply came.
    Unconfirmed,
    /// Not carried out: what it names did not answer from there, no
    /// connection made (an Endpoint's address, ADR 0057).
    Unreached,
    #[serde(other)]
    Unknown,
}

/// What a successful command produced, when it produced anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Done {
    Attachment { reply: crate::attachment_transfer::Reply },
    Tree { reply: crate::tree::Reply },
    Changes { reply: crate::changes::Reply },
    Search { reply: crate::search::Reply },
    FileOperation {
        reply: crate::file_operations::Reply,
    },
    BrowserDispatch {
        remaining_ms: u64,
    },
    BrowserCapture {
        annotation: crate::browser_annotations::Annotation,
    },
    BrowserCaptureImage {
        png: WirePng,
    },
    BrowserProtection {
        lease: crate::browser::Lease,
    },
    BrowserReclaim {
        lease: Option<crate::browser::Lease>,
    },
    BrowserInput {
        revision: u64,
    },
    Browser {
        state: crate::browser::State,
    },
    Thread {
        thread: ThreadId,
    },
    Project {
        project: ProjectId,
    },
    /// The Task a `task` start made, or was already.
    Task {
        task: String,
    },
    /// The Workflow a `workflow` create made.
    Workflow {
        workflow: String,
    },
    /// The Step an `add_step` made.
    Step {
        step: String,
    },
    /// The version a save made, or the latest when nothing changed.
    Version {
        version: u32,
    },
    /// The proposal raised (#224).
    Proposal {
        proposal: String,
    },
    /// A Task deleted; `kept` says why its worktree was left.
    Deleted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<String>,
    },
    /// A prompt handed back to the Composer (`unqueue`), or the file a
    /// `read_file` read.
    Text {
        text: String,
    },
    Files {
        files: Vec<WireFile>,
    },
    /// Whether the act changed anything.
    Changed {
        changed: bool,
    },
    Threads {
        threads: Vec<ThreadId>,
    },
    /// A sent prompt is waiting for its Session to start.
    Held,
    /// A prompt handed back, and whether it goes ahead of the draft.
    Recovered {
        text: String,
        prepend: bool,
    },
    /// Retired with Groups: never sent.
    Grouped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<GroupId>,
        #[serde(default)]
        dissolved: Vec<WireDissolved>,
    },
    /// A `list_dir`'s directory, with `~` spelled out, and its entries in
    /// name order.
    Listing {
        path: PathBuf,
        entries: Vec<WireEntry>,
    },
    /// A `list_repo`'s main checkout's branch, its other worktrees, and
    /// its local branches, each in git's order.
    RepoListing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked_out: Option<String>,
        worktrees: Vec<WireWorktree>,
        branches: Vec<String>,
    },
    MachineLoad {
        load: crate::machine_load::MachineLoad,
    },
    /// A `repositories`' Projects that are git checkouts with a remote,
    /// each with `repository::repository_key` of its root.
    Repositories {
        projects: Vec<WireRepository>,
    },
    /// A `list_commands`' commands, as the CLI listed them.
    Commands {
        commands: Vec<WireCommand>,
    },
    /// A `list_sessions`' sessions, newest first, and the folders the
    /// Server looked in: what an empty picker says it searched.
    Sessions {
        sessions: Vec<WireSession>,
        roots: Vec<PathBuf>,
    },
    /// A `usage_history`'s count so far.
    UsageHistory {
        history: crate::usage_history::UsageHistory,
    },
    /// A `review_diff`'s changes as a git-style unified diff.
    Diff {
        text: String,
    },
    /// A `list_commits`' commits, newest first.
    Commits {
        commits: Vec<WireCommit>,
    },
    /// A `review_read`'s changed files, in path order, each with its sides.
    Review {
        files: Vec<WireReviewFile>,
    },
    /// A `search_repo`'s matches: paths first (`file_total` matched in
    /// all), then lines (`code_more` when the cap or time budget cut them).
    Found {
        files: Vec<WireFileHit>,
        code: Vec<WireCodeHit>,
        file_total: usize,
        #[serde(default)]
        code_more: bool,
    },
    /// A `review_pull_request`'s pull request, or the note in its place,
    /// `noun` the forge's word for one.
    ReviewPullRequest {
        noun: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pr: Option<WirePr>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// Why there is no pull request, past the branch having none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unread: Option<review::WirePrUnread>,
    },
    CheckLog {
        log: String,
    },
    /// A `list_pull_requests`' rows, or the note in their place.
    ReviewPullRequests {
        #[serde(default)]
        rows: Vec<review::WirePrRow>,
        /// The forge holds more than the rows.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        more: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unread: Option<review::WirePrUnread>,
    },
    /// A `list_files`' entries in path order: every file, and each
    /// ignored directory whole.
    AllFiles {
        entries: Vec<WireTreeEntry>,
    },
    /// A `list_bases`' branches, the default first, then the newest; and
    /// the base the branch scope reads against now.
    Bases {
        bases: Vec<WireBase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picked: Option<String>,
    },
    /// What a `git_hub` ask listed: repositories or labels.
    Names {
        names: Vec<String>,
    },
    /// A Server's `settings.json` defaults, as read back.
    ServerDefaults {
        defaults: crate::settings::ServerDefaults,
    },
    /// Each provider CLI the Server's machine has, from a `cli` ask.
    Clis {
        clis: Vec<CliReport>,
    },
    /// A `cli` update that ran: the copy that answers `--version` now.
    CliUpdated {
        provider: Provider,
        binary: CliBinary,
    },
    /// A `sign_in` status: whether the CLI is signed in, none when no CLI
    /// is there or it did not answer.
    SignInStatus {
        provider: Provider,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signed_in: Option<bool>,
    },
    /// Where a started sign-in goes on: the page to open, the code to enter
    /// there when the CLI shows one, and whether the code the page shows is
    /// pasted back in `finish`.
    SignInPage {
        provider: Provider,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_code: Option<Withheld>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paste: bool,
    },
    /// A finished sign-in: the CLI says it is signed in.
    SignedIn {
        provider: Provider,
    },
    /// A `finish` whose code the CLI refused on sight, as `said`: the
    /// sign-in still runs, waiting for the code pasted again.
    CodeRefused {
        provider: Provider,
        said: String,
    },
    /// An `accounts` list: the accounts the machine holds, and each
    /// provider's active account there that was set.
    HeldAccounts {
        accounts: Vec<WireHeldAccount>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        active: Vec<WireActiveAccount>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        endpoints: Vec<WireHeldEndpoint>,
    },
    /// An `accounts` finish: the account it made and now holds.
    AccountAdded {
        account: WireHeldAccount,
    },
    /// An `accounts` connect or refresh: the Endpoint as it is held now.
    Endpoint {
        endpoint: WireHeldEndpoint,
    },
    /// An `accounts` whose: whose the address is, as that computer tells.
    Whose {
        whose: crate::endpoint::Whose,
    },
    /// An `accounts` find: the model servers listening on that computer,
    /// by port.
    ServersFound {
        #[serde(default)]
        servers: Vec<crate::endpoint::Found>,
    },
    /// An `accounts` take: the account's token, withheld from any log.
    AccountToken {
        id: crate::account::AccountId,
        token: Withheld,
    },
    /// A `pull_request`'s reading: `gh pr view`'s JSON as `gh` printed it
    /// (`workspace::pr_view`), or none for a branch without a PR. A read
    /// that failed is an error; a Server from before says none for it.
    PullRequest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        json: Option<String>,
    },
    /// A `watch_pr`'s outcome: whether the PR is watched now.
    PrWatch {
        watching: bool,
    },
    /// A `local_servers`' reading, by port.
    LocalServers {
        #[serde(default)]
        servers: Vec<crate::local_server::LocalServer>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEntry {
    pub name: String,
    #[serde(default)]
    pub directory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCommit {
    pub id: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// When it was committed, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireWorktree {
    pub path: PathBuf,
    /// None when its HEAD is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRepository {
    pub project: ProjectId,
    pub repository: String,
}

/// Which repository each Project is, by its id: those whose root is a git
/// checkout with a remote that names a host. A `repositories`' answer.
pub type Repositories = BTreeMap<ProjectId, String>;

impl From<Repositories> for Done {
    fn from(repositories: Repositories) -> Self {
        Done::Repositories {
            projects: repositories
                .into_iter()
                .map(|(project, repository)| WireRepository { project, repository })
                .collect(),
        }
    }
}

impl From<crate::checkout::RepoListing> for Done {
    fn from(listing: crate::checkout::RepoListing) -> Self {
        Done::RepoListing {
            checked_out: listing.checked_out,
            worktrees: listing
                .worktrees
                .into_iter()
                .map(|worktree| WireWorktree {
                    path: worktree.path,
                    branch: worktree.branch,
                })
                .collect(),
            branches: listing.branches,
        }
    }
}

impl From<crate::folder::Listing> for Done {
    fn from(listing: crate::folder::Listing) -> Self {
        Done::Listing {
            path: listing.path,
            entries: listing
                .entries
                .into_iter()
                .map(|entry| WireEntry {
                    name: entry.name,
                    directory: entry.directory,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDissolved {
    pub group: GroupId,
    pub survivor: ThreadId,
}

/// Which window a warning is of, as every Server says it. A window before
/// named ones shows no warning of an `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireLimitWindow {
    FiveHour,
    Weekly,
    #[serde(other)]
    Unknown,
}

impl WireLimitWindow {
    pub fn of(window: &crate::LimitWindow) -> (Self, Option<crate::LimitWindow>) {
        if *window == crate::LimitWindow::five_hour() {
            (Self::FiveHour, None)
        } else if *window == crate::LimitWindow::weekly() {
            (Self::Weekly, None)
        } else {
            (Self::Unknown, Some(window.clone()))
        }
    }

    /// The window meant, `None` for one a newer Server says another way.
    pub fn named(self, other: Option<&crate::LimitWindow>) -> Option<crate::LimitWindow> {
        match self {
            Self::FiveHour => Some(crate::LimitWindow::five_hour()),
            Self::Weekly => Some(crate::LimitWindow::weekly()),
            Self::Unknown => other.cloned(),
        }
    }
}

/// Whose credential a Session runs on (`crate::account::Account`), as the
/// wire carries it. A kind from a newer Server is `Unknown`, shown nowhere.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAccount {
    #[default]
    Cli,
    Held {
        id: crate::account::AccountId,
    },
    #[serde(other)]
    Unknown,
}

impl WireAccount {
    pub fn is_cli(&self) -> bool {
        *self == Self::Cli
    }
}

/// One account of a provider as a window shows it: who it is, and its
/// windows as last read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireAccountState {
    pub account: WireAccount,
    #[serde(default)]
    pub label: crate::account::AccountLabel,
    pub limits: crate::RateLimits,
    /// Its usage is being read now, with no Thread (`read_usage`). A
    /// Server before it sends none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reading: bool,
    /// Its last read was refused: its sign-in expired or was revoked. A
    /// Server before it sends none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sign_in_expired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFile {
    pub path: String,
    pub is_directory: bool,
    #[serde(default)]
    pub matched: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClosedBy {
    Answered {
        client: u64,
    },
    Cancelled,
    SessionEnded,
    ServerRestart,
    #[serde(other)]
    Unknown,
}

/// A Thread's state beyond its Activity: header facts, flags, menus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadState {
    pub thread: ThreadId,
    pub generation: u64,
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::project::ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snooze: Option<crate::snooze::Snooze>,
    /// Whose it is when not the operator's (ADR 0037): the operator's own
    /// lists leave it out. A Server older than it sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<crate::ThreadOwner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WireBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_project_root: Option<PathBuf>,
    pub first_prompt_sent: bool,
    pub has_prompt_history: bool,
    /// A Session is starting or being replaced.
    pub starting: bool,
    /// What a starting Session waits on (ADR 0057). Absent: nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WireWait>,
    /// A turn runs.
    pub working: bool,
    /// A model or effort change waits on the provider.
    pub tuning: bool,
    /// The provider holds prompts of its own queue.
    pub native_queue_pending: bool,
    /// Whether what is sent while a turn runs can join it. A Server older
    /// than this does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steers: Option<bool>,
    /// Prompts held back, newest first.
    #[serde(default)]
    pub queued: Vec<String>,
    /// Every prompt not yet picked up, newest first, with its delivery and
    /// the id cancel takes. A Server older than this sends only `queued`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<crate::prompt_queue::QueueItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    #[serde(default)]
    pub commands: Vec<WireCommand>,
    #[serde(default)]
    pub models: Vec<crate::ModelInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    #[serde(default)]
    pub permission_modes: Vec<WirePermissionMode>,
    #[serde(default)]
    pub controls: Vec<WireControlKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_error: Option<String>,
    /// A Draft's first send is starting this Thread: its Pane is the
    /// Draft's until it settles.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_draft: bool,
    /// The provider has no conversation under the id the Thread saved, and
    /// says so: the Thread offers a fresh one (`Op::StartFresh`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume_lost: bool,
    /// Prompts the provider gave back, for the Composer (`take_recovered`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovered: Vec<WireRecovered>,
    /// The binding waits on a fresh worktree listing to follow its agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wants_listing: bool,
    /// Subagent histories that could not be read back from the log.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history_errors: Vec<WireHistoryError>,
    /// The Server's titler is writing its title from its first prompt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub titling: bool,
    /// The account its Session runs on, or with none, the one its next
    /// turn runs on. Absent from a Server before accounts, whose Sessions
    /// all ran on the CLI's own sign-in.
    #[serde(default, skip_serializing_if = "WireAccount::is_cli")]
    pub account: WireAccount,
    /// The account it is pinned to (`pin_account`). Absent: it follows its
    /// provider's active account on its machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<WireAccount>,
}

/// What a Session on a served model waits on as it starts (ADR 0057).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireWait {
    /// A place at its Endpoint's home: every slot is held, and `ahead`
    /// wait before it.
    Place { ahead: u32 },
    /// Its server is being started.
    Waking,
    #[serde(other)]
    Unknown,
}

impl ThreadState {
    /// The state as a window that does not watch the Thread is sent it:
    /// without what its Session offers a Composer. Those lists are nearly
    /// all of its bytes and only a drawn Thread reads them, so they come
    /// with the watch (ADR 0032).
    pub fn unwatched(mut self) -> Self {
        self.commands = Vec::new();
        self.models = Vec::new();
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireRecovered {
    pub text: String,
    pub prepend: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHistoryError {
    pub agent: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireBinding {
    Main {
        checkout: PathBuf,
    },
    Worktree {
        repo: PathBuf,
        path: PathBuf,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCommand {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Where it comes from; its words are the wire's own (`kind`, snake
    /// case), an unknown one decoding as `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::CommandSource>,
}

/// A provider session file `list_sessions` found (`session_file::Candidate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSession {
    pub provider: Provider,
    pub path: PathBuf,
    /// When the provider last wrote it, in milliseconds since the Unix
    /// epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePermissionMode {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireControlKind {
    RefreshContext,
    RefreshMcp,
    ReconnectMcp,
    LoginMcp,
    ReloadMcp,
    StopTask,
    BackgroundTasks,
    SetPermissionMode,
    Rewind,
    RewindFiles,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireNotice {
    /// Main finished a turn.
    Finished {
        id: u64,
        thread: ThreadId,
        outcome: WireOutcome,
        /// Milliseconds since the Unix epoch.
        at_ms: u64,
        read: bool,
    },
    /// A Decision asks for the operator.
    Request {
        thread: ThreadId,
        handle: WireHandle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<WireSubject>,
        question: bool,
        read: bool,
        at_ms: u64,
        seq: u64,
        /// Hidden from the bell until it resolves; it still orders the
        /// Needs-you queue.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dismissed: bool,
    },
    #[serde(other)]
    Unknown,
}

/// `transcript::Status`, as a digest carries it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireStatus {
    #[default]
    Idle,
    Streaming,
    Blocked,
    Closed,
    #[serde(other)]
    Unknown,
}

impl From<crate::transcript::Status> for WireStatus {
    fn from(status: crate::transcript::Status) -> Self {
        use crate::transcript::Status;
        match status {
            Status::Idle => Self::Idle,
            Status::Streaming => Self::Streaming,
            Status::Blocked => Self::Blocked,
            Status::Closed => Self::Closed,
        }
    }
}

impl From<WireStatus> for crate::transcript::Status {
    /// A status this build does not know reads as at rest.
    fn from(status: WireStatus) -> Self {
        match status {
            WireStatus::Streaming => Self::Streaming,
            WireStatus::Blocked => Self::Blocked,
            WireStatus::Closed => Self::Closed,
            WireStatus::Idle | WireStatus::Unknown => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireOutcome {
    Completed,
    Interrupted,
    Error {
        message: String,
    },
    #[serde(other)]
    Unknown,
}

/// What a window shows about one provider: live Sessions, the models it
/// announced, and each account's label and limits (ADR 0055).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderState {
    pub provider: Provider,
    pub live_sessions: usize,
    #[serde(default)]
    pub models: Vec<crate::ModelInfo>,
    /// The CLI sign-in's limits, for a window before accounts. A Server
    /// before accounts sends only these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<crate::RateLimits>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<WireAccountState>,
}

impl ProviderState {
    /// The limits a window shows for `account`: its own, or for the CLI
    /// sign-in from a Server before accounts, the provider's.
    pub fn limits_of(&self, account: &crate::account::Account) -> Option<&crate::RateLimits> {
        if self.accounts.is_empty() {
            return self.limits.as_ref().filter(|_| *account == crate::account::Account::Cli);
        }
        self.accounts
            .iter()
            .find(|state| crate::account::Account::try_from(&state.account).as_ref() == Ok(account))
            .map(|state| &state.limits)
    }
}

// ------------------------------------------------------------- inputs

/// One `ActivityInput` the Server applied, as it crosses the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireInput {
    /// A live input the log keeps, as its line: applied live.
    Record(WireRecord),
    /// A line replayed from the log (a revive, a Subagent's history).
    Replay(WireRecord),
    /// A live input the log never keeps.
    Live(Live),
}

/// A log line, or one from a schema this client does not know: skipped,
/// and the window says it is older than its Server.
#[derive(Debug, Clone, PartialEq)]
pub enum WireRecord {
    Known(Box<LogRecord>),
    Unknown,
}

impl Serialize for WireRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Known(record) => record.serialize(serializer),
            Self::Unknown => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for WireRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(serde_json::from_value(value)
            .map_or(Self::Unknown, |record| Self::Known(Box::new(record))))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Live {
    /// Something Ferrite itself says in the transcript. `replayed`: read
    /// back from the log (a provider switch's line says it this way).
    Notice {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replayed: bool,
    },
    /// The Thread's history was replayed from the log: it reopened.
    Revived,
    Connect {
        generation: u64,
    },
    Disconnect,
    /// The turn that runs in `subject` has its prompt.
    Prompted {
        subject: WireSubject,
    },
    AnswerSubmitted {
        handle: WireHandle,
    },
    Answered {
        handle: WireHandle,
        allowed: bool,
    },
    /// Main's Session asks for the operator.
    DecisionRequested {
        decision: WireDecision,
    },
    /// An attributed Decision: a Subagent's, or the connection's own.
    Decision {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<WireSubject>,
        decision: WireDecision,
        /// It waited before the client came, and the history before this has
        /// what was said of it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pending: bool,
    },
    DecisionReply {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    DecisionCancelled {
        id: String,
    },
    Commands {
        commands: Vec<WireCommand>,
    },
    PermissionMode {
        mode: String,
    },
    Models {
        models: Vec<crate::ModelInfo>,
    },
    RateLimits {
        limits: crate::RateLimits,
    },
    McpServers {
        servers: Vec<WireMcpServer>,
    },
    McpAuthorization {
        server: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    ThinkingTokens {
        estimated: u64,
    },
    AccountPlan {
        name: String,
    },
    Handshake {
        version: String,
        tools: Vec<String>,
    },
    HookRan {
        id: String,
        name: String,
        outcome: Option<String>,
    },
    ControlRefused {
        control: WireControl,
        message: String,
    },
    /// Tool clocks a replay restores, in milliseconds by call id.
    RestoreTimings {
        subject: WireSubject,
        timings: BTreeMap<String, u64>,
    },
    /// For how long the turn that runs now has run, and its open calls by
    /// call id, in milliseconds: what the log a watch replayed leaves open.
    Running {
        subject: WireSubject,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
        calls: BTreeMap<String, u64>,
    },
    Retain {
        subject: WireSubject,
    },
    Evict {
        subject: WireSubject,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WireHandle {
    pub generation: u64,
    pub serial: u64,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSubject {
    Main,
    Subagent {
        key: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireDecision {
    pub id: String,
    pub delivery: WireDelivery,
    pub kind: WireDecisionKind,
    pub policy: WirePolicy,
    pub tool_use_id: String,
    pub tool_name: String,
    pub description: String,
    pub input: serde_json::Value,
    #[serde(default)]
    pub suggestions: Vec<WireDecisionChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireDelivery {
    Blocking,
    Async,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireDecisionKind {
    Approval,
    Questions {
        questions: Vec<WireQuestion>,
    },
    Form {
        fields: Vec<WireFormField>,
    },
    External {
        url: String,
    },
    Unsupported {
        reason: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePolicy {
    pub allow: bool,
    pub deny: bool,
    pub prefer_deny: bool,
    pub interaction_required: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireDecisionChoice {
    pub label: String,
    pub value: serde_json::Value,
    pub standing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQuestion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub question: String,
    pub header: String,
    pub options: Vec<WireQuestionChoice>,
    pub multi_select: bool,
    pub secret: bool,
    pub allow_other: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQuestionChoice {
    pub label: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireFormField {
    pub id: String,
    pub label: String,
    pub description: String,
    pub required: bool,
    pub kind: WireFieldKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireFieldKind {
    String {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_length: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
    },
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minimum: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        maximum: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<f64>,
    },
    Integer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minimum: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        maximum: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<i64>,
    },
    Boolean {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<bool>,
    },
    Enum {
        options: Vec<WireFormChoice>,
        multi_select: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_items: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<serde_json::Value>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFormChoice {
    pub value: String,
    pub label: String,
}

/// Also the API's `decision.answer` (ADR 0027), hence its JSON Schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAnswer {
    Allow {
        input: serde_json::Value,
    },
    Deny {
        message: String,
    },
    AllowAlways {
        input: serde_json::Value,
        suggestion: serde_json::Value,
    },
    Choose {
        value: serde_json::Value,
    },
    Questions {
        answers: Vec<WireQuestionAnswer>,
    },
    Form {
        values: serde_json::Value,
    },
    Cancel,
    #[serde(other)]
    #[schemars(skip)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WireQuestionAnswer {
    pub picks: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMcpServer {
    pub name: String,
    pub status: WireMcpStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireMcpStatus {
    Connected,
    Connecting,
    NeedsAuth,
    Failed,
    Disabled,
    #[serde(other)]
    Unknown,
}

// --------------------------------------------------------------- clock

/// An instant as the wire carries it: milliseconds since `boot`, rounded
/// up, so a clock read from it never runs ahead of the one it stands for.
pub fn ms_since(at: std::time::Instant, boot: std::time::Instant) -> u64 {
    at.saturating_duration_since(boot)
        .as_nanos()
        .div_ceil(1_000_000) as u64
}

/// The instant `ms` milliseconds after `boot`.
pub fn instant_at(ms: u64, boot: std::time::Instant) -> std::time::Instant {
    boot + Duration::from_millis(ms)
}

// ------------------------------------------------------------- framing

/// One message as one line: its JSON and a newline.
pub fn encode<T: Serialize>(message: &T) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).expect("protocol messages always encode");
    line.push(b'\n');
    line
}

/// One line, without its newline.
pub fn decode<'a, T: Deserialize<'a>>(line: &'a [u8]) -> serde_json::Result<T> {
    serde_json::from_slice(line)
}

/// The Server's answer to a `hello`: a welcome, refused when the client
/// speaks another generation.
pub fn welcome(
    generation: u32,
    server: ServerInfo,
    boot_id: String,
    uptime_ms: u64,
    server_id: crate::server::ServerId,
    now_ms: i64,
    instance: String,
    instance_uptime_ms: u64,
) -> ServerMessage {
    ServerMessage::Welcome {
        generation: GENERATION,
        server,
        boot_id,
        capabilities: vec![
            Capability::BrowserDispatch,
            Capability::ForkOf,
            Capability::PromptIds,
            Capability::BootstrapAccount,
            Capability::Endpoints,
            Capability::GivesBack,
        ],
        error: (generation != GENERATION).then(|| WireError {
            code: ErrorCode::UnsupportedGeneration,
            message: format!("this server speaks generation {GENERATION}, not {generation}"),
        }),
        uptime_ms: Some(uptime_ms),
        server_id: Some(server_id),
        now_ms: Some(now_ms),
        instance: Some(instance),
        instance_uptime_ms: Some(instance_uptime_ms),
    }
}

// --------------------------------------------------------- conversions

/// Why a wire value has no core meaning here: it names something this
/// build does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unknown;

/// How an `ActivityInput` crosses: an input, the latest-wins tool draft,
/// or nothing (the highlighter's work is each side's own).
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    Input(WireInput),
    ToolDraft {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    Local,
}

/// Encode one [`SessionEvent`] onto Ferrite's existing [`WireInput`] wire
/// format (reused for remote subagent streaming across linked machines).
pub fn encode_session_event(event: &SessionEvent) -> Option<WireInput> {
    let at = std::time::Instant::now();
    let input = match event {
        SessionEvent::Activity(activity) => ActivityInput::Observe {
            generation: 0,
            event: activity.clone(),
            at,
        },
        other => ActivityInput::Main {
            input: Input::Event(other.clone()),
            at,
        },
    };
    match outgoing(&input, None) {
        Outgoing::Input(wire) => Some(wire),
        Outgoing::Local | Outgoing::ToolDraft { .. } => None,
    }
}

/// Decode a [`WireInput`] produced by [`encode_session_event`] back into a
/// [`SessionEvent`].
pub fn decode_session_event(wire: &WireInput) -> Option<SessionEvent> {
    match incoming(wire, 0, std::time::Instant::now())? {
        ActivityInput::Main {
            input: Input::Event(event),
            ..
        } => Some(event),
        ActivityInput::Observe { event, .. } => Some(SessionEvent::Activity(event)),
        _ => None,
    }
}

/// Encode one applied input. `duration` is the tool clock the Server
/// measured, as the log records it.
pub fn outgoing(input: &ActivityInput, duration: Option<Duration>) -> Outgoing {
    let live = |live| Outgoing::Input(WireInput::Live(live));
    match input {
        ActivityInput::Main { input, .. } => main_outgoing(input, duration),
        ActivityInput::Observe { event, .. } => {
            match LogRecord::of(
                &Input::Event(SessionEvent::Activity(event.clone())),
                duration,
            ) {
                Some(record) => {
                    Outgoing::Input(WireInput::Record(WireRecord::Known(Box::new(record))))
                }
                None => live_activity(event).map_or(Outgoing::Local, live),
            }
        }
        // A replay is of the log: a line of it, or what a line said.
        ActivityInput::Replay(Input::Notice(text)) => live(Live::Notice {
            text: text.clone(),
            replayed: true,
        }),
        ActivityInput::Replay(input) => LogRecord::of(input, None)
            .map_or(Outgoing::Local, |record| {
                Outgoing::Input(WireInput::Replay(WireRecord::Known(Box::new(record))))
            }),
        ActivityInput::ReplayEvent(event) => LogRecord::of(
            &Input::Event(SessionEvent::Activity(event.clone())),
            duration,
        )
        .map_or(Outgoing::Local, |record| {
            Outgoing::Input(WireInput::Replay(WireRecord::Known(Box::new(record))))
        }),
        ActivityInput::Connect { generation, .. } => live(Live::Connect {
            generation: *generation,
        }),
        ActivityInput::Disconnect { .. } => live(Live::Disconnect),
        ActivityInput::Pending { subject, decision } => live(Live::Decision {
            subject: subject.as_ref().map(Into::into),
            decision: decision.into(),
            pending: true,
        }),
        ActivityInput::Prompted(subject) => live(Live::Prompted {
            subject: subject.into(),
        }),
        ActivityInput::AnswerSubmitted { handle } => live(Live::AnswerSubmitted {
            handle: handle.into(),
        }),
        ActivityInput::Answered {
            handle, allowed, ..
        } => live(Live::Answered {
            handle: handle.into(),
            allowed: *allowed,
        }),
        ActivityInput::RestoreTimings { subject, timings } => live(Live::RestoreTimings {
            subject: subject.into(),
            timings: millis(timings),
        }),
        ActivityInput::Running { subject, turn, calls, .. } => live(Live::Running {
            subject: subject.into(),
            turn: turn.map(|turn| turn.as_millis() as u64),
            calls: millis(calls),
        }),
        ActivityInput::Retain(subject) => live(Live::Retain {
            subject: subject.into(),
        }),
        ActivityInput::Evict(subject) => live(Live::Evict {
            subject: subject.into(),
        }),
        ActivityInput::DrainHighlights => Outgoing::Local,
    }
}

fn millis(calls: &HashMap<String, Duration>) -> BTreeMap<String, u64> {
    calls.iter().map(|(id, time)| (id.clone(), time.as_millis() as u64)).collect()
}

fn durations(calls: &BTreeMap<String, u64>) -> HashMap<String, Duration> {
    calls.iter().map(|(id, ms)| (id.clone(), Duration::from_millis(*ms))).collect()
}

fn main_outgoing(input: &Input, duration: Option<Duration>) -> Outgoing {
    // The log keeps these in words an older Ferrite reads; live they have
    // their own.
    let live = match input {
        Input::Notice(text) => Some(Live::Notice {
            text: text.clone(),
            replayed: false,
        }),
        Input::Revived => Some(Live::Revived),
        _ => None,
    };
    if let Some(live) = live {
        return Outgoing::Input(WireInput::Live(live));
    }
    if let Some(record) = LogRecord::of(input, duration) {
        return Outgoing::Input(WireInput::Record(WireRecord::Known(Box::new(record))));
    }
    let live = match input {
        Input::Joined { .. } => return Outgoing::Local,
        Input::Event(SessionEvent::ToolDraft { id, name, input }) => {
            return Outgoing::ToolDraft {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            }
        }
        Input::Event(SessionEvent::DecisionRequested { decision }) => Live::DecisionRequested {
            decision: decision.into(),
        },
        Input::Event(SessionEvent::Commands { commands }) => Live::Commands {
            commands: commands.iter().map(Into::into).collect(),
        },
        Input::Event(SessionEvent::PermissionMode { mode }) => {
            Live::PermissionMode { mode: mode.clone() }
        }
        Input::Event(SessionEvent::Models { models }) => Live::Models {
            models: models.clone(),
        },
        Input::Event(SessionEvent::RateLimits(limits)) => Live::RateLimits {
            limits: limits.clone(),
        },
        Input::Event(SessionEvent::McpServers { servers }) => Live::McpServers {
            servers: servers.iter().map(Into::into).collect(),
        },
        Input::Event(SessionEvent::McpAuthorization { server, url }) => Live::McpAuthorization {
            server: server.clone(),
            url: url.clone(),
        },
        Input::Event(SessionEvent::ThinkingTokens { estimated }) => Live::ThinkingTokens {
            estimated: *estimated,
        },
        // A window's transcript reads the plan alone: who the account is
        // reaches it with the account (`ProviderState::accounts`).
        Input::Event(SessionEvent::AccountLabel(label)) => match &label.plan {
            Some(plan) => Live::AccountPlan { name: plan.clone() },
            None => return Outgoing::Local,
        },
        Input::Event(SessionEvent::Handshake { version, tools }) => Live::Handshake {
            version: version.clone(),
            tools: tools.clone(),
        },
        Input::Event(SessionEvent::HookRan { id, name, outcome }) => Live::HookRan {
            id: id.clone(),
            name: name.clone(),
            outcome: outcome.clone(),
        },
        Input::Event(SessionEvent::ControlRefused { control, message }) => Live::ControlRefused {
            control: control.into(),
            message: message.clone(),
        },
        // Queue acknowledgements and scheduled work are the Thread's state,
        // not its Activity's; the highlighter is each side's own.
        Input::Event(SessionEvent::Queue(_) | SessionEvent::ScheduledWork { .. })
        | Input::Highlighted { .. } => return Outgoing::Local,
        // Named, not caught: an event added to `SessionEvent` must be
        // placed here, kept by the log, live or local, before it builds.
        Input::Event(
            SessionEvent::Activity(_)
            | SessionEvent::Init { .. }
            | SessionEvent::ModelChanged { .. }
            | SessionEvent::ConversationReset { .. }
            | SessionEvent::TextDelta { .. }
            | SessionEvent::ThinkingDelta { .. }
            | SessionEvent::ToolStarted { .. }
            | SessionEvent::ToolCompleted { .. }
            | SessionEvent::ToolSummary { .. }
            | SessionEvent::ToolDenied { .. }
            | SessionEvent::ReasoningSummaryPart { .. }
            | SessionEvent::ReasoningSummaryDelta { .. }
            | SessionEvent::Progress { .. }
            | SessionEvent::ToolOutputDelta { .. }
            | SessionEvent::FileChanges { .. }
            | SessionEvent::TurnDiff { .. }
            | SessionEvent::ContentBoundary { .. }
            | SessionEvent::TurnEnded { .. }
            | SessionEvent::RunState { .. }
            | SessionEvent::TokenUsage { .. }
            | SessionEvent::ContextUsage { .. }
            | SessionEvent::UsageDetails { .. }
            | SessionEvent::ContextDetails { .. }
            | SessionEvent::Closed { .. },
        )
        | Input::Notice(_)
        | Input::Answered { .. }
        | Input::Retired
        | Input::Revived
        | Input::Prompt(_)
        | Input::Wake(_)
        | Input::PromptObservation { .. }
        | Input::ClockObservation { .. }
        | Input::Rewind { .. }
        | Input::CompletionObservation { .. } => unreachable!("the log keeps {input:?}"),
    };
    Outgoing::Input(WireInput::Live(live))
}

fn live_activity(event: &ActivityEvent) -> Option<Live> {
    Some(match event {
        ActivityEvent::Decision { subject, decision } => Live::Decision {
            subject: subject.as_ref().map(Into::into),
            decision: decision.into(),
            pending: false,
        },
        ActivityEvent::DecisionReply { id, error } => Live::DecisionReply {
            id: id.clone(),
            error: error.clone(),
        },
        ActivityEvent::DecisionCancelled { id } => Live::DecisionCancelled { id: id.clone() },
        _ => return None,
    })
}

/// Decode one input for a mirror. `generation` is the Session the input
/// belongs to; `at` is its instant on this side's clock. `None` means the
/// input names something this build does not know, and is skipped.
pub fn incoming(
    input: &WireInput,
    generation: u64,
    at: std::time::Instant,
) -> Option<ActivityInput> {
    Some(match input {
        WireInput::Record(WireRecord::Known(record)) => match record.input()? {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::Observe {
                generation,
                event,
                at,
            },
            input => ActivityInput::Main { input, at },
        },
        WireInput::Replay(WireRecord::Known(record)) => match record.input()? {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::ReplayEvent(event),
            input => ActivityInput::Replay(input),
        },
        WireInput::Record(WireRecord::Unknown) | WireInput::Replay(WireRecord::Unknown) => {
            return None
        }
        WireInput::Live(live) => {
            let main = |event| ActivityInput::Main {
                input: Input::Event(event),
                at,
            };
            let observe = |event| ActivityInput::Observe {
                generation,
                event,
                at,
            };
            match live {
                Live::Notice {
                    text,
                    replayed: true,
                } => ActivityInput::Replay(Input::Notice(text.clone())),
                Live::Notice { text, .. } => ActivityInput::Main {
                    input: Input::Notice(text.clone()),
                    at,
                },
                Live::Revived => ActivityInput::Main {
                    input: Input::Revived,
                    at,
                },
                Live::Connect { generation } => ActivityInput::Connect {
                    generation: *generation,
                    at,
                },
                Live::Disconnect => ActivityInput::Disconnect { at },
                Live::Prompted { subject } => ActivityInput::Prompted(subject.try_into().ok()?),
                Live::AnswerSubmitted { handle } => ActivityInput::AnswerSubmitted {
                    handle: handle.into(),
                },
                Live::Answered { handle, allowed } => ActivityInput::Answered {
                    handle: handle.into(),
                    allowed: *allowed,
                    at,
                },
                Live::DecisionRequested { decision } => main(SessionEvent::DecisionRequested {
                    decision: decision.try_into().ok()?,
                }),
                Live::Decision {
                    subject,
                    decision,
                    pending,
                } => {
                    let subject = match subject {
                        Some(subject) => Some(subject.try_into().ok()?),
                        None => None,
                    };
                    let decision = decision.try_into().ok()?;
                    match pending {
                        true => ActivityInput::Pending { subject, decision },
                        false => observe(ActivityEvent::Decision { subject, decision }),
                    }
                }
                Live::DecisionReply { id, error } => observe(ActivityEvent::DecisionReply {
                    id: id.clone(),
                    error: error.clone(),
                }),
                Live::DecisionCancelled { id } => {
                    observe(ActivityEvent::DecisionCancelled { id: id.clone() })
                }
                Live::Commands { commands } => main(SessionEvent::Commands {
                    commands: commands.iter().map(Into::into).collect(),
                }),
                Live::PermissionMode { mode } => {
                    main(SessionEvent::PermissionMode { mode: mode.clone() })
                }
                Live::Models { models } => main(SessionEvent::Models {
                    models: models.clone(),
                }),
                Live::RateLimits { limits } => main(SessionEvent::RateLimits(limits.clone())),
                Live::McpServers { servers } => main(SessionEvent::McpServers {
                    servers: servers.iter().map(Into::into).collect(),
                }),
                Live::McpAuthorization { server, url } => main(SessionEvent::McpAuthorization {
                    server: server.clone(),
                    url: url.clone(),
                }),
                Live::ThinkingTokens { estimated } => main(SessionEvent::ThinkingTokens {
                    estimated: *estimated,
                }),
                Live::AccountPlan { name } => {
                    main(SessionEvent::AccountLabel(crate::account::AccountLabel {
                        name: None,
                        plan: Some(name.clone()),
                    }))
                }
                Live::Handshake { version, tools } => main(SessionEvent::Handshake {
                    version: version.clone(),
                    tools: tools.clone(),
                }),
                Live::HookRan { id, name, outcome } => main(SessionEvent::HookRan {
                    id: id.clone(),
                    name: name.clone(),
                    outcome: outcome.clone(),
                }),
                Live::ControlRefused { control, message } => main(SessionEvent::ControlRefused {
                    control: control.try_into().ok()?,
                    message: message.clone(),
                }),
                Live::RestoreTimings { subject, timings } => ActivityInput::RestoreTimings {
                    subject: subject.try_into().ok()?,
                    timings: durations(timings),
                },
                Live::Running { subject, turn, calls } => ActivityInput::Running {
                    subject: subject.try_into().ok()?,
                    turn: turn.map(Duration::from_millis),
                    calls: durations(calls),
                    at,
                },
                Live::Retain { subject } => ActivityInput::Retain(subject.try_into().ok()?),
                Live::Evict { subject } => ActivityInput::Evict(subject.try_into().ok()?),
                Live::Unknown => return None,
            }
        }
    })
}

impl From<&DecisionHandle> for WireHandle {
    fn from(handle: &DecisionHandle) -> Self {
        Self {
            generation: handle.generation,
            serial: handle.serial,
            request_id: handle.request_id.clone(),
        }
    }
}

impl From<&WireHandle> for DecisionHandle {
    fn from(handle: &WireHandle) -> Self {
        Self {
            generation: handle.generation,
            serial: handle.serial,
            request_id: handle.request_id.clone(),
        }
    }
}

impl From<&Subject> for WireSubject {
    fn from(subject: &Subject) -> Self {
        match subject {
            Subject::Main => Self::Main,
            Subject::Subagent(key) => Self::Subagent {
                key: key.as_str().into(),
            },
        }
    }
}

impl TryFrom<&WireSubject> for Subject {
    type Error = Unknown;
    fn try_from(subject: &WireSubject) -> Result<Self, Unknown> {
        match subject {
            WireSubject::Main => Ok(Self::Main),
            WireSubject::Subagent { key } => Ok(Self::Subagent(AgentKey::from_stored(key.clone()))),
            WireSubject::Unknown => Err(Unknown),
        }
    }
}

impl From<&crate::Decision> for WireDecision {
    fn from(decision: &crate::Decision) -> Self {
        Self {
            id: decision.id.clone(),
            delivery: match decision.delivery {
                crate::DecisionDelivery::Blocking => WireDelivery::Blocking,
                crate::DecisionDelivery::Async => WireDelivery::Async,
            },
            kind: match &decision.kind {
                crate::DecisionKind::Approval => WireDecisionKind::Approval,
                crate::DecisionKind::Questions(questions) => WireDecisionKind::Questions {
                    questions: questions.iter().map(Into::into).collect(),
                },
                crate::DecisionKind::Form { fields } => WireDecisionKind::Form {
                    fields: fields.iter().map(Into::into).collect(),
                },
                crate::DecisionKind::External { url } => {
                    WireDecisionKind::External { url: url.clone() }
                }
                crate::DecisionKind::Unsupported { reason } => WireDecisionKind::Unsupported {
                    reason: reason.clone(),
                },
            },
            policy: WirePolicy {
                allow: decision.policy.allow,
                deny: decision.policy.deny,
                prefer_deny: decision.policy.prefer_deny,
                interaction_required: decision.policy.interaction_required,
            },
            tool_use_id: decision.tool_use_id.clone(),
            tool_name: decision.tool_name.clone(),
            description: decision.description.clone(),
            input: decision.input.clone(),
            suggestions: decision
                .suggestions
                .iter()
                .map(|choice| WireDecisionChoice {
                    label: choice.label.clone(),
                    value: choice.value.clone(),
                    standing: choice.standing,
                })
                .collect(),
        }
    }
}

impl TryFrom<&WireDecision> for crate::Decision {
    type Error = Unknown;
    fn try_from(decision: &WireDecision) -> Result<Self, Unknown> {
        Ok(Self {
            delivery: match decision.delivery {
                WireDelivery::Blocking => crate::DecisionDelivery::Blocking,
                WireDelivery::Async => crate::DecisionDelivery::Async,
                WireDelivery::Unknown => return Err(Unknown),
            },
            // A kind this window cannot draw is still a Decision it can
            // refuse: it shows as one it cannot render.
            kind: match &decision.kind {
                WireDecisionKind::Approval => crate::DecisionKind::Approval,
                WireDecisionKind::Questions { questions } => {
                    crate::DecisionKind::Questions(questions.iter().map(Into::into).collect())
                }
                WireDecisionKind::Form { fields } => crate::DecisionKind::Form {
                    fields: fields
                        .iter()
                        .map(TryInto::try_into)
                        .collect::<Result<_, _>>()?,
                },
                WireDecisionKind::External { url } => {
                    crate::DecisionKind::External { url: url.clone() }
                }
                WireDecisionKind::Unsupported { reason } => crate::DecisionKind::Unsupported {
                    reason: reason.clone(),
                },
                WireDecisionKind::Unknown => crate::DecisionKind::Unsupported {
                    reason: "this window is older than its server".into(),
                },
            },
            policy: crate::DecisionPolicy {
                allow: decision.policy.allow,
                deny: decision.policy.deny,
                prefer_deny: decision.policy.prefer_deny,
                interaction_required: decision.policy.interaction_required,
            },
            id: decision.id.clone(),
            tool_use_id: decision.tool_use_id.clone(),
            tool_name: decision.tool_name.clone(),
            description: decision.description.clone(),
            input: decision.input.clone(),
            suggestions: decision
                .suggestions
                .iter()
                .map(|choice| crate::DecisionChoice {
                    label: choice.label.clone(),
                    value: choice.value.clone(),
                    standing: choice.standing,
                })
                .collect(),
        })
    }
}

impl From<&crate::questions::Question> for WireQuestion {
    fn from(question: &crate::questions::Question) -> Self {
        Self {
            id: question.id.clone(),
            question: question.question.clone(),
            header: question.header.clone(),
            options: question
                .options
                .iter()
                .map(|choice| WireQuestionChoice {
                    label: choice.label.clone(),
                    description: choice.description.clone(),
                    preview: choice.preview.clone(),
                })
                .collect(),
            multi_select: question.multi_select,
            secret: question.secret,
            allow_other: question.allow_other,
        }
    }
}

impl From<&WireQuestion> for crate::questions::Question {
    fn from(question: &WireQuestion) -> Self {
        Self {
            id: question.id.clone(),
            question: question.question.clone(),
            header: question.header.clone(),
            options: question
                .options
                .iter()
                .map(|choice| crate::questions::Choice {
                    label: choice.label.clone(),
                    description: choice.description.clone(),
                    preview: choice.preview.clone(),
                })
                .collect(),
            multi_select: question.multi_select,
            secret: question.secret,
            allow_other: question.allow_other,
        }
    }
}

impl From<&crate::FormField> for WireFormField {
    fn from(field: &crate::FormField) -> Self {
        use crate::FormFieldKind as Kind;
        Self {
            id: field.id.clone(),
            label: field.label.clone(),
            description: field.description.clone(),
            required: field.required,
            kind: match &field.kind {
                Kind::String {
                    min_length,
                    max_length,
                    default,
                } => WireFieldKind::String {
                    min_length: *min_length,
                    max_length: *max_length,
                    default: default.clone(),
                },
                Kind::Number {
                    minimum,
                    maximum,
                    default,
                } => WireFieldKind::Number {
                    minimum: *minimum,
                    maximum: *maximum,
                    default: *default,
                },
                Kind::Integer {
                    minimum,
                    maximum,
                    default,
                } => WireFieldKind::Integer {
                    minimum: *minimum,
                    maximum: *maximum,
                    default: *default,
                },
                Kind::Boolean { default } => WireFieldKind::Boolean { default: *default },
                Kind::Enum {
                    options,
                    multi_select,
                    min_items,
                    max_items,
                    default,
                } => WireFieldKind::Enum {
                    options: options
                        .iter()
                        .map(|choice| WireFormChoice {
                            value: choice.value.clone(),
                            label: choice.label.clone(),
                        })
                        .collect(),
                    multi_select: *multi_select,
                    min_items: *min_items,
                    max_items: *max_items,
                    default: default.clone(),
                },
            },
        }
    }
}

impl TryFrom<&WireFormField> for crate::FormField {
    type Error = Unknown;
    fn try_from(field: &WireFormField) -> Result<Self, Unknown> {
        use crate::FormFieldKind as Kind;
        Ok(Self {
            id: field.id.clone(),
            label: field.label.clone(),
            description: field.description.clone(),
            required: field.required,
            kind: match &field.kind {
                WireFieldKind::String {
                    min_length,
                    max_length,
                    default,
                } => Kind::String {
                    min_length: *min_length,
                    max_length: *max_length,
                    default: default.clone(),
                },
                WireFieldKind::Number {
                    minimum,
                    maximum,
                    default,
                } => Kind::Number {
                    minimum: *minimum,
                    maximum: *maximum,
                    default: *default,
                },
                WireFieldKind::Integer {
                    minimum,
                    maximum,
                    default,
                } => Kind::Integer {
                    minimum: *minimum,
                    maximum: *maximum,
                    default: *default,
                },
                WireFieldKind::Boolean { default } => Kind::Boolean { default: *default },
                WireFieldKind::Enum {
                    options,
                    multi_select,
                    min_items,
                    max_items,
                    default,
                } => Kind::Enum {
                    options: options
                        .iter()
                        .map(|choice| crate::FormChoice {
                            value: choice.value.clone(),
                            label: choice.label.clone(),
                        })
                        .collect(),
                    multi_select: *multi_select,
                    min_items: *min_items,
                    max_items: *max_items,
                    default: default.clone(),
                },
                WireFieldKind::Unknown => return Err(Unknown),
            },
        })
    }
}

impl From<&crate::DecisionAnswer> for WireAnswer {
    fn from(answer: &crate::DecisionAnswer) -> Self {
        use crate::DecisionAnswer as Answer;
        match answer {
            Answer::Allow { input } => Self::Allow {
                input: input.clone(),
            },
            Answer::Deny { message } => Self::Deny {
                message: message.clone(),
            },
            Answer::AllowAlways { input, suggestion } => Self::AllowAlways {
                input: input.clone(),
                suggestion: suggestion.clone(),
            },
            Answer::Choose { value } => Self::Choose {
                value: value.clone(),
            },
            Answer::Questions { answers } => Self::Questions {
                answers: answers
                    .iter()
                    .map(|answer| WireQuestionAnswer {
                        picks: answer.picks.clone(),
                        other: answer.other.clone(),
                    })
                    .collect(),
            },
            Answer::Form { values } => Self::Form {
                values: values.clone(),
            },
            Answer::Cancel => Self::Cancel,
        }
    }
}

impl TryFrom<&WireAnswer> for crate::DecisionAnswer {
    type Error = Unknown;
    fn try_from(answer: &WireAnswer) -> Result<Self, Unknown> {
        Ok(match answer {
            WireAnswer::Allow { input } => Self::Allow {
                input: input.clone(),
            },
            WireAnswer::Deny { message } => Self::Deny {
                message: message.clone(),
            },
            WireAnswer::AllowAlways { input, suggestion } => Self::AllowAlways {
                input: input.clone(),
                suggestion: suggestion.clone(),
            },
            WireAnswer::Choose { value } => Self::Choose {
                value: value.clone(),
            },
            WireAnswer::Questions { answers } => Self::Questions {
                answers: answers
                    .iter()
                    .map(|answer| crate::questions::Answer {
                        picks: answer.picks.clone(),
                        other: answer.other.clone(),
                    })
                    .collect(),
            },
            WireAnswer::Form { values } => Self::Form {
                values: values.clone(),
            },
            WireAnswer::Cancel => Self::Cancel,
            WireAnswer::Unknown => return Err(Unknown),
        })
    }
}

impl From<&crate::SessionCommand> for WireCommand {
    fn from(command: &crate::SessionCommand) -> Self {
        Self {
            name: command.name.clone(),
            description: command.description.clone(),
            path: command.path.clone(),
            source: command.source.clone(),
        }
    }
}

impl From<&WireCommand> for crate::SessionCommand {
    fn from(command: &WireCommand) -> Self {
        Self {
            name: command.name.clone(),
            description: command.description.clone(),
            path: command.path.clone(),
            source: command.source.clone(),
        }
    }
}

impl From<crate::session_file::Candidate> for WireSession {
    fn from(found: crate::session_file::Candidate) -> Self {
        Self {
            provider: found.provider,
            path: found.path,
            modified_ms: found
                .modified
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|since| since.as_millis() as u64),
            title: found.title,
            cwd: found.cwd,
            session_id: found.session_id,
        }
    }
}

impl From<WireSession> for crate::session_file::Candidate {
    fn from(found: WireSession) -> Self {
        Self {
            provider: found.provider,
            path: found.path,
            modified: found
                .modified_ms
                .map(|ms| std::time::UNIX_EPOCH + Duration::from_millis(ms)),
            title: found.title,
            cwd: found.cwd,
            session_id: found.session_id,
        }
    }
}

impl From<&crate::McpServer> for WireMcpServer {
    fn from(server: &crate::McpServer) -> Self {
        use crate::McpStatus as Status;
        Self {
            name: server.name.clone(),
            status: match server.status {
                Status::Connected => WireMcpStatus::Connected,
                Status::Connecting => WireMcpStatus::Connecting,
                Status::NeedsAuth => WireMcpStatus::NeedsAuth,
                Status::Failed => WireMcpStatus::Failed,
                Status::Disabled => WireMcpStatus::Disabled,
                Status::Unknown => WireMcpStatus::Unknown,
            },
            error: server.error.clone(),
        }
    }
}

impl From<&WireMcpServer> for crate::McpServer {
    fn from(server: &WireMcpServer) -> Self {
        use crate::McpStatus as Status;
        Self {
            name: server.name.clone(),
            // The provider's own `Unknown` and a status this build does not
            // know read the same.
            status: match server.status {
                WireMcpStatus::Connected => Status::Connected,
                WireMcpStatus::Connecting => Status::Connecting,
                WireMcpStatus::NeedsAuth => Status::NeedsAuth,
                WireMcpStatus::Failed => Status::Failed,
                WireMcpStatus::Disabled => Status::Disabled,
                WireMcpStatus::Unknown => Status::Unknown,
            },
            error: server.error.clone(),
        }
    }
}

impl From<&crate::ControlKind> for WireControlKind {
    fn from(kind: &crate::ControlKind) -> Self {
        use crate::ControlKind as Kind;
        match kind {
            Kind::RefreshContext => Self::RefreshContext,
            Kind::RefreshMcp => Self::RefreshMcp,
            Kind::ReconnectMcp => Self::ReconnectMcp,
            Kind::LoginMcp => Self::LoginMcp,
            Kind::ReloadMcp => Self::ReloadMcp,
            Kind::StopTask => Self::StopTask,
            Kind::BackgroundTasks => Self::BackgroundTasks,
            Kind::SetPermissionMode => Self::SetPermissionMode,
            Kind::Rewind => Self::Rewind,
            Kind::RewindFiles => Self::RewindFiles,
        }
    }
}

impl TryFrom<&WireControlKind> for crate::ControlKind {
    type Error = Unknown;
    fn try_from(kind: &WireControlKind) -> Result<Self, Unknown> {
        use WireControlKind as Kind;
        Ok(match kind {
            Kind::RefreshContext => Self::RefreshContext,
            Kind::RefreshMcp => Self::RefreshMcp,
            Kind::ReconnectMcp => Self::ReconnectMcp,
            Kind::LoginMcp => Self::LoginMcp,
            Kind::ReloadMcp => Self::ReloadMcp,
            Kind::StopTask => Self::StopTask,
            Kind::BackgroundTasks => Self::BackgroundTasks,
            Kind::SetPermissionMode => Self::SetPermissionMode,
            Kind::Rewind => Self::Rewind,
            Kind::RewindFiles => Self::RewindFiles,
            Kind::Unknown => return Err(Unknown),
        })
    }
}

impl From<&crate::SessionControl> for WireControl {
    fn from(control: &crate::SessionControl) -> Self {
        use crate::SessionControl as Control;
        match control {
            Control::RefreshContext => Self::RefreshContext,
            Control::RefreshMcp => Self::RefreshMcp,
            Control::ReconnectMcp { server } => Self::ReconnectMcp {
                server: server.clone(),
            },
            Control::LoginMcp { server } => Self::LoginMcp {
                server: server.clone(),
            },
            Control::ReloadMcp => Self::ReloadMcp,
            Control::StopTask { id } => Self::StopTask { id: id.clone() },
            Control::BackgroundTasks => Self::BackgroundTasks,
            Control::SetPermissionMode { mode } => Self::SetPermissionMode { mode: mode.clone() },
        }
    }
}

impl TryFrom<&WireControl> for crate::SessionControl {
    type Error = Unknown;
    fn try_from(control: &WireControl) -> Result<Self, Unknown> {
        Ok(match control {
            WireControl::RefreshContext => Self::RefreshContext,
            WireControl::RefreshMcp => Self::RefreshMcp,
            WireControl::ReconnectMcp { server } => Self::ReconnectMcp {
                server: server.clone(),
            },
            WireControl::LoginMcp { server } => Self::LoginMcp {
                server: server.clone(),
            },
            WireControl::ReloadMcp => Self::ReloadMcp,
            WireControl::StopTask { id } => Self::StopTask { id: id.clone() },
            WireControl::BackgroundTasks => Self::BackgroundTasks,
            WireControl::SetPermissionMode { mode } => {
                Self::SetPermissionMode { mode: mode.clone() }
            }
            WireControl::Unknown => return Err(Unknown),
        })
    }
}

impl From<&WorkspaceChoice> for WireChoice {
    fn from(choice: &WorkspaceChoice) -> Self {
        match choice {
            WorkspaceChoice::Main { checkout } => Self::Main {
                checkout: checkout.clone(),
            },
            WorkspaceChoice::Branch { checkout, branch } => Self::Branch {
                checkout: checkout.clone(),
                branch: branch.clone(),
            },
            WorkspaceChoice::NewBranch { checkout } => Self::NewBranch {
                checkout: checkout.clone(),
            },
            WorkspaceChoice::NewWorktree { repo } => Self::NewWorktree { repo: repo.clone() },
            WorkspaceChoice::NamedWorktree { repo, branch, base } => Self::NamedWorktree {
                repo: repo.clone(),
                branch: branch.clone(),
                base: base.clone(),
            },
            WorkspaceChoice::ExistingWorktree { repo, path } => Self::ExistingWorktree {
                repo: repo.clone(),
                path: path.clone(),
            },
        }
    }
}

impl TryFrom<&WireChoice> for WorkspaceChoice {
    type Error = Unknown;
    fn try_from(choice: &WireChoice) -> Result<Self, Unknown> {
        Ok(match choice {
            WireChoice::Main { checkout } => Self::Main {
                checkout: checkout.clone(),
            },
            WireChoice::Branch { checkout, branch } => Self::Branch {
                checkout: checkout.clone(),
                branch: branch.clone(),
            },
            WireChoice::NewBranch { checkout } => Self::NewBranch {
                checkout: checkout.clone(),
            },
            WireChoice::NewWorktree { repo } => Self::NewWorktree { repo: repo.clone() },
            WireChoice::NamedWorktree { repo, branch, base } => Self::NamedWorktree {
                repo: repo.clone(),
                branch: branch.clone(),
                base: base.clone(),
            },
            WireChoice::ExistingWorktree { repo, path } => Self::ExistingWorktree {
                repo: repo.clone(),
                path: path.clone(),
            },
            WireChoice::Unknown => return Err(Unknown),
        })
    }
}

impl From<&WorkspaceBinding> for WireBinding {
    fn from(binding: &WorkspaceBinding) -> Self {
        match binding {
            WorkspaceBinding::Main { checkout } => Self::Main {
                checkout: checkout.clone(),
            },
            WorkspaceBinding::Worktree { repo, path } => Self::Worktree {
                repo: repo.clone(),
                path: path.clone(),
            },
        }
    }
}

impl TryFrom<&WireBinding> for WorkspaceBinding {
    type Error = Unknown;
    fn try_from(binding: &WireBinding) -> Result<Self, Unknown> {
        Ok(match binding {
            WireBinding::Main { checkout } => Self::Main {
                checkout: checkout.clone(),
            },
            WireBinding::Worktree { repo, path } => Self::Worktree {
                repo: repo.clone(),
                path: path.clone(),
            },
            WireBinding::Unknown => return Err(Unknown),
        })
    }
}

impl From<&crate::account::Account> for WireAccount {
    fn from(account: &crate::account::Account) -> Self {
        match account {
            crate::account::Account::Cli => Self::Cli,
            crate::account::Account::Held(id) => Self::Held { id: id.clone() },
        }
    }
}

impl From<&crate::account::ActiveAccounts> for Vec<WireActiveAccount> {
    fn from(active: &crate::account::ActiveAccounts) -> Self {
        active
            .iter()
            .map(|(provider, account, set_ms)| WireActiveAccount {
                provider,
                account: account.into(),
                set_ms: Some(set_ms),
            })
            .collect()
    }
}

impl crate::account::AccountSet {
    /// The set a machine sent in `held_accounts`: `None` from a Server that
    /// does not share its set (one that sends no `removed`). An account or
    /// active setting of a kind this build does not know is left out.
    pub fn from_wire(
        accounts: &[WireHeldAccount],
        endpoints: &[WireHeldEndpoint],
        removed: Option<&[WireRemovedAccount]>,
        active: &[WireActiveAccount],
    ) -> Option<Self> {
        use crate::account::{Held, Record, Token};
        let mut set = Self::default();
        for held in endpoints {
            if let Ok(endpoint) = held.endpoint.to_core(held.made_ms) {
                set.apply(Record {
                    id: held.id.clone(),
                    changed_ms: held.changed_ms,
                    held: Some(Held::Endpoint(endpoint)),
                });
            }
        }
        for account in accounts {
            set.apply(Record {
                id: account.id.clone(),
                changed_ms: account.changed_ms.unwrap_or(account.made_ms),
                held: Some(Held::Token(Token {
                    provider: account.provider,
                    label: account.label.clone(),
                    made_ms: account.made_ms,
                })),
            });
        }
        for marker in removed? {
            set.apply(Record {
                id: marker.id.clone(),
                changed_ms: marker.changed_ms,
                held: None,
            });
        }
        for each in active {
            if let Ok(account) = (&each.account).try_into() {
                set.activate(each.provider, account, each.set_ms.unwrap_or_default());
            }
        }
        Some(set)
    }

    /// Its Endpoints, as `held_accounts` sends them.
    pub fn endpoints_wire(&self) -> Vec<WireHeldEndpoint> {
        self.records().filter_map(WireHeldEndpoint::of).collect()
    }

    /// Its removals, as `held_accounts` sends them.
    pub fn removed_wire(&self) -> Vec<WireRemovedAccount> {
        self.records()
            .filter(|record| record.held.is_none())
            .map(|record| WireRemovedAccount {
                id: record.id.clone(),
                changed_ms: record.changed_ms,
            })
            .collect()
    }
}

impl From<&crate::endpoint::Endpoint> for WireEndpoint {
    fn from(endpoint: &crate::endpoint::Endpoint) -> Self {
        Self {
            address: endpoint.address.to_string(),
            models: endpoint.models.clone(),
            context: endpoint.context,
            home: endpoint.home.clone(),
        }
    }
}

impl WireHeldEndpoint {
    /// `record` as a window is shown it, when it is an Endpoint's, with no
    /// hosting, what its server reported nor where it stands toward its
    /// rest: only its home adds those.
    pub fn of(record: &crate::account::Record) -> Option<Self> {
        let endpoint = record.held.as_ref()?.endpoint()?;
        Some(Self {
            id: record.id.clone(),
            endpoint: endpoint.into(),
            made_ms: endpoint.made_ms,
            changed_ms: record.changed_ms,
            hosting: None,
            reported: None,
            resting: None,
        })
    }
}

impl WireEndpoint {
    /// The Endpoint it describes, added at `made_ms`; or why its address
    /// is none.
    pub fn to_core(&self, made_ms: i64) -> Result<crate::endpoint::Endpoint, String> {
        Ok(crate::endpoint::Endpoint {
            address: crate::endpoint::Address::parse(&self.address)?,
            models: self.models.clone(),
            context: self.context,
            made_ms,
            home: self.home.clone(),
        })
    }
}

impl TryFrom<&WireAccount> for crate::account::Account {
    type Error = Unknown;
    fn try_from(account: &WireAccount) -> Result<Self, Unknown> {
        Ok(match account {
            WireAccount::Cli => Self::Cli,
            WireAccount::Held { id } => Self::Held(id.clone()),
            WireAccount::Unknown => return Err(Unknown),
        })
    }
}

impl From<&crate::TurnOutcome> for WireOutcome {
    fn from(outcome: &crate::TurnOutcome) -> Self {
        match outcome {
            crate::TurnOutcome::Completed => Self::Completed,
            crate::TurnOutcome::Interrupted => Self::Interrupted,
            crate::TurnOutcome::Error(message) => Self::Error {
                message: message.clone(),
            },
        }
    }
}

impl TryFrom<&WireOutcome> for crate::TurnOutcome {
    type Error = Unknown;
    fn try_from(outcome: &WireOutcome) -> Result<Self, Unknown> {
        Ok(match outcome {
            WireOutcome::Completed => Self::Completed,
            WireOutcome::Interrupted => Self::Interrupted,
            WireOutcome::Error { message } => Self::Error(message.clone()),
            WireOutcome::Unknown => return Err(Unknown),
        })
    }
}

#[cfg(test)]
mod tests;

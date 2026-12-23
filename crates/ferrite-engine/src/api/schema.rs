//! Every API operation, declared once (after Herdr's `define_operations!`):
//! its wire name, its parameters, which of them the CLI takes in order,
//! and the line `ferrite help` says. The wire enum, the catalog the CLI
//! parses by, and the JSON Schema (`ferrite --schema`) all come from that
//! one declaration. Names are append-only, as the client contract's are:
//! never renamed or removed; a new parameter is optional.
//!
//! A refusal's `code` is one of these, stable as the names are:
//!
//! - `invalid_request`, `unknown_method`: the line, or its parameters.
//! - `unknown_thread`, `project_not_found`, `unknown_decision`: no such
//!   open Thread (parked, for `thread.revive`), Project, or pending
//!   Decision on the Thread.
//! - `agent_blocked`: a Decision waits; nothing was sent.
//! - `agent_not_ready`: `thread.start --ready` found the agent blocked, or
//!   not up within its time; the refusal names the Thread, which stays.
//! - `agent_prompt_stalled`, `timeout`: a wait gave up; nothing was undone.
//! - `thread_closed`: the Thread closed while a wait ran.
//! - `no_headless_window`: a `window.*` action, and no `ferrite
//!   --headless` window is attached to take it.
//! - `worktree_not_found`: no linked worktree is at that path.
//! - `dirty_worktree_requires_force`: the worktree holds changes; nothing
//!   was removed (there is no force).
//! - `already_answered`, `invalid_answer`: a Decision's answer.
//! - `unknown_task`: no Task has that id.
//! - `unknown_workflow`, `unknown_step`: no Workflow, or no Step in it,
//!   has that id.
//! - `not_a_worker`: `report` from a Thread that is no Task's Worker, or
//!   from no Thread. A report is always about the Thread it runs in.
//! - `not_now`: the Task's state does not allow it (delete a working
//!   Task: stop it first).
//! - `unknown_proposal`: no proposal has that id.
//! - `not_a_coordinator`: `proposal raise` from a Thread that is no
//!   Project's Coordinator.
//! - `propose_instead`: a Coordinator's Thread asked for what only the
//!   operator does; it raises a proposal instead.
//! - `thread_parked`: that Thread is parked, not gone; the refusal names
//!   it (`thread.revive` starts it again).
//! - `linked_machines_off`: a `thread.start` from another machine's
//!   Thread (`delegated_from`), or a `delegate.start`, while this
//!   machine's Settings › Labs › Linked machines is off.
//! - `unknown_delegate`: the Thread started no Delegate with that id
//!   (T3 Code's `task_not_found`).
//! - `target_required`: a `delegate.start` left out what it must name
//!   there, its `project` or `model` (T3 Code's `target_required`).
//! - `failed`: anything else, in its own words.
//! - `server_unavailable`: the CLI's own, no Server answered.
//!
//! Thread ids are the Store's, so they hold across a Server's restart
//! (ADR 0029); a Thread's `attention_seq` and `completion_seq` are one
//! count for every Thread of the Server's `boot`, never reset by a park or
//! a revive, and start over with another `boot` when it restarts.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use ferrite_core::delegate::DelegateId;
use ferrite_core::drive;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::protocol::{WireAnswer, WireSound};
use ferrite_core::provider::Provider;
use ferrite_core::runtime_mode::RuntimeMode;
use ferrite_core::{Attention, DelegatedFrom, ThreadId};

/// One operation as the CLI and `ferrite help` know it.
pub struct Operation {
    /// The wire name, `group.verb`; the CLI spells it `ferrite group verb`.
    pub name: &'static str,
    /// The parameters the CLI takes without a flag, in order.
    pub positional: &'static [&'static str],
    pub summary: &'static str,
    pub callers: Callers,
    /// The JSON Schema of its parameters.
    pub params: fn() -> schemars::Schema,
}

impl Operation {
    /// `thread.start` → (`thread`, `start`).
    pub fn words(&self) -> (&'static str, &'static str) {
        self.name
            .split_once('.')
            .expect("an operation is group.verb")
    }
}

macro_rules! operations {
    ($( $variant:ident($params:ty) => $name:literal, [$($positional:literal),*], $callers:ident, $summary:literal; )*) => {
        /// What a request asks for, and with what.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "method", content = "params")]
        pub enum Method {
            $(#[doc = $summary] #[serde(rename = $name)] $variant($params),)*
        }

        impl Method {
            pub const OPERATIONS: &'static [Operation] = &[
                $(Operation {
                    name: $name,
                    positional: &[$($positional),*],
                    summary: $summary,
                    callers: Callers::$callers,
                    params: || schemars::schema_for!($params),
                },)*
            ];

            pub fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $name,)*
                }
            }

            /// Who may call it.
            pub fn callers(&self) -> Callers {
                match self {
                    $(Self::$variant(_) => Callers::$callers,)*
                }
            }
        }
    };
}

impl Method {
    /// The Thread this is asked of, open or parked: what waits while that
    /// Thread is being opened.
    pub fn thread(&self) -> Option<ThreadId> {
        match self {
            Self::ThreadGet(on) | Self::ThreadFocus(on) | Self::ThreadClose(on) | Self::AgentInterrupt(on) => {
                Some(on.thread)
            }
            Self::ThreadRename(on) => Some(on.thread),
            Self::ThreadRevive(on) => Some(on.thread),
            Self::AgentPrompt(on) => Some(on.thread),
            Self::AgentWait(on) => Some(on.thread),
            Self::AgentRead(on) => Some(on.thread),
            Self::DecisionList(on) => on.thread,
            Self::DecisionAnswer(on) => Some(on.thread),
            _ => None,
        }
    }
}

operations! {
    ThreadStart(ThreadStartParams) => "thread.start", [], Operator,
        "Start a Thread: a new agent Session working in a directory.";
    ThreadList(Empty) => "thread.list", [], Anyone,
        "List the open Threads and their Attention.";
    ThreadGet(ThreadParams) => "thread.get", ["thread"], Anyone,
        "One open Thread and its Attention.";
    ThreadFocus(ThreadParams) => "thread.focus", ["thread"], Operator,
        "Land every Ferrite window on a Thread.";
    ThreadRename(ThreadRenameParams) => "thread.rename", ["thread", "title"], Operator,
        "Give a Thread a title.";
    ThreadClose(ThreadParams) => "thread.close", ["thread"], Operator,
        "Park a Thread: its Session ends, its history stays.";
    AgentPrompt(AgentPromptParams) => "agent.prompt", ["thread", "text"], Operator,
        "Send a Thread's agent a prompt; with wait, until it settles.";
    AgentWait(AgentWaitParams) => "agent.wait", ["thread"], Anyone,
        "Wait until a Thread's agent settles, reaches one Attention, or ends its turn.";
    AgentRead(AgentReadParams) => "agent.read", ["thread"], Anyone,
        "The tail of a Thread's transcript, as plain text.";
    AgentInterrupt(ThreadParams) => "agent.interrupt", ["thread"], Operator,
        "Stop a Thread's running turn, as the operator's Esc does.";
    DecisionList(DecisionListParams) => "decision.list", [], Anyone,
        "The pending Decisions, of every Thread or of one.";
    DecisionAnswer(DecisionAnswerParams) => "decision.answer", ["thread", "decision"], Operator,
        "Answer a pending Decision. Only on the operator's word.";
    ProjectList(MachineParams) => "project.list", [], Anyone,
        "List the Projects, how many open Threads each has, and the focused one; or a saved machine's.";
    ProjectGet(ProjectParams) => "project.get", ["project"], Anyone,
        "One Project.";
    ProjectOpen(ProjectOpenParams) => "project.open", [], Operator,
        "The Project holding a directory, registered if there is none.";
    ProjectRename(ProjectRenameParams) => "project.rename", ["project", "label"], Operator,
        "Give a Project a label.";
    ProjectClose(ProjectParams) => "project.close", ["project"], Operator,
        "Park every open Thread of a Project.";
    WorktreeCreate(WorktreeCreateParams) => "worktree.create", [], Operator,
        "Make a new worktree of a repository on a new branch, for a Thread to start in.";
    WorktreeRemove(WorktreeRemoveParams) => "worktree.remove", ["path"], Operator,
        "Remove a clean worktree, parking the Threads in it; its branch stays. Never forced.";
    MachineList(MachineListParams) => "machine.list", [], Anyone,
        "The saved machines another Server is asked on (--machine), and with reach whether each answers now.";
    EventsSubscribe(EventsSubscribeParams) => "events.subscribe", [], Anyone,
        "What the Threads are now, then every change as it happens.";
    NotificationShow(NotificationShowParams) => "notification.show", ["title"], Operator,
        "Show a toast in every Ferrite window.";
    ProjectFocus(ProjectParams) => "project.focus", ["project"], Operator,
        "Land every Ferrite window on a Project's first open Thread.";
    ThreadRevive(ThreadReviveParams) => "thread.revive", ["thread"], Operator,
        "Start a parked Thread's agent again in place, keeping its id.";
    TaskStart(TaskStartParams) => "task.start", ["instructions"], Operator,
        "Hand a Project's Factory a one-off Task: one agent in its own worktree.";
    TaskList(TaskListParams) => "task.list", [], Anyone,
        "The Factory's Tasks, of every Project or of one.";
    TaskGet(TaskParams) => "task.get", ["task"], Anyone,
        "One Task: its state, activity, Worker and worktree.";
    TaskStop(TaskParams) => "task.stop", ["task"], Operator,
        "Stop a Task: its Worker is interrupted.";
    TaskResume(TaskParams) => "task.resume", ["task"], Operator,
        "Resume a stopped Task: its Worker carries on.";
    TaskDelete(TaskParams) => "task.delete", ["task"], Operator,
        "Delete a Queued, Stopped or Completed Task; its worktree only if clean.";
    ReportOutcome(ReportOutcomeParams) => "report.outcome", ["outcome", "summary"], Worker,
        "A Worker reports its Task finished, or unable to finish and what it tried.";
    WorkflowCreate(WorkflowCreateParams) => "workflow.create", [], Anyone,
        "Make a Project's Workflow, Blank or from the issue_to_reviewed_pr template.";
    WorkflowList(TaskListParams) => "workflow.list", [], Anyone,
        "The Factory's Workflows, of every Project or of one.";
    WorkflowGet(WorkflowParams) => "workflow.get", ["workflow"], Anyone,
        "One Workflow: its draft, saved versions and the draft's problems.";
    WorkflowRename(WorkflowRenameParams) => "workflow.rename", ["workflow", "name"], Anyone,
        "Rename a Workflow's draft.";
    WorkflowSave(WorkflowParams) => "workflow.save", ["workflow"], Operator,
        "Save a Workflow's draft as its next version. Starts nothing.";
    StepAdd(StepAddParams) => "step.add", ["workflow"], Anyone,
        "Add a Step to a Workflow's draft, after a Step or last.";
    StepEdit(StepEditParams) => "step.edit", ["workflow", "step"], Anyone,
        "Change a Step: name, instructions, skills, provider, model, effort, routes, fresh.";
    StepMove(StepMoveParams) => "step.move", ["workflow", "step", "to"], Anyone,
        "Move a Step to a place in the outline (0 is first).";
    StepDelete(StepParams) => "step.delete", ["workflow", "step"], Anyone,
        "Delete a Step; routes to it stay, flagged.";
    ReportQuestion(ReportQuestionParams) => "report.question", ["text"], Worker,
        "A Worker asks the operator; its Task waits in Needs human for the answer.";
    TaskAnswer(TaskAnswerParams) => "task.answer", ["task", "text"], Operator,
        "Answer a Task's question: the agent that asked continues with it.";
    TaskApprove(TaskParams) => "task.approve", ["task"], Operator,
        "Approve a Task that is Ready to approve: what follows approval runs.";
    TaskRework(TaskReworkParams) => "task.rework", ["task", "feedback"], Operator,
        "Send a Task back with feedback, to the Workflow's rework recipient or one chosen.";
    TaskRedirect(TaskRedirectParams) => "task.redirect", ["task", "to"], Operator,
        "Send one Task to a Step, skipping Steps, then its routes or back to you. The Workflow is unchanged.";
    WorkflowApproval(WorkflowApprovalParams) => "workflow.approval", ["workflow"], Anyone,
        "Change who approves a Workflow's draft: you or an agent, its instructions, what follows, where rework goes.";
    WorkflowStart(WorkflowStartParams) => "workflow.start", ["workflow", "start"], Anyone,
        "Set how a Workflow's draft starts Tasks: manual, schedule, github_issue, github_pr or external.";
    WorkflowAutomation(WorkflowAutomationParams) => "workflow.automation", ["workflow", "turn"], Operator,
        "Turn a Workflow's automatic starts on, pause, resume or off. Saving never turns them on.";
    WorkflowBacklog(WorkflowBacklogParams) => "workflow.backlog", ["workflow", "take"], Operator,
        "Take, or pass over, what already matched when a GitHub start was turned on.";
    TaskSubmit(TaskSubmitParams) => "task.submit", ["workflow", "identity", "instructions"], Operator,
        "Submit a Task to a Workflow that starts from your own script; a repeated identity returns its Task.";
    ReportRevision(ReportRevisionParams) => "report.revision", ["head"], Worker,
        "A Worker reports its Task's PR head (and which PR, the first time): each new head is a revision.";
    ReportEvidence(ReportEvidenceParams) => "report.evidence", ["text"], Worker,
        "A Worker keeps what a check or tool showed as evidence, about the PR's current revision.";
    ProposalRaise(ProposalRaiseParams) => "proposal.raise", ["act"], Coordinator,
        "The Coordinator proposes starting a Task, saving a version, automatic starts or a redirect; nothing happens until the user accepts.";
    ProposalList(TaskListParams) => "proposal.list", [], Anyone,
        "The Coordinators' proposals, pending, accepted or dismissed, of every Project or of one.";
    ProposalAccept(ProposalParams) => "proposal.accept", ["proposal"], Operator,
        "Accept a proposal: its act runs as the user's. Only on the user's word.";
    ProposalDismiss(ProposalParams) => "proposal.dismiss", ["proposal"], Operator,
        "Dismiss a proposal: nothing changes.";
    CoordinatorSay(CoordinatorSayParams) => "coordinator.say", ["text"], Operator,
        "Say something to a Project's Coordinator, starting it on first use.";
    CoordinatorSet(CoordinatorSetParams) => "coordinator.set", ["provider"], Operator,
        "Choose the Coordinator's provider, model and effort, from its next turn.";
    TaskClear(TaskClearParams) => "task.clear", [], Operator,
        "Move a Project's Completed Tasks to its Archive now, off the board; they are kept whole.";
    WindowKey(drive::Keys) => "window.key", ["keys"], Operator,
        "Press keys in the headless window (`ferrite --headless`), in order.";
    WindowType(drive::Text) => "window.type", ["text"], Operator,
        "Type text into whatever holds the headless window's keyboard.";
    WindowClick(drive::Click) => "window.click", [], Operator,
        "Click in the headless window: an element by its debug selector, or a point.";
    WindowFind(drive::Find) => "window.find", ["selector"], Operator,
        "Where the headless window last drew an element, by its debug selector.";
    WindowShot(drive::Shot) => "window.shot", ["path"], Operator,
        "Save the headless window's frame as a PNG at a path.";
    WindowAttach(drive::Attach) => "window.attach", ["paths"], Operator,
        "Stage local files in the focused headless Composer, using absolute paths on the window's computer.";
    WindowResize(drive::Resize) => "window.resize", ["width", "height"], Operator,
        "Resize the headless window, in logical pixels, never under the app window's least size.";
    WindowDrag(drive::Drag) => "window.drag", [], Operator,
        "Drag in the headless window with the left button: from a selector or a point, to a selector or a point.";
    WindowScroll(drive::Scroll) => "window.scroll", ["lines"], Operator,
        "Turn the wheel in the headless window by a number of lines, down or up, over a selector or a point.";
    WindowText(drive::Find) => "window.text", ["selector"], Operator,
        "The text the headless window last showed inside an element, by its debug selector, line by line.";
    WindowFocus(Empty) => "window.focus", [], Operator,
        "What holds the headless window's keyboard: its key contexts, nearest debug selector and name.";
    IdentityGet(Empty) => "identity.get", [], Anyone,
        "This Server's identity: its server_id, the same over every route to it, ssh or a paired link.";
    ThreadStop(ThreadParams) => "thread.stop", ["thread"], Operator,
        "Stop everything a Thread runs: Main's turn, its subagents and background commands. Its queued prompts go back to the Composer.";
    ProviderList(MachineParams) => "provider.list", [], Anyone,
        "The providers this machine, or a saved one, runs Threads on: their models, efforts and the modes a Thread may be capped at.";
    AgentResult(ThreadParams) => "agent.result", ["thread"], Anyone,
        "How a Thread's latest turn ended and its final reply in full, a parked Thread's too.";
    PrWatch(PrWatchParams) => "pr.watch", ["url"], Anyone,
        "Watch an open PR for a Thread: its agent is woken on failed checks, passed required checks, new comments or reviews, conflicts, and once on merge or close.";
    PrUnwatch(PrParams) => "pr.unwatch", ["url"], Anyone,
        "Stop watching a PR for a Thread.";
    DelegateStart(DelegateStartParams) => "delegate.start", ["machine", "task"], Operator,
        "Start a Delegate: a Thread on another saved machine does one task for a Thread here, and its ending wakes that Thread's agent with its result.";
    DelegateGet(DelegateParams) => "delegate.get", ["delegate"], Anyone,
        "One of a Thread's Delegates: its status and, once it ended, its result.";
    DelegateList(DelegateListParams) => "delegate.list", [], Anyone,
        "A Thread's Delegates, or every open Thread's.";
    DelegateCancel(DelegateCancelParams) => "delegate.cancel", ["delegate"], Operator,
        "Cancel a Delegate: it ends here at once, and its Thread there is stopped.";
    DelegateDefaults(ThreadParams) => "delegate.defaults", ["thread"], Anyone,
        "What a Delegate a Thread starts runs on when the start names none: the provider, model and effort that Thread runs on, and the mode it may go to.";
    SubagentStart(SubagentStartParams) => "subagent.start", ["task"], Operator,
        "Start a Subagent inside a Thread (same or another provider, locally or on a saved machine) without creating a standalone Thread.";
    SubagentGet(SubagentParams) => "subagent.get", ["subagent"], Anyone,
        "Read one managed Subagent of a Thread: its status and final summary once finished.";
    SubagentList(SubagentListParams) => "subagent.list", [], Anyone,
        "List managed Subagents of a Thread.";
    SubagentStop(SubagentParams) => "subagent.stop", ["subagent"], Operator,
        "Stop one running managed Subagent without interrupting its parent Thread.";
    SubagentSend(SubagentSendParams) => "subagent.send", ["subagent", "message"], Operator,
        "Send a follow-up message or mid-turn steer to a live managed Subagent.";
    SubagentHostStart(SubagentHostStartParams) => "subagent.host_start", ["task"], Operator,
        "Host an ephemeral remote Subagent Session on this Server without creating a Thread.";
    SubagentHostPoll(SubagentHostPollParams) => "subagent.host_poll", ["subagent"], Anyone,
        "Poll events from a hosted remote Subagent Session.";
    SubagentHostAnswer(SubagentHostAnswerParams) => "subagent.host_answer", ["subagent", "decision"], Operator,
        "Answer a pending Decision on a hosted remote Subagent Session.";
    SubagentHostStop(SubagentHostParams) => "subagent.host_stop", ["subagent"], Operator,
        "Stop a hosted remote Subagent Session.";
    SubagentHostSend(SubagentHostSendParams) => "subagent.host_send", ["subagent", "message"], Operator,
        "Send a follow-up message or mid-turn steer to a hosted remote Subagent Session.";
    EndpointHold(EndpointHoldParams) => "endpoint.hold", ["endpoint", "holder"], Operator,
        "Ask for a place on a self-hosted server this Server is home to, for a Session on another computer: where the holder stands, answered once it moves or the wait ends.";
    EndpointRelease(EndpointReleaseParams) => "endpoint.release", ["endpoint", "holder"], Operator,
        "Give back a place, or a spot in line, on a self-hosted server this Server is home to.";
    EndpointAddress(EndpointParams) => "endpoint.address", ["endpoint"], Operator,
        "Where a self-hosted server this Server is home to listens on this computer's loopback, for a connection carried to it from another computer.";
    ToolsList(ToolsListParams) => "tools.list", [], Anyone,
        "List the Ferrite tools offered to a Thread.";
    ToolsCall(ToolsCallParams) => "tools.call", ["tool"], Operator,
        "Invoke one of a Thread's Ferrite tools over the API socket.";
    MachineLoad(MachineParams) => "machine.load", [], Anyone,
        "How loaded this machine, or a saved one, is: its CPU, memory and disks, how pressed each is, and then the heaviest agents.";
}

/// Who may call an operation (#224). A call that names no Thread is the
/// operator's CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callers {
    /// Anyone, a Coordinator too: reads, and drafting a Workflow.
    Anyone,
    /// The operator, from the CLI or any Thread but a Coordinator's: the
    /// Coordinator raises a proposal instead.
    Operator,
    /// A Task's Worker, about itself: the Server names it from the Thread
    /// the call runs in.
    Worker,
    /// A Project's Coordinator, from its own Thread.
    Coordinator,
}

/// A pull request, and the Thread watching it (T3 Code's
/// `PullRequestTargetInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrParams {
    /// The Thread; the one the call runs in when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// The PR's GitHub URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// `owner/name`, with `number`, when no `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// With `repository`, when no `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PrWatchParams {
    #[serde(flatten)]
    pub pr: PrParams,
    /// How long this thread stays working. Omit to keep the current value;
    /// a new watch starts at "checks". "checks": until checks finish, for a
    /// PR you hand to the user. "merged": until it merges, closes or is
    /// unwatched, when you act on it yourself, such as merging after
    /// approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<PrWatchUntil>,
}

/// How long a watch keeps its Thread working (`pull_request::Until`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrWatchUntil {
    Checks,
    Merged,
}

impl From<PrWatchUntil> for ferrite_core::pull_request::Until {
    fn from(until: PrWatchUntil) -> Self {
        match until {
            PrWatchUntil::Checks => Self::Checks,
            PrWatchUntil::Merged => Self::Merged,
        }
    }
}

/// A Delegate to start (ADR 0047): T3 Code's `delegate_task` with a
/// target machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DelegateStartParams {
    /// The Thread that delegates; the one the call runs in when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// The saved machine to run it on (Settings › Connections), by its
    /// name.
    pub machine: String,
    /// What it is to do: the prompt its Thread there starts with.
    pub task: String,
    /// The directory it works in there. When absent, `project`'s directory
    /// there; without one either, the directory of the Project there whose
    /// repository is the delegating Thread's (`project.list`'s
    /// `repository`), as T3 Code finds a linked environment's project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<PathBuf>,
    /// Open it in this Project there (that machine's `project.list` id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The provider it runs on there; the delegating Thread's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// A key a repeated start answers with the Delegate the first one
    /// started, rather than start another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The model it runs there (that machine's `provider.list`); the
    /// delegating Thread's on its own provider when absent. Another
    /// provider names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its reasoning effort; the delegating Thread's on its own provider
    /// and model when absent. `null` names none: the provider's own
    /// default there, inheriting nothing (T3 Code's empty `options`).
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub effort: Option<Option<String>>,
    /// The most it may do without asking, never broader than the
    /// delegating Thread may (refused `widens_cap`); that Thread's when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RuntimeMode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MachineListParams {
    /// Ask each one whether it answers now, as T3 Code's linked
    /// environments list does: `status` is `reachable`, `unreachable`,
    /// `expired` (a paired link the machine no longer takes) or `sign_in`,
    /// with `problem` saying why.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reach: bool,
}

/// What a field given as `null` is, beside one left out: `Some(None)`.
fn present<'de, D, T>(field: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(field).map(Some)
}

/// A read of this machine, or of a saved one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MachineParams {
    /// A saved machine (Settings › Connections) to ask, by its name; this
    /// machine when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// One of a Thread's Delegates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DelegateParams {
    /// The Thread that started it; the one the call runs in when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// Its id on that Thread, `d1`.
    pub delegate: DelegateId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DelegateCancelParams {
    #[serde(flatten)]
    pub delegate: DelegateParams,
    /// Why, said in its result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DelegateListParams {
    /// The Thread whose Delegates to list; the one the call runs in, else
    /// every open Thread's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
}

/// No parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Empty {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadStartParams {
    /// The directory the agent works in. The CLI sends its own when none
    /// is given, except with `--machine`.
    pub cwd: PathBuf,
    /// The operator's default Provider when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// Work in a fresh worktree of `cwd`'s repository instead. A `cwd`
    /// that is a linked worktree already is worked in as one, either way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Land every window on it once started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
    /// Extra arguments for the provider's CLI, written as for its terminal
    /// UI, after Ferrite's own, for every Session of that provider the
    /// Thread has, revived ones too. Codex's become its app-server's
    /// settings: `-m`/`--model`, `-c model_reasoning_effort=…`,
    /// `-a`/`--ask-for-approval`, `-s`/`--sandbox` and
    /// `--dangerously-bypass-approvals-and-sandbox` (never ask, full
    /// access); the rest (`-c`, `--enable`, `--disable`) pass through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// With `worktree`: the new worktree's branch, which must not exist;
    /// one Ferrite names when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// With `branch`: what it starts from; the repository's HEAD when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Open it in this Project (`project.list`'s `id`): `cwd` must lie in
    /// one of the Project's directories (or be a linked worktree of one),
    /// and the Thread works in `cwd` itself; with `worktree`, the fresh
    /// worktree is of the directory holding `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// A saved machine (Settings › Connections) to start the Thread on; this
    /// machine when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Answer only once the agent is up and ready for a prompt (idle or
    /// done); `agent_not_ready` when it is blocked or not up in time. With
    /// `prompt`, once it is up and at work on it (working, blocked on a
    /// Decision, or done); `agent_not_ready` when not in time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ready: bool,
    /// With `ready`: how long to give it, from the request; 20 s when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// The provider's own id of a conversation to carry on
    /// (`provider_session`), rather than a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// Retired (ADR 0027, amended 2026-12-10): read, so a request that
    /// sends it still decodes, and ignored. Not offered by the CLI.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(skip)]
    pub env: BTreeMap<String, String>,
    /// Retired with `env`, and ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(skip)]
    pub launcher: Vec<String>,
    /// Whose the Thread is, when not the operator's: `{"task": "<id>"}`
    /// for a Worker, `{"factory": "<project>"}` for a Project's
    /// Coordinator. An owned Thread is left out of the window's lists and
    /// alerts; the API lists it, naming its owner. Kept for its life.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// The caller's own key for this start: another start with the same
    /// key answers with the Thread the first one opened, and starts and
    /// sends nothing; `thread_parked`, naming it, once it is parked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The agent's first prompt, sent once, with the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The mode the agent starts in and the most it may do without asking,
    /// kept for the Thread's life: every Session, revived ones too, starts
    /// at it, or at a mode of its own held under it, whatever this
    /// machine's own (`provider.list`'s `mode`). From inside a Thread it is
    /// that Thread's mode now unless a narrower one is asked; a broader one
    /// is refused `widens_cap`. Under it the Server alone sets how far the
    /// agent goes: a start whose `args` set or widen it
    /// (`--dangerously-skip-permissions`, `--allowedTools`, `--yolo`,
    /// `-c sandbox_mode=…`, …) is refused `widens_cap`, naming it; so is
    /// such a revive, and a `decision.answer` that remembers a choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RuntimeMode>,
    /// The Thread on another machine whose agent starts this one to do a
    /// piece of work (a Delegate). Kept on it for its life;
    /// refused `linked_machines_off` while this machine's Labs gate is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_from: Option<DelegatedFrom>,
}

/// Whose a Thread is when not the operator's (ADR 0037), as the API
/// spells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    /// A Worker: the Task it runs a Step for, by the Task's id.
    Task(String),
    /// A Coordinator: the Project whose Factory it directs, by
    /// `project.list`'s `id`.
    Factory(String),
}

/// A parked Thread started again (Herdr's `agent start` in the pane whose
/// agent was ended): what it starts with replaces what it was started
/// with, and it carries on `resume`'s conversation, or a new one under its
/// history when there is none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadReviveParams {
    pub thread: ThreadId,
    /// The Provider these launch overrides target. If the Thread has
    /// switched since, resume its current conversation with its saved
    /// launch instead. This does not switch the Thread's Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_provider: Option<Provider>,
    /// As `thread.start`'s.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// As `thread.start`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// Retired, as `thread.start`'s: read and ignored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(skip)]
    pub env: BTreeMap<String, String>,
    /// Retired, as `thread.start`'s: read and ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(skip)]
    pub launcher: Vec<String>,
    /// As `thread.start`'s.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ready: bool,
    /// As `thread.start`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadParams {
    pub thread: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ThreadRenameParams {
    pub thread: ThreadId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentPromptParams {
    pub thread: ThreadId,
    pub text: String,
    /// Answer once the agent was seen working and then settled (idle,
    /// done or blocked), not as soon as the prompt is sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait: bool,
    /// Give up `timeout` after this long, counted from the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Answer as soon as the agent is seen in one of these after the
    /// prompt, not once it settles (`working` and `blocked` confirm the
    /// prompt was taken). Implies `wait`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub until: Vec<Attention>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentWaitParams {
    pub thread: ThreadId,
    /// The Attention to wait for; settled (idle, done or blocked) when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Attention>,
    /// Wait instead until its latest turn has ended and nothing follows
    /// it, as `turn` reads: a blocked turn and a Thread never prompted
    /// wait on. Refused with `until`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_ended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentReadParams {
    pub thread: ThreadId,
    /// How many of the last lines; 80 when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DecisionListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DecisionAnswerParams {
    pub thread: ThreadId,
    /// The Decision's `id`, as `decision.list` gives it.
    pub decision: String,
    pub answer: WireAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EventsSubscribeParams {
    /// Only these Threads' events; every Thread's when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotificationShowParams {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The chime the windows ring with it; none when absent.
    #[serde(default, skip_serializing_if = "WireSound::is_none")]
    pub sound: WireSound,
    /// Left up until dismissed, rather than fading.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub important: bool,
}

/// A Project, by the `id` `project.list` gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectParams {
    pub project: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectOpenParams {
    /// A directory of the Project. The CLI sends its own when none is
    /// given, except with `--machine`.
    pub cwd: PathBuf,
    /// The label a Project registered by this request starts with; one
    /// already there keeps its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Land every window on the Project's first open Thread, if it has one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectRenameParams {
    pub project: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeCreateParams {
    /// A checkout of the repository. The CLI sends its own when none is
    /// given, except with `--machine`.
    pub cwd: PathBuf,
    /// The new worktree's branch, which must not exist yet.
    pub branch: String,
    /// What the branch starts from; the repository's HEAD when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorktreeRemoveParams {
    /// The linked worktree's directory.
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskStartParams {
    /// What the Worker is to do; its first line is the Task's title.
    pub instructions: String,
    /// The Project whose Factory takes it (`project.list`'s `id`); else
    /// the Project holding `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The CLI sends its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Run it through this Workflow's latest saved version (`w-1`);
    /// else it is one-off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// Its pull request, which every Step works on:
    /// `owner/repository#number` or its URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskClearParams {
    /// The Project whose Completed Tasks go (`project.list`'s `id`); else
    /// the Project holding `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The CLI sends its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskListParams {
    /// Only this Project's (`project.list`'s `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskParams {
    /// The Task's id, as `task.list` gives it (`t-1`).
    pub task: String,
}

/// What a Worker reports: `finished` (`summary` says what it did) or
/// `unable` to finish (`summary` says what it tried); an agent deciding
/// an approval reports `approved` (what it verified) or `rejected` (its
/// reasons); a merge Step reports `merged` (only once confirmed),
/// `conflict`, `pending`, `denied`, `head_changed` or `unknown`, with
/// what showed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportedOutcome {
    Finished,
    Unable,
    Approved,
    Rejected,
    Merged,
    Conflict,
    Pending,
    Denied,
    HeadChanged,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReportOutcomeParams {
    pub outcome: ReportedOutcome,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReportRevisionParams {
    /// The PR's head commit hash.
    pub head: String,
    /// Which PR (`owner/repository#number` or its URL): needed the first
    /// time, when the Task has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReportEvidenceParams {
    /// What a command or tool showed: `<the command>: <what it showed>`.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReportQuestionParams {
    /// What the Worker needs the operator to decide.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskAnswerParams {
    pub task: String,
    pub text: String,
    /// The question's id (`task.get`'s `question.id`): an answer to an
    /// earlier one changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskReworkParams {
    pub task: String,
    /// What should change; every later Step is told it.
    pub feedback: String,
    /// `step:<id>` or `coordinator`; else the Workflow's rework recipient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskRedirectParams {
    pub task: String,
    /// The Step that takes it (`s-2`).
    pub to: String,
    /// Steps passed over for this Task, as if they had finished.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<String>,
    /// `routes` (the default) or `me`: return it to you to approve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<ferrite_core::factory_board::ThenReturn>,
    /// Context for the agent that takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Each change given is made: `by` (`human` or `agent`), the deciding
/// `step`, its `instructions`, `after` (`complete` or `step:<id>`) and
/// `rework_to` (`step:<id>` or `coordinator`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowApprovalParams {
    pub workflow: String,
    #[serde(flatten)]
    pub change: ferrite_core::factory_board::ApprovalChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowCreateParams {
    /// What it starts from: `blank` (the default) or
    /// `issue_to_reviewed_pr`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<ferrite_core::factory_board::Template>,
    /// Its name; the template's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Project (`project.list`'s `id`); else the Project holding `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The CLI sends its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowParams {
    /// The Workflow's id, as `workflow.list` gives it (`w-1`).
    pub workflow: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowRenameParams {
    pub workflow: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StepAddParams {
    pub workflow: String,
    /// The Step it goes after (`s-1`); else last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StepParams {
    pub workflow: String,
    /// The Step's id (`s-1`).
    pub step: String,
}

/// Each change given is made; an empty model or effort is the
/// Provider's default. Routes: `next`, `step:<id>`, `complete`, `human`
/// or `coordinator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StepEditParams {
    pub workflow: String,
    pub step: String,
    #[serde(flatten)]
    pub change: ferrite_core::factory_board::StepChange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StepMoveParams {
    pub workflow: String,
    pub step: String,
    /// Its place in the outline, 0 first.
    pub to: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowStartParams {
    pub workflow: String,
    /// `{"type": "schedule", "schedule": {...}, "github": {...}}`: every
    /// source's settings, kept while another is chosen.
    pub start: ferrite_core::factory_board::Start,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowAutomationParams {
    pub workflow: String,
    pub turn: ferrite_core::factory_board::Turn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowBacklogParams {
    pub workflow: String,
    /// Start a Task for each; else they are passed over.
    pub take: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskSubmitParams {
    /// A Workflow whose saved version starts from your own script.
    pub workflow: String,
    /// The submission's own id in your tracker: the same one again is the
    /// same Task.
    pub identity: String,
    /// What the Task is to do; its first line is its title.
    pub instructions: String,
}

/// Which of the four acts a proposal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProposedAct {
    Start,
    Save,
    Automation,
    Redirect,
}

/// `start` takes `instructions` and maybe `workflow`; `save` and
/// `automation` a `workflow`; `redirect` a `task`, the Step it goes `to`,
/// and maybe `skip`, `then` and `note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProposalRaiseParams {
    pub act: ProposedAct,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then: Option<ferrite_core::factory_board::ThenReturn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProposalParams {
    /// The proposal's id, as `proposal.list` gives it (`p-1`).
    pub proposal: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CoordinatorSayParams {
    pub text: String,
    /// The Project (`project.list`'s `id`); else the Project holding `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The CLI sends its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CoordinatorSetParams {
    pub provider: ferrite_core::provider::Provider,
    /// The provider's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The operator's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The CLI sends its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

/// Start a Ferrite-managed Subagent inside a parent Thread (local or remote,
/// same or another provider) without creating a standalone Thread.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentStartParams {
    /// The parent Thread; the calling Thread (`FERRITE_THREAD_ID`) when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// What the subagent should do.
    pub task: String,
    /// Target provider (`claude`, `codex`, `gemini`, `grok`); inherits parent's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// Target model; inherits parent's on same provider or provider default on another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Target reasoning effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Short label shown in the transcript row and Lineage popover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional role (`research`, `review`, `implementation`, `design`, `test`, `general`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Saved remote machine name/id to run the subagent on; local when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Project id on the remote machine when `machine` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Explicit checkout/working directory override (local or on remote machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<PathBuf>,
    /// Runtime permission mode cap (never broader than parent's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RuntimeMode>,
    /// Calling tool-use id to alias the parent transcript row to this subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Wake the parent Thread when the subagent completes asynchronously.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentParams {
    /// Parent Thread; the calling Thread when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// Managed subagent id (`sub-1`).
    pub subagent: String,
    /// When set on `subagent.get`, enable async wake delivery if still running.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentSendParams {
    /// Parent Thread; the calling Thread when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    /// Managed subagent id (`sub-1`).
    pub subagent: String,
    /// Follow-up message or steering instruction for the subagent.
    pub message: String,
    /// Wake the parent Thread when the follow-up turn finishes asynchronously.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentListParams {
    /// Parent Thread; the calling Thread when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
}

/// Start an ephemeral hosted subagent Session on a peer Server (no Thread created).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentHostStartParams {
    pub task: String,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RuntimeMode>,
    /// The held account its parent runs on, on its provider (ADR 0055):
    /// it runs on it, and does not start where it is not held. Absent: the
    /// provider's active account here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<ferrite_core::account::AccountId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentHostPollParams {
    pub subagent: String,
    #[serde(default)]
    pub after_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentHostAnswerParams {
    pub subagent: String,
    pub decision: String,
    pub answer: WireAnswer,
}

/// A holder's ask for a place on an Endpoint (ADR 0057): asked again with
/// the same `holder` while its Session lives, so asking twice holds one
/// place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EndpointHoldParams {
    /// The Endpoint's name.
    pub endpoint: String,
    /// Named by the Server that asks, unique to it.
    pub holder: String,
    /// It held a place: a home that no longer knows it, having restarted,
    /// gives it back when one is free, else answers `lost`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub holding: bool,
    /// Where it stood when last answered: the answer waits until that
    /// changes, or `timeout_ms` passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<HoldSpot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Where a holder stands for a place on an Endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HoldSpot {
    /// In line, `ahead` before it.
    Waiting { ahead: u32 },
    /// Holding a place, while the server's start command wakes it.
    Waking,
    /// Holding a place on a server that answers; `wanted` while another
    /// waits for one.
    Held { wanted: bool },
    /// The place it held is gone: its home restarted and gave it away.
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EndpointParams {
    /// The Endpoint's name.
    pub endpoint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EndpointReleaseParams {
    pub endpoint: String,
    pub holder: String,
    /// Why it is given back: a park that leaves the server unused rests it
    /// at once (ADR 0058). Left out, as a Server from before it sends it,
    /// the server waits its idle minutes.
    #[serde(default, skip_serializing_if = "GivenBack::is_ended")]
    pub why: GivenBack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentHostParams {
    pub subagent: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubagentHostSendParams {
    pub subagent: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolsListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolsCallParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    pub tool: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default = "default_true")]
    pub main: bool,
}

fn default_true() -> bool {
    true
}

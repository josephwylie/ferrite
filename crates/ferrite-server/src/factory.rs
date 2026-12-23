//! The Server's side of the Factory (ADR 0037). It steps the module once
//! a pass with what each Worker's Thread is doing, and carries out the
//! effects through the same doors as any caller's act: a Worker is opened
//! as `thread.start` opens one, prompted as `agent.prompt` prompts, parked
//! as `thread.close` parks and its worktree removed as `worktree.remove`
//! removes one. Its commands come from the API, the windows and the
//! Workers' reports, one door each.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::Server;
use ferrite_engine::api::schema::{
    AgentPromptParams, ReportOutcomeParams, ReportQuestionParams, ReportedOutcome, TaskClearParams,
    TaskListParams, TaskParams, TaskRedirectParams, TaskReworkParams, TaskStartParams,
    TaskSubmitParams, WorkflowCreateParams,
};
use ferrite_engine::api::{ApiError, CallerId, Code};
use ferrite_core::checkout::{WorkspaceBinding, WorkspaceChoice};
use ferrite_engine::engine::Launch;
use ferrite_engine::factory::{self, Answer, Command, Effect, Seen};
use ferrite_core::factory_board::{self, Agent, Outcome};
use ferrite_core::git_read;
use ferrite_core::project::ProjectId;
use ferrite_core::protocol::{Done, ServerMessage, TaskAction, WireError, WorkflowAction};
use ferrite_core::provider::ProviderChoice;
use ferrite_core::settings::Settings;
use ferrite_engine::store::{wait_all, Receipt, Store};
use ferrite_engine::workspace;
use ferrite_core::{Attention, ThreadId, ThreadOwner};

/// How long a Project's listing of skills is reused before it is asked
/// again.
const SKILLS_KEPT_MS: i64 = 60_000;

/// One Project root's skills for one Provider, as the Server last listed
/// them (`None`: it could not, or has not yet), and the listing it waits
/// on. The pump never waits for one (ADR 0025): a check uses what was
/// listed last, as the GitHub reader's poll does.
pub(super) struct SkillsSeen {
    root: std::path::PathBuf,
    provider: ferrite_core::provider::Provider,
    /// When `listed` came back; `None` before any listing has.
    at_ms: Option<i64>,
    listed: Option<Vec<String>>,
    asking: Option<ferrite_core::Discovery>,
}

/// The Factory kept in the Store's directory. One whose file cannot be
/// read says so on the board and in every refusal, and does nothing: it
/// is never started afresh over the Tasks it holds, nor written (#226).
pub(super) fn load(store: &Store) -> factory::Factory {
    let factory = factory::Factory::open(store.dir(), store.documents().clone());
    let board = factory.changes();
    for trouble in board.trouble.iter().chain(board.troubles.values()) {
        ferrite_core::log!("server: {trouble}");
    }
    factory
}

/// Told what a Task's deletion left behind of its worktree, or why it was
/// refused.
pub(super) type Deleted = Box<dyn FnOnce(&mut Server, Result<Option<String>, ApiError>)>;

/// A Worker the Factory asked for (`Effect::StartWorker`).
struct Hire {
    task: String,
    project: ProjectId,
    agent: Agent,
    branch: String,
    prompt: String,
}

/// A Factory refusal as a window's error.
pub(super) fn wire_error(error: ApiError) -> WireError {
    WireError {
        code: ferrite_core::protocol::ErrorCode::Failed,
        message: error.message,
    }
}

pub(super) use ferrite_engine::factory::done;

/// A Provider Decision as a Task says it: the Provider's own summary,
/// else the tool it gates.
fn decision_line(decision: &ferrite_core::protocol::WireDecision) -> String {
    let said = decision.description.trim();
    if said.is_empty() {
        decision.tool_name.clone()
    } else {
        said.to_string()
    }
}

/// A one-off Task's Worker: the operator's default Provider, its model
/// and Effort.
pub(super) fn default_agent(settings: &Settings) -> Agent {
    let provider = settings.default_provider;
    Agent {
        provider,
        model: settings.model_for(provider).map(str::to_string),
        effort: settings.effort_for(provider).map(str::to_string),
    }
}

impl Server {
    /// The Factory's time now: its one clock, which tests script.
    pub(super) fn now_ms(&self) -> i64 {
        (self.clock)()
    }

    /// One pass of the Factory, and its effects carried out. While a
    /// restart is due nothing is stepped: what the Factory decides then is
    /// put off, and carried out by the successor (`ServerHandoff`), or here
    /// should the restart fall back.
    pub(super) fn step_factory(&mut self) {
        if self.restart_due() {
            return;
        }
        for heard in self.github_answers() {
            if let Err(refusal) = self.factory.command(heard, self.now_ms()) {
                ferrite_core::log!("server: the Factory did not take a GitHub read: {refusal}");
            }
        }
        // Carrying out an effect may answer with a command (a Worker
        // started), whose effects the next round carries out.
        for _ in 0..4 {
            let workers = self.factory_workers();
            let effects = self.factory.step(self.now_ms(), &workers);
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                self.carry_out(effect);
            }
        }
        self.tune_coordinators();
    }

    /// What each Worker's Thread is doing, the ones not open (parked by
    /// `project.close` or `thread.close`, or gone) too.
    fn factory_workers(&self) -> BTreeMap<ThreadId, Seen> {
        let decisions = self.engine.unanswered_decisions();
        self.factory
            .watched()
            .filter(|thread| self.engine.waits_for(*thread).is_none())
            .filter_map(|thread| {
                let Some(view) = self.engine.thread(thread) else {
                    let closed = Seen {
                        busy: false,
                        turns: 0,
                        decision: None,
                        lost: false,
                        closed: true,
                    };
                    return Some((thread, closed));
                };
                self.engine.attention(thread)?;
                let busy = !self.at_rest(thread);
                let turns = self.engine.completion_seq(thread).unwrap_or(0);
                // A Provider Decision in its Session is the Task's to
                // answer (#222), never the Inbox's.
                let decision = decisions
                    .iter()
                    .find(|pending| pending.thread == thread)
                    .map(|pending| decision_line(&pending.decision));
                // Ended at rest, a Session leaves its Activity connected
                // until the next starts; one that closed on its own, or a
                // Thread the restart reopened, has neither (#226).
                let lost = !busy && !view.has_session() && !view.activity().connected();
                Some((
                    thread,
                    Seen {
                        busy,
                        turns,
                        decision,
                        lost,
                        closed: false,
                    },
                ))
            })
            .collect()
    }

    /// One command, and at once what it set off.
    pub(super) fn factory_command(&mut self, command: Command) -> Result<Answer, ApiError> {
        let answer = self.factory.command(command, self.now_ms())?;
        self.step_factory();
        Ok(answer)
    }

    /// Tell the Factory what the Server did, on disk after `after`.
    pub(super) fn report(&mut self, fact: Command, after: Vec<Receipt>) {
        if let Err(refusal) = self.factory.command_after(fact, self.now_ms(), after) {
            ferrite_core::log!("server: the Factory did not take what the Server did: {refusal}");
        }
    }

    fn carry_out(&mut self, effect: Effect) {
        // It waits its turn behind the Thread's reading, and what ends one,
        // or removes its checkout, behind its making.
        let turn = match &effect {
            Effect::Prompt { thread, .. } | Effect::Interrupt { thread } => self.engine.ready(*thread),
            Effect::Park { thread } | Effect::DeleteThread { thread } => {
                self.engine.waits_for(*thread).or_else(|| self.engine.making(*thread))
            }
            Effect::RemoveWorktree { path } | Effect::Tidy { path, .. } => self.engine.making_worktree(path),
            _ => None,
        };
        if let Some(turn) = turn {
            self.once_saved(vec![turn], move |server, _| server.carry_out(effect));
            return;
        }
        match effect {
            Effect::StartWorker {
                task,
                project,
                agent,
                branch,
                worktree,
                prompt,
            } => self.start_worker(Hire { task, project, agent, branch, prompt }, worktree),
            Effect::Prompt { thread, text } => self.tell(thread, text),
            Effect::Interrupt { thread } => {
                if self.engine.thread(thread).is_some() {
                    if let Err(error) = self.execute(ferrite_core::protocol::Op::Interrupt { thread }) {
                        ferrite_core::log!(
                            "server: a Worker could not be interrupted: {}",
                            error.message
                        );
                    }
                }
            }
            Effect::Park { thread } => {
                if self.engine.thread(thread).is_some() {
                    if let Err(error) = self.park(thread) {
                        ferrite_core::log!("server: a Worker could not be parked: {}", error.message);
                    }
                }
            }
            Effect::DeleteThread { thread } => {
                if let Err(error) = self.execute(ferrite_core::protocol::Op::Delete { thread }) {
                    ferrite_core::log!("server: a Worker could not be deleted: {}", error.message);
                }
            }
            Effect::RemoveWorktree { path } => {
                let deleted = self.deletions.remove(&path);
                self.remove_task_worktree(path, move |server, kept| {
                    if let Some(deleted) = deleted {
                        deleted(server, Ok(kept));
                    }
                });
            }
            Effect::ReadGitHub {
                workflow,
                version,
                query,
            } => self.read_github(workflow, version, query),
            Effect::ReadHead {
                task,
                repository,
                number,
            } => self.read_head(task, repository, number),
            Effect::Tidy { task, path } => {
                self.remove_task_worktree(path, move |server, kept| {
                    server.report(Command::WorktreeTidied { task, kept }, Vec::new());
                });
            }
            Effect::StartCoordinator {
                project,
                agent,
                prompt,
            } => self.start_coordinator(project, agent, prompt),
            Effect::Tune { thread } => self.retune(thread),
            Effect::Notify {
                task,
                project,
                status,
                title,
                detail,
            } => self.task_alerts.push(ServerMessage::TaskAlert {
                project,
                task,
                status,
                title,
                detail,
            }),
        }
    }

    /// Prompt a Worker or a Coordinator: a parked one is reopened in place
    /// to be told.
    fn tell(&mut self, thread: ThreadId, text: String) {
        let owned = self.factory.task_of(thread).is_some() || self.factory.coordinates(thread);
        if !owned || self.engine.thread(thread).is_some() {
            self.say_to(thread, text);
            return;
        }
        let revive = |server: &mut Self| server.engine.revive(thread, None).map_err(|error| error.to_string());
        let opened = self.owing(revive);
        self.answer(opened, move |server, opened| match opened {
            Ok(()) => server.say_to(thread, text),
            Err(why) => server.not_reopened(thread, text, &why),
        });
    }

    fn say_to(&mut self, thread: ThreadId, text: String) {
        let prompt = AgentPromptParams {
            thread,
            text,
            wait: false,
            timeout_ms: None,
            until: Vec::new(),
        };
        if let Err(error) = self.prompt(&prompt) {
            ferrite_core::log!("server: a Worker could not be prompted: {}", error.message);
        }
    }

    /// A Worker that cannot be reopened hears nothing; a Coordinator is
    /// started afresh with `text`.
    fn not_reopened(&mut self, thread: ThreadId, text: String, why: &str) {
        ferrite_core::log!("server: parked Thread {thread} could not be reopened: {why}");
        self.restart_coordinator(thread, text);
    }

    /// Delete `task` with every Worker it owns, a stray it never recorded
    /// too: `then` hears what its worktree's removal left behind.
    pub(super) fn delete_task(
        &mut self,
        task: String,
        then: impl FnOnce(&mut Server, Result<Option<String>, ApiError>) + 'static,
    ) {
        self.adopt_strays(&task);
        let worktree = self.factory.task(&task).and_then(|task| task.worktree.clone());
        let deleted = self.owing(|server| {
            server.factory.command(Command::Delete { task }, server.now_ms()).map_err(ApiError::from)
        });
        match worktree.filter(|_| deleted.given().is_ok()) {
            // Its removal comes out of a step once the disk has the delete.
            Some(path) => {
                self.deletions.insert(path.clone(), Box::new(then));
                self.answer(deleted, move |server, deleted| {
                    if let Err(refusal) = deleted {
                        if let Some(then) = server.deletions.remove(&path) {
                            then(server, Err(refusal));
                        }
                    }
                });
            }
            None => self.answer(deleted, move |server, deleted| then(server, deleted.map(|_| None))),
        }
        self.step_factory();
    }

    /// An open Thread `task` owns but never heard of was a Worker whose
    /// start was not written (a failed save, then a restart): it is told
    /// to the Factory as one, so the next start replaces it and keeps it
    /// in the Task's history, parked.
    fn adopt_strays(&mut self, task: &str) {
        let Some(known) = self.factory.task(task) else {
            return;
        };
        let owner = ThreadOwner::Task(task.to_string());
        let strays: Vec<(ThreadId, Option<std::path::PathBuf>)> = self
            .engine
            .open_threads()
            .iter()
            .filter(|thread| !known.had_worker(**thread))
            .filter_map(|thread| {
                let view = self.engine.thread(*thread)?;
                (view.owner() == Some(&owner)).then(|| {
                    let worktree = match view.workspace() {
                        Some(WorkspaceBinding::Worktree { path, .. }) => Some(path.clone()),
                        _ => None,
                    };
                    (*thread, worktree)
                })
            })
            .collect();
        for (thread, worktree) in strays {
            let found = Command::WorkerStarted {
                task: task.to_string(),
                thread,
                worktree,
            };
            self.report(found, Vec::new());
        }
    }

    /// Open the Task's Worker in its worktree (a new one of its Project on
    /// its branch, when it has none yet), owned by it, titled as it and
    /// its Step, and give it its first prompt.
    fn start_worker(&mut self, hire: Hire, worktree: Option<std::path::PathBuf>) {
        self.adopt_strays(&hire.task);
        let Some(project) = self.engine.registry().project(hire.project) else {
            let why = "its Project is gone".into();
            self.report(Command::WorkerFailed { task: hire.task, thread: None, why }, Vec::new());
            return;
        };
        let repo = project.root.clone();
        let known = worktree.or_else(|| self.factory.task(&hire.task)?.worktree.clone());
        // The Worker this one replaces may still be making it.
        let making: Vec<Receipt> = known.iter().filter_map(|path| self.engine.making_worktree(path)).collect();
        let hires = self.hires.entry(hire.task.clone()).or_default();
        *hires += 1;
        let nth = *hires;
        let (listed, branch) = (repo.clone(), hire.branch.clone());
        let standing = move || {
            // Refused, no worktree stands there, and this start makes it.
            let _ = wait_all(&making);
            // A start whose record was lost may have made the Task's
            // worktree already: its branch is reused, never made twice.
            let known = known.or_else(|| {
                git_read::worktrees(&listed)
                    .ok()?
                    .into_iter()
                    .find(|listed| listed.branch.as_deref() == Some(branch.as_str()))
                    .map(|listed| listed.path)
            });
            Ok(known.filter(|path| path.exists()))
        };
        self.apart(standing, move |server, standing| {
            // Stopped or deleted meanwhile, it wants no Worker; sent to
            // another Step, not this one.
            let task = server.factory.task(&hire.task);
            let wanted = task.is_some_and(|task| task.status == factory_board::Status::Working);
            if wanted && server.hires.get(&hire.task) == Some(&nth) {
                server.open_worker(hire, repo, standing);
            }
        });
    }

    fn open_worker(
        &mut self,
        hire: Hire,
        repo: std::path::PathBuf,
        standing: Result<Option<std::path::PathBuf>, ApiError>,
    ) {
        let Hire { task, project, agent, branch, prompt } = hire;
        let title = self
            .factory
            .task(&task)
            .map(|task| match task.current_step() {
                Some(step) => format!("{} \u{b7} {}", task.title, step.name),
                None => task.title.clone(),
            });
        let launch = Launch {
            project: Some(project),
            owner: Some(ThreadOwner::Task(task.clone())),
            ..Default::default()
        };
        let opened = self.owing(|server| {
            let workspace = match standing.map_err(|error| error.message)? {
                Some(path) => WorkspaceChoice::ExistingWorktree { repo, path },
                None => WorkspaceChoice::NamedWorktree { repo, branch, base: None },
            };
            server.open_owned(agent, workspace, launch, title, prompt)
        });
        let thread = match opened.given() {
            Ok(thread) => *thread,
            Err(why) => {
                let why = why.clone();
                self.report(Command::WorkerFailed { task, thread: None, why }, Vec::new());
                return;
            }
        };
        let worktree = match self.engine.thread(thread).and_then(|view| view.workspace()) {
            Some(WorkspaceBinding::Worktree { path, .. }) => Some(path.clone()),
            _ => None,
        };
        // On disk only after its Thread is.
        let made = self.engine.unsaved(thread).into_iter().collect();
        self.report(Command::WorkerStarted { task: task.clone(), thread, worktree }, made);
        self.answer(opened, move |server, made| {
            if let Err(why) = made {
                server.report(Command::WorkerFailed { task, thread: Some(thread), why }, Vec::new());
            }
        });
    }

    /// Open a Thread the Factory owns on `agent`'s Provider, model and
    /// Effort, title it, and give it its first prompt: a Worker or a
    /// Coordinator. What it owes says whether it could be made.
    pub(super) fn open_owned(
        &mut self,
        agent: Agent,
        workspace: WorkspaceChoice,
        launch: Launch,
        title: Option<String>,
        prompt: String,
    ) -> Result<ThreadId, String> {
        let thread = self
            .engine
            .open_choice(
                ProviderChoice {
                    provider: agent.provider,
                    model: agent.model,
                },
                workspace,
                agent.effort,
                launch,
                ferrite_engine::engine::MakeCheckout::BeforeReply,
            )
            .map_err(|error| error.to_string())?;
        if let Some(title) = title {
            let _ = self.execute(ferrite_core::protocol::Op::Rename { thread, title });
        }
        self.prompt(&AgentPromptParams {
            thread,
            text: prompt,
            wait: false,
            timeout_ms: None,
            until: Vec::new(),
        })
        .map_err(|error| error.message)?;
        Ok(thread)
    }

    /// At rest: its turn over, nothing of its Session running or held.
    pub(super) fn at_rest(&self, thread: ThreadId) -> bool {
        matches!(
            self.engine.attention(thread),
            Some(Attention::Idle | Attention::Done)
        ) && !self.engine.holds_prompt(thread)
            && self
                .engine
                .thread(thread)
                .is_some_and(|view| !view.starting())
    }

    /// A deleted Task's worktree goes only when its checkout is clean;
    /// otherwise it stays, and `then` hears why. Its branch always stays.
    fn remove_task_worktree(
        &mut self,
        path: std::path::PathBuf,
        then: impl FnOnce(&mut Server, Option<String>) + 'static,
    ) {
        self.remove_worktree(path.clone(), move |server, removed| {
            server.answer(removed, move |server, removed| {
                let kept = removed.err().and_then(|error| match error.code {
                    // Never made, or gone by hand.
                    Code::WorktreeNotFound => None,
                    Code::DirtyWorktreeRequiresForce => Some(format!(
                        "The worktree {} has uncommitted changes, so it was left in place.",
                        path.display()
                    )),
                    _ => Some(format!(
                        "The worktree {} was left in place: {}",
                        path.display(),
                        error.message
                    )),
                });
                then(server, kept);
            });
        });
    }

    /// What the operator says to a Worker from a window is its Task's.
    pub(super) fn heard_operator(&mut self, thread: ThreadId, text: &str) {
        if self.factory.task_of(thread).is_none() {
            return;
        }
        let said = Command::OperatorSaid {
            worker: thread,
            text: text.to_string(),
        };
        if let Err(error) = self.factory_command(said) {
            ferrite_core::log!(
                "server: the Factory did not take what was said: {}",
                error.message
            );
        }
    }

    /// The board, to every window, when it changed.
    pub(super) fn factory_changes(&mut self) -> Option<ServerMessage> {
        let revision = self.factory.revision();
        (self.told_factory != Some(revision)).then(|| {
            self.told_factory = Some(revision);
            // The Archive goes only when it changed: a window keeps the
            // one it has (ADR 0025).
            let archive = self.factory.archive_revision();
            let board = if self.told_archive == Some(archive) {
                self.factory.changes()
            } else {
                self.told_archive = Some(archive);
                self.factory.board()
            };
            ServerMessage::Factory { revision, board }
        })
    }

    /// A window's Factory command.
    pub(super) fn task_command(&mut self, action: &TaskAction) -> Result<Option<Done>, WireError> {
        match action.clone() {
            TaskAction::Start {
                project,
                instructions,
                request,
                workflow,
                pr,
            } => {
                let start = Command::Start {
                    project,
                    instructions,
                    agent: self.factory_agent.clone(),
                    request,
                    workflow,
                    pr,
                };
                let answer = self.factory_command(start).map_err(wire_error)?;
                Ok(Some(done(answer)))
            }
            other => match factory::task_command(other) {
                Some(command) => self.task_changed(command).map_err(wire_error),
                None => Err(WireError {
                    code: ferrite_core::protocol::ErrorCode::Unsupported,
                    message: "this server does not know that Factory command".into(),
                }),
            },
        }
    }

    fn task_changed(&mut self, command: Command) -> Result<Option<Done>, ApiError> {
        let answer = self.factory_command(command)?;
        Ok(Some(done(answer)))
    }

    /// What is known installed, for a check of `workflow`: each
    /// Provider's models as this machine lists them, and the skills
    /// this Server finds installed in the Workflow's Project for each
    /// Provider its Steps use (G7), so a save is checked the same from
    /// the CLI and a window. A window's list stands in only for a
    /// Provider the Server cannot list.
    pub(super) fn catalog(
        &mut self,
        workflow: Option<&str>,
        from_window: Vec<(ferrite_core::provider::Provider, Vec<String>)>,
    ) -> factory_board::Catalog {
        let mut skills = self.installed_skills(workflow);
        for (provider, listed) in from_window {
            if !skills.iter().any(|(each, _)| *each == provider) {
                skills.push((provider, listed));
            }
        }
        factory_board::Catalog {
            models: self.models(),
            skills,
        }
    }

    fn models(&self) -> Vec<(ferrite_core::provider::Provider, Vec<ferrite_core::ModelInfo>)> {
        ferrite_core::provider::Provider::ALL
            .into_iter()
            .map(|provider| (provider, self.engine.listed_models(provider)))
            .collect()
    }

    /// The skills each Provider `workflow`'s Steps use lists in its
    /// Project, as the Server's own discovery last found them: a listing
    /// is reused for [`SKILLS_KEPT_MS`], then asked again, and a Provider
    /// whose listing has not come back yet is left unchecked.
    fn installed_skills(
        &mut self,
        workflow: Option<&str>,
    ) -> Vec<(ferrite_core::provider::Provider, Vec<String>)> {
        let Some(found) = workflow.and_then(|workflow| self.factory.workflow(workflow)) else {
            return Vec::new();
        };
        let Some(root) = self
            .engine
            .registry()
            .project(found.project)
            .map(|project| project.root.clone())
        else {
            return Vec::new();
        };
        let providers: Vec<_> = found
            .draft
            .steps
            .iter()
            .map(|step| step.agent.provider)
            .collect();
        let now = self.now_ms();
        let mut installed = Vec::new();
        for provider in providers {
            if installed.iter().any(|(each, _)| *each == provider) {
                continue;
            }
            let at = match self
                .skills_seen
                .iter()
                .position(|seen| seen.root == root && seen.provider == provider)
            {
                Some(at) => at,
                None => {
                    self.skills_seen.push(SkillsSeen {
                        root: root.clone(),
                        provider,
                        at_ms: None,
                        listed: None,
                        asking: None,
                    });
                    self.skills_seen.len() - 1
                }
            };
            let seen = &mut self.skills_seen[at];
            let stale = seen.at_ms.is_none_or(|at_ms| now - at_ms >= SKILLS_KEPT_MS);
            if stale && seen.asking.is_none() {
                seen.asking = self.engine.discover_commands(provider, &root);
                if seen.asking.is_none() {
                    seen.at_ms = Some(now);
                }
            }
            // A listing that came back since, or at once.
            let came = seen.asking.as_ref().map(|asking| asking.try_recv());
            match came {
                Some(Ok(listing)) => {
                    seen.listed = listing.ok().map(|commands| {
                        commands
                            .into_iter()
                            .filter(ferrite_core::SessionCommand::is_skill)
                            .map(|command| command.name)
                            .collect()
                    });
                    seen.at_ms = Some(now);
                    seen.asking = None;
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    seen.at_ms = Some(now);
                    seen.asking = None;
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) | None => {}
            }
            if let Some(listed) = seen.listed.clone() {
                installed.push((provider, listed));
            }
        }
        installed
    }

    /// A window's Workflow authoring command.
    pub(super) fn workflow_command(
        &mut self,
        action: &WorkflowAction,
    ) -> Result<Option<Done>, WireError> {
        let models = self.models();
        let Some(mut command) =
            factory::workflow_command(action.clone(), &self.factory_agent, models)
        else {
            return Err(WireError {
                code: ferrite_core::protocol::ErrorCode::Unsupported,
                message: "this server does not know that Workflow command".into(),
            });
        };
        if let Command::SaveWorkflow { workflow, catalog } = &mut command {
            let from_window = std::mem::take(&mut catalog.skills);
            *catalog = self.catalog(Some(&workflow.clone()), from_window);
        }
        let answer = self.factory_command(command).map_err(wire_error)?;
        Ok(Some(done(answer)))
    }

    // ------------------------------------------------------------ the API

    fn task_json(&self, task: &str) -> Result<Value, ApiError> {
        self.factory
            .task(task)
            .map(|task| json!(task))
            .ok_or_else(|| ApiError::new(Code::UnknownTask, "no Task has that id"))
    }

    pub(super) fn api_task_start(&mut self, params: TaskStartParams) -> Result<Value, ApiError> {
        let project = self.project_of(params.project.as_deref(), params.cwd.as_deref())?;
        let start = Command::Start {
            project,
            instructions: params.instructions,
            agent: self.factory_agent.clone(),
            request: None,
            workflow: params.workflow,
            pr: params.pr,
        };
        match self.factory_command(start)? {
            Answer::Task(task) => Ok(json!({ "task": self.task_json(&task)? })),
            _ => Err(ApiError::new(Code::Failed, "no Task was made")),
        }
    }

    pub(super) fn api_workflow_create(
        &mut self,
        params: WorkflowCreateParams,
    ) -> Result<Value, ApiError> {
        let project = self.project_of(params.project.as_deref(), params.cwd.as_deref())?;
        let create = Command::CreateWorkflow {
            project,
            template: params.template.unwrap_or(factory_board::Template::Blank),
            agent: self.factory_agent.clone(),
        };
        let Answer::Workflow(workflow) = self.factory_command(create)? else {
            return Err(ApiError::new(Code::Failed, "no Workflow was made"));
        };
        if let Some(name) = params.name {
            self.factory_command(Command::RenameWorkflow {
                workflow: workflow.clone(),
                name,
            })?;
        }
        self.api_workflow_answer(&workflow, None)
    }

    pub(super) fn api_workflow_list(&self, params: TaskListParams) -> Result<Value, ApiError> {
        let project = params
            .project
            .as_deref()
            .map(|project| self.project(project))
            .transpose()?;
        let board = self.factory.board();
        let workflows: Vec<&factory_board::Workflow> = board
            .workflows
            .iter()
            .filter(|workflow| project.is_none_or(|project| workflow.project == project))
            .collect();
        Ok(json!({ "workflows": workflows }))
    }

    /// A Workflow and its draft's problems, as far as the Server knows
    /// what is installed; `extra` joins the answer.
    pub(super) fn api_workflow_answer(
        &mut self,
        workflow: &str,
        extra: Option<(&str, Value)>,
    ) -> Result<Value, ApiError> {
        let catalog = self.catalog(Some(workflow), Vec::new());
        let found = self
            .factory
            .workflow(workflow)
            .ok_or_else(|| ApiError::new(Code::UnknownWorkflow, "no Workflow has that id"))?;
        let problems = found.draft.problems(&catalog);
        let mut answer = json!({ "workflow": found, "problems": problems });
        if let Some((key, value)) = extra {
            answer[key] = value;
        }
        Ok(answer)
    }

    /// An authoring command from the API, answered with the Workflow.
    pub(super) fn api_author(
        &mut self,
        workflow: String,
        command: Command,
    ) -> Result<Value, ApiError> {
        let answer = self.factory_command(command)?;
        let extra = match answer {
            Answer::Step(step) => Some(("step", json!(step))),
            Answer::Changed(changed) => Some(("changed", json!(changed))),
            _ => None,
        };
        self.api_workflow_answer(&workflow, extra)
    }

    pub(super) fn api_workflow_save(&mut self, workflow: String) -> Result<Value, ApiError> {
        let save = Command::SaveWorkflow {
            workflow: workflow.clone(),
            catalog: self.catalog(Some(&workflow), Vec::new()),
        };
        let answer = self.factory_command(save)?;
        let version = match answer {
            Answer::Version(version) => version,
            _ => 0,
        };
        self.api_workflow_answer(&workflow, Some(("version", json!(version))))
    }

    /// An automatic starts' command from the API, answered with the
    /// Workflow and whether it changed.
    pub(super) fn api_automate(
        &mut self,
        workflow: String,
        command: Command,
    ) -> Result<Value, ApiError> {
        let answer = self.factory_command(command)?;
        let changed = answer == Answer::Changed(true);
        self.api_workflow_answer(&workflow, Some(("changed", json!(changed))))
    }

    /// A script's submission: its Task, new or the one its identity
    /// already started.
    pub(super) fn api_task_submit(&mut self, params: TaskSubmitParams) -> Result<Value, ApiError> {
        let submit = Command::Submit {
            workflow: params.workflow,
            identity: params.identity,
            instructions: params.instructions,
        };
        match self.factory_command(submit)? {
            Answer::Task(task) => {
                Ok(json!({ "task": self.task_json(&task)?, "duplicate": false }))
            }
            Answer::Duplicate(task) => {
                Ok(json!({ "task": self.task_json(&task)?, "duplicate": true }))
            }
            _ => Err(ApiError::new(Code::Failed, "no Task was made")),
        }
    }

    /// The Project named, or the one holding `cwd`.
    pub(super) fn project_of(
        &self,
        project: Option<&str>,
        cwd: Option<&std::path::Path>,
    ) -> Result<ProjectId, ApiError> {
        match (project, cwd) {
            (Some(project), _) => self.project(project),
            (None, Some(cwd)) => {
                let cwd = dunce::canonicalize(cwd)
                    .map_err(|error| ApiError::new(Code::Failed, error.to_string()))?;
                let registry = self.engine.registry();
                registry
                    .containing(&cwd)
                    .or_else(|| {
                        let checkout =
                            workspace::checkout_of(&cwd).filter(|checkout| checkout.linked)?;
                        registry.containing(&checkout.repo)
                    })
                    .ok_or_else(|| {
                        ApiError::new(
                            Code::ProjectNotFound,
                            "no Project holds that directory: open one with `project open`",
                        )
                    })
            }
            (None, None) => Err(ApiError::new(
                Code::InvalidRequest,
                "name the Project, or a directory in it",
            )),
        }
    }

    pub(super) fn api_task_list(&self, params: TaskListParams) -> Result<Value, ApiError> {
        let project = params
            .project
            .as_deref()
            .map(|project| self.project(project))
            .transpose()?;
        let board = self.factory.board();
        let tasks: Vec<&factory_board::Task> = board
            .tasks
            .iter()
            .chain(board.archive.iter().flatten())
            .filter(|task| project.is_none_or(|project| task.project == project))
            .collect();
        let mut answer = json!({ "tasks": tasks });
        let trouble = match project {
            Some(project) => board.trouble_of(project),
            None => board
                .trouble
                .as_deref()
                .or_else(|| board.troubles.values().next().map(String::as_str)),
        };
        if let Some(trouble) = trouble {
            answer["trouble"] = json!(trouble);
        }
        Ok(answer)
    }

    /// Clear: the Project's Completed Tasks go to its Archive (#226).
    pub(super) fn api_task_clear(&mut self, params: TaskClearParams) -> Result<Value, ApiError> {
        let project = self.project_of(params.project.as_deref(), params.cwd.as_deref())?;
        let answer = self.factory_command(Command::Clear { project })?;
        Ok(json!({ "changed": answer == Answer::Changed(true) }))
    }

    pub(super) fn api_task_get(&self, params: TaskParams) -> Result<Value, ApiError> {
        Ok(json!({ "task": self.task_json(&params.task)? }))
    }

    pub(super) fn api_task_delete(&mut self, caller: CallerId, id: String, params: TaskParams) {
        self.delete_task(params.task.clone(), move |server, deleted| {
            let deleted = deleted.map(|kept| {
                let mut answer = json!({ "deleted": params.task });
                if let Some(kept) = kept {
                    answer["kept"] = json!(kept);
                }
                answer
            });
            server.api.reply(caller, id, deleted);
        });
    }

    pub(super) fn api_report(
        &mut self,
        worker: ThreadId,
        params: ReportOutcomeParams,
    ) -> Result<Value, ApiError> {
        let summary = params.summary;
        let outcome = match params.outcome {
            ReportedOutcome::Finished => Outcome::Finished { summary },
            ReportedOutcome::Unable => Outcome::Unable { tried: summary },
            ReportedOutcome::Approved => Outcome::Approved { summary },
            ReportedOutcome::Rejected => Outcome::Rejected { reasons: summary },
            merge => Outcome::Merge {
                result: match merge {
                    ReportedOutcome::Merged => factory_board::MergeOutcome::Merged,
                    ReportedOutcome::Conflict => factory_board::MergeOutcome::Conflict,
                    ReportedOutcome::Pending => factory_board::MergeOutcome::Pending,
                    ReportedOutcome::Denied => factory_board::MergeOutcome::Denied,
                    ReportedOutcome::HeadChanged => factory_board::MergeOutcome::HeadChanged,
                    _ => factory_board::MergeOutcome::Unknown,
                },
                summary,
            },
        };
        self.api_worker_said(worker, Command::Report { worker, outcome })
    }

    pub(super) fn api_ask(
        &mut self,
        worker: ThreadId,
        params: ReportQuestionParams,
    ) -> Result<Value, ApiError> {
        self.api_worker_said(
            worker,
            Command::Ask {
                worker,
                text: params.text,
            },
        )
    }

    /// A Worker's report or question, answered with its Task.
    pub(super) fn api_worker_said(
        &mut self,
        worker: ThreadId,
        command: Command,
    ) -> Result<Value, ApiError> {
        let answer = self.factory_command(command)?;
        let task = self
            .factory
            .task_of(worker)
            .map(|task| task.id.clone())
            .unwrap_or_default();
        Ok(json!({
            "task": self.task_json(&task)?,
            "changed": answer == Answer::Changed(true),
        }))
    }

    /// An operator's command on one Task, answered with the Task.
    pub(super) fn api_task_command(
        &mut self,
        task: &str,
        command: Command,
    ) -> Result<Value, ApiError> {
        let answer = self.factory_command(command)?;
        let changed = answer == Answer::Changed(true);
        Ok(json!({ "task": self.task_json(task)?, "changed": changed }))
    }

    pub(super) fn api_task_rework(&mut self, params: TaskReworkParams) -> Result<Value, ApiError> {
        let to = params
            .to
            .as_deref()
            .map(str::parse::<factory_board::Destination>)
            .transpose()
            .map_err(|why| ApiError::new(Code::InvalidRequest, why))?;
        let task = params.task.clone();
        self.api_task_command(
            &task,
            Command::Rework {
                task: params.task,
                feedback: params.feedback,
                to,
            },
        )
    }

    pub(super) fn api_task_redirect(
        &mut self,
        params: TaskRedirectParams,
    ) -> Result<Value, ApiError> {
        let task = params.task.clone();
        self.api_task_command(
            &task,
            Command::Redirect {
                task: params.task,
                direction: factory_board::Override {
                    to: params.to,
                    skip: params.skip,
                    then: params.then.unwrap_or_default(),
                    note: params.note.unwrap_or_default(),
                },
            },
        )
    }
}

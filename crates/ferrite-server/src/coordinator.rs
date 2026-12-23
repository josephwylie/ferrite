//! The Server's side of the Coordinator (#224): its Thread is opened as
//! `thread.start` opens one, in the Project's main checkout and owned by
//! the Factory; its settings reach its Session through the same doors the
//! Composer's pickers use; its proposals come from the API, and the
//! operator's accept or dismiss from a window or the CLI.

use serde_json::{json, Value};

use super::factory::done;
use super::Server;
use ferrite_engine::api::schema::{
    CoordinatorSayParams, CoordinatorSetParams, ProposalRaiseParams, ProposedAct, TaskListParams,
};
use ferrite_engine::api::{ApiError, CallerId, Code};
use ferrite_core::checkout::WorkspaceChoice;
use ferrite_engine::engine::Launch;
use ferrite_engine::factory::{Answer, Command};
use ferrite_core::factory_board::{Act, Agent, Override};
use ferrite_core::project::ProjectId;
use ferrite_core::protocol::{CoordinatorAction, Done, Op, WireError};
use ferrite_core::{ThreadId, ThreadOwner};

impl Server {
    /// Open `project`'s Coordinator in its main checkout, owned by its
    /// Factory, and tell it `prompt`; the Factory hears how it went.
    pub(super) fn start_coordinator(
        &mut self,
        project: ProjectId,
        agent: Option<Agent>,
        prompt: String,
    ) {
        let agent = agent.unwrap_or_else(|| self.factory_agent.clone());
        // Whoever says something meanwhile waits for it too.
        self.hails.entry(project).or_default();
        let opened = self.owing(|server| server.open_coordinator(project, agent, prompt));
        if let Ok(thread) = *opened.given() {
            // On disk only after its Thread is.
            let made = self.engine.unsaved(thread).into_iter().collect();
            self.report(Command::CoordinatorStarted { project, thread }, made);
        }
        self.answer(opened, move |server, made| {
            if let Err(why) = made {
                server.report(Command::CoordinatorFailed { project, why }, Vec::new());
            }
            for (caller, id) in server.hails.remove(&project).unwrap_or_default() {
                let said = server.coordinator_said(project);
                server.api.reply(caller, id, said);
            }
        });
    }

    fn open_coordinator(
        &mut self,
        project: ProjectId,
        agent: Agent,
        prompt: String,
    ) -> Result<ThreadId, String> {
        let checkout = self
            .engine
            .registry()
            .project(project)
            .map(|project| project.root.clone())
            .ok_or("its Project is gone")?;
        let launch = Launch {
            project: Some(project),
            owner: Some(ThreadOwner::Factory(project)),
            ..Default::default()
        };
        self.open_owned(
            agent,
            WorkspaceChoice::Main { checkout },
            launch,
            Some("Coordinator".into()),
            prompt,
        )
    }

    /// A Coordinator's settings changed: its Session is tuned to them at
    /// its next rest.
    pub(super) fn retune(&mut self, thread: ThreadId) {
        self.coordinators_tuned.remove(&thread);
    }

    /// Each Coordinator at rest whose Session is not on its settings is
    /// tuned to them, through the doors the Composer's pickers use, so the
    /// change applies from its next turn. A refusal is not tried again
    /// until the settings change.
    pub(super) fn tune_coordinators(&mut self) {
        let wanted: Vec<(ThreadId, Agent)> = self
            .factory
            .coordinators()
            .filter_map(|coordinator| Some((coordinator.thread?, coordinator.agent.clone()?)))
            .collect();
        for (thread, agent) in wanted {
            if self.coordinators_tuned.get(&thread) == Some(&agent) {
                continue;
            }
            if !self.at_rest(thread) {
                continue;
            }
            let Some(view) = self.engine.thread(thread) else {
                continue;
            };
            let provider = view.provider() != agent.provider;
            let model = agent.model.is_some() && view.model() != agent.model.as_deref();
            let effort = agent.effort.is_some() && view.effort() != agent.effort.as_deref();
            let mut ops = Vec::new();
            if provider {
                ops.push(Op::SetProvider {
                    thread,
                    provider: agent.provider,
                    model: agent.model.clone(),
                });
            } else if model {
                ops.push(Op::SetModel {
                    thread,
                    model: agent.model.clone(),
                });
            }
            if effort {
                ops.push(Op::SetEffort {
                    thread,
                    effort: agent.effort.clone(),
                });
            }
            if !ops.is_empty() && self.engine.ready(thread).is_some() {
                continue;
            }
            for op in ops {
                if let Err(error) = self.execute(op) {
                    ferrite_core::log!(
                        "server: the Coordinator could not be tuned: {}",
                        error.message
                    );
                }
            }
            self.coordinators_tuned.insert(thread, agent);
        }
    }

    /// `thread`, if it is a Coordinator's, is gone: the Factory starts the
    /// Project another, told `text`.
    pub(super) fn restart_coordinator(&mut self, thread: ThreadId, text: String) {
        let Some(project) = self
            .factory
            .coordinators()
            .find(|coordinator| coordinator.thread == Some(thread))
            .map(|coordinator| coordinator.project)
        else {
            return;
        };
        let now = self.now_ms();
        let gone = Command::CoordinatorFailed {
            project,
            why: "its Thread is gone".into(),
        };
        let again = Command::CoordinatorSay { project, text };
        for command in [gone, again] {
            if let Err(refusal) = self.factory.command(command, now) {
                ferrite_core::log!("server: the Factory did not take a Coordinator's restart: {refusal}");
            }
        }
    }

    /// A window's Coordinator command.
    pub(super) fn coordinator_command(
        &mut self,
        action: &CoordinatorAction,
    ) -> Result<Option<Done>, WireError> {
        let catalog = ferrite_core::factory_board::Catalog::default();
        let Some(mut command) =
            ferrite_engine::factory::coordinator_command(action.clone(), &self.factory_agent, catalog)
        else {
            return Err(WireError {
                code: ferrite_core::protocol::ErrorCode::Unsupported,
                message: "this server does not know that Coordinator command".into(),
            });
        };
        if let Command::AcceptProposal {
            proposal, catalog, ..
        } = &mut command
        {
            let workflow = self.saved_by(proposal);
            let from_window = std::mem::take(&mut catalog.skills);
            *catalog = self.catalog(workflow.as_deref(), from_window);
        }
        let answer = self
            .factory_command(command)
            .map_err(super::factory::wire_error)?;
        Ok(Some(done(answer)))
    }

    // ------------------------------------------------------------ the API

    fn proposal_json(&self, proposal: &str) -> Result<Value, ApiError> {
        let board = self.factory.board();
        let found = board
            .proposal(proposal)
            .ok_or_else(|| ApiError::new(Code::UnknownProposal, "no proposal has that id"))?;
        let mut answer = json!(found);
        answer["title"] = json!(found.title(&board));
        answer["will"] = json!(found
            .lines(&board)
            .into_iter()
            .map(|(label, value)| format!("{label}: {value}"))
            .collect::<Vec<_>>());
        Ok(answer)
    }

    pub(super) fn api_proposal_raise(
        &mut self,
        coordinator: ThreadId,
        params: ProposalRaiseParams,
    ) -> Result<Value, ApiError> {
        let needs = |what: Option<String>, name: &str| {
            what.ok_or_else(|| {
                ApiError::new(
                    Code::InvalidRequest,
                    format!("this proposal needs --{name}"),
                )
            })
        };
        let act = match params.act {
            ProposedAct::Start => Act::Start {
                instructions: needs(params.instructions, "instructions")?,
                workflow: params.workflow,
            },
            ProposedAct::Save => {
                let workflow = needs(params.workflow, "workflow")?;
                let found = self.factory.workflow(&workflow).ok_or_else(|| {
                    ApiError::new(Code::UnknownWorkflow, "no Workflow has that id")
                })?;
                Act::Save {
                    version: found.latest().map_or(1, |latest| latest.version + 1),
                    draft: found.draft.clone(),
                    workflow,
                }
            }
            ProposedAct::Automation => Act::Automation {
                workflow: needs(params.workflow, "workflow")?,
            },
            ProposedAct::Redirect => Act::Redirect {
                task: needs(params.task, "task")?,
                direction: Override {
                    to: needs(params.to, "to")?,
                    skip: params.skip,
                    then: params.then.unwrap_or_default(),
                    note: params.note.unwrap_or_default(),
                },
            },
        };
        let saves = match &act {
            Act::Save { workflow, .. } => Some(workflow.clone()),
            _ => None,
        };
        let propose = Command::Propose {
            coordinator,
            act,
            catalog: self.catalog(saves.as_deref(), Vec::new()),
        };
        match self.factory_command(propose)? {
            Answer::Proposal(proposal) => Ok(json!({
                "proposal": self.proposal_json(&proposal)?,
                "said": "Proposed. Nothing happens until the user accepts it in the Coordinator view.",
            })),
            _ => Err(ApiError::new(Code::Failed, "no proposal was raised")),
        }
    }

    pub(super) fn api_proposal_list(&self, params: TaskListParams) -> Result<Value, ApiError> {
        let project = params
            .project
            .as_deref()
            .map(|project| self.project(project))
            .transpose()?;
        let board = self.factory.board();
        let proposals = board
            .proposals
            .iter()
            .filter(|proposal| project.is_none_or(|project| proposal.project == project))
            .map(|proposal| self.proposal_json(&proposal.id))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({ "proposals": proposals }))
    }

    /// The Workflow `proposal` would save, if it is a save.
    fn saved_by(&self, proposal: &str) -> Option<String> {
        match &self.factory.proposal(proposal)?.act {
            Act::Save { workflow, .. } => Some(workflow.clone()),
            _ => None,
        }
    }

    /// Accept (its act runs as the operator's) or dismiss a proposal.
    pub(super) fn api_proposal_answer(
        &mut self,
        proposal: String,
        accept: bool,
    ) -> Result<Value, ApiError> {
        let command = if accept {
            let workflow = self.saved_by(&proposal);
            Command::AcceptProposal {
                proposal: proposal.clone(),
                agent: self.factory_agent.clone(),
                catalog: self.catalog(workflow.as_deref(), Vec::new()),
            }
        } else {
            Command::DismissProposal {
                proposal: proposal.clone(),
            }
        };
        let answer = self.factory_command(command)?;
        Ok(json!({
            "proposal": self.proposal_json(&proposal)?,
            "changed": answer != Answer::Changed(false),
        }))
    }

    fn coordinator_json(&self, project: ProjectId) -> Value {
        let board = self.factory.board();
        json!({ "coordinator": board.coordinator(project) })
    }

    /// The Coordinator that was told something, or why it could not start.
    fn coordinator_said(&self, project: ProjectId) -> Result<Value, ApiError> {
        let board = self.factory.board();
        match board.coordinator(project).and_then(|found| found.error.as_ref()) {
            Some(why) => Err(ApiError::new(Code::Failed, why.clone())),
            None => Ok(self.coordinator_json(project)),
        }
    }

    /// Say it, and answer `id` with the Coordinator: one that has to be
    /// started, once it is and the disk has its Thread, since only this names
    /// that.
    pub(super) fn api_coordinator_say(&mut self, caller: CallerId, id: String, params: CoordinatorSayParams) {
        let said = self.owing(|server| {
            let project = server.project_of(params.project.as_deref(), params.cwd.as_deref())?;
            server.factory_command(Command::CoordinatorSay { project, text: params.text })?;
            Ok(project)
        });
        self.answer(said, move |server, said| match said {
            Ok(project)
                if server.hails.contains_key(&project)
                    || server.factory.board().coordinator(project).is_some_and(|found| found.starting) =>
            {
                server.hails.entry(project).or_default().push((caller, id));
            }
            said => {
                let said = said.and_then(|project| server.coordinator_said(project));
                server.api.reply(caller, id, said);
            }
        });
    }

    pub(super) fn api_coordinator_set(
        &mut self,
        params: CoordinatorSetParams,
    ) -> Result<Value, ApiError> {
        let project = self.project_of(params.project.as_deref(), params.cwd.as_deref())?;
        let answer = self.factory_command(Command::CoordinatorAgent {
            project,
            agent: Agent {
                provider: params.provider,
                model: params.model.filter(|model| !model.is_empty()),
                effort: params.effort.filter(|effort| !effort.is_empty()),
            },
        })?;
        let mut said = self.coordinator_json(project);
        said["changed"] = json!(answer == Answer::Changed(true));
        Ok(said)
    }
}

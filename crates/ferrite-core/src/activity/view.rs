//! What an Activity shows.

use super::*;
use crate::thread_log::page::Place;

#[derive(Clone, Copy)]
pub struct ActivityView<'a> {
    pub(super) activity: &'a Activity,
}
impl<'a> ActivityView<'a> {
    /// Resolve durable provider aliases without exposing their representation.
    pub fn canonical_subject(self, subject: &Subject) -> Subject {
        self.activity.resolve_subject(subject)
    }
    /// The line that first told of `subject`, a Subagent.
    pub fn met_at(self, subject: &Subject) -> Option<Place> {
        let Subject::Subagent(key) = self.canonical_subject(subject) else {
            return None;
        };
        let agent = self.activity.agents.get(&key)?;
        Some(Place::at(agent.discovered))
    }
    /// Whether a prompt went out under `id` (its `prompt_id`): one whose row
    /// was let go of, and one a rewind took back since, among them.
    pub fn sent_prompt(self, id: &str) -> bool {
        let main = &self.activity.main;
        let observed = main.records.iter().rev().any(|record| {
            matches!(&record.input, Input::PromptObservation { prompt_id: Some(sent), .. } if sent == id)
        });
        observed || main.gone.sent(id)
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

    /// What a client that is told the log is told after it: the Session's
    /// connection, the questions that wait, what its provider announced, and
    /// what runs (`now`).
    pub fn beside_the_log(self, at: Instant) -> Vec<ActivityInput> {
        let transcript = self.main().transcript();
        let generation = self.generation();
        let pending = self.pending_decisions().iter();
        let pending = pending.map(|pending| ActivityInput::Pending {
            subject: pending.subject.clone(),
            decision: pending.decision.clone(),
        });
        let plan = transcript.plan().map(|plan| {
            SessionEvent::AccountLabel(crate::account::AccountLabel {
                name: None,
                plan: Some(plan.into()),
            })
        });
        let announced = [
            SessionEvent::McpServers {
                servers: transcript.mcp_servers().to_vec(),
            },
            SessionEvent::RateLimits(transcript.rate_limits().clone()),
        ];
        let announced = announced.into_iter().chain(plan);
        let announced = announced.map(|event| ActivityInput::Main {
            input: Input::Event(event),
            at,
        });
        let connect = std::iter::once(ActivityInput::Connect { generation, at });
        // The `Connect` retires what the log ran, so what runs comes last.
        connect
            .chain(pending)
            .chain(announced)
            .chain(self.now(at))
            .collect()
    }

    /// What runs right now, as the inputs that say so: Main's turn, its
    /// background tasks (shells, monitors), each live Subagent's status,
    /// whose turn has its prompt, and how long each one's turn and open
    /// calls have run.
    /// A replay never reads anything as running and a `Connect` retires
    /// what it did read, so a watcher fed the log is told these after.
    pub(crate) fn now(self, at: Instant) -> Vec<ActivityInput> {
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
    pub(super) state: &'a SubjectState,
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

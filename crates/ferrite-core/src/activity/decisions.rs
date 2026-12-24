//! The questions a Thread waits on, and what Ferrite itself says of them.

use super::*;

impl Activity {
    /// Hold `decision` until it is answered or taken back.
    pub(super) fn wait_on(&mut self, subject: Option<Subject>, decision: Decision) {
        if let Some(Subject::Subagent(key)) = &subject {
            self.ensure_agent(key.clone());
        }
        self.next_decision = self.next_decision.wrapping_add(1);
        self.pending.push(PendingDecision {
            handle: DecisionHandle {
                generation: self.generation,
                serial: self.next_decision,
                request_id: decision.id.clone(),
            },
            subject,
            decision,
            submitting: false,
            reply_error: None,
        });
    }

    /// Show `subject` to wait on `decision`, if it cannot go on without.
    pub(super) fn ask(
        &mut self,
        subject: Subject,
        decision: Decision,
        at: Instant,
        update: &mut ActivityUpdate,
    ) {
        let (sequence, limits) = (self.sequence, self.limits);
        if let Some(state) = self.state_mut(&subject) {
            let asked = Input::Event(SessionEvent::DecisionRequested { decision });
            let blocks = state.append(asked, None, None, sequence, at, true, limits);
            update.blocks.push((subject.clone(), blocks));
        }
        self.refresh_waiting(&subject);
        update.changed.push(subject);
    }

    /// `decision` waited already, and what there is to say of it was said.
    pub(super) fn pending(&mut self, subject: Option<Subject>, decision: Decision) -> ActivityUpdate {
        let mut update = ActivityUpdate::default();
        let mut waiting = self.pending.iter();
        if waiting.any(|pending| pending.decision.id == decision.id) {
            return update;
        }
        let subject = subject.map(|subject| self.resolve_subject(&subject));
        self.wait_on(subject.clone(), decision.clone());
        if let Some(subject) = subject {
            self.ask(subject, decision, crate::clock::instant(), &mut update);
        }
        update.attention_changed = true;
        update
    }

    pub(super) fn remove_subject_decisions(&mut self, subject: &Subject, update: &mut ActivityUpdate) {
        let before = self.pending.len();
        self.pending.retain(|pending| {
            pending.subject.as_ref() != Some(subject) || !pending.decision.blocks_execution()
        });
        update.attention_changed |= before != self.pending.len();
    }

    pub(super) fn answered(&mut self, handle: DecisionHandle, allowed: bool, at: Instant) -> ActivityUpdate {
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
    pub(super) fn say(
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
    pub(super) fn withdrawn(&mut self, subject: &Subject, at: Instant, update: &mut ActivityUpdate) {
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
    pub(super) fn asks(&self, subject: &Subject) -> bool {
        self.pending.iter().any(|pending| {
            pending.subject.as_ref() == Some(subject) && pending.decision.blocks_execution()
        })
    }

    pub(super) fn refresh_waiting(&mut self, subject: &Subject) {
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
}

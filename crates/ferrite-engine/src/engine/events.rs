//! One event of a Thread's Session, taken in: into its Activity, its log,
//! its queue and what the Engine shares across Threads. The pump takes
//! each as it arrives; a restart's freeze takes what a frozen Session had
//! sent the same way (`handoff`), so nothing is folded twice or apart.

use std::sync::mpsc::TryRecvError;

use super::*;
use crate::providers::{files_what_it_read, prompts_read, Reading};
use ferrite_core::activity::ExecutionEvent;
use ferrite_core::TurnOutcome;

/// What a Session's event reaches beyond its Thread: its account's limits
/// and label, which every Thread on that account shares, the models each
/// provider offers, and the Store a move of the Thread's checkout is
/// written to.
pub(super) struct Hearing<'a> {
    pub(super) limit_cache: &'a mut crate::providers::limits::LimitCache,
    pub(super) allowance_thresholds: &'a [u8],
    pub(super) allowance_warnings: &'a mut Vec<ferrite_core::allowance::AllowanceWarning>,
    pub(super) model_cache: &'a mut crate::providers::model_cache::ModelCache,
    pub(super) models_changed: &'a mut bool,
    /// The Subagents an alias left without their history, to read back
    /// once the Threads are walked.
    pub(super) history_reloads: &'a mut Vec<(ThreadId, Subject)>,
}

/// What a Thread's events came to, for what follows them.
#[derive(Default)]
pub(super) struct Heard {
    /// Its Session said it ended (`Thread::session_closed`).
    pub(super) closed: bool,
    /// Main came to rest.
    pub(super) settled: bool,
    /// Main's turn ended.
    pub(super) turn_ended: bool,
}

/// What became of prompts a Session that is gone was handed, being read
/// (`Thread::ask_what_was_read`).
pub(super) struct Unread {
    answer: Receiver<HashMap<String, Reading>>,
    asked: Vec<String>,
    since: Instant,
}

impl Hearing<'_> {
    pub(super) fn take(
        &mut self,
        id: ThreadId,
        thread: &mut Thread,
        event: SessionEvent,
        update: &mut PaneUpdate,
        heard: &mut Heard,
    ) {
        thread.state_changed = true;
        if let SessionEvent::Queue(event) = event {
            let change = thread.native_queue.observe(event, &thread.addressee());
            if let Some(read) = change.read {
                if change.historical {
                    let applied = thread.read_unheard(read);
                    update.absorb(applied, true);
                } else {
                    let queue::Held { id, text } = read;
                    thread.record_prompt(&id, &text);
                    thread.invalidate_suggestion();
                    let sent_at = ferrite_core::clock::now_stamp();
                    let prompt_id = Some(id);
                    thread.writer.record_prompt_observation(&sent_at, prompt_id.as_deref());
                    let applied = thread.apply(Input::Prompt(text));
                    update.dirty.extend(applied.dirty);
                    let stamped =
                        thread.apply(Input::PromptObservation { sent_at, prompt_id });
                    update.dirty.extend(stamped.dirty);
                }
            }
            if let Some(notice) = change.notice {
                update
                    .dirty
                    .extend(thread.apply(Input::Notice(notice)).dirty);
            }
            update.activity_changed = true;
            return;
        }
        let (provider, account) = (thread.provider, &thread.account);
        // A Session on an Endpoint speaks for the server, not for Claude:
        // the menu it announces is the CLI's own, and it has no allowance
        // or account name of Claude's to report.
        match &event {
            _ if thread.on_endpoint() => {}
            SessionEvent::RateLimits(limits) => {
                let warnings = self
                    .limit_cache
                    .hear(provider, account, limits.clone(), self.allowance_thresholds);
                self.allowance_warnings.extend(warnings);
            }
            SessionEvent::AccountLabel(label) => {
                self.limit_cache.label(provider, account, label.clone());
            }
            SessionEvent::Models { models } => {
                self.model_cache.remember(thread.provider, models);
                // Refresh this Session's effort menu even when its catalog
                // matches the saved provider menu. Child Activity payloads
                // cannot announce models or alter Main's provider metadata.
                *self.models_changed |= !models.is_empty();
            }
            _ => {}
        }
        let alias_needs_reload = match &event {
            SessionEvent::Activity(ActivityEvent::Alias { from, to }) => {
                let view = thread.activity.view();
                [from, to].iter().any(|key| {
                    let subject = Subject::Subagent((*key).clone());
                    view.subject(&subject)
                        .is_some_and(|subject| subject.alias_needs_history())
                        || thread.history.keys().any(|pending| {
                            view.canonical_subject(&Subject::Subagent(pending.clone()))
                                == view.canonical_subject(&subject)
                        })
                })
            }
            _ => false,
        };
        let completion = completion_observation(thread, &event);
        fold(thread, &event);
        if let Some(moved) = follow_move(thread, &event) {
            if apply_move(thread, moved) {
                update.activity_changed = true;
            }
        }
        let content_changed = event_changes_content(&event);
        if content_changed && !matches!(&event, SessionEvent::Activity(_)) {
            observe_clock(thread);
        }
        let applied = match &event {
            SessionEvent::Activity(event) => {
                thread.activity.apply(ActivityInput::Observe {
                    generation: thread.generation,
                    event: event.clone(),
                    at: ferrite_core::clock::instant(),
                })
            }
            _ => thread.activity.apply(ActivityInput::Main {
                input: Input::Event(event.clone()),
                at: ferrite_core::clock::instant(),
            }),
        };
        heard.turn_ended |= applied.main_turn_ended;
        heard.settled |= applied.main_settled;
        if applied.main_turn_ended && thread.provider == Provider::Codex {
            thread.native_queue.turn_ended(interrupted(&event));
        }
        if matches!(&event, SessionEvent::Activity(_)) {
            for accepted in &applied.accepted {
                if !matches!(accepted, ActivityEvent::Status { .. })
                    || !applied.blocks.is_empty()
                {
                    thread.buffer_history(accepted, applied.completed_tool_duration);
                }
                let event = SessionEvent::Activity(accepted.clone());
                let duration = applied.completed_tool_duration;
                thread.writer.record_event(&event, duration);
            }
        } else {
            let duration = applied.completed_tool_duration;
            thread.writer.record_event(&event, duration);
        }
        // An agent blocked on the operator may wait for hours:
        // everything it did before it asked is on disk meanwhile.
        if changes_decisions(&event) {
            thread.writer.flush();
        }
        let completion_accepted = match &event {
            SessionEvent::Activity(event) => {
                applied.accepted.iter().any(|accepted| accepted == event)
            }
            _ => applied.main_turn_ended,
        };
        if completion_accepted {
            if let Some((subject, observed_facts)) = completion {
                let observation = ActivityEvent::CompletionObservation {
                    subject: subject.clone(),
                    elapsed_ms: observed_facts.elapsed_ms,
                    completed_at: observed_facts.completed_at.clone(),
                    input_tokens: observed_facts.input_tokens,
                    output_tokens: observed_facts.output_tokens,
                };
                if matches!(&subject, Subject::Subagent(_)) {
                    thread.buffer_history(&observation, None);
                }
                let observed = match subject {
                    Subject::Main => thread.activity.apply(ActivityInput::Main {
                        input: Input::CompletionObservation {
                            elapsed_ms: observed_facts.elapsed_ms,
                            completed_at: observed_facts.completed_at.clone(),
                            input_tokens: observed_facts.input_tokens,
                            output_tokens: observed_facts.output_tokens,
                            account: Some(observed_facts.account.clone()),
                        },
                        at: ferrite_core::clock::instant(),
                    }),
                    Subject::Subagent(_) => thread.activity.apply(ActivityInput::Observe {
                        generation: thread.generation,
                        event: observation,
                        at: ferrite_core::clock::instant(),
                    }),
                };
                thread.writer.record_completion(&subject, &observed_facts);
                update.absorb(observed, true);
            }
        }
        if alias_needs_reload {
            for (_, canonical) in &applied.redirects {
                let subject = Subject::Subagent(canonical.clone());
                let view = thread.activity.view();
                thread.history.retain(|key, _| {
                    view.canonical_subject(&Subject::Subagent(key.clone())) != subject
                });
                thread.history_errors.remove(canonical);
                update.absorb(
                    thread.activity.apply(ActivityInput::Evict(subject.clone())),
                    true,
                );
                self.history_reloads.push((id, subject));
            }
        }
        if let SessionEvent::Closed { reason } = &event {
            ferrite_core::log!("thread {id}: session ended: {reason}");
            heard.closed = true;
        }
        update.absorb(applied, content_changed);
    }
}

impl Thread {
    /// Its agent has the prompt held under `id`: it is history.
    pub(super) fn record_prompt(&mut self, id: &str, text: &str) {
        self.writer.record_sent(id, text);
        self.prompt_history.append(text.to_string());
    }

    /// Its agent read a prompt with nobody here to hear it.
    fn read_unheard(&mut self, queue::Held { id, text }: queue::Held) -> ActivityUpdate {
        self.record_prompt(&id, &text);
        self.activity.apply(ActivityInput::Replay(Input::Prompt(text)))
    }

    /// Whom a prompt sent now goes to: its Session, by the conversation that
    /// has said it is on.
    pub(super) fn addressee(&self) -> Handed {
        Handed { provider: self.provider, session: self.resume.clone().filter(|_| self.resume_said) }
    }

    /// Its Session went, and what its provider had queued with it.
    pub(super) fn queue_gone(&mut self) -> Vec<ActivityUpdate> {
        self.native_queue.disconnect();
        self.ask_what_was_read()
    }

    /// Find out what became of the prompts a Session that is gone was handed.
    /// A provider that keeps its queue says so once it runs again. Another's
    /// file is read on a thread of its own (`hear_what_was_read`), and
    /// nothing else is sent before that is over.
    pub(super) fn ask_what_was_read(&mut self) -> Vec<ActivityUpdate> {
        let now = self.goes_on_as();
        let handed = self.native_queue.to_ask(&now);
        if handed.iter().any(|(_, to)| files_what_it_read(to.provider)) {
            self.unread = Some(Unread {
                asked: handed.iter().map(|(id, _)| id.clone()).collect(),
                since: ferrite_core::clock::instant(),
                answer: reopen::read_apart(move || prompts_read(&handed, &now)),
            });
            return Vec::new();
        }
        let unheard = self.native_queue.settle_gone(prompts_read(&handed, &now));
        self.read_all_unheard(unheard)
    }

    /// Take what was found out (`ask_what_was_read`), once it is. A disk that
    /// has not said it in `queue::WITHIN` is not waited for.
    pub(super) fn hear_what_was_read(&mut self) -> Vec<ActivityUpdate> {
        let Some(unread) = &self.unread else {
            return Vec::new();
        };
        let unknown = |why: String| unread.asked.iter().map(|id| (id.clone(), Reading::Unknown(why.clone()))).collect();
        let readings = match unread.answer.try_recv() {
            Ok(readings) => readings,
            Err(TryRecvError::Empty) if !queue::overdue(unread.since) => return Vec::new(),
            Err(TryRecvError::Empty) => unknown(format!(
                "Claude's own record of the conversation could not be read within {} s",
                queue::WITHIN.as_secs()
            )),
            Err(TryRecvError::Disconnected) => unknown("the read of what it says stopped".into()),
        };
        let unheard = self.native_queue.settle_gone(readings);
        self.unread = None;
        self.state_changed = true;
        self.read_all_unheard(unheard)
    }

    fn read_all_unheard(&mut self, unheard: Vec<queue::Held>) -> Vec<ActivityUpdate> {
        unheard.into_iter().map(|held| self.read_unheard(held)).collect()
    }

    /// Its Session said it ended: the provider's queue goes with it, and
    /// its Activity hears it go.
    pub(super) fn session_closed(&mut self, update: &mut PaneUpdate) {
        for applied in self.queue_gone() {
            update.absorb(applied, true);
        }
        self.end_session();
        self.history.clear();
        self.activity.apply(ActivityInput::Disconnect);
        update.activity_changed = true;
    }
}

/// Whether it is the end of a turn of Main's that was stopped.
fn interrupted(event: &SessionEvent) -> bool {
    let outcome = match event {
        SessionEvent::TurnEnded { outcome, .. } => outcome,
        SessionEvent::Activity(ActivityEvent::MainContent { event: ExecutionEvent::TurnEnded { outcome, .. }, .. }) => outcome,
        _ => return false,
    };
    *outcome == TurnOutcome::Interrupted
}

/// A Decision asked, answered or withdrawn: a point the log is flushed at.
fn changes_decisions(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::DecisionRequested { .. }
            | SessionEvent::Activity(
                ActivityEvent::Decision { .. }
                    | ActivityEvent::DecisionReply { .. }
                    | ActivityEvent::DecisionCancelled { .. }
            )
    )
}

/// Record and apply the wall clock's minute when it has moved since the
/// Thread's last observation, so the block the next event starts is
/// stamped with it (`Block::at`) on replay as it is live.
fn observe_clock(thread: &mut Thread) {
    let at = ferrite_core::clock::minute_stamp();
    if thread.transcript().clock() == Some(at.as_str()) {
        return;
    }
    thread.writer.record_clock(&at);
    thread.apply(Input::ClockObservation { at });
}

fn completion_observation(
    thread: &Thread,
    event: &SessionEvent,
) -> Option<(Subject, crate::store::CompletionFacts)> {
    use ferrite_core::activity::ExecutionEvent;
    let view = thread.activity.view();
    // Every outcome is timed: a completed turn's stamp, and the elapsed an
    // interrupted or failed turn's row reports. A subagent's turn may end by
    // its status alone: a background agent's only end is its notification.
    let subject = match event {
        SessionEvent::TurnEnded { .. } => Subject::Main,
        SessionEvent::Activity(ActivityEvent::Content {
            key,
            event: ExecutionEvent::TurnEnded { .. },
            ..
        }) => Subject::Subagent(key.clone()),
        SessionEvent::Activity(ActivityEvent::Status { key, state })
            if state.turn_outcome().is_some()
                && view
                    .subject(&Subject::Subagent(key.clone()))
                    .is_some_and(|agent| agent.status() != *state) =>
        {
            Subject::Subagent(key.clone())
        }
        SessionEvent::Activity(ActivityEvent::MainContent {
            event: ExecutionEvent::TurnEnded { .. },
            ..
        }) => Subject::Main,
        SessionEvent::Activity(ActivityEvent::BackgroundTurnEnded { .. }) => Subject::Main,
        _ => return None,
    };
    let transcript = view.subject(&subject)?.transcript();
    let elapsed = transcript.turn_elapsed()?;
    // The turn's token counts, as its usage reports summed them; a turn
    // that reported none keeps none rather than a guessed zero.
    let (input, output) = (
        transcript.turn_input_tokens(),
        transcript.turn_output_tokens(),
    );
    let reported = input > 0 || output > 0;
    let completed_at = match subject {
        Subject::Main => ferrite_core::clock::now_stamp(),
        Subject::Subagent(_) => ferrite_core::clock::now_stamp_ms(),
    };
    Some((
        subject,
        crate::store::CompletionFacts {
            elapsed_ms: elapsed.as_millis().min(u64::MAX as u128) as u64,
            completed_at,
            input_tokens: reported.then_some(input),
            output_tokens: reported.then_some(output),
            account: thread.account.clone(),
        },
    ))
}

/// Main's tool calls, as `follow` wants to see them: a start with its
/// input, or a finish with its verdict. Subagents never move the Thread —
/// they may well be working somewhere else on purpose.
fn follow_move(state: &mut Thread, event: &SessionEvent) -> Option<Move> {
    use ferrite_core::activity::ExecutionEvent;
    let binding = state.workspace.as_ref()?;
    let current = checkout::effective_cwd(state.session_project_root.as_deref(), Some(binding))?
        .to_path_buf();
    match event {
        SessionEvent::ToolStarted { id, name, input }
        | SessionEvent::Activity(ActivityEvent::MainContent {
            event: ExecutionEvent::ToolStarted { id, name, input },
            ..
        }) => state.follow.observe_started(id, name, input, &current),
        SessionEvent::ToolCompleted { id, is_error, .. }
        | SessionEvent::Activity(ActivityEvent::MainContent {
            event: ExecutionEvent::ToolCompleted { id, is_error, .. },
            ..
        }) => state.follow.observe_completed(id, *is_error),
        _ => None,
    }
}

/// Only Session-level metadata belongs here; execution state lives in Activity.
fn fold(state: &mut Thread, event: &SessionEvent) {
    match event {
        // The CLI's own menu, which names Claude's models, not the server's.
        SessionEvent::Models { .. } if state.on_endpoint() => {}
        SessionEvent::Commands { .. }
        | SessionEvent::Models { .. }
        | SessionEvent::PermissionMode { .. }
        | SessionEvent::McpServers { .. } => state.announced.hear(event),
        SessionEvent::Init { session_id, .. } => {
            state.resume = Some(session_id.clone());
            state.resume_said = true;
            // A fork's resume point is taken by the conversation it made.
            if state.resume_at.as_ref().is_some_and(|point| point.fork) {
                state.resume_at = None;
            }
        }
        SessionEvent::ScheduledWork { pending } => state.scheduled_work = *pending,
        SessionEvent::ConversationReset { session_id } => {
            state.resume = Some(session_id.clone());
            state.resume_said = true;
            state.history.clear();
            state.history_errors.clear();
            state.carry = None;
            state.prompt_history = PromptHistory::new(Vec::new());
            state.invalidate_suggestion();
        }
        _ => {}
    }
}

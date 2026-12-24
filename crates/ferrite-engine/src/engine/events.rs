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
    /// How many Subagents a window holds what they said of.
    pub(super) most_children: usize,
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
                    let prompt_id = Some(read.id.clone());
                    thread.invalidate_suggestion();
                    let sent_at = ferrite_core::clock::now_stamp();
                    let applied = thread.sent_now(read);
                    update.dirty.extend(applied.dirty);
                    let stamped =
                        thread.apply(Input::PromptObservation { sent_at, prompt_id });
                    update.dirty.extend(stamped.dirty);
                }
            }
            if let Some(notice) = change.notice {
                update.dirty.extend(thread.say(notice).dirty);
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
                    thread.windows_may_lack(&subject, self.most_children)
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
        if let Some(seen) = following::seen_in(&event) {
            thread.follow.see(seen);
        }
        let content_changed = event_changes_content(&event);
        if content_changed && !matches!(&event, SessionEvent::Activity(_)) {
            observe_clock(thread);
        }
        let at = ferrite_core::clock::instant();
        let applied = thread.take(match &event {
            SessionEvent::Activity(event) => ActivityInput::Observe {
                generation: thread.generation,
                event: event.clone(),
                at,
            },
            _ => ActivityInput::Main {
                input: Input::Event(event.clone()),
                at,
            },
        });
        heard.turn_ended |= applied.main_turn_ended;
        heard.settled |= applied.main_settled;
        if applied.main_turn_ended && thread.provider == Provider::Codex {
            thread.native_queue.turn_ended(interrupted(&event));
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
            if let Some(completion) = completion {
                let observed = thread.take(completion);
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
                thread.activity.tell(super::Heard::unlogged(ActivityInput::Evict(subject.clone())));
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
    /// Whether a window may have let go of what `subject`, a Subagent, said:
    /// it holds `most` of them, and may hold none of those its history began
    /// with (`Engine::history`). What it took back since it holds apart from
    /// the rest, in no order with it.
    fn windows_may_lack(&self, subject: &Subject, most: usize) -> bool {
        let view = self.activity.view();
        let met = view.met_at(subject);
        met.is_some_and(|met| met < self.activity.told_from || view.children().len() > most)
    }

    /// Its agent read a prompt with nobody here to hear it.
    fn read_unheard(&mut self, read: queue::Held) -> ActivityUpdate {
        self.sent(read, ActivityInput::Replay)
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
        self.take(ActivityInput::disconnect());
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

/// Hear the wall clock's minute when it has moved since the
/// Thread's last observation, so the block the next event starts is
/// stamped with it (`Block::at`) on replay as it is live.
fn observe_clock(thread: &mut Thread) {
    let at = ferrite_core::clock::minute_stamp();
    if thread.transcript().clock() == Some(at.as_str()) {
        return;
    }
    thread.apply(Input::ClockObservation { at });
}

/// What Ferrite saw of the turn that `event` ends: its elapsed, the stamp's
/// clock and its token counts, for `event`'s Subject to hear after it.
fn completion_observation(thread: &Thread, event: &SessionEvent) -> Option<ActivityInput> {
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
    let elapsed_ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
    let input_tokens = reported.then_some(input);
    let output_tokens = reported.then_some(output);
    let at = ferrite_core::clock::instant();
    Some(match subject {
        Subject::Main => ActivityInput::Main {
            input: Input::CompletionObservation {
                elapsed_ms,
                completed_at,
                input_tokens,
                output_tokens,
                account: Some(thread.account.clone()),
            },
            at,
        },
        Subject::Subagent(_) => ActivityInput::Observe {
            generation: thread.generation,
            event: ActivityEvent::CompletionObservation {
                subject,
                elapsed_ms,
                completed_at,
                input_tokens,
                output_tokens,
            },
            at,
        },
    })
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

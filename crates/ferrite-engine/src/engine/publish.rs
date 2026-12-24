//! What the Engine tells its clients (ADR 0025): what each Thread heard, its
//! state and its digest when they change, and what every window shares.

use super::*;

/// How often a streaming Thread's digest may refold: four times a second.
/// The fold walks every Block the Thread holds (and its Subagents', for the
/// changed files) while the pump drains a stream up to 125 times a second;
/// a Wall card a quarter second behind is still ahead of the eye.
pub(super) const DIGEST_REFOLD: Duration = Duration::from_millis(250);

/// What every window shares, as the Engine last told its clients.
#[derive(Default)]
pub(super) struct PublishedShared {
    pub(super) registry: Option<serde_json::Value>,
    pub(super) notices: Option<Vec<protocol::WireNotice>>,
    pub(super) providers: Option<Vec<protocol::ProviderState>>,
    pub(super) parked: Option<Vec<protocol::ParkedThread>>,
}

/// `now`, when it is not what was last published: it is from here on.
pub(super) fn changed<T: Clone + PartialEq>(published: &mut Option<T>, now: T) -> Option<T> {
    if published.as_ref() == Some(&now) {
        return None;
    }
    *published = Some(now.clone());
    Some(now)
}

/// What a Thread's clients were last told. A restart carries it: the
/// Server that follows tells them only what is new to them.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Published {
    /// The Thread's last input this boot, counted across every reset and
    /// reopen, so a `seq` names one moment of one Activity.
    pub(super) seq: u64,
    pub(super) state: Option<protocol::ThreadState>,
    pub(super) digest: Option<Digest>,
    /// When the digest last refolded: a stream refolds it once per
    /// `DIGEST_REFOLD`.
    #[serde(skip)]
    pub(super) digest_at: Option<Instant>,
    /// Inputs applied since the digest last refolded.
    pub(super) digest_owed: bool,
}

impl Engine {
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

    pub(super) fn decisions_where(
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

    pub(super) fn thread_state(&self, id: ThreadId) -> protocol::ThreadState {
        let mut state = self.threads[&id].wire_state(id);
        state.for_draft = self.starting_for_draft(id);
        state
    }

    /// What a window shows of each provider.
    pub(super) fn provider_states(&self) -> Vec<protocol::ProviderState> {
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

    pub(super) fn publish(&mut self) {
        self.count_attention();
        self.forget_closed_composing();
        let now = protocol::ms_since(ferrite_core::clock::instant(), self.boot);
        for (&id, thread) in self.threads.walk_mut() {
            if !thread.activity.may_tell() {
                continue;
            }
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
            for heard in applied {
                let input = heard.into_input();
                let at_ms = match &input {
                    ActivityInput::Main { at, .. }
                    | ActivityInput::Observe { at, .. }
                    | ActivityInput::Connect { at, .. }
                    | ActivityInput::Disconnect { at }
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
    pub(super) fn check_told(&self) {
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

    /// Refold each digest its Thread's inputs left owing: at once when Main
    /// started or ended a turn, a Decision came or went, or the windows
    /// show another Subject; else once its `DIGEST_REFOLD` is up, the last
    /// thing streamed included. A branch or model that moved goes at once;
    /// a let-go Thread's branch on the digest its windows hold: it has no
    /// Activity to fold.
    pub(super) fn publish_digests(&mut self) {
        let now = ferrite_core::clock::instant();
        for (&id, thread) in self.threads.iter() {
            if thread.activity.unsaved.is_some() {
                continue;
            }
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

    /// Publish the parked Threads' rows once they are all read: only the
    /// rows of Threads that changed are read again.
    pub(super) fn publish_parked(&mut self) {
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
}

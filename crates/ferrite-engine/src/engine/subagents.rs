//! Ferrite-managed subagents owned by a parent Thread (local cross-provider or
//! remote via a linked machine).
//!
//! A managed subagent runs a real child [`Session`] inside [`Engine`] without
//! creating a standalone [`Thread`] in the Roster, Store, or sidebar. Its
//! events stream directly into the parent Thread's [`Activity`] as
//! [`Subject::Subagent`], so transcript rows, Lineage, breadcrumbs, Decisions,
//! Escape-to-stop, and persistence all reuse the existing subagent seam.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ferrite_core::activity::{
    ActivityEvent, ActivityInput, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject,
    TranscriptCoverage,
};
use ferrite_core::checkout;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::pane_update::PaneUpdate;
use ferrite_core::provider::Provider;
use ferrite_core::runtime_mode::RuntimeMode;
use ferrite_core::transcript::tools::starts_subagent;
use ferrite_core::transcript::Body;
use ferrite_core::{DecisionAnswer, SessionEvent, ThreadId, TurnOutcome};
use serde::{Deserialize, Serialize};

use crate::providers::Session;
use crate::session::SessionLifecycle;

use super::{project_additional_directories, AgentLaunch, Engine, SpawnRequest, Thread};

const DECISION_PREFIX: &str = "sub:";

#[derive(Debug, Clone)]
pub struct ManagedSubagentSpec {
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub title: Option<String>,
    pub role: Option<String>,
    pub task: String,
    pub cwd: Option<PathBuf>,
    pub cap: Option<RuntimeMode>,
    pub call_id: Option<String>,
    pub machine: Option<String>,
    pub notify_on_complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedStatus {
    Pending,
    Working,
    Waiting,
    Completed,
    Failed,
    Interrupted,
}

impl ManagedStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Interrupted)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedSubagentInfo {
    pub id: String,
    pub parent: ThreadId,
    pub provider: Provider,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    pub title: String,
    pub status: ManagedStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub has_pending_decision: bool,
    #[serde(default)]
    pub can_message: bool,
    pub elapsed_ms: u64,
}

/// A restart carries the record, its Session handed over beside it
/// (`carry`).
#[derive(Serialize, Deserialize)]
pub(super) struct ManagedSubagent {
    pub id: String,
    pub key: AgentKey,
    pub provider: Provider,
    pub model: Option<String>,
    /// What its Session was started with besides: a thawed one is built
    /// as it was.
    pub effort: Option<String>,
    pub cwd: Option<PathBuf>,
    pub cap: Option<RuntimeMode>,
    /// The linked machine it runs on: its Session is then the one the
    /// Engine was given (`remote_session`), and thaws as given (`Given`).
    pub machine: Option<String>,
    pub title: String,
    #[serde(skip)]
    pub session: Option<SessionLifecycle>,
    pub pending_prompts: VecDeque<String>,
    pub next_steer_seq: u64,
    pub status: ManagedStatus,
    #[serde(with = "ferrite_core::clock::carried")]
    pub started_at: Instant,
    #[serde(with = "ferrite_core::clock::carried::option")]
    pub ended_at: Option<Instant>,
    pub summary: Option<String>,
    pub error: Option<String>,
    /// Maps parent-facing decision id (`sub:<sub_id>:<inner>`) -> inner id.
    pub decisions: HashMap<String, String>,
    pub told: bool,
    pub notify_on_complete: bool,
}

impl ManagedSubagent {
    fn info(&self, parent: ThreadId) -> ManagedSubagentInfo {
        let elapsed_ms = self
            .ended_at
            .unwrap_or_else(ferrite_core::clock::instant)
            .saturating_duration_since(self.started_at)
            .as_millis() as u64;
        ManagedSubagentInfo {
            id: self.id.clone(),
            parent,
            provider: self.provider,
            model: self.model.clone(),
            machine: self.machine.clone(),
            title: self.title.clone(),
            status: self.status,
            summary: self.summary.clone(),
            error: self.error.clone(),
            has_pending_decision: !self.decisions.is_empty(),
            can_message: self.session.is_some(),
            elapsed_ms,
        }
    }
}

impl Engine {
    /// Start an ephemeral Session through this Engine's [`Spawner`] without
    /// registering a Thread in the Store or Roster. Used by both local managed
    /// subagents and remote peer subagent hosting.
    pub fn spawn_ephemeral_session(&mut self, request: SpawnRequest) -> io::Result<SessionLifecycle> {
        self.refuse_while_restarting()?;
        self.spawner.start(request)
    }

    /// Start a managed subagent owned by open Thread `parent`, either locally
    /// (`remote_session: None`) or over a remote [`Session`] handle.
    pub fn start_managed_subagent(
        &mut self,
        parent: ThreadId,
        spec: ManagedSubagentSpec,
        remote_session: Option<Box<dyn Session>>,
    ) -> io::Result<ManagedSubagentInfo> {
        if !self.threads.contains_key(&parent) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Thread is not open"));
        }
        self.refuse_while_restarting()?;
        let project = self.project_id(parent);
        let (
            sub_id,
            parent_provider,
            account,
            parent_root,
            parent_cwd,
            resolved_call_id,
            display_title,
            kind_label,
            prompt_text,
        ) = {
            let thread = self.threads.get_mut(&parent).expect("checked");
            thread.next_subagent = thread.next_subagent.saturating_add(1);
            let sub_id = format!("sub-{}", thread.next_subagent);
            let parent_provider = thread.provider;
            let parent_root = thread
                .resume
                .clone()
                .unwrap_or_else(|| format!("thread-{parent}"));
            let parent_cwd = checkout::effective_cwd(
                thread.session_project_root.as_deref(),
                thread.workspace.as_ref(),
            )
            .map(Path::to_path_buf);
            let resolved_call_id = spec
                .call_id
                .clone()
                .filter(|id| !id.is_empty())
                .or_else(|| find_open_spawn_call(thread));
            let base_title = spec
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    spec.role
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "general")
                })
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} subagent", spec.provider));
            let display_title = match spec.machine.as_deref().filter(|m| !m.is_empty()) {
                Some(machine) => format!("{base_title} on {machine}"),
                None => base_title,
            };
            let kind_label = match (spec.role.as_deref(), spec.machine.as_deref()) {
                (Some(role), Some(machine)) if !role.is_empty() && role != "general" => {
                    format!("{role} · {} on {machine}", spec.provider.cli_name())
                }
                (_, Some(machine)) => format!("{} on {machine}", spec.provider.cli_name()),
                (Some(role), None) if !role.is_empty() && role != "general" => {
                    format!("{role} · {}", spec.provider.cli_name())
                }
                _ => spec.provider.cli_name().to_string(),
            };
            let prompt_text = match spec.role.as_deref().filter(|r| !r.is_empty() && *r != "general") {
                Some(role) => format!("Act as the {role} subagent for this task.\n\n{}", spec.task),
                None => spec.task.clone(),
            };
            (
                sub_id,
                parent_provider,
                thread.account_for(spec.provider, spec.model.as_deref(), &self.active_accounts),
                parent_root,
                parent_cwd,
                resolved_call_id,
                display_title,
                kind_label,
                prompt_text,
            )
        };

        let cwd = spec.cwd.clone().or(parent_cwd);
        let additional_directories = project_additional_directories(&self.registry, project, cwd.as_deref());
        let mut lifecycle = match remote_session {
            Some(session) => SessionLifecycle::ready(session),
            None => self.spawner.start(SpawnRequest {
                thread: None,
                provider: spec.provider,
                account,
                model: spec.model.as_deref(),
                effort: spec.effort.as_deref(),
                resume: None,
                resume_at: None,
                permission_mode: None,
                name: Some(&display_title),
                cwd: cwd.as_deref(),
                additional_directories,
                launch: AgentLaunch::default(),
                owner: None,
                cap: spec.cap,
                delegated_from: None,
            })?,
        };

        let key = AgentKey::new(spec.provider, &parent_root, &sub_id);
        let started_at = ferrite_core::clock::instant();

        let mut pending_prompts = VecDeque::from([prompt_text]);
        let mut status = ManagedStatus::Pending;
        if let Some(session) = lifecycle.session_mut() {
            if let Some(prompt) = pending_prompts.pop_front() {
                session.send(&prompt)?;
                status = ManagedStatus::Working;
            }
        }

        let thread = self.threads.get_mut(&parent).expect("checked");
        thread.ensure_activity_connected();

        let mut info = AgentInfo::new(key.clone());
        info.parent = Some(Subject::Main);
        info.name = Some(display_title.clone());
        info.description = Some(short_description(&spec.task));
        info.kind = Some(kind_label);
        info.coverage = TranscriptCoverage::Live;

        observe_and_record(thread, ActivityEvent::Discovered(info), started_at);
        if let Some(call_id) = resolved_call_id {
            let from = AgentKey::new(parent_provider, &parent_root, &call_id);
            if from != key {
                observe_and_record(
                    thread,
                    ActivityEvent::Alias {
                        from,
                        to: key.clone(),
                    },
                    started_at,
                );
            }
        }
        observe_and_record(
            thread,
            ActivityEvent::Status {
                key: key.clone(),
                state: match status {
                    ManagedStatus::Working => AgentStatus::Working,
                    _ => AgentStatus::Pending,
                },
            },
            started_at,
        );
        observe_and_record(
            thread,
            ActivityEvent::Content {
                key: key.clone(),
                id: Some(format!("{sub_id}:prompt")),
                event: ExecutionEvent::Prompt {
                    text: spec.task.clone(),
                },
            },
            started_at,
        );

        let managed = ManagedSubagent {
            id: sub_id.clone(),
            key,
            provider: spec.provider,
            model: spec.model,
            effort: spec.effort,
            cwd,
            cap: spec.cap,
            machine: spec.machine,
            title: display_title,
            session: Some(lifecycle),
            pending_prompts,
            next_steer_seq: 0,
            status,
            started_at,
            ended_at: None,
            summary: None,
            error: None,
            decisions: HashMap::new(),
            told: false,
            notify_on_complete: spec.notify_on_complete,
        };
        let snapshot = managed.info(parent);
        thread.managed_subagents.insert(sub_id, managed);
        thread.state_changed = true;
        self.threads.mark_changed(parent);
        self.published.entry(parent).or_default().digest_owed = true;
        Ok(snapshot)
    }

    pub fn managed_subagent_get(
        &mut self,
        parent: ThreadId,
        id: &str,
        mark_told: bool,
    ) -> Option<ManagedSubagentInfo> {
        let thread = self.threads.get_mut(&parent)?;
        let managed = thread.managed_subagents.get_mut(id)?;
        if mark_told && managed.status.is_terminal() {
            managed.told = true;
        }
        Some(managed.info(parent))
    }

    pub fn managed_subagent_list(&self, parent: ThreadId) -> Vec<ManagedSubagentInfo> {
        let Some(thread) = self.threads.get(&parent) else {
            return Vec::new();
        };
        thread
            .managed_subagents
            .values()
            .map(|m| m.info(parent))
            .collect()
    }

    pub fn set_managed_subagent_notify(&mut self, parent: ThreadId, id: &str, notify: bool) {
        if let Some(managed) = self
            .threads
            .get_mut(&parent)
            .and_then(|thread| thread.managed_subagents.get_mut(id))
        {
            managed.notify_on_complete = notify;
        }
    }

    pub fn send_managed_subagent(
        &mut self,
        parent: ThreadId,
        id: &str,
        message: String,
        notify: bool,
    ) -> io::Result<ManagedSubagentInfo> {
        let now = ferrite_core::clock::instant();
        let thread = self.threads.get_mut(&parent).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("unknown thread {parent}"))
        })?;
        let managed = thread.managed_subagents.get_mut(id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("No subagent '{id}' on thread {parent}."),
            )
        })?;
        let Some(lifecycle) = managed.session.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("Subagent '{id}' is closed and cannot receive follow-up messages."),
            ));
        };
        let key = managed.key.clone();
        let was_terminal = managed.status.is_terminal();
        if lifecycle.is_starting() {
            managed.pending_prompts.push_back(message.clone());
            managed.notify_on_complete |= notify;
            managed.told = false;
        } else if let Some(session) = lifecycle.session_mut() {
            if was_terminal {
                session.send(&message)?;
                managed.status = ManagedStatus::Working;
                managed.started_at = now;
                managed.ended_at = None;
                managed.summary = None;
                managed.error = None;
                managed.told = false;
                managed.notify_on_complete = notify;
            } else {
                managed.next_steer_seq = managed.next_steer_seq.saturating_add(1);
                let steer_id = format!("{id}:msg:{}", managed.next_steer_seq);
                match session.enqueue(&steer_id, &message) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::Unsupported => {
                        session.send(&message)?;
                    }
                    Err(err) => return Err(err),
                }
                managed.notify_on_complete |= notify;
                managed.told = false;
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("Subagent '{id}' is closed and cannot receive follow-up messages."),
            ));
        }
        let info = managed.info(parent);
        observe_and_record(
            thread,
            ActivityEvent::Content {
                key: key.clone(),
                id: None,
                event: ExecutionEvent::Prompt { text: message },
            },
            now,
        );
        if was_terminal {
            observe_and_record(
                thread,
                ActivityEvent::Status {
                    key,
                    state: AgentStatus::Working,
                },
                now,
            );
        }
        if let Err(err) = thread.writer.flush() {
            thread.report_store_error(err);
        }
        thread.state_changed = true;
        self.threads.mark_changed(parent);
        self.published.entry(parent).or_default().digest_owed = true;
        Ok(info)
    }

    pub fn stop_managed_subagent(&mut self, parent: ThreadId, id: &str) -> Option<ManagedSubagentInfo> {
        let thread = self.threads.get_mut(&parent)?;
        if !thread.managed_subagents.contains_key(id) {
            return None;
        }
        let info = stop_one_managed(thread, parent, id, GivenBack::Ended);
        self.threads.mark_changed(parent);
        self.published.entry(parent).or_default().digest_owed = true;
        Some(info)
    }

    pub(super) fn stop_managed_subagent_by_key(&mut self, parent: ThreadId, key: &AgentKey) -> bool {
        let Some(thread) = self.threads.get_mut(&parent) else {
            return false;
        };
        let canonical = thread
            .activity
            .view()
            .canonical_subject(&Subject::Subagent(key.clone()));
        let found = thread
            .managed_subagents
            .iter()
            .find(|(_, m)| Subject::Subagent(m.key.clone()) == canonical || m.key == *key)
            .map(|(id, _)| id.clone());
        let Some(id) = found else {
            return false;
        };
        stop_one_managed(thread, parent, &id, GivenBack::Ended);
        self.threads.mark_changed(parent);
        self.published.entry(parent).or_default().digest_owed = true;
        true
    }

    /// Stop each of `parent`'s managed Subagents still at work or holding
    /// its Session, each place they hold given back as `why` says.
    pub(super) fn stop_all_managed_subagents(&mut self, parent: ThreadId, why: GivenBack) {
        let Some(thread) = self.threads.get_mut(&parent) else {
            return;
        };
        let to_stop: Vec<String> = thread
            .managed_subagents
            .iter()
            .filter(|(_, m)| !m.status.is_terminal() || m.session.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in to_stop {
            stop_one_managed(thread, parent, &id, why);
        }
    }

    pub(super) fn respond_managed_decision(
        thread: &mut Thread,
        decision_id: &str,
        answer: DecisionAnswer,
    ) -> Option<io::Result<()>> {
        if !decision_id.starts_with(DECISION_PREFIX) {
            return None;
        }
        let managed = thread
            .managed_subagents
            .values_mut()
            .find(|m| m.decisions.contains_key(decision_id))?;
        let inner_id = managed.decisions.get(decision_id)?.clone();
        let Some(session) = managed
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
        else {
            return Some(Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Subagent session is not available",
            )));
        };
        let result = session.respond_to_decision(&inner_id, answer);
        if result.is_ok() {
            managed.decisions.remove(decision_id);
            if managed.decisions.is_empty() && managed.status == ManagedStatus::Waiting {
                managed.status = ManagedStatus::Working;
                let key = managed.key.clone();
                observe_and_record(
                    thread,
                    ActivityEvent::Status {
                        key,
                        state: AgentStatus::Working,
                    },
                    ferrite_core::clock::instant(),
                );
            }
        }
        Some(result)
    }

    /// Return completed async managed subagents whose parents have not yet been
    /// woken with their results.
    pub fn untold_managed_subagents(&self) -> Vec<(ThreadId, Vec<ManagedSubagentInfo>)> {
        let mut out = Vec::new();
        for (thread_id, thread) in self.threads.iter() {
            let ready: Vec<ManagedSubagentInfo> = thread
                .managed_subagents
                .values()
                .filter(|m| m.status.is_terminal() && m.notify_on_complete && !m.told)
                .map(|m| m.info(*thread_id))
                .collect();
            if !ready.is_empty() {
                out.push((*thread_id, ready));
            }
        }
        out
    }

    pub fn mark_managed_subagents_told(&mut self, parent: ThreadId, ids: &[String]) {
        if let Some(thread) = self.threads.get_mut(&parent) {
            for id in ids {
                if let Some(managed) = thread.managed_subagents.get_mut(id) {
                    managed.told = true;
                }
            }
        }
    }

    pub(super) fn pump_managed_subagents(&mut self, frame: &mut Vec<PaneUpdate>) {
        let now = ferrite_core::clock::instant();
        for (thread_id, thread) in self.threads.walk_mut() {
            if thread.managed_subagents.is_empty() {
                continue;
            }
            let ids: Vec<String> = thread.managed_subagents.keys().cloned().collect();
            let mut update = PaneUpdate::new(*thread_id);
            let mut changed = false;

            for sub_id in ids {
                let startup = {
                    let managed = thread.managed_subagents.get_mut(&sub_id).expect("listed");
                    match managed.session.as_mut() {
                        Some(lifecycle) if lifecycle.is_starting() => match lifecycle.poll() {
                            Ok(true) => Some(Ok(())),
                            Ok(false) => None,
                            Err(err) => Some(Err(err)),
                        },
                        _ => None,
                    }
                };
                match startup {
                    Some(Ok(())) => {
                        let send_err = {
                            let managed = thread.managed_subagents.get_mut(&sub_id).expect("listed");
                            let prompts: Vec<String> = managed.pending_prompts.drain(..).collect();
                            if let Some(session) = managed
                                .session
                                .as_mut()
                                .and_then(SessionLifecycle::session_mut)
                            {
                                let mut err = None;
                                for (idx, prompt) in prompts.into_iter().enumerate() {
                                    let res = if idx == 0 {
                                        session.send(&prompt)
                                    } else {
                                        managed.next_steer_seq =
                                            managed.next_steer_seq.saturating_add(1);
                                        let steer_id =
                                            format!("{sub_id}:msg:{}", managed.next_steer_seq);
                                        match session.enqueue(&steer_id, &prompt) {
                                            Ok(()) => Ok(()),
                                            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                                                session.send(&prompt)
                                            }
                                            Err(e) => Err(e),
                                        }
                                    };
                                    if let Err(e) = res {
                                        err = Some(e);
                                        break;
                                    }
                                }
                                err
                            } else {
                                None
                            }
                        };
                        if let Some(err) = send_err {
                            fail_managed(thread, &sub_id, format!("subagent prompt failed: {err}"), now, &mut update);
                        } else {
                            let key = {
                                let managed = thread.managed_subagents.get_mut(&sub_id).expect("listed");
                                managed.status = ManagedStatus::Working;
                                managed.key.clone()
                            };
                            apply_and_record(
                                thread,
                                ActivityEvent::Status {
                                    key,
                                    state: AgentStatus::Working,
                                },
                                now,
                                &mut update,
                            );
                        }
                        changed = true;
                    }
                    Some(Err(error)) => {
                        fail_managed(
                            thread,
                            &sub_id,
                            format!("subagent failed to start: {error}"),
                            now,
                            &mut update,
                        );
                        changed = true;
                        continue;
                    }
                    None => {}
                }

                let mut drained = Vec::new();
                if let Some(managed) = thread.managed_subagents.get(&sub_id) {
                    if let Some(session) = managed.session.as_ref().and_then(SessionLifecycle::session) {
                        for _ in 0..256 {
                            match session.events().try_recv() {
                                Ok(ev) => drained.push(ev),
                                Err(_) => break,
                            }
                        }
                    }
                }
                if drained.is_empty() {
                    continue;
                }
                changed = true;
                for event in drained {
                    handle_managed_event(thread, &sub_id, event, now, &mut update);
                }
            }

            if changed {
                thread.state_changed = true;
                self.published.entry(*thread_id).or_default().digest_owed = true;
                if let Some(existing) = frame.iter_mut().find(|u| u.thread == *thread_id) {
                    existing.dirty.extend(update.dirty);
                    existing.evicted.extend(update.evicted);
                    existing.activity_changed |= update.activity_changed;
                } else {
                    frame.push(update);
                }
            }
        }
    }
}

pub(super) fn handle_managed_event(
    thread: &mut Thread,
    sub_id: &str,
    event: SessionEvent,
    now: Instant,
    update: &mut PaneUpdate,
) {
    let Some(key) = thread.managed_subagents.get(sub_id).map(|m| m.key.clone()) else {
        return;
    };
    match event {
        SessionEvent::Init { model, .. } | SessionEvent::ModelChanged { model } => {
            if !model.is_empty() {
                if let Some(managed) = thread.managed_subagents.get_mut(sub_id) {
                    managed.model = Some(model);
                }
            }
        }
        SessionEvent::TextDelta { text } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::TextDelta { text },
                },
                now,
                update,
            );
        }
        SessionEvent::ThinkingDelta { text } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ThinkingDelta { text },
                },
                now,
                update,
            );
        }
        SessionEvent::ReasoningSummaryDelta {
            text,
            summary_index,
        } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ReasoningSummaryDelta {
                        text,
                        summary_index,
                    },
                },
                now,
                update,
            );
        }
        SessionEvent::ReasoningSummaryPart {
            item_id,
            summary_index,
            text,
            snapshot,
        } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ReasoningSummaryPart {
                        item_id,
                        summary_index,
                        text,
                        snapshot,
                    },
                },
                now,
                update,
            );
        }
        SessionEvent::ContentBoundary => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ContentBoundary,
                },
                now,
                update,
            );
        }
        SessionEvent::ToolStarted { id, name, input } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: Some(id.clone()),
                    event: ExecutionEvent::ToolStarted { id, name, input },
                },
                now,
                update,
            );
        }
        SessionEvent::ToolOutputDelta { id, text } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ToolOutputDelta { id, text },
                },
                now,
                update,
            );
        }
        SessionEvent::ToolCompleted {
            id,
            output,
            is_error,
            result,
        } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ToolCompleted {
                        id,
                        output,
                        is_error,
                        result,
                    },
                },
                now,
                update,
            );
        }
        SessionEvent::FileChanges { id, edits } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::FileChanges { id, edits },
                },
                now,
                update,
            );
        }
        SessionEvent::TurnDiff { turn_id, diff } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::TurnDiff { turn_id, diff },
                },
                now,
                update,
            );
        }
        SessionEvent::Progress { event } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::Progress { event },
                },
                now,
                update,
            );
        }
        SessionEvent::TokenUsage {
            total_tokens,
            input_tokens,
            cached_input_tokens,
            output_tokens,
            reasoning_output_tokens,
            context_window,
        } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::TokenUsage {
                        total_tokens,
                        input_tokens,
                        cached_input_tokens,
                        output_tokens,
                        reasoning_output_tokens,
                        context_window,
                    },
                },
                now,
                update,
            );
        }
        SessionEvent::ContextUsage {
            total_tokens,
            context_window,
        } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::ContextUsage {
                        total_tokens,
                        context_window,
                    },
                },
                now,
                update,
            );
        }
        SessionEvent::UsageDetails { details } => {
            apply_and_record(
                thread,
                ActivityEvent::Content {
                    key,
                    id: None,
                    event: ExecutionEvent::UsageDetails { details },
                },
                now,
                update,
            );
        }
        SessionEvent::DecisionRequested { mut decision } => {
            let inner_id = decision.id.clone();
            let prefixed = format!("{DECISION_PREFIX}{sub_id}:{inner_id}");
            decision.id = prefixed.clone();
            if let Some(managed) = thread.managed_subagents.get_mut(sub_id) {
                managed.decisions.insert(prefixed, inner_id);
                managed.status = ManagedStatus::Waiting;
            }
            apply_and_record(
                thread,
                ActivityEvent::Decision {
                    subject: Some(Subject::Subagent(key.clone())),
                    decision,
                },
                now,
                update,
            );
            apply_and_record(
                thread,
                ActivityEvent::Status {
                    key,
                    state: AgentStatus::Waiting,
                },
                now,
                update,
            );
            if let Err(err) = thread.writer.flush() {
                thread.report_store_error(err);
            }
        }
        SessionEvent::Activity(nested) => {
            let mapped = match nested {
                ActivityEvent::Discovered(mut info) => {
                    if matches!(info.parent, None | Some(Subject::Main)) {
                        info.parent = Some(Subject::Subagent(key.clone()));
                    }
                    Some(ActivityEvent::Discovered(info))
                }
                ActivityEvent::MainContent { id, event } => Some(ActivityEvent::Content {
                    key: key.clone(),
                    id,
                    event,
                }),
                ActivityEvent::Decision {
                    subject,
                    mut decision,
                } => {
                    let inner_id = decision.id.clone();
                    let prefixed = format!("{DECISION_PREFIX}{sub_id}:{inner_id}");
                    decision.id = prefixed.clone();
                    if let Some(managed) = thread.managed_subagents.get_mut(sub_id) {
                        managed.decisions.insert(prefixed, inner_id);
                    }
                    let mapped_subject = match subject {
                        None | Some(Subject::Main) => Some(Subject::Subagent(key.clone())),
                        other => other,
                    };
                    Some(ActivityEvent::Decision {
                        subject: mapped_subject,
                        decision,
                    })
                }
                ActivityEvent::BackgroundTurnEnded { .. } => None,
                other => Some(other),
            };
            if let Some(ev) = mapped {
                apply_and_record(thread, ev, now, update);
            }
        }
        SessionEvent::TurnEnded { outcome, .. } => {
            let reply = thread
                .activity
                .view()
                .subject(&Subject::Subagent(key.clone()))
                .and_then(|s| s.transcript().turn_result().reply);
            let (managed_status, agent_status, error) = match outcome {
                TurnOutcome::Completed => (ManagedStatus::Completed, AgentStatus::Idle, None),
                TurnOutcome::Interrupted => {
                    (ManagedStatus::Interrupted, AgentStatus::Interrupted, None)
                }
                TurnOutcome::Error(msg) => (ManagedStatus::Failed, AgentStatus::Failed, Some(msg)),
            };
            if let Some(err_text) = &error {
                apply_and_record(
                    thread,
                    ActivityEvent::Content {
                        key: key.clone(),
                        id: Some(format!("{sub_id}:error")),
                        event: ExecutionEvent::Notice {
                            text: err_text.clone(),
                        },
                    },
                    now,
                    update,
                );
            }
            let elapsed_ms = {
                let managed = thread.managed_subagents.get_mut(sub_id).expect("checked");
                managed.status = managed_status;
                managed.ended_at = Some(now);
                managed.summary = reply;
                managed.error = error;
                managed.decisions.clear();
                now.saturating_duration_since(managed.started_at).as_millis() as u64
            };
            apply_and_record(
                thread,
                ActivityEvent::Status {
                    key: key.clone(),
                    state: agent_status,
                },
                now,
                update,
            );
            apply_and_record(
                thread,
                ActivityEvent::CompletionObservation {
                    subject: Subject::Subagent(key),
                    elapsed_ms,
                    completed_at: ferrite_core::clock::now_stamp(),
                    input_tokens: None,
                    output_tokens: None,
                },
                now,
                update,
            );
            if let Err(err) = thread.writer.flush() {
                thread.report_store_error(err);
            }
        }
        SessionEvent::Closed { reason } => {
            let still_active = thread
                .managed_subagents
                .get(sub_id)
                .is_some_and(|m| !m.status.is_terminal());
            if still_active {
                fail_managed(thread, sub_id, reason, now, update);
            } else if let Some(managed) = thread.managed_subagents.get_mut(sub_id) {
                managed.session = None;
            }
        }
        _ => {}
    }
}

fn fail_managed(
    thread: &mut Thread,
    sub_id: &str,
    reason: String,
    now: Instant,
    update: &mut PaneUpdate,
) {
    let Some((key, elapsed_ms)) = thread.managed_subagents.get_mut(sub_id).map(|managed| {
        managed.status = ManagedStatus::Failed;
        managed.ended_at = Some(now);
        managed.error = Some(reason.clone());
        managed.decisions.clear();
        managed.session = None;
        let elapsed_ms = now.saturating_duration_since(managed.started_at).as_millis() as u64;
        (managed.key.clone(), elapsed_ms)
    }) else {
        return;
    };
    apply_and_record(
        thread,
        ActivityEvent::Content {
            key: key.clone(),
            id: Some(format!("{sub_id}:error")),
            event: ExecutionEvent::Notice { text: reason },
        },
        now,
        update,
    );
    apply_and_record(
        thread,
        ActivityEvent::Status {
            key: key.clone(),
            state: AgentStatus::Failed,
        },
        now,
        update,
    );
    apply_and_record(
        thread,
        ActivityEvent::CompletionObservation {
            subject: Subject::Subagent(key),
            elapsed_ms,
            completed_at: ferrite_core::clock::now_stamp(),
            input_tokens: None,
            output_tokens: None,
        },
        now,
        update,
    );
    if let Err(err) = thread.writer.flush() {
        thread.report_store_error(err);
    }
}

fn stop_one_managed(thread: &mut Thread, parent: ThreadId, sub_id: &str, why: GivenBack) -> ManagedSubagentInfo {
    let now = ferrite_core::clock::instant();
    let (key, was_active, elapsed_ms) = {
        let managed = thread.managed_subagents.get_mut(sub_id).expect("checked");
        let was_active = !managed.status.is_terminal();
        if was_active {
            if let Some(session) = managed
                .session
                .as_mut()
                .and_then(SessionLifecycle::session_mut)
            {
                let _ = session.interrupt();
            }
        }
        if let Some(lifecycle) = managed.session.take() {
            lifecycle.end(why);
        }
        managed.pending_prompts.clear();
        managed.decisions.clear();
        if was_active {
            managed.status = ManagedStatus::Interrupted;
            managed.ended_at = Some(now);
            managed.told = true;
        }
        let elapsed_ms = managed
            .ended_at
            .unwrap_or(now)
            .saturating_duration_since(managed.started_at)
            .as_millis() as u64;
        (managed.key.clone(), was_active, elapsed_ms)
    };
    if was_active {
        observe_and_record(
            thread,
            ActivityEvent::Status {
                key: key.clone(),
                state: AgentStatus::Interrupted,
            },
            now,
        );
        observe_and_record(
            thread,
            ActivityEvent::CompletionObservation {
                subject: Subject::Subagent(key),
                elapsed_ms,
                completed_at: ferrite_core::clock::now_stamp(),
                input_tokens: None,
                output_tokens: None,
            },
            now,
        );
        if let Err(err) = thread.writer.flush() {
            thread.report_store_error(err);
        }
        thread.state_changed = true;
    }
    thread.managed_subagents[sub_id].info(parent)
}

fn record_activity(
    thread: &mut Thread,
    event: ActivityEvent,
    at: Instant,
    update: Option<&mut PaneUpdate>,
) {
    let applied = thread.activity.apply(ActivityInput::Observe {
        generation: thread.generation,
        event,
        at,
    });
    for accepted in &applied.accepted {
        if !matches!(accepted, ActivityEvent::Status { .. }) || !applied.blocks.is_empty() {
            thread.buffer_history(accepted, applied.completed_tool_duration);
        }
        let session_event = SessionEvent::Activity(accepted.clone());
        if let Err(err) = thread
            .writer
            .record_event(&session_event, applied.completed_tool_duration)
        {
            thread.report_store_error(err);
        }
    }
    if let Some(update) = update {
        update.absorb(applied, true);
    }
}

fn observe_and_record(thread: &mut Thread, event: ActivityEvent, at: Instant) {
    record_activity(thread, event, at, None);
}

fn apply_and_record(
    thread: &mut Thread,
    event: ActivityEvent,
    at: Instant,
    update: &mut PaneUpdate,
) {
    record_activity(thread, event, at, Some(update));
}

fn find_open_spawn_call(thread: &Thread) -> Option<String> {
    let view = thread.activity.view();
    let aliased: std::collections::HashSet<String> =
        view.invocations().map(|(native, _)| native).collect();
    view.main()
        .transcript()
        .blocks()
        .iter()
        .rev()
        .find_map(|block| match &block.body {
            Body::Tool(tool)
                if starts_subagent(&tool.name)
                    && tool.state == ferrite_core::transcript::ToolState::Running
                    && !aliased.contains(&tool.call) =>
            {
                Some(tool.call.clone())
            }
            _ => None,
        })
}

fn short_description(task: &str) -> String {
    let line = task
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    match line.char_indices().nth(72) {
        None => line.to_string(),
        Some(_) => {
            let end = line.char_indices().nth(69).map_or(line.len(), |(at, _)| at);
            format!("{}...", &line[..end])
        }
    }
}

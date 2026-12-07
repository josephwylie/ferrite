//! Stateful ACP subagent attribution: translates wire-level ACP/Grok child
//! frames and dialect-supplied external observations (such as Antigravity's
//! on-disk subagent transcripts) into Ferrite's shared `ActivityEvent` seam.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use ferrite_core::activity::{
    ActivityEvent, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject, TranscriptCoverage,
};
use ferrite_core::provider::Provider;
use ferrite_core::SessionEvent;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::update;

/// Observations fed into [`Router`] by a dialect-specific out-of-band watcher
/// (for CLIs like `agy acp` that persist child transcripts on disk rather than
/// streaming child frames over ACP stdout).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExternalEvent {
    Discovered {
        id: String,
        parent_id: Option<String>,
        invocation_id: Option<String>,
        name: Option<String>,
        description: Option<String>,
        kind: Option<String>,
        coverage: TranscriptCoverage,
    },
    Status {
        id: String,
        state: AgentStatus,
    },
    Content {
        id: String,
        content_id: Option<String>,
        event: ExecutionEvent,
        history: bool,
    },
    Completed {
        id: String,
        elapsed_ms: u64,
        completed_at: String,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
}

#[derive(Serialize, Deserialize)]
struct PendingSpawn {
    call_id: String,
    parent: Subject,
    role: Option<String>,
    kind: Option<String>,
    prompt: Option<String>,
    #[serde(with = "crate::providers::handoff::instant")]
    started_at: Instant,
    bound_to: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct ChildState {
    key: AgentKey,
    info: AgentInfo,
    status: AgentStatus,
    #[serde(with = "crate::providers::handoff::instant")]
    started_at: Instant,
    wire_streaming: bool,
    prompt_emitted: bool,
}

/// A hand-off carries it whole. It has no default: its provider is part of
/// every key it makes.
#[derive(Serialize, Deserialize)]
pub(crate) struct Router {
    provider: Provider,
    root: String,
    deferred_watcher: bool,
    pending_spawns: Vec<PendingSpawn>,
    children: HashMap<String, ChildState>,
    call_to_child: HashMap<String, String>,
    settled_spawns: HashSet<String>,
}

impl Router {
    pub(crate) fn new(provider: Provider, deferred_watcher: bool) -> Self {
        Self {
            provider,
            root: String::new(),
            deferred_watcher,
            pending_spawns: Vec::new(),
            children: HashMap::new(),
            call_to_child: HashMap::new(),
            settled_spawns: HashSet::new(),
        }
    }

    pub(crate) fn identify_root(&mut self, root: &str) {
        self.root = root.to_string();
    }

    fn key_for(&self, native: &str) -> AgentKey {
        AgentKey::new(self.provider, &self.root, native)
    }

    pub(crate) fn observe_notification(&mut self, value: &Value) -> Vec<SessionEvent> {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let params = value.get("params").unwrap_or(&Value::Null);

        if method == "_x.ai/session/update" || method.starts_with("_x.ai/subagent/") {
            if let Some(events) = self.observe_subagent_lifecycle(method, params) {
                return events;
            }
        }

        if method != "session/update" {
            return update::notification_events(value);
        }

        let Some(upd) = params.get("update") else {
            return Vec::new();
        };
        let kind = upd
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");

        if kind.starts_with("subagent_") {
            if let Some(events) = self.observe_subagent_lifecycle(kind, upd) {
                return events;
            }
        }

        if let Some(child_id) = self.child_scope(params, upd) {
            return self.observe_child_update(&child_id, params, upd);
        }

        self.observe_main_update(value, upd, kind)
    }

    pub(crate) fn observe_permission(&mut self, key: &str, params: &Value) -> SessionEvent {
        let decision = update::permission_decision(key, params);
        let call = params.get("toolCall").unwrap_or(&Value::Null);
        if let Some(child_id) = self.child_scope(params, call) {
            let child_key = self.resolve_child_key(&child_id);
            return SessionEvent::Activity(ActivityEvent::Decision {
                subject: Some(Subject::Subagent(child_key)),
                decision,
            });
        }
        SessionEvent::DecisionRequested { decision }
    }

    pub(crate) fn reconcile_external(&mut self, event: ExternalEvent) -> Vec<SessionEvent> {
        let mut out = Vec::new();
        match event {
            ExternalEvent::Discovered {
                id,
                parent_id,
                invocation_id,
                name,
                description,
                kind,
                coverage,
            } => {
                let parent = match parent_id.as_deref() {
                    Some(pid) if !pid.is_empty() && pid != self.root => {
                        Subject::Subagent(self.resolve_child_key(pid))
                    }
                    _ => Subject::Main,
                };
                let canonical = self.key_for(&id);
                let bound_call = invocation_id
                    .filter(|cid| !cid.is_empty())
                    .or_else(|| {
                        self.bind_pending_spawn(
                            &id,
                            &parent,
                            name.as_deref(),
                            kind.as_deref(),
                        )
                    });

                let mut inherited_prompt = false;
                if let Some(call_id) = bound_call {
                    if self.call_to_child.get(&call_id).map(String::as_str) != Some(id.as_str()) {
                        self.call_to_child.insert(call_id.clone(), id.clone());
                        if let Some(spawn) = self
                            .pending_spawns
                            .iter_mut()
                            .find(|spawn| spawn.call_id == call_id)
                        {
                            spawn.bound_to = Some(id.clone());
                            inherited_prompt = spawn.prompt.is_some();
                        }
                        let from = self.key_for(&call_id);
                        if from != canonical {
                            out.push(SessionEvent::Activity(ActivityEvent::Alias {
                                from,
                                to: canonical.clone(),
                            }));
                        }
                    }
                }

                let is_new = !self.children.contains_key(&id);
                let mut info = self
                    .children
                    .get(&id)
                    .map(|child| child.info.clone())
                    .unwrap_or_else(|| AgentInfo::new(canonical.clone()));
                info.parent = Some(parent.clone());
                if name.as_ref().is_some_and(|n| !n.trim().is_empty()) {
                    info.name = name;
                }
                if description.as_ref().is_some_and(|d| !d.trim().is_empty()) {
                    info.description = description;
                }
                if kind.as_ref().is_some_and(|k| !k.trim().is_empty()) {
                    info.kind = kind;
                }
                if coverage != TranscriptCoverage::Unavailable {
                    info.coverage = coverage;
                }

                if is_new {
                    self.children.insert(
                        id.clone(),
                        ChildState {
                            key: canonical.clone(),
                            info: info.clone(),
                            status: AgentStatus::Unknown,
                            started_at: Instant::now(),
                            wire_streaming: false,
                            prompt_emitted: inherited_prompt,
                        },
                    );
                    out.push(SessionEvent::Activity(ActivityEvent::Discovered(info)));
                } else if let Some(child) = self.children.get_mut(&id) {
                    child.prompt_emitted |= inherited_prompt;
                    if child.info != info {
                        child.info = info.clone();
                        out.push(SessionEvent::Activity(ActivityEvent::Discovered(info)));
                    }
                }
            }
            ExternalEvent::Status { id, state } => {
                let key = self.ensure_child(&id, Subject::Main, None, None, &mut out);
                if let Some(child) = self.children.get_mut(&id) {
                    if child.status != state {
                        child.status = state;
                        out.push(SessionEvent::Activity(ActivityEvent::Status { key, state }));
                    }
                }
            }
            ExternalEvent::Content {
                id,
                content_id,
                event,
                history,
            } => {
                let key = self.ensure_child(&id, Subject::Main, None, None, &mut out);
                if matches!(&event, ExecutionEvent::Prompt { .. }) {
                    if let Some(child) = self.children.get_mut(&id) {
                        if child.prompt_emitted {
                            return out;
                        }
                        child.prompt_emitted = true;
                    }
                }
                let activity_event = if history {
                    ActivityEvent::HistoryContent {
                        key,
                        id: content_id,
                        event,
                    }
                } else {
                    ActivityEvent::Content {
                        key,
                        id: content_id,
                        event,
                    }
                };
                out.push(SessionEvent::Activity(activity_event));
            }
            ExternalEvent::Completed {
                id,
                elapsed_ms,
                completed_at,
                input_tokens,
                output_tokens,
            } => {
                let key = self.ensure_child(&id, Subject::Main, None, None, &mut out);
                out.push(SessionEvent::Activity(ActivityEvent::CompletionObservation {
                    subject: Subject::Subagent(key),
                    elapsed_ms,
                    completed_at,
                    input_tokens,
                    output_tokens,
                }));
            }
        }
        out
    }

    fn observe_main_update(
        &mut self,
        value: &Value,
        upd: &Value,
        kind: &str,
    ) -> Vec<SessionEvent> {
        let mut events = update::notification_events(value);
        match kind {
            "tool_call" => {
                let raw_name = raw_tool_name(upd);
                if let (Some(call_id), Some(name)) = (
                    upd.get("toolCallId").and_then(Value::as_str),
                    raw_name.filter(|name| update::is_subagent_spawn_tool(name)),
                ) {
                    let meta = extract_spawn_meta(upd, name);
                    self.record_spawn(call_id, Subject::Main, meta, &mut events);
                }
                if let Some(call_id) = upd.get("toolCallId").and_then(Value::as_str) {
                    self.maybe_settle_spawn_from_update(call_id, upd, &mut events);
                }
            }
            "tool_call_update" => {
                if let Some(call_id) = upd.get("toolCallId").and_then(Value::as_str) {
                    self.maybe_settle_spawn_from_update(call_id, upd, &mut events);
                }
            }
            _ => {}
        }
        events
    }

    fn record_spawn(
        &mut self,
        call_id: &str,
        parent: Subject,
        meta: SpawnMeta,
        events: &mut Vec<SessionEvent>,
    ) {
        if self
            .pending_spawns
            .iter()
            .any(|spawn| spawn.call_id == call_id)
        {
            return;
        }
        let provisional_key = self.key_for(call_id);
        if let Some(existing_id) = self.find_unbound_child(&parent, meta.role.as_deref(), meta.kind.as_deref()) {
            let canonical = self.children[&existing_id].key.clone();
            let prompt_already = self.children[&existing_id].prompt_emitted;
            self.call_to_child.insert(call_id.to_string(), existing_id.clone());
            self.pending_spawns.push(PendingSpawn {
                call_id: call_id.to_string(),
                parent,
                role: meta.role,
                kind: meta.kind,
                prompt: meta.prompt.clone(),
                started_at: Instant::now(),
                bound_to: Some(existing_id.clone()),
            });
            if provisional_key != canonical {
                events.push(SessionEvent::Activity(ActivityEvent::Alias {
                    from: provisional_key,
                    to: canonical.clone(),
                }));
            }
            if !prompt_already {
                if let Some(prompt) = meta.prompt.as_ref().filter(|p| !p.trim().is_empty()) {
                    if let Some(child) = self.children.get_mut(&existing_id) {
                        child.prompt_emitted = true;
                    }
                    events.push(SessionEvent::Activity(ActivityEvent::Content {
                        key: canonical,
                        id: Some(format!("{call_id}:prompt")),
                        event: ExecutionEvent::Prompt {
                            text: prompt.clone(),
                        },
                    }));
                }
            }
            return;
        }

        let mut info = AgentInfo::new(provisional_key.clone());
        info.parent = Some(parent.clone());
        info.name = meta.role.clone();
        info.description = meta.description.clone();
        info.kind = meta.kind.clone();
        info.coverage = TranscriptCoverage::ToolActivity;

        events.push(SessionEvent::Activity(ActivityEvent::Discovered(info)));
        events.push(SessionEvent::Activity(ActivityEvent::Status {
            key: provisional_key.clone(),
            state: AgentStatus::Working,
        }));
        if let Some(prompt) = meta.prompt.as_ref().filter(|p| !p.trim().is_empty()) {
            events.push(SessionEvent::Activity(ActivityEvent::Content {
                key: provisional_key,
                id: Some(format!("{call_id}:prompt")),
                event: ExecutionEvent::Prompt {
                    text: prompt.clone(),
                },
            }));
        }

        self.pending_spawns.push(PendingSpawn {
            call_id: call_id.to_string(),
            parent,
            role: meta.role,
            kind: meta.kind,
            prompt: meta.prompt,
            started_at: Instant::now(),
            bound_to: None,
        });
    }

    fn maybe_settle_spawn_from_update(
        &mut self,
        call_id: &str,
        upd: &Value,
        events: &mut Vec<SessionEvent>,
    ) {
        let status = upd.get("status").and_then(Value::as_str).unwrap_or("");
        if !matches!(status, "completed" | "failed") {
            return;
        }
        let Some(spawn_index) = self
            .pending_spawns
            .iter()
            .position(|spawn| spawn.call_id == call_id)
        else {
            return;
        };
        if !self.settled_spawns.insert(call_id.to_string()) {
            return;
        }
        let started_at = self.pending_spawns[spawn_index].started_at;
        let bound_id = self.call_to_child.get(call_id).cloned();
        let target_key = match &bound_id {
            Some(id) => self.key_for(id),
            None => self.key_for(call_id),
        };

        if status == "failed" {
            let output = extract_output_text(upd);
            if !output.is_empty() {
                events.push(SessionEvent::Activity(ActivityEvent::Content {
                    key: target_key.clone(),
                    id: Some(format!("{call_id}:error")),
                    event: ExecutionEvent::Text { text: output },
                }));
            }
            events.push(SessionEvent::Activity(ActivityEvent::Status {
                key: target_key.clone(),
                state: AgentStatus::Failed,
            }));
            events.push(SessionEvent::Activity(ActivityEvent::CompletionObservation {
                subject: Subject::Subagent(target_key),
                elapsed_ms: started_at.elapsed().as_millis() as u64,
                completed_at: ferrite_core::clock::now_stamp(),
                input_tokens: None,
                output_tokens: None,
            }));
            return;
        }

        if self.deferred_watcher {
            return;
        }
        if bound_id
            .as_deref()
            .and_then(|id| self.children.get(id))
            .is_some_and(|child| {
                child.wire_streaming
                    || matches!(
                        child.status,
                        AgentStatus::Idle
                            | AgentStatus::Failed
                            | AgentStatus::Interrupted
                            | AgentStatus::Shutdown
                    )
            })
        {
            return;
        }

        let output = extract_output_text(upd);
        if !output.is_empty() {
            events.push(SessionEvent::Activity(ActivityEvent::Content {
                key: target_key.clone(),
                id: Some(format!("{call_id}:result")),
                event: ExecutionEvent::Text { text: output },
            }));
        }
        events.push(SessionEvent::Activity(ActivityEvent::Status {
            key: target_key.clone(),
            state: AgentStatus::Idle,
        }));
        events.push(SessionEvent::Activity(ActivityEvent::CompletionObservation {
            subject: Subject::Subagent(target_key),
            elapsed_ms: started_at.elapsed().as_millis() as u64,
            completed_at: ferrite_core::clock::now_stamp(),
            input_tokens: None,
            output_tokens: None,
        }));
    }

    fn observe_child_update(
        &mut self,
        child_id: &str,
        params: &Value,
        upd: &Value,
    ) -> Vec<SessionEvent> {
        let mut out = Vec::new();
        let parent_call_id = explicit_parent_call_id(params, upd);
        let parent_session_id = str_at(upd, &["parentSessionId"])
            .or_else(|| str_at(params, &["parentSessionId"]))
            .or_else(|| str_at(upd, &["_meta", "parentSessionId"]));
        let parent = match parent_session_id {
            Some(pid) if !pid.is_empty() && pid != self.root => {
                Subject::Subagent(self.resolve_child_key(pid))
            }
            _ => Subject::Main,
        };
        let key = self.ensure_child(child_id, parent.clone(), None, None, &mut out);
        if let Some(child) = self.children.get_mut(child_id) {
            child.wire_streaming = true;
            if child.info.coverage != TranscriptCoverage::Live {
                child.info.coverage = TranscriptCoverage::Live;
                out.push(SessionEvent::Activity(ActivityEvent::Coverage {
                    key: key.clone(),
                    coverage: TranscriptCoverage::Live,
                }));
            }
            if matches!(child.status, AgentStatus::Unknown | AgentStatus::Pending) {
                child.status = AgentStatus::Working;
                out.push(SessionEvent::Activity(ActivityEvent::Status {
                    key: key.clone(),
                    state: AgentStatus::Working,
                }));
            }
        }
        if let Some(call_id) = parent_call_id {
            self.alias_call_to_child(&call_id, child_id, &key, &mut out);
        }

        for main_event in update::update_events(upd) {
            if let Some(exec) = session_event_to_execution(main_event) {
                out.push(SessionEvent::Activity(ActivityEvent::Content {
                    key: key.clone(),
                    id: None,
                    event: exec,
                }));
            }
        }

        let kind = upd
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind == "tool_call" {
            if let (Some(call_id), Some(name)) = (
                upd.get("toolCallId").and_then(Value::as_str),
                raw_tool_name(upd).filter(|name| update::is_subagent_spawn_tool(name)),
            ) {
                let meta = extract_spawn_meta(upd, name);
                self.record_spawn(call_id, Subject::Subagent(key), meta, &mut out);
            }
        }
        out
    }

    fn observe_subagent_lifecycle(
        &mut self,
        tag: &str,
        payload: &Value,
    ) -> Option<Vec<SessionEvent>> {
        let payload = payload.get("update").unwrap_or(payload);
        let kind = payload
            .get("sessionUpdate")
            .or_else(|| payload.get("type"))
            .or_else(|| payload.get("event"))
            .and_then(Value::as_str)
            .unwrap_or(tag);
        let child_id = str_at(payload, &["subagentId"])
            .or_else(|| str_at(payload, &["agentId"]))
            .or_else(|| str_at(payload, &["childSessionId"]))
            .or_else(|| str_at(payload, &["sessionId"]))
            .or_else(|| str_at(payload, &["id"]))?
            .to_string();
        if child_id.is_empty() || child_id == self.root {
            return None;
        }
        let parent_call_id = str_at(payload, &["parentToolCallId"])
            .or_else(|| str_at(payload, &["toolCallId"]))
            .or_else(|| str_at(payload, &["callId"]))
            .map(str::to_string);
        let name = str_at(payload, &["role"])
            .or_else(|| str_at(payload, &["name"]))
            .or_else(|| str_at(payload, &["title"]))
            .map(str::to_string);
        let agent_kind = str_at(payload, &["subagentType"])
            .or_else(|| str_at(payload, &["typeName"]))
            .or_else(|| str_at(payload, &["agentType"]))
            .map(str::to_string);
        let parent = match str_at(payload, &["parentSessionId"]) {
            Some(pid) if !pid.is_empty() && pid != self.root => {
                Subject::Subagent(self.resolve_child_key(pid))
            }
            _ => Subject::Main,
        };

        let mut out = Vec::new();
        let key = self.ensure_child(
            &child_id,
            parent.clone(),
            name.as_deref(),
            agent_kind.as_deref(),
            &mut out,
        );
        if let Some(call_id) = parent_call_id.or_else(|| {
            self.bind_pending_spawn(&child_id, &parent, name.as_deref(), agent_kind.as_deref())
        }) {
            self.alias_call_to_child(&call_id, &child_id, &key, &mut out);
        }
        if let Some(child) = self.children.get_mut(&child_id) {
            child.wire_streaming = true;
        }

        let normalized = kind
            .rsplit('/')
            .next()
            .unwrap_or(kind)
            .to_ascii_lowercase();
        match normalized.as_str() {
            "subagent_spawned" | "subagent_started" | "spawned" | "started" => {
                if let Some(prompt) = str_at(payload, &["prompt"]).or_else(|| str_at(payload, &["task"])) {
                    if let Some(child) = self.children.get_mut(&child_id) {
                        if !child.prompt_emitted && !prompt.trim().is_empty() {
                            child.prompt_emitted = true;
                            out.push(SessionEvent::Activity(ActivityEvent::Content {
                                key: key.clone(),
                                id: Some(format!("{child_id}:prompt")),
                                event: ExecutionEvent::Prompt {
                                    text: prompt.to_string(),
                                },
                            }));
                        }
                    }
                }
                self.set_child_status(&child_id, AgentStatus::Working, &mut out);
            }
            "subagent_message_chunk" | "message_chunk" => {
                if let Some(text) = payload
                    .pointer("/content/text")
                    .or_else(|| payload.get("text"))
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                {
                    out.push(SessionEvent::Activity(ActivityEvent::Content {
                        key,
                        id: None,
                        event: ExecutionEvent::TextDelta {
                            text: text.to_string(),
                        },
                    }));
                }
            }
            "subagent_thought_chunk" | "thought_chunk" => {
                if let Some(text) = payload
                    .pointer("/content/text")
                    .or_else(|| payload.get("text"))
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                {
                    out.push(SessionEvent::Activity(ActivityEvent::Content {
                        key,
                        id: None,
                        event: ExecutionEvent::ThinkingDelta {
                            text: text.to_string(),
                        },
                    }));
                }
            }
            "subagent_progress" | "subagent_updated" | "progress" | "updated" => {
                if let Some(detail) = str_at(payload, &["summary"])
                    .or_else(|| str_at(payload, &["detail"]))
                    .or_else(|| str_at(payload, &["message"]))
                {
                    out.push(SessionEvent::Activity(ActivityEvent::Content {
                        key,
                        id: None,
                        event: ExecutionEvent::Progress {
                            event: ferrite_core::progress::ProgressEvent::Phase {
                                phase: ferrite_core::progress::Phase::Working,
                                detail: detail.to_string(),
                            },
                        },
                    }));
                }
            }
            "subagent_completed" | "subagent_finished" | "completed" | "finished" => {
                if let Some(text) = str_at(payload, &["result"])
                    .or_else(|| str_at(payload, &["summary"]))
                    .or_else(|| str_at(payload, &["output"]))
                {
                    out.push(SessionEvent::Activity(ActivityEvent::Content {
                        key: key.clone(),
                        id: Some(format!("{child_id}:result")),
                        event: ExecutionEvent::Text {
                            text: text.to_string(),
                        },
                    }));
                }
                self.finish_child(&child_id, AgentStatus::Idle, payload, &mut out);
            }
            "subagent_failed" | "failed" => {
                if let Some(error) = str_at(payload, &["error"]).or_else(|| str_at(payload, &["message"])) {
                    out.push(SessionEvent::Activity(ActivityEvent::Content {
                        key: key.clone(),
                        id: Some(format!("{child_id}:error")),
                        event: ExecutionEvent::Text {
                            text: error.to_string(),
                        },
                    }));
                }
                self.finish_child(&child_id, AgentStatus::Failed, payload, &mut out);
            }
            "subagent_cancelled" | "subagent_stopped" | "cancelled" | "stopped" => {
                self.finish_child(&child_id, AgentStatus::Interrupted, payload, &mut out);
            }
            _ => return None,
        }
        Some(out)
    }

    fn finish_child(
        &mut self,
        child_id: &str,
        status: AgentStatus,
        payload: &Value,
        out: &mut Vec<SessionEvent>,
    ) {
        self.set_child_status(child_id, status, out);
        if let Some(child) = self.children.get(child_id) {
            let elapsed_ms = payload
                .get("elapsedMs")
                .or_else(|| payload.get("durationMs"))
                .and_then(Value::as_u64)
                .unwrap_or_else(|| child.started_at.elapsed().as_millis() as u64);
            let completed_at = str_at(payload, &["completedAt"])
                .map(str::to_string)
                .unwrap_or_else(ferrite_core::clock::now_stamp);
            out.push(SessionEvent::Activity(ActivityEvent::CompletionObservation {
                subject: Subject::Subagent(child.key.clone()),
                elapsed_ms,
                completed_at,
                input_tokens: payload.pointer("/usage/inputTokens").and_then(Value::as_u64),
                output_tokens: payload.pointer("/usage/outputTokens").and_then(Value::as_u64),
            }));
        }
    }

    fn set_child_status(
        &mut self,
        child_id: &str,
        state: AgentStatus,
        out: &mut Vec<SessionEvent>,
    ) {
        if let Some(child) = self.children.get_mut(child_id) {
            if child.status != state {
                child.status = state;
                out.push(SessionEvent::Activity(ActivityEvent::Status {
                    key: child.key.clone(),
                    state,
                }));
            }
        }
    }

    fn ensure_child(
        &mut self,
        child_id: &str,
        parent: Subject,
        name: Option<&str>,
        kind: Option<&str>,
        out: &mut Vec<SessionEvent>,
    ) -> AgentKey {
        if let Some(child) = self.children.get_mut(child_id) {
            let mut changed = false;
            if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                if child.info.name.as_deref() != Some(name) {
                    child.info.name = Some(name.to_string());
                    changed = true;
                }
            }
            if let Some(kind) = kind.filter(|k| !k.trim().is_empty()) {
                if child.info.kind.as_deref() != Some(kind) {
                    child.info.kind = Some(kind.to_string());
                    changed = true;
                }
            }
            if changed {
                out.push(SessionEvent::Activity(ActivityEvent::Discovered(
                    child.info.clone(),
                )));
            }
            return child.key.clone();
        }
        let key = self.key_for(child_id);
        let mut info = AgentInfo::new(key.clone());
        info.parent = Some(parent.clone());
        info.name = name.filter(|n| !n.trim().is_empty()).map(str::to_string);
        info.kind = kind.filter(|k| !k.trim().is_empty()).map(str::to_string);
        info.coverage = TranscriptCoverage::Live;
        self.children.insert(
            child_id.to_string(),
            ChildState {
                key: key.clone(),
                info: info.clone(),
                status: AgentStatus::Unknown,
                started_at: Instant::now(),
                wire_streaming: false,
                prompt_emitted: false,
            },
        );
        out.push(SessionEvent::Activity(ActivityEvent::Discovered(info)));
        key
    }

    fn resolve_child_key(&self, id: &str) -> AgentKey {
        if let Some(bound) = self.call_to_child.get(id) {
            return self.key_for(bound);
        }
        self.key_for(id)
    }

    fn alias_call_to_child(
        &mut self,
        call_id: &str,
        child_id: &str,
        canonical: &AgentKey,
        out: &mut Vec<SessionEvent>,
    ) {
        if call_id.is_empty() || call_id == child_id {
            return;
        }
        if self.call_to_child.get(call_id).map(String::as_str) == Some(child_id) {
            return;
        }
        self.call_to_child
            .insert(call_id.to_string(), child_id.to_string());
        if let Some(spawn) = self
            .pending_spawns
            .iter_mut()
            .find(|spawn| spawn.call_id == call_id)
        {
            spawn.bound_to = Some(child_id.to_string());
            if let Some(child) = self.children.get_mut(child_id) {
                child.prompt_emitted |= spawn.prompt.is_some();
            }
        }
        let from = self.key_for(call_id);
        if from != *canonical {
            out.push(SessionEvent::Activity(ActivityEvent::Alias {
                from,
                to: canonical.clone(),
            }));
        }
    }

    fn find_unbound_child(
        &self,
        parent: &Subject,
        role: Option<&str>,
        kind: Option<&str>,
    ) -> Option<String> {
        let is_bound = |id: &str| self.call_to_child.values().any(|bound| bound == id);
        let same_parent = |child: &ChildState| child.info.parent.as_ref() == Some(parent);
        self.children
            .iter()
            .find(|(id, child)| {
                !is_bound(id)
                    && same_parent(child)
                    && role.is_some()
                    && child.info.name.as_deref() == role
                    && (kind.is_none() || child.info.kind.as_deref() == kind)
            })
            .or_else(|| {
                self.children.iter().find(|(id, child)| {
                    !is_bound(id)
                        && same_parent(child)
                        && role.is_some()
                        && child.info.name.as_deref() == role
                })
            })
            .map(|(id, _)| id.clone())
    }

    fn bind_pending_spawn(
        &mut self,
        child_id: &str,
        parent: &Subject,
        role: Option<&str>,
        kind: Option<&str>,
    ) -> Option<String> {
        if let Some(existing) = self
            .pending_spawns
            .iter()
            .find(|spawn| spawn.bound_to.as_deref() == Some(child_id))
        {
            return Some(existing.call_id.clone());
        }
        let match_index = self
            .pending_spawns
            .iter()
            .position(|spawn| {
                spawn.bound_to.is_none()
                    && spawn.parent == *parent
                    && role.is_some()
                    && spawn.role.as_deref() == role
                    && (kind.is_none() || spawn.kind.as_deref() == kind)
            })
            .or_else(|| {
                self.pending_spawns.iter().position(|spawn| {
                    spawn.bound_to.is_none()
                        && spawn.parent == *parent
                        && role.is_some()
                        && spawn.role.as_deref() == role
                })
            })
            .or_else(|| {
                self.pending_spawns
                    .iter()
                    .position(|spawn| spawn.bound_to.is_none() && spawn.parent == *parent)
            })?;
        self.pending_spawns[match_index].bound_to = Some(child_id.to_string());
        Some(self.pending_spawns[match_index].call_id.clone())
    }

    fn child_scope(&self, params: &Value, upd: &Value) -> Option<String> {
        if let Some(sub) = str_at(upd, &["subagentId"])
            .or_else(|| str_at(upd, &["_meta", "subagentId"]))
            .or_else(|| str_at(params, &["subagentId"]))
            .or_else(|| str_at(params, &["_meta", "subagentId"]))
            .filter(|id| !id.is_empty() && *id != self.root)
        {
            return Some(sub.to_string());
        }
        if let Some(session_id) = str_at(params, &["sessionId"])
            .filter(|id| !id.is_empty() && !self.root.is_empty() && *id != self.root)
        {
            return Some(session_id.to_string());
        }
        explicit_parent_call_id(params, upd)
    }
}

struct SpawnMeta {
    role: Option<String>,
    description: Option<String>,
    kind: Option<String>,
    prompt: Option<String>,
}

fn extract_spawn_meta(upd: &Value, raw_name: &str) -> SpawnMeta {
    let input = upd
        .get("rawInput")
        .or_else(|| upd.get("args"))
        .unwrap_or(&Value::Null);
    let pick = |keys: &[&str]| {
        keys.iter().find_map(|key| {
            input
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
    };
    let title = upd
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != raw_name && *t != format!("Run {raw_name}"))
        .map(str::to_string);
    let role = pick(&["Role", "role", "title", "name"]).or(title);
    let kind = pick(&["TypeName", "typeName", "subagent_type", "agentType"]);
    let description = pick(&["description", "Description"]).or_else(|| role.clone());
    let prompt = pick(&["Prompt", "prompt", "task"]);
    SpawnMeta {
        role,
        description,
        kind,
        prompt,
    }
}

fn raw_tool_name(call: &Value) -> Option<&str> {
    call.get("toolName")
        .or_else(|| call.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
}

fn explicit_parent_call_id(params: &Value, upd: &Value) -> Option<String> {
    str_at(upd, &["parentToolCallId"])
        .or_else(|| str_at(upd, &["_meta", "parentToolCallId"]))
        .or_else(|| str_at(params, &["parentToolCallId"]))
        .or_else(|| str_at(params, &["_meta", "parentToolCallId"]))
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn str_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = value;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

fn extract_output_text(upd: &Value) -> String {
    if let Some(raw) = upd.get("rawOutput") {
        match raw {
            Value::String(s) if !s.trim().is_empty() => return s.clone(),
            Value::Object(map) if !map.is_empty() => {
                if let Some(text) = map
                    .get("result")
                    .or_else(|| map.get("output"))
                    .or_else(|| map.get("summary"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    return text.to_string();
                }
            }
            _ => {}
        }
    }
    upd.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.pointer("/content/text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn session_event_to_execution(event: SessionEvent) -> Option<ExecutionEvent> {
    match event {
        SessionEvent::TextDelta { text } => Some(ExecutionEvent::TextDelta { text }),
        SessionEvent::ThinkingDelta { text } => Some(ExecutionEvent::ThinkingDelta { text }),
        SessionEvent::ToolStarted { id, name, input } => {
            Some(ExecutionEvent::ToolStarted { id, name, input })
        }
        SessionEvent::ToolOutputDelta { id, text } => {
            Some(ExecutionEvent::ToolOutputDelta { id, text })
        }
        SessionEvent::ToolCompleted {
            id,
            output,
            is_error,
            result,
        } => Some(ExecutionEvent::ToolCompleted {
            id,
            output,
            is_error,
            result,
        }),
        SessionEvent::FileChanges { id, edits } => Some(ExecutionEvent::FileChanges { id, edits }),
        SessionEvent::Progress { event } => Some(ExecutionEvent::Progress { event }),
        SessionEvent::ContextUsage {
            total_tokens,
            context_window,
        } => Some(ExecutionEvent::ContextUsage {
            total_tokens,
            context_window,
        }),
        SessionEvent::TokenUsage {
            total_tokens,
            input_tokens,
            cached_input_tokens,
            output_tokens,
            reasoning_output_tokens,
            context_window,
        } => Some(ExecutionEvent::TokenUsage {
            total_tokens,
            input_tokens,
            cached_input_tokens,
            output_tokens,
            reasoning_output_tokens,
            context_window,
        }),
        SessionEvent::TurnEnded { outcome, cost_usd } => {
            Some(ExecutionEvent::TurnEnded { outcome, cost_usd })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::activity::{Activity, ActivityInput};
    use serde_json::json;

    #[test]
    fn grok_wire_subagent_frames_populate_activity_and_lineage() {
        let mut router = Router::new(Provider::Grok, false);
        router.identify_root("root-sess");

        let mut activity = Activity::default();
        let at = Instant::now();
        activity.apply(ActivityInput::Connect { generation: 1 });

        let apply_all = |activity: &mut Activity, events: Vec<SessionEvent>| {
            for event in events {
                match event {
                    SessionEvent::Activity(ev) => {
                        activity.apply(ActivityInput::Observe {
                            generation: 1,
                            event: ev,
                            at,
                        });
                    }
                    other => {
                        activity.apply(ActivityInput::Main {
                            input: ferrite_core::transcript::Input::Event(other),
                            at,
                        });
                    }
                }
            }
        };

        apply_all(
            &mut activity,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "root-sess",
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "tc-1",
                        "kind": "other",
                        "toolName": "spawn_subagent",
                        "title": "Run spawn_subagent",
                        "status": "in_progress",
                        "rawInput": {
                            "role": "Code Reviewer",
                            "typeName": "review",
                            "prompt": "Check lib.rs for bugs"
                        }
                    }
                }
            })),
        );

        apply_all(
            &mut activity,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "_x.ai/session/update",
                "params": {
                    "sessionUpdate": "subagent_spawned",
                    "subagentId": "child-99",
                    "parentToolCallId": "tc-1",
                    "role": "Code Reviewer",
                    "typeName": "review"
                }
            })),
        );

        apply_all(
            &mut activity,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "child-99",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "No bugs found." }
                    }
                }
            })),
        );

        let perm = router.observe_permission(
            "p1",
            &json!({
                "sessionId": "child-99",
                "toolCall": { "toolCallId": "c-bash", "kind": "execute", "title": "cargo check" },
                "options": [{ "optionId": "allow", "kind": "allow_once", "name": "Allow" }]
            }),
        );
        apply_all(&mut activity, vec![perm]);
        let pending = activity.view().pending_decisions();
        assert_eq!(pending.len(), 1);
        assert!(matches!(pending[0].subject, Some(Subject::Subagent(_))));

        apply_all(
            &mut activity,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "_x.ai/session/update",
                "params": {
                    "sessionUpdate": "subagent_completed",
                    "subagentId": "child-99",
                    "elapsedMs": 1250
                }
            })),
        );

        let view = activity.view();
        let children = view.children();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].info().name.as_deref(), Some("Code Reviewer"));
        assert_eq!(children[0].status(), AgentStatus::Idle);
        assert_eq!(children[0].ran().map(|r| r.took.as_millis()), Some(1250));
        let mapped: Vec<_> = view.invocations().map(|(id, _)| id).collect();
        assert!(mapped.contains(&"tc-1".to_string()), "mapped={mapped:?}");
        assert!(mapped.contains(&"child-99".to_string()), "mapped={mapped:?}");
        let main_text = format!("{:?}", view.main().transcript().blocks());
        assert!(!main_text.contains("No bugs found."));
        let child_text = format!("{:?}", children[0].transcript().blocks());
        assert!(child_text.contains("No bugs found."));
    }

    #[test]
    fn synchronous_acp_spawn_settles_on_tool_completion_when_no_watcher() {
        let mut router = Router::new(Provider::Grok, false);
        router.identify_root("root-1");
        let start = router.observe_notification(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "root-1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-sync",
                    "kind": "other",
                    "toolName": "Agent",
                    "rawInput": { "description": "Explore crate", "prompt": "Find main" }
                }
            }
        }));
        assert!(start.iter().any(|e| matches!(e, SessionEvent::ToolStarted { name, .. } if name == "Agent")));
        assert!(start.iter().any(|e| matches!(
            e,
            SessionEvent::Activity(ActivityEvent::Status { state: AgentStatus::Working, .. })
        )));

        let end = router.observe_notification(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "root-1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-sync",
                    "status": "completed",
                    "rawOutput": "Found main.rs"
                }
            }
        }));
        assert!(end.iter().any(|e| matches!(
            e,
            SessionEvent::Activity(ActivityEvent::Status { state: AgentStatus::Idle, .. })
        )));
        assert!(end.iter().any(|e| matches!(
            e,
            SessionEvent::Activity(ActivityEvent::Content {
                event: ExecutionEvent::Text { text },
                ..
            }) if text == "Found main.rs"
        )));
    }
}

//! Antigravity (`agy acp`) subagent observation from its on-disk brain tree.
//!
//! `agy acp` 1.5.25 emits only the parent's `invoke_subagent` tool call over
//! stdout and never forwards child `session/update` frames. Instead it writes
//! each child's descriptor to `<brain>/<parent>/.system_generated/subagents/<child>.json`
//! and streams the child's steps to `<brain>/<child>/.system_generated/logs/transcript.jsonl`.
//! This module parses those files incrementally and feeds [`ExternalEvent`]s
//! into [`crate::providers::acp::activity::Router`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, FixedOffset};
use ferrite_core::activity::{AgentStatus, ExecutionEvent, TranscriptCoverage};
use ferrite_core::ToolResult;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::providers::acp::activity::ExternalEvent;
use crate::providers::acp::{update, AcpConfig};

const FAST_POLL: Duration = Duration::from_millis(150);
const IDLE_POLL: Duration = Duration::from_millis(500);

pub(crate) fn resolve_brain_dir(config: &AcpConfig) -> Option<PathBuf> {
    let flag_value = |flag: &str| -> Option<String> {
        let prefix = format!("{flag}=");
        let mut iter = config.args.iter();
        while let Some(arg) = iter.next() {
            if arg == flag {
                return iter.next().cloned();
            }
            if let Some(rest) = arg.strip_prefix(&prefix) {
                return Some(rest.to_string());
            }
        }
        None
    };
    let env_value = |name: &str| -> Option<PathBuf> {
        config
            .env
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| PathBuf::from(v))
            .or_else(|| std::env::var_os(name).map(PathBuf::from))
            .filter(|p| !p.as_os_str().is_empty())
    };

    let gemini_dir = flag_value("--gemini-dir")
        .map(PathBuf::from)
        .or_else(|| env_value("GEMINI_HOME"))
        .or_else(|| {
            env_value("HOME")
                .or_else(|| env_value("USERPROFILE"))
                .map(|home| home.join(".gemini"))
        })?;
    let app_data_dir = flag_value("--app-data-dir")
        .or_else(|| {
            env_value("ANTIGRAVITY_APP_DATA_DIR")
                .and_then(|p| p.to_str().map(str::to_string))
        })
        .unwrap_or_else(|| "antigravity-cli".to_string());

    Some(gemini_dir.join(app_data_dir).join("brain"))
}

pub(crate) struct WatcherHandle {
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<bool>, Condvar)>,
    /// The scanning thread, which answers its scanner once stopped.
    thread: Option<JoinHandle<BrainScanner>>,
}

impl WatcherHandle {
    pub(crate) fn wake(&self) {
        let (lock, cvar) = &*self.wake;
        if let Ok(mut woken) = lock.lock() {
            *woken = true;
            cvar.notify_one();
        }
    }

    /// Stop scanning, between polls, and answer the scanner as it stands:
    /// what a hand-off carries, to scan on from (`spawn_watcher`). `None`
    /// when the thread panicked.
    pub(crate) fn park(mut self) -> Option<BrainScanner> {
        self.stop.store(true, Ordering::Release);
        self.wake();
        self.thread.take()?.join().ok()
    }
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake();
    }
}

/// Scan with `scanner` on a thread of its own, fresh or as a freeze parked
/// it, until the handle stops it.
pub(crate) fn spawn_watcher(
    mut scanner: BrainScanner,
    on_events: impl Fn(Vec<ExternalEvent>) + Send + 'static,
) -> Option<WatcherHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new((Mutex::new(false), Condvar::new()));
    let thread_stop = Arc::clone(&stop);
    let thread_wake = Arc::clone(&wake);

    let thread = thread::Builder::new()
        .name("ferrite-agy-subagents".into())
        .spawn(move || {
            let mut first = true;
            while !thread_stop.load(Ordering::Acquire) {
                let events = scanner.poll();
                if !events.is_empty() {
                    on_events(events);
                }
                if first {
                    first = false;
                    scanner.mark_live();
                }
                let wait = if scanner.has_active_children() {
                    FAST_POLL
                } else {
                    IDLE_POLL
                };
                let (lock, cvar) = &*thread_wake;
                if let Ok(mut woken) = lock.lock() {
                    if !*woken && !thread_stop.load(Ordering::Acquire) {
                        let _ = cvar.wait_timeout(woken, wait);
                    } else {
                        *woken = false;
                    }
                }
            }
            scanner
        })
        .ok()?;

    Some(WatcherHandle {
        stop,
        wake,
        thread: Some(thread),
    })
}

#[derive(Debug, Default)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        ferrite_core::disk::pump::waits();
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    fn matches(&self, other: &Self) -> bool {
        self.len == other.len && self.modified == other.modified
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct StepTracker {
    thinking_emitted: String,
    content_emitted: String,
    tools_emitted: usize,
    usage_emitted: bool,
    generic_completed: bool,
    prompt_emitted: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct NestedSpawn {
    call_id: String,
    role: Option<String>,
    kind: Option<String>,
    bound_to: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct TranscriptState {
    settled_offset: u64,
    /// The file as last read, so an unchanged one is not read again. Not
    /// carried by a hand-off: the next poll reads on from `settled_offset`,
    /// and what it reads again was emitted once already (`steps`).
    #[serde(skip)]
    stamp: Option<FileStamp>,
    steps: HashMap<u64, StepTracker>,
    open_tools: VecDeque<String>,
    nested_spawns: Vec<NestedSpawn>,
    last_step_index: Option<u64>,
    last_step_idle_ready: bool,
    first_created_at: Option<DateTime<FixedOffset>>,
    last_created_at: Option<DateTime<FixedOffset>>,
    total_input_tokens: u64,
    total_output_tokens: u64,
    child_idle_reported_at: HashMap<String, Option<DateTime<FixedOffset>>>,
}

#[derive(Serialize, Deserialize)]
struct ChildMeta {
    parent_id: String,
    role: Option<String>,
    type_name: Option<String>,
    raw_state: String,
    status: AgentStatus,
    completed_emitted: bool,
    transcript: TranscriptState,
}

/// What the watcher has read of the brain tree: a hand-off carries it, so
/// a thawed Session's watcher reads on where this one stopped.
#[derive(Serialize, Deserialize)]
pub(crate) struct BrainScanner {
    brain_dir: PathBuf,
    root_id: String,
    history_mode: bool,
    root_transcript: TranscriptState,
    children: HashMap<String, ChildMeta>,
    child_order: Vec<String>,
}

impl BrainScanner {
    pub(crate) fn new(brain_dir: PathBuf, root_id: String, initial_history: bool) -> Self {
        Self {
            brain_dir,
            root_id,
            history_mode: initial_history,
            root_transcript: TranscriptState::default(),
            children: HashMap::new(),
            child_order: Vec::new(),
        }
    }

    pub(crate) fn mark_live(&mut self) {
        self.history_mode = false;
    }

    pub(crate) fn has_active_children(&self) -> bool {
        self.children.values().any(|child| {
            matches!(
                child.status,
                AgentStatus::Pending | AgentStatus::Working | AgentStatus::Waiting
            )
        })
    }

    pub(crate) fn poll(&mut self) -> Vec<ExternalEvent> {
        let mut events = Vec::new();
        self.scan_parent_transcript(&self.root_id.clone());
        self.discover_recursive(&self.root_id.clone(), &mut HashSet::new(), &mut events);

        let ids = self.child_order.clone();
        for id in ids {
            self.poll_child(&id, &mut events);
        }
        events
    }

    fn discover_recursive(
        &mut self,
        parent_id: &str,
        visited: &mut HashSet<String>,
        events: &mut Vec<ExternalEvent>,
    ) {
        ferrite_core::disk::pump::waits();
        if !visited.insert(parent_id.to_string()) {
            return;
        }
        let dir = self
            .brain_dir
            .join(parent_id)
            .join(".system_generated")
            .join("subagents");
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };

        let mut descriptors = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let Some(child_id) = value
                .get("conversationId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            let spawn_step = value
                .get("spawnStepIndex")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX);
            let role = value
                .pointer("/subagentDescriptor/role")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let type_name = value
                .pointer("/subagentDescriptor/typeName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let raw_state = value
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("SUBAGENT_STATE_ALIVE")
                .to_string();
            descriptors.push((spawn_step, child_id, role, type_name, raw_state));
        }

        descriptors.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        for (_, child_id, role, type_name, raw_state) in descriptors {
            let is_new = !self.children.contains_key(&child_id);
            if is_new {
                let invocation_id = if parent_id != self.root_id {
                    self.bind_nested_invocation(
                        parent_id,
                        &child_id,
                        role.as_deref(),
                        type_name.as_deref(),
                    )
                } else {
                    None
                };
                self.children.insert(
                    child_id.clone(),
                    ChildMeta {
                        parent_id: parent_id.to_string(),
                        role: role.clone(),
                        type_name: type_name.clone(),
                        raw_state: raw_state.clone(),
                        status: AgentStatus::Unknown,
                        completed_emitted: false,
                        transcript: TranscriptState::default(),
                    },
                );
                self.child_order.push(child_id.clone());
                events.push(ExternalEvent::Discovered {
                    id: child_id.clone(),
                    parent_id: (parent_id != self.root_id).then(|| parent_id.to_string()),
                    invocation_id,
                    name: role,
                    description: None,
                    kind: type_name,
                    coverage: TranscriptCoverage::Live,
                });
            } else if let Some(child) = self.children.get_mut(&child_id) {
                child.raw_state = raw_state;
                if child.role.is_none() && role.is_some() {
                    child.role = role;
                }
                if child.type_name.is_none() && type_name.is_some() {
                    child.type_name = type_name;
                }
            }
            self.discover_recursive(&child_id, visited, events);
        }
    }

    fn bind_nested_invocation(
        &mut self,
        parent_id: &str,
        child_id: &str,
        role: Option<&str>,
        kind: Option<&str>,
    ) -> Option<String> {
        let parent = self.children.get_mut(parent_id)?;
        let idx = parent
            .transcript
            .nested_spawns
            .iter()
            .position(|spawn| {
                spawn.bound_to.is_none()
                    && role.is_some()
                    && spawn.role.as_deref() == role
                    && (kind.is_none() || spawn.kind.as_deref() == kind)
            })
            .or_else(|| {
                parent
                    .transcript
                    .nested_spawns
                    .iter()
                    .position(|spawn| spawn.bound_to.is_none())
            })?;
        parent.transcript.nested_spawns[idx].bound_to = Some(child_id.to_string());
        Some(parent.transcript.nested_spawns[idx].call_id.clone())
    }

    fn transcript_path(&self, conversation_id: &str) -> PathBuf {
        self.brain_dir
            .join(conversation_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl")
    }

    fn scan_parent_transcript(&mut self, conversation_id: &str) {
        let path = self.transcript_path(conversation_id);
        let Some(stamp) = FileStamp::of(&path) else {
            return;
        };
        if self
            .root_transcript
            .stamp
            .as_ref()
            .is_some_and(|prev| prev.matches(&stamp))
        {
            return;
        }
        if stamp.len < self.root_transcript.settled_offset {
            self.root_transcript.settled_offset = 0;
        }
        let Ok(lines) = read_lines_from(&path, &mut self.root_transcript.settled_offset) else {
            return;
        };
        self.root_transcript.stamp = Some(stamp);
        for value in lines {
            record_parent_idle_signals(&value, &mut self.root_transcript.child_idle_reported_at);
        }
    }

    fn poll_child(&mut self, child_id: &str, events: &mut Vec<ExternalEvent>) {
        let path = self.transcript_path(child_id);
        let history = self.history_mode;
        let (parent_id, raw_state, prev_status) = {
            let Some(child) = self.children.get(child_id) else {
                return;
            };
            (
                child.parent_id.clone(),
                child.raw_state.clone(),
                child.status,
            )
        };

        if let Some(stamp) = FileStamp::of(&path) {
            let needs_read = self
                .children
                .get(child_id)
                .and_then(|c| c.transcript.stamp.as_ref())
                .is_none_or(|prev| !prev.matches(&stamp));
            if needs_read {
                let mut offset = self.children[child_id].transcript.settled_offset;
                if stamp.len < offset {
                    offset = 0;
                }
                if let Ok(lines) = read_lines_from(&path, &mut offset) {
                    let child = self.children.get_mut(child_id).expect("checked");
                    child.transcript.settled_offset = offset;
                    child.transcript.stamp = Some(stamp);
                    for value in lines {
                        record_parent_idle_signals(&value, &mut child.transcript.child_idle_reported_at);
                        process_child_step(
                            child_id,
                            &value,
                            &mut child.transcript,
                            history,
                            events,
                        );
                    }
                }
            }
        }

        let parent_reported_idle = if parent_id == self.root_id {
            self.root_transcript.child_idle_reported_at.get(child_id).cloned()
        } else {
            self.children
                .get(&parent_id)
                .and_then(|p| p.transcript.child_idle_reported_at.get(child_id).cloned())
        };

        let child = self.children.get_mut(child_id).expect("checked");
        let next_status = derive_status(&raw_state, &child.transcript, parent_reported_idle.as_ref());
        if next_status != prev_status {
            child.status = next_status;
            if matches!(next_status, AgentStatus::Working | AgentStatus::Pending) {
                child.completed_emitted = false;
            }
            events.push(ExternalEvent::Status {
                id: child_id.to_string(),
                state: next_status,
            });
            let terminal = matches!(
                next_status,
                AgentStatus::Idle | AgentStatus::Interrupted | AgentStatus::Failed
            );
            if terminal && !history && !child.completed_emitted {
                child.completed_emitted = true;
                let end_ts = parent_reported_idle
                    .flatten()
                    .or(child.transcript.last_created_at);
                let elapsed_ms = match (child.transcript.first_created_at, end_ts) {
                    (Some(start), Some(end)) => {
                        (end.timestamp_millis() - start.timestamp_millis()).max(0) as u64
                    }
                    _ => 0,
                };
                let completed_at = end_ts
                    .map(|ts| ts.to_rfc3339())
                    .unwrap_or_else(ferrite_core::clock::now_stamp);
                events.push(ExternalEvent::Completed {
                    id: child_id.to_string(),
                    elapsed_ms,
                    completed_at,
                    input_tokens: (child.transcript.total_input_tokens > 0)
                        .then_some(child.transcript.total_input_tokens),
                    output_tokens: (child.transcript.total_output_tokens > 0)
                        .then_some(child.transcript.total_output_tokens),
                });
            }
        }
    }
}

/// `agy` rewrites trailing `"RUNNING"` lines in place until `"DONE"`, so
/// `*settled_offset` only advances past leading `"DONE"` lines.
fn read_lines_from(path: &Path, settled_offset: &mut u64) -> std::io::Result<Vec<Value>> {
    ferrite_core::disk::pump::waits();
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(*settled_offset))?;
    let mut reader = BufReader::new(file);
    let mut values = Vec::new();
    let mut pos = *settled_offset;
    let mut can_advance = true;
    let mut buf = String::new();
    loop {
        buf.clear();
        let bytes = reader.read_line(&mut buf)?;
        if bytes == 0 {
            break;
        }
        if !buf.ends_with('\n') {
            // Partial trailing line still being written.
            break;
        }
        let next_pos = pos + bytes as u64;
        if let Ok(value) = serde_json::from_str::<Value>(buf.trim()) {
            let done = value.get("status").and_then(Value::as_str) == Some("DONE");
            values.push(value);
            if can_advance && done {
                *settled_offset = next_pos;
            } else {
                can_advance = false;
            }
        } else {
            can_advance = false;
        }
        pos = next_pos;
    }
    Ok(values)
}

fn record_parent_idle_signals(
    value: &Value,
    reported_idle: &mut HashMap<String, Option<DateTime<FixedOffset>>>,
) {
    if value.get("type").and_then(Value::as_str) != Some("SYSTEM_MESSAGE") {
        return;
    }
    let Some(content) = value.get("content").and_then(Value::as_str) else {
        return;
    };
    let ts = parse_timestamp(value);
    for line in content.lines() {
        if let Some(rest) = line.split("Subagent ").nth(1) {
            if let Some(child_id) = rest.strip_suffix(" has gone idle.").or_else(|| {
                rest.split_once(" has gone idle.")
                    .map(|(id, _)| id)
            }) {
                let id = child_id.trim();
                if !id.is_empty() {
                    reported_idle.insert(id.to_string(), ts);
                }
            }
        }
    }
}

fn process_child_step(
    child_id: &str,
    value: &Value,
    state: &mut TranscriptState,
    history: bool,
    events: &mut Vec<ExternalEvent>,
) {
    let Some(step_index) = value.get("step_index").and_then(Value::as_u64) else {
        return;
    };
    let step_type = value.get("type").and_then(Value::as_str).unwrap_or("");
    let status = value.get("status").and_then(Value::as_str).unwrap_or("");
    let done = status == "DONE";

    if let Some(ts) = parse_timestamp(value) {
        if state.first_created_at.is_none() {
            state.first_created_at = Some(ts);
        }
        state.last_created_at = Some(ts);
    }

    let is_latest = state
        .last_step_index
        .is_none_or(|prev| step_index >= prev);
    if is_latest {
        state.last_step_index = Some(step_index);
    }

    match step_type {
        "SYSTEM_MESSAGE" | "USER_INPUT" => {
            if is_latest {
                state.last_step_idle_ready = false;
            }
            let tracker = state.steps.entry(step_index).or_default();
            if !tracker.prompt_emitted {
                if let Some(raw) = value.get("content").and_then(Value::as_str) {
                    let prompt = extract_prompt_text(raw);
                    if !prompt.is_empty() {
                        tracker.prompt_emitted = true;
                        events.push(ExternalEvent::Content {
                            id: child_id.to_string(),
                            content_id: Some(format!("{child_id}:step:{step_index}:prompt")),
                            event: ExecutionEvent::Prompt { text: prompt },
                            history,
                        });
                    }
                }
            }
        }
        "PLANNER_RESPONSE" => {
            let tool_calls = value
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if is_latest {
                state.last_step_idle_ready = done && tool_calls.is_empty();
            }

            if let Some(thinking) = value
                .get("thinking")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                let tracker = state.steps.entry(step_index).or_default();
                if tracker.thinking_emitted != thinking {
                    tracker.thinking_emitted = thinking.to_string();
                    events.push(ExternalEvent::Content {
                        id: child_id.to_string(),
                        content_id: Some(format!("{child_id}:step:{step_index}:thinking")),
                        event: ExecutionEvent::ThinkingSnapshot {
                            text: thinking.to_string(),
                        },
                        history,
                    });
                }
            }

            if let Some(content) = value
                .get("content")
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
            {
                let tracker = state.steps.entry(step_index).or_default();
                if tracker.content_emitted != content {
                    tracker.content_emitted = content.to_string();
                    events.push(ExternalEvent::Content {
                        id: child_id.to_string(),
                        content_id: Some(format!("{child_id}:step:{step_index}:text")),
                        event: ExecutionEvent::TextSnapshot {
                            text: content.to_string(),
                        },
                        history,
                    });
                }
            }

            let already_emitted = state
                .steps
                .entry(step_index)
                .or_default()
                .tools_emitted;
            for (idx, tc) in tool_calls.iter().enumerate().skip(already_emitted) {
                let raw_name = tc
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let raw_args = unwrap_agy_args(tc.get("args").unwrap_or(&Value::Null));
                let (name, input) = update::normalize_tool_call(raw_name, &raw_args);
                let tc_id = format!("{child_id}:step:{step_index}:tc:{idx}");
                if update::is_subagent_spawn_tool(raw_name) {
                    let role = raw_args
                        .get("Role")
                        .or_else(|| raw_args.get("role"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let kind = raw_args
                        .get("TypeName")
                        .or_else(|| raw_args.get("typeName"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    state.nested_spawns.push(NestedSpawn {
                        call_id: tc_id.clone(),
                        role,
                        kind,
                        bound_to: None,
                    });
                }
                state.open_tools.push_back(tc_id.clone());
                events.push(ExternalEvent::Content {
                    id: child_id.to_string(),
                    content_id: Some(tc_id.clone()),
                    event: ExecutionEvent::ToolStarted {
                        id: tc_id,
                        name,
                        input,
                    },
                    history,
                });
            }
            state.steps.entry(step_index).or_default().tools_emitted = tool_calls.len();

            if done {
                let tracker = state.steps.entry(step_index).or_default();
                if !tracker.usage_emitted {
                    let input_tokens = value.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read = value
                        .get("cache_read_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let output_tokens =
                        value.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    if input_tokens > 0 || output_tokens > 0 || cache_read > 0 {
                        tracker.usage_emitted = true;
                        state.total_input_tokens =
                            state.total_input_tokens.saturating_add(input_tokens);
                        state.total_output_tokens =
                            state.total_output_tokens.saturating_add(output_tokens);
                        events.push(ExternalEvent::Content {
                            id: child_id.to_string(),
                            content_id: Some(format!("{child_id}:step:{step_index}:usage")),
                            event: ExecutionEvent::TokenUsage {
                                total_tokens: input_tokens
                                    .saturating_add(cache_read)
                                    .saturating_add(output_tokens),
                                input_tokens,
                                cached_input_tokens: cache_read,
                                output_tokens,
                                reasoning_output_tokens: 0,
                                context_window: None,
                            },
                            history,
                        });
                    }
                }
            }
        }
        "GENERIC" => {
            if is_latest {
                state.last_step_idle_ready = false;
            }
            if done {
                let already = state
                    .steps
                    .entry(step_index)
                    .or_default()
                    .generic_completed;
                if !already {
                    state.steps.entry(step_index).or_default().generic_completed = true;
                    if let Some(tc_id) = state.open_tools.pop_front() {
                        let raw = value
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let output = strip_step_timestamps(raw);
                        let is_error = output.starts_with("Error:")
                            || output.starts_with("Encountered error");
                        events.push(ExternalEvent::Content {
                            id: child_id.to_string(),
                            content_id: Some(format!("{tc_id}:done")),
                            event: ExecutionEvent::ToolCompleted {
                                id: tc_id,
                                output,
                                is_error,
                                result: ToolResult::Opaque,
                            },
                            history,
                        });
                    }
                }
            }
        }
        _ => {}
    }
}

fn derive_status(
    raw_state: &str,
    transcript: &TranscriptState,
    parent_reported_idle: Option<&Option<DateTime<FixedOffset>>>,
) -> AgentStatus {
    let upper = raw_state.to_ascii_uppercase();
    if upper.contains("KILLED") || upper.contains("CANCEL") || upper.contains("STOPPED") {
        return AgentStatus::Interrupted;
    }
    if upper.contains("FAILED") || upper.contains("ERROR") {
        return AgentStatus::Failed;
    }
    if transcript.last_step_idle_ready {
        return AgentStatus::Idle;
    }
    if let Some(idle_ts) = parent_reported_idle {
        let newer_child_activity = match (idle_ts, transcript.last_created_at) {
            (Some(idle), Some(last)) => last > *idle,
            _ => false,
        };
        if !newer_child_activity {
            return AgentStatus::Idle;
        }
    }
    AgentStatus::Working
}

fn parse_timestamp(value: &Value) -> Option<DateTime<FixedOffset>> {
    value
        .get("created_at")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
}

/// `agy`'s `transcript.jsonl` encodes each tool-call argument value as a JSON
/// string (`"\"hello.txt\""`). Unwrap those inner JSON values cleanly.
fn unwrap_agy_args(args: &Value) -> Value {
    let Some(map) = args.as_object() else {
        return args.clone();
    };
    let mut out = Map::new();
    for (k, v) in map {
        let unwrapped = match v {
            Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| v.clone()),
            other => other.clone(),
        };
        out.insert(k.clone(), unwrapped);
    }
    Value::Object(out)
}

fn extract_prompt_text(raw: &str) -> String {
    if let Some((_, after)) = raw.split_once(" content=") {
        let body = after
            .split_once("\n</SYSTEM_MESSAGE>")
            .map_or(after, |(b, _)| b);
        return body.trim().to_string();
    }
    if let Some((_, after)) = raw.split_once("<USER_REQUEST>") {
        let body = after
            .split_once("</USER_REQUEST>")
            .map_or(after, |(b, _)| b);
        return body.trim().to_string();
    }
    raw.trim().to_string()
}

fn strip_step_timestamps(raw: &str) -> String {
    let mut lines = raw.lines().peekable();
    while let Some(line) = lines.peek() {
        if line.starts_with("Created At:") || line.starts_with("Completed At:") {
            lines.next();
        } else {
            break;
        }
    }
    lines.collect::<Vec<_>>().join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::acp::activity::Router;
    use ferrite_core::activity::{Activity, ActivityEvent, ActivityInput, Subject};
    use ferrite_core::provider::Provider;
    use ferrite_core::SessionEvent;
    use serde_json::json;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("ferrite-agy-sub-{}-{tag}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn unwrap_agy_args_decodes_double_encoded_strings() {
        let raw = json!({
            "Path": "\"C:\\\\repo\\\\hello.txt\"",
            "StartLine": "1",
            "Role": "\"File Reader\""
        });
        let unwrapped = unwrap_agy_args(&raw);
        assert_eq!(unwrapped["Path"], "C:\\repo\\hello.txt");
        assert_eq!(unwrapped["StartLine"], 1);
        assert_eq!(unwrapped["Role"], "File Reader");
    }

    #[test]
    fn scanner_reads_real_agy_subagent_tree_and_links_invocation() {
        let temp = TempDir::new("real");
        let brain = temp.path();
        let root = "dacaf294-bd60-45f4-9e16-b3dcabe67b43";
        let child = "55cb13b4-8a35-405b-b2bc-59972eaf752f";

        write_file(
            &brain.join(root).join(".system_generated/subagents").join(format!("{child}.json")),
            r#"{"conversationId":"55cb13b4-8a35-405b-b2bc-59972eaf752f","subagentDescriptor":{"typeName":"research","role":"File Reader"},"state":"SUBAGENT_STATE_ALIVE","spawnStepIndex":2,"workspaceUris":["file:///C:/repo"]}"#,
        );
        write_file(
            &brain.join(child).join(".system_generated/logs/transcript.jsonl"),
            concat!(
                r#"{"step_index":0,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-06T03:00:19Z","content":"<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-06T03:00:19Z sender=dacaf294-bd60-45f4-9e16-b3dcabe67b43 priority=MESSAGE_PRIORITY_HIGH content=Read hello.txt\n</SYSTEM_MESSAGE>"}"#, "\n",
                r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-06T03:00:19Z","input_tokens":6284,"cache_read_tokens":0,"output_tokens":45,"thinking":"Checking hello.txt","tool_calls":[{"name":"read_file","args":{"Path":"\"C:\\\\repo\\\\hello.txt\""}}]}"#, "\n",
                r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-06T03:00:19Z","content":"Created At: 2026-12-06T13:30:19+10:30\nCompleted At: 2026-12-06T13:30:19+10:30\n1: hello from ferrite probe"}"#, "\n",
                r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-06T03:00:22Z","input_tokens":2423,"cache_read_tokens":4045,"output_tokens":19,"content":"Found hello from ferrite probe."}"#, "\n"
            ),
        );

        let mut router = Router::new(Provider::Gemini, true);
        router.identify_root(root);

        let mut activity = Activity::default();
        let at = std::time::Instant::now();
        activity.apply(ActivityInput::Connect { generation: 1 });

        let apply = |activity: &mut Activity, events: Vec<SessionEvent>| {
            for ev in events {
                match ev {
                    SessionEvent::Activity(ae) => {
                        activity.apply(ActivityInput::Observe {
                            generation: 1,
                            event: ae,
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

        apply(
            &mut activity,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": root,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": "call_5389",
                        "name": "invoke_subagent",
                        "kind": "other",
                        "title": "Run invoke_subagent",
                        "status": "in_progress",
                        "rawInput": {
                            "Model": "flash_lite",
                            "Prompt": "Read hello.txt",
                            "Role": "File Reader",
                            "TypeName": "research"
                        }
                    }
                }
            })),
        );
        apply(
            &mut activity,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": root,
                    "update": {
                        "sessionUpdate": "tool_call_update",
                        "toolCallId": "call_5389",
                        "name": "invoke_subagent",
                        "kind": "other",
                        "status": "completed"
                    }
                }
            })),
        );
        assert_eq!(activity.view().children().len(), 1);
        assert_eq!(activity.view().children()[0].status(), AgentStatus::Working);

        let mut scanner = BrainScanner::new(brain.to_path_buf(), root.to_string(), false);
        for ext in scanner.poll() {
            apply(&mut activity, router.reconcile_external(ext));
        }

        let view = activity.view();
        assert_eq!(view.children().len(), 1);
        let agent = &view.children()[0];
        assert_eq!(agent.info().name.as_deref(), Some("File Reader"));
        assert_eq!(agent.info().kind.as_deref(), Some("research"));
        assert_eq!(agent.status(), AgentStatus::Idle);
        assert_eq!(agent.ran().map(|r| r.took.as_millis()), Some(3000));

        let invocations: Vec<_> = view.invocations().map(|(id, _)| id).collect();
        assert!(invocations.contains(&"call_5389".to_string()));
        assert!(invocations.contains(&child.to_string()));

        let blocks = format!("{:?}", agent.transcript().blocks());
        assert!(blocks.contains("Read"), "expected Read tool in child transcript: {blocks}");
        assert!(
            blocks.contains("Found hello from ferrite probe."),
            "expected final reply in child transcript: {blocks}"
        );
    }

    #[test]
    fn scanner_handles_killed_and_nested_subagents() {
        let temp = TempDir::new("killed");
        let brain = temp.path();
        let root = "root-session";
        let child = "child-1";
        let grandchild = "grandchild-2";

        write_file(
            &brain.join(root).join(".system_generated/subagents").join(format!("{child}.json")),
            r#"{"conversationId":"child-1","subagentDescriptor":{"typeName":"research","role":"Lead"},"state":"SUBAGENT_STATE_ALIVE","spawnStepIndex":2}"#,
        );
        write_file(
            &brain.join(child).join(".system_generated/logs/transcript.jsonl"),
            concat!(
                r#"{"step_index":0,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-06T03:00:00Z","content":"[Message] sender=root content=Delegate work"}"#, "\n",
                r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-06T03:00:01Z","tool_calls":[{"name":"invoke_subagent","args":{"Role":"\"Leaf\"","TypeName":"\"research\""}}]}"#, "\n"
            ),
        );
        write_file(
            &brain.join(child).join(".system_generated/subagents").join(format!("{grandchild}.json")),
            r#"{"conversationId":"grandchild-2","subagentDescriptor":{"typeName":"research","role":"Leaf"},"state":"SUBAGENT_STATE_KILLED","spawnStepIndex":2}"#,
        );

        let mut scanner = BrainScanner::new(brain.to_path_buf(), root.to_string(), false);
        let mut router = Router::new(Provider::Gemini, true);
        router.identify_root(root);

        let mut all = Vec::new();
        for ext in scanner.poll() {
            all.extend(router.reconcile_external(ext));
        }

        let grandchild_key = ferrite_core::activity::AgentKey::new(Provider::Gemini, root, grandchild);
        let child_key = ferrite_core::activity::AgentKey::new(Provider::Gemini, root, child);
        assert!(all.iter().any(|e| matches!(
            e,
            SessionEvent::Activity(ActivityEvent::Discovered(info))
                if info.key == grandchild_key && info.parent == Some(Subject::Subagent(child_key.clone()))
        )));
        assert!(all.iter().any(|e| matches!(
            e,
            SessionEvent::Activity(ActivityEvent::Status { key, state: AgentStatus::Interrupted })
                if *key == grandchild_key
        )));
    }
}

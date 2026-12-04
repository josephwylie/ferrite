//! Grok provider: one `grok agent stdio` process for the Session.
//!
//! Same shape as Claude. Spawn starts the CLI once. Every prompt, cancel,
//! and permission answer is another JSON line on that process's stdin. A
//! reader thread turns stdout lines into session events. The process exits
//! when the Session is dropped.
//!
//! The wire is ACP JSON-RPC, checked against `grok 1.0.100`:
//! `initialize`, then `session/new` or `session/load`, then `session/prompt`
//! per turn. Sign-in is `grok login`, not an API key.
//! `grok -p` is a different tool: it prints one answer and exits, so a
//! Session does not use it. The title filler still does, the way Claude's
//! titler uses `claude -p` for one throwaway completion.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use ferrite_core::progress::{PlanStep, ProgressEvent, StepStatus};
use ferrite_core::{
    ControlKind, Decision, DecisionAnswer, DecisionChoice, DecisionDelivery, DecisionKind,
    DecisionPolicy, FileEdit, Hunk, ModelInfo, PermissionModeChoice, RunState, SessionCommand,
    SessionControl, SessionEvent, ToolResult, TurnOutcome,
};
use serde_json::{json, Value};

use super::process_tree::ProcessTree;
use super::SettingAck;

/// How many events a stalled frame may hold before the CLI blocks on its stdout.
const EVENT_CHANNEL_CAPACITY: usize = 1024;
/// `initialize` and `session/new` on 1.0.100 return in well under a second.
/// The budget covers a cold start.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Permission modes `grok --permission-mode` listed on 1.0.100.
const PERMISSION_MODES: &[(&str, &str)] = &[
    ("default", "Ask"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan"),
    ("dontAsk", "Don't ask"),
    ("auto", "Auto"),
    ("bypassPermissions", "Bypass permissions"),
];

/// How to spawn a Grok Session.
#[derive(Debug, Clone)]
pub struct GrokConfig {
    /// Program to exec. Tests point this at a stub.
    pub program: String,
    /// Working directory, passed as `session/new`'s `cwd`.
    pub cwd: Option<PathBuf>,
    /// Other roots, passed as top-level `--add-dir` (repeatable on 1.0.100).
    pub additional_directories: Vec<PathBuf>,
    /// `grok agent --model`. `None` leaves the CLI's own default.
    pub model: Option<String>,
    /// `grok agent --effort`. `None` leaves the CLI's own default.
    pub effort: Option<String>,
    /// Top-level `--permission-mode`. `bypassPermissions` also passes
    /// `agent --always-approve`. `None` leaves the CLI's own mode.
    pub permission_mode: Option<String>,
    /// `session/load` this id. `None` creates a session with `session/new`.
    pub resume: Option<String>,
    /// Appended to the system prompt (`session/new` `_meta.rules`).
    pub instructions: Option<String>,
    /// Environment set over the CLI's own.
    pub env: Vec<(String, std::ffi::OsString)>,
    /// The program the CLI is run through (`thread.start --launcher`).
    pub launcher: Vec<String>,
    /// Extra arguments after Ferrite's own, before the `stdio` mode.
    pub args: Vec<String>,
}

impl Default for GrokConfig {
    fn default() -> Self {
        Self {
            program: "grok".into(),
            cwd: None,
            additional_directories: Vec::new(),
            model: None,
            effort: None,
            permission_mode: None,
            resume: None,
            instructions: None,
            env: Vec::new(),
            launcher: Vec::new(),
            args: Vec::new(),
        }
    }
}

/// Spawn failed before a Session existed.
#[derive(Debug)]
pub enum GrokSpawnError {
    /// The CLI program was not found on this machine.
    CliNotFound {
        program: String,
    },
    /// `--version` ran but produced nothing parseable.
    VersionCheckFailed {
        detail: String,
    },
    /// The process started, and the handshake did not.
    Handshake {
        detail: String,
    },
    Io(io::Error),
}

impl std::fmt::Display for GrokSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrokSpawnError::CliNotFound { program } => write!(
                f,
                "grok CLI not found: `{program}` is not installed or not on PATH. \
                 Install it from https://x.ai/cli and start the thread again"
            ),
            GrokSpawnError::VersionCheckFailed { detail } => {
                write!(f, "grok CLI version check failed: {detail}")
            }
            GrokSpawnError::Handshake { detail } => {
                if detail.to_lowercase().contains("authentication required")
                    || detail.to_lowercase().contains("not signed in")
                {
                    write!(
                        f,
                        "grok CLI is not signed in. Run `grok login` on this machine. {detail}"
                    )
                } else {
                    write!(f, "grok CLI did not start a session: {detail}")
                }
            }
            GrokSpawnError::Io(error) => write!(f, "io error spawning grok CLI: {error}"),
        }
    }
}

impl std::error::Error for GrokSpawnError {}

struct Wire {
    stdin: std::process::ChildStdin,
    next_id: u64,
    pending: HashMap<u64, SyncSender<Result<Value, String>>>,
    /// `session/prompt` ids still waiting for their result, oldest first.
    prompts: VecDeque<u64>,
    /// Options from a `session/request_permission`, keyed by its JSON-RPC id.
    permissions: HashMap<String, Vec<Value>>,
    session_id: String,
}

/// A live Grok Session: one CLI process.
pub struct GrokSession {
    wire: Arc<Mutex<Wire>>,
    tree: Mutex<Option<ProcessTree>>,
    events_tx: SyncSender<SessionEvent>,
    events: Receiver<SessionEvent>,
}

impl GrokSession {
    /// Version-check the CLI, start `grok agent stdio`, and finish the
    /// handshake before the Session is handed back.
    pub fn spawn(config: GrokConfig) -> Result<Self, GrokSpawnError> {
        let program = ferrite_core::spawn::spawnable_program(&config.program);
        let version = check_version(&program)?;
        let mut command = super::launched(&config.launcher, &program);
        command.args(agent_args(&config));
        command.envs(config.env.iter().cloned());
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut tree = ProcessTree::spawn(command).map_err(|error| spawn_error(&program, error))?;
        let (stdin, stdout, stderr) = tree.pipes();
        let stdin = stdin
            .ok_or_else(|| GrokSpawnError::Io(io::Error::other("grok CLI returned no stdin")))?;
        let stdout = stdout
            .ok_or_else(|| GrokSpawnError::Io(io::Error::other("grok CLI returned no stdout")))?;
        let stderr = stderr
            .ok_or_else(|| GrokSpawnError::Io(io::Error::other("grok CLI returned no stderr")))?;
        let wire = Arc::new(Mutex::new(Wire {
            stdin,
            next_id: 1,
            pending: HashMap::new(),
            prompts: VecDeque::new(),
            permissions: HashMap::new(),
            session_id: String::new(),
        }));
        let (events_tx, events) = sync_channel(EVENT_CHANNEL_CAPACITY);
        let reader_wire = Arc::clone(&wire);
        let reader_tx = events_tx.clone();
        thread::Builder::new()
            .name("ferrite-grok".into())
            .spawn(move || read_stdout(stdout, reader_wire, reader_tx))
            .map_err(GrokSpawnError::Io)?;
        thread::Builder::new()
            .name("ferrite-grok-err".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    line.clear();
                }
            })
            .map_err(GrokSpawnError::Io)?;

        let opened = handshake(&wire, &config, &version, &events_tx);
        if let Err(error) = opened {
            drop(tree);
            return Err(error);
        }
        Ok(Self {
            wire,
            tree: Mutex::new(Some(tree)),
            events_tx,
            events,
        })
    }

    pub fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }

    pub fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        PERMISSION_MODES
            .iter()
            .map(|(value, label)| PermissionModeChoice {
                value: (*value).into(),
                label: (*label).into(),
            })
            .collect()
    }

    pub fn set_model(&mut self, model: Option<&str>) -> io::Result<SettingAck> {
        let Some(model) = model else {
            return Ok(super::applied());
        };
        let session_id = lock(&self.wire).session_id.clone();
        self.ack(
            "session/set_model",
            json!({"sessionId": session_id, "modelId": model}),
        )
    }

    pub fn set_effort(&mut self, effort: Option<&str>) -> io::Result<SettingAck> {
        let Some(effort) = effort else {
            return Ok(super::applied());
        };
        let session_id = lock(&self.wire).session_id.clone();
        self.ack(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": "reasoning_effort", "value": effort}),
        )
    }

    pub fn supports_control(&self, _kind: ControlKind) -> bool {
        // `session/set_mode` on 1.0.100 rejected `bypassPermissions`
        // (`unknown mode id`) and `session/new` returned no mode list.
        // The permission mode is the one the process was started with.
        false
    }

    pub fn control(&mut self, _action: SessionControl) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Grok applies its permission mode when the session starts",
        ))
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        let (id, message) = {
            let mut wire = lock(&self.wire);
            let id = wire.next_id;
            wire.next_id += 1;
            // Registered before the write, so a fast stub's reply cannot
            // arrive before this prompt is known.
            wire.prompts.push_back(id);
            let session_id = wire.session_id.clone();
            (
                id,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "session/prompt",
                    "params": {
                        "sessionId": session_id,
                        "prompt": [{"type": "text", "text": text}],
                    },
                }),
            )
        };
        if let Err(error) = write_msg(&self.wire, &message) {
            lock(&self.wire).prompts.retain(|prompt| *prompt != id);
            return Err(error);
        }
        let _ = self.events_tx.send(SessionEvent::RunState {
            state: RunState::Running,
        });
        Ok(())
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        let session_id = lock(&self.wire).session_id.clone();
        write_msg(
            &self.wire,
            &json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": session_id},
            }),
        )
    }

    pub fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        let options = lock(&self.wire).permissions.remove(id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "that Grok permission request is gone",
            )
        })?;
        let rpc_id: u64 = id.parse().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "permission request id is not numeric",
            )
        })?;
        write_msg(
            &self.wire,
            &json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": permission_result(&options, &answer),
            }),
        )
    }

    pub fn pid(&self) -> Option<u32> {
        lock(&self.tree).as_ref().map(ProcessTree::pid)
    }

    fn call(&self, method: &str, params: Value) -> io::Result<Receiver<Result<Value, String>>> {
        let (tx, rx) = sync_channel(1);
        let id = {
            let mut wire = lock(&self.wire);
            let id = wire.next_id;
            wire.next_id += 1;
            wire.pending.insert(id, tx);
            id
        };
        if let Err(error) = write_msg(
            &self.wire,
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        ) {
            lock(&self.wire).pending.remove(&id);
            return Err(error);
        }
        Ok(rx)
    }

    fn ack(&self, method: &str, params: Value) -> io::Result<SettingAck> {
        let rx = self.call(method, params)?;
        let (tx, ack) = sync_channel(1);
        thread::Builder::new()
            .name("ferrite-grok-ack".into())
            .spawn(move || {
                let result = match rx.recv() {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(detail)) => Err(io::Error::other(detail)),
                    Err(_) => Err(io::Error::other("grok CLI closed")),
                };
                let _ = tx.send(result);
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(ack)
    }
}

impl Drop for GrokSession {
    fn drop(&mut self) {
        lock(&self.tree).take();
    }
}

/// Arguments of `grok … agent … stdio`. Checked as a whole against
/// `grok 1.0.100 --help` for `agent stdio`: every flag here was accepted
/// in this order.
pub fn agent_args(config: &GrokConfig) -> Vec<String> {
    let mut args = vec!["--no-auto-update".into()];
    if let Some(mode) = &config.permission_mode {
        args.extend(["--permission-mode".into(), mode.clone()]);
    }
    for directory in &config.additional_directories {
        args.extend(["--add-dir".into(), directory.display().to_string()]);
    }
    args.push("agent".into());
    if let Some(model) = &config.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = &config.effort {
        args.extend(["--effort".into(), effort.clone()]);
    }
    if config.permission_mode.as_deref() == Some("bypassPermissions") {
        args.push("--always-approve".into());
    }
    args.push("--no-leader".into());
    args.extend(config.args.iter().cloned());
    args.push("stdio".into());
    args
}

fn handshake(
    wire: &Arc<Mutex<Wire>>,
    config: &GrokConfig,
    version: &str,
    events: &SyncSender<SessionEvent>,
) -> Result<(), GrokSpawnError> {
    let init = call_wait(
        wire,
        "initialize",
        json!({"protocolVersion": 1, "clientCapabilities": {}}),
    )?;
    let models = models_from(&init);
    let commands = commands_from(init.pointer("/_meta/availableCommands"));
    let cwd = config
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let mut params = json!({"cwd": cwd.display().to_string(), "mcpServers": []});
    if let Some(rules) = config
        .instructions
        .as_deref()
        .filter(|rules| !rules.is_empty())
    {
        params["_meta"] = json!({"rules": rules});
    }
    let method = if let Some(session_id) = &config.resume {
        params["sessionId"] = json!(session_id);
        "session/load"
    } else {
        "session/new"
    };
    let created = call_wait(wire, method, params)?;
    let session_id = created
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| GrokSpawnError::Handshake {
            detail: "session response named no session id".into(),
        })?
        .to_string();
    lock(wire).session_id = session_id.clone();
    let model = config
        .model
        .clone()
        .or_else(|| {
            created
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "grok-4.6".into());
    let _ = events.send(SessionEvent::Init { session_id, model });
    let _ = events.send(SessionEvent::Handshake {
        version: version.to_string(),
        tools: Vec::new(),
    });
    if !models.is_empty() {
        let _ = events.send(SessionEvent::Models { models });
    }
    if !commands.is_empty() {
        let _ = events.send(SessionEvent::Commands { commands });
    }
    if let Some(mode) = config.permission_mode.clone() {
        let _ = events.send(SessionEvent::PermissionMode { mode });
    }
    Ok(())
}

fn call_wait(
    wire: &Arc<Mutex<Wire>>,
    method: &str,
    params: Value,
) -> Result<Value, GrokSpawnError> {
    let (tx, rx) = sync_channel(1);
    let id = {
        let mut wire = lock(wire);
        let id = wire.next_id;
        wire.next_id += 1;
        wire.pending.insert(id, tx);
        id
    };
    if let Err(error) = write_msg(
        wire,
        &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
    ) {
        lock(wire).pending.remove(&id);
        return Err(GrokSpawnError::Io(error));
    }
    match rx.recv_timeout(HANDSHAKE_TIMEOUT) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(detail)) => Err(GrokSpawnError::Handshake { detail }),
        Err(_) => Err(GrokSpawnError::Handshake {
            detail: format!("{method} timed out"),
        }),
    }
}

fn read_stdout(stdout: impl Read, wire: Arc<Mutex<Wire>>, events: SyncSender<SessionEvent>) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        match super::read_line(&mut reader, &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let Ok(value) = serde_json::from_str::<Value>(text.trim()) else {
            continue;
        };
        dispatch(&value, &wire, &events);
    }
}

fn dispatch(value: &Value, wire: &Arc<Mutex<Wire>>, events: &SyncSender<SessionEvent>) {
    let method = value.get("method").and_then(Value::as_str);
    let id = value.get("id").and_then(Value::as_u64);
    match (method, id) {
        (Some(method), Some(id)) => {
            let reply = reverse_request(method, id, value, wire, events);
            if let Some(reply) = reply {
                let _ = write_msg(wire, &reply);
            }
        }
        (Some(_), None) => {
            for event in notification_events(value) {
                deliver(event, wire, events);
            }
        }
        (None, Some(id)) => deliver_response(id, value, wire, events),
        (None, None) => {}
    }
}

fn deliver(event: SessionEvent, wire: &Mutex<Wire>, events: &SyncSender<SessionEvent>) {
    if matches!(event, SessionEvent::TurnEnded { .. }) && lock(wire).prompts.pop_front().is_none() {
        return;
    }
    let _ = events.send(event);
}

fn deliver_response(id: u64, value: &Value, wire: &Mutex<Wire>, events: &SyncSender<SessionEvent>) {
    let is_prompt = {
        let mut wire = lock(wire);
        match wire.prompts.iter().position(|prompt| *prompt == id) {
            Some(at) => {
                wire.prompts.remove(at);
                true
            }
            None => false,
        }
    };
    if is_prompt {
        let _ = events.send(SessionEvent::TurnEnded {
            outcome: response_outcome(value),
            cost_usd: None,
        });
    }
    if let Some(waiter) = lock(wire).pending.remove(&id) {
        let _ = waiter.send(match value.get("error") {
            Some(error) => Err(rpc_error_message(error)),
            None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
        });
    }
}

fn reverse_request(
    method: &str,
    id: u64,
    value: &Value,
    wire: &Mutex<Wire>,
    events: &SyncSender<SessionEvent>,
) -> Option<Value> {
    if method == "session/request_permission" {
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        let decision = permission_decision(id, &params);
        lock(wire).permissions.insert(
            id.to_string(),
            params
                .get("options")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        let _ = events.send(SessionEvent::DecisionRequested { decision });
        return None;
    }
    Some(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32601, "message": format!("Ferrite does not implement {method}")},
    }))
}

/// What one stdout line means, for a prompt result or a streamed update.
/// A JSON-RPC response is a turn only when the reader knows its id was a
/// `session/prompt`; this function reads the payload either way.
pub fn response_outcome(value: &Value) -> TurnOutcome {
    if let Some(error) = value.get("error") {
        return TurnOutcome::Error(rpc_error_message(error));
    }
    stop_outcome(
        value
            .pointer("/result/stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn"),
        value.pointer("/result/agentResult").and_then(Value::as_str),
    )
}

pub fn notification_events(value: &Value) -> Vec<SessionEvent> {
    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
    let params = value.get("params");
    if method == "_x.ai/session/prompt_complete" {
        let stop = params
            .and_then(|params| params.get("stopReason"))
            .and_then(Value::as_str)
            .unwrap_or("end_turn");
        let detail = params
            .and_then(|params| params.get("agentResult"))
            .and_then(Value::as_str);
        return vec![SessionEvent::TurnEnded {
            outcome: stop_outcome(stop, detail),
            cost_usd: None,
        }];
    }
    if method != "session/update" {
        return Vec::new();
    }
    let Some(update) = params.and_then(|params| params.get("update")) else {
        return Vec::new();
    };
    match update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("")
    {
        "agent_message_chunk" => text_of(update, false),
        "agent_thought_chunk" => text_of(update, true),
        "tool_call" => tool_started(update).into_iter().collect(),
        "tool_call_update" => tool_finished(update),
        "plan" => plan_event(update).into_iter().collect(),
        "usage_update" => usage_event(update).into_iter().collect(),
        "available_commands_update" => {
            let commands = commands_from(update.get("availableCommands"));
            if commands.is_empty() {
                Vec::new()
            } else {
                vec![SessionEvent::Commands { commands }]
            }
        }
        _ => Vec::new(),
    }
}

fn stop_outcome(reason: &str, detail: Option<&str>) -> TurnOutcome {
    match reason {
        "end_turn" | "max_tokens" => TurnOutcome::Completed,
        "cancelled" => TurnOutcome::Interrupted,
        _ => TurnOutcome::Error(
            detail
                .filter(|detail| !detail.is_empty())
                .unwrap_or(reason)
                .to_string(),
        ),
    }
}

fn text_of(update: &Value, thought: bool) -> Vec<SessionEvent> {
    let text = update
        .pointer("/content/text")
        .or_else(|| update.get("text"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let Some(text) = text else {
        return Vec::new();
    };
    vec![if thought {
        SessionEvent::ThinkingDelta {
            text: text.to_string(),
        }
    } else {
        SessionEvent::TextDelta {
            text: text.to_string(),
        }
    }]
}

fn tool_started(update: &Value) -> Option<SessionEvent> {
    let id = update
        .get("toolCallId")
        .and_then(Value::as_str)?
        .to_string();
    let name = update
        .get("toolName")
        .or_else(|| update.get("title"))
        .or_else(|| update.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_string();
    let input = update
        .get("rawInput")
        .or_else(|| update.get("input"))
        .cloned()
        .unwrap_or(Value::Null);
    Some(SessionEvent::ToolStarted { id, name, input })
}

fn tool_finished(update: &Value) -> Vec<SessionEvent> {
    let status = update.get("status").and_then(Value::as_str).unwrap_or("");
    if !matches!(status, "completed" | "failed" | "error") {
        return Vec::new();
    }
    let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
        return Vec::new();
    };
    let raw = update.get("rawOutput").or_else(|| update.get("output"));
    let edits = file_edits(update, raw);
    let result = if !edits.is_empty() {
        ToolResult::FileEdits {
            edits: edits.clone(),
        }
    } else if let Some(command) = command_result(raw) {
        command
    } else {
        ToolResult::Opaque
    };
    let output = match raw {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let mut events = Vec::new();
    if !edits.is_empty() {
        events.push(SessionEvent::FileChanges {
            id: id.to_string(),
            edits,
        });
    }
    events.push(SessionEvent::ToolCompleted {
        id: id.to_string(),
        output,
        is_error: status != "completed",
        result,
    });
    events
}

fn file_edits(update: &Value, raw: Option<&Value>) -> Vec<FileEdit> {
    let mut edits = Vec::new();
    if let Some(items) = update.get("content").and_then(Value::as_array) {
        edits.extend(items.iter().filter_map(diff_edit));
    }
    if let Some(raw) = raw {
        if let Some(edit) = diff_edit(raw) {
            edits.push(edit);
        }
    }
    edits
}

fn diff_edit(value: &Value) -> Option<FileEdit> {
    if value.get("type").and_then(Value::as_str) == Some("content") {
        return None;
    }
    let path = value
        .get("path")
        .or_else(|| value.get("filePath"))
        .and_then(Value::as_str)?;
    let old = value
        .get("oldText")
        .and_then(Value::as_str)
        .unwrap_or("");
    let new = value.get("newText").and_then(Value::as_str).unwrap_or("");
    if old.is_empty() && new.is_empty() {
        return None;
    }
    Some(FileEdit {
        path: path.to_string(),
        hunks: vec![hunk_of(old, new)],
    })
}

fn hunk_of(old: &str, new: &str) -> Hunk {
    let mut lines = Vec::new();
    for line in old.lines() {
        lines.push(format!("-{line}"));
    }
    for line in new.lines() {
        lines.push(format!("+{line}"));
    }
    Hunk {
        old_start: 1,
        old_lines: old.lines().count() as u32,
        new_start: 1,
        new_lines: new.lines().count() as u32,
        section: None,
        lines,
    }
}

fn command_result(raw: Option<&Value>) -> Option<ToolResult> {
    let raw = raw?;
    let stdout = raw.get("stdout").and_then(Value::as_str)?;
    Some(ToolResult::Command {
        stdout: stdout.to_string(),
        stderr: raw
            .get("stderr")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        exit_code: raw.get("exitCode").and_then(Value::as_i64),
        duration_ms: raw.get("durationMs").and_then(Value::as_u64),
    })
}

fn plan_event(update: &Value) -> Option<SessionEvent> {
    let entries = update.get("entries").and_then(Value::as_array)?;
    let steps = entries
        .iter()
        .filter_map(|entry| {
            let text = entry
                .get("content")
                .or_else(|| entry.get("text"))
                .and_then(Value::as_str)?;
            let status = match entry.get("status").and_then(Value::as_str).unwrap_or("pending") {
                "completed" => StepStatus::Completed,
                "in_progress" | "inProgress" => StepStatus::InProgress,
                _ => StepStatus::Pending,
            };
            Some(PlanStep {
                text: text.to_string(),
                status,
            })
        })
        .collect::<Vec<_>>();
    if steps.is_empty() {
        return None;
    }
    Some(SessionEvent::Progress {
        event: ProgressEvent::Plan {
            explanation: String::new(),
            steps,
        },
    })
}

fn usage_event(update: &Value) -> Option<SessionEvent> {
    let usage = update.get("usage").unwrap_or(update);
    let input = count_field(usage, "inputTokens").or_else(|| count_field(usage, "input_tokens"))?;
    Some(SessionEvent::TokenUsage {
        input_tokens: input,
        cached_input_tokens: count_field(usage, "cachedReadTokens").unwrap_or(0),
        output_tokens: count_field(usage, "outputTokens")
            .or_else(|| count_field(usage, "output_tokens"))
            .unwrap_or(0),
        reasoning_output_tokens: count_field(usage, "thoughtTokens").unwrap_or(0),
        total_tokens: count_field(usage, "totalTokens").unwrap_or(input),
        context_window: count_field(usage, "contextWindow"),
    })
}

fn count_field(value: &Value, field: &str) -> Option<u64> {
    value.get(field).and_then(Value::as_u64)
}

fn commands_from(value: Option<&Value>) -> Vec<SessionCommand> {
    value
        .and_then(Value::as_array)
        .map(|commands| {
            commands
                .iter()
                .filter_map(|command| {
                    let name = command.get("name").and_then(Value::as_str)?;
                    Some(SessionCommand {
                        name: name.to_string(),
                        description: command
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        path: None,
                        source: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn models_from(result: &Value) -> Vec<ModelInfo> {
    let models = result
        .pointer("/_meta/modelState/availableModels")
        .or_else(|| result.pointer("/models/availableModels"))
        .and_then(Value::as_array);
    let Some(models) = models else {
        return Vec::new();
    };
    models
        .iter()
        .filter_map(|model| {
            let value = model.get("modelId").and_then(Value::as_str)?;
            let display = model
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(value)
                .to_string();
            let efforts = model
                .pointer("/_meta/reasoningEfforts")
                .and_then(Value::as_array)
                .map(|efforts| {
                    efforts
                        .iter()
                        .filter_map(|effort| {
                            effort
                                .get("value")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let default_effort = model
                .pointer("/_meta/reasoningEfforts")
                .and_then(Value::as_array)
                .and_then(|efforts| {
                    efforts
                        .iter()
                        .find(|effort| effort.get("default").and_then(Value::as_bool) == Some(true))
                })
                .and_then(|effort| effort.get("value").and_then(Value::as_str))
                .map(str::to_string);
            Some(ModelInfo {
                detail: model
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                resolved: None,
                efforts,
                default_effort,
                display,
                value: value.to_string(),
            })
        })
        .collect()
}

fn permission_decision(id: u64, params: &Value) -> Decision {
    let tool = params.get("toolCall").cloned().unwrap_or(Value::Null);
    let options = params.get("options").and_then(Value::as_array);
    let suggestions = options
        .map(|options| {
            options
                .iter()
                .filter_map(|option| {
                    let option_id = option.get("optionId").and_then(Value::as_str)?;
                    let kind = option.get("kind").and_then(Value::as_str).unwrap_or("");
                    Some(DecisionChoice {
                        label: option
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(option_id)
                            .to_string(),
                        value: json!(option_id),
                        standing: kind == "allow_always",
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Decision {
        delivery: DecisionDelivery::Blocking,
        kind: DecisionKind::Approval,
        policy: DecisionPolicy {
            allow: true,
            deny: true,
            prefer_deny: false,
            interaction_required: false,
        },
        id: id.to_string(),
        tool_use_id: tool
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        tool_name: tool
            .get("title")
            .or_else(|| tool.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_string(),
        description: tool
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        input: tool.get("rawInput").cloned().unwrap_or(Value::Null),
        suggestions,
    }
}

/// The result body of a `session/request_permission` response. Option
/// kinds `allow_once`, `allow_always`, `reject_once`, and `reject_always`
/// are the ones in the 1.0.100 binary. A live permission request was not
/// captured: the probe's turn failed on the API key before a tool asked.
pub fn permission_result(options: &[Value], answer: &DecisionAnswer) -> Value {
    let chosen = match answer {
        DecisionAnswer::Choose { value } => value.as_str().map(str::to_string),
        DecisionAnswer::AllowAlways { .. } => {
            option_kind(options, "allow_always").or_else(|| option_kind(options, "allow_once"))
        }
        DecisionAnswer::Allow { .. } => option_kind(options, "allow_once"),
        DecisionAnswer::Deny { .. } => option_kind(options, "reject_once"),
        DecisionAnswer::Cancel | DecisionAnswer::Questions { .. } | DecisionAnswer::Form { .. } => {
            None
        }
    };
    match chosen {
        Some(option_id) => json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

fn option_kind(options: &[Value], kind: &str) -> Option<String> {
    options.iter().find_map(|option| {
        (option.get("kind").and_then(Value::as_str) == Some(kind))
            .then(|| {
                option
                    .get("optionId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .flatten()
    })
}

pub fn signed_out_text(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("not authenticated")
        || text.contains("not signed in")
        || text.contains("authentication required")
}

fn rpc_error_message(error: &Value) -> String {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("grok CLI failed");
    let detail = error.get("data").and_then(|data| {
        data.get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| data.as_str().map(str::to_string))
    });
    match detail {
        Some(detail) if !detail.is_empty() && detail != message => format!("{message}: {detail}"),
        _ => message.to_string(),
    }
}

fn write_msg(wire: &Mutex<Wire>, value: &Value) -> io::Result<()> {
    let mut line =
        serde_json::to_vec(value).map_err(|error| io::Error::other(error.to_string()))?;
    line.push(b'\n');
    let mut wire = lock(wire);
    wire.stdin.write_all(&line)?;
    wire.stdin.flush()
}

/// `grok 1.0.100 (a43f92cc35ed)`, or a bare `1.0.100` from the npm registry.
pub(crate) fn parse_version(reported: &str) -> Option<(String, [u64; 3])> {
    let token = reported.split_whitespace().find(|token| {
        token
            .chars()
            .next()
            .is_some_and(|char| char.is_ascii_digit())
    })?;
    let mut components = token.split('.');
    let mut version = [0u64; 3];
    for component in version.iter_mut() {
        let digits: String = components
            .next()?
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        *component = digits.parse().ok()?;
    }
    Some((token.to_string(), version))
}

/// `grok models` on 1.0.100. The default row comes first. Efforts are the
/// ladders `modelState` advertised for these ids; `models` itself lists none.
pub fn parse_models(text: &str) -> Vec<ModelInfo> {
    let mut named: Vec<(String, bool)> = Vec::new();
    let mut default_line: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Default model:") {
            let id = rest.trim();
            if !id.is_empty() {
                default_line = Some(id.to_string());
            }
            continue;
        }
        let Some(rest) = line.strip_prefix('*').or_else(|| line.strip_prefix('-')) else {
            continue;
        };
        let rest = rest.trim();
        let Some(id) = rest.split_whitespace().next() else {
            continue;
        };
        if id.is_empty() || id.starts_with('(') {
            continue;
        }
        named.push((id.to_string(), rest.contains("(default)")));
    }
    if named.is_empty() {
        if let Some(id) = default_line.clone() {
            named.push((id, true));
        }
    }
    if let Some(index) = named.iter().position(|(_, default)| *default) {
        let row = named.remove(index);
        named.insert(0, row);
    } else if let Some(id) = default_line {
        if let Some(index) = named.iter().position(|(row, _)| row == &id) {
            let row = named.remove(index);
            named.insert(0, row);
        }
    }
    named
        .into_iter()
        .map(|(id, _)| {
            let (efforts, default_effort) = match id.as_str() {
                "grok-4.6" => (vec!["xhigh", "high", "medium", "low"], Some("high")),
                "grok-4.5" => (vec!["high", "medium", "low"], Some("high")),
                _ => (Vec::new(), None),
            };
            ModelInfo {
                display: ferrite_core::models::display_name(&id),
                detail: String::new(),
                resolved: None,
                efforts: efforts.into_iter().map(str::to_string).collect(),
                default_effort: default_effort.map(str::to_string),
                value: id,
            }
        })
        .collect()
}

/// Ask `program` which models it offers. Call off the UI thread.
pub fn list_models(program: &str) -> io::Result<Vec<ModelInfo>> {
    let program = ferrite_core::spawn::spawnable_program(program);
    let output = Command::new(&program)
        .arg("models")
        .no_console_window()
        .agent_environment()
        .output()
        .map_err(|error| spawn_io(&program, error))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let models = parse_models(&text);
    if models.is_empty() {
        let detail = if text.trim().is_empty() {
            String::from_utf8_lossy(&output.stderr).trim().to_string()
        } else {
            text.trim().to_string()
        };
        return Err(io::Error::other(if detail.is_empty() {
            "grok models listed nothing".into()
        } else {
            format!("grok models listed nothing: {detail}")
        }));
    }
    Ok(models)
}

fn check_version(program: &str) -> Result<String, GrokSpawnError> {
    let output = Command::new(program)
        .arg("--version")
        .no_console_window()
        .agent_environment()
        .output()
        .map_err(|error| spawn_error(program, error))?;
    if !output.status.success() {
        return Err(GrokSpawnError::VersionCheckFailed {
            detail: format!("`{program} --version` {}", output.status),
        });
    }
    let reported = String::from_utf8_lossy(&output.stdout);
    match parse_version(&reported) {
        Some((found, _)) => Ok(found),
        None => Err(GrokSpawnError::VersionCheckFailed {
            detail: format!(
                "unrecognised `{program} --version` output: {:?}",
                reported.trim()
            ),
        }),
    }
}

fn spawn_error(program: &str, error: io::Error) -> GrokSpawnError {
    if error.kind() == io::ErrorKind::NotFound {
        GrokSpawnError::CliNotFound {
            program: program.to_string(),
        }
    } else {
        GrokSpawnError::Io(error)
    }
}

fn spawn_io(program: &str, error: io::Error) -> io::Error {
    io::Error::other(spawn_error(program, error).to_string())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A title turn is one throwaway `grok -p`, as Claude's titler is one
/// `claude -p`. It is not the Session. Flags checked against `grok 1.0.100`.
pub mod title {
    use crate::providers::oneshot::Form as TitleForm;

    pub const MODEL: &str = "grok-4.6";
    pub const EFFORT: &str = "low";

    pub fn fill(program: &str, prompt: &str) -> TitleForm {
        TitleForm {
            program: program.to_string(),
            args: [
                "--no-auto-update",
                "--verbatim",
                "-p",
                prompt,
                "--model",
                MODEL,
                "--effort",
                EFFORT,
                "--output-format",
                "plain",
                "--tools",
                "",
                "--max-turns",
                "1",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            model: MODEL,
            effort: EFFORT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_chunk_and_a_finished_tool_become_session_events() {
        let chunk = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"pong"}}}}"#;
        assert!(matches!(
            &notification_events(&serde_json::from_str(chunk).unwrap())[0],
            SessionEvent::TextDelta { text } if text == "pong"
        ));
        let thought = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"looking"}}}}"#;
        assert!(matches!(
            &notification_events(&serde_json::from_str(thought).unwrap())[0],
            SessionEvent::ThinkingDelta { text } if text == "looking"
        ));
        let started = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Read","kind":"read","toolName":"read_file","status":"in_progress","rawInput":{"path":"src/main.rs"}}}}"#;
        match &notification_events(&serde_json::from_str(started).unwrap())[0] {
            SessionEvent::ToolStarted { id, name, input } => {
                assert_eq!(id, "call_1");
                assert_eq!(name, "read_file");
                assert_eq!(input["path"], "src/main.rs");
            }
            other => panic!("{other:?}"),
        }
        let finished = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed","rawOutput":{"lines":42}}}}"#;
        match &notification_events(&serde_json::from_str(finished).unwrap())[0] {
            SessionEvent::ToolCompleted {
                id,
                is_error,
                output,
                ..
            } => {
                assert_eq!(id, "call_1");
                assert!(!is_error);
                assert!(output.contains("42"), "{output}");
            }
            other => panic!("{other:?}"),
        }
        assert!(notification_events(
            &serde_json::from_str(r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"session_info_update","title":"hi"}}}"#).unwrap()
        )
        .is_empty());
    }

    /// The error `grok 1.0.100` returned for `session/prompt` with a bad API key.
    #[test]
    fn the_real_prompt_error_ends_the_turn_with_the_api_message() {
        let line = r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32603,"message":"Internal error","data":{"message":"API error (status 400 Bad Request): invalid-argument: Incorrect API key provided. You can obtain an API key from https://console.x.ai.","http_status":400}}}"#;
        let outcome = response_outcome(&serde_json::from_str(line).unwrap());
        let TurnOutcome::Error(message) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(message.contains("Incorrect API key"), "{message}");
    }

    #[test]
    fn a_prompt_result_names_its_stop_reason() {
        let ended = response_outcome(
            &serde_json::from_str(r#"{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}"#)
                .unwrap(),
        );
        assert_eq!(ended, TurnOutcome::Completed);
        let cancelled = response_outcome(
            &serde_json::from_str(
                r#"{"jsonrpc":"2.0","id":4,"result":{"stopReason":"cancelled"}}"#,
            )
            .unwrap(),
        );
        assert_eq!(cancelled, TurnOutcome::Interrupted);
        let model_change = response_outcome(
            &serde_json::from_str(
                r#"{"jsonrpc":"2.0","id":5,"result":{"_meta":{"model":{"Ok":"grok-4.5"}}}}"#,
            )
            .unwrap(),
        );
        assert_eq!(model_change, TurnOutcome::Completed);
    }

    /// `grok 1.0.100` with no account: `grok models`.
    #[test]
    fn the_models_list_keeps_the_default_first() {
        let text = "\
You are not authenticated.\n\
\n\
Default model: grok-4.6\n\
\n\
Available models:\n\
  * grok-4.6 (default)\n\
  - grok-4.5\n";
        let models = parse_models(text);
        assert_eq!(models[0].value, "grok-4.6");
        assert_eq!(models[0].display, "Grok 4.6");
        assert_eq!(models[0].efforts, ["xhigh", "high", "medium", "low"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("high"));
        assert_eq!(models[1].value, "grok-4.5");
        assert_eq!(models[1].efforts, ["high", "medium", "low"]);
    }

    #[test]
    fn version_lines_from_the_cli_and_the_registry_parse() {
        assert_eq!(
            parse_version("grok 1.0.100 (a43f92cc35ed)\n"),
            Some(("1.0.100".into(), [1, 0, 100]))
        );
        assert_eq!(
            parse_version("1.0.100"),
            Some(("1.0.100".into(), [1, 0, 100]))
        );
        assert_eq!(parse_version("grok"), None);
    }

    #[test]
    fn the_session_is_one_agent_stdio_process() {
        let args = agent_args(&GrokConfig {
            model: Some("grok-4.6".into()),
            effort: Some("low".into()),
            permission_mode: Some("bypassPermissions".into()),
            additional_directories: vec![PathBuf::from("/other")],
            args: vec!["--debug".into()],
            ..GrokConfig::default()
        });
        assert_eq!(
            args,
            [
                "--no-auto-update",
                "--permission-mode",
                "bypassPermissions",
                "--add-dir",
                "/other",
                "agent",
                "--model",
                "grok-4.6",
                "--effort",
                "low",
                "--always-approve",
                "--no-leader",
                "--debug",
                "stdio",
            ]
        );
        assert!(!args.iter().any(|arg| arg == "-p" || arg == "--prompt-file"));
    }

    #[test]
    fn an_allow_picks_the_allow_once_option() {
        let options = vec![
            json!({"optionId": "allow", "kind": "allow_once", "name": "Allow"}),
            json!({"optionId": "always", "kind": "allow_always", "name": "Always"}),
            json!({"optionId": "no", "kind": "reject_once", "name": "Reject"}),
        ];
        assert_eq!(
            permission_result(&options, &DecisionAnswer::Allow { input: Value::Null })["outcome"]
                ["optionId"],
            "allow"
        );
        assert_eq!(
            permission_result(
                &options,
                &DecisionAnswer::Deny {
                    message: "no".into()
                }
            )["outcome"]["optionId"],
            "no"
        );
        assert_eq!(
            permission_result(&options, &DecisionAnswer::Cancel)["outcome"]["outcome"],
            "cancelled"
        );
    }

    #[test]
    fn a_missing_cli_is_a_named_error() {
        let error = match GrokSession::spawn(GrokConfig {
            program: "/no/such/grok-cli-ferrite".into(),
            ..GrokConfig::default()
        }) {
            Err(error) => error,
            Ok(_) => panic!("a missing CLI spawned"),
        };
        let text = error.to_string();
        assert!(text.contains("grok CLI not found"), "{text}");
        assert!(text.contains("/no/such/grok-cli-ferrite"), "{text}");
    }

    /// One stub process answers two prompts. A second process would not
    /// see the second `session/prompt` on the same stdin.
    #[cfg(unix)]
    #[test]
    fn one_process_answers_two_prompts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ferrite-grok-acp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("grok");
        std::fs::write(
            &program,
            r#"#!/usr/bin/env python3
import json, sys
if "--version" in sys.argv[1:]:
    print("grok 1.2.3 (stub)", flush=True)
    raise SystemExit(0)
for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    rpc_id = message.get("id")
    def reply(result):
        print(json.dumps({"jsonrpc": "2.0", "id": rpc_id, "result": result}), flush=True)
    if method == "initialize":
        reply({"protocolVersion": 1, "_meta": {"agentVersion": "1.2.3", "modelState": {"currentModelId": "grok-4.6", "availableModels": [{"modelId": "grok-4.6", "name": "Grok 4.6"}]}}})
    elif method in ("session/new", "session/load", "authenticate"):
        reply({"sessionId": "sess-kept"} if method != "authenticate" else {})
    elif method == "session/prompt":
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-kept", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "pong"}}}}), flush=True)
        reply({"stopReason": "end_turn"})
"#,
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut session = GrokSession::spawn(GrokConfig {
            program: program.display().to_string(),
            ..GrokConfig::default()
        })
        .unwrap();
        let pid = session.pid();
        assert!(pid.is_some());
        let mut init = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline && !init {
            match session.events().recv_timeout(Duration::from_millis(200)) {
                Ok(SessionEvent::Init { session_id, .. }) => {
                    assert_eq!(session_id, "sess-kept");
                    init = true;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(init, "no init");
        session.send("one").unwrap();
        session.send("two").unwrap();
        let mut texts = 0;
        let mut ends = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline && ends < 2 {
            match session.events().recv_timeout(Duration::from_millis(200)) {
                Ok(SessionEvent::TextDelta { text }) => {
                    assert_eq!(text, "pong");
                    texts += 1;
                }
                Ok(SessionEvent::TurnEnded { outcome, .. }) => {
                    assert_eq!(outcome, TurnOutcome::Completed);
                    ends += 1;
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert_eq!((texts, ends), (2, 2));
        assert_eq!(
            session.pid(),
            pid,
            "the second prompt stayed on the first process"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `grok models` on 1.0.100 with no account, and the `session/new` error
    /// from the same build.
    #[test]
    fn signed_out_text_matches_the_cli() {
        assert!(signed_out_text("You are not authenticated.\n\nDefault model: grok-4.6\n"));
        assert!(signed_out_text(
            "Authentication required: no auth method id provided"
        ));
        assert!(!signed_out_text("Available models:\n  * grok-4.6 (default)\n"));
    }

    /// A diff content block becomes a file-change event and a tool result
    /// the transcript can draw. Field names are the ones in the 1.0.100 binary
    /// (`oldText`, `newText`, `path`).
    #[test]
    fn a_diff_update_is_a_file_edit() {
        let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"call_2","status":"completed","content":[{"type":"diff","path":"src/main.rs","oldText":"fn old() {}","newText":"fn new() {}"}]}}}"#;
        let events = notification_events(&serde_json::from_str(line).unwrap());
        assert!(matches!(&events[0], SessionEvent::FileChanges { id, edits } if id == "call_2" && edits[0].path == "src/main.rs"));
        match &events[1] {
            SessionEvent::ToolCompleted { result, .. } => match result {
                ToolResult::FileEdits { edits } => {
                    assert!(edits[0].hunks[0].lines.iter().any(|line| line == "-fn old() {}"));
                    assert!(edits[0].hunks[0].lines.iter().any(|line| line == "+fn new() {}"));
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    /// Thinking text as `grok` 1.0.100's own agent-mode doc writes it.
    #[test]
    fn a_thought_chunk_is_thinking() {
        let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"looking at main"}}}}"#;
        assert!(matches!(
            &notification_events(&serde_json::from_str(line).unwrap())[0],
            SessionEvent::ThinkingDelta { text } if text == "looking at main"
        ));
    }

    #[test]
    fn a_command_result_keeps_stdout_and_the_exit_code() {
        let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"call_3","status":"completed","rawOutput":{"stdout":"ok\n","stderr":"","exitCode":0}}}}"#;
        let events = notification_events(&serde_json::from_str(line).unwrap());
        match &events[0] {
            SessionEvent::ToolCompleted { result, .. } => match result {
                ToolResult::Command { stdout, exit_code, .. } => {
                    assert_eq!(stdout, "ok\n");
                    assert_eq!(*exit_code, Some(0));
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    /// The installed CLI, with no API key. An unsigned machine refuses the
    /// session in the words the handshake shows.
    #[cfg(unix)]
    #[test]
    fn the_installed_cli_refuses_an_unsigned_session() {
        let program = std::env::var("GROK_BIN").unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_default();
            format!("{home}/.grok/bin/grok")
        });
        if !std::path::Path::new(&program).is_file() {
            return;
        }
        if std::env::var("XAI_API_KEY").ok().is_some_and(|key| !key.is_empty()) {
            return;
        }
        match GrokSession::spawn(GrokConfig {
            program,
            cwd: Some(std::env::temp_dir()),
            ..GrokConfig::default()
        }) {
            Err(error) => {
                let text = error.to_string();
                assert!(
                    text.contains("not signed in") || text.contains("Authentication required"),
                    "{text}"
                );
            }
            Ok(_) => panic!("an unsigned grok CLI opened a session"),
        }
    }
}

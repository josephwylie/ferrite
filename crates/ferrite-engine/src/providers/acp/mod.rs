//! A Session on an Agent Client Protocol CLI: `grok agent stdio` or
//! `agy acp`. One process runs the whole Session: `initialize`, then
//! `session/new` (or `session/load` to resume), then one `session/prompt`
//! per turn on the same stdin, JSON-RPC lines both ways. A reader thread
//! turns what the CLI writes into session events ([`update`]). Dropping
//! the Session stops the process.
//!
//! What differs between the CLIs is one [`Dialect`] row each, in `grok`
//! and `antigravity`.

pub(crate) mod activity;
pub mod update;

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use ferrite_core::activity::{ActivityEvent, ExecutionEvent};
use ferrite_core::provider::Provider;
use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use ferrite_core::{
    ControlKind, DecisionAnswer, ModelInfo, PermissionModeChoice, QueueEvent, QueuedPrompt,
    RateLimitWindow, RunState, SessionControl, SessionEvent, TurnOutcome,
};
use serde_json::{json, Value};

use super::process_tree::ProcessTree;
use super::{antigravity, grok, SettingAck};

/// How many events a stalled frame may hold before the CLI blocks on its stdout.
const EVENT_CHANNEL_CAPACITY: usize = 1024;
/// A cold `session/new` loads the CLI's MCP servers and plugins first.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);

/// Background observer owned by an [`AcpSession`] for dialects whose subagent
/// transcripts live out-of-band on disk (such as Antigravity's brain tree).
pub(crate) trait SubagentWatcher: Send {
    fn wake(&self);
}

/// How one CLI speaks ACP, where CLIs differ.
pub(crate) struct Dialect {
    pub args: fn(&AcpConfig) -> Vec<String>,
    /// `(value, label)`: the CLI's own mode names, offered in the picker.
    pub permission_modes: &'static [(&'static str, &'static str)],
    /// Whether `session/set_mode` changes the mode of a running session.
    pub set_mode: bool,
    /// The `session/set_config_option` id that sets reasoning effort.
    pub effort_config: Option<&'static str>,
    /// `session/new`'s `_meta` carrying Ferrite's instructions, beside the
    /// CLI's own system prompt.
    pub instructions: fn(&str) -> Value,
    pub model_rows: fn(&[Value]) -> Vec<ModelInfo>,
    /// Blocks on the CLI: call off the UI thread.
    pub list_models: fn(&str) -> io::Result<Vec<ModelInfo>>,
    /// Whether the model, effort and mode are set on the new session, not
    /// by `args`.
    pub tunes_session: bool,
    /// Optional out-of-band account quota reader (`<cli> usage --json`),
    /// run off the UI thread.
    pub fetch_limits: Option<fn(&str) -> Option<(Option<RateLimitWindow>, Option<RateLimitWindow>)>>,
    /// Whether a completed subagent-spawn tool call only launches an async
    /// child whose completion comes from `start_subagent_watcher`.
    pub deferred_subagent_watcher: bool,
    /// Optional out-of-band subagent observer started once `session_id` is known.
    pub start_subagent_watcher: Option<
        fn(&AcpConfig, &str, Arc<Mutex<activity::Router>>, SyncSender<SessionEvent>) -> Option<Box<dyn SubagentWatcher>>,
    >,
    /// Native tool names that wake `start_subagent_watcher` immediately.
    pub watcher_trigger_tools: &'static [&'static str],
    /// Whether sending `session/prompt` while a turn runs steers that turn
    /// natively (superseding the previous in-flight prompt RPC) rather than
    /// queueing locally until the turn ends.
    pub steers: bool,
}

pub(crate) fn dialect(provider: Provider) -> &'static Dialect {
    match provider {
        Provider::Grok => &grok::DIALECT,
        Provider::Gemini => &antigravity::DIALECT,
        Provider::Claude | Provider::Codex => {
            unreachable!("{} has its own Session, not ACP", provider.cli_name())
        }
    }
}

pub fn list_models(provider: Provider, program: &str) -> io::Result<Vec<ModelInfo>> {
    (dialect(provider).list_models)(program)
}

/// Stdio MCP server registered with an ACP CLI on `session/new`.
#[derive(Debug, Clone)]
pub struct AcpMcpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Tool names served by Ferrite's MCP server; permission requests for
    /// these are auto-approved without prompting the operator.
    pub offered_tools: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AcpConfig {
    pub provider: Provider,
    pub program: String,
    /// Working directory, and `session/new`'s `cwd`.
    pub cwd: Option<PathBuf>,
    pub additional_directories: Vec<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The CLI's own word for it, not a runtime mode.
    pub permission_mode: Option<String>,
    /// `session/load` this id. `None` starts a new session.
    pub resume: Option<String>,
    pub instructions: Option<String>,
    pub mcp_server: Option<AcpMcpServer>,
    pub env: Vec<(String, std::ffi::OsString)>,
    /// The program the CLI is run through (`thread.start --launcher`).
    pub launcher: Vec<String>,
    /// Extra arguments after Ferrite's own.
    pub args: Vec<String>,
}

impl AcpConfig {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider,
            program: super::discover::bare_name(provider).into(),
            cwd: None,
            additional_directories: Vec::new(),
            model: None,
            effort: None,
            permission_mode: None,
            resume: None,
            instructions: None,
            mcp_server: None,
            env: Vec::new(),
            launcher: Vec::new(),
            args: Vec::new(),
        }
    }

    fn args(&self) -> Vec<String> {
        (dialect(self.provider).args)(self)
    }
}

#[derive(Debug)]
pub enum AcpSpawnError {
    CliNotFound { provider: Provider, program: String },
    VersionCheckFailed { provider: Provider, detail: String },
    Handshake { provider: Provider, detail: String },
    Io(io::Error),
}

impl std::fmt::Display for AcpSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CliNotFound { provider, program } => write!(
                f,
                "{} CLI not found: `{program}` is not installed or not on PATH",
                provider.cli_name()
            ),
            Self::VersionCheckFailed { provider, detail } => {
                write!(f, "{} CLI version check failed: {detail}", provider.cli_name())
            }
            Self::Handshake { provider, detail } => {
                if ferrite_core::sign_in::signed_out(*provider, detail) {
                    write!(f, "{} is not signed in on this machine: {detail}", provider.cli_name())
                } else {
                    write!(f, "{} did not start a session: {detail}", provider.cli_name())
                }
            }
            Self::Io(error) => write!(f, "io error spawning the CLI: {error}"),
        }
    }
}

impl std::error::Error for AcpSpawnError {}

struct Wire {
    stdin: std::process::ChildStdin,
    next_id: u64,
    pending: HashMap<u64, SyncSender<Result<Value, String>>>,
    /// `session/prompt` ids still waiting for their result, oldest first.
    prompts: VecDeque<u64>,
    /// Prompts queued while a turn is running, oldest first.
    queued: VecDeque<QueuedPrompt>,
    /// A `session/request_permission`'s JSON-RPC id, a number or a string,
    /// its options, and the tool call it gates.
    permissions: HashMap<String, (Value, Vec<Value>, String)>,
    session_id: String,
    /// The `session/load` still open. Until it answers, `session/update`s
    /// replay the conversation the Thread already holds.
    loading: Option<u64>,
    /// The tool call Ferrite refused, until the turn goes on past it. A turn
    /// the agent ends normally while it stands ended on the refusal.
    refused: Option<String>,
}

impl Wire {
    /// The outcome of a turn the agent ended with `reported`.
    fn turn_outcome(&mut self, reported: &TurnOutcome) -> TurnOutcome {
        match (self.refused.take(), reported) {
            (Some(_), TurnOutcome::Completed) => TurnOutcome::Interrupted,
            _ => reported.clone(),
        }
    }
}

pub struct AcpSession {
    provider: Provider,
    dialect: &'static Dialect,
    wire: Arc<Mutex<Wire>>,
    tree: Mutex<Option<ProcessTree>>,
    watcher: Arc<Mutex<Option<Box<dyn SubagentWatcher>>>>,
    events_tx: SyncSender<SessionEvent>,
    events: Receiver<SessionEvent>,
    /// The modes `session/set_mode` takes, as the session listed them.
    live_modes: Vec<String>,
    /// The mode the session started in when only a flag sets it.
    fixed_mode: Option<String>,
}

impl AcpSession {
    pub fn spawn(config: AcpConfig) -> Result<Self, AcpSpawnError> {
        let provider = config.provider;
        let program = ferrite_core::spawn::spawnable_program(&config.program);
        let version = check_version(provider, &program)?;
        let mut command = super::launched(&config.launcher, &program);
        command.args(config.args());
        command.envs(config.env.iter().cloned());
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut tree =
            ProcessTree::spawn(command).map_err(|error| spawn_error(provider, &program, error))?;
        let (stdin, stdout, stderr) = tree.pipes();
        let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
            return Err(AcpSpawnError::Io(io::Error::other("the CLI's pipes were not opened")));
        };
        let wire = Arc::new(Mutex::new(Wire {
            stdin,
            next_id: 1,
            pending: HashMap::new(),
            prompts: VecDeque::new(),
            queued: VecDeque::new(),
            permissions: HashMap::new(),
            session_id: String::new(),
            loading: None,
            refused: None,
        }));
        let (events_tx, events) = sync_channel(EVENT_CHANNEL_CAPACITY);
        let dialect = dialect(provider);
        let router = Arc::new(Mutex::new(activity::Router::new(
            provider,
            dialect.deferred_subagent_watcher,
        )));
        let watcher: Arc<Mutex<Option<Box<dyn SubagentWatcher>>>> = Arc::new(Mutex::new(None));
        let limits = dialect.fetch_limits.map(|fetch| LimitsPoll {
            program: config.program.clone(),
            fetch,
            in_flight: Arc::new(AtomicBool::new(false)),
        });
        let reader_wire = Arc::clone(&wire);
        let reader_router = Arc::clone(&router);
        let reader_watcher = Arc::clone(&watcher);
        let reader_tx = events_tx.clone();
        let reader_limits = limits.clone();
        let trigger_tools = dialect.watcher_trigger_tools;
        let offered_mcp_tools = config
            .mcp_server
            .as_ref()
            .map(|server| server.offered_tools.clone())
            .unwrap_or_default();
        thread::Builder::new()
            .name("ferrite-acp".into())
            .spawn(move || {
                read_stdout(
                    stdout,
                    reader_wire,
                    reader_router,
                    reader_watcher,
                    trigger_tools,
                    offered_mcp_tools,
                    reader_tx,
                    reader_limits,
                )
            })
            .map_err(AcpSpawnError::Io)?;
        thread::Builder::new()
            .name("ferrite-acp-err".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    line.clear();
                }
            })
            .map_err(AcpSpawnError::Io)?;
        let Handshake {
            session_id,
            live_modes,
        } = handshake(&wire, &router, &config, &version, &events_tx)?;
        if let Some(start) = dialect.start_subagent_watcher {
            if let Some(handle) = start(&config, &session_id, Arc::clone(&router), events_tx.clone())
            {
                *lock(&watcher) = Some(handle);
            }
        }
        if let Some(limits) = limits {
            limits.spawn(events_tx.clone());
        }
        let fixed_mode = config.permission_mode.filter(|mode| !live_modes.contains(mode));
        Ok(Self {
            provider,
            dialect,
            wire,
            tree: Mutex::new(Some(tree)),
            watcher,
            events_tx,
            events,
            live_modes,
            fixed_mode,
        })
    }

    pub fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }

    pub fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        // A mode only a start flag sets (`--dangerously-skip-permissions`)
        // cannot be entered or left live (just as Claude hides bypass unless
        // launched in it): offer only the modes `session/set_mode` accepts.
        if let Some(fixed) = &self.fixed_mode {
            let label = self
                .dialect
                .permission_modes
                .iter()
                .find(|(value, _)| *value == fixed)
                .map_or(fixed.as_str(), |(_, label)| *label);
            return vec![PermissionModeChoice {
                value: fixed.clone(),
                label: label.into(),
            }];
        }
        self.dialect
            .permission_modes
            .iter()
            .filter(|(value, _)| {
                !self.dialect.set_mode
                    || self.live_modes.is_empty()
                    || self.live_modes.iter().any(|live| live == value)
            })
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
        self.ack("session/set_model", json!({"sessionId": session_id, "modelId": model}))
    }

    pub fn set_effort(&mut self, effort: Option<&str>) -> io::Result<SettingAck> {
        let Some(effort) = effort else {
            return Ok(super::applied());
        };
        let Some(config_id) = self.dialect.effort_config else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} has no reasoning effort to set", self.provider.cli_name()),
            ));
        };
        let session_id = lock(&self.wire).session_id.clone();
        self.ack(
            "session/set_config_option",
            json!({"sessionId": session_id, "configId": config_id, "value": effort}),
        )
    }

    pub fn supports_control(&self, kind: ControlKind) -> bool {
        kind == ControlKind::SetPermissionMode
            && self.dialect.set_mode
            && self.fixed_mode.is_none()
    }

    pub fn control(&mut self, action: SessionControl) -> io::Result<()> {
        match action {
            SessionControl::SetPermissionMode { mode } if self.dialect.set_mode => {
                let live = self.live_modes.contains(&mode);
                if let Some(fixed) = self.fixed_mode.as_ref().or((!live).then_some(&mode)).cloned() {
                    let _ = self.events_tx.send(SessionEvent::ControlRefused {
                        control: SessionControl::SetPermissionMode { mode },
                        message: format!("{} takes `{fixed}` only when a session starts", self.provider.cli_name()),
                    });
                    return Ok(());
                }
                let session_id = lock(&self.wire).session_id.clone();
                let answer = self.call("session/set_mode", json!({"sessionId": session_id, "modeId": mode}))?;
                let events = self.events_tx.clone();
                thread::Builder::new().name("ferrite-acp-mode".into()).spawn(move || {
                    let _ = events.send(match answer.recv() {
                        Ok(Ok(_)) => SessionEvent::PermissionMode { mode },
                        Ok(Err(message)) => SessionEvent::ControlRefused {
                            control: SessionControl::SetPermissionMode { mode },
                            message,
                        },
                        Err(_) => return,
                    });
                })?;
                Ok(())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} takes no such control", self.provider.cli_name()),
            )),
        }
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        send_prompt(&self.wire, &self.events_tx, text, None)
    }

    pub fn steers(&self) -> bool {
        self.dialect.steers
    }

    pub fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        if self.dialect.steers {
            return send_prompt(&self.wire, &self.events_tx, text, Some(client_id));
        }
        let queued = {
            let mut wire = lock(&self.wire);
            if wire.prompts.is_empty() {
                None
            } else {
                let item = QueuedPrompt {
                    id: client_id.into(),
                    client_id: client_id.into(),
                    text: text.into(),
                };
                wire.queued.push_back(item.clone());
                Some(item)
            }
        };
        if let Some(item) = queued {
            let _ = self
                .events_tx
                .send(SessionEvent::Queue(QueueEvent::Accepted(item)));
            return Ok(());
        }
        send_prompt(&self.wire, &self.events_tx, text, Some(client_id))
    }

    pub fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        let cancelled = {
            let mut wire = lock(&self.wire);
            wire.queued
                .iter()
                .position(|item| item.id == id)
                .map(|at| wire.queued.remove(at))
                .is_some()
        };
        let _ = self
            .events_tx
            .send(SessionEvent::Queue(QueueEvent::Cancelled {
                id: id.into(),
                cancelled,
                error: None,
            }));
        Ok(())
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        let session_id = lock(&self.wire).session_id.clone();
        write_msg(
            &self.wire,
            &json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session_id}}),
        )
    }

    pub fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        let (rpc_id, result) = {
            let mut wire = lock(&self.wire);
            let (rpc_id, options, gated) = wire
                .permissions
                .remove(id)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "that permission request is gone"))?;
            let result = update::permission_result(&options, &answer);
            if update::refuses(&options, &result) {
                wire.refused = Some(gated);
            }
            (rpc_id, result)
        };
        write_msg(&self.wire, &json!({"jsonrpc": "2.0", "id": rpc_id, "result": result}))
    }

    pub fn pid(&self) -> Option<u32> {
        lock(&self.tree).as_ref().map(ProcessTree::pid)
    }

    fn call(&self, method: &str, params: Value) -> io::Result<Receiver<Result<Value, String>>> {
        call(&self.wire, method, params)
    }

    fn ack(&self, method: &str, params: Value) -> io::Result<SettingAck> {
        let rx = self.call(method, params)?;
        let (tx, ack) = sync_channel(1);
        thread::Builder::new()
            .name("ferrite-acp-ack".into())
            .spawn(move || {
                let _ = tx.send(match rx.recv() {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(detail)) => Err(io::Error::other(detail)),
                    Err(_) => Err(io::Error::other("the CLI closed")),
                });
            })?;
        Ok(ack)
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        lock(&self.watcher).take();
        lock(&self.tree).take();
    }
}

struct Handshake {
    session_id: String,
    live_modes: Vec<String>,
}

fn handshake(
    wire: &Arc<Mutex<Wire>>,
    router: &Arc<Mutex<activity::Router>>,
    config: &AcpConfig,
    version: &str,
    events: &SyncSender<SessionEvent>,
) -> Result<Handshake, AcpSpawnError> {
    let provider = config.provider;
    let dialect = dialect(provider);
    let wait = |method: &str, params: Value| {
        call(wire, method, params)
            .map_err(AcpSpawnError::Io)?
            .recv_timeout(HANDSHAKE_TIMEOUT)
            .unwrap_or_else(|_| Err(format!("{method} timed out")))
            .map_err(|detail| AcpSpawnError::Handshake { provider, detail })
    };
    let init = wait("initialize", json!({"protocolVersion": 1, "clientCapabilities": {}}))?;
    let cwd = config
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let mcp_servers = match &config.mcp_server {
        Some(server) => json!([{
            "name": server.name,
            "command": server.command,
            "args": server.args,
            "env": server
                .env
                .iter()
                .map(|(name, value)| json!({"name": name, "value": value}))
                .collect::<Vec<_>>(),
        }]),
        None => json!([]),
    };
    let mut params = json!({"cwd": cwd.display().to_string(), "mcpServers": mcp_servers});
    if let Some(rules) = config.instructions.as_deref().filter(|rules| !rules.is_empty()) {
        params["_meta"] = (dialect.instructions)(rules);
    }
    let method = match &config.resume {
        Some(session_id) => {
            params["sessionId"] = json!(session_id);
            "session/load"
        }
        None => "session/new",
    };
    let created = wait(method, params)?;
    let session_id = created
        .get("sessionId")
        .and_then(Value::as_str)
        .or(config.resume.as_deref())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| AcpSpawnError::Handshake {
            provider,
            detail: "the session response named no session id".into(),
        })?
        .to_string();
    lock(wire).session_id = session_id.clone();
    lock(router).identify_root(&session_id);
    let rows = |result: &Value| {
        let rows = result
            .pointer("/models/availableModels")
            .or_else(|| result.pointer("/_meta/modelState/availableModels"))
            .and_then(Value::as_array);
        (dialect.model_rows)(rows.map(Vec::as_slice).unwrap_or_default())
    };
    let models = match rows(&created) {
        models if models.is_empty() => rows(&init),
        models => models,
    };
    let live_modes: Vec<String> = created
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|mode| mode.get("id")?.as_str().map(str::to_string))
        .collect();
    let reported_mode = created.pointer("/modes/currentModeId").and_then(Value::as_str);
    let model = config
        .model
        .clone()
        .or_else(|| {
            config_option(&created, "model")
                .or_else(|| created.pointer("/models/currentModelId"))
                .or_else(|| init.pointer("/_meta/modelState/currentModelId"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| ferrite_core::models::cli_default_model(provider).into());
    let mode = if dialect.tunes_session {
        if let Some(wanted) = &config.model {
            wait("session/set_model", json!({"sessionId": session_id, "modelId": wanted}))?;
        }
        let ladder = models.iter().find(|row| row.is(&model)).map(|row| &row.efforts);
        if let (Some(effort), Some(config_id)) = (&config.effort, dialect.effort_config) {
            if ladder.is_some_and(|ladder| ladder.contains(effort)) {
                wait(
                    "session/set_config_option",
                    json!({"sessionId": session_id, "configId": config_id, "value": effort}),
                )?;
            }
        }
        let wanted = config.permission_mode.as_deref();
        if let Some(wanted) = wanted.filter(|wanted| live_modes.iter().any(|mode| mode == wanted)) {
            if reported_mode != Some(wanted) {
                wait("session/set_mode", json!({"sessionId": session_id, "modeId": wanted}))?;
            }
        }
        wanted.or(reported_mode)
    } else {
        reported_mode.or(config.permission_mode.as_deref())
    };
    let _ = events.send(SessionEvent::Init {
        session_id: session_id.clone(),
        model,
    });
    let _ = events.send(SessionEvent::Handshake {
        version: version.into(),
        tools: Vec::new(),
    });
    if !models.is_empty() {
        let _ = events.send(SessionEvent::Models { models });
    }
    let commands = update::commands(init.pointer("/_meta/availableCommands"));
    if !commands.is_empty() {
        let _ = events.send(SessionEvent::Commands { commands });
    }
    if let Some(mode) = mode {
        let _ = events.send(SessionEvent::PermissionMode { mode: mode.into() });
    }
    Ok(Handshake {
        session_id,
        live_modes,
    })
}

fn config_option<'a>(created: &'a Value, id: &str) -> Option<&'a Value> {
    created
        .get("configOptions")?
        .as_array()?
        .iter()
        .find(|option| option.get("id").and_then(Value::as_str) == Some(id))?
        .get("currentValue")
}

fn call(wire: &Mutex<Wire>, method: &str, params: Value) -> io::Result<Receiver<Result<Value, String>>> {
    let (tx, rx) = sync_channel(1);
    let id = {
        let mut wire = lock(wire);
        let id = wire.next_id;
        wire.next_id += 1;
        wire.pending.insert(id, tx);
        if method == "session/load" {
            wire.loading = Some(id);
        }
        id
    };
    if let Err(error) = write_msg(
        wire,
        &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
    ) {
        lock(wire).pending.remove(&id);
        return Err(error);
    }
    Ok(rx)
}

#[derive(Clone)]
struct LimitsPoll {
    program: String,
    fetch: fn(&str) -> Option<(Option<RateLimitWindow>, Option<RateLimitWindow>)>,
    in_flight: Arc<AtomicBool>,
}

impl LimitsPoll {
    fn spawn(&self, events: SyncSender<SessionEvent>) {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let program = self.program.clone();
        let fetch = self.fetch;
        let in_flight = Arc::clone(&self.in_flight);
        let _ = thread::Builder::new()
            .name("ferrite-acp-limits".into())
            .spawn(move || {
                let result = fetch(&program);
                in_flight.store(false, Ordering::Release);
                if let Some((five_hour, weekly)) = result {
                    let _ = events.send(SessionEvent::RateLimits { five_hour, weekly });
                }
            });
    }
}

fn send_prompt(
    wire: &Mutex<Wire>,
    events: &SyncSender<SessionEvent>,
    text: &str,
    queued_client_id: Option<&str>,
) -> io::Result<()> {
    let prompt = json!([{"type": "text", "text": text}]);
    let (id, message) = {
        let mut wire = lock(wire);
        let id = wire.next_id;
        wire.next_id += 1;
        wire.prompts.push_back(id);
        let session_id = wire.session_id.clone();
        (
            id,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "session/prompt",
                "params": {"sessionId": session_id, "prompt": prompt},
            }),
        )
    };
    if let Err(error) = write_msg(wire, &message) {
        lock(wire).prompts.retain(|prompt| *prompt != id);
        return Err(error);
    }
    if let Some(client_id) = queued_client_id {
        let _ = events.send(SessionEvent::Queue(QueueEvent::Started {
            client_id: client_id.into(),
            text: Some(text.into()),
            historical: false,
        }));
    }
    let _ = events.send(SessionEvent::RunState {
        state: RunState::Running,
    });
    Ok(())
}

fn drain_queued(wire: &Mutex<Wire>, events: &SyncSender<SessionEvent>, outcome: &TurnOutcome) {
    if !matches!(outcome, TurnOutcome::Completed | TurnOutcome::Interrupted) {
        return;
    }
    let next = {
        let mut wire = lock(wire);
        if !wire.prompts.is_empty() {
            return;
        }
        wire.queued.pop_front()
    };
    let Some(next) = next else {
        return;
    };
    if let Err(error) = send_prompt(wire, events, &next.text, Some(&next.client_id)) {
        let _ = events.send(SessionEvent::Queue(QueueEvent::Failed {
            client_id: next.client_id,
            error: error.to_string(),
        }));
    }
}

fn read_stdout(
    stdout: impl Read,
    wire: Arc<Mutex<Wire>>,
    router: Arc<Mutex<activity::Router>>,
    watcher: Arc<Mutex<Option<Box<dyn SubagentWatcher>>>>,
    trigger_tools: &'static [&'static str],
    offered_mcp_tools: Vec<String>,
    events: SyncSender<SessionEvent>,
    limits: Option<LimitsPoll>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    while let Ok(1..) = super::read_line(&mut reader, &mut line) {
        if let Ok(value) = serde_json::from_slice::<Value>(&line) {
            dispatch(
                &value,
                &wire,
                &router,
                &watcher,
                trigger_tools,
                &offered_mcp_tools,
                &events,
                limits.as_ref(),
            );
        }
    }
}

fn dispatch(
    value: &Value,
    wire: &Mutex<Wire>,
    router: &Mutex<activity::Router>,
    watcher: &Mutex<Option<Box<dyn SubagentWatcher>>>,
    trigger_tools: &'static [&'static str],
    offered_mcp_tools: &[String],
    events: &SyncSender<SessionEvent>,
    limits: Option<&LimitsPoll>,
) {
    let method = value.get("method").and_then(Value::as_str);
    // agy 1.5.23 numbers its own requests with strings ("1").
    let id = value.get("id").filter(|id| id.is_u64() || id.is_string());
    match (method, id) {
        (Some("session/request_permission"), Some(rpc_id)) => {
            let key = rpc_id.as_str().map_or_else(|| rpc_id.to_string(), str::to_string);
            let params = value.get("params").unwrap_or(&Value::Null);
            let options = params.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
            let call = params.get("toolCall").unwrap_or(&Value::Null);
            if update::is_offered_ferrite_mcp_tool(call, offered_mcp_tools) {
                let _ = write_msg(
                    wire,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": rpc_id,
                        "result": update::permission_result(
                            &options,
                            &DecisionAnswer::Allow { input: Value::Null },
                        ),
                    }),
                );
                return;
            }
            let gated = call.get("toolCallId").and_then(Value::as_str).unwrap_or("").to_string();
            lock(wire).permissions.insert(key.clone(), (rpc_id.clone(), options, gated));
            let event = lock(router).observe_permission(&key, params);
            let _ = events.send(event);
        }
        (Some(method), Some(id)) => {
            let _ = write_msg(
                wire,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32601, "message": format!("Ferrite does not implement {method}")},
                }),
            );
        }
        (Some(_), None) => {
            let loading = lock(wire).loading.is_some();
            let decoded = lock(router).observe_notification(value);
            let wake_watcher = decoded.iter().any(|event| {
                matches!(
                    event,
                    SessionEvent::Activity(_) | SessionEvent::TurnEnded { .. }
                )
            }) || value
                .pointer("/params/update/name")
                .and_then(Value::as_str)
                .is_some_and(|name| trigger_tools.contains(&name));
            for mut event in decoded {
                if loading && !matches!(event, SessionEvent::Commands { .. }) {
                    continue;
                }
                let ended = match &mut event {
                    SessionEvent::TurnEnded { outcome, .. } => {
                        let mut wire = lock(wire);
                        if wire.prompts.pop_front().is_none() || !wire.prompts.is_empty() {
                            continue;
                        }
                        *outcome = wire.turn_outcome(outcome);
                        Some(outcome.clone())
                    }
                    SessionEvent::TextDelta { .. } => {
                        lock(wire).refused = None;
                        None
                    }
                    SessionEvent::ToolCompleted { id, is_error: false, .. } => {
                        lock(wire).refused.take_if(|refused| refused != id);
                        None
                    }
                    _ => None,
                };
                let _ = events.send(event);
                if let Some(outcome) = ended {
                    if let Some(limits) = limits {
                        limits.spawn(events.clone());
                    }
                    drain_queued(wire, events, &outcome);
                }
            }
            if wake_watcher {
                if let Some(watcher) = lock(watcher).as_ref() {
                    watcher.wake();
                }
            }
        }
        (None, Some(id)) => {
            let Some(id) = id.as_u64() else {
                return;
            };
            let (prompt, still_running) = {
                let mut wire = lock(wire);
                if wire.loading == Some(id) {
                    wire.loading = None;
                }
                let at = wire.prompts.iter().position(|prompt| *prompt == id);
                let removed = at.map(|at| wire.prompts.remove(at)).is_some();
                (removed, !wire.prompts.is_empty())
            };
            if prompt {
                if !still_running {
                    let outcome = lock(wire).turn_outcome(&update::response_outcome(value));
                    let _ = events.send(SessionEvent::TurnEnded {
                        outcome: outcome.clone(),
                        cost_usd: None,
                    });
                    if let Some(watcher) = lock(watcher).as_ref() {
                        watcher.wake();
                    }
                    if let Some(limits) = limits {
                        limits.spawn(events.clone());
                    }
                    drain_queued(wire, events, &outcome);
                } else if let Some(error) = value.get("error") {
                    let _ = events.send(SessionEvent::Activity(ActivityEvent::MainContent {
                        id: None,
                        event: ExecutionEvent::Notice {
                            text: update::rpc_error_message(error),
                        },
                    }));
                }
            }
            if let Some(waiter) = lock(wire).pending.remove(&id) {
                let _ = waiter.send(match value.get("error") {
                    Some(error) => Err(update::rpc_error_message(error)),
                    None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
                });
            }
        }
        (None, None) => {}
    }
}

fn write_msg(wire: &Mutex<Wire>, value: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    let mut wire = lock(wire);
    wire.stdin.write_all(&line)?;
    wire.stdin.flush()
}

fn check_version(provider: Provider, program: &str) -> Result<String, AcpSpawnError> {
    let output = Command::new(program)
        .arg("--version")
        .no_console_window()
        .agent_environment()
        .output()
        .map_err(|error| spawn_error(provider, program, error))?;
    if !output.status.success() {
        return Err(AcpSpawnError::VersionCheckFailed {
            provider,
            detail: format!("`{program} --version` {}", output.status),
        });
    }
    let reported = String::from_utf8_lossy(&output.stdout);
    super::discover::parser(provider)(&reported)
        .map(|(found, _)| found)
        .ok_or_else(|| AcpSpawnError::VersionCheckFailed {
            provider,
            detail: format!("unrecognised `{program} --version` output: {:?}", reported.trim()),
        })
}

fn spawn_error(provider: Provider, program: &str, error: io::Error) -> AcpSpawnError {
    if error.kind() == io::ErrorKind::NotFound {
        AcpSpawnError::CliNotFound {
            provider,
            program: program.into(),
        }
    } else {
        AcpSpawnError::Io(error)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `grok 1.0.100 (a43f92cc35ed)`, `0.72.0`, or a bare registry version:
/// the first word that starts with a digit.
pub(crate) fn parse_version(reported: &str) -> Option<(String, [u64; 3])> {
    let token = reported
        .split_whitespace()
        .find(|token| token.starts_with(|char: char| char.is_ascii_digit()))?;
    let mut parts = token.split('.');
    let mut version = [0u64; 3];
    for part in &mut version {
        let digits: String = parts.next()?.chars().take_while(char::is_ascii_digit).collect();
        *part = digits.parse().ok()?;
    }
    Some((token.into(), version))
}

#[cfg(test)]
mod tests;

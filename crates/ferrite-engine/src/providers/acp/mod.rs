//! A Session on an Agent Client Protocol CLI: `grok agent stdio` or
//! `agy acp`. One process runs the whole Session: `initialize`, then
//! `session/new` (or `session/load` to resume), then one `session/prompt`
//! per turn on the same stdin, JSON-RPC lines both ways. A reader thread
//! turns what the CLI writes into session events ([`update`]). Dropping
//! the Session stops the process.
//!
//! A restart hands the Session to the Server that replaces this one, the
//! CLI running on (`freeze`, `thaw`): the readers stop at a line boundary,
//! the subagent watcher between scans, and what they and the Session hold
//! travels as `Carried`.
//!
//! What differs between the CLIs is one [`Dialect`] row each, in `grok`
//! and `antigravity`.

pub(crate) mod activity;
pub mod update;

use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use ferrite_core::activity::{ActivityEvent, ExecutionEvent};
use ferrite_core::doorbell;
use ferrite_core::provider::Provider;
use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use ferrite_core::{
    ControlKind, DecisionAnswer, ModelInfo, PermissionModeChoice, QueueEvent, QueuedPrompt,
    RateLimits, RunState, SessionControl, SessionEvent, TurnOutcome,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::handoff::{CliHandoff, Held};
use super::lines::{Lines, Next};
use super::process::Process;
use super::readers::{self, Readers, Reading, Stderr};
use super::{antigravity, grok, SettingAck};

/// How many events a stalled frame may hold before the CLI blocks on its stdout.
const EVENT_CHANNEL_CAPACITY: usize = 1024;
/// A cold `session/new` loads the CLI's MCP servers and plugins first.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);

/// Background observer owned by an [`AcpSession`] for dialects whose subagent
/// transcripts live out-of-band on disk (such as Antigravity's brain tree).
pub(crate) trait SubagentWatcher: Send {
    fn wake(&self);
    /// Stop it between scans, for a freeze: what it has read, written down
    /// to watch on from (`WatchFrom::Parked`). `None` when that cannot be
    /// had: the Session goes on without it.
    fn park(self: Box<Self>) -> Option<Value>;
}

/// Where a subagent watcher starts.
pub(crate) enum WatchFrom<'a> {
    /// A session's start, once the handshake has named it.
    Start {
        config: &'a AcpConfig,
        session_id: &'a str,
    },
    /// Where a freeze parked one (`SubagentWatcher::park`).
    Parked(Value),
}

/// The Session's subagent watcher, which the reader wakes and parks.
type Watcher = Arc<Mutex<Option<Box<dyn SubagentWatcher>>>>;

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
    pub fetch_limits: Option<fn(&str) -> Option<RateLimits>>,
    /// Whether a completed subagent-spawn tool call only launches an async
    /// child whose completion comes from `start_subagent_watcher`.
    pub deferred_subagent_watcher: bool,
    /// Optional out-of-band subagent observer, started once `session_id` is
    /// known, or again where a freeze parked it.
    pub start_subagent_watcher: Option<
        fn(
            WatchFrom<'_>,
            Arc<Mutex<activity::Router>>,
            doorbell::SyncSender<SessionEvent>,
        ) -> Option<Box<dyn SubagentWatcher>>,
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

/// The JSON-RPC conversation with the CLI. A hand-off carries it but for
/// what lives only in this process: the pipe, which the hand-off holds
/// instead, and the answers someone here waits on, which refuse a freeze
/// while any is outstanding (`carriable`).
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Wire {
    /// `None` once handed over: a write then fails.
    #[serde(skip)]
    stdin: Option<ChildStdin>,
    next_id: u64,
    #[serde(skip)]
    pending: HashMap<u64, SyncSender<Result<Value, String>>>,
    /// `session/set_mode` ids still waiting for their result, and the mode
    /// each asks for: the reader announces the answer.
    modes: HashMap<u64, String>,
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

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub struct AcpSession {
    provider: Provider,
    dialect: &'static Dialect,
    /// The CLI with all it starts: dropped, it ends them, unless a freeze
    /// gave it up.
    process: Process,
    wire: Arc<Mutex<Wire>>,
    router: Arc<Mutex<activity::Router>>,
    watcher: Watcher,
    /// What the Session sends its own events on: `None` once it is handed
    /// over.
    events_tx: Option<doorbell::SyncSender<SessionEvent>>,
    events: Receiver<SessionEvent>,
    /// The modes `session/set_mode` takes, as the session listed them.
    live_modes: Vec<String>,
    /// The mode the session started in when only a flag sets it.
    fixed_mode: Option<String>,
    /// The CLI's usage poll, whose answer a freeze waits for.
    limits: Option<LimitsPoll>,
    /// The threads reading the CLI's output, until a freeze joins them.
    readers: Option<Readers<Reader>>,
}

/// What a frozen Session carries beside its process: the conversation, the
/// router, the modes, and where the watcher stopped. Every struct in it
/// fills a field it lacks with its default, so a hand-off an older Server
/// wrote still thaws once a field is added.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Carried {
    wire: Wire,
    /// `None` at spawn, and from a hand-off that lacks it: a fresh one is
    /// made, the router having no default of its own.
    router: Option<activity::Router>,
    live_modes: Vec<String>,
    fixed_mode: Option<String>,
    /// The subagent watcher, as a freeze parked it.
    watcher: Option<Value>,
    /// Stderr read and not yet a line.
    stderr_unread: Vec<u8>,
}

/// What `freeze` wrote down of a Session, read back.
pub(super) fn carried(adapter: &Value) -> io::Result<Carried> {
    Carried::deserialize(adapter).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

impl AcpSession {
    pub fn spawn(config: AcpConfig) -> Result<Self, AcpSpawnError> {
        let provider = config.provider;
        let program = ferrite_core::spawn::spawnable_program(&config.program);
        let version = check_version(provider, &program)?;
        let mut command = ferrite_core::spawn::agent(&program);
        command.args(config.args());
        command.envs(config.env.iter().cloned());
        if let Some(cwd) = &config.cwd {
            command.current_dir(cwd);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (process, (stdin, stdout, stderr)) =
            Process::tree(command).map_err(|error| spawn_error(provider, &program, error))?;
        let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
            return Err(AcpSpawnError::Io(io::Error::other("the CLI's pipes were not opened")));
        };
        let fresh = Carried {
            wire: Wire {
                next_id: 1,
                ..Wire::default()
            },
            ..Carried::default()
        };
        let mut session = Self::run(process, (stdin, stdout, stderr), Vec::new(), fresh, &config)
            .map_err(AcpSpawnError::Io)?;
        let events = session.sender().map_err(AcpSpawnError::Io)?.clone();
        let Handshake {
            session_id,
            live_modes,
        } = handshake(&session.wire, &session.router, &config, &version, &events)?;
        if let Some(start) = session.dialect.start_subagent_watcher {
            let from = WatchFrom::Start {
                config: &config,
                session_id: &session_id,
            };
            *lock(&session.watcher) = start(from, Arc::clone(&session.router), events.clone());
        }
        if let Some(limits) = &session.limits {
            limits.spawn(events);
        }
        session.fixed_mode = config.permission_mode.filter(|mode| !live_modes.contains(mode));
        session.live_modes = live_modes;
        Ok(session)
    }

    /// A Session around the process a frozen one gave up (`freeze`), in
    /// this Server or the one before it: no version check, no spawn, no
    /// `initialize` or `session/new`, no new process group or job. Its
    /// reader starts where the frozen one stopped, and its watcher where
    /// that one had read to. Of `config` only what is this Server's own is
    /// read: the program the usage poll runs and the tools Ferrite's MCP
    /// server offers. A thaw that fails ends the process.
    pub fn thaw(config: AcpConfig, handoff: CliHandoff) -> io::Result<Self> {
        let (process, stdin, stdout, stderr) = Process::adopt(handoff.process);
        if handoff.provider != config.provider {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a {} hand-off is not {}'s", handoff.provider, config.provider),
            ));
        }
        let carried = carried(&handoff.adapter)?;
        let pipes = (stdin.into(), stdout.into(), stderr.into());
        Self::run(process, pipes, handoff.unread, carried, &config)
    }

    /// The Session around `process`, its readers started: from a fresh
    /// `Carried` at spawn, before the handshake, or a frozen Session's at
    /// thaw. Of `config` only the provider, the program the usage poll runs
    /// and the tools Ferrite's MCP server offers are read. Should this
    /// fail, dropping `process` ends it.
    fn run(
        process: Process,
        (stdin, stdout, stderr): (ChildStdin, ChildStdout, ChildStderr),
        unread: Vec<u8>,
        carried: Carried,
        config: &AcpConfig,
    ) -> io::Result<Self> {
        let provider = config.provider;
        let dialect = dialect(provider);
        let stdout = Lines::new(stdout, unread)?;
        // Drained so the CLI never blocks on it; nothing reads the tail.
        let stderr = Stderr::new(stderr, carried.stderr_unread, Arc::default())?;
        let wire = Arc::new(Mutex::new(Wire {
            stdin: Some(stdin),
            ..carried.wire
        }));
        let router = carried
            .router
            .unwrap_or_else(|| activity::Router::new(provider, dialect.deferred_subagent_watcher));
        let router = Arc::new(Mutex::new(router));
        let watcher = Watcher::default();
        let limits = dialect.fetch_limits.map(|fetch| LimitsPoll {
            program: config.program.clone(),
            fetch,
            in_flight: Arc::default(),
        });
        let (sender, events) = doorbell::sync_channel(EVENT_CHANNEL_CAPACITY);
        let reader = Reader {
            lines: stdout,
            line: Vec::new(),
            sender: sender.clone(),
            wire: Arc::clone(&wire),
            router: Arc::clone(&router),
            watcher: Arc::clone(&watcher),
            parked_watcher: carried.watcher,
            dialect,
            offered_mcp_tools: config
                .mcp_server
                .as_ref()
                .map(|server| server.offered_tools.clone())
                .unwrap_or_default(),
            limits: limits.clone(),
        };
        Ok(Self {
            readers: Some(Readers {
                stdout: reader.start(),
                stderr: stderr.start("ferrite-acp-err"),
            }),
            provider,
            dialect,
            process,
            wire,
            router,
            watcher,
            events_tx: Some(sender),
            events,
            live_modes: carried.live_modes,
            fixed_mode: carried.fixed_mode,
            limits,
        })
    }

    /// Whether `freeze` would hand this Session over now
    /// (`Session::freezable`).
    pub fn freezable(&self) -> io::Result<()> {
        self.process.transferable()?;
        carriable(&self.wire, self.limits.as_ref())
    }

    /// Stop at a line boundary and give the process up, running, with all
    /// a turn in flight depends on (`Session::freeze`, which states what
    /// becomes of the events and of a refusal). On Windows a CLI outside a
    /// job is never handed over (`Unsupported`).
    pub fn freeze(&mut self) -> io::Result<CliHandoff> {
        if self.events_tx.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "this Session was handed over already",
            ));
        }
        self.process.transferable()?;
        let (reader, stderr) = readers::stop(
            &mut self.readers,
            &mut self.events,
            EVENT_CHANNEL_CAPACITY,
            || carriable(&self.wire, self.limits.as_ref()),
            |mut reader, stderr, sender| {
                self.events_tx = Some(sender.clone());
                reader.sender = sender;
                Readers {
                    stdout: reader.start(),
                    stderr: stderr.start("ferrite-acp-err"),
                }
            },
        )?;
        let handoff = self.hand_over(reader, stderr)?;
        self.events_tx = None;
        Ok(handoff)
    }

    /// Everything the parked readers and the Session hold, and the process
    /// given up. The Session's state is taken: a failure from here leaves
    /// a Session to end.
    fn hand_over(&mut self, reader: Reader, stderr: Stderr) -> io::Result<CliHandoff> {
        let (stderr, stderr_unread) = stderr.hand_over();
        let (stdin, wire) = {
            let mut wire = lock(&self.wire);
            let stdin = wire.stdin.take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "the CLI's stdin is gone")
            })?;
            (stdin, std::mem::take(&mut *wire))
        };
        let fresh = activity::Router::new(self.provider, self.dialect.deferred_subagent_watcher);
        let carried = Carried {
            wire,
            router: Some(std::mem::replace(&mut *lock(&self.router), fresh)),
            live_modes: self.live_modes.clone(),
            fixed_mode: self.fixed_mode.clone(),
            watcher: reader.parked_watcher,
            stderr_unread,
        };
        let adapter = serde_json::to_value(&carried)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let unread = reader.lines.unread(&reader.line);
        let process = self.process.release(
            Held::from(stdin),
            Held::from(reader.lines.into_pipe()),
            Held::from(stderr),
        )?;
        Ok(CliHandoff {
            provider: self.provider,
            process,
            unread,
            adapter,
        })
    }

    /// What the Session sends its own events on, until it is handed over.
    fn sender(&self) -> io::Result<&doorbell::SyncSender<SessionEvent>> {
        self.events_tx
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "this Session was handed over"))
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

    /// The CLI's usage read (`Dialect::fetch_limits`), answered whatever
    /// it reads. A provider with none cannot read its usage.
    pub fn read_limits(&mut self) -> io::Result<()> {
        let Some(limits) = &self.limits else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} has no usage read", self.provider.cli_name()),
            ));
        };
        limits.read(self.sender()?.clone())
    }

    pub fn control(&mut self, action: SessionControl) -> io::Result<()> {
        match action {
            SessionControl::SetPermissionMode { mode } if self.dialect.set_mode => {
                let live = self.live_modes.contains(&mode);
                if let Some(fixed) = self.fixed_mode.as_ref().or((!live).then_some(&mode)).cloned() {
                    let _ = self.sender()?.send(SessionEvent::ControlRefused {
                        control: SessionControl::SetPermissionMode { mode },
                        message: format!("{} takes `{fixed}` only when a session starts", self.provider.cli_name()),
                    });
                    return Ok(());
                }
                set_mode(&self.wire, mode)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} takes no such control", self.provider.cli_name()),
            )),
        }
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        send_prompt(&self.wire, self.sender()?, text, None)
    }

    pub fn steers(&self) -> bool {
        self.dialect.steers
    }

    pub fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        let events = self.sender()?;
        if self.dialect.steers {
            return send_prompt(&self.wire, events, text, Some(client_id));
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
            let _ = events.send(SessionEvent::Queue(QueueEvent::Accepted(item)));
            return Ok(());
        }
        send_prompt(&self.wire, events, text, Some(client_id))
    }

    pub fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        let events = self.sender()?;
        let cancelled = {
            let mut wire = lock(&self.wire);
            wire.queued
                .iter()
                .position(|item| item.id == id)
                .map(|at| wire.queued.remove(at))
                .is_some()
        };
        let _ = events.send(SessionEvent::Queue(QueueEvent::Cancelled {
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
        Some(self.process.id())
    }

    #[cfg(windows)]
    pub fn job(&self) -> Option<std::os::windows::io::OwnedHandle> {
        self.process.own_job()
    }

    fn ack(&self, method: &str, params: Value) -> io::Result<SettingAck> {
        let rx = call(&self.wire, method, params)?;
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
    /// The watcher stops first; then `process`, dropped, ends the CLI with
    /// all it started, unless a freeze gave it up.
    fn drop(&mut self) {
        lock(&self.watcher).take();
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
    events: &doorbell::SyncSender<SessionEvent>,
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
        let id = wire.take_id();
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

/// Ask the running session for `mode`: the reader announces the answer, as
/// the mode taken or the control refused.
fn set_mode(wire: &Mutex<Wire>, mode: String) -> io::Result<()> {
    let (id, request) = {
        let mut wire = lock(wire);
        let id = wire.take_id();
        let params = json!({"sessionId": wire.session_id, "modeId": mode});
        wire.modes.insert(id, mode);
        (
            id,
            json!({"jsonrpc": "2.0", "id": id, "method": "session/set_mode", "params": params}),
        )
    };
    if let Err(error) = write_msg(wire, &request) {
        lock(wire).modes.remove(&id);
        return Err(error);
    }
    Ok(())
}

/// Refuses (`WouldBlock`) while something only this process can deliver
/// is outstanding: an answer someone here waits on (a setting's), or the
/// usage poll's.
fn carriable(wire: &Mutex<Wire>, limits: Option<&LimitsPoll>) -> io::Result<()> {
    let outstanding = if !lock(wire).pending.is_empty() {
        "a setting change"
    } else if limits.is_some_and(LimitsPoll::running) {
        "a usage poll"
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        format!("{outstanding} is still in flight"),
    ))
}

#[derive(Clone)]
struct LimitsPoll {
    program: String,
    fetch: fn(&str) -> Option<RateLimits>,
    /// Until its answer is sent.
    in_flight: Arc<AtomicBool>,
}

impl LimitsPoll {
    fn spawn(&self, events: doorbell::SyncSender<SessionEvent>) {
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
        let spawned = thread::Builder::new()
            .name("ferrite-acp-limits".into())
            .spawn(move || {
                if let Some(limits) = fetch(&program) {
                    let _ = events.send(SessionEvent::RateLimits(limits));
                }
                in_flight.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.in_flight.store(false, Ordering::Release);
        }
    }

    fn running(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Read once, off this thread, and answer even when nothing was read.
    fn read(&self, events: doorbell::SyncSender<SessionEvent>) -> io::Result<()> {
        let (program, fetch) = (self.program.clone(), self.fetch);
        thread::Builder::new()
            .name("ferrite-acp-usage".into())
            .spawn(move || {
                let limits = fetch(&program).unwrap_or_default();
                let _ = events.send(SessionEvent::RateLimits(limits));
            })
            .map(drop)
    }
}

fn send_prompt(
    wire: &Mutex<Wire>,
    events: &doorbell::SyncSender<SessionEvent>,
    text: &str,
    queued_client_id: Option<&str>,
) -> io::Result<()> {
    let prompt = json!([{"type": "text", "text": text}]);
    let (id, message) = {
        let mut wire = lock(wire);
        let id = wire.take_id();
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

fn drain_queued(
    wire: &Mutex<Wire>,
    events: &doorbell::SyncSender<SessionEvent>,
    outcome: &TurnOutcome,
) {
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

/// The thread reading the CLI's stdout, and all it keeps between lines:
/// what a freeze stops and carries.
struct Reader {
    lines: Lines<ChildStdout>,
    /// The part of a line read when a freeze stopped it.
    line: Vec<u8>,
    sender: doorbell::SyncSender<SessionEvent>,
    wire: Arc<Mutex<Wire>>,
    router: Arc<Mutex<activity::Router>>,
    watcher: Watcher,
    /// The watcher as a freeze parked it, to watch on from.
    parked_watcher: Option<Value>,
    dialect: &'static Dialect,
    /// Tool names served by Ferrite's MCP server: their permission
    /// requests are approved without asking.
    offered_mcp_tools: Vec<String>,
    limits: Option<LimitsPoll>,
}

impl Reader {
    /// Read on a thread of its own, once the watcher a freeze parked
    /// watches again.
    fn start(mut self) -> Reading<Option<Reader>> {
        if let (Some(parked), Some(start)) =
            (self.parked_watcher.take(), self.dialect.start_subagent_watcher)
        {
            let from = WatchFrom::Parked(parked);
            *lock(&self.watcher) = start(from, Arc::clone(&self.router), self.sender.clone());
        }
        Reading::start("ferrite-acp", self.lines.parking(), move || self.run())
    }

    /// Read until the CLI's output ends (`None`) or a freeze stops it (the
    /// reader, its watcher parked).
    fn run(mut self) -> Option<Self> {
        let mut line = std::mem::take(&mut self.line);
        loop {
            match self.lines.next(&mut line) {
                Next::Line => {}
                Next::End => return None,
                Next::Parked => {
                    let watcher = lock(&self.watcher).take();
                    self.parked_watcher = watcher.and_then(|watcher| watcher.park());
                    self.line = line;
                    return Some(self);
                }
            }
            if let Ok(value) = serde_json::from_slice::<Value>(&line) {
                self.take(&value);
            }
        }
    }

    /// Take in one message from the CLI.
    fn take(&self, value: &Value) {
        let Self {
            sender: events,
            wire,
            router,
            watcher,
            offered_mcp_tools,
            limits,
            ..
        } = self;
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
                    .is_some_and(|name| self.dialect.watcher_trigger_tools.contains(&name));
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
                let (prompt, still_running, mode) = {
                    let mut wire = lock(wire);
                    if wire.loading == Some(id) {
                        wire.loading = None;
                    }
                    let at = wire.prompts.iter().position(|prompt| *prompt == id);
                    let removed = at.map(|at| wire.prompts.remove(at)).is_some();
                    (removed, !wire.prompts.is_empty(), wire.modes.remove(&id))
                };
                if let Some(mode) = mode {
                    let _ = events.send(match value.get("error") {
                        None => SessionEvent::PermissionMode { mode },
                        Some(error) => SessionEvent::ControlRefused {
                            control: SessionControl::SetPermissionMode { mode },
                            message: update::rpc_error_message(error),
                        },
                    });
                }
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
}

fn write_msg(wire: &Mutex<Wire>, value: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    let mut wire = lock(wire);
    let stdin = wire
        .stdin
        .as_mut()
        .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "this Session was handed over"))?;
    stdin.write_all(&line)?;
    stdin.flush()
}

fn check_version(provider: Provider, program: &str) -> Result<String, AcpSpawnError> {
    ferrite_core::disk::pump::waits();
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

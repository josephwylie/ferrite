//! Codex provider: the pinned `codex` CLI's app-server spoken over stdio
//! JSON-RPC.
//!
//! Spawn checks the CLI version pin, then completes initialize, skills/list,
//! and thread/start (or thread/resume) before any Session
//! exists: a Codex Session without a thread id cannot say anything, so unlike
//! Claude a failed handshake is a typed spawn error, not a half-alive
//! Session. A reader thread parses stdout lines into SessionEvents on a
//! bounded channel; backpressure is stated and simple: when the channel is
//! full the reader blocks, the pipe fills, and the server stalls — nothing is
//! dropped.
//!
//! A restart hands the Session to the Server that replaces this one, the
//! app-server running on (`freeze`, `thaw`): the readers stop at a line
//! boundary, and what they and the Session hold travels as `Carried`.

mod activity;
mod background;
pub(super) mod catalog;
mod controls;
pub(super) mod discovery;
mod file_search;
pub(crate) mod launch;
mod live_catalogs;
mod questions;
mod queue;
mod requests;
mod rewind;
pub(super) mod wire;
pub(crate) use queue::is_steer_id;

use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use ferrite_core::activity::AgentKey;
use ferrite_core::provider::Provider;
use ferrite_core::{ControlKind, DecisionAnswer, PermissionModeChoice, SessionControl, SessionEvent};

use super::handoff::{self, CliHandoff, Held};
use super::lines::{Lines, Next};
use super::outbox::{names_files, write_line, Outbox};
use super::process::{self, Process};
use super::readers::{self, send, settled_stderr, Gone, Owing, Readers, Reading, Stderr, StderrTail};
use super::{FileSearchReply, ForkAck, ForkRequest, RewindAck, RewindRequest};

use wire::ThreadHandshake;

/// Minimum `codex` CLI version for the app-server wire the fixtures record.
/// Vendor releases below this break loudly at spawn, not weirdly mid-turn.
pub const CODEX_CLI_MIN_VERSION: [u64; 3] = [0, 149, 1];

/// Soft ceiling: Ferrite is proven against the 0.x wire, and a new major may
/// be a new protocol until someone re-runs the fixture captures against it.
/// A 1.x CLI still spawns, with an untested warning (see the Claude ceiling).
pub const CODEX_CLI_TESTED_BELOW: [u64; 3] = [1, 0, 0];

/// The window as it is shown to operators.
const MIN_VERSION_DISPLAY: &str = "0.149.1";
const TESTED_BELOW_DISPLAY: &str = "1.0.0";

/// One frame of UI drains far less than this; the depth exists so a stalled
/// frame throttles the server instead of losing its output.
const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Local protocol initialization and skill discovery should answer promptly.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Creating or resuming a thread also waits for model discovery and MCP
/// startup. Their network timeouts can outlast the local handshake budget;
/// allow the same process to finish rather than killing a recoverable start.
const THREAD_START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a resume keeps retrying past the thread's previous writer, and
/// how often. A quitting Ferrite's app-server exits within a fraction of a
/// second of losing its stdin; the budget covers a slow one.
const WRITER_CONFLICT_BUDGET: Duration = Duration::from_secs(10);
const WRITER_CONFLICT_RETRY: Duration = Duration::from_millis(500);

/// The app-server's thread-store refusal: another process holds the
/// thread's writer lock (`~/.codex/thread-writer-locks`), which it
/// releases only by exiting.
fn is_writer_conflict(detail: &str) -> bool {
    detail.contains("already has an active writer")
}

/// A resume can emit turn notifications before its response identifies Main.
/// Bound those candidates; overflow stays non-interruptible until new evidence.
const EARLY_TURN_THREAD_LIMIT: usize = 64;

/// The skill catalog request id. Sent after initialize and completed before
/// thread/start, retaining the existing protocol ids for response routing.
const SKILLS_REQUEST_ID: u64 = 3;

/// And the one after it: the model/list the picker's rows come from. Sent
/// after the thread is up rather than between initialize and thread/start
/// so the handshake's own ids (1, 2) stay what every committed capture
/// answers.
const MODELS_REQUEST_ID: u64 = 4;

/// How to spawn a Codex Session.
#[derive(Debug, Clone)]
pub struct CodexConfig {
    /// Program to exec. Tests point this at a stub binary.
    pub program: String,
    /// Working directory for the thread (the Thread's workspace binding),
    /// passed in thread/start rather than inherited from the process.
    pub cwd: Option<PathBuf>,
    /// Project roots added to workspace-write turns without changing `cwd`.
    pub additional_directories: Vec<PathBuf>,
    /// Model override passed through in thread/start.
    pub model: Option<String>,
    /// Reasoning effort (`"low"` … `"xhigh"`, `"max"`, `"ultra"` where the
    /// model takes it), passed on turn/start. `None` leaves the server's own
    /// default; `capabilities().reasoning_effort` reports that default.
    pub effort: Option<String>,
    /// Approval posture for this Thread (`"untrusted"`, `"on-request"`,
    /// `"never"`). `None` leaves the server's own configuration alone — which
    /// on a machine configured to never ask means no Decision will ever
    /// arrive. `capabilities().approval_policy` reports what took effect.
    pub approval_policy: Option<String>,
    /// Sandbox for tool runs (`"read-only"`, `"workspace-write"`,
    /// `"danger-full-access"`). `None` keeps the server's configuration;
    /// `capabilities().sandbox` reports what took effect.
    pub sandbox: Option<String>,
    /// Resume this provider-native thread id (from a previous Session's
    /// `Init`) instead of starting a fresh thread: the server reloads the
    /// conversation from its own rollout files.
    pub resume: Option<String>,
    /// Ferrite's own `show_visual` tool (`ferrite_core::visual`): the operator's
    /// level and the app's renderer. `None`, or Off, offers nothing. Codex
    /// fixes a thread's tools when it starts — a resumed thread keeps the
    /// tool (and description) it began with — so the level only shapes new
    /// threads; the renderer still answers a resumed thread's calls.
    pub visuals: Option<ferrite_core::visual::Visuals>,
    /// Trusted browser capability bound to this Session's Thread.
    pub browser: Option<ferrite_core::browser::ThreadClient>,
    /// A Worker's or Coordinator's Factory tools, bound to its Thread.
    pub api_tools: Option<crate::api::tools::ThreadTools>,
    /// What Ferrite tells this Session beyond the operator's words, as the
    /// thread's developer instructions: never a message in its transcript.
    pub instructions: Option<String>,
    /// Ferrite's caller context for the agent (`api::caller_environment`):
    /// set over whatever the CLI inherited.
    pub env: Vec<(String, std::ffi::OsString)>,
    /// Extra arguments to `codex app-server`: what `launch::from_tui_args`
    /// leaves of a Thread's launch arguments, a `-c key=value` override,
    /// say.
    pub args: Vec<String>,
    /// How long spawn waits for each local handshake step, `initialize`
    /// and `skills/list`: five seconds, shorter in a test.
    pub handshake_timeout: Duration,
}

impl Default for CodexConfig {
    fn default() -> Self {
        Self {
            program: "codex".into(),
            cwd: None,
            additional_directories: Vec::new(),
            model: None,
            effort: None,
            approval_policy: None,
            sandbox: None,
            resume: None,
            visuals: None,
            browser: None,
            api_tools: None,
            instructions: None,
            env: Vec::new(),
            args: Vec::new(),
            handshake_timeout: HANDSHAKE_TIMEOUT,
        }
    }
}

/// Spawn failed before a Session existed.
#[derive(Debug)]
pub enum CodexSpawnError {
    /// The CLI program was not found on this machine.
    CliNotFound {
        program: String,
    },
    /// The CLI is older than the pin. The operator upgrades the CLI.
    CliVersionUnmet {
        found: String,
        required: &'static str,
    },
    /// `--version` ran but produced nothing parseable.
    VersionCheckFailed {
        detail: String,
    },
    /// The server did not complete the initialize/thread-start handshake: it
    /// answered with an error, answered nonsense, exited, or timed out. A
    /// Session with no thread cannot speak, so this fails spawn instead of
    /// handing back something mute.
    HandshakeFailed {
        detail: String,
    },
    Io(io::Error),
}

impl std::fmt::Display for CodexSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CodexSpawnError::CliNotFound { program } => {
                write!(f, "codex CLI not found: `{program}`")
            }
            CodexSpawnError::CliVersionUnmet { found, required } => {
                write!(
                    f,
                    "codex CLI {found} is older than the pinned minimum {required}; \
                     upgrade the CLI"
                )
            }
            CodexSpawnError::VersionCheckFailed { detail } => {
                write!(f, "codex CLI version check failed: {detail}")
            }
            CodexSpawnError::HandshakeFailed { detail } => {
                write!(f, "codex app-server handshake failed: {detail}")
            }
            CodexSpawnError::Io(e) => write!(f, "io error spawning codex CLI: {e}"),
        }
    }
}

impl std::error::Error for CodexSpawnError {}

/// What the thread/start response answered: feature detection, so a Pane
/// never offers what this install cannot do. Every field is the server's own
/// word — Codex has no dollar cost, no thinking stream, no input-editing on
/// approvals, and nothing here pretends otherwise.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodexCapabilities {
    /// The model actually serving the thread.
    pub model: String,
    /// Which backend serves it (`"openai"`, or a configured alternative).
    pub model_provider: String,
    /// The approval policy in force. `"never"` means no Decision will ever
    /// arrive; every other value means they can.
    pub approval_policy: String,
    /// The sandbox policy's own tag: `"readOnly"`, `"workspaceWrite"` or
    /// `"dangerFullAccess"`.
    pub sandbox: String,
    /// The reasoning effort in force, when the server states one.
    pub reasoning_effort: Option<String>,
}

/// A live Codex Session: one app-server process serving one Thread.
pub struct CodexSession {
    shared: Shared,
    events: Receiver<SessionEvent>,
    capabilities: CodexCapabilities,
    thread_id: String,
    model: String,
    model_override: Option<String>,
    effort: Option<String>,
    /// The thread's cwd, kept for resolving `@path` mention tokens.
    cwd: Option<PathBuf>,
    additional_directories: Vec<PathBuf>,
    sandbox: Option<String>,
    next_request_id: u64,
    /// The threads reading the server's output, until a freeze joins them.
    readers: Option<Readers<Reader>>,
    /// Given up to a hand-off (`freeze`): it writes nothing, and dropping
    /// it ends nothing.
    frozen: bool,
}

/// What the Session shares with the thread reading the server's stdout.
#[derive(Clone)]
struct Shared {
    /// The Session's whole process tree. An npm `.cmd` install makes the
    /// child cmd.exe with the real CLI beneath it; the job is how kill
    /// reaches the CLI and how the watchdog learns which pid to meter.
    process: Arc<Mutex<Process>>,
    /// Held open for the life of the Session: closing it ends the Session,
    /// so multi-turn depends on this staying alive.
    stdin: Arc<Mutex<ChildStdin>>,
    /// What the Session itself writes there.
    outbox: Outbox<ChildStdin>,
    stderr_tail: Arc<Mutex<StderrTail>>,
    models: Arc<Mutex<Vec<ferrite_core::ModelInfo>>>,
    /// Ordinary host requests and Main's native interrupt target. Child turns
    /// must never become this Session's interrupt target.
    requests: Arc<Mutex<requests::Requests>>,
    controls: Arc<Mutex<controls::Controls>>,
    /// The server's skills, filled by the reader from the skills/list answer
    /// (#23). `send` translates a leading `/name` against this list into the
    /// typed skill item — slash text is never intercepted server-side.
    skills: Arc<Mutex<Vec<ferrite_core::SessionCommand>>>,
    question_replies: Arc<Mutex<questions::Replies>>,
    native_questions: Arc<Mutex<questions::NativeRequests>>,
    file_search: Arc<Mutex<file_search::Requests>>,
    queue: Arc<Mutex<queue::Queue>>,
    rewinds: Arc<Mutex<rewind::Rewinds>>,
    /// Answers to Ferrite's own tools still owed to the server, worked out
    /// off the reader (`wire::answer_visual` and its kind).
    owed: Owing,
}

impl Shared {
    /// Refuses (`WouldBlock`) while an answer is outstanding that only this
    /// process can deliver: one a channel here waits on, or one the server
    /// waits on from a thread here.
    fn carriable(&self) -> io::Result<()> {
        let outstanding = if lock(&self.file_search).searching() {
            "a file search"
        } else if lock(&self.rewinds).pending() {
            "a rewind or a fork"
        } else if self.owed.any() {
            "a tool's answer"
        } else if self.outbox.busy() {
            "a prompt's file"
        } else {
            return Ok(());
        };
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("{outstanding} is still in flight"),
        ))
    }
}

/// What a frozen Session carries beside its process: the state a turn in
/// flight depends on, the Session's own and its reader's. What only a
/// channel can deliver is never here: a freeze refuses while any is
/// outstanding (`Shared::carriable`). Every struct in it fills a field it
/// lacks with its default, so a hand-off an older Server wrote still thaws
/// once a field is added.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Carried {
    capabilities: CodexCapabilities,
    thread_id: String,
    model: String,
    model_override: Option<String>,
    effort: Option<String>,
    cwd: Option<PathBuf>,
    additional_directories: Vec<PathBuf>,
    sandbox: Option<String>,
    next_request_id: u64,
    models: Vec<ferrite_core::ModelInfo>,
    requests: requests::Requests,
    controls: controls::Controls,
    skills: Vec<ferrite_core::SessionCommand>,
    question_replies: questions::Replies,
    native_questions: questions::NativeRequests,
    file_search: file_search::Requests,
    queue: queue::Queue,
    rewinds: rewind::Rewinds,
    stderr: StderrTail,
    /// Stderr read and not yet a line of the tail.
    stderr_unread: Vec<u8>,
    activity: activity::Router,
    turns: MainTurnTracker,
    catalogs: live_catalogs::Catalogs,
    background: background::BackgroundTerminals,
}

/// What `freeze` wrote down of a Session, read back.
pub(super) fn carried(adapter: &serde_json::Value) -> io::Result<Carried> {
    Carried::deserialize(adapter).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

impl CodexSession {
    /// Version-check the CLI, spawn its app-server, and hold the handshake:
    /// initialize, initialized, then thread/start — or thread/resume when the
    /// config names a thread to pick back up.
    pub fn spawn(config: CodexConfig) -> Result<Self, CodexSpawnError> {
        // On Windows an npm install is a `codex.cmd` shim a bare name
        // cannot exec; everything spawns through the resolved answer.
        let program = ferrite_core::spawn::spawnable_program(&config.program);
        check_version(&program)?;

        // A resume can meet the thread's previous writer still alive: the
        // app-server of a Ferrite that is quitting, whose lock leaves with
        // it a moment later. The server refuses ("already has an active
        // writer") rather than waits, so the wait is here — a fresh server
        // per try, since a refused resume does not leave one worth keeping.
        let mut waited = Duration::ZERO;
        loop {
            match Self::spawn_once(&program, &config) {
                Err(CodexSpawnError::HandshakeFailed { detail })
                    if is_writer_conflict(&detail) && waited < WRITER_CONFLICT_BUDGET =>
                {
                    thread::sleep(WRITER_CONFLICT_RETRY);
                    waited += WRITER_CONFLICT_RETRY;
                }
                result => return result,
            }
        }
    }

    fn spawn_once(program: &str, config: &CodexConfig) -> Result<Self, CodexSpawnError> {
        ferrite_core::disk::pump::waits();
        let mut command = ferrite_core::spawn::agent(program);
        command
            .arg("app-server")
            .args(&config.args)
            .envs(config.env.iter().cloned());
        if let Some(cwd) = &config.cwd {
            // The thread's cwd travels in thread/start; the process gets the
            // same one so anything the server resolves against itself agrees.
            command.current_dir(cwd);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| spawn_error(program, e))?;

        // Into the job as CreateProcess returns — in practice before a
        // `.cmd` shim's cmd.exe has executed a line, though nothing suspends
        // the child, so a CLI it somehow started first would sit outside the
        // job (accepted residual risk; airtight needs CREATE_SUSPENDED,
        // which std does not expose). A Session whose kill cannot work is
        // refused.
        #[cfg(windows)]
        let job =
            ferrite_core::job::Job::assign_or_reap(&mut child).map_err(CodexSpawnError::Io)?;

        let stdin = child.stdin.take().expect("stdin was piped");
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        #[cfg(windows)]
        let process = Process::spawned(child, job);
        #[cfg(unix)]
        let process = Process::spawned(child);

        let fresh = Carried {
            effort: config.effort.clone(),
            cwd: config.cwd.clone(),
            additional_directories: config.additional_directories.clone(),
            sandbox: config.sandbox.clone(),
            next_request_id: 1,
            catalogs: live_catalogs::Catalogs::new(config.cwd.as_deref()),
            ..Carried::default()
        };
        let (steps, handshake) = sync_channel(2);
        let (skills_sender, skills_ready) = sync_channel(1);
        let opening = Handshake {
            steps,
            awaiting: 1,
            resumed: config.resume.is_some(),
        };
        let mut session = Self::run(
            process,
            (stdin, stdout, stderr),
            Vec::new(),
            fresh,
            config,
            Some(opening),
            Some(skills_sender),
        )
        .map_err(CodexSpawnError::Io)?;

        // The handshake, in the server's required order. A failed one must
        // not leak a live process: end it and fold whatever it said on
        // stderr into the explanation.
        session
            .handshake(config, &handshake, &skills_ready)
            .map_err(|detail| {
                let shared = &session.shared;
                lock(&shared.process).end();
                let stderr = settled_stderr(&shared.stderr_tail);
                CodexSpawnError::HandshakeFailed {
                    detail: if stderr.is_empty() {
                        detail
                    } else {
                        format!("{detail}\nstderr: {}", stderr.join("\n"))
                    },
                }
            })?;
        // Request 3 was completed during startup, before thread creation.
        let skills_id = session.take_request_id();
        debug_assert_eq!(skills_id, SKILLS_REQUEST_ID);
        lock(&session.shared.file_search).configure(&session.thread_id);
        // And the model menu (#25), answered the same way and announced as
        // `SessionEvent::Models`; a server without the method, or one that
        // never answers, just leaves the picker on the fallback catalog.
        let id = session.take_request_id();
        debug_assert_eq!(id, MODELS_REQUEST_ID);
        let _ = session.write_line(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "model/list",
            "params": {},
        }));
        let request = lock(&session.shared.queue).initialize(&session.thread_id);
        let _ = session.write_line(&request);
        Ok(session)
    }

    /// A Session around the process a frozen one gave up (`freeze`), in
    /// this Server or the one before it: no version check, no spawn, no
    /// handshake, no new job. Its reader starts where the frozen one
    /// stopped. Of `config` only what is this Server's own is read: the
    /// visuals, the browser and the Thread's tools. A thaw that fails ends
    /// the process.
    pub fn thaw(config: CodexConfig, handoff: CliHandoff) -> io::Result<Self> {
        let (process, stdin, stdout, stderr) = Process::adopt(handoff.process);
        if handoff.provider != Provider::Codex {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a {} hand-off is not Codex's", handoff.provider),
            ));
        }
        let carried = carried(&handoff.adapter)?;
        let pipes = (stdin.into(), stdout.into(), stderr.into());
        Self::run(process, pipes, handoff.unread, carried, &config, None, None)
    }

    /// The Session around `process`, its readers started: from a fresh
    /// `Carried` at spawn, with the handshake still to answer, or a frozen
    /// Session's at thaw. Of `config` only the visuals, the browser and the
    /// Thread's tools are read. Should this fail, dropping `process` ends
    /// it.
    fn run(
        process: Process,
        pipes: (ChildStdin, ChildStdout, ChildStderr),
        unread: Vec<u8>,
        carried: Carried,
        config: &CodexConfig,
        handshake: Option<Handshake>,
        skills_ready: Option<SyncSender<Result<(), String>>>,
    ) -> io::Result<Self> {
        let (mut session, reader, stderr) =
            Self::open(process, pipes, unread, carried, config, handshake, skills_ready)?;
        session.readers = Some(Readers {
            stdout: reader.start(),
            stderr: stderr.start("ferrite-codex-err"),
        });
        Ok(session)
    }

    /// `run`, its readers not yet started.
    fn open(
        process: Process,
        (stdin, stdout, stderr): (ChildStdin, ChildStdout, ChildStderr),
        unread: Vec<u8>,
        carried: Carried,
        config: &CodexConfig,
        handshake: Option<Handshake>,
        skills_ready: Option<SyncSender<Result<(), String>>>,
    ) -> io::Result<(Self, Reader, Stderr)> {
        let stdout = Lines::new(stdout, unread)?;
        let stderr_tail = Arc::new(Mutex::new(carried.stderr));
        let stderr = Stderr::new(stderr, carried.stderr_unread, Arc::clone(&stderr_tail))?;
        let stdin = Arc::new(Mutex::new(stdin));
        let shared = Shared {
            process: Arc::new(Mutex::new(process)),
            outbox: Outbox::new(Arc::clone(&stdin)),
            stdin,
            stderr_tail,
            models: Arc::new(Mutex::new(carried.models)),
            requests: Arc::new(Mutex::new(carried.requests)),
            controls: Arc::new(Mutex::new(carried.controls)),
            skills: Arc::new(Mutex::new(carried.skills)),
            question_replies: Arc::new(Mutex::new(carried.question_replies)),
            native_questions: Arc::new(Mutex::new(carried.native_questions)),
            file_search: Arc::new(Mutex::new(carried.file_search)),
            queue: Arc::new(Mutex::new(carried.queue)),
            rewinds: Arc::new(Mutex::new(carried.rewinds)),
            owed: Owing::default(),
        };
        let (sender, events) = ferrite_core::doorbell::sync_channel(EVENT_CHANNEL_CAPACITY);
        let reader = Reader {
            lines: stdout,
            line: Vec::new(),
            sender,
            shared: shared.clone(),
            handshake,
            skills_ready,
            activity: carried.activity,
            turns: carried.turns,
            catalogs: carried.catalogs,
            background: carried.background,
            visuals: config.visuals.clone(),
            browser: config.browser.clone(),
            api_tools: config.api_tools.clone(),
        };
        let session = Self {
            readers: None,
            shared,
            events,
            capabilities: carried.capabilities,
            thread_id: carried.thread_id,
            model: carried.model,
            model_override: carried.model_override,
            effort: carried.effort,
            cwd: carried.cwd,
            additional_directories: carried.additional_directories,
            sandbox: carried.sandbox,
            next_request_id: carried.next_request_id,
            frozen: false,
        };
        Ok((session, reader, stderr))
    }

    /// Whether `freeze` would hand this Session over now
    /// (`Session::freezable`).
    pub fn freezable(&self) -> io::Result<()> {
        self.shared.carriable()
    }

    /// Stop at a line boundary and give the process up, running, with all
    /// a turn in flight depends on (`Session::freeze`, which states what
    /// becomes of the events and of a refusal).
    pub fn freeze(&mut self) -> io::Result<CliHandoff> {
        if self.frozen {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "this Session was handed over already",
            ));
        }
        let (reader, stderr) = readers::stop(
            &mut self.readers,
            &mut self.events,
            EVENT_CHANNEL_CAPACITY,
            || self.shared.carriable(),
            |mut reader, stderr, sender| {
                reader.sender = sender;
                Readers {
                    stdout: reader.start(),
                    stderr: stderr.start("ferrite-codex-err"),
                }
            },
        )?;
        let handoff = self.hand_over(reader, stderr)?;
        self.frozen = true;
        Ok(handoff)
    }

    /// Everything the parked readers and the Session hold, and the process
    /// given up. The Session's state is taken: a failure from here leaves
    /// a Session to end.
    fn hand_over(&mut self, reader: Reader, stderr: Stderr) -> io::Result<CliHandoff> {
        let shared = &self.shared;
        let (stderr, stderr_unread) = stderr.hand_over();
        let carried = Carried {
            capabilities: self.capabilities.clone(),
            thread_id: self.thread_id.clone(),
            model: self.model.clone(),
            model_override: self.model_override.clone(),
            effort: self.effort.clone(),
            cwd: self.cwd.clone(),
            additional_directories: self.additional_directories.clone(),
            sandbox: self.sandbox.clone(),
            next_request_id: self.next_request_id,
            models: std::mem::take(&mut *lock(&shared.models)),
            requests: std::mem::take(&mut *lock(&shared.requests)),
            controls: std::mem::take(&mut *lock(&shared.controls)),
            skills: std::mem::take(&mut *lock(&shared.skills)),
            question_replies: std::mem::take(&mut *lock(&shared.question_replies)),
            native_questions: std::mem::take(&mut *lock(&shared.native_questions)),
            file_search: std::mem::take(&mut *lock(&shared.file_search)),
            queue: std::mem::take(&mut *lock(&shared.queue)),
            rewinds: std::mem::take(&mut *lock(&shared.rewinds)),
            stderr: std::mem::take(&mut *lock(&shared.stderr_tail)),
            stderr_unread,
            activity: reader.activity,
            turns: reader.turns,
            catalogs: reader.catalogs,
            background: reader.background,
        };
        let adapter = serde_json::to_value(&carried)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let unread = reader.lines.unread(&reader.line);
        let stdin = handoff::duplicate(&*lock(&shared.stdin))?;
        let process = lock(&shared.process).release(
            stdin,
            Held::from(reader.lines.into_pipe()),
            Held::from(stderr),
        )?;
        Ok(CliHandoff {
            provider: Provider::Codex,
            process,
            unread,
            adapter,
        })
    }

    fn handshake(
        &mut self,
        config: &CodexConfig,
        steps: &Receiver<Result<HandshakeStep, String>>,
        skills_ready: &Receiver<Result<(), String>>,
    ) -> Result<(), String> {
        // Ids 1 and 2 by construction — the reader correlates exactly these,
        // and the committed captures use the same sequence so replayed
        // responses answer the session's own requests.
        let id = self.take_request_id();
        debug_assert_eq!(id, 1);
        self.write_line(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {"capabilities":{"experimentalApi":true}, "clientInfo": {"name": "ferrite", "version": env!("CARGO_PKG_VERSION")}},
        }))
        .map_err(|e| format!("could not write initialize: {e}"))?;
        match await_step(steps, "initialize", config.handshake_timeout)? {
            HandshakeStep::Initialized => {}
            HandshakeStep::Thread(_) => return Err("thread answered before initialize".into()),
        }
        // Nothing in the initialize response is acted on — it names the
        // server's home and user agent — but the protocol requires the
        // acknowledgement before any thread traffic.
        self.write_line(&serde_json::json!({"jsonrpc": "2.0", "method": "initialized"}))
            .map_err(|e| format!("could not write initialized: {e}"))?;

        // Skills are invocation metadata, not an optional decoration. Resolve
        // them before thread/start so resumed history cannot block discovery
        // behind the bounded event stream, and first send is always ready.
        let mut params = serde_json::json!({});
        if let Some(cwd) = &config.cwd {
            params["cwds"] = serde_json::json!([cwd]);
        }
        self.write_line(&serde_json::json!({
            "jsonrpc": "2.0", "id": SKILLS_REQUEST_ID,
            "method": "skills/list", "params": params,
        }))
        .map_err(|error| format!("could not request skills: {error}"))?;
        skills_ready
            .recv_timeout(config.handshake_timeout)
            .map_err(|error| format!("skills/list did not complete: {error}"))??;

        let id = self.take_request_id();
        // A resume asks for metadata and live state only: full-history
        // hydration is deprecated (0.153 answers it with a
        // `deprecationNotice`), and the Thread's transcript is the store's
        // to replay. Main's history is paged afterwards, for discovery.
        let (method, mut params) = match &config.resume {
            Some(thread_id) => (
                "thread/resume",
                serde_json::json!({"threadId": thread_id, "excludeTurns": true}),
            ),
            None => ("thread/start", serde_json::json!({})),
        };
        if let Some(cwd) = &config.cwd {
            params["cwd"] = serde_json::json!(cwd.display().to_string());
        }
        if let Some(model) = &config.model {
            params["model"] = serde_json::json!(model);
        }
        if let Some(policy) = &config.approval_policy {
            params["approvalPolicy"] = serde_json::json!(policy);
        }
        if let Some(sandbox) = &config.sandbox {
            params["sandbox"] = serde_json::json!(sandbox);
        }
        wire::offer_visuals(
            &mut params,
            config.visuals.as_ref(),
            config.resume.is_none(),
        );
        wire::offer_instructions(&mut params, config.instructions.as_deref());
        wire::offer_browser(
            &mut params,
            config.browser.as_ref(),
            config.resume.is_none(),
        );
        wire::offer_api_tools(
            &mut params,
            config.api_tools.as_ref(),
            config.resume.is_none(),
        );
        // Capture the CLI's default independently of Ferrite's override;
        // turn/start carries the chosen effort.
        self.write_line(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(|e| format!("could not write {method}: {e}"))?;
        match await_step(steps, method, THREAD_START_TIMEOUT)? {
            HandshakeStep::Thread(thread) => {
                self.thread_id = thread.thread_id;
                self.model = thread.model;
                self.capabilities = thread.capabilities;
                Ok(())
            }
            HandshakeStep::Initialized => Err("initialize answered twice".into()),
        }
    }

    /// Set effort on the existing thread's next turn. Omitting effort after
    /// an override retains it, so Default must name the server's default.
    pub fn set_effort(&mut self, effort: Option<&str>) -> io::Result<()> {
        let effort = match effort {
            Some(effort) => effort.to_string(),
            None => self
                .capabilities
                .reasoning_effort
                .clone()
                .or_else(|| {
                    lock(&self.shared.models)
                        .iter()
                        .find(|row| {
                            let model = self.model_override.as_deref().unwrap_or(&self.model);
                            row.value == model || row.resolved.as_deref() == Some(model)
                        })
                        .and_then(|row| row.default_effort.clone())
                })
                .ok_or_else(|| io::Error::other("Codex has not reported its default effort"))?,
        };
        self.effort = Some(effort);
        Ok(())
    }

    /// Select a model for the next turn on this thread. The app-server keeps
    /// the process and thread alive; the choice travels on `turn/start`.
    pub fn set_model(&mut self, model: Option<&str>) -> io::Result<()> {
        let Some(model) = model else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Codex cannot restore an unknown default model",
            ));
        };
        self.model_override = Some(model.to_string());
        Ok(())
    }

    /// Send one user prompt; the server starts a turn on the Session's thread.
    ///
    /// The text is translated to typed input items first (#23): a leading
    /// `/name` naming a listed skill rides as a `{"type":"skill"}` item and
    /// `@path` tokens naming real files ride as `{"type":"mention"}` items —
    /// the server never intercepts slash text, so this seam is where the
    /// Composer's picks become real.
    /// Input written while Main is busy. With a turn running it steers that
    /// turn — the server folds it in at the next tool boundary, as the
    /// Codex CLI's Enter does — and otherwise it joins the after-turn queue.
    pub fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        self.running()?;
        if !lock(&self.shared.queue).supported {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Codex has not confirmed native queue support",
            ));
        }
        let client_id = client_id.to_owned();
        self.write_prompt(text, move |shared, input| {
            let turn = lock(&shared.requests).current_turn.clone();
            let mut queue = lock(&shared.queue);
            match turn {
                Some(turn) => queue.steer(&client_id, input, &turn),
                None => queue.add(&client_id, input),
            }
        })
    }

    pub fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        let request = lock(&self.shared.queue).delete(id)?;
        self.write_line(&request)
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        self.start_turn(None, text)
    }

    /// Send one prompt under Ferrite's `id`, which its `userMessage` keeps
    /// as `clientId`: how a rewind or a fork finds the prompt's turn.
    pub fn send_as(&mut self, id: &str, text: &str) -> io::Result<()> {
        self.start_turn(Some(id), text)
    }

    fn start_turn(&mut self, id: Option<&str>, text: &str) -> io::Result<()> {
        self.running()?;
        // The Pane makes its own compact preview; request the detailed
        // provider summary so expanding it can reveal additional text.
        let mut params =
            serde_json::json!({"threadId": self.thread_id, "summary": "detailed"});
        if let Some(id) = id {
            params["clientUserMessageId"] = serde_json::json!(id);
        }
        if let Some(effort) = &self.effort {
            params["effort"] = serde_json::json!(effort);
        }
        if let Some(model) = &self.model_override {
            params["model"] = serde_json::json!(model);
        }
        self.apply_project_roots(&mut params);
        let id = self.take_request_id();
        lock(&self.shared.requests).start(id)?;
        let result = self.write_prompt(text, move |_, input| {
            params["input"] = input;
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "turn/start", "params": params})
        });
        if result.is_err() {
            lock(&self.shared.requests).discard(id);
        }
        result
    }

    /// Cut the conversation back to before the prompt `request` names
    /// (`thread/revert`, in place); answered on the ack. Codex keeps no
    /// file checkpoints, so a rewind with its files is refused at once.
    pub fn rewind(&mut self, request: RewindRequest) -> io::Result<RewindAck> {
        if request.files {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Codex cannot restore files",
            ));
        }
        let (reply, ack) = sync_channel(1);
        let line = lock(&self.shared.rewinds).rewind(&self.thread_id, request, reply);
        self.write_line(&line)?;
        Ok(ack)
    }

    /// A new Codex thread holding this one up to before the prompt
    /// `request` names, or all of it (`thread/fork`); answered on the ack.
    pub fn fork(&mut self, request: ForkRequest) -> io::Result<ForkAck> {
        let (reply, ack) = sync_channel(1);
        let line = lock(&self.shared.rewinds).fork(&self.thread_id, request, reply);
        self.write_line(&line)?;
        Ok(ack)
    }

    /// Ask the app-server for its ranked fuzzy matches. Its one cancellation
    /// token is stable for the Session, so each native query supersedes the
    /// prior search while normal requests retain their own IDs.
    pub fn search_files(&mut self, query: &str, reply: FileSearchReply) -> io::Result<()> {
        let root = match &self.cwd {
            Some(cwd) => cwd.clone(),
            None => std::env::current_dir()?,
        };
        let id = self.take_request_id();
        let token = {
            let mut searches = lock(&self.shared.file_search);
            searches.begin(id, reply);
            searches.token().to_owned()
        };
        if let Err(error) = self.write_line(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "fuzzyFileSearch",
            "params": {
                "query": query,
                "roots": [root.display().to_string()],
                "cancellationToken": token,
            },
        })) {
            lock(&self.shared.file_search).discard(id);
            return Err(error);
        }
        Ok(())
    }

    /// Interrupt Main. When a sent start has not yet named its turn, retain
    /// one interruption until its acknowledgement or turn/started supplies it.
    pub fn interrupt(&mut self) -> io::Result<()> {
        let id = self.take_request_id();
        let request = lock(&self.shared.requests).interrupt(id, &self.thread_id)?;
        let Some(request) = request else {
            return Ok(());
        };
        let result = self.write_line(&request);
        if result.is_err() {
            lock(&self.shared.requests).discard(id);
        }
        result
    }

    /// Stop one Subagent: interrupt its own thread's running turn and end
    /// the terminals it started. Main and the other Subagents run on; a
    /// Subagent running no turn is left be.
    pub fn stop_subagent(&mut self, key: &AgentKey) -> io::Result<()> {
        let ids = [self.take_request_id(), self.take_request_id()];
        let requests = lock(&self.shared.requests).stop_child(ids, key)?;
        let result = requests
            .iter()
            .try_for_each(|request| self.write_line(request));
        if result.is_err() {
            let mut pending = lock(&self.shared.requests);
            ids.into_iter().for_each(|id| pending.discard(id));
        }
        result
    }

    /// What the thread/start response said this install can do, answered at
    /// spawn — never assumed.
    pub fn capabilities(&self) -> &CodexCapabilities {
        &self.capabilities
    }

    /// The sandbox the thread/start response said took effect, in the words
    /// Settings and the approval card use.
    pub fn sandbox(&self) -> Option<String> {
        match self.capabilities.sandbox.as_str() {
            "" => None,
            "readOnly" => Some("read-only".into()),
            "workspaceWrite" => Some("workspace-write".into()),
            "dangerFullAccess" => Some("danger-full-access".into()),
            other => Some(other.into()),
        }
    }

    pub fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        [
            ("untrusted", "Ask for untrusted commands"),
            ("on-request", "Ask as needed"),
            ("never", "Never ask"),
        ]
        .into_iter()
        .map(|(value, label)| PermissionModeChoice {
            value: value.into(),
            label: label.into(),
        })
        .collect()
    }

    pub fn supports_control(&self, kind: ControlKind) -> bool {
        matches!(
            kind,
            ControlKind::RefreshMcp
                | ControlKind::LoginMcp
                | ControlKind::ReloadMcp
                | ControlKind::SetPermissionMode
                // `thread/backgroundTerminals/terminate`, by process id —
                // the id every background task announces. There is no
                // Codex verb for Claude's "send everything to the
                // background", so `BackgroundTasks` stays unsupported.
                | ControlKind::StopTask
                // `thread/revert` and `thread/fork`; no file checkpoints,
                // so never `RewindFiles`.
                | ControlKind::Rewind
        )
    }

    pub fn control(&mut self, action: SessionControl) -> io::Result<()> {
        let id = serde_json::json!(self.take_request_id());
        let request = lock(&self.shared.controls).begin(id, action, &self.thread_id)?;
        let Some(request) = request else {
            return Ok(());
        };
        let result = self.write_line(&request);
        if result.is_err() {
            lock(&self.shared.controls).discard(&request);
        }
        result
    }

    /// `account/rateLimits/read`: the account's windows, with no turn.
    pub fn read_limits(&mut self) -> io::Result<()> {
        let id = serde_json::json!(self.take_request_id());
        let request = lock(&self.shared.controls).read_limits(id)?;
        let result = self.write_line(&request);
        if result.is_err() {
            lock(&self.shared.controls).discard(&request);
        }
        result
    }

    pub fn sign_in_expired(&self) -> bool {
        lock(&self.shared.controls).sign_in_expired()
    }

    /// Rename the thread server-side (`thread/name/set`), so the server's
    /// own thread list carries the Thread's title. A refusal is reported as
    /// a Main notice without ending its turn.
    pub fn set_name(&mut self, name: &str) -> io::Result<()> {
        let id = self.take_request_id();
        lock(&self.shared.requests).rename(id)?;
        let result = self.write_line(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "thread/name/set",
            "params": {"threadId": self.thread_id, "name": name},
        }));
        if result.is_err() {
            lock(&self.shared.requests).discard(id);
        }
        result
    }

    /// Answer a `DecisionRequested`, quoting the id it arrived with.
    ///
    /// The server blocks the turn until this lands. Two Codex capability
    /// gaps are surfaced here rather than papered over: an `Allow` cannot
    /// edit the tool's input (the wire's answer is a bare "accept", so
    /// `input` is ignored), and a `Deny` cannot carry the operator's message
    /// to the model (the wire's "decline" takes no text — the model learns
    /// only that the tool was rejected).
    pub fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        let rpc = self.take_request_id();
        let turn = lock(&self.shared.requests).current_turn.clone();
        let request = lock(&self.shared.question_replies).prepare(
            id,
            &answer,
            rpc,
            &self.thread_id,
            turn.as_deref(),
        )?;
        if let Some(mut request) = request {
            if request["method"] == "turn/start" {
                if let Some(effort) = &self.effort {
                    request["params"]["effort"] = effort.clone().into();
                }
                if let Some(model) = &self.model_override {
                    request["params"]["model"] = model.clone().into();
                }
                self.apply_project_roots(&mut request["params"]);
            }
            let result = self.write_line(&request);
            if result.is_err() {
                lock(&self.shared.question_replies).discard(rpc);
            }
            return result;
        }

        let native = { lock(&self.shared.native_questions).response(id, &answer) };
        if let Some(result) = native {
            let handle = id.to_owned();
            let id = wire::decision_request_id(&handle)?;
            let result = result?;
            self.write_line(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result,
            }))?;
            lock(&self.shared.native_questions).resolved(&handle);
            return Ok(());
        }

        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Decision is not pending",
        ))
    }

    /// The process the watchdog should meter. Under an npm `.cmd` shim the
    /// child is a ~5MB cmd.exe and the CLI leaks beneath it, so the job
    /// answers with the wrapper's child instead.
    pub fn pid(&self) -> Option<u32> {
        Some(lock(&self.shared.process).watchdog_pid())
    }

    #[cfg(windows)]
    pub fn job(&self) -> Option<std::os::windows::io::OwnedHandle> {
        lock(&self.shared.process).own_job()
    }

    /// The bounded event stream. Poll with `try_recv`/`try_iter`; the UI
    /// drains this per frame.
    pub fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }

    /// Ferrite numbers its own requests; the server's ids are its own and are
    /// echoed back untouched (see `respond_to_decision`).
    fn take_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    fn apply_project_roots(&self, params: &mut serde_json::Value) {
        if self.sandbox.as_deref() == Some("workspace-write")
            && !self.additional_directories.is_empty()
        {
            params["sandboxPolicy"] = serde_json::json!({
                "type": "workspaceWrite",
                "writableRoots": self.additional_directories,
            });
        }
    }

    /// Write the request `request` makes of `text`'s typed input items.
    fn write_prompt(
        &mut self,
        text: &str,
        request: impl FnOnce(&Shared, serde_json::Value) -> serde_json::Value + Send + 'static,
    ) -> io::Result<()> {
        let (shared, cwd, text) = (self.shared.clone(), self.cwd.clone(), text.to_owned());
        self.shared.outbox.write_made(names_files(&text, cwd.as_deref()), move || {
            let input = wire::input_items(&text, &lock(&shared.skills), cwd.as_deref());
            request(&shared, serde_json::json!(input))
        })
    }

    fn write_line(&mut self, value: &serde_json::Value) -> io::Result<()> {
        self.running()?;
        self.shared.outbox.write(value)
    }

    fn running(&self) -> io::Result<()> {
        if self.frozen {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "this Session was handed over",
            ));
        }
        Ok(())
    }
}

/// A Session awaiting its handshake, its reader fed by hand (`LineProbe`):
/// the answers to `initialize` and `thread/start` come first.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn probe() -> io::Result<super::line_probe::LineProbe> {
    let (process, pipes) = super::line_probe::no_cli()?;
    let (steps, answered) = sync_channel(2);
    let handshake = Handshake {
        steps,
        awaiting: 1,
        resumed: false,
    };
    let (mut session, mut reader, _) = CodexSession::open(
        process,
        pipes,
        Vec::new(),
        Carried::default(),
        &CodexConfig::default(),
        Some(handshake),
        None,
    )?;
    session.frozen = true;
    let events = std::mem::replace(&mut session.events, sync_channel(0).1);
    Ok(super::line_probe::LineProbe::new(events, move |line| {
        let _ = &answered;
        reader.take(line).is_ok()
    }))
}

impl Drop for CodexSession {
    fn drop(&mut self) {
        // The reader holds the process too, until the server's output ends:
        // ended here, or it never would. Ending a `.cmd` shim's Session
        // takes its whole tree down: killing only the wrapper would orphan
        // the CLI. A frozen Session's is the hand-off's.
        if !self.frozen {
            lock(&self.shared.process).end();
        }
    }
}

/// What the reader hands spawn while the handshake is open: the initialize
/// acknowledgement, then the thread handshake itself.
enum HandshakeStep {
    Initialized,
    Thread(Box<ThreadHandshake>),
}

/// One handshake response, or why there will not be one: the server's own
/// error, its silence past the budget, or its death (the reader hangs up).
fn await_step(
    steps: &Receiver<Result<HandshakeStep, String>>,
    waiting_on: &str,
    timeout: Duration,
) -> Result<HandshakeStep, String> {
    match steps.recv_timeout(timeout) {
        Ok(step) => step,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            Err(format!("no {waiting_on} response within {timeout:?}"))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(format!("server closed before answering {waiting_on}"))
        }
    }
}

/// The handshake response spawn waits on next: request 1, then request 2.
/// The steps go to spawn on a channel rather than as return values
/// because only the reader ever reads stdout: letting spawn read it
/// directly would race the reader for lines.
struct Handshake {
    steps: SyncSender<Result<HandshakeStep, String>>,
    awaiting: u64,
    /// The thread was resumed: its history is paged once it is identified.
    resumed: bool,
}

/// The thread reading the server's stdout, and all it keeps between lines:
/// what a freeze stops and carries. Only it reads stdout, so spawn learns
/// the handshake's answers from it.
struct Reader {
    lines: Lines<ChildStdout>,
    /// The part of a line read when a freeze stopped it.
    line: Vec<u8>,
    sender: ferrite_core::doorbell::SyncSender<SessionEvent>,
    shared: Shared,
    /// Until the thread's answer, spawn's.
    handshake: Option<Handshake>,
    /// Until the startup skills/list answer, spawn's. Skill discovery
    /// belongs to startup; model discovery stays optional. Skills are
    /// requested before thread/start so history backpressure cannot block
    /// readiness.
    skills_ready: Option<SyncSender<Result<(), String>>>,
    activity: activity::Router,
    turns: MainTurnTracker,
    catalogs: live_catalogs::Catalogs,
    /// Main's background terminals, read off the item stream; a change
    /// is announced before the frame goes on to its other readers.
    background: background::BackgroundTerminals,
    visuals: Option<ferrite_core::visual::Visuals>,
    browser: Option<ferrite_core::browser::ThreadClient>,
    api_tools: Option<crate::api::tools::ThreadTools>,
}

impl Reader {
    fn start(self) -> Reading<Option<Reader>> {
        Reading::start("ferrite-codex", self.lines.parking(), move || self.run())
    }

    /// Read until the server's output ends (`None`: the Session has closed,
    /// or is gone) or a freeze stops it (the reader).
    fn run(mut self) -> Option<Self> {
        let mut line = std::mem::take(&mut self.line);
        loop {
            match self.lines.next(&mut line) {
                Next::Line => {}
                Next::End => break,
                Next::Parked => {
                    self.line = line;
                    return Some(self);
                }
            }
            // Lossy rather than strict: a byte the server mangles must not
            // end a Session.
            let text = String::from_utf8_lossy(&line);
            if self.take(text.trim_end()).is_err() {
                return None;
            }
        }
        if let Some(handshake) = self.handshake.take() {
            let _ = handshake
                .steps
                .send(Err("server closed stdout before answering".into()));
        }
        let shared = &self.shared;
        *lock(&shared.requests) = requests::Requests::default();
        *lock(&shared.controls) = controls::Controls::default();
        lock(&shared.file_search).disconnect();
        let _ = self
            .sender
            .send(closed_event(&shared.process, &shared.stderr_tail));
        None
    }

    /// Take in one line of the server's output. A failed handshake is
    /// `Gone` too: spawn ends the Session.
    fn take(&mut self, text: &str) -> Result<(), Gone> {
        let Ok(frame) = serde_json::from_str::<serde_json::Value>(text) else {
            return Ok(());
        };
        if let Some(handshake) = self.handshake.take() {
            match wire::parse_response(&frame, handshake.awaiting) {
                Some(Ok(_)) if handshake.awaiting == 1 => {
                    let _ = handshake.steps.send(Ok(HandshakeStep::Initialized));
                    self.handshake = Some(Handshake {
                        awaiting: 2,
                        ..handshake
                    });
                    return Ok(());
                }
                Some(Ok(result)) => return self.identify(handshake, result),
                Some(Err(error)) => {
                    let _ = handshake.steps.send(Err(error));
                    return Err(Gone);
                }
                None => self.handshake = Some(handshake),
            }
        }
        let startup_skills = match self.skills_ready.take() {
            None => false,
            Some(ready) => match wire::parse_response(&frame, SKILLS_REQUEST_ID) {
                None => {
                    self.skills_ready = Some(ready);
                    false
                }
                Some(Err(error)) => {
                    let _ = ready.send(Err(error));
                    return Ok(());
                }
                Some(Ok(result)) if !result["data"].is_array() => {
                    let _ = ready.send(Err("skills/list carried no data".into()));
                    return Ok(());
                }
                Some(Ok(result)) => {
                    *lock(&self.shared.skills) = wire::parse_skills(result);
                    let _ = ready.send(Ok(()));
                    // Let the catalog owner finish the pending startup read
                    // and refresh any invalidations received while it ran.
                    true
                }
            },
        };
        let Self {
            sender,
            shared,
            activity,
            turns,
            catalogs,
            background,
            visuals,
            browser,
            api_tools,
            ..
        } = self;
        turns.observe(&frame, &shared.requests);
        let stdin = &shared.stdin;
        let main = turns.main_thread_id.as_deref();
        if wire::answer_browser(&frame, browser.as_ref(), stdin, &shared.owed)
            || wire::answer_api_tool(&frame, api_tools.as_ref(), main, stdin, &shared.owed)
            || wire::answer_visual(&frame, visuals.as_ref(), stdin, &shared.owed)
        {
            return Ok(());
        }
        if let Some(event) = background.observe(&frame, main) {
            send(sender, event)?;
        }
        if lock(&shared.file_search).observe(&frame) {
            return Ok(());
        }
        if lock(&shared.rewinds).owns(&frame) {
            let next = lock(&shared.rewinds).observe(&frame);
            if let Some(request) = next {
                if let Err(error) = write_line(stdin, &request) {
                    lock(&shared.rewinds).write_failed(error);
                }
            }
            return Ok(());
        }
        if let Some(update) = catalogs.observe(&frame) {
            for event in update.events {
                match &event {
                    SessionEvent::Commands { commands } => {
                        *lock(&shared.skills) = commands.clone();
                        // Startup's empty menu is quiet; a later empty
                        // refresh must still clear removed commands.
                        if startup_skills && commands.is_empty() {
                            continue;
                        }
                    }
                    SessionEvent::Models { models } => {
                        *lock(&shared.models) = models.clone();
                    }
                    _ => {}
                }
                send(sender, event)?;
            }
            if let Some(request) = update.request {
                if let Err(error) = write_line(stdin, &request) {
                    send(sender, catalogs.write_failed(&request, &error))?;
                }
            }
            return Ok(());
        }
        let control = main.and_then(|thread| lock(&shared.controls).observe(&frame, thread));
        if let Some(update) = control {
            for event in update.events {
                send(sender, event)?;
            }
            if let Some(request) = update.request {
                if let Err(error) = write_line(stdin, &request) {
                    lock(&shared.controls).discard(&request);
                    send(
                        sender,
                        requests::notice(format!("Could not send Codex control: {error}")),
                    )?;
                }
            }
            return Ok(());
        }
        let (events, queue_requests) = lock(&shared.queue).observe(&frame);
        for event in events {
            send(sender, event)?;
        }
        for request in queue_requests {
            let _ = write_line(stdin, &request);
        }
        let (response, interrupt) = {
            let mut requests = lock(&shared.requests);
            let response = requests.response(&frame);
            let interrupt = main.and_then(|thread| requests.take_interrupt(thread));
            (response, interrupt)
        };
        if let Some(interrupt) = interrupt {
            if let Err(error) = write_line(stdin, &interrupt) {
                lock(&shared.requests).discard(interrupt["id"].as_u64().expect("host request ID"));
                send(
                    sender,
                    requests::notice(format!("Could not interrupt Codex: {error}")),
                )?;
            }
        }
        if let Some(events) = response {
            for event in events {
                send(sender, event)?;
            }
            return Ok(());
        }
        lock(&shared.native_questions).observe(&frame);
        if let Some(decision) = questions::decode(&frame["params"]) {
            lock(&shared.question_replies).register(&decision);
        }
        let reply = lock(&shared.question_replies).observe(&frame);
        if let Some(reply) = reply {
            return send(sender, reply);
        }
        let update = activity.observe(frame);
        publish_activity(update, activity, sender, stdin)?;
        // After the end of the turn they missed.
        for missed in lock(&shared.queue).missed() {
            send(sender, missed)?;
        }
        Ok(())
    }

    /// The thread the handshake started or resumed, from its answer: the
    /// Session announces it, spawn is released, and what the thread holds
    /// already is published.
    fn identify(&mut self, handshake: Handshake, result: &serde_json::Value) -> Result<(), Gone> {
        let Some(thread) = wire::parse_thread_response(result) else {
            let _ = handshake
                .steps
                .send(Err(format!("thread response carried no thread: {result}")));
            return Err(Gone);
        };
        let Self {
            sender,
            shared,
            activity,
            turns,
            ..
        } = self;
        turns.identify_main(&thread.thread_id, &shared.requests);
        let queue_events = lock(&shared.queue).identify(&result["thread"]);
        // The Session announces itself the way every provider does; the
        // values are the wire's, only the correlation is Ferrite's.
        let _ = sender.send(SessionEvent::Init {
            session_id: thread.thread_id.clone(),
            model: thread.model.clone(),
        });
        // So does the approval policy that took effect — the Composer's
        // mode chip — the way Claude's handshake names its permission mode.
        // A server that named none announces none.
        if !thread.capabilities.approval_policy.is_empty() {
            let _ = sender.send(SessionEvent::PermissionMode {
                mode: thread.capabilities.approval_policy.clone(),
            });
        }
        let update = activity.identify_main(&thread.thread_id);
        // Release spawn before publishing a potentially large resumed tree
        // into the bounded event stream. Main's interrupt owner is already
        // authoritative.
        let _ = handshake
            .steps
            .send(Ok(HandshakeStep::Thread(Box::new(thread))));
        for event in queue_events {
            send(sender, event)?;
        }
        publish_activity(update, activity, sender, &shared.stdin)?;
        // A resumed Main may have spawned children before: a server that
        // hydrated regardless has said it all; otherwise its history is
        // paged. A fresh thread has none to page.
        let hydrated = result["thread"]["turns"]
            .as_array()
            .is_some_and(|turns| !turns.is_empty());
        let update = if hydrated {
            activity.root_history(&result["thread"])
        } else if handshake.resumed {
            activity.request_root_history()
        } else {
            activity::Update::default()
        };
        publish_activity(update, activity, sender, &shared.stdin)
    }
}

fn publish_activity(
    update: activity::Update,
    router: &mut activity::Router,
    sender: &ferrite_core::doorbell::SyncSender<SessionEvent>,
    stdin: &Mutex<ChildStdin>,
) -> Result<(), Gone> {
    for event in update.events {
        // A full channel parks the reader and backpressures the provider.
        send(sender, event)?;
    }
    for request in update.requests {
        if write_line(stdin, &request).is_err() {
            for event in router.request_failed(&request).events {
                send(sender, event)?;
            }
        }
    }
    Ok(())
}

/// Main's interrupt target, and each Subagent's own, kept in `requests`.
/// Child lifecycle shares this connection but cannot replace or retire
/// Main's turn; it names only the child's. The handshake is the sole
/// identity authority.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct MainTurnTracker {
    main_thread_id: Option<String>,
    early_turns: HashMap<String, String>,
}

impl MainTurnTracker {
    fn identify_main(&mut self, thread_id: &str, requests: &Mutex<requests::Requests>) {
        lock(requests).current_turn = self.early_turns.remove(thread_id);
        self.early_turns.clear();
        self.main_thread_id = Some(thread_id.to_owned());
    }

    fn observe(&mut self, frame: &serde_json::Value, requests: &Mutex<requests::Requests>) {
        let started = match frame.get("method").and_then(serde_json::Value::as_str) {
            Some("turn/started") => true,
            Some("turn/completed") => false,
            _ => return,
        };
        let params = &frame["params"];
        let (Some(thread_id), Some(turn_id)) =
            (activity::frame_scope(frame), params["turn"]["id"].as_str())
        else {
            return;
        };
        if let Some(main_thread_id) = &self.main_thread_id {
            let mut requests = lock(requests);
            if thread_id != main_thread_id {
                let key = AgentKey::new(Provider::Codex, main_thread_id, thread_id);
                if started {
                    requests.child_started(key, thread_id, turn_id, EARLY_TURN_THREAD_LIMIT);
                } else {
                    requests.child_completed(&key, turn_id);
                }
            } else if started {
                requests.started(turn_id);
            } else {
                requests.completed(turn_id);
            }
        } else if started {
            if self.early_turns.len() < EARLY_TURN_THREAD_LIMIT
                || self.early_turns.contains_key(thread_id)
            {
                self.early_turns
                    .insert(thread_id.to_owned(), turn_id.to_owned());
            }
        } else if self.early_turns.get(thread_id).map(String::as_str) == Some(turn_id) {
            self.early_turns.remove(thread_id);
        }
    }
}

fn closed_event(process: &Mutex<Process>, stderr_tail: &Mutex<StderrTail>) -> SessionEvent {
    let status = process::reap(process);
    let mut reason = match &status {
        Ok(status) => format!("codex app-server exited: {status}"),
        Err(e) => format!("codex app-server exit status unknown: {e}"),
    };
    if !matches!(&status, Ok(status) if status.success()) {
        let lines = settled_stderr(stderr_tail);
        if !lines.is_empty() {
            reason.push_str("\nstderr: ");
            reason.push_str(&lines.join("\n"));
        }
    }
    SessionEvent::Closed { reason }
}

/// A panicking thread must not take the Session down with it: the data behind
/// this lock is a process handle, a stderr tail or a turn id, all still
/// usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn spawn_error(program: &str, e: io::Error) -> CodexSpawnError {
    if e.kind() == io::ErrorKind::NotFound {
        CodexSpawnError::CliNotFound {
            program: program.to_string(),
        }
    } else {
        CodexSpawnError::Io(e)
    }
}

fn check_version(program: &str) -> Result<(), CodexSpawnError> {
    ferrite_core::disk::pump::waits();
    let output = Command::new(program)
        .arg("--version")
        .no_console_window()
        .agent_environment()
        .output()
        .map_err(|e| spawn_error(program, e))?;
    if !output.status.success() {
        return Err(CodexSpawnError::VersionCheckFailed {
            detail: format!("`{program} --version` {}", output.status),
        });
    }

    let reported = String::from_utf8_lossy(&output.stdout);
    let Some((found, version)) = parse_version(&reported) else {
        return Err(CodexSpawnError::VersionCheckFailed {
            detail: format!(
                "unrecognised `{program} --version` output: {:?}",
                reported.trim()
            ),
        });
    };
    if version < CODEX_CLI_MIN_VERSION {
        return Err(CodexSpawnError::CliVersionUnmet {
            found,
            required: MIN_VERSION_DISPLAY,
        });
    }
    if version >= CODEX_CLI_TESTED_BELOW {
        ferrite_core::log!(
            "codex CLI {found} is newer than Ferrite is tested against \
             (below {TESTED_BELOW_DISPLAY}); running it anyway"
        );
    }
    Ok(())
}

/// `--version` prints `codex-cli 0.149.1`: the semver is not the first token,
/// so the first token that reads as one is taken, and a pre-release suffix on
/// any component is ignored.
pub(crate) fn parse_version(reported: &str) -> Option<(String, [u64; 3])> {
    reported.split_whitespace().find_map(parse_version_token)
}

fn parse_version_token(token: &str) -> Option<(String, [u64; 3])> {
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

/// Codex's way of titling a Thread: `codex exec`, whose stdout is the
/// final message alone (the banner goes to stderr).
pub mod title {
    use crate::providers::oneshot::Form as TitleForm;

    /// The small model in Codex's own catalogue.
    pub const MODEL: &str = "gpt-5.4-mini";
    pub const EFFORT: &str = "low";

    /// Non-interactive, the cheap model at low reasoning, no session files
    /// (`--ephemeral`), no user config or rules (so the operator's own
    /// model, hooks and policies stay out of it), a read-only sandbox in
    /// case the model reaches for a shell anyway, no colour codes in the
    /// reply, and no git-repo requirement for the throwaway cwd. Each flag
    /// verified against `codex exec --help` of 0.144.4. The prompt is the
    /// positional argument.
    pub fn fill(program: &str, prompt: &str) -> TitleForm {
        fill_with_model(program, prompt, MODEL)
    }

    /// The small model to ask instead of [`MODEL`] when the provider's own
    /// catalog no longer lists it: the first model the catalog calls fast
    /// (`GPT-6 Luna — Fast and affordable model for easier tasks.`).
    /// `None` keeps [`MODEL`]: it is listed, or the catalog names no fast
    /// tier (an empty catalog says nothing either way).
    pub fn cheap_model(catalog: &[ferrite_core::ModelInfo]) -> Option<String> {
        if catalog.is_empty() || catalog.iter().any(|model| model.value == MODEL) {
            return None;
        }
        catalog
            .iter()
            .find(|model| model.detail.to_lowercase().contains("fast"))
            .map(|model| model.value.clone())
    }

    pub(super) fn fill_with_model(program: &str, prompt: &str, model: &'static str) -> TitleForm {
        let effort = format!("model_reasoning_effort=\"{EFFORT}\"");
        TitleForm {
            program: program.to_string(),
            args: [
                "exec",
                "--model",
                model,
                "-c",
                effort.as_str(),
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--color",
                "never",
                prompt,
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            model,
            effort: EFFORT,
        }
    }
}

/// Follow-ups use the same isolated exec policy as Titles, with the
/// operator-requested GPT-5.5 at its lowest supported reasoning effort.
pub(super) mod followup {
    use super::title;
    use crate::providers::oneshot::Form;

    pub fn fill(program: &str, system: &str) -> Form {
        let mut form = title::fill_with_model(program, system, "gpt-5.5");
        // No local tools or external connectors are needed for a prediction.
        form.args.splice(
            1..1,
            [
                "-c",
                "features.shell_tool=false",
                "-c",
                "features.apps=false",
                "-c",
                "features.multi_agent=false",
                "-c",
                "web_search=\"disabled\"",
            ]
            .map(str::to_string),
        );
        form
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::providers::line_probe;

    #[test]
    fn a_prompt_with_a_picture_is_sent_without_waiting_for_the_disk() {
        let dir = std::env::temp_dir().join(format!("ferrite-codex-prompt-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = dir.join("a.png");
        std::fs::write(&picture, b"a picture").unwrap();
        let (process, pipes, echo) = line_probe::echoing_cli();
        let (mut session, ..) =
            CodexSession::open(process, pipes, Vec::new(), Carried::default(), &CodexConfig::default(), None, None).unwrap();
        lock(&session.shared.queue).supported = true;
        let text = ferrite_core::prompt_files::compose("look", &[picture]);
        {
            let _pump = ferrite_core::disk::pump::serving();
            session.send_as("one", &text).unwrap();
            session.enqueue("two", "and this").unwrap();
        }
        drop(session);
        let said = line_probe::told(echo);
        assert_eq!((&said[0]["method"], &said[0]["params"]["clientUserMessageId"]), (&"turn/start".into(), &"one".into()));
        assert!(said[0]["params"]["input"].as_array().unwrap().iter().any(|item| item["type"] == "localImage"));
        assert_eq!((&said[1]["method"], &said[1]["params"]["clientUserMessageId"]), (&"thread/queue/add".into(), &"two".into()));
    }

    #[test]
    fn a_handshake_wait_expires_but_provider_errors_return_immediately() {
        let (sender, receiver) = sync_channel(1);
        let budget = Duration::from_millis(20);
        let started = Instant::now();
        let error = await_step(&receiver, "thread/start", budget).err().unwrap();
        assert_eq!(error, "no thread/start response within 20ms");
        assert!(started.elapsed() >= budget);

        sender.send(Err("no such model".into())).unwrap();
        let started = Instant::now();
        let error = await_step(&receiver, "thread/start", THREAD_START_TIMEOUT)
            .err()
            .unwrap();
        assert_eq!(error, "no such model");
        assert!(started.elapsed() < Duration::from_secs(1));

        drop(sender);
        let error = await_step(&receiver, "thread/resume", THREAD_START_TIMEOUT)
            .err()
            .unwrap();
        assert_eq!(error, "server closed before answering thread/resume");
    }

    #[test]
    fn the_displayed_window_matches_the_pins() {
        assert_eq!(
            parse_version(MIN_VERSION_DISPLAY).map(|(_, v)| v),
            Some(CODEX_CLI_MIN_VERSION)
        );
        assert_eq!(
            parse_version(TESTED_BELOW_DISPLAY).map(|(_, v)| v),
            Some(CODEX_CLI_TESTED_BELOW)
        );
        assert!(CODEX_CLI_MIN_VERSION < CODEX_CLI_TESTED_BELOW);
    }

    /// The tested window is closed at the bottom and open at the top.
    #[test]
    fn the_next_major_is_untested_and_the_release_before_it_is_tested() {
        let last_tested = parse_version("0.999.999").unwrap().1;
        let next_major = parse_version("1.0.0").unwrap().1;
        assert!(last_tested < CODEX_CLI_TESTED_BELOW);
        assert!(next_major >= CODEX_CLI_TESTED_BELOW);
    }

    /// The version Ferrite is developed against has to sit inside its own
    /// pins.
    #[test]
    fn the_captured_fixture_version_is_supported() {
        let captured = parse_version("codex-cli 0.149.1").unwrap().1;
        assert!(captured >= CODEX_CLI_MIN_VERSION);
        assert!(captured < CODEX_CLI_TESTED_BELOW);
    }

    #[test]
    fn parses_the_real_version_banner() {
        assert_eq!(
            parse_version("codex-cli 0.149.1\n"),
            Some(("0.149.1".to_string(), [0, 149, 1]))
        );
    }

    #[test]
    fn the_pinned_boundary_is_met_and_one_below_is_not() {
        let at_pin = parse_version("codex-cli 0.149.1").unwrap().1;
        let below_pin = parse_version("codex-cli 0.149.0").unwrap().1;
        assert!(at_pin >= CODEX_CLI_MIN_VERSION);
        assert!(below_pin < CODEX_CLI_MIN_VERSION);
    }

    #[test]
    fn older_minor_lines_are_below_the_pin() {
        for older in ["codex-cli 0.99.999", "codex-cli 0.148.999"] {
            assert!(parse_version(older).unwrap().1 < CODEX_CLI_MIN_VERSION);
        }
    }

    #[test]
    fn a_prerelease_suffix_still_parses() {
        assert_eq!(
            parse_version("codex-cli 0.150.0-alpha.1"),
            Some(("0.150.0-alpha.1".to_string(), [0, 150, 0]))
        );
    }

    #[test]
    fn unparseable_banners_yield_nothing() {
        for garbage in ["", "\n", "codex-cli", "codex-cli 0.149", "x.y.z", "..."] {
            assert_eq!(
                parse_version(garbage),
                None,
                "should not parse: {garbage:?}"
            );
        }
    }
}

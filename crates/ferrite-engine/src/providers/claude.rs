//! Claude provider: the pinned `claude` CLI spoken over stdio stream-json.
//!
//! Spawn checks the CLI version pin before any process serves a Thread;
//! a reader thread parses stdout lines into SessionEvents on a bounded
//! channel. Backpressure is stated and simple: when the channel is full the
//! reader thread blocks, the pipe fills, and the CLI stalls — nothing is
//! dropped.
//!
//! A restart hands the Session to the Server that replaces this one, the
//! CLI running on (`freeze`, `thaw`): the readers stop at a line boundary,
//! and what they and the Session hold travels as `Carried`.

mod activity;
pub(super) mod discovery;
mod drafts;
mod file_search;
mod mcp;
mod menu;
mod queue;
mod rewind;
mod shell_output;
mod skill_mentions;
mod suggestions;
pub(super) mod wire;

use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use ferrite_core::activity::AgentKey;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::provider::Provider;
use ferrite_core::{ControlKind, DecisionAnswer, PermissionModeChoice, SessionControl, SessionEvent};

use super::handoff::{self, CliHandoff, Held};
use super::lines::{Lines, Next};
use super::outbox::{names_files, write_line, Outbox};
use super::process::{self, Process};
use super::readers::{self, send, settled_stderr, Gone, Owing, Readers, Reading, Stderr, StderrTail};
use super::{FileSearchReply, ForkAck, ForkRequest, RewindAck, RewindRequest, SettingAck};

/// Minimum `claude` CLI version for stable stream-json + stdio control
/// protocol. Vendor releases below this break loudly at spawn, not weirdly
/// mid-turn.
pub const CLAUDE_CLI_MIN_VERSION: [u64; 3] = [2, 1, 224];

/// Soft ceiling: Ferrite is proven against the 2.x wire, and a new major may
/// be a new protocol until someone re-runs the fixture captures against it.
/// A 3.x CLI still spawns — refusing it would strand the operator on old
/// models until Ferrite ships — but spawn says it is untested, and Settings
/// marks it, so a turn that fails oddly has a named suspect.
pub const CLAUDE_CLI_TESTED_BELOW: [u64; 3] = [3, 0, 0];

/// The window as it is shown to operators.
const MIN_VERSION_DISPLAY: &str = "2.1.224";
const TESTED_BELOW_DISPLAY: &str = "3.0.0";

/// One frame of UI drains far less than this; the depth exists so a stalled
/// frame throttles the CLI instead of losing its output.
const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// How long spawn waits for the initialize control response. Measured against
/// `claude` 2.1.243, which answers in well under a second from a cold start;
/// the budget is generous because overrunning it costs only unknown
/// capabilities, never a failed spawn.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// The request id spawn uses for the handshake, before any operator traffic.
const HANDSHAKE_REQUEST_ID: &str = "req_1";
/// The request that builds the CLI's file index (`warm_file_index`).
const FILE_INDEX_REQUEST_ID: &str = "ferrite_file_index";

/// How to spawn a Claude Session.
#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    /// Program to exec. Tests point this at a stub binary.
    pub program: String,
    /// Working directory for the CLI process (the Thread's workspace binding).
    pub cwd: Option<PathBuf>,
    /// Project roots exposed in addition to the process working directory.
    pub additional_directories: Vec<PathBuf>,
    /// Model override passed through to the CLI.
    pub model: Option<String>,
    /// Reasoning effort (`"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"`),
    /// passed as `--effort` (`thinking_args`). `None` leaves the CLI's own
    /// default.
    pub effort: Option<String>,
    /// Native generation is configured at process start.
    pub prompt_suggestions: bool,
    /// The Thread's title, handed to the CLI as the session's display name
    /// (`--name`) so its own session list reads like Ferrite's. Later title
    /// changes use the native rename control request.
    pub name: Option<String>,
    /// Permission posture for this Thread (`"default"`, `"acceptEdits"`,
    /// `"plan"`, …). `None` leaves the CLI's own configuration alone — which
    /// on a machine configured to bypass permissions means no Decision will
    /// ever arrive. `capabilities().permission_mode` reports what took effect.
    pub permission_mode: Option<String>,
    /// Resume this provider-native session id (from a previous Session's
    /// `Init`) instead of starting fresh: the CLI reloads the conversation
    /// from its own session files. Probed on 2.1.243: the resumed process
    /// announces the *same* session id in its init line, so the target stays
    /// stable across any number of resumes.
    pub resume: Option<String>,
    /// With `resume`: keep the conversation only up to and including its
    /// entry with this uuid (`--resume-session-at`), the way a rewind or a
    /// fork is resumed when the CLI cannot cut in place.
    pub resume_at: Option<String>,
    /// With `resume_at`, a rewind's: the prompt whose turn the cut means
    /// to drop (`--resume-drops-turn`, HD79). The CLI refuses the resume
    /// when the dropped entries hold anything else — a message the turn
    /// absorbed mid-way, a task's notification — so nothing goes silently.
    pub resume_drops: Option<String>,
    /// With `resume`: continue it as a new session of its own
    /// (`--fork-session`), leaving the original as it was.
    pub fork: bool,
    /// Whether an operator reads the Session's replies: only then is it
    /// offered `next_steps`, whose buttons need someone to press them.
    pub operator_reads: bool,
    /// Ferrite's own `show_visual` tool (`ferrite_core::visual`): the operator's
    /// level and the app's renderer. `None`, or a level of Off, offers
    /// nothing. Fixed for the Session: the CLI lists its tools once.
    pub visuals: Option<ferrite_core::visual::Visuals>,
    /// Trusted browser capability bound to this Session's Thread.
    pub browser: Option<ferrite_core::browser::ThreadClient>,
    /// A Worker's or Coordinator's Factory tools, bound to its Thread.
    pub api_tools: Option<crate::api::tools::ThreadTools>,
    /// What Ferrite tells this Session beyond the operator's words, as the
    /// CLI's appended system prompt: never a message in its transcript. It
    /// rides the handshake, so it may hold any text.
    pub instructions: Option<String>,
    /// Ferrite's caller context for the agent (`api::caller_environment`):
    /// set over whatever the CLI inherited.
    pub env: Vec<(String, std::ffi::OsString)>,
    /// What it runs on (ADR 0055, ADR 0056), set on its own path after
    /// `env`, so no caller sets or sees it.
    pub backing: Backing,
    /// Extra arguments, after Ferrite's own (`thread.start --args`).
    pub args: Vec<String>,
    /// How long spawn waits for the initialize answer: five seconds,
    /// shorter in a test.
    pub handshake_timeout: Duration,
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            program: "claude".into(),
            cwd: None,
            additional_directories: Vec::new(),
            model: None,
            effort: None,
            prompt_suggestions: false,
            name: None,
            permission_mode: None,
            resume: None,
            resume_at: None,
            resume_drops: None,
            fork: false,
            operator_reads: true,
            visuals: None,
            browser: None,
            api_tools: None,
            instructions: None,
            env: Vec::new(),
            backing: Backing::Cli,
            args: Vec::new(),
            handshake_timeout: HANDSHAKE_TIMEOUT,
        }
    }
}

/// What outranks `CLAUDE_CODE_OAUTH_TOKEN` in Claude Code's order of
/// credentials, from the environment the Server gives its Sessions: a cloud
/// provider, then `ANTHROPIC_AUTH_TOKEN`, then `ANTHROPIC_API_KEY`
/// (code.claude.com/docs/en/authentication, ADR 0055).
const OUTRANKING: [&str; 5] = [
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
];

/// What a Claude Session runs on: whose credential, and which server.
#[derive(Debug, Clone, Default)]
pub enum Backing {
    /// The CLI's own sign-in.
    #[default]
    Cli,
    /// A held subscription's token (ADR 0055).
    Token(ferrite_core::protocol::Withheld),
    /// A model server the operator hosts (ADR 0056). Its key is never
    /// optional: a blank one is kept as the word `none`, so the CLI never
    /// sends its own sign-in to the server.
    Endpoint {
        name: ferrite_core::endpoint::EndpointName,
        address: ferrite_core::endpoint::Address,
        key: ferrite_core::protocol::Withheld,
        context: Option<u32>,
    },
}

/// The aliases a Subagent may ask for by name: each is pointed at a served
/// model, so no alias leaves its server.
const ALIASES: [&str; 4] = [
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_FABLE_MODEL",
];

/// Have `command` run on `backing`, and on nothing that would outrank it.
/// `model` is the id an Endpoint's Session is told. The CLI's own sign-in
/// changes nothing.
fn run_on(command: &mut std::process::Command, backing: &Backing, model: Option<&str>) {
    match backing {
        Backing::Cli => {}
        Backing::Token(token) => {
            // A base URL or alias the Server inherited would send the
            // subscription's token, or its turns, to another server.
            for name in OUTRANKING.iter().chain(&["ANTHROPIC_BASE_URL"]).chain(&ALIASES) {
                command.env_remove(name);
            }
            command.env("CLAUDE_CODE_OAUTH_TOKEN", token.reveal());
        }
        Backing::Endpoint {
            address, key, context, ..
        } => {
            for name in OUTRANKING.iter().chain(&["CLAUDE_CODE_OAUTH_TOKEN"]) {
                command.env_remove(name);
            }
            command.env("ANTHROPIC_BASE_URL", address.as_str());
            command.env("ANTHROPIC_AUTH_TOKEN", key.reveal());
            for alias in ALIASES {
                command.env(alias, model.unwrap_or_default());
            }
            command.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
            // A model served at home may think for minutes before it says
            // anything: the CLI waits an hour, unless the Server or its
            // Session's own environment says.
            let said = command.get_envs().any(|(name, value)| name == "API_TIMEOUT_MS" && value.is_some());
            if !said && std::env::var_os("API_TIMEOUT_MS").is_none() {
                command.env("API_TIMEOUT_MS", "3600000");
            }
            match context {
                Some(context) => command.env("CLAUDE_CODE_MAX_CONTEXT_TOKENS", context.to_string()),
                None => command.env_remove("CLAUDE_CODE_MAX_CONTEXT_TOKENS"),
            };
        }
    }
}

/// The CLI's command line and environment for `config`, run as `program`.
pub(crate) fn command(program: &str, config: &ClaudeConfig) -> std::process::Command {
    let mut command = ferrite_core::spawn::agent(program);
    // Print mode emits these only when asked; the SDK sets them for its
    // hosts.
    // The CLI's own checklist tools stay as the CLI decides (off for
    // current models in print mode unless the Server's environment sets
    // `CLAUDE_CODE_ENABLE_TODO_TOOLS`, verified on 2.1.318).
    command.envs([
        ("CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES", "1"),
        ("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1"),
        // File checkpoints for rewind:
        // on from now so later rewinds can restore files.
        ("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING", "1"),
    ]);
    command.envs(config.env.iter().cloned());
    run_on(&mut command, &config.backing, config.model.as_deref());
    command.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--forward-subagent-text",
        "--verbose",
        // Route tool permissions to Ferrite over the control protocol
        // instead of letting the CLI answer them alone. A cockpit whose
        // whole job is surfacing Decisions cannot leave this to config.
        // Undocumented in `--help` on 2.1.243; `stdio` is the magic value
        // that means "ask the host on stdin", verified by capture.
        "--permission-prompt-tool",
        "stdio",
    ]);
    command.args(thinking_args(config.effort.as_deref()));
    command.args([
        "--prompt-suggestions",
        if config.prompt_suggestions {
            "true"
        } else {
            "false"
        },
    ]);
    if let Some(session_id) = &config.resume {
        // Continue the named conversation instead of starting one. The
        // CLI reloads history from its own session files; probed on
        // 2.1.243, the resumed process keeps the same session id.
        command.args(["--resume", session_id.as_str()]);
        if let Some(at) = &config.resume_at {
            command.args(["--resume-session-at", at.as_str()]);
            if let Some(prompt) = &config.resume_drops {
                command.args(["--resume-drops-turn", prompt.as_str()]);
            }
        }
        if config.fork {
            command.arg("--fork-session");
        }
    }
    if let Some(model) = &config.model {
        command.args(["--model", model.as_str()]);
    }
    if let Some(mode) = &config.permission_mode {
        command.args(["--permission-mode", mode.as_str()]);
    }
    if let Some(name) = config
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        command.args(["--name", name]);
    }
    if let Some(cwd) = &config.cwd {
        command.current_dir(cwd);
    }
    for directory in &config.additional_directories {
        command.arg("--add-dir").arg(directory);
    }
    // Ferrite's own tools are never a Decision: pre-allowed, so no
    // permission mode asks for them (verified on 2.1.292 in `default`).
    if config.operator_reads {
        command.args(["--allowedTools", ferrite_core::next_steps::CLAUDE_NAME]);
    }
    if mcp::Server::offered(config.visuals.as_ref()) {
        command.args(["--allowedTools", ferrite_core::visual::CLAUDE_NAME]);
    }
    if config.browser.is_some() {
        command.args(["--allowedTools", ferrite_core::browser::tools::CLAUDE_NAME]);
    }
    for definition in config
        .api_tools
        .iter()
        .flat_map(|tools| tools.definitions())
    {
        command.args(["--allowedTools", &mcp::claude_name(&definition.name)]);
    }
    command.args(&config.args);
    command
}

/// Spawn failed before a Session existed.
#[derive(Debug)]
pub enum ClaudeSpawnError {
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
    /// The CLI exited before it was up, and why, as its stderr said
    /// ("Session ID … is already in use").
    Exited {
        reason: String,
    },
    Io(io::Error),
}

impl std::fmt::Display for ClaudeSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClaudeSpawnError::CliNotFound { program } => {
                write!(f, "claude CLI not found: `{program}`")
            }
            ClaudeSpawnError::CliVersionUnmet { found, required } => {
                write!(
                    f,
                    "claude CLI {found} is older than the pinned minimum {required}; \
                     upgrade the CLI"
                )
            }
            ClaudeSpawnError::VersionCheckFailed { detail } => {
                write!(f, "claude CLI version check failed: {detail}")
            }
            ClaudeSpawnError::Exited { reason } => write!(f, "{reason}"),
            ClaudeSpawnError::Io(e) => write!(f, "io error spawning claude CLI: {e}"),
        }
    }
}

impl std::error::Error for ClaudeSpawnError {}

/// What the CLI answered at initialize: feature detection, so a Pane never
/// offers what this install cannot do.
///
/// Only what Ferrite acts on is kept; the response also carries the CLI's
/// slash commands, subagents and output styles, which nothing reads yet.
/// Note what is *not* here: the `interrupt_receipt_v1` family of capability
/// tokens is announced on the `system:init` line at the head of a turn, not in
/// this handshake, so it cannot be known before the first prompt.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClaudeCapabilities {
    /// The permission mode the CLI started in. `"bypassPermissions"` means no
    /// Decision will ever arrive; every other mode means they can.
    pub permission_mode: String,
    /// Model values this install offers (`"haiku"`, `"opus[1m]"`, …) — the
    /// menu an operator may pick from, not what Ferrite hardcodes.
    pub models: Vec<ferrite_core::ModelInfo>,
    /// The CLI's effective slash-command menu — built-ins, skills, project
    /// commands and plugins in one list, disabled overrides already honoured
    /// (#23). The reader announces it as `SessionEvent::Commands`; submitting
    /// `/name args` as plain prompt text is how one is invoked. MCP prompts
    /// are missing here — their servers have not connected this early —
    /// and join by a later `Commands` once they have (see `menu`).
    pub commands: Vec<ferrite_core::SessionCommand>,
    /// Who the account is: `account.email`, and its plan
    /// (`account.subscriptionType`, `Claude Max` read as `Max`) for the
    /// usage popover's head.
    pub account: ferrite_core::account::AccountLabel,
}

/// `super::prompts_read`, of Claude's own session file.
pub(super) fn prompts_read(session: &str, ids: &[String]) -> io::Result<queue::FileRead> {
    queue::read_in(&rewind::projects_root(), session, ids)
        .inspect_err(|error| ferrite_core::log!("claude: what session {session} read is not known: {error}"))
}

/// `get_usage` reads the CLI sign-in's windows with no model call. Where it
/// reads none, as a held token's may (unverified), one turn does: on the
/// cheapest model at low effort, with no tools, MCP server or skills, and
/// nothing saved, it reports `rate_limit_event` (2.1.341: about 4,300
/// input tokens, nearly all a cache write, and 50 out).
pub(crate) const USAGE_READ: super::UsageRead = super::UsageRead {
    model: Some("haiku"),
    effort: Some("low"),
    args: &[
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
    ],
    turn: Some("Hi"),
};

type SettingReply = Arc<Mutex<Option<(String, SyncSender<io::Result<()>>)>>>;
type ControlReplies = Arc<Mutex<HashMap<String, SessionControl>>>;

/// A live Claude Session: one CLI process serving one Thread.
pub struct ClaudeSession {
    shared: Shared,
    cwd: Option<PathBuf>,
    events: Receiver<SessionEvent>,
    capabilities: ClaudeCapabilities,
    next_request_id: u64,
    /// The threads reading the CLI's output, until a freeze joins them.
    readers: Option<Readers<Reader>>,
    /// Given up to a hand-off (`freeze`): it writes nothing, and dropping
    /// it ends nothing.
    frozen: bool,
    /// Its place on the self-hosted server it runs on (ADR 0057), given
    /// back when it ends.
    place: Option<Box<dyn crate::spawner::Place>>,
}

/// What the Session shares with the thread reading the CLI's stdout.
#[derive(Clone)]
struct Shared {
    /// An npm `.cmd` install makes this cmd.exe with the real CLI beneath
    /// it; its job is how kill reaches the CLI and how the watchdog learns
    /// which pid to meter.
    process: Arc<Mutex<Process>>,
    /// Held open for the life of the Session: closing it ends the Session,
    /// so multi-turn depends on this staying alive.
    stdin: Arc<Mutex<ChildStdin>>,
    /// What the Session itself writes there.
    outbox: Outbox<ChildStdin>,
    stderr_tail: Arc<Mutex<StderrTail>>,
    setting_reply: SettingReply,
    control_replies: ControlReplies,
    /// The `get_usage` request `read_limits` waits on. Never carried: a
    /// Session that reads its usage is a probe, which no restart hands on.
    limits_reply: Arc<Mutex<Option<String>>>,
    decoder: Arc<Mutex<activity::Decoder>>,
    requests: Arc<Mutex<wire::Requests>>,
    queue: Arc<Mutex<queue::Queue>>,
    suggestions: Arc<Mutex<suggestions::Inbox>>,
    skills: Arc<Mutex<skill_mentions::Skills>>,
    file_search: Arc<Mutex<file_search::Requests>>,
    rewinds: Arc<Mutex<rewind::Rewinds>>,
    /// Answers the in-band MCP server still owes the CLI (`mcp::Server`).
    owed: Owing,
}

impl Shared {
    /// Refuses (`WouldBlock`) while an answer is outstanding that only this
    /// process can deliver: one a channel here waits on, or one the CLI
    /// waits on from a thread here.
    fn carriable(&self) -> io::Result<()> {
        let outstanding = if lock(&self.setting_reply).is_some() {
            "a setting change"
        } else if lock(&self.file_search).searching() {
            "a file search"
        } else if lock(&self.rewinds).pending() {
            "a rewind"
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
/// outstanding (`carriable`). Every struct in it fills a field it lacks
/// with its default, so a hand-off an older Server wrote still thaws once
/// a field is added.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Carried {
    cwd: Option<PathBuf>,
    capabilities: ClaudeCapabilities,
    next_request_id: u64,
    control_replies: HashMap<String, SessionControl>,
    decoder: activity::Decoder,
    requests: wire::Requests,
    queue: queue::Queue,
    suggestions: suggestions::Inbox,
    skills: skill_mentions::Skills,
    file_search: file_search::Requests,
    stderr: StderrTail,
    /// Stderr read and not yet a line of the tail.
    stderr_unread: Vec<u8>,
    /// The initialize answer has not arrived: the reader still announces
    /// it when it does.
    handshaking: bool,
    menu: menu::McpMenu,
    shells: shell_output::ShellOutputs,
    mcp: mcp::State,
}

/// What `freeze` wrote down of a Session, read back.
pub(super) fn carried(adapter: &serde_json::Value) -> io::Result<Carried> {
    Carried::deserialize(adapter).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

impl ClaudeSession {
    /// Version-check the CLI, then spawn it in stream-json mode.
    pub fn spawn(config: ClaudeConfig) -> Result<Self, ClaudeSpawnError> {
        ferrite_core::disk::pump::waits();
        // On Windows an npm install is a `claude.cmd` shim a bare name
        // cannot exec; everything spawns through the resolved answer.
        let program = ferrite_core::spawn::spawnable_program(&config.program);
        check_version(&program)?;
        let mut child = command(&program, &config)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| spawn_error(&program, e))?;

        // Into the job as CreateProcess returns — in practice before a
        // `.cmd` shim's cmd.exe has executed a line, though nothing suspends
        // the child, so a CLI it somehow started first would sit outside the
        // job (accepted residual risk; airtight needs CREATE_SUSPENDED,
        // which std does not expose). A Session whose kill cannot work is
        // refused.
        #[cfg(windows)]
        let job =
            ferrite_core::job::Job::assign_or_reap(&mut child).map_err(ClaudeSpawnError::Io)?;

        let stdin = child.stdin.take().expect("stdin was piped");
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        #[cfg(windows)]
        let process = Process::spawned(child, job);
        #[cfg(unix)]
        let process = Process::spawned(child);

        let mut suggestions = suggestions::Inbox::default();
        suggestions.configure(config.prompt_suggestions);
        let fresh = Carried {
            cwd: config.cwd.clone(),
            next_request_id: 1,
            suggestions,
            handshaking: true,
            ..Carried::default()
        };
        let instructions = config.instructions.clone();
        let handshake_timeout = config.handshake_timeout;
        let (handshake, capabilities) = sync_channel(1);
        let mut session = Self::run(
            process,
            (stdin, stdout, stderr),
            Vec::new(),
            fresh,
            config,
            Some(handshake),
        )
        .map_err(ClaudeSpawnError::Io)?;
        // Before the operator is offered anything: ask the CLI what it can do.
        // A write failure here is a CLI that died on startup, which the reader
        // thread is already turning into a Closed event — spawn still hands
        // back a Session so that reason reaches the Pane.
        let id = session.take_request_id();
        debug_assert_eq!(id, HANDSHAKE_REQUEST_ID);
        // `perTaskStopAffordance` says this host stops a background task by
        // `stop_task` (the shelf's ×, a Subagent tab's escape). Without it the
        // CLI fails closed: an interrupt also kills every background agent and
        // workflow (2.1.299, `per_task_stop_sparing`, confirmed by capture).
        // With it, an interrupt aborts only Main's turn.
        // `agentProgressSummaries`: a periodic model-written line per running
        // agent (~30 s), shown as the task's progress summary.
        let mut initialize = serde_json::json!({
            "subtype": "initialize",
            "perTaskStopAffordance": true,
            "agentProgressSummaries": true,
        });
        // The in-band server (`mcp`): the CLI tunnels its MCP traffic back
        // over this pipe, starting before it answers this request.
        initialize["sdkMcpServers"] = serde_json::json!([ferrite_core::visual::SERVER]);
        // Over the pipe, never as an argument: Windows refuses to start a
        // `.cmd` shim, which an npm install of the CLI is, with a line break
        // in an argument ("batch file arguments are invalid"). Verified by
        // capture on 2.1.329.
        if let Some(instructions) = &instructions {
            initialize["appendSystemPrompt"] = instructions.as_str().into();
        }
        let _ = session.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": id,
            "request": initialize,
        }));
        // A CLI that closes its output before answering exited at start
        // ("Session ID … is already in use"): the start fails with what it
        // said. One that is only slow is not dead, and starts unknowing.
        session.capabilities = match capabilities.recv_timeout(handshake_timeout) {
            Ok(capabilities) => capabilities,
            Err(RecvTimeoutError::Timeout) => ClaudeCapabilities::default(),
            Err(RecvTimeoutError::Disconnected) => {
                let error = io::Error::other("the CLI closed before its handshake");
                let shared = &session.shared;
                return Err(exited_at_start(&shared.process, &shared.stderr_tail, error));
            }
        };
        Ok(session)
    }

    /// A Session around the process a frozen one gave up (`freeze`), in
    /// this Server or the one before it: no version check, no spawn, no
    /// handshake, no new job. Its readers start where the frozen ones
    /// stopped, and its shell followers where theirs had read to. Of
    /// `config` only what is this Server's own is read: who reads the
    /// replies, the visuals, the browser and the Thread's tools. A thaw
    /// that fails ends the process.
    pub fn thaw(config: ClaudeConfig, handoff: CliHandoff) -> io::Result<Self> {
        let (process, stdin, stdout, stderr) = Process::adopt(handoff.process);
        if handoff.provider != Provider::Claude {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a {} hand-off is not Claude's", handoff.provider),
            ));
        }
        let carried = carried(&handoff.adapter)?;
        let pipes = (stdin.into(), stdout.into(), stderr.into());
        Self::run(process, pipes, handoff.unread, carried, config, None)
    }

    /// The Session around `process`, its readers started: from a fresh
    /// `Carried` at spawn, a frozen Session's at thaw. Of `config` only who
    /// reads the replies, the visuals, the browser and the Thread's tools
    /// are read. Should this fail, dropping `process` ends it.
    fn run(
        process: Process,
        pipes: (ChildStdin, ChildStdout, ChildStderr),
        unread: Vec<u8>,
        carried: Carried,
        config: ClaudeConfig,
        waiter: Option<SyncSender<ClaudeCapabilities>>,
    ) -> io::Result<Self> {
        let (mut session, reader, stderr) =
            Self::open(process, pipes, unread, carried, config, waiter)?;
        session.readers = Some(Readers {
            stdout: reader.start(),
            stderr: stderr.start("ferrite-claude-err"),
        });
        Ok(session)
    }

    /// `run`, its readers not yet started.
    fn open(
        process: Process,
        (stdin, stdout, stderr): (ChildStdin, ChildStdout, ChildStderr),
        unread: Vec<u8>,
        carried: Carried,
        config: ClaudeConfig,
        waiter: Option<SyncSender<ClaudeCapabilities>>,
    ) -> io::Result<(Self, Reader, Stderr)> {
        let process = Arc::new(Mutex::new(process));
        let stdout = Lines::new(stdout, unread)?;
        let stderr_tail = Arc::new(Mutex::new(carried.stderr));
        let stderr = Stderr::new(stderr, carried.stderr_unread, Arc::clone(&stderr_tail))?;
        let stdin = Arc::new(Mutex::new(stdin));
        let shared = Shared {
            process,
            outbox: Outbox::new(Arc::clone(&stdin)),
            stdin,
            stderr_tail,
            setting_reply: Arc::default(),
            control_replies: Arc::new(Mutex::new(carried.control_replies)),
            limits_reply: Arc::default(),
            decoder: Arc::new(Mutex::new(carried.decoder)),
            requests: Arc::new(Mutex::new(carried.requests)),
            queue: Arc::new(Mutex::new(carried.queue)),
            suggestions: Arc::new(Mutex::new(carried.suggestions)),
            skills: Arc::new(Mutex::new(carried.skills)),
            file_search: Arc::new(Mutex::new(carried.file_search)),
            rewinds: Arc::default(),
            owed: Owing::default(),
        };
        let (sender, events) = ferrite_core::doorbell::sync_channel(EVENT_CHANNEL_CAPACITY);
        let server = mcp::Server::new(
            config.operator_reads,
            config.visuals,
            config.browser,
            config.api_tools,
            Arc::clone(&shared.stdin),
            shared.owed.clone(),
            carried.mcp,
        );
        let reader = Reader {
            lines: stdout,
            line: Vec::new(),
            sender,
            shared: shared.clone(),
            handshaking: carried.handshaking,
            waiter,
            menu: carried.menu,
            shells: carried.shells,
            server,
        };
        let session = Self {
            readers: None,
            shared,
            cwd: carried.cwd,
            events,
            capabilities: carried.capabilities,
            next_request_id: carried.next_request_id,
            frozen: false,
            place: None,
        };
        Ok((session, reader, stderr))
    }

    /// Hold `place` for as long as it runs.
    pub fn hold(&mut self, place: Option<Box<dyn crate::spawner::Place>>) {
        self.place = place;
    }

    /// Whether it holds a place (`Session::holds_place`).
    pub fn holds_place(&self) -> bool {
        self.place.is_some()
    }

    /// Whether another wants its place, or it lost it (`Session::wanted`).
    pub fn wanted(&self) -> bool {
        self.place.as_ref().is_some_and(|place| place.wanted())
    }

    /// End it, then give back its place as `why` says (`Session::end`):
    /// its CLI reaches the server no more by then.
    pub fn end(mut self, why: GivenBack) {
        let place = self.place.take();
        drop(self);
        if let Some(place) = place {
            place.give_back(why);
        }
    }

    /// Whether `freeze` would hand this Session over now
    /// (`Session::freezable`). One holding a place never is: the place is
    /// its Server's own, which the next does not hold.
    pub fn freezable(&self) -> io::Result<()> {
        self.placeless()?;
        self.shared.carriable()
    }

    /// Refused while it holds a place, which `freeze` checks too.
    fn placeless(&self) -> io::Result<()> {
        match self.place {
            Some(_) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "it holds a place on its self-hosted server for this Server alone",
            )),
            None => Ok(()),
        }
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
        self.placeless()?;
        let (reader, stderr) = readers::stop(
            &mut self.readers,
            &mut self.events,
            EVENT_CHANNEL_CAPACITY,
            || self.shared.carriable(),
            |mut reader, stderr, sender| {
                reader.sender = sender;
                Readers {
                    stdout: reader.start(),
                    stderr: stderr.start("ferrite-claude-err"),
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
            cwd: self.cwd.clone(),
            capabilities: self.capabilities.clone(),
            next_request_id: self.next_request_id,
            control_replies: std::mem::take(&mut *lock(&shared.control_replies)),
            decoder: std::mem::take(&mut *lock(&shared.decoder)),
            requests: std::mem::take(&mut *lock(&shared.requests)),
            queue: std::mem::take(&mut *lock(&shared.queue)),
            suggestions: std::mem::take(&mut *lock(&shared.suggestions)),
            skills: std::mem::take(&mut *lock(&shared.skills)),
            file_search: std::mem::take(&mut *lock(&shared.file_search)),
            stderr: std::mem::take(&mut *lock(&shared.stderr_tail)),
            stderr_unread,
            handshaking: reader.handshaking,
            mcp: reader.server.into_state(),
            menu: reader.menu,
            shells: reader.shells,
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
            provider: Provider::Claude,
            process,
            unread,
            adapter,
        })
    }

    /// A later effort, as T3 Code changes one: the SDK's applyFlagSettings
    /// control, effective from the next turn. It holds once the CLI accepts
    /// it, so a rejected setting cannot look successful. `None` clears the
    /// override, and the CLI goes back to the effort it starts at without
    /// `--effort` (measured on 2.1.330; T3 restarts the process instead).
    pub fn set_effort(&mut self, effort: Option<&str>) -> io::Result<SettingAck> {
        self.set_setting(serde_json::json!({
            "subtype": "apply_flag_settings",
            "settings": {"effortLevel": effort},
        }))
    }

    /// Select a model through Claude's native control protocol; it holds
    /// once the CLI acknowledges it.
    pub fn set_model(&mut self, model: Option<&str>) -> io::Result<SettingAck> {
        self.set_setting(serde_json::json!({"subtype": "set_model", "model": model}))
    }

    pub fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        // The CLI enters bypass only when it was launched in it (2.1.289
        // refuses `set_permission_mode` to it otherwise: "Cannot set
        // permission mode to bypassPermissions…"), so a Session that began
        // elsewhere never offers it — ⇧⇥ would step onto a refusal.
        let bypass = self.capabilities.permission_mode == "bypassPermissions";
        [
            ("default", "Default"),
            ("acceptEdits", "Accept edits"),
            ("plan", "Plan"),
            ("dontAsk", "Don't ask"),
            ("bypassPermissions", "Bypass permissions"),
            ("auto", "Auto"),
        ]
        .into_iter()
        .filter(|(value, _)| bypass || *value != "bypassPermissions")
        .map(|(value, label)| PermissionModeChoice {
            value: value.into(),
            label: label.into(),
        })
        .collect()
    }

    pub fn supports_control(&self, kind: ControlKind) -> bool {
        matches!(
            kind,
            ControlKind::RefreshContext
                | ControlKind::RefreshMcp
                | ControlKind::ReconnectMcp
                | ControlKind::StopTask
                | ControlKind::BackgroundTasks
                | ControlKind::SetPermissionMode
                | ControlKind::Rewind
                | ControlKind::RewindFiles
        )
    }

    pub fn control(&mut self, action: SessionControl) -> io::Result<()> {
        let (request, pending) = match action {
            SessionControl::LoginMcp { .. } | SessionControl::ReloadMcp => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Claude does not support this control",
                ));
            }
            SessionControl::RefreshContext => (
                serde_json::json!({"subtype": "get_context_usage", "detail": "summary"}),
                SessionControl::RefreshContext,
            ),
            SessionControl::RefreshMcp => (
                serde_json::json!({"subtype": "mcp_status"}),
                SessionControl::RefreshMcp,
            ),
            SessionControl::ReconnectMcp { server } => (
                serde_json::json!({"subtype": "mcp_reconnect", "serverName": server}),
                SessionControl::ReconnectMcp { server },
            ),
            SessionControl::StopTask { id } => (
                serde_json::json!({"subtype": "stop_task", "task_id": id}),
                SessionControl::StopTask { id },
            ),
            SessionControl::BackgroundTasks => (
                serde_json::json!({"subtype": "background_tasks"}),
                SessionControl::BackgroundTasks,
            ),
            SessionControl::SetPermissionMode { mode } => (
                serde_json::json!({"subtype": "set_permission_mode", "mode": mode}),
                SessionControl::SetPermissionMode { mode },
            ),
        };
        let id = self.take_request_id();
        let mut replies = lock(&self.shared.control_replies);
        if replies.len() >= 128 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "too many native controls are pending",
            ));
        }
        replies.insert(id.clone(), pending);
        drop(replies);
        if let Err(error) = self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": id.clone(),
            "request": request,
        })) {
            lock(&self.shared.control_replies).remove(&id);
            return Err(error);
        }
        Ok(())
    }

    /// `get_usage`: the account's windows as the CLI's `/usage` reads
    /// them, with no model call (seen on 2.1.341).
    pub fn read_limits(&mut self) -> io::Result<()> {
        let id = self.take_request_id();
        *lock(&self.shared.limits_reply) = Some(id.clone());
        let written = self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": id,
            "request": {"subtype": "get_usage"},
        }));
        if written.is_err() {
            *lock(&self.shared.limits_reply) = None;
        }
        written
    }

    /// Ask the CLI for a setting change; the reader thread answers the
    /// ack with the CLI's reply. A newer change takes the reply slot, and
    /// the older ack then reads as never answered.
    fn set_setting(&mut self, request: serde_json::Value) -> io::Result<SettingAck> {
        let request_id = self.take_request_id();
        let (tx, rx) = sync_channel(1);
        *lock(&self.shared.setting_reply) = Some((request_id.clone(), tx));
        if let Err(error) = self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": request_id,
            "request": request,
        })) {
            *lock(&self.shared.setting_reply) = None;
            return Err(error);
        }
        Ok(rx)
    }

    /// Rename the live native session so the CLI's own session list carries
    /// the Thread's title.
    pub fn set_name(&mut self, name: &str) -> io::Result<()> {
        let request_id = self.take_request_id();
        self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": request_id,
            "request": {"subtype": "rename_session", "title": name},
        }))
    }

    /// Visibility changes immediately. The CLI's generation opt-in is
    /// spawn-time only; reopening the Session applies the new setting.
    pub fn set_suggestions_enabled(&mut self, enabled: bool) -> io::Result<()> {
        let mut inbox = lock(&self.shared.suggestions);
        if inbox.enabled != enabled {
            inbox.configure(enabled);
        }
        Ok(())
    }

    pub fn take_suggestion(&mut self) -> Option<String> {
        lock(&self.shared.suggestions).take()
    }

    /// Ask the live CLI for ranked paths. A newer query cancels the previous
    /// receiver locally; the control response is consumed by the reader.
    pub fn search_files(&mut self, query: &str, reply: FileSearchReply) -> io::Result<()> {
        let id = self.take_request_id();
        lock(&self.shared.file_search).begin(id.clone(), reply);
        if let Err(error) = self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": id.clone(),
            "request": {"subtype": "file_suggestions", "query": query},
        })) {
            lock(&self.shared.file_search).discard(&id);
            return Err(error);
        }
        Ok(())
    }

    /// The CLI starts building its file index at the first file search and
    /// answers that one from the index as it stands, so a fresh process
    /// finds nothing (2.1.329). The app's spawner asks once as the Session
    /// starts, so the operator's first `@` finds the index built. The answer
    /// is dropped; a write that fails is a CLI that died, which the reader
    /// reports. Its own request id leaves the numbered ones as they were.
    pub fn warm_file_index(&mut self) {
        let id = FILE_INDEX_REQUEST_ID.to_string();
        lock(&self.shared.file_search).warm(id.clone());
        let _ = self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": id,
            "request": {"subtype": "file_suggestions", "query": ""},
        }));
    }

    /// Send one user prompt; the CLI starts (or queues) a turn.
    pub fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        {
            let mut queue = lock(&self.shared.queue);
            if !queue.supported {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Claude has not announced native queue lifecycle support",
                ));
            }
            queue.submitted.insert(client_id.into(), text.into());
        }
        lock(&self.shared.suggestions).sent();
        self.write_prompt(text, serde_json::json!({"type":"user", "uuid":client_id, "isAsync":true}))
    }

    pub fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        let request_id = self.take_request_id();
        lock(&self.shared.queue)
            .cancellations
            .insert(request_id.clone(), id.into());
        self.write_line(&serde_json::json!({
            "type":"control_request", "request_id":request_id,
            "request":{"subtype":"cancel_async_message","message_uuid":id}
        }))
    }

    pub fn send(&mut self, text: &str) -> io::Result<()> {
        lock(&self.shared.suggestions).sent();
        self.write_prompt(text, serde_json::json!({"type": "user"}))
    }

    /// Send one prompt under `uuid`, which the CLI keeps as its message's
    /// own: what a rewind or a fork names the prompt by.
    pub fn send_as(&mut self, uuid: &str, text: &str) -> io::Result<()> {
        lock(&self.shared.suggestions).sent();
        self.write_prompt(text, serde_json::json!({"type": "user", "uuid": uuid}))
    }

    /// Cut the conversation back to before the prompt `request` names,
    /// its files first when asked (`rewind`); answered on the ack.
    pub fn rewind(&mut self, request: RewindRequest) -> io::Result<RewindAck> {
        let request_id = self.take_request_id();
        let (reply, ack) = sync_channel(1);
        let line = lock(&self.shared.rewinds).begin(request_id, request, reply);
        self.write_line(&line)?;
        Ok(ack)
    }

    /// Where a fork starts: its session resumed at the entry before the
    /// prompt `request` names, or at its end, forked; answered once its
    /// session's file has been read.
    pub fn fork(&mut self, request: ForkRequest) -> io::Result<ForkAck> {
        let (reply, ack) = sync_channel(1);
        thread::Builder::new().name("ferrite-claude-fork".into()).spawn(move || {
            let _ = reply.send(rewind::fork(&request));
        })?;
        Ok(ack)
    }

    /// Stop one Subagent and nothing else: `stop_task` with its task id.
    pub fn stop_subagent(&mut self, key: &AgentKey) -> io::Result<()> {
        let id = lock(&self.shared.decoder).task_of(key).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "this subagent has no task to stop")
        })?;
        self.control(SessionControl::StopTask { id })
    }

    /// Interrupt Main's running turn over the stdio control protocol.
    /// Background agents, workflows and tasks survive it: the handshake
    /// declared `perTaskStopAffordance`.
    pub fn interrupt(&mut self) -> io::Result<()> {
        let request_id = self.take_request_id();
        self.write_line(&serde_json::json!({
            "type": "control_request",
            "request_id": request_id,
            "request": {"subtype": "interrupt"},
        }))
    }

    /// What the CLI said it can do, answered at spawn. Empty when this install
    /// did not answer the handshake — unknown, never assumed.
    pub fn capabilities(&self) -> &ClaudeCapabilities {
        &self.capabilities
    }

    /// Answer a `DecisionRequested`, quoting the id it arrived with.
    ///
    /// The CLI blocks the turn until this lands: `Allow` runs the tool,
    /// `Deny` feeds the message back as the tool's error and the turn carries
    /// on. Unlike `interrupt`, the request id is the CLI's, not Ferrite's —
    /// this is a response to its question, so it must not be renumbered.
    pub fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        let body = lock(&self.shared.requests).response(id, &answer).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Decision is not pending")
        })??;
        // Serialize response bookkeeping with stdout decoding: a progress or
        // cancellation frame can arrive as soon as this write reaches the CLI.
        let decoder = self.shared.decoder.clone();
        let mut decoder = lock(&decoder);
        self.write_line(&serde_json::json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": id,
                "response": body,
            },
        }))?;
        lock(&self.shared.requests).resolved(id);
        decoder.decision_resolved(id);
        Ok(())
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

    /// Ferrite numbers its own control requests; the CLI's ids are its own and
    /// are echoed back untouched (see `respond_to_decision`).
    fn take_request_id(&mut self) -> String {
        let id = format!("req_{}", self.next_request_id);
        self.next_request_id += 1;
        id
    }

    /// Write `text` as the message of `line`.
    fn write_prompt(&mut self, text: &str, mut line: serde_json::Value) -> io::Result<()> {
        self.running()?;
        let (shared, cwd, text) = (self.shared.clone(), self.cwd.clone(), text.to_owned());
        self.shared.outbox.write_made(names_files(&text, cwd.as_deref()), move || {
            let content = wire::input_content(&text, &lock(&shared.skills), cwd.as_deref());
            line["message"] = serde_json::json!({"role": "user", "content": content});
            line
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

/// A Session past its handshake, its reader fed by hand (`LineProbe`).
#[cfg(any(test, feature = "test-support"))]
pub(super) fn probe() -> io::Result<super::line_probe::LineProbe> {
    let (process, pipes) = super::line_probe::no_cli()?;
    let config = ClaudeConfig::default();
    let (mut session, mut reader, _) =
        ClaudeSession::open(process, pipes, Vec::new(), Carried::default(), config, None)?;
    session.frozen = true;
    let events = std::mem::replace(&mut session.events, sync_channel(0).1);
    Ok(super::line_probe::LineProbe::new(events, move |line| {
        reader.take(line).is_ok()
    }))
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        // The reader holds the process too, until the CLI's output ends:
        // ended here, or it never would. A frozen Session's is the
        // hand-off's.
        if !self.frozen {
            lock(&self.shared.process).end();
        }
    }
}

/// The thread reading the CLI's stdout, and all it keeps between lines:
/// what a freeze stops and carries. Only it reads stdout, so spawn learns
/// the initialize answer from it, on `waiter`.
struct Reader {
    lines: Lines<ChildStdout>,
    /// The part of a line read when a freeze stopped it.
    line: Vec<u8>,
    sender: ferrite_core::doorbell::SyncSender<SessionEvent>,
    shared: Shared,
    /// Whether the initialize answer is still to come.
    handshaking: bool,
    /// Spawn, waiting on that answer. A thawed reader has none: its spawn
    /// returned in the Server before.
    waiter: Option<SyncSender<ClaudeCapabilities>>,
    menu: menu::McpMenu,
    shells: shell_output::ShellOutputs,
    server: mcp::Server,
}

impl Reader {
    /// Read on a thread of its own, once what a freeze stopped beside it
    /// runs again.
    fn start(mut self) -> Reading<Option<Reader>> {
        self.shells.resume(&self.sender);
        self.menu.resume(&self.shared.stdin);
        Reading::start("ferrite-claude", self.lines.parking(), move || self.run())
    }

    /// Read until the CLI's output ends (`None`: the Session has closed,
    /// or is gone) or a freeze stops it (the reader, its helpers stopped).
    fn run(mut self) -> Option<Self> {
        let mut line = std::mem::take(&mut self.line);
        loop {
            match self.lines.next(&mut line) {
                Next::Line => {}
                Next::End => break,
                Next::Parked => {
                    self.menu.park();
                    self.shells.park();
                    self.line = line;
                    return Some(self);
                }
            }
            // Lossy rather than strict: a byte the CLI mangles must not end a
            // Session.
            let text = String::from_utf8_lossy(&line);
            if self.take(text.trim_end()).is_err() {
                return None;
            }
        }
        let shared = &self.shared;
        self.shells.stop_all();
        lock(&shared.file_search).disconnect();
        lock(&shared.control_replies).clear();
        // A setting still waiting on its answer learns the CLI is gone.
        lock(&shared.setting_reply).take();
        let _ = self
            .sender
            .send(closed_event(&shared.process, &shared.stderr_tail));
        None
    }

    /// Take in one line of the CLI's output.
    fn take(&mut self, text: &str) -> Result<(), Gone> {
        let Self {
            sender,
            shared,
            handshaking,
            waiter,
            menu,
            shells,
            server,
            ..
        } = self;
        let stdin = &shared.stdin;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return Ok(());
        };
        // Read before the line is handed on.
        server.note_subagent_calls(&value);
        shells.observe(&value, sender);
        if lock(&shared.file_search).observe(&value) {
            return Ok(());
        }
        if lock(&shared.rewinds).observe(&value, stdin) {
            return Ok(());
        }
        if server.observe(&value) {
            return Ok(());
        }
        if let Some(refusal) = wire::refusal(&value) {
            // A failed write means the CLI is gone, which EOF reports.
            let _ = write_line(stdin, &refusal);
            return Ok(());
        }
        let queue_events = lock(&shared.queue).observe(&value);
        for event in queue_events {
            send(sender, event)?;
        }
        lock(&shared.suggestions).observe(&value);
        lock(&shared.skills).observe(&value);
        lock(&shared.requests).observe(&value);
        let response = &value["response"];
        // Released before any event is sent: `set_setting` takes this
        // lock on the UI thread, the thread that drains the channel,
        // so holding it while parked on a full channel would wait
        // out a frame that can never come.
        let setting = if value["type"] == "control_response" {
            let mut pending = lock(&shared.setting_reply);
            let answers = pending.as_ref().is_some_and(|(id, _)| {
                response["request_id"].as_str() == Some(id.as_str())
            });
            answers.then(|| pending.take().expect("matched above").1)
        } else {
            None
        };
        if value["type"] == "control_response" {
            let mut limits = lock(&shared.limits_reply);
            if limits.as_deref().is_some_and(|id| response["request_id"].as_str() == Some(id)) {
                *limits = None;
                drop(limits);
                return send(sender, SessionEvent::RateLimits(wire::parse_account_usage(response)));
            }
        }
        if let Some(reply) = setting {
            let result = if response["subtype"] == "success" {
                Ok(())
            } else {
                Err(io::Error::other(
                    response["error"]
                        .as_str()
                        .unwrap_or("setting change refused"),
                ))
            };
            let _ = reply.send(result);
            return Ok(());
        }
        if value["type"] == "system" && value["subtype"] == "init" {
            menu.init_line(&value, stdin);
        }
        if value["type"] == "control_response" {
            if let Some(step) = menu.take(response["request_id"].as_str().unwrap_or_default())
            {
                if let Some(event) = menu.answered(step, &value, stdin) {
                    send(sender, event)?;
                }
                return Ok(());
            }
        }
        let control = lock(&shared.control_replies)
            .remove(response["request_id"].as_str().unwrap_or_default());
        if let Some(action) = control {
            if response["subtype"] != "success" {
                let message = response["error"].as_str().unwrap_or("control refused");
                send(
                    sender,
                    SessionEvent::ControlRefused {
                        control: action,
                        message: message.to_owned(),
                    },
                )?;
                send(
                    sender,
                    SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
                        id: None,
                        event: ferrite_core::activity::ExecutionEvent::Notice {
                            text: format!("control failed: {message}"),
                        },
                    }),
                )?;
                return Ok(());
            }
            if matches!(action, SessionControl::ReconnectMcp { .. }) {
                let id = format!(
                    "{}_mcp",
                    response["request_id"].as_str().unwrap_or("req_unknown")
                );
                lock(&shared.control_replies).insert(id.clone(), SessionControl::RefreshMcp);
                let request = serde_json::json!({
                    "type": "control_request",
                    "request_id": id,
                    "request": {"subtype": "mcp_status"},
                });
                if let Err(error) = write_line(stdin, &request) {
                    lock(&shared.control_replies)
                        .remove(request["request_id"].as_str().unwrap_or_default());
                    let _ = sender.send(SessionEvent::Activity(
                        ferrite_core::activity::ActivityEvent::MainContent {
                            id: None,
                            event: ferrite_core::activity::ExecutionEvent::Notice {
                                text: format!("control failed: {error}"),
                            },
                        },
                    ));
                }
            }
            for event in control_events(&action, &response["response"]) {
                send(sender, event)?;
            }
            return Ok(());
        }
        if *handshaking {
            if let Some(capabilities) = wire::parse_capabilities(&value, HANDSHAKE_REQUEST_ID) {
                // The MCP prompts are not in this menu yet; the settle
                // that fetches them starts now, before spawn returns.
                menu.begin(&capabilities.commands, stdin);
                // The command menu rides the same handshake line; announce
                // it on the event stream so the cockpit can fold it (#23).
                // An install that lists none announces nothing.
                if !capabilities.commands.is_empty() {
                    send(
                        sender,
                        SessionEvent::Commands {
                            commands: capabilities.commands.clone(),
                        },
                    )?;
                }
                // So does the permission mode — the meta row's chip.
                // Display-only; a CLI that named none shows none.
                if !capabilities.permission_mode.is_empty() {
                    send(
                        sender,
                        SessionEvent::PermissionMode {
                            mode: capabilities.permission_mode.clone(),
                        },
                    )?;
                }
                // And the model menu — the provider picker's rows (#25).
                // An install that lists none announces nothing.
                if !capabilities.models.is_empty() {
                    send(
                        sender,
                        SessionEvent::Models {
                            models: capabilities.models.clone(),
                        },
                    )?;
                }
                // And who the account is: its label, and the plan for the
                // usage popover's head.
                if capabilities.account != ferrite_core::account::AccountLabel::default() {
                    send(sender, SessionEvent::AccountLabel(capabilities.account.clone()))?;
                }
                // A second control response is not mistaken for it.
                *handshaking = false;
                if let Some(waiter) = waiter.take() {
                    let _ = waiter.send(capabilities);
                }
                return Ok(());
            }
        }
        // The token count a line carries goes first, so the context
        // ring has moved by the time the line's own event lands — and
        // the result's count is in before the turn is over.
        let events = lock(&shared.decoder).decode(&value);
        for event in events {
            if let SessionEvent::Commands { commands } = &event {
                menu.announced(commands);
            }
            // A full channel parks this thread, the OS pipe fills, and the
            // CLI blocks on its own write. Backpressure, never loss.
            send(sender, event)?;
        }
        Ok(())
    }
}

/// The items `get_context_usage` lists behind a category (`mcpTools`,
/// `skills.skillFrontmatter`, `memoryFiles`): each one's `key` and tokens.
fn context_items(list: &serde_json::Value, key: &str) -> Vec<ferrite_core::ContextItem> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(ferrite_core::ContextItem {
                name: item[key].as_str()?.to_owned(),
                tokens: item["tokens"].as_u64().unwrap_or(0),
            })
        })
        .collect()
}

/// The servers an `mcp_status` answer lists (`mcpServers`), each with how
/// it stands.
fn mcp_servers(list: &serde_json::Value) -> Vec<ferrite_core::McpServer> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|server| {
            Some(ferrite_core::McpServer {
                name: server["name"].as_str()?.to_owned(),
                status: match server["status"].as_str() {
                    Some("connected") => ferrite_core::McpStatus::Connected,
                    Some("connecting" | "pending") => ferrite_core::McpStatus::Connecting,
                    Some("needs-auth") => ferrite_core::McpStatus::NeedsAuth,
                    Some("failed") => ferrite_core::McpStatus::Failed,
                    Some("disabled") => ferrite_core::McpStatus::Disabled,
                    _ => ferrite_core::McpStatus::Unknown,
                },
                error: server["error"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

fn control_events(action: &SessionControl, response: &serde_json::Value) -> Vec<SessionEvent> {
    match action {
        SessionControl::RefreshContext => {
            let total = response["totalTokens"].as_u64().unwrap_or(0);
            let raw_max = response["rawMaxTokens"].as_u64();
            let details = ferrite_core::ContextDetails {
                is_auto_compact_enabled: response["isAutoCompactEnabled"].as_bool(),
                categories: response["categories"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|category| {
                        Some(ferrite_core::ContextCategory {
                            name: category["name"].as_str()?.to_owned(),
                            tokens: category["tokens"].as_u64().unwrap_or(0),
                        })
                    })
                    .collect(),
                mcp_tools: context_items(&response["mcpTools"], "name"),
                skills: context_items(&response["skills"]["skillFrontmatter"], "name"),
                memory_files: context_items(&response["memoryFiles"], "path"),
            };
            vec![
                SessionEvent::ContextUsage {
                    total_tokens: total,
                    context_window: raw_max,
                },
                SessionEvent::ContextDetails { details },
            ]
        }
        SessionControl::RefreshMcp => vec![SessionEvent::McpServers {
            servers: mcp_servers(&response["mcpServers"]),
        }],
        SessionControl::SetPermissionMode { mode } => {
            vec![SessionEvent::PermissionMode { mode: mode.clone() }]
        }
        SessionControl::ReconnectMcp { .. }
        | SessionControl::LoginMcp { .. }
        | SessionControl::ReloadMcp
        | SessionControl::StopTask { .. }
        | SessionControl::BackgroundTasks => Vec::new(),
    }
}

fn closed_event(child: &Mutex<Process>, stderr_tail: &Mutex<StderrTail>) -> SessionEvent {
    SessionEvent::Closed {
        reason: exit_reason(child, stderr_tail),
    }
}

/// A CLI that exited while starting says why on stderr: that, rather than
/// the broken pipe or the silence its exit left behind.
fn exited_at_start(
    child: &Mutex<Process>,
    stderr_tail: &Mutex<StderrTail>,
    error: io::Error,
) -> ClaudeSpawnError {
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        if matches!(lock(child).try_wait(), Ok(Some(_))) {
            return ClaudeSpawnError::Exited {
                reason: exit_reason(child, stderr_tail),
            };
        }
        thread::sleep(Duration::from_millis(10));
    }
    ClaudeSpawnError::Io(error)
}

fn exit_reason(child: &Mutex<Process>, stderr_tail: &Mutex<StderrTail>) -> String {
    let status = process::reap(child);
    let mut reason = match &status {
        Ok(status) => format!("claude CLI exited: {status}"),
        Err(e) => format!("claude CLI exit status unknown: {e}"),
    };
    if !matches!(&status, Ok(status) if status.success()) {
        let lines = settled_stderr(stderr_tail);
        if !lines.is_empty() {
            reason.push_str("\nstderr: ");
            reason.push_str(&lines.join("\n"));
        }
    }
    reason
}

/// A panicking thread must not take the Session down with it: the data behind
/// this lock is a process handle and a stderr tail, both still usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn spawn_error(program: &str, e: io::Error) -> ClaudeSpawnError {
    if e.kind() == io::ErrorKind::NotFound {
        ClaudeSpawnError::CliNotFound {
            program: program.to_string(),
        }
    } else {
        ClaudeSpawnError::Io(e)
    }
}

fn check_version(program: &str) -> Result<(), ClaudeSpawnError> {
    ferrite_core::disk::pump::waits();
    let output = Command::new(program)
        .arg("--version")
        .no_console_window()
        .agent_environment()
        .output()
        .map_err(|e| spawn_error(program, e))?;
    if !output.status.success() {
        return Err(ClaudeSpawnError::VersionCheckFailed {
            detail: format!("`{program} --version` {}", output.status),
        });
    }

    let reported = String::from_utf8_lossy(&output.stdout);
    let Some((found, version)) = parse_version(&reported) else {
        return Err(ClaudeSpawnError::VersionCheckFailed {
            detail: format!(
                "unrecognised `{program} --version` output: {:?}",
                reported.trim()
            ),
        });
    };
    if version < CLAUDE_CLI_MIN_VERSION {
        return Err(ClaudeSpawnError::CliVersionUnmet {
            found,
            required: MIN_VERSION_DISPLAY,
        });
    }
    if version >= CLAUDE_CLI_TESTED_BELOW {
        ferrite_core::log!(
            "claude CLI {found} is newer than Ferrite is tested against \
             (below {TESTED_BELOW_DISPLAY}); running it anyway"
        );
    }
    Ok(())
}

/// What the CLI is told at spawn about thinking and effort, as T3 Code
/// tells it (`ClaudeAdapterV2.ts` at 0fd48228, through the Agent SDK's
/// argv): adaptive thinking with summaries, by flag and by setting, for
/// every model, and the Thread's effort when it has one. A Thread's own
/// `--settings` comes later and replaces these, as a settings file
/// replaces them in T3.
fn thinking_args(effort: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--thinking=adaptive".to_string(),
        "--thinking-display=summarized".to_string(),
    ];
    args.extend(effort.map(|effort| format!("--effort={effort}")));
    args.extend([
        "--settings".to_string(),
        r#"{"showThinkingSummaries":true}"#.to_string(),
    ]);
    args
}

/// `--version` prints `2.1.243 (Claude Code)`; only the leading semver is
/// meaningful, and a pre-release suffix on any component is ignored.
pub(crate) fn parse_version(reported: &str) -> Option<(String, [u64; 3])> {
    let token = reported.split_whitespace().next()?;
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

/// Claude Code's way of titling a Thread: `claude -p` in print mode.
pub mod title {
    use crate::providers::oneshot::Form as TitleForm;

    /// The cheapest alias, so a Thread's name costs nothing an operator
    /// would notice.
    pub const MODEL: &str = "haiku";
    pub const EFFORT: &str = "low";

    /// Print mode, the cheap model, text output, no tools (the title must
    /// not be a Bash call), no saved session (a title turn is not a
    /// conversation to resume), no settings sources (so no project or user
    /// hooks run in the throwaway directory), and nobody to answer prompts
    /// (`--tools ""` should leave none, but one that did appear must be
    /// denied rather than hang). Each flag verified against `claude --help`
    /// of 2.1.259; `--max-turns` does not exist there, and the tool-less
    /// turn is single anyway. The prompt is the positional argument.
    pub fn fill(program: &str, prompt: &str) -> TitleForm {
        TitleForm {
            program: program.to_string(),
            args: [
                "-p",
                "--model",
                MODEL,
                "--effort",
                EFFORT,
                "--output-format",
                "text",
                "--tools",
                "",
                "--no-session-persistence",
                "--setting-sources",
                "",
                "--permission-prompts",
                "none",
                prompt,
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
    use crate::providers::line_probe;

    #[test]
    fn a_prompt_with_a_picture_is_sent_without_waiting_for_the_disk() {
        let dir = std::env::temp_dir().join(format!("ferrite-claude-prompt-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = dir.join("a.png");
        std::fs::write(&picture, b"a picture").unwrap();
        let (process, pipes, echo) = line_probe::echoing_cli();
        let (mut session, ..) =
            ClaudeSession::open(process, pipes, Vec::new(), Carried::default(), ClaudeConfig::default(), None).unwrap();
        let text = ferrite_core::prompt_files::compose("look", &[picture]);
        {
            let _pump = ferrite_core::disk::pump::serving();
            session.send_as("one", &text).unwrap();
            session.send_as("two", "and this").unwrap();
            session.interrupt().unwrap();
        }
        drop(session);
        let said = line_probe::told(echo);
        assert_eq!((&said[0]["uuid"], &said[0]["message"]["content"][0]["type"]), (&"one".into(), &"image".into()));
        assert_eq!(said[1]["uuid"], "two");
        assert_eq!(said[2]["request"]["subtype"], "interrupt");
    }

    /// A held account's CLI gets its token, and loses whatever would have
    /// outranked it; nothing it prints shows the token.
    #[test]
    fn a_held_account_runs_on_its_token_and_nothing_above_it() {
        let token = ferrite_core::protocol::Withheld::new("not-a-real-token");
        let mut command = std::process::Command::new("claude");
        command.env("ANTHROPIC_API_KEY", "from-the-caller");
        run_on(&mut command, &Backing::Token(token.clone()), None);
        let env: std::collections::HashMap<_, _> = command
            .get_envs()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value.map(|v| v.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(env["CLAUDE_CODE_OAUTH_TOKEN"].as_deref(), Some("not-a-real-token"));
        for name in OUTRANKING {
            assert_eq!(env[name], None, "{name} is taken away");
        }
        let config = ClaudeConfig {
            backing: Backing::Token(token),
            ..ClaudeConfig::default()
        };
        assert!(!format!("{config:?}").contains("not-a-real"));
    }

    /// An Endpoint's CLI waits an hour for its server's first word, unless
    /// its Session's environment names another wait, which it keeps.
    #[test]
    fn an_endpoints_cli_waits_an_hour_unless_told_otherwise() {
        let endpoint = Backing::Endpoint {
            name: ferrite_core::endpoint::EndpointName::parse("gpu").unwrap(),
            address: ferrite_core::endpoint::Address::parse("http://127.0.0.1:8080").unwrap(),
            key: ferrite_core::protocol::Withheld::new("none"),
            context: None,
        };
        let wait = |config_env: Vec<(String, std::ffi::OsString)>| {
            let config = ClaudeConfig {
                backing: endpoint.clone(),
                env: config_env,
                ..ClaudeConfig::default()
            };
            let command = command("claude", &config);
            command
                .get_envs()
                .find(|(name, _)| *name == "API_TIMEOUT_MS")
                .and_then(|(_, value)| Some(value?.to_string_lossy().into_owned()))
        };
        if std::env::var_os("API_TIMEOUT_MS").is_none() {
            assert_eq!(wait(Vec::new()).as_deref(), Some("3600000"));
        }
        let told = vec![("API_TIMEOUT_MS".to_string(), "60000".into())];
        assert_eq!(wait(told).as_deref(), Some("60000"));
    }

    /// T3 Code's spawn (`ClaudeAdapterV2.ts` at 0fd48228, through the
    /// Agent SDK 0.3.321's argv), for every effort. The model changes
    /// none of it: T3 asks every model for adaptive thinking, and CLI
    /// 2.1.330 announces one ladder for every model that takes an effort.
    #[test]
    fn the_spawn_asks_for_thinking_and_effort_as_t3_code_does() {
        const ON: &str = "--thinking=adaptive";
        const SHOWN: &str = "--thinking-display=summarized";
        const SETTINGS: &str = "--settings";
        const SUMMARIES: &str = r#"{"showThinkingSummaries":true}"#;
        let t3: [(Option<&str>, &[&str]); 6] = [
            (None, &[ON, SHOWN, SETTINGS, SUMMARIES]),
            (Some("low"), &[ON, SHOWN, "--effort=low", SETTINGS, SUMMARIES]),
            (Some("medium"), &[ON, SHOWN, "--effort=medium", SETTINGS, SUMMARIES]),
            (Some("high"), &[ON, SHOWN, "--effort=high", SETTINGS, SUMMARIES]),
            (Some("xhigh"), &[ON, SHOWN, "--effort=xhigh", SETTINGS, SUMMARIES]),
            (Some("max"), &[ON, SHOWN, "--effort=max", SETTINGS, SUMMARIES]),
        ];
        for (effort, args) in t3 {
            assert_eq!(thinking_args(effort), args, "{effort:?}");
        }
    }

    #[test]
    fn the_displayed_window_matches_the_pins() {
        assert_eq!(
            parse_version(MIN_VERSION_DISPLAY).map(|(_, v)| v),
            Some(CLAUDE_CLI_MIN_VERSION)
        );
        assert_eq!(
            parse_version(TESTED_BELOW_DISPLAY).map(|(_, v)| v),
            Some(CLAUDE_CLI_TESTED_BELOW)
        );
        assert!(CLAUDE_CLI_MIN_VERSION < CLAUDE_CLI_TESTED_BELOW);
    }

    /// The tested window is closed at the bottom and open at the top.
    #[test]
    fn the_next_major_is_untested_and_the_release_before_it_is_tested() {
        let last_tested = parse_version("2.99.99").unwrap().1;
        let next_major = parse_version("3.0.0").unwrap().1;
        assert!(last_tested < CLAUDE_CLI_TESTED_BELOW);
        assert!(next_major >= CLAUDE_CLI_TESTED_BELOW);
    }

    /// The version Ferrite is developed against has to sit inside its own pins.
    #[test]
    fn the_captured_fixture_version_is_supported() {
        let captured = parse_version("2.1.243").unwrap().1;
        assert!(captured >= CLAUDE_CLI_MIN_VERSION);
        assert!(captured < CLAUDE_CLI_TESTED_BELOW);
    }

    #[test]
    fn parses_the_real_version_banner() {
        assert_eq!(
            parse_version("2.1.243 (Claude Code)\n"),
            Some(("2.1.243".to_string(), [2, 1, 243]))
        );
    }

    #[test]
    fn the_pinned_boundary_is_met_and_one_below_is_not() {
        let at_pin = parse_version("2.1.224").unwrap().1;
        let below_pin = parse_version("2.1.223").unwrap().1;
        assert!(at_pin >= CLAUDE_CLI_MIN_VERSION);
        assert!(below_pin < CLAUDE_CLI_MIN_VERSION);
    }

    #[test]
    fn older_major_and_minor_lines_are_below_the_pin() {
        for older in ["1.9.999", "2.0.999"] {
            assert!(parse_version(older).unwrap().1 < CLAUDE_CLI_MIN_VERSION);
        }
    }

    #[test]
    fn a_prerelease_suffix_still_parses() {
        assert_eq!(
            parse_version("2.2.0-beta.3 (Claude Code)"),
            Some(("2.2.0-beta.3".to_string(), [2, 2, 0]))
        );
    }

    #[test]
    fn unparseable_banners_yield_nothing() {
        for garbage in ["", "\n", "Claude Code", "2.1", "v2.1.243", "x.y.z", "..."] {
            assert_eq!(
                parse_version(garbage),
                None,
                "should not parse: {garbage:?}"
            );
        }
    }
}

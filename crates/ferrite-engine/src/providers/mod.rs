//! Provider Sessions: one implementation per agent backend, end-to-end
//! (process + protocol + quirks). No shared transport middle layer unless
//! real duplication demands one.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::mpsc::{sync_channel, Receiver};

use ferrite_core::activity::AgentKey;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::prompt_files::FileSuggestion;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::Handed;
use ferrite_core::{ControlKind, DecisionAnswer, PermissionModeChoice, SessionControl, SessionEvent};

pub(crate) mod acp;
mod antigravity;
mod claude;
pub mod clis;
mod codex;
mod grok;
pub mod commands;
pub mod discover;
mod elicitation;
pub mod endpoint;
pub mod handoff;
pub mod limits;
#[cfg(any(test, feature = "test-support"))]
pub mod line_probe;
mod lines;
pub(crate) mod listeners;
pub mod local_servers;
pub(crate) mod model_cache;
pub(crate) mod oneshot;
mod outbox;
mod plugins;
pub(crate) mod process;
pub use process::within;
mod readers;
mod resume;
pub mod sign_in;
pub mod update;

/// The most a provider's line buffer keeps between lines (`lines`), and
/// the size it returns to once a rare huge line (a large tool result) has
/// grown it past that, so it is not held for the rest of the Session.
const LINE_KEEP: usize = 1024 * 1024;
const LINE_START: usize = 64 * 1024;

/// A setting change's answer: `Ok` once the change holds for the next
/// turn. A Session that keeps the setting itself has answered by the time
/// it hands this back; one whose provider must accept it answers when the
/// provider does, and nobody waits on it.
pub type SettingAck = Receiver<io::Result<()>>;

/// The answer to a change the Session applied itself.
pub fn applied() -> SettingAck {
    let (answer, ack) = sync_channel(1);
    let _ = answer.send(Ok(()));
    ack
}

/// A live provider Session, whatever backend serves it. Each provider
/// implements this end to end — process, protocol and quirks — and nothing
/// above this line knows which one it is holding.
///
/// No park: a Thread is parked by dropping its Session, which is the whole
/// lifecycle the caller needs and the only one a provider can honour.
pub trait Session {
    /// Provider-ranked file matches, answered on `reply`. Replies are
    /// transient, correlated to this request, and never enter the
    /// transcript. Unsupported Sessions let the caller use local discovery.
    fn search_files(&mut self, _query: &str, _reply: FileSearchReply) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native file search unavailable",
        ))
    }
    fn supports_control(&self, _kind: ControlKind) -> bool {
        false
    }
    fn control(&mut self, _action: SessionControl) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session does not support that control",
        ))
    }
    /// Ask the provider for its account's usage windows, with no model
    /// call. The answer is one `SessionEvent::RateLimits`, with neither
    /// window when the provider read none; `Unsupported` where the CLI has
    /// no such read.
    fn read_limits(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session cannot read its account's usage",
        ))
    }
    /// Whether the last `read_limits` found nothing because the account's
    /// sign-in expired or was revoked, where the provider says so.
    fn sign_in_expired(&self) -> bool {
        false
    }
    /// The bounded event stream. The pump drains this per frame.
    fn events(&self) -> &Receiver<SessionEvent>;
    fn send(&mut self, text: &str) -> io::Result<()>;
    /// Send a prompt under Ferrite's id `id`, what a rewind or a fork names
    /// it by (`rewind`, `fork`). A provider that names prompts itself just
    /// sends, and maps `id` to its own name for them.
    fn send_as(&mut self, _id: &str, text: &str) -> io::Result<()> {
        self.send(text)
    }
    /// Cut the conversation back to before the prompt `request` names,
    /// answered on the ack once the provider has (`Rewound`).
    fn rewind(&mut self, _request: RewindRequest) -> io::Result<RewindAck> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this agent cannot rewind its conversation",
        ))
    }
    /// Where a new conversation holding this one up to the prompt
    /// `request.before` names, without it — or the whole of it — comes
    /// from (`Forked`).
    fn fork(&mut self, _request: ForkRequest) -> io::Result<ForkAck> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this agent cannot fork its conversation",
        ))
    }
    fn enqueue(&mut self, _client_id: &str, _text: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native queuing is unavailable in this Session",
        ))
    }
    /// Whether input enqueued while a turn runs steers that turn — folded
    /// in at its next tool boundary — rather than waiting for the next
    /// one: then a queued prompt sent now needs no interrupt.
    fn steers(&self) -> bool {
        false
    }
    /// Whether what waits in its own queue while a turn runs joins that
    /// turn at its next tool round (`Delivery::Folding`), not the next.
    fn queue_folds(&self) -> bool {
        false
    }
    fn cancel_queued(&mut self, _id: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native queue cancellation is unavailable",
        ))
    }
    /// Change effort for the next turn without replacing this Session or
    /// its conversation. `None` restores the provider's configured default.
    fn set_effort(&mut self, _effort: Option<&str>) -> io::Result<SettingAck> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session cannot change effort",
        ))
    }
    /// Select the model for subsequent turns on this Session.
    fn set_model(&mut self, _model: Option<&str>) -> io::Result<SettingAck> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session cannot change model",
        ))
    }
    fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        Vec::new()
    }
    /// The sandbox the provider says this Session runs in, in `read-only`,
    /// `workspace-write` or `danger-full-access` words. `None` when the
    /// provider has none or has not said: a default is never guessed.
    fn sandbox(&self) -> Option<String> {
        None
    }
    /// Native follow-ups are optional; providers without them use the
    /// one-shot prediction path. These never enter the durable transcript.
    fn set_suggestions_enabled(&mut self, _enabled: bool) -> io::Result<()> {
        Ok(())
    }
    fn take_suggestion(&mut self) -> Option<String> {
        None
    }
    /// Interrupt Main's turn, and only that: Subagents, background tasks and
    /// workflows keep running (stopping one is `stop_subagent` or
    /// `SessionControl::StopTask`).
    fn interrupt(&mut self) -> io::Result<()>;
    /// Stop one Subagent, leaving Main and every other Subagent running.
    fn stop_subagent(&mut self, _key: &AgentKey) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session cannot stop a subagent",
        ))
    }
    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()>;

    /// Tell the provider what the Thread is now called, so its own session
    /// list agrees with Ferrite's.
    fn set_name(&mut self, _name: &str) -> io::Result<()> {
        Ok(())
    }

    /// The process whoever is watching memory should meter. `None` when
    /// there is no process — a scripted Session in a test, for instance.
    /// Providers answer the process worth metering: under a Windows `.cmd`
    /// shim that is the CLI beneath the cmd.exe wrapper, not the ~5MB
    /// wrapper itself.
    fn pid(&self) -> Option<u32> {
        None
    }

    /// The job everything it started is in, a handle of the caller's own
    /// (`local_servers`). `None` where there is none.
    #[cfg(windows)]
    fn job(&self) -> Option<std::os::windows::io::OwnedHandle> {
        None
    }

    /// Stop this Session where it stands, its process running on, for a
    /// restart to hand to the Server that replaces this one, or to take
    /// back here (`Spawner::thaw`).
    ///
    /// Events: whatever the Session produced before the freeze is still in
    /// `events()`, in order, and nothing comes after it. The caller drains
    /// `events()` into the Thread before handing the Thread's state over;
    /// the hand-off carries no event.
    ///
    /// `Ok`: the Session is frozen. It writes nothing more, and dropping it
    /// ends nothing: its process is the hand-off's. `Unsupported`: this
    /// kind of Session is never handed over. `WouldBlock`: not now —
    /// something in flight holds what a hand-off cannot carry (a reply
    /// someone waits on); the Session runs on untouched, and a later try
    /// may succeed. Any other error: the Session cannot go on, and the
    /// caller ends it as it would a Session whose provider died.
    fn freeze(&mut self) -> io::Result<handoff::SessionHandoff> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session cannot be handed over",
        ))
    }

    /// Whether `freeze` would hand this Session over now: `Ok`, or what it
    /// would refuse with. Asked without stopping anything, so a restart
    /// can wait out a `WouldBlock`.
    fn freezable(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this Session cannot be handed over",
        ))
    }

    /// Whether it holds a place on a self-hosted server (ADR 0057).
    fn holds_place(&self) -> bool {
        false
    }

    /// Whether the place it holds on a self-hosted server is wanted by
    /// another, or lost (ADR 0057): at rest, it ends at once.
    fn wanted(&self) -> bool {
        false
    }

    /// End it, then give back any place it holds as `why` says (ADR 0058).
    /// Dropped, it gives its place back as `GivenBack::Ended`.
    fn end(self: Box<Self>, why: GivenBack) {
        let _ = why;
    }
}

/// What a rewind asks of a Session (`Session::rewind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindRequest {
    /// The prompt to go back to before, by the id it was sent under.
    pub prompt: String,
    /// The latest prompt the operator saw, when it has an id: a provider
    /// that heard a later one refuses rather than cut what was not seen.
    pub latest: Option<String>,
    /// Restore the files the provider checkpointed to how they were when
    /// the prompt was sent, before the conversation is cut.
    pub files: bool,
    /// The provider's id of the conversation, as its Init named it.
    pub session: Option<String>,
}

/// A fork the provider is asked where to start (`Session::fork`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkRequest {
    /// The prompt the fork stops before, by the id it was sent under;
    /// `None` takes the whole conversation.
    pub before: Option<String>,
    /// The provider's id of the conversation, as its Init named it.
    pub session: Option<String>,
}

/// What the provider made of a rewind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewound {
    pub cut: Cut,
    /// What restoring the files changed, when they were asked for and the
    /// restore ran.
    pub files: Option<FilesRestored>,
}

/// How the conversation was cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cut {
    /// In place, in the live Session.
    InPlace,
    /// Not in place: the next Session resumes `session` at its entry `at`
    /// instead (`ResumePoint`), and this one should end.
    ResumeAt { session: String, at: String },
    /// Refused, in the provider's words; nothing was cut.
    Refused(String),
}

/// What a file restore changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilesRestored {
    pub files: usize,
    pub insertions: u64,
    pub deletions: u64,
}

pub type RewindAck = Receiver<io::Result<Rewound>>;

/// Where a fork's conversation comes from (`Session::fork`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Forked {
    /// A new provider conversation already made, by its id.
    Thread(String),
    /// Made by the next Session: `session` resumed at its entry `at` (at
    /// its end for `None`), forked (`ResumePoint`).
    ResumeAt { session: String, at: Option<String> },
    /// Nothing before the prompt: the fork starts a conversation afresh.
    Fresh,
}

pub type ForkAck = Receiver<io::Result<Forked>>;

/// Where a file search is answered (`Session::search_files`): the answer
/// rings the window's bell (ADR 0041).
pub type FileSearchReply = ferrite_core::doorbell::SyncSender<io::Result<Vec<FileSuggestion>>>;

impl Session for ClaudeSession {
    fn search_files(&mut self, query: &str, reply: FileSearchReply) -> io::Result<()> {
        ClaudeSession::search_files(self, query, reply)
    }

    fn supports_control(&self, kind: ControlKind) -> bool {
        ClaudeSession::supports_control(self, kind)
    }
    fn control(&mut self, action: SessionControl) -> io::Result<()> {
        ClaudeSession::control(self, action)
    }
    fn read_limits(&mut self) -> io::Result<()> {
        ClaudeSession::read_limits(self)
    }
    fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        ClaudeSession::enqueue(self, client_id, text)
    }
    /// An `isAsync` message sent while a turn runs is folded into it
    /// between tool rounds (`claude-steer-2.1.318`: its lifecycle starts
    /// mid-turn, the turn's `user_message_uuids` name it, one result ends
    /// both); with no further tool round it runs as the next turn.
    fn steers(&self) -> bool {
        true
    }
    fn queue_folds(&self) -> bool {
        true
    }
    fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        ClaudeSession::cancel_queued(self, id)
    }
    fn set_suggestions_enabled(&mut self, enabled: bool) -> io::Result<()> {
        ClaudeSession::set_suggestions_enabled(self, enabled)
    }
    fn take_suggestion(&mut self) -> Option<String> {
        ClaudeSession::take_suggestion(self)
    }

    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<SettingAck> {
        ClaudeSession::set_effort(self, effort)
    }
    fn set_model(&mut self, model: Option<&str>) -> io::Result<SettingAck> {
        ClaudeSession::set_model(self, model)
    }
    fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        ClaudeSession::permission_modes(self)
    }
    fn set_name(&mut self, name: &str) -> io::Result<()> {
        ClaudeSession::set_name(self, name)
    }
    fn events(&self) -> &Receiver<SessionEvent> {
        ClaudeSession::events(self)
    }

    fn send(&mut self, text: &str) -> io::Result<()> {
        ClaudeSession::send(self, text)
    }
    fn send_as(&mut self, id: &str, text: &str) -> io::Result<()> {
        ClaudeSession::send_as(self, id, text)
    }
    fn rewind(&mut self, request: RewindRequest) -> io::Result<RewindAck> {
        ClaudeSession::rewind(self, request)
    }
    fn fork(&mut self, request: ForkRequest) -> io::Result<ForkAck> {
        ClaudeSession::fork(self, request)
    }

    fn interrupt(&mut self) -> io::Result<()> {
        ClaudeSession::interrupt(self)
    }

    fn stop_subagent(&mut self, key: &AgentKey) -> io::Result<()> {
        ClaudeSession::stop_subagent(self, key)
    }

    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        ClaudeSession::respond_to_decision(self, id, answer)
    }

    fn pid(&self) -> Option<u32> {
        ClaudeSession::pid(self)
    }

    #[cfg(windows)]
    fn job(&self) -> Option<std::os::windows::io::OwnedHandle> {
        ClaudeSession::job(self)
    }

    fn freeze(&mut self) -> io::Result<handoff::SessionHandoff> {
        ClaudeSession::freeze(self).map(handoff::SessionHandoff::Cli)
    }

    fn freezable(&self) -> io::Result<()> {
        ClaudeSession::freezable(self)
    }

    fn holds_place(&self) -> bool {
        ClaudeSession::holds_place(self)
    }

    fn wanted(&self) -> bool {
        ClaudeSession::wanted(self)
    }

    fn end(self: Box<Self>, why: GivenBack) {
        ClaudeSession::end(*self, why)
    }
}

impl Session for CodexSession {
    fn search_files(&mut self, query: &str, reply: FileSearchReply) -> io::Result<()> {
        CodexSession::search_files(self, query, reply)
    }

    fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        CodexSession::permission_modes(self)
    }

    fn sandbox(&self) -> Option<String> {
        CodexSession::sandbox(self)
    }

    fn supports_control(&self, kind: ControlKind) -> bool {
        CodexSession::supports_control(self, kind)
    }
    fn control(&mut self, action: SessionControl) -> io::Result<()> {
        CodexSession::control(self, action)
    }
    fn read_limits(&mut self) -> io::Result<()> {
        CodexSession::read_limits(self)
    }
    fn sign_in_expired(&self) -> bool {
        CodexSession::sign_in_expired(self)
    }
    fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        CodexSession::enqueue(self, client_id, text)
    }
    /// `turn/steer`: what is enqueued while a turn runs joins it.
    fn steers(&self) -> bool {
        true
    }
    fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        CodexSession::cancel_queued(self, id)
    }
    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<SettingAck> {
        CodexSession::set_effort(self, effort).map(|()| applied())
    }
    fn set_model(&mut self, model: Option<&str>) -> io::Result<SettingAck> {
        CodexSession::set_model(self, model).map(|()| applied())
    }
    fn events(&self) -> &Receiver<SessionEvent> {
        CodexSession::events(self)
    }

    fn send(&mut self, text: &str) -> io::Result<()> {
        CodexSession::send(self, text)
    }
    fn send_as(&mut self, id: &str, text: &str) -> io::Result<()> {
        CodexSession::send_as(self, id, text)
    }
    fn rewind(&mut self, request: RewindRequest) -> io::Result<RewindAck> {
        CodexSession::rewind(self, request)
    }
    fn fork(&mut self, request: ForkRequest) -> io::Result<ForkAck> {
        CodexSession::fork(self, request)
    }

    fn interrupt(&mut self) -> io::Result<()> {
        CodexSession::interrupt(self)
    }

    fn stop_subagent(&mut self, key: &AgentKey) -> io::Result<()> {
        CodexSession::stop_subagent(self, key)
    }

    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        CodexSession::respond_to_decision(self, id, answer)
    }

    fn set_name(&mut self, name: &str) -> io::Result<()> {
        CodexSession::set_name(self, name)
    }

    fn pid(&self) -> Option<u32> {
        CodexSession::pid(self)
    }

    #[cfg(windows)]
    fn job(&self) -> Option<std::os::windows::io::OwnedHandle> {
        CodexSession::job(self)
    }

    fn freeze(&mut self) -> io::Result<handoff::SessionHandoff> {
        CodexSession::freeze(self).map(handoff::SessionHandoff::Cli)
    }

    fn freezable(&self) -> io::Result<()> {
        CodexSession::freezable(self)
    }
}

impl Session for AcpSession {
    fn supports_control(&self, kind: ControlKind) -> bool {
        AcpSession::supports_control(self, kind)
    }
    fn control(&mut self, action: SessionControl) -> io::Result<()> {
        AcpSession::control(self, action)
    }
    fn read_limits(&mut self) -> io::Result<()> {
        AcpSession::read_limits(self)
    }
    fn set_effort(&mut self, effort: Option<&str>) -> io::Result<SettingAck> {
        AcpSession::set_effort(self, effort)
    }
    fn set_model(&mut self, model: Option<&str>) -> io::Result<SettingAck> {
        AcpSession::set_model(self, model)
    }
    fn permission_modes(&self) -> Vec<PermissionModeChoice> {
        AcpSession::permission_modes(self)
    }
    fn events(&self) -> &Receiver<SessionEvent> {
        AcpSession::events(self)
    }
    fn send(&mut self, text: &str) -> io::Result<()> {
        AcpSession::send(self, text)
    }
    fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        AcpSession::enqueue(self, client_id, text)
    }
    fn steers(&self) -> bool {
        AcpSession::steers(self)
    }
    fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        AcpSession::cancel_queued(self, id)
    }
    fn interrupt(&mut self) -> io::Result<()> {
        AcpSession::interrupt(self)
    }
    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        AcpSession::respond_to_decision(self, id, answer)
    }
    fn pid(&self) -> Option<u32> {
        AcpSession::pid(self)
    }

    #[cfg(windows)]
    fn job(&self) -> Option<std::os::windows::io::OwnedHandle> {
        AcpSession::job(self)
    }

    fn freeze(&mut self) -> io::Result<handoff::SessionHandoff> {
        AcpSession::freeze(self).map(handoff::SessionHandoff::Cli)
    }

    fn freezable(&self) -> io::Result<()> {
        AcpSession::freezable(self)
    }
}

/// How a provider's account usage is read with no Thread (ADR 0055).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageRead {
    /// What a Session starts on, so that the turn below, if it runs, is
    /// the cheapest one: a model, its effort, and the CLI's arguments.
    pub model: Option<&'static str>,
    pub effort: Option<&'static str>,
    pub args: &'static [&'static str],
    /// The prompt of one turn run when `Session::read_limits` reads
    /// nothing, for a provider whose turns report usage the read does not.
    pub turn: Option<&'static str>,
}

/// Whether `provider`'s Sessions steer (`Session::steers`), before one runs.
pub(crate) fn steers(provider: ferrite_core::provider::Provider) -> bool {
    use ferrite_core::provider::Provider;
    match provider {
        Provider::Claude | Provider::Codex => true,
        Provider::Grok | Provider::Gemini => acp::dialect(provider).steers,
    }
}

/// How `provider`'s usage is read, or `None` if it cannot be: Grok's CLI
/// has no read and its turns report none.
pub fn usage_read(provider: ferrite_core::provider::Provider) -> Option<UsageRead> {
    use ferrite_core::provider::Provider;
    let read = UsageRead {
        model: None,
        effort: None,
        args: &[],
        turn: None,
    };
    match provider {
        Provider::Claude => Some(claude::USAGE_READ),
        Provider::Codex => Some(read),
        Provider::Grok => grok::DIALECT.fetch_limits.map(|_| read),
        Provider::Gemini => antigravity::DIALECT.fetch_limits.map(|_| read),
    }
}

/// What is known of a prompt handed to a Session that is gone.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Reading {
    Read,
    NotRead,
    /// Its agent may have read it, and this is why nobody can say.
    Unknown(String),
}

/// Why nobody says what became of a prompt handed to a conversation of
/// Codex's that is not the Thread's now.
pub(crate) const LEFT_ITS_QUEUE: &str = "Codex keeps its queue with a conversation this Thread is no longer on";

/// Whether `prompts_read` waits for the disk to say what `provider`'s agents
/// read: only Claude keeps a file that does.
pub(crate) fn files_what_it_read(provider: Provider) -> bool {
    provider == Provider::Claude
}

/// What became of each of the prompts `handed` over, once their Sessions
/// are gone. `now` is the conversation the Thread is on: where one that had
/// not said its name yet may have gone on.
pub(crate) fn prompts_read(handed: &[(String, Handed)], now: &Handed) -> HashMap<String, Reading> {
    let mut sessions: HashMap<&Handed, Vec<String>> = HashMap::new();
    for (id, to) in handed {
        sessions.entry(to).or_default().push(id.clone());
    }
    let mut readings = HashMap::new();
    for (to, ids) in sessions {
        let session = to.session.as_ref().or(now.session.as_ref().filter(|_| to.provider == now.provider));
        let mut read = HashSet::new();
        let unsure = match (to.provider, session) {
            (Provider::Claude, Some(session)) => match claude::prompts_read(session, &ids) {
                Ok(file) => {
                    read = file.read;
                    if file.damaged {
                        Some("part of Claude's own record of the conversation cannot be read".into())
                    } else {
                        to.session.is_none().then(|| "Claude had not said which conversation it was on".into())
                    }
                }
                Err(error) => Some(format!("Claude's own record of the conversation cannot be read: {error}")),
            },
            (Provider::Claude, None) => Some("Claude had not said which conversation it was on".into()),
            (Provider::Codex, _) => Some(LEFT_ITS_QUEUE.into()),
            (provider, _) => Some(format!("{} does not say what it has read", provider.cli_name())),
        };
        let unread = unsure.map_or(Reading::NotRead, Reading::Unknown);
        readings.extend(ids.into_iter().map(|id| {
            let reading = if read.contains(&id) { Reading::Read } else { unread.clone() };
            (id, reading)
        }));
    }
    readings
}

pub use claude::discovery::list as claude_sessions;
/// What installs the plugins a setup sync turns on (ADR 0050).
pub use plugins::installs as plugin_installs;
pub use resume::{ResumeFailure, ResumeRefused};
/// Each Provider's title filler, beside its Session — the titler runs
/// whichever the Thread's Provider is.
pub use claude::title as claude_title;
#[cfg(test)]
pub(crate) use claude::command as claude_command;
pub use claude::{
    Backing, ClaudeCapabilities, ClaudeConfig, ClaudeSession, ClaudeSpawnError, CLAUDE_CLI_MIN_VERSION,
    CLAUDE_CLI_TESTED_BELOW,
};
pub use codex::catalog::list as codex_models;
pub use codex::discovery::list as codex_sessions;
pub(crate) use codex::is_steer_id;
pub(crate) use codex::launch as codex_launch;
pub use codex::title as codex_title;
pub use codex::{
    CodexCapabilities, CodexConfig, CodexSession, CodexSpawnError, CODEX_CLI_MIN_VERSION,
    CODEX_CLI_TESTED_BELOW,
};
pub use acp::{AcpConfig, AcpMcpServer, AcpSession, AcpSpawnError};
pub use antigravity::title as antigravity_title;
pub use grok::title as grok_title;


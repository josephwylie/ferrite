//! Server runtime for local/remote managed subagents and ACP MCP tool dispatch.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ferrite_core::doorbell;

use ferrite_core::protocol::{
    decode_session_event, encode_session_event, WireAnswer, WireInput,
};
use ferrite_core::provider::Provider;
use ferrite_core::runtime_mode::RuntimeMode;
use ferrite_core::server::ServerId;
use ferrite_core::wake::{Outcome as WakeOutcome, Source as WakeSource, Wake};
use ferrite_core::{DecisionAnswer, SessionEvent, ThreadId, TurnOutcome};
use ferrite_engine::api::schema::{
    MachineParams, SubagentHostAnswerParams, SubagentHostParams, SubagentHostPollParams,
    SubagentHostSendParams, SubagentHostStartParams, SubagentListParams, SubagentParams,
    SubagentSendParams, SubagentStartParams, ThreadStartParams, ToolsCallParams, ToolsListParams,
};
use ferrite_engine::api::tools::Answer;
use ferrite_engine::api::{Api, ApiError, CallerId, Code, Method};
use ferrite_engine::engine::{
    AgentLaunch, EngineHandoff, Given, ManagedStatus, ManagedSubagentInfo, ManagedSubagentSpec,
    SpawnRequest,
};
use ferrite_engine::providers::handoff::SessionHandoff;
use ferrite_engine::providers::Session;
use ferrite_engine::session::SessionLifecycle;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::delegates;
use super::peers::{PeerFailure, Peers, WAIT_PIECE};
use super::Server;

const HOST_RETENTION: Duration = Duration::from_secs(300);
const POLL_PIECE_MS: u64 = 30_000;
const REMOTE_CHANNEL_CAP: usize = 1024;
/// How long a remote Subagent's host that does not answer is asked again
/// before the Subagent's turn ends: longer than a restart's gap there, so
/// a host that restarts is waited for and one that is gone is not.
const HOST_GAP: Duration = Duration::from_secs(30);
/// The pause before such a host is asked again.
const HOST_RETRY: Duration = Duration::from_secs(2);
const WAKE_SUMMARY_BUDGET: usize = 16_000;

struct PollWaiter {
    caller: CallerId,
    request_id: String,
    after_seq: u64,
    deadline: Instant,
}

/// A Subagent this Server hosts for a Thread on another machine. A
/// restart carries it, its Session handed over beside it
/// (`EngineHandoff::carry_ephemeral`); the polls it owes are answered
/// first (`SubagentRuntime::freeze`), and their callers ask again.
#[derive(Serialize, Deserialize)]
struct HostedSubagent {
    launch: HostedLaunch,
    #[serde(skip)]
    session: Option<SessionLifecycle>,
    pending_prompts: VecDeque<String>,
    turn_active: bool,
    /// Its turn waits on a Decision its caller's operator owes.
    #[serde(default)]
    asking: bool,
    next_steer_seq: u64,
    events: Vec<(u64, WireInput)>,
    next_seq: u64,
    done: bool,
    #[serde(with = "ferrite_core::clock::carried::option")]
    ended_at: Option<Instant>,
    #[serde(skip)]
    waiters: Vec<PollWaiter>,
}

/// What a hosted Subagent's Session was started with: a thawed one is
/// built as it was.
#[derive(Serialize, Deserialize)]
struct HostedLaunch {
    provider: Provider,
    /// The account its Session runs on (ADR 0055). Absent from a Server
    /// before accounts: the CLI's own sign-in.
    #[serde(default)]
    account: ferrite_core::account::Account,
    model: Option<String>,
    effort: Option<String>,
    title: Option<String>,
    cwd: PathBuf,
    mode: Option<RuntimeMode>,
}

impl HostedLaunch {
    fn request(&self) -> SpawnRequest<'_> {
        SpawnRequest {
            thread: None,
            provider: self.provider,
            account: self.account.clone(),
            model: self.model.as_deref(),
            effort: self.effort.as_deref(),
            resume: None,
            resume_at: None,
            permission_mode: None,
            name: self.title.as_deref(),
            cwd: Some(&self.cwd),
            additional_directories: Vec::new(),
            launch: AgentLaunch::default(),
            owner: None,
            cap: self.mode,
            delegated_from: None,
        }
    }
}

impl HostedSubagent {
    /// End it as `stop` ends it: its caller's next poll hears it is done.
    fn end(&mut self) {
        self.session = None;
        self.pending_prompts.clear();
        self.turn_active = false;
        self.done = true;
        self.ended_at = Some(ferrite_core::clock::instant());
    }

    /// Freeze its Session into `handoff` as `id`, once what it had sent is
    /// taken into its events. One that cannot be frozen ends as `stop`
    /// ends it.
    fn freeze(&mut self, id: &str, handoff: &mut EngineHandoff) {
        let Some(lifecycle) = self.session.as_mut() else {
            return;
        };
        let frozen = match lifecycle.session_mut() {
            Some(session) => session.freeze(),
            None => Err(io::Error::new(io::ErrorKind::WouldBlock, "still starting")),
        };
        let frozen = match frozen {
            Ok(frozen) => frozen,
            Err(error) => {
                ferrite_core::log!("hosted subagent {id}: not handed over, so it ends: {error}");
                self.end();
                return;
            }
        };
        take_events(self, ferrite_core::clock::instant(), usize::MAX);
        if self.done {
            frozen.end();
        } else {
            handoff.carry_ephemeral(id.to_string(), frozen);
        }
    }
}

struct PendingToolCall {
    caller: CallerId,
    request_id: String,
    answer: Receiver<Answer>,
}

/// A restart carries the hosted Subagents and the last id given one, so
/// no id is given twice; a tool call the API owes ends with its
/// connection.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct SubagentRuntime {
    hosted: HashMap<String, HostedSubagent>,
    next_hosted: u64,
    #[serde(skip)]
    tool_calls: Vec<PendingToolCall>,
}

impl SubagentRuntime {
    fn alloc_host_id(&mut self) -> String {
        self.next_hosted = self.next_hosted.saturating_add(1);
        format!("rsub-{}", self.next_hosted)
    }

    /// Whether a tool call asked through the API still waits for its answer.
    pub(super) fn answering_tool_calls(&self) -> bool {
        !self.tool_calls.is_empty()
    }

    /// Whether a Subagent hosted here for another machine works on its turn.
    pub(super) fn hosted_at_work(&self) -> bool {
        self.hosted.values().any(|hosted| hosted.turn_active && !hosted.asking)
    }

    /// Whether a hosted Subagent's Session cannot be frozen yet, and may
    /// be once it has waited: one still starting, or one with a reply
    /// in flight (`Session::freezable`).
    pub(super) fn hosted_unfreezable(&self) -> bool {
        self.hosted
            .values()
            .filter_map(|hosted| hosted.session.as_ref())
            .any(|lifecycle| {
                lifecycle.is_starting()
                    || lifecycle.session().is_some_and(|session| {
                        session
                            .freezable()
                            .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
                    })
            })
    }

    /// Freeze each hosted Subagent's Session into `handoff`, and answer
    /// each poll it owes with what it has: its caller asks again, of the
    /// Server that follows.
    pub(super) fn freeze(&mut self, handoff: &mut EngineHandoff, api: &mut Api) {
        for (id, hosted) in &mut self.hosted {
            hosted.freeze(id, handoff);
            for waiter in std::mem::take(&mut hosted.waiters) {
                let answer = hosted_poll_response(hosted, waiter.after_seq);
                api.reply(waiter.caller, waiter.request_id, Ok(answer));
            }
        }
    }

    /// What a restart carries of it beside the Sessions: `None` when it
    /// cannot be written down, and the Subagents it hosts end there.
    pub(super) fn carry(&self) -> Option<Value> {
        serde_json::to_value(self)
            .inspect_err(|error| ferrite_core::log!("hosted subagents not handed over: {error}"))
            .ok()
    }
}

/// What a remote Subagent's Session asks its host beside its polls. Each
/// goes out in the order asked, once its launch there has answered
/// (`Follower::send_controls`).
enum Control {
    Answer { decision: String, answer: WireAnswer },
    Send { message: String },
    Stop,
}

impl Control {
    fn method(&self, host_id: &str) -> Method {
        let subagent = host_id.to_string();
        match self {
            Control::Answer { decision, answer } => {
                Method::SubagentHostAnswer(SubagentHostAnswerParams {
                    subagent,
                    decision: decision.clone(),
                    answer: answer.clone(),
                })
            }
            Control::Send { message } => Method::SubagentHostSend(SubagentHostSendParams {
                subagent,
                message: message.clone(),
            }),
            Control::Stop => Method::SubagentHostStop(SubagentHostParams { subagent }),
        }
    }

    /// Say that it did not reach the host, as `detail` says why: in the
    /// Subagent's transcript, and a follow-up ends its turn.
    fn failed(&self, events: &doorbell::SyncSender<SessionEvent>, detail: String) {
        match self {
            Control::Answer { .. } => {
                ferrite_core::log!("remote subagent decision answer failed: {detail}");
                let _ = events.send(notice(format!(
                    "Decision answer did not reach remote subagent: {detail}"
                )));
            }
            Control::Send { .. } => {
                ferrite_core::log!("remote subagent follow-up send failed: {detail}");
                let _ = events.send(notice(format!(
                    "Follow-up message did not reach remote subagent: {detail}"
                )));
                let _ = events.send(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Error(detail),
                    cost_usd: None,
                });
            }
            Control::Stop => ferrite_core::log!("remote subagent stop failed: {detail}"),
        }
    }
}

/// How long a remote Subagent's host has not answered: it is asked again
/// for [`HOST_GAP`], so a host that restarts is waited for.
#[derive(Default)]
struct Gap {
    since: Option<Instant>,
}

impl Gap {
    /// Whether to ask the host again, having paused [`HOST_RETRY`]: not
    /// once [`HOST_GAP`] has passed since it first did not answer.
    fn wait_out(&mut self) -> bool {
        let since = *self.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= HOST_GAP {
            return false;
        }
        thread::sleep(HOST_RETRY);
        true
    }
}

/// Ask the host `server` `method` across its gap: a call that failed
/// before its request went out is asked again (`Gap`). One that failed
/// after may have been carried out there, so it is not.
fn ask_host(peers: &Peers, server: &ServerId, method: &Method) -> Result<Value, PeerFailure> {
    let mut gap = Gap::default();
    loop {
        match peers.call(server, method.clone()) {
            Ok(answer) => return Ok(answer),
            Err(call) if !call.sent && gap.wait_out() => {}
            Err(call) => return Err(call.failure),
        }
    }
}

/// What a remote Subagent's Session shares with the worker that follows
/// it on its host. A freeze reads it whole, so the worker changes it only
/// under its lock: an event goes into the Session's events in the same
/// step that counts it taken.
#[derive(Default)]
struct Remote {
    /// `interrupt` stopped it, or it was dropped running.
    stopped: bool,
    /// `freeze` stopped it: its worker takes nothing more, and dropping it
    /// stops nothing, since the Session goes on from its hand-off.
    frozen: bool,
    /// It said its last: its worker has ended.
    finished: bool,
    /// The host and the Subagent's id there, once its launch answered.
    target: Option<(ServerId, String)>,
    /// The `seq` of the last event it took from the host.
    after_seq: u64,
    /// Calls to the host still out: a follow-up, a Decision answer, a stop.
    calls: usize,
}

impl Remote {
    /// Whether its worker stops.
    fn halted(&self) -> bool {
        self.stopped || self.frozen
    }

    /// Whether a freeze would hand it over now: not while a call to its
    /// host is out, or its launch there has not answered.
    fn freezable(&self, machine: &str) -> io::Result<()> {
        if self.calls > 0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("a call to {machine} is still out"),
            ));
        }
        if self.target.is_none() && !self.finished {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("its launch on {machine} has not answered"),
            ));
        }
        Ok(())
    }
}

/// A call to a remote Subagent's host, counted out until it is dropped
/// (`Remote::calls`).
struct Call(Arc<Mutex<Remote>>);

impl Call {
    fn out(remote: &Arc<Mutex<Remote>>) -> Self {
        if let Ok(mut state) = remote.lock() {
            state.calls += 1;
        }
        Self(Arc::clone(remote))
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.calls = state.calls.saturating_sub(1);
        }
    }
}

/// A remote Subagent's Session, frozen: the host it follows and how far
/// it took its events. Its first prompt went out with its launch.
#[derive(Serialize, Deserialize)]
struct RemoteHandoff {
    machine: String,
    /// `None`: its launch failed.
    target: Option<(ServerId, String)>,
    /// The `seq` of the last event it took: the Session that thaws asks
    /// for what came after.
    after_seq: u64,
    /// It said its last, so nothing follows it.
    finished: bool,
}

struct RemoteSubagentSession {
    events: Receiver<SessionEvent>,
    prompt_tx: Mutex<Option<mpsc::Sender<String>>>,
    control_tx: mpsc::Sender<(Control, Call)>,
    remote: Arc<Mutex<Remote>>,
    provider: Provider,
    machine: String,
}

struct RemoteLaunchSpec {
    machine: String,
    checkout: Option<PathBuf>,
    project: Option<String>,
    repository: Option<String>,
    provider: Provider,
    model: Option<String>,
    effort: Option<String>,
    /// The held account it runs on there: its parent's, on its provider.
    account: Option<ferrite_core::account::AccountId>,
    title: Option<String>,
    mode: Option<RuntimeMode>,
}

/// What follows a remote Subagent on its host, on a thread of its own.
struct Follower {
    peers: Arc<Peers>,
    machine: String,
    events: doorbell::SyncSender<SessionEvent>,
    remote: Arc<Mutex<Remote>>,
}

/// The remote Subagents' Sessions a restart handed over, reached through
/// `peers`: each thawed follows its host again, after the last event it
/// took; each that nothing thaws is stopped there.
pub(super) fn given(peers: Arc<Peers>) -> Box<dyn Given> {
    Box::new(Remotes { peers })
}

struct Remotes {
    peers: Arc<Peers>,
}

impl Given for Remotes {
    fn thaw(&mut self, handoff: SessionHandoff) -> io::Result<Box<dyn Session>> {
        let SessionHandoff::Processless { provider, state } = handoff else {
            handoff.end();
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a remote Subagent's Session has no process here",
            ));
        };
        let frozen: RemoteHandoff = serde_json::from_value(state).map_err(io::Error::other)?;
        let session = RemoteSubagentSession::thaw(Arc::clone(&self.peers), provider, frozen);
        Ok(Box::new(session))
    }

    /// A remote Subagent still running is stopped on its host, off the
    /// pump, across the host's gap; any other hand-off ends its process.
    fn end(&mut self, handoff: SessionHandoff) {
        let SessionHandoff::Processless { state, .. } = handoff else {
            return handoff.end();
        };
        let Ok(frozen) = serde_json::from_value::<RemoteHandoff>(state) else {
            return;
        };
        let (false, Some((server, host_id))) = (frozen.finished, frozen.target) else {
            return;
        };
        let peers = Arc::clone(&self.peers);
        let machine = frozen.machine;
        let _ = thread::Builder::new()
            .name("ferrite-remote-subagent-stop".into())
            .spawn(move || {
                ferrite_core::spawn::serve_the_operator();
                let stop = Method::SubagentHostStop(SubagentHostParams { subagent: host_id });
                if let Err(failure) = ask_host(&peers, &server, &stop) {
                    let detail = format_peer_failure(&machine, &failure);
                    ferrite_core::log!("remote subagent stop failed: {detail}");
                }
            });
    }
}

impl RemoteSubagentSession {
    fn spawn(peers: Arc<Peers>, spec: RemoteLaunchSpec) -> Self {
        let (prompt_tx, prompt_rx) = mpsc::channel::<String>();
        let machine = spec.machine.clone();
        let (session, follower, control) =
            Self::around(peers, spec.provider, machine, Remote::default());
        *session.prompt_tx.lock().expect("a new lock") = Some(prompt_tx);
        let _ = thread::Builder::new()
            .name("ferrite-remote-subagent".into())
            .spawn(move || {
                ferrite_core::spawn::serve_the_operator();
                follower.launch(spec, prompt_rx, control);
            });
        session
    }

    /// The Session `frozen` holds, following its host again: its first
    /// prompt went out with its launch, so what it is sent is a follow-up.
    fn thaw(peers: Arc<Peers>, provider: Provider, frozen: RemoteHandoff) -> Self {
        let remote = Remote {
            finished: frozen.finished,
            target: frozen.target.clone(),
            after_seq: frozen.after_seq,
            ..Remote::default()
        };
        let (session, follower, control) = Self::around(peers, provider, frozen.machine, remote);
        if let (false, Some((server, host_id))) = (frozen.finished, frozen.target) {
            follower.send_controls(&server, &host_id, control);
            let _ = thread::Builder::new()
                .name("ferrite-remote-subagent".into())
                .spawn(move || {
                    ferrite_core::spawn::serve_the_operator();
                    follower.follow(&server, &host_id);
                });
        }
        session
    }

    /// The Session, what follows it on its host, and what it asks there
    /// beside its polls, for its follower to send.
    fn around(
        peers: Arc<Peers>,
        provider: Provider,
        machine: String,
        remote: Remote,
    ) -> (Self, Follower, Receiver<(Control, Call)>) {
        let (events_tx, events_rx) = doorbell::sync_channel(REMOTE_CHANNEL_CAP);
        let (control_tx, control_rx) = mpsc::channel();
        let remote = Arc::new(Mutex::new(remote));
        let follower = Follower {
            peers,
            machine: machine.clone(),
            events: events_tx,
            remote: Arc::clone(&remote),
        };
        let session = Self {
            events: events_rx,
            prompt_tx: Mutex::new(None),
            control_tx,
            remote,
            provider,
            machine,
        };
        (session, follower, control_rx)
    }

    fn state(&self) -> io::Result<std::sync::MutexGuard<'_, Remote>> {
        self.remote
            .lock()
            .map_err(|_| io::Error::other("remote subagent state lock poisoned"))
    }

    /// Ask the host `control`, after what was asked before it; counted
    /// out until it is answered or fails.
    fn ask(&self, control: Control) -> io::Result<()> {
        let call = Call::out(&self.remote);
        self.control_tx
            .send((control, call))
            .map_err(|_| io::Error::other("remote subagent worker ended"))
    }

    /// Stop the Subagent on its host, unless it ended or froze.
    fn stop_on_host(&self) {
        {
            let Ok(mut state) = self.remote.lock() else {
                return;
            };
            if state.finished || state.halted() {
                return;
            }
            state.stopped = true;
        }
        let _ = self.ask(Control::Stop);
    }

    fn send_followup(&self, message: String) -> io::Result<()> {
        if self.state()?.finished {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "remote subagent session is closed",
            ));
        }
        self.ask(Control::Send { message })
    }
}

/// A line the Subagent's transcript shows.
fn notice(text: String) -> SessionEvent {
    SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
        id: None,
        event: ferrite_core::activity::ExecutionEvent::Notice { text },
    })
}

impl Session for RemoteSubagentSession {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }

    fn send(&mut self, text: &str) -> io::Result<()> {
        let initial = self
            .prompt_tx
            .lock()
            .map_err(|_| io::Error::other("remote subagent prompt lock poisoned"))?
            .take();
        if let Some(tx) = initial {
            return tx
                .send(text.to_string())
                .map_err(|_| io::Error::other("remote subagent worker ended"));
        }
        self.send_followup(text.to_string())
    }

    fn enqueue(&mut self, _client_id: &str, text: &str) -> io::Result<()> {
        self.send_followup(text.to_string())
    }

    fn interrupt(&mut self) -> io::Result<()> {
        self.stop_on_host();
        Ok(())
    }

    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        self.ask(Control::Answer {
            decision: id.to_string(),
            answer: WireAnswer::from(&answer),
        })
    }

    fn freezable(&self) -> io::Result<()> {
        self.state()?.freezable(&self.machine)
    }

    /// Its worker takes no event past the last it put into `events()`,
    /// and the Session that thaws asks its host for what came after. The
    /// Subagent runs on there.
    fn freeze(&mut self) -> io::Result<SessionHandoff> {
        let mut state = self.state()?;
        state.freezable(&self.machine)?;
        state.frozen = true;
        let frozen = RemoteHandoff {
            machine: self.machine.clone(),
            target: state.target.clone(),
            after_seq: state.after_seq,
            finished: state.finished || state.stopped,
        };
        Ok(SessionHandoff::Processless {
            provider: self.provider,
            state: serde_json::to_value(frozen).map_err(io::Error::other)?,
        })
    }
}

impl Drop for RemoteSubagentSession {
    fn drop(&mut self) {
        self.stop_on_host();
    }
}

impl Follower {
    /// Launch the Subagent on its host with the first prompt the Session
    /// is sent, then send it what the Session asks (`control`) and follow
    /// it there.
    fn launch(
        self,
        spec: RemoteLaunchSpec,
        prompt_rx: Receiver<String>,
        control: Receiver<(Control, Call)>,
    ) {
        let Ok(prompt) = prompt_rx.recv() else {
            self.finish();
            return;
        };
        if self.halted() {
            self.finish();
            return;
        }
        let peer = match self.peers.identify(&spec.machine) {
            Ok(peer) => peer,
            Err(err) => return self.fail(format_peer_failure(&spec.machine, &err)),
        };
        if let Err(refusal) = peer.refuse_served(spec.model.as_deref()) {
            return self.fail(refusal);
        }
        if self.halted() {
            self.finish();
            return;
        }
        let cwd = match resolve_remote_cwd(
            &self.peers,
            &peer.server,
            &spec.machine,
            spec.checkout.as_deref(),
            spec.project.as_deref(),
            spec.repository.as_deref(),
        ) {
            Ok(cwd) => cwd,
            Err(msg) => return self.fail(msg),
        };
        if self.halted() {
            self.finish();
            return;
        }
        let start = Method::SubagentHostStart(SubagentHostStartParams {
            task: prompt,
            cwd,
            provider: Some(spec.provider),
            model: spec.model,
            effort: spec.effort,
            title: spec.title,
            mode: spec.mode,
            account: spec.account,
        });
        let started = match self.peers.call(&peer.server, start).map_err(PeerFailure::from) {
            Ok(val) => val,
            // `peers` reads an unknown method, or an answer this Server
            // cannot read, as an older `ferrited`.
            Err(PeerFailure::Unsupported(_)) => {
                return self.fail(format!(
                    "{} runs an older ferrited that does not support remote subagents yet: update ferrited there.",
                    spec.machine
                ));
            }
            Err(err) => return self.fail(format_peer_failure(&spec.machine, &err)),
        };

        let Some(host_id) = started["subagent"].as_str().map(str::to_string) else {
            return self.fail(format!("{} returned no remote subagent id.", spec.machine));
        };
        let stopped_during_start = match self.remote.lock() {
            Ok(mut state) => {
                state.target = Some((peer.server.clone(), host_id.clone()));
                state.stopped
            }
            Err(_) => true,
        };
        // A stop asked meanwhile waits in `control`, in its turn.
        self.send_controls(&peer.server, &host_id, control);
        if stopped_during_start {
            self.finish();
            return;
        }
        self.follow(&peer.server, &host_id);
    }

    /// Send the Subagent `host_id` on `server` what its Session asks
    /// beside its polls, one at a time in the order asked, each across the
    /// host's gap (`ask_host`), on a thread of its own: until the Session
    /// is gone and nothing it asked is left.
    fn send_controls(
        &self,
        server: &ServerId,
        host_id: &str,
        control: Receiver<(Control, Call)>,
    ) {
        let peers = Arc::clone(&self.peers);
        let machine = self.machine.clone();
        let events = self.events.clone();
        let (server, host_id) = (server.clone(), host_id.to_string());
        let _ = thread::Builder::new()
            .name("ferrite-remote-subagent-calls".into())
            .spawn(move || {
                ferrite_core::spawn::serve_the_operator();
                for (asked, call) in control {
                    if let Err(failure) = ask_host(&peers, &server, &asked.method(&host_id)) {
                        asked.failed(&events, format_peer_failure(&machine, &failure));
                    }
                    drop(call);
                }
            });
    }

    /// Follow the Subagent `host_id` on `server` until it ends, its
    /// Session stops or freezes: poll its events after the last taken. A
    /// poll only reads, so one that fails is asked again across the host's
    /// gap (`Gap`), however it failed.
    fn follow(self, server: &ServerId, host_id: &str) {
        let mut gap = Gap::default();
        loop {
            let after_seq = match self.remote.lock() {
                Ok(state) if !state.halted() => state.after_seq,
                _ => return,
            };
            let polled = self.peers.call(
                server,
                Method::SubagentHostPoll(SubagentHostPollParams {
                    subagent: host_id.to_string(),
                    after_seq,
                    timeout_ms: Some(POLL_PIECE_MS),
                }),
            );
            match polled.map_err(PeerFailure::from) {
                Ok(val) => {
                    gap = Gap::default();
                    for item in val["events"].as_array().into_iter().flatten() {
                        let seq = item["seq"].as_u64();
                        let event = serde_json::from_value::<WireInput>(item["event"].clone())
                            .ok()
                            .and_then(|wire| decode_session_event(&wire));
                        let closed = matches!(event, Some(SessionEvent::Closed { .. }));
                        let took = self.deliver(event, |state| {
                            if let Some(seq) = seq {
                                state.after_seq = state.after_seq.max(seq);
                            }
                            state.finished |= closed;
                        });
                        if !took || closed {
                            return;
                        }
                    }
                    if val["done"].as_bool() == Some(true) {
                        let closed = SessionEvent::Closed {
                            reason: "remote subagent ended".into(),
                        };
                        self.deliver(Some(closed), |state| state.finished = true);
                        return;
                    }
                }
                Err(PeerFailure::Refused(ApiError {
                    code: Code::UnknownSubagent,
                    message,
                    ..
                })) => return self.fail(message),
                Err(err) => {
                    if !gap.wait_out() {
                        return self.fail(format_peer_failure(&self.machine, &err));
                    }
                }
            }
        }
    }

    fn halted(&self) -> bool {
        self.remote.lock().map_or(true, |state| state.halted())
    }

    /// Put `event`, if any, into the Session's events and count it taken
    /// (`took`) in one step, unless the Session froze: what a freeze reads
    /// is then exactly what its events hold. Answers whether the worker
    /// goes on.
    fn deliver(&self, mut event: Option<SessionEvent>, took: impl Fn(&mut Remote)) -> bool {
        loop {
            let Ok(mut state) = self.remote.lock() else {
                return false;
            };
            if state.frozen {
                return false;
            }
            let Some(next) = event else {
                took(&mut state);
                return true;
            };
            match self.events.try_send(next) {
                Ok(()) => {
                    took(&mut state);
                    return true;
                }
                Err(mpsc::TrySendError::Full(back)) => event = Some(back),
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    state.finished = true;
                    return false;
                }
            }
            drop(state);
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// End the Subagent's turn with `msg`: its Session says no more.
    fn fail(&self, msg: String) {
        let ended = SessionEvent::TurnEnded {
            outcome: TurnOutcome::Error(msg),
            cost_usd: None,
        };
        self.deliver(Some(ended), |state| state.finished = true);
    }

    /// Its Session says no more, with nothing to tell.
    fn finish(&self) {
        if let Ok(mut state) = self.remote.lock() {
            state.finished = true;
        }
    }
}

fn resolve_remote_cwd(
    peers: &Peers,
    server: &ServerId,
    machine: &str,
    checkout: Option<&std::path::Path>,
    project: Option<&str>,
    repository: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(checkout) = checkout {
        return Ok(checkout.to_path_buf());
    }
    let listed = peers
        .call(server, Method::ProjectList(MachineParams::default()))
        .map_err(|call| format_peer_failure(machine, &call.failure))?;
    let projects = listed["projects"].as_array().cloned().unwrap_or_default();
    if let Some(project_id) = project {
        let found = projects
            .iter()
            .find(|p| p["id"].as_str() == Some(project_id))
            .ok_or_else(|| {
                format!(
                    "No project with id {project_id} on {machine}. Pass `checkout` or `project`."
                )
            })?;
        return serde_json::from_value(found["directory"].clone())
            .map_err(|_| format!("Project {project_id} on {machine} reported no directory."));
    }
    if let Some(repo) = repository {
        let matching: Vec<&Value> = projects
            .iter()
            .filter(|p| p["worktree"]["repository"].as_str() == Some(repo))
            .collect();
        if matching.len() == 1 {
            return serde_json::from_value(matching[0]["directory"].clone())
                .map_err(|_| format!("Matching project on {machine} reported no directory."));
        }
    }
    if projects.len() == 1 {
        return serde_json::from_value(projects[0]["directory"].clone())
            .map_err(|_| format!("Project on {machine} reported no directory."));
    }
    Err(format!(
        "Pass `checkout` or `project` for remote machine {machine}: could not match a single project there."
    ))
}

fn format_peer_failure(machine: &str, failure: &PeerFailure) -> String {
    match failure {
        PeerFailure::Unreachable(detail) => format!("Could not reach {machine}: {detail}"),
        PeerFailure::SignIn => format!("{machine} needs sign-in from a Ferrite window."),
        PeerFailure::Silent(target) => format!("{machine} did not answer at {target}."),
        PeerFailure::Expired => format!("The paired link to {machine} expired."),
        PeerFailure::NoFerrited => format!("{machine} does not have `ferrited` installed."),
        PeerFailure::Unsupported(detail) => format!("{machine}: {detail}"),
        PeerFailure::Final(detail) => detail.clone(),
        PeerFailure::OtherServer { .. } => format!("{machine} answered as a different Ferrite server."),
        PeerFailure::Refused(err) => err.message.clone(),
    }
}

impl Server {
    pub(super) fn api_subagent_start(
        &mut self,
        from: Option<ThreadId>,
        params: SubagentStartParams,
    ) -> Result<Value, ApiError> {
        let parent = params
            .thread
            .or(from)
            .ok_or_else(|| ApiError::new(Code::InvalidRequest, "Pass `thread` or call from inside a Thread."))?;
        self.open_thread(parent)?;
        let task = params.task.trim().to_string();
        if task.is_empty() {
            return Err(ApiError::new(Code::InvalidRequest, "Pass `task`: what the subagent should do."));
        }
        let (inherited, reach) = self.inheritance(parent);
        let cap = delegates::check_mode(params.mode, reach)?;
        let runs = inherited.child(params.provider, params.model, params.effort.map(Some))?;
        let (provider, model, effort) = (runs.provider, runs.model.clone(), runs.effort.clone());

        let machine = params
            .machine
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("local") && *m != self.id.as_str())
            .map(str::to_string);

        let remote_session: Option<Box<dyn Session>> = match &machine {
            Some(remote_machine) => {
                self.linked(Some(remote_machine))?;
                let repository = self
                    .engine
                    .thread(parent)
                    .and_then(|view| view.workspace())
                    .and_then(|ws| ferrite_core::repository::repository_key(ws.cwd()));
                let peers = Arc::clone(&self.delegation.peers);
                let session = RemoteSubagentSession::spawn(
                    peers,
                    RemoteLaunchSpec {
                        machine: remote_machine.clone(),
                        checkout: params.checkout.clone(),
                        project: params.project.clone(),
                        repository,
                        provider,
                        model: model.clone(),
                        effort: effort.clone(),
                        account: runs.held(),
                        title: params.title.clone(),
                        mode: Some(cap),
                    },
                );
                Some(Box::new(session))
            }
            None => None,
        };

        let info = self
            .engine
            .start_managed_subagent(
                parent,
                ManagedSubagentSpec {
                    provider,
                    model,
                    effort,
                    title: params.title,
                    role: params.role,
                    task,
                    cwd: if machine.is_none() { params.checkout } else { None },
                    cap: Some(cap),
                    call_id: params.call_id,
                    machine,
                    notify_on_complete: params.notify,
                },
                remote_session,
            )
            .map_err(|err| ApiError::new(Code::Failed, err.to_string()))?;
        Ok(json!({ "subagent": info }))
    }

    pub(super) fn api_subagent_get(
        &mut self,
        from: Option<ThreadId>,
        params: &SubagentParams,
    ) -> Result<Value, ApiError> {
        let parent = params
            .thread
            .or(from)
            .ok_or_else(|| ApiError::new(Code::InvalidRequest, "Pass `thread` or call from inside a Thread."))?;
        self.open_thread(parent)?;
        if params.notify {
            self.engine
                .set_managed_subagent_notify(parent, &params.subagent, true);
        }
        let mark_told = from == Some(parent);
        let info = self
            .engine
            .managed_subagent_get(parent, &params.subagent, mark_told)
            .ok_or_else(|| {
                ApiError::new(
                    Code::UnknownSubagent,
                    format!("No subagent '{}' on thread {parent}.", params.subagent),
                )
            })?;
        Ok(json!({ "subagent": info }))
    }

    pub(super) fn api_subagent_list(
        &self,
        from: Option<ThreadId>,
        params: &SubagentListParams,
    ) -> Result<Value, ApiError> {
        let parent = params
            .thread
            .or(from)
            .ok_or_else(|| ApiError::new(Code::InvalidRequest, "Pass `thread` or call from inside a Thread."))?;
        self.open_thread(parent)?;
        let subagents = self.engine.managed_subagent_list(parent);
        Ok(json!({ "subagents": subagents }))
    }

    pub(super) fn api_subagent_send(
        &mut self,
        from: Option<ThreadId>,
        params: SubagentSendParams,
    ) -> Result<Value, ApiError> {
        let parent = params
            .thread
            .or(from)
            .ok_or_else(|| ApiError::new(Code::InvalidRequest, "Pass `thread` or call from inside a Thread."))?;
        self.open_thread(parent)?;
        let message = params.message.trim().to_string();
        if message.is_empty() {
            return Err(ApiError::new(
                Code::InvalidRequest,
                "Pass `message`: what to send to the subagent.",
            ));
        }
        let info = self
            .engine
            .send_managed_subagent(parent, &params.subagent, message, params.notify)
            .map_err(|err| {
                let code = if err.kind() == io::ErrorKind::NotFound {
                    Code::UnknownSubagent
                } else {
                    Code::Failed
                };
                ApiError::new(code, err.to_string())
            })?;
        Ok(json!({ "subagent": info }))
    }

    pub(super) fn api_subagent_stop(
        &mut self,
        from: Option<ThreadId>,
        params: &SubagentParams,
    ) -> Result<Value, ApiError> {
        let parent = params
            .thread
            .or(from)
            .ok_or_else(|| ApiError::new(Code::InvalidRequest, "Pass `thread` or call from inside a Thread."))?;
        self.open_thread(parent)?;
        let info = self
            .engine
            .stop_managed_subagent(parent, &params.subagent)
            .ok_or_else(|| {
                ApiError::new(
                    Code::UnknownSubagent,
                    format!("No subagent '{}' on thread {parent}.", params.subagent),
                )
            })?;
        Ok(json!({ "subagent": info }))
    }

    pub(super) fn api_subagent_host_start(
        &mut self,
        params: SubagentHostStartParams,
    ) -> Result<Value, ApiError> {
        if !self.takes_delegates()? {
            return Err(ApiError::new(
                Code::LinkedMachinesOff,
                "this machine hosts no remote subagents: turn on Settings › Labs › Linked machines here",
            ));
        }
        let provider = params.provider.unwrap_or(self.default_provider);
        let model = params.model.clone();
        // Its self-hosted model's Endpoint; else its parent's held
        // account, which it never runs without; else the provider's
        // active account here.
        let pin = params.account.map(ferrite_core::account::Account::Held);
        let account = ferrite_core::account::runs_on(provider, model.as_deref(), pin.as_ref(), &self.held.active());
        if let ferrite_core::account::Account::Held(id) = &account {
            if let Some(refusal) = self.held.lacks(id) {
                return Err(ApiError::new(Code::Failed, refusal));
            }
        }
        let launch = HostedLaunch {
            provider,
            account,
            model: params.model,
            effort: params.effort,
            title: params.title,
            cwd: params.cwd,
            mode: params.mode,
        };
        let mut lifecycle = self
            .engine
            .spawn_ephemeral_session(launch.request())
            .map_err(|err| ApiError::new(Code::Failed, err.to_string()))?;

        let mut pending_prompts = VecDeque::from([params.task]);
        let mut turn_active = false;
        if let Some(session) = lifecycle.session_mut() {
            if let Some(prompt) = pending_prompts.pop_front() {
                session
                    .send(&prompt)
                    .map_err(|err| ApiError::new(Code::Failed, err.to_string()))?;
                turn_active = true;
            }
        }

        let id = self.subagents.alloc_host_id();
        self.subagents.hosted.insert(
            id.clone(),
            HostedSubagent {
                launch,
                session: Some(lifecycle),
                pending_prompts,
                turn_active,
                asking: false,
                next_steer_seq: 0,
                events: Vec::new(),
                next_seq: 0,
                done: false,
                ended_at: None,
                waiters: Vec::new(),
            },
        );
        Ok(json!({
            "subagent": id,
            "provider": provider,
            "model": model,
        }))
    }

    /// Put back into each hosted Subagent the Session a restart handed
    /// over, thawed around the process it holds. One that will not thaw,
    /// or that nothing handed over, ends as one whose provider died: its
    /// caller hears it close.
    pub(super) fn thaw_hosted(&mut self, sessions: Vec<(String, SessionHandoff)>) {
        let mut sessions: HashMap<String, SessionHandoff> = sessions.into_iter().collect();
        for (id, hosted) in &mut self.subagents.hosted {
            if hosted.done {
                continue;
            }
            let thawed = match sessions.remove(id) {
                Some(handoff) => self
                    .engine
                    .thaw_ephemeral_session(hosted.launch.request(), handoff),
                None => Err(io::Error::other("nothing handed it over")),
            };
            match thawed {
                Ok(session) => hosted.session = Some(SessionLifecycle::ready(session)),
                Err(error) => {
                    ferrite_core::log!("hosted subagent {id}: did not thaw, so it ends: {error}");
                    let reason = format!("its agent could not be handed over: {error}");
                    push_hosted_event(hosted, &SessionEvent::Closed { reason });
                    hosted.end();
                }
            }
        }
        sessions.into_values().for_each(SessionHandoff::end);
    }

    pub(super) fn api_subagent_host_poll(
        &mut self,
        caller: CallerId,
        request_id: &str,
        params: SubagentHostPollParams,
    ) -> Option<Result<Value, ApiError>> {
        let Some(hosted) = self.subagents.hosted.get_mut(&params.subagent) else {
            return Some(Err(ApiError::new(
                Code::UnknownSubagent,
                format!("No hosted subagent '{}' on this server.", params.subagent),
            )));
        };
        if hosted.done || hosted.next_seq > params.after_seq {
            return Some(Ok(hosted_poll_response(hosted, params.after_seq)));
        }
        let wait_ms = params
            .timeout_ms
            .unwrap_or(POLL_PIECE_MS)
            .min(WAIT_PIECE.as_millis() as u64);
        self.api.owe(caller, request_id);
        hosted.waiters.push(PollWaiter {
            caller,
            request_id: request_id.to_string(),
            after_seq: params.after_seq,
            deadline: ferrite_core::clock::instant() + Duration::from_millis(wait_ms),
        });
        None
    }

    pub(super) fn api_subagent_host_answer(
        &mut self,
        params: SubagentHostAnswerParams,
    ) -> Result<Value, ApiError> {
        let hosted = self
            .subagents
            .hosted
            .get_mut(&params.subagent)
            .ok_or_else(|| {
                ApiError::new(
                    Code::UnknownSubagent,
                    format!("No hosted subagent '{}' on this server.", params.subagent),
                )
            })?;
        let answer = DecisionAnswer::try_from(&params.answer)
            .map_err(|_| ApiError::new(Code::InvalidAnswer, "unknown decision answer"))?;
        let Some(session) = hosted
            .session
            .as_mut()
            .and_then(SessionLifecycle::session_mut)
        else {
            return Err(ApiError::new(
                Code::Failed,
                "Hosted subagent session is no longer running.",
            ));
        };
        session
            .respond_to_decision(&params.decision, answer)
            .map_err(|err| ApiError::new(Code::Failed, err.to_string()))?;
        hosted.asking = false;
        Ok(json!({ "ok": true }))
    }

    pub(super) fn api_subagent_host_send(
        &mut self,
        params: SubagentHostSendParams,
    ) -> Result<Value, ApiError> {
        let hosted = self
            .subagents
            .hosted
            .get_mut(&params.subagent)
            .ok_or_else(|| {
                ApiError::new(
                    Code::UnknownSubagent,
                    format!("No hosted subagent '{}' on this server.", params.subagent),
                )
            })?;
        let message = params.message.trim().to_string();
        if message.is_empty() {
            return Err(ApiError::new(
                Code::InvalidRequest,
                "Pass `message`: what to send to the hosted subagent.",
            ));
        }
        if hosted.done {
            return Err(ApiError::new(
                Code::Failed,
                "Hosted subagent session is closed.",
            ));
        }
        let Some(lifecycle) = hosted.session.as_mut() else {
            return Err(ApiError::new(
                Code::Failed,
                "Hosted subagent session is no longer running.",
            ));
        };
        hosted.ended_at = None;
        if lifecycle.is_starting() {
            hosted.pending_prompts.push_back(message);
        } else if let Some(session) = lifecycle.session_mut() {
            if hosted.turn_active {
                hosted.next_steer_seq = hosted.next_steer_seq.saturating_add(1);
                let steer_id = format!("{}:msg:{}", params.subagent, hosted.next_steer_seq);
                match session.enqueue(&steer_id, &message) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::Unsupported => {
                        session
                            .send(&message)
                            .map_err(|e| ApiError::new(Code::Failed, e.to_string()))?;
                    }
                    Err(err) => return Err(ApiError::new(Code::Failed, err.to_string())),
                }
            } else {
                session
                    .send(&message)
                    .map_err(|err| ApiError::new(Code::Failed, err.to_string()))?;
                hosted.turn_active = true;
            }
        } else {
            return Err(ApiError::new(
                Code::Failed,
                "Hosted subagent session is no longer running.",
            ));
        }
        Ok(json!({ "ok": true }))
    }

    pub(super) fn api_subagent_host_stop(
        &mut self,
        params: SubagentHostParams,
    ) -> Result<Value, ApiError> {
        if let Some(hosted) = self.subagents.hosted.get_mut(&params.subagent) {
            if hosted.turn_active {
                if let Some(session) = hosted
                    .session
                    .as_mut()
                    .and_then(SessionLifecycle::session_mut)
                {
                    let _ = session.interrupt();
                }
            }
            hosted.end();
            let waiters = std::mem::take(&mut hosted.waiters);
            for waiter in waiters {
                let resp = hosted_poll_response(hosted, waiter.after_seq);
                self.api.reply(waiter.caller, waiter.request_id, Ok(resp));
            }
        }
        Ok(json!({ "stopped": true }))
    }

    pub(super) fn api_tools_list(
        &self,
        from: Option<ThreadId>,
        params: &ToolsListParams,
    ) -> Result<Value, ApiError> {
        let thread = params.thread.or(from).ok_or_else(|| {
            ApiError::new(
                Code::InvalidRequest,
                "Pass `thread` or call from inside a Thread.",
            )
        })?;
        let tools = self.thread_tools_for(thread);
        let list: Vec<Value> = tools
            .definitions()
            .into_iter()
            .map(|def| {
                json!({
                    "name": def.name,
                    "description": def.description,
                    "inputSchema": def.input_schema,
                })
            })
            .collect();
        Ok(json!({ "tools": list }))
    }

    pub(super) fn api_tools_call(
        &mut self,
        caller: CallerId,
        request_id: &str,
        from: Option<ThreadId>,
        params: ToolsCallParams,
    ) -> Option<Result<Value, ApiError>> {
        let Some(thread) = params.thread.or(from) else {
            return Some(Err(ApiError::new(
                Code::InvalidRequest,
                "Pass `thread` or call from inside a Thread.",
            )));
        };
        let tools = self.thread_tools_for(thread);
        let (tx, rx) = doorbell::channel();
        tools.call_with_id(
            &params.tool,
            &params.arguments,
            params.main,
            params.call_id.as_deref(),
            move |answer| {
                let _ = tx.send(answer);
            },
        );
        self.api.owe(caller, request_id);
        self.subagents.tool_calls.push(PendingToolCall {
            caller,
            request_id: request_id.to_string(),
            answer: rx,
        });
        None
    }

    /// Start a Thread on `machine`. One on a self-hosted model starts only
    /// where the Server runs them: one before them would send it to
    /// Anthropic on its own sign-in.
    pub(super) fn api_remote_thread_start(
        &mut self,
        caller: CallerId,
        request_id: &str,
        from: Option<ThreadId>,
        machine: String,
        mut params: ThreadStartParams,
    ) -> Option<Result<Value, ApiError>> {
        if let Err(err) = self.linked(Some(&machine)) {
            return Some(Err(err));
        }
        if let Some(parent) = from {
            if let Err(err) = self.open_thread(parent) {
                return Some(Err(err));
            }
            let (_, reach) = self.inheritance(parent);
            match delegates::check_mode(params.mode, reach) {
                Ok(cap) => params.mode = Some(cap),
                Err(err) => return Some(Err(err)),
            }
            let provider = params.provider.unwrap_or(self.default_provider);
            if let Err(err) = super::calls::refuse_widening(provider, &params.args) {
                return Some(Err(err));
            }
        }
        params.machine = None;
        let model = ferrite_engine::engine::launch_model(params.provider.unwrap_or(self.default_provider), &params.args);
        let repository = from
            .and_then(|t| self.engine.thread(t))
            .and_then(|view| view.workspace())
            .and_then(|ws| ferrite_core::repository::repository_key(ws.cwd()));
        let peers = Arc::clone(&self.delegation.peers);
        let (tx, rx) = doorbell::channel();
        thread::spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            let result = (|| -> Result<Value, ApiError> {
                let peer = peers
                    .identify(&machine)
                    .map_err(|err| ApiError::new(Code::Failed, format_peer_failure(&machine, &err)))?;
                peer.refuse_served(model.as_deref()).map_err(|refusal| ApiError::new(Code::Failed, refusal))?;
                if params.cwd.as_os_str().is_empty() {
                    let cwd = resolve_remote_cwd(
                        &peers,
                        &peer.server,
                        &machine,
                        None,
                        params.project.as_deref(),
                        repository.as_deref(),
                    )
                    .map_err(|msg| ApiError::new(Code::TargetRequired, msg))?;
                    params.cwd = cwd;
                }
                peers
                    .call(&peer.server, Method::ThreadStart(params))
                    .map_err(|call| {
                        ApiError::new(Code::Failed, format_peer_failure(&machine, &call.failure))
                    })
            })();
            let _ = tx.send((result, None));
        });
        self.api.owe(caller, request_id);
        self.api_reads.push((caller, request_id.to_string(), rx));
        None
    }

    fn thread_tools_for(&self, thread: ThreadId) -> ferrite_engine::api::tools::ThreadTools {
        let owner = self
            .engine
            .thread(thread)
            .and_then(|view| view.owner().cloned());
        let linked = self.takes_delegates().unwrap_or(false);
        self.tools.for_thread(thread, owner.as_ref(), linked)
    }

    pub(super) fn serve_subagents(&mut self) {
        let now = ferrite_core::clock::instant();

        let mut remaining_calls = Vec::new();
        for pending in std::mem::take(&mut self.subagents.tool_calls) {
            match pending.answer.try_recv() {
                Ok(answer) => {
                    self.api.reply(
                        pending.caller,
                        pending.request_id,
                        Ok(json!({
                            "text": answer.text,
                            "is_error": answer.is_error,
                        })),
                    );
                }
                Err(TryRecvError::Empty) => remaining_calls.push(pending),
                Err(TryRecvError::Disconnected) => {
                    self.api.reply(
                        pending.caller,
                        pending.request_id,
                        Err(ApiError::new(Code::Failed, "tool call ended without answer")),
                    );
                }
            }
        }
        self.subagents.tool_calls = remaining_calls;

        let mut expired = Vec::new();
        for (id, hosted) in &mut self.subagents.hosted {
            if let Some(lifecycle) = hosted.session.as_mut() {
                if lifecycle.is_starting() {
                    match lifecycle.poll() {
                        Ok(true) => {
                            let prompts: Vec<String> = hosted.pending_prompts.drain(..).collect();
                            if let Some(session) = lifecycle.session_mut() {
                                let mut failed = None;
                                for (idx, prompt) in prompts.into_iter().enumerate() {
                                    let res = if idx == 0 {
                                        session.send(&prompt)
                                    } else {
                                        hosted.next_steer_seq =
                                            hosted.next_steer_seq.saturating_add(1);
                                        let steer_id =
                                            format!("{id}:msg:{}", hosted.next_steer_seq);
                                        match session.enqueue(&steer_id, &prompt) {
                                            Ok(()) => Ok(()),
                                            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                                                session.send(&prompt)
                                            }
                                            Err(e) => Err(e),
                                        }
                                    };
                                    if let Err(err) = res {
                                        failed = Some(err);
                                        break;
                                    }
                                    hosted.turn_active = true;
                                }
                                if let Some(err) = failed {
                                    push_hosted_event(
                                        hosted,
                                        &SessionEvent::TurnEnded {
                                            outcome: TurnOutcome::Error(err.to_string()),
                                            cost_usd: None,
                                        },
                                    );
                                    hosted.turn_active = false;
                                    hosted.done = true;
                                    hosted.ended_at = Some(now);
                                    hosted.session = None;
                                }
                            }
                        }
                        Err(err) => {
                            push_hosted_event(
                                hosted,
                                &SessionEvent::TurnEnded {
                                    outcome: TurnOutcome::Error(err.to_string()),
                                    cost_usd: None,
                                },
                            );
                            hosted.done = true;
                            hosted.ended_at = Some(now);
                            hosted.session = None;
                        }
                        Ok(false) => {}
                    }
                }
            }

            take_events(hosted, now, 256);
            // One holding no place rests no span here: it lives on until
            // its caller lets it go.
            let rested = |session: &SessionLifecycle| session.rested(hosted.ended_at.filter(|_| session.holds_place()), now);
            if !hosted.turn_active && hosted.session.as_ref().is_some_and(rested) {
                ferrite_core::log!("hosted subagent {id}: session ended, its place rested");
                hosted.end();
            }

            let mut waiting = Vec::new();
            let current_waiters = std::mem::take(&mut hosted.waiters);
            for waiter in current_waiters {
                if hosted.done || hosted.next_seq > waiter.after_seq || now >= waiter.deadline {
                    let resp = hosted_poll_response(hosted, waiter.after_seq);
                    self.api.reply(waiter.caller, waiter.request_id, Ok(resp));
                } else {
                    waiting.push(waiter);
                }
            }
            hosted.waiters = waiting;

            if !hosted.turn_active
                && hosted.waiters.is_empty()
                && hosted
                    .ended_at
                    .is_some_and(|ended| now.saturating_duration_since(ended) >= HOST_RETENTION)
            {
                expired.push(id.clone());
            }
        }
        for id in expired {
            self.subagents.hosted.remove(&id);
        }

        for (thread, ready) in self.engine.untold_managed_subagents() {
            if !ready.is_empty() && !self.wakes.waiting(thread) {
                self.wakes.hold_subagents(thread);
                self.engine.set_wake_waiting(thread, true);
            }
        }
    }

    pub(super) fn subagents_wake(&self, thread: ThreadId) -> Option<(Wake, Vec<String>)> {
        let ready: Vec<ManagedSubagentInfo> = self
            .engine
            .untold_managed_subagents()
            .into_iter()
            .find(|(t, _)| *t == thread)
            .map(|(_, list)| list)?;
        if ready.is_empty() {
            return None;
        }
        let ids: Vec<String> = ready.iter().map(|s| s.id.clone()).collect();
        let any_failed = ready.iter().any(|s| s.status == ManagedStatus::Failed);
        let any_stopped = ready.iter().any(|s| s.status == ManagedStatus::Interrupted);
        let outcome = if any_failed {
            WakeOutcome::Failed
        } else {
            WakeOutcome::Completed
        };
        let summary = if ready.len() == 1 {
            let s = &ready[0];
            let verb = match s.status {
                ManagedStatus::Failed => "failed",
                ManagedStatus::Interrupted => "stopped",
                _ => "finished",
            };
            format!("Subagent \"{}\" {verb}", s.title)
        } else {
            let verb = if any_failed {
                "failed"
            } else if any_stopped {
                "stopped"
            } else {
                "finished"
            };
            let names: Vec<&str> = ready.iter().map(|s| s.title.as_str()).collect();
            format!("{} subagents {verb}: {}", ready.len(), names.join(", "))
        };

        let mut text = String::from("Completed subagent results:\n\n");
        let mut budget = WAKE_SUMMARY_BUDGET;
        for item in &ready {
            let where_str = match &item.machine {
                Some(m) => format!(" on {m}"),
                None => String::new(),
            };
            text.push_str(&format!(
                "- Subagent {} ({}, {}{}) [{}]:\n",
                item.id,
                item.title,
                item.provider.cli_name(),
                where_str,
                item.status.as_str()
            ));
            let body = item
                .summary
                .as_deref()
                .or(item.error.as_deref())
                .unwrap_or("(no final reply)");
            if body.len() <= budget {
                budget = budget.saturating_sub(body.len());
                text.push_str(body);
                text.push_str("\n\n");
            } else {
                text.push_str(&format!(
                    "(result truncated; call `subagent_status` with subagentId `{}` to read)\n\n",
                    item.id
                ));
            }
        }

        Some((
            Wake {
                text,
                outcome,
                summary,
                source: WakeSource::Subagents,
            },
            ids,
        ))
    }
}

/// Take up to `at_most` of what `hosted`'s Session sent into its events,
/// for its caller to poll.
fn take_events(hosted: &mut HostedSubagent, now: Instant, at_most: usize) {
    let mut drained = Vec::new();
    if let Some(session) = hosted.session.as_ref().and_then(SessionLifecycle::session) {
        while drained.len() < at_most {
            let Ok(event) = session.events().try_recv() else {
                break;
            };
            drained.push(event);
        }
    }
    if drained.is_empty() {
        return;
    }
    let mut closed = false;
    for event in drained {
        match &event {
            SessionEvent::TurnEnded { .. } => {
                hosted.turn_active = false;
                hosted.asking = false;
                hosted.ended_at = Some(now);
            }
            SessionEvent::DecisionRequested { decision } if decision.blocks_execution() => {
                hosted.asking = true;
            }
            SessionEvent::Closed { .. } => {
                closed = true;
            }
            _ => {}
        }
        push_hosted_event(hosted, &event);
    }
    if closed {
        hosted.turn_active = false;
        hosted.done = true;
        hosted.ended_at = Some(now);
        hosted.session = None;
    }
}

fn push_hosted_event(hosted: &mut HostedSubagent, event: &SessionEvent) {
    if let Some(wire) = encode_session_event(event) {
        hosted.next_seq = hosted.next_seq.saturating_add(1);
        hosted.events.push((hosted.next_seq, wire));
    }
}

fn hosted_poll_response(hosted: &HostedSubagent, after_seq: u64) -> Value {
    let items: Vec<Value> = hosted
        .events
        .iter()
        .filter(|(seq, _)| *seq > after_seq)
        .map(|(seq, ev)| json!({ "seq": seq, "event": ev }))
        .collect();
    json!({
        "events": items,
        "next_seq": hosted.next_seq,
        "done": hosted.done,
    })
}


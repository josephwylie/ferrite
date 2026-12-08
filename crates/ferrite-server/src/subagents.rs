//! Server runtime for local/remote managed subagents and ACP MCP tool dispatch.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
use ferrite_engine::api::{ApiError, CallerId, Code, Method};
use ferrite_engine::engine::{
    AgentLaunch, ManagedStatus, ManagedSubagentInfo, ManagedSubagentSpec, SpawnRequest,
};
use ferrite_engine::providers::Session;
use ferrite_engine::session::SessionLifecycle;
use serde_json::{json, Value};

use super::delegates;
use super::peers::{PeerFailure, Peers, WAIT_PIECE};
use super::Server;

const HOST_RETENTION: Duration = Duration::from_secs(300);
const POLL_PIECE_MS: u64 = 30_000;
const REMOTE_CHANNEL_CAP: usize = 1024;
const WAKE_SUMMARY_BUDGET: usize = 16_000;

struct PollWaiter {
    caller: CallerId,
    request_id: String,
    after_seq: u64,
    deadline: Instant,
}

struct HostedSubagent {
    session: Option<SessionLifecycle>,
    pending_prompts: VecDeque<String>,
    turn_active: bool,
    next_steer_seq: u64,
    events: Vec<(u64, WireInput)>,
    next_seq: u64,
    done: bool,
    ended_at: Option<Instant>,
    waiters: Vec<PollWaiter>,
}

struct PendingToolCall {
    caller: CallerId,
    request_id: String,
    answer: Receiver<Answer>,
}

#[derive(Default)]
pub(super) struct SubagentRuntime {
    hosted: HashMap<String, HostedSubagent>,
    next_hosted: u64,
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
}

enum RemoteControl {
    Answer { decision: String, answer: WireAnswer },
    Send { message: String },
}

#[derive(Default)]
struct RemoteStopState {
    stopped: bool,
    target: Option<(ServerId, String)>,
}

struct RemoteSubagentSession {
    events: Receiver<SessionEvent>,
    events_tx: doorbell::SyncSender<SessionEvent>,
    prompt_tx: Mutex<Option<mpsc::Sender<String>>>,
    control_tx: mpsc::Sender<RemoteControl>,
    finished: Arc<AtomicBool>,
    stop_state: Arc<Mutex<RemoteStopState>>,
    peers: Arc<Peers>,
}

struct RemoteLaunchSpec {
    machine: String,
    checkout: Option<PathBuf>,
    project: Option<String>,
    repository: Option<String>,
    provider: Provider,
    model: Option<String>,
    effort: Option<String>,
    title: Option<String>,
    mode: Option<RuntimeMode>,
}

impl RemoteSubagentSession {
    fn spawn(peers: Arc<Peers>, spec: RemoteLaunchSpec) -> Self {
        let (events_tx, events_rx) = doorbell::sync_channel(REMOTE_CHANNEL_CAP);
        let (prompt_tx, prompt_rx) = mpsc::channel::<String>();
        let (control_tx, control_rx) = mpsc::channel::<RemoteControl>();
        let finished = Arc::new(AtomicBool::new(false));
        let stop_state = Arc::new(Mutex::new(RemoteStopState::default()));

        let bg_peers = Arc::clone(&peers);
        let bg_finished = Arc::clone(&finished);
        let bg_stop_state = Arc::clone(&stop_state);
        let bg_events_tx = events_tx.clone();

        let _ = thread::Builder::new()
            .name("ferrite-remote-subagent".into())
            .spawn(move || {
                ferrite_core::spawn::serve_the_operator();
                run_remote_subagent(
                    bg_peers,
                    spec,
                    prompt_rx,
                    control_rx,
                    bg_events_tx,
                    bg_finished,
                    bg_stop_state,
                );
            });

        Self {
            events: events_rx,
            events_tx,
            prompt_tx: Mutex::new(Some(prompt_tx)),
            control_tx,
            finished,
            stop_state,
            peers,
        }
    }

    fn send_stop_if_started(&self) {
        if self.finished.load(Ordering::Acquire) {
            return;
        }
        let target = {
            let Ok(mut state) = self.stop_state.lock() else {
                return;
            };
            if state.stopped {
                return;
            }
            state.stopped = true;
            state.target.clone()
        };
        if let Some((server, host_id)) = target {
            let peers = Arc::clone(&self.peers);
            let _ = thread::Builder::new()
                .name("ferrite-remote-subagent-stop".into())
                .spawn(move || {
                    ferrite_core::spawn::serve_the_operator();
                    let _ = peers.call(
                        &server,
                        Method::SubagentHostStop(SubagentHostParams { subagent: host_id }),
                    );
                });
        }
    }
    fn send_followup(&self, message: String) -> io::Result<()> {
        if self.finished.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "remote subagent session is closed",
            ));
        }
        let target = self
            .stop_state
            .lock()
            .ok()
            .and_then(|state| state.target.clone());
        if let Some((server, host_id)) = target {
            let peers = Arc::clone(&self.peers);
            let events_tx = self.events_tx.clone();
            let _ = thread::Builder::new()
                .name("ferrite-remote-subagent-send".into())
                .spawn(move || {
                    ferrite_core::spawn::serve_the_operator();
                    if let Err(err) = peers.call(
                        &server,
                        Method::SubagentHostSend(SubagentHostSendParams {
                            subagent: host_id,
                            message,
                        }),
                    ) {
                        let detail = format_peer_failure(server.as_str(), &err);
                        ferrite_core::log!("remote subagent follow-up send failed: {detail}");
                        let _ = events_tx.send(SessionEvent::Activity(
                            ferrite_core::activity::ActivityEvent::MainContent {
                                id: None,
                                event: ferrite_core::activity::ExecutionEvent::Notice {
                                    text: format!(
                                        "Follow-up message did not reach remote subagent: {detail}"
                                    ),
                                },
                            },
                        ));
                        let _ = events_tx.send(SessionEvent::TurnEnded {
                            outcome: TurnOutcome::Error(detail),
                            cost_usd: None,
                        });
                    }
                });
            return Ok(());
        }
        self.control_tx
            .send(RemoteControl::Send { message })
            .map_err(|_| io::Error::other("remote subagent worker ended"))
    }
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
        self.send_stop_if_started();
        Ok(())
    }

    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        let wire = WireAnswer::from(&answer);
        let target = self
            .stop_state
            .lock()
            .ok()
            .and_then(|state| state.target.clone());
        if let Some((server, host_id)) = target {
            let peers = Arc::clone(&self.peers);
            let decision = id.to_string();
            let events_tx = self.events_tx.clone();
            let _ = thread::Builder::new()
                .name("ferrite-remote-subagent-answer".into())
                .spawn(move || {
                    ferrite_core::spawn::serve_the_operator();
                    if let Err(err) = peers.call(
                        &server,
                        Method::SubagentHostAnswer(SubagentHostAnswerParams {
                            subagent: host_id,
                            decision,
                            answer: wire,
                        }),
                    ) {
                        let detail = format_peer_failure(server.as_str(), &err);
                        ferrite_core::log!("remote subagent decision answer failed: {detail}");
                        let _ = events_tx.send(SessionEvent::Activity(
                            ferrite_core::activity::ActivityEvent::MainContent {
                                id: None,
                                event: ferrite_core::activity::ExecutionEvent::Notice {
                                    text: format!(
                                        "Decision answer did not reach remote subagent: {detail}"
                                    ),
                                },
                            },
                        ));
                    }
                });
            return Ok(());
        }
        self.control_tx
            .send(RemoteControl::Answer {
                decision: id.to_string(),
                answer: wire,
            })
            .map_err(|_| io::Error::other("remote subagent worker ended"))
    }
}

impl Drop for RemoteSubagentSession {
    fn drop(&mut self) {
        self.send_stop_if_started();
    }
}

fn is_stopped(stop_state: &Mutex<RemoteStopState>) -> bool {
    stop_state.lock().map_or(true, |state| state.stopped)
}

fn run_remote_subagent(
    peers: Arc<Peers>,
    spec: RemoteLaunchSpec,
    prompt_rx: Receiver<String>,
    control_rx: Receiver<RemoteControl>,
    events_tx: doorbell::SyncSender<SessionEvent>,
    finished: Arc<AtomicBool>,
    stop_state: Arc<Mutex<RemoteStopState>>,
) {
    let Ok(prompt) = prompt_rx.recv() else {
        finished.store(true, Ordering::Release);
        return;
    };
    if is_stopped(&stop_state) {
        finished.store(true, Ordering::Release);
        return;
    }
    let fail = |msg: String| {
        finished.store(true, Ordering::Release);
        let _ = events_tx.send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Error(msg),
            cost_usd: None,
        });
    };

    let peer = match peers.identify(&spec.machine) {
        Ok(peer) => peer,
        Err(err) => return fail(format_peer_failure(&spec.machine, &err)),
    };
    if is_stopped(&stop_state) {
        finished.store(true, Ordering::Release);
        return;
    }
    let cwd = match resolve_remote_cwd(
        &peers,
        &peer.server,
        &spec.machine,
        spec.checkout.as_deref(),
        spec.project.as_deref(),
        spec.repository.as_deref(),
    ) {
        Ok(cwd) => cwd,
        Err(msg) => return fail(msg),
    };
    if is_stopped(&stop_state) {
        finished.store(true, Ordering::Release);
        return;
    }
    let started = match peers.call(
        &peer.server,
        Method::SubagentHostStart(SubagentHostStartParams {
            task: prompt,
            cwd,
            provider: Some(spec.provider),
            model: spec.model,
            effort: spec.effort,
            title: spec.title,
            mode: spec.mode,
        }),
    ) {
        Ok(val) => val,
        Err(PeerFailure::Refused(ApiError {
            code: Code::UnknownMethod,
            ..
        })) => {
            return fail(format!(
                "{} runs an older ferrited that does not support remote subagents yet: update ferrited there.",
                spec.machine
            ));
        }
        Err(err) => return fail(format_peer_failure(&spec.machine, &err)),
    };

    let Some(host_id) = started["subagent"].as_str().map(str::to_string) else {
        return fail(format!("{} returned no remote subagent id.", spec.machine));
    };
    let stopped_during_start = match stop_state.lock() {
        Ok(mut state) => {
            state.target = Some((peer.server.clone(), host_id.clone()));
            state.stopped
        }
        Err(_) => true,
    };
    if stopped_during_start {
        finished.store(true, Ordering::Release);
        let _ = peers.call(
            &peer.server,
            Method::SubagentHostStop(SubagentHostParams { subagent: host_id }),
        );
        return;
    }

    let mut after_seq = 0u64;
    let mut consecutive_errors = 0u32;

    while !is_stopped(&stop_state) {
        while let Ok(ctrl) = control_rx.try_recv() {
            match ctrl {
                RemoteControl::Answer { decision, answer } => {
                    if let Err(err) = peers.call(
                        &peer.server,
                        Method::SubagentHostAnswer(SubagentHostAnswerParams {
                            subagent: host_id.clone(),
                            decision,
                            answer,
                        }),
                    ) {
                        let detail = format_peer_failure(&spec.machine, &err);
                        ferrite_core::log!("remote subagent decision answer failed: {detail}");
                    }
                }
                RemoteControl::Send { message } => {
                    if let Err(err) = peers.call(
                        &peer.server,
                        Method::SubagentHostSend(SubagentHostSendParams {
                            subagent: host_id.clone(),
                            message,
                        }),
                    ) {
                        let detail = format_peer_failure(&spec.machine, &err);
                        ferrite_core::log!("remote subagent follow-up send failed: {detail}");
                    }
                }
            }
        }

        let polled = peers.call(
            &peer.server,
            Method::SubagentHostPoll(SubagentHostPollParams {
                subagent: host_id.clone(),
                after_seq,
                timeout_ms: Some(POLL_PIECE_MS),
            }),
        );
        match polled {
            Ok(val) => {
                consecutive_errors = 0;
                if let Some(items) = val["events"].as_array() {
                    for item in items {
                        if let Some(seq) = item["seq"].as_u64() {
                            after_seq = after_seq.max(seq);
                        }
                        if let Ok(wire) = serde_json::from_value::<WireInput>(item["event"].clone())
                        {
                            if let Some(event) = decode_session_event(&wire) {
                                let closed = matches!(event, SessionEvent::Closed { .. });
                                if closed {
                                    finished.store(true, Ordering::Release);
                                }
                                if events_tx.send(event).is_err() {
                                    finished.store(true, Ordering::Release);
                                    return;
                                }
                                if closed {
                                    return;
                                }
                            }
                        }
                    }
                }
                if val["done"].as_bool() == Some(true) {
                    finished.store(true, Ordering::Release);
                    let _ = events_tx.send(SessionEvent::Closed {
                        reason: "remote subagent ended".into(),
                    });
                    return;
                }
            }
            Err(PeerFailure::Refused(ApiError {
                code: Code::UnknownSubagent,
                message,
                ..
            })) => {
                return fail(message);
            }
            Err(err) => {
                consecutive_errors += 1;
                if consecutive_errors >= 5 {
                    return fail(format_peer_failure(&spec.machine, &err));
                }
                thread::sleep(Duration::from_secs(2));
            }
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
        .map_err(|err| format_peer_failure(machine, &err))?;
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
        let provider = params.provider.unwrap_or(inherited.provider);
        let same_provider = provider == inherited.provider;
        let model = params
            .model
            .or_else(|| same_provider.then(|| inherited.model.clone()).flatten());
        let effort = params.effort.or_else(|| {
            (same_provider && model == inherited.model)
                .then(|| inherited.effort.clone())
                .flatten()
        });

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
        let mut lifecycle = self
            .engine
            .spawn_ephemeral_session(SpawnRequest {
                thread: None,
                provider,
                model: params.model.as_deref(),
                effort: params.effort.as_deref(),
                resume: None,
                resume_at: None,
                permission_mode: None,
                name: params.title.as_deref(),
                cwd: Some(&params.cwd),
                additional_directories: Vec::new(),
                launch: AgentLaunch::default(),
                owner: None,
                cap: params.mode,
                delegated_from: None,
            })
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
                session: Some(lifecycle),
                pending_prompts,
                turn_active,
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
            "model": params.model,
        }))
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
            deadline: Instant::now() + Duration::from_millis(wait_ms),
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
            hosted.session = None;
            hosted.pending_prompts.clear();
            hosted.turn_active = false;
            hosted.done = true;
            hosted.ended_at = Some(Instant::now());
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
            let env: Vec<(String, String)> = params
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if let Err(err) = super::calls::refuse_widening(provider, &params.args, &env, &params.launcher) {
                return Some(Err(err));
            }
        }
        params.machine = None;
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
                    .map_err(|err| ApiError::new(Code::Failed, format_peer_failure(&machine, &err)))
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
        let now = Instant::now();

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

            let mut drained = Vec::new();
            if let Some(session) = hosted.session.as_ref().and_then(SessionLifecycle::session) {
                for _ in 0..256 {
                    let Ok(event) = session.events().try_recv() else {
                        break;
                    };
                    drained.push(event);
                }
            }
            if !drained.is_empty() {
                let mut closed = false;
                for event in drained {
                    match &event {
                        SessionEvent::TurnEnded { .. } => {
                            hosted.turn_active = false;
                            hosted.ended_at = Some(now);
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

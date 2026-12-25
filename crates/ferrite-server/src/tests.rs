//! The Server over its socket, with scripted Sessions: Decisions answered
//! by two windows, and a window that reconnects resuming from its ring or
//! rebuilding from history.

use std::path::Path;

use ferrite_core::digest::HELD_AT_REST;
use std::sync::mpsc::Sender;

use ferrite_core::doorbell;
use std::time::Instant;

use super::*;
use ferrite_client::cockpit::mirror::Mirrors;
use ferrite_engine::engine::{SpawnRequest, Spawner};
use ferrite_core::link::{Attached, Client};
use ferrite_core::protocol::{HistoryShape, Peer, Resume, WireAnswer, WireChoice, WireEntry};
use ferrite_core::provider::Provider;
use ferrite_engine::providers::Session;
use ferrite_core::transcript::Body;
use ferrite_core::{Decision, DecisionAnswer, SessionEvent, ThreadKey};

mod browser_annotations;
mod browser_lifetime;
#[cfg(unix)]
mod browser_providers;
mod crash;
mod delegated;
mod delegates;
mod drive;
mod endpoints;
mod environment;
mod factory;
mod file_operations;
mod keep_awake;
mod machine_load;
mod machine_restart;
mod remote_handover;
mod remote_operations;
mod older_build;
mod open_files;
mod owned;
mod restart;
mod pages;
mod peers;
mod pr_watch;
mod progress;
mod publish;
mod setup_sync;
mod sign_in;
mod slow_disk;
mod accounts;
mod starts;
mod stop;
mod subagents;
mod tree;
mod wakes;

/// How long a test waits for something that must arrive. The wait ends the
/// moment it arrives, so this costs time only on a slow machine. A wait that
/// proves nothing arrives keeps its own short limit: every run pays for it.
const PATIENCE: Duration = Duration::from_secs(30);

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fs-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

type Answers = Arc<Mutex<Vec<(String, DecisionAnswer)>>>;
/// The client ids of the prompts handed to the providers' queues.
type Queued = Arc<Mutex<Vec<String>>>;
/// The skills every Provider lists as installed, once a test says;
/// `None`, the Server cannot list them.
type Installed = Arc<Mutex<Option<Vec<String>>>>;

/// What every Session was started with beyond Ferrite's own (its launch
/// arguments and its cap) and the prompts it was sent, in order.
#[derive(Default)]
pub(super) struct Told {
    pub(super) args: Vec<Vec<String>>,
    pub(super) caps: Vec<Option<ferrite_core::runtime_mode::RuntimeMode>>,
    /// The account each Session was started on.
    pub(super) accounts: Vec<ferrite_core::account::Account>,
    pub(super) prompts: Vec<String>,
    /// How many times a Session was asked to read its account's usage.
    pub(super) usage_reads: usize,
    /// What reached the providers, in the order it did: each prompt sent
    /// or queued, by its text, and each Decision answer, by its id.
    pub(super) heard: Vec<String>,
}

type Telling = Arc<Mutex<Told>>;

struct Scripted {
    events: Receiver<SessionEvent>,
    told: Telling,
    answers: Answers,
    queued: Queued,
    can_queue: CanQueue,
    controls: Controls,
    wanted: Wanted,
    placed: Placed,
    /// Which Session it is, by the order they started in.
    index: usize,
    parked: Parked,
    /// Frozen for a restart: it tells its provider nothing more.
    frozen: bool,
    memory: Memory,
}

/// The file the providers keep of the prompts their agents read, as Claude
/// keeps a session's: none unless a test names one.
#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Option<PathBuf>>>);

impl Memory {
    fn read(&self, id: &str, text: &str) {
        if let Some(file) = &*self.0.lock().unwrap() {
            let entry = serde_json::json!({ "type": "user", "uuid": id, "message": { "role": "user", "content": text } });
            let mut file = std::fs::OpenOptions::new().append(true).create(true).open(file).unwrap();
            io::Write::write_all(&mut file, format!("{entry}\n").as_bytes()).unwrap();
        }
    }
}

/// The providers' pipes while their Sessions are frozen, by each Session's
/// index, and the Sessions that refuse a freeze for now: a provider runs
/// on across a restart, as a CLI does.
#[derive(Clone, Default)]
struct Parked {
    pipes: Arc<Mutex<HashMap<usize, Receiver<SessionEvent>>>>,
    busy: Arc<Mutex<BTreeSet<usize>>>,
    started: Arc<std::sync::atomic::AtomicUsize>,
}

impl Scripted {
    /// A frozen Session writes nothing to its provider.
    fn live(&self) -> io::Result<()> {
        if self.frozen {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the Session is frozen"));
        }
        Ok(())
    }
}

/// The controls run on the providers' Sessions, in order.
type Controls = Arc<Mutex<Vec<ferrite_core::SessionControl>>>;

/// Whether the provider takes prompts into its queue yet: always, unless
/// the test holds it shut, as Claude is until its first turn starts.
type CanQueue = Option<Arc<std::sync::atomic::AtomicBool>>;

/// Whether another wants the place its Sessions hold on a self-hosted
/// server, as the test sets it.
type Wanted = Arc<std::sync::atomic::AtomicBool>;

/// Whether its Sessions hold a place on a self-hosted server, as the test
/// sets it.
type Placed = Arc<std::sync::atomic::AtomicBool>;

impl Session for Scripted {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }
    fn send(&mut self, text: &str) -> io::Result<()> {
        self.live()?;
        let mut told = self.told.lock().unwrap();
        told.prompts.push(text.into());
        told.heard.push(text.into());
        Ok(())
    }
    fn send_as(&mut self, id: &str, text: &str) -> io::Result<()> {
        self.send(text)?;
        self.memory.read(id, text);
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// The test's own process plays its provider's.
    fn pid(&self) -> Option<u32> {
        Some(std::process::id())
    }
    fn holds_place(&self) -> bool {
        self.placed.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn wanted(&self) -> bool {
        self.wanted.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Answered by the test, as a `RateLimits` sent on its provider.
    fn read_limits(&mut self) -> io::Result<()> {
        self.live()?;
        self.told.lock().unwrap().usage_reads += 1;
        Ok(())
    }
    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        self.live()?;
        self.answers.lock().unwrap().push((id.into(), answer));
        self.told.lock().unwrap().heard.push(id.into());
        Ok(())
    }
    /// Takes every prompt once it can queue at all.
    fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        self.live()?;
        if self
            .can_queue
            .as_ref()
            .is_some_and(|open| !open.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the provider cannot queue yet",
            ));
        }
        self.queued.lock().unwrap().push(client_id.into());
        self.told.lock().unwrap().heard.push(text.into());
        Ok(())
    }
    fn permission_modes(&self) -> Vec<ferrite_core::PermissionModeChoice> {
        ["default", "plan"]
            .map(|mode| ferrite_core::PermissionModeChoice {
                value: mode.into(),
                label: mode.into(),
            })
            .to_vec()
    }
    fn supports_control(&self, kind: ferrite_core::ControlKind) -> bool {
        matches!(
            kind,
            ferrite_core::ControlKind::RefreshMcp | ferrite_core::ControlKind::BackgroundTasks
        )
    }
    fn control(&mut self, action: ferrite_core::SessionControl) -> io::Result<()> {
        self.controls.lock().unwrap().push(action);
        Ok(())
    }
    /// Cuts its conversation in place, as it is asked.
    fn rewind(
        &mut self,
        _: ferrite_engine::providers::RewindRequest,
    ) -> io::Result<ferrite_engine::providers::RewindAck> {
        use ferrite_engine::providers::{Cut, Rewound};
        let (done, ack) = mpsc::channel();
        done.send(Ok(Rewound { cut: Cut::InPlace, files: None })).unwrap();
        Ok(ack)
    }
    /// Finds the one file named exactly what was asked for.
    fn search_files(
        &mut self,
        query: &str,
        reply: ferrite_engine::providers::FileSearchReply,
    ) -> io::Result<()> {
        let _ = reply.send(Ok(vec![ferrite_core::prompt_files::FileSuggestion {
            path: query.into(),
            is_directory: false,
            matched: Vec::new(),
        }]));
        Ok(())
    }
    fn freezable(&self) -> io::Result<()> {
        if self.parked.busy.lock().unwrap().contains(&self.index) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "it is busy"));
        }
        Ok(())
    }
    /// What it read before the freeze stays in `events()`; what its
    /// provider says after waits in the pipe for the Session that thaws.
    fn freeze(&mut self) -> io::Result<ferrite_engine::providers::handoff::SessionHandoff> {
        self.freezable()?;
        let (read, events) = mpsc::channel();
        let pipe = std::mem::replace(&mut self.events, events);
        for event in pipe.try_iter() {
            read.send(event).unwrap();
        }
        self.parked.pipes.lock().unwrap().insert(self.index, pipe);
        self.frozen = true;
        Ok(ferrite_engine::providers::handoff::SessionHandoff::Processless {
            provider: Provider::Claude,
            state: serde_json::json!({ "session": self.index }),
        })
    }
}

/// What each Session was started on: its Provider, model and Effort.
type Launches = Arc<Mutex<Vec<(Provider, Option<String>, Option<String>)>>>;

/// Each Session it starts hands the test the Sender that plays its provider.
#[derive(Clone)]
struct Spawn {
    sessions: Sender<doorbell::Sender<SessionEvent>>,
    launches: Launches,
    told: Telling,
    answers: Answers,
    queued: Queued,
    /// Sessions start only as the test lets each through; at once without.
    gate: Option<Arc<Mutex<Receiver<()>>>>,
    can_queue: CanQueue,
    controls: Controls,
    wanted: Wanted,
    placed: Placed,
    installed: Installed,
    parked: Parked,
    memory: Memory,
}

impl Spawn {
    /// Sessions that start at once, or as `gate` lets each through; the
    /// Receiver hands the test each one's provider.
    fn new(
        gate: Option<Arc<Mutex<Receiver<()>>>>,
    ) -> (Self, Receiver<doorbell::Sender<SessionEvent>>) {
        let (sessions, started) = mpsc::channel();
        let spawn = Spawn {
            sessions,
            launches: Launches::default(),
            told: Telling::default(),
            answers: Answers::default(),
            queued: Queued::default(),
            gate,
            can_queue: None,
            controls: Controls::default(),
            wanted: Wanted::default(),
            placed: Placed::default(),
            installed: Installed::default(),
            parked: Parked::default(),
            memory: Memory::default(),
        };
        (spawn, started)
    }

    fn launched(&self, request: &SpawnRequest) {
        self.launches.lock().unwrap().push((
            request.provider,
            request.model.map(str::to_string),
            request.effort.map(str::to_string),
        ));
        let mut told = self.told.lock().unwrap();
        told.args.push(request.launch.args.to_vec());
        told.caps.push(request.cap);
        told.accounts.push(request.account.clone());
    }

    fn scripted(&self) -> Scripted {
        let (provider, events) = doorbell::channel();
        self.sessions.send(provider).unwrap();
        let index = self
            .parked
            .started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.around(events, index)
    }

    fn around(&self, events: Receiver<SessionEvent>, index: usize) -> Scripted {
        Scripted {
            events,
            told: self.told.clone(),
            answers: self.answers.clone(),
            queued: self.queued.clone(),
            can_queue: self.can_queue.clone(),
            controls: self.controls.clone(),
            wanted: self.wanted.clone(),
            placed: self.placed.clone(),
            index,
            parked: self.parked.clone(),
            frozen: false,
            memory: self.memory.clone(),
        }
    }
}

impl Spawner for Spawn {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn ferrite_engine::providers::Session>> {
        self.launched(&request);
        Ok(Box::new(self.scripted()))
    }
    /// The Session around the pipe its freeze parked.
    fn thaw(
        &mut self,
        _: SpawnRequest,
        handoff: ferrite_engine::providers::handoff::SessionHandoff,
    ) -> io::Result<Box<dyn ferrite_engine::providers::Session>> {
        let ferrite_engine::providers::handoff::SessionHandoff::Processless { state, .. } = handoff
        else {
            return Err(io::Error::other("a scripted Session has no process"));
        };
        let index = state["session"].as_u64().ok_or_else(|| io::Error::other("no session"))? as usize;
        let pipe = self.parked.pipes.lock().unwrap().remove(&index);
        let pipe = pipe.ok_or_else(|| io::Error::other("its pipe was not parked"))?;
        Ok(Box::new(self.around(pipe, index)))
    }
    fn start(&mut self, request: SpawnRequest) -> io::Result<ferrite_engine::session::SessionLifecycle> {
        use ferrite_engine::session::SessionLifecycle;
        if self.gate.is_some() {
            self.launched(&request);
        }
        let Some(gate) = self.gate.clone() else {
            return self.spawn(request).map(SessionLifecycle::ready);
        };
        let session = self.scripted();
        SessionLifecycle::background(move |_| {
            let _ = gate.lock().unwrap().recv();
            Ok(Box::new(session) as Box<dyn ferrite_engine::providers::Session + Send>)
        })
    }
    fn start_after(
        &mut self,
        prepare: ferrite_engine::engine::Preparation,
        request: SpawnRequest,
    ) -> io::Result<ferrite_engine::session::SessionLifecycle> {
        self.launched(&request);
        if let Some(gate) = self.gate.clone() {
            let session = self.scripted();
            return ferrite_engine::session::SessionLifecycle::background(move |_| {
                prepare()?;
                let _ = gate.lock().unwrap().recv();
                Ok(Box::new(session) as Box<dyn ferrite_engine::providers::Session + Send>)
            });
        }
        let spawn = self.clone();
        ferrite_engine::session::SessionLifecycle::background(move |_| {
            prepare()?;
            Ok(Box::new(spawn.scripted()) as Box<dyn ferrite_engine::providers::Session + Send>)
        })
    }
    fn discover_commands(
        &mut self,
        _provider: ferrite_core::provider::Provider,
        _cwd: &Path,
    ) -> Option<ferrite_core::Discovery> {
        let installed = self.installed.lock().unwrap().clone()?;
        let (tx, rx) = mpsc::channel();
        let skills = installed.into_iter().map(|name| ferrite_core::SessionCommand {
            name,
            description: String::new(),
            path: None,
            source: Some(ferrite_core::CommandSource::Skill),
        });
        tx.send(Ok(skills.collect())).unwrap();
        Some(rx)
    }
}

struct Harness {
    server: std::thread::JoinHandle<i32>,
    /// Every successor the Server restarted into, in place of a process.
    relaunched: Receiver<restart::Relaunched>,
    dir: PathBuf,
    address: PathBuf,
    /// The API's socket.
    api: PathBuf,
    sessions: Receiver<doorbell::Sender<SessionEvent>>,
    launches: Launches,
    told: Telling,
    answers: Answers,
    queued: Queued,
    browser: ferrite_core::browser::Client,
    browser_disk: browser::DiskControl,
    installed: Installed,
    /// The Factory tools a Session is bound to, on this Server's pump.
    tools: ferrite_engine::api::tools::Tools,
    /// What plays the providers, for the Server a restart hands over to.
    spawn: Spawn,
    /// How it reaches its linked machines, for the Server a restart hands
    /// over to.
    peers: Arc<crate::peers::Peers>,
}

fn start(name: &str) -> Harness {
    serve(name, None)
}

/// A Server whose Sessions start only as the returned Sender lets each
/// through, one `()` each.
fn start_gated(name: &str) -> (Harness, Sender<()>) {
    let (gate, opens) = mpsc::channel();
    (serve(name, Some(Arc::new(Mutex::new(opens)))), gate)
}

fn serve(name: &str, gate: Option<Arc<Mutex<Receiver<()>>>>) -> Harness {
    serve_in(scratch(name), gate)
}

/// What a test Server is built with that production fixes: smaller, so a
/// test reaches the limit without megabytes through a debug build.
#[derive(Clone, Copy)]
struct Tuning {
    /// How far a window may fall behind ([`link::LAGGED_BYTES`]).
    lag_bytes: usize,
    /// How long a log's files stay open unused (`Store::lingering`).
    linger: Option<Duration>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            lag_bytes: link::LAGGED_BYTES,
            linger: None,
        }
    }
}

/// `serve`, on the Store already in `dir`: a restart's successor.
fn serve_in(dir: PathBuf, gate: Option<Arc<Mutex<Receiver<()>>>>) -> Harness {
    serve_tuned(dir, gate, Tuning::default())
}

fn serve_tuned(dir: PathBuf, gate: Option<Arc<Mutex<Receiver<()>>>>, tuning: Tuning) -> Harness {
    serve_configured(dir, gate, tuning, Box::new(|_| {}))
}

/// What a test sets on its Server before it serves: a clock, a reader.
type Configure = Box<dyn FnOnce(&mut Server) + Send>;

fn serve_configured(
    dir: PathBuf,
    gate: Option<Arc<Mutex<Receiver<()>>>>,
    tuning: Tuning,
    configure: Configure,
) -> Harness {
    let (spawn, sessions) = Spawn::new(gate);
    let base = dir.join("threads");
    let peers = Arc::new(crate::peers::Peers::new(dir.clone()));
    launch(dir, &base, (spawn, sessions), peers, restart::Taken::default(), tuning, configure)
}

/// A Server on the Store in `dir`, its Sessions `providers`', its linked
/// machines reached through `peers`, listening at the addresses `base`
/// names, booted as `taken` says: anew, or as the successor a restart
/// handed its boot to.
fn launch(
    dir: PathBuf,
    base: &Path,
    (spawn, sessions): (Spawn, Receiver<doorbell::Sender<SessionEvent>>),
    peers: Arc<crate::peers::Peers>,
    taken: restart::Taken,
    tuning: Tuning,
    configure: Configure,
) -> Harness {
    let store = dir.join("threads");
    let address = link::address(base);
    let listener = link::listen(&address).unwrap();
    let api = ferrite_core::link::api_address(base);
    let api_listener = link::listen(&api).unwrap();
    handoff::restart_over(&store);
    let settings_dir = dir.clone();
    let (relaunches, relaunched) = mpsc::channel();
    let (browser, browser_requests) = ferrite_core::browser::channel();
    let (disk_ready, disk) = mpsc::channel();
    let (heard, hear) = mpsc::channel();
    let tools = ferrite_engine::api::tools::Tools::new(heard.clone());
    let server_tools = tools.clone();
    let providers = spawn.clone();
    let api_address = api.clone();
    let server_peers = Arc::clone(&peers);
    let server = std::thread::spawn(move || {
        let id = server_id::open(&store).unwrap();
        // Each log's index is saved as often as it can be.
        let store = Store::open(&store).unwrap().indexed_every(1);
        let store = match tuning.linger {
            Some(linger) => store.lingering(linger),
            None => store,
        };
        let given = crate::subagents::given(Arc::clone(&server_peers));
        let (engine, reopen, carried) =
            handoff::start(store, Box::new(spawn), given, taken).unwrap();
        // A restart starts the executable the Server started from.
        let info = ServerInfo {
            version: "0.9.0".into(),
            executable: std::env::current_exe().unwrap(),
        };
        let (_, renders) = render::remote();
        let defaults = Arc::new(Mutex::new(SessionDefaults::default()));
        let mut server = Server::new(engine, info, id, renders, defaults, settings_dir, heard.clone());
        server.delegation = crate::delegates::Delegation::new(server_peers);
        server.browser_requests = browser_requests;
        server.tools = server_tools;
        server.boot(carried, reopen);
        disk_ready.send(server.browser_disk.control()).unwrap();
        server.relaunch = Box::new(move |executable: &Path, _: &Path| {
            Ok(Box::new(restart::InProcess {
                executable: executable.to_owned(),
                relaunched: relaunches.clone(),
            }) as Box<dyn handoff::Successor>)
        });
        configure(&mut server);
        server.accepting =
            Some(ferrite_engine::api::accept_all(api_listener, &api_address, heard.clone()).unwrap());
        connection::accept_all(listener, heard, tuning.lag_bytes).unwrap();
        server.serve(hear)
    });
    Harness {
        server,
        relaunched,
        dir,
        address,
        api,
        sessions,
        launches: providers.launches.clone(),
        told: providers.told.clone(),
        answers: providers.answers.clone(),
        queued: providers.queued.clone(),
        browser,
        browser_disk: disk.recv_timeout(PATIENCE).unwrap(),
        installed: providers.installed.clone(),
        tools,
        spawn: providers,
        peers,
    }
}

/// A window's end: the link and the mirrors it builds.
struct Window {
    client: Client,
    boot_id: String,
    /// The Server process it reached (`welcome`'s `instance`).
    instance: Option<String>,
    /// The titles of the notifications the Server raised.
    notices: Vec<String>,
    mirrors: Mirrors,
    replies: Vec<ServerMessage>,
    /// The `decision` and `decision_closed` messages, in order.
    decisions: Vec<ServerMessage>,
    /// The Threads it streams.
    watched: Vec<ThreadId>,
    /// How many Threads' histories it was sent: a resume the ring met needs
    /// none.
    openings: usize,
    /// How many pages it asked for came, and how many messages said more than
    /// one line.
    answers: usize,
    joined: usize,
    /// The next line does not reach it.
    loses: bool,
    /// When the Server booted, by its own clock.
    boot: Instant,
}

fn attach(address: &Path) -> Window {
    let Attached {
        client,
        snapshot,
        welcome,
        ..
    } = Client::attach(
        address,
        ClientMessage::Hello {
            generation: 1,
            client: Peer {
                name: "test".into(),
                version: "0".into(),
            },
            capabilities: Vec::new(),
            history: Some(HistoryShape::OURS),
        },
    )
    .unwrap();
    let ServerMessage::Welcome { instance, .. } = welcome else {
        panic!("not a welcome: {welcome:?}");
    };
    let mut window = Window {
        client,
        boot_id: snapshot.boot_id.clone(),
        instance,
        notices: Vec::new(),
        mirrors: Mirrors::default(),
        replies: Vec::new(),
        decisions: Vec::new(),
        watched: Vec::new(),
        openings: 0,
        answers: 0,
        joined: 0,
        loses: false,
        boot: Instant::now(),
    };
    window.mirrors.attached_to(&window.boot_id);
    for state in snapshot.threads {
        window.receive(ServerMessage::Thread { revision: 0, state });
    }
    for protocol::ThreadDigest { thread, digest } in snapshot.digests.unwrap_or_default() {
        window.receive(ServerMessage::Digest { thread, digest });
    }
    window
}

impl Window {
    fn receive(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Reply { .. } => self.replies.push(message),
            ServerMessage::Decision { .. } | ServerMessage::DecisionClosed { .. } => {
                self.decisions.push(message)
            }
            ServerMessage::Notification { title, .. } => self.notices.push(title),
            ServerMessage::Input { .. } if std::mem::take(&mut self.loses) => {}
            message => {
                self.answers += usize::from(matches!(message, ServerMessage::Answer { .. }));
                self.joined += usize::from(
                    matches!(&message, ServerMessage::Input { heard, .. } if heard.last() > heard.seq),
                );
                self.openings += usize::from(matches!(message, ServerMessage::Opening { .. }));
                self.mirrors.receive(message, self.boot);
            }
        }
    }

    /// Why each Decision this window was told of closed.
    fn closed(&self) -> Vec<ClosedBy> {
        self.decisions
            .iter()
            .filter_map(|message| match message {
                ServerMessage::DecisionClosed { by, .. } => Some(by.clone()),
                _ => None,
            })
            .collect()
    }

    /// Take what arrives until `done` holds, for at most [`PATIENCE`].
    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out");
            if let Ok(message) = self.client.messages.recv_timeout(left) {
                self.receive(message);
            }
            self.say();
        }
    }

    /// Tell the Server what the mirrors have to.
    fn say(&mut self) {
        for message in self.mirrors.say() {
            self.client.send(&message).unwrap();
        }
    }

    fn command(&mut self, id: u64, op: Op) -> ServerMessage {
        self.client
            .send(&ClientMessage::Command(Command { id, op }))
            .unwrap();
        self.until(|window| {
            window
                .replies
                .iter()
                .any(|reply| matches!(reply, ServerMessage::Reply { id: got, .. } if *got == id))
        });
        let at = self
            .replies
            .iter()
            .position(|reply| matches!(reply, ServerMessage::Reply { id: got, .. } if *got == id))
            .unwrap();
        self.replies.remove(at)
    }

    fn watch(&mut self, thread: ThreadId) {
        if !self.watched.contains(&thread) {
            self.watched.push(thread);
        }
        self.mirrors.watch_only(&self.watched);
        self.say();
    }

    /// Let go of all it streams.
    fn unwatch(&mut self) {
        self.watched.clear();
        self.mirrors.watch_only(&self.watched);
        self.say();
    }

    /// Go on as `left`, which lost its link, does on this one.
    fn go_on(&mut self, left: Window) {
        self.watched = left.watched;
        self.mirrors = left.mirrors;
        self.mirrors.attached_to(&self.boot_id);
        self.mirrors.watch_only(&self.watched);
        self.say();
    }

    fn digest(&self, thread: ThreadId) -> Option<ferrite_core::digest::Digest> {
        self.mirrors.view(thread)?.sent_digest().cloned()
    }

    fn said(&self, thread: ThreadId) -> Vec<String> {
        self.mirrors.view(thread).map_or(Vec::new(), |view| {
            view.transcript()
                .blocks()
                .iter()
                .filter(|block| !matches!(block.body, Body::Meta(_)))
                .map(|block| format!("{:?}", block.body))
                .collect()
        })
    }
}

fn open(window: &mut Window, harness: &Harness) -> (ThreadId, doorbell::Sender<SessionEvent>) {
    open_on(window, harness, Provider::Claude)
}

fn open_on(window: &mut Window, harness: &Harness, provider: Provider) -> (ThreadId, doorbell::Sender<SessionEvent>) {
    let reply = window.command(
        1,
        Op::Open {
            provider,
            workspace: WireChoice::Main {
                checkout: harness.dir.clone(),
            },
        },
    );
    let ServerMessage::Reply {
        ok: Some(Done::Thread { thread }),
        ..
    } = reply
    else {
        panic!("open failed: {reply:?}");
    };
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    (thread, provider)
}

/// Wait until the providers were told `count` prompts in all. A window's
/// send does not wait for its Server, and an agent answers only a prompt it
/// was told: a scripted provider waits here before it answers one.
fn told_prompts(harness: &Harness, count: usize) -> Vec<String> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let prompts = harness.told.lock().unwrap().prompts.clone();
        if prompts.len() >= count {
            return prompts;
        }
        assert!(Instant::now() < deadline, "only {prompts:?} were told");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn decision() -> SessionEvent {
    SessionEvent::DecisionRequested {
        decision: Decision {
            delivery: Default::default(),
            kind: Default::default(),
            policy: Default::default(),
            id: "perm_01".into(),
            tool_use_id: "toolu_01".into(),
            tool_name: "Write".into(),
            description: "ferrite-perm.txt".into(),
            input: serde_json::json!({}),
            suggestions: vec![],
        },
    }
}

/// The provider exits, as a real adapter reports it.
fn exit(provider: doorbell::Sender<SessionEvent>) {
    provider
        .send(SessionEvent::Closed {
            reason: "exited".into(),
        })
        .unwrap();
}

pub(super) fn text(text: &str) -> SessionEvent {
    SessionEvent::TextDelta { text: text.into() }
}

/// Two windows answer one Decision: the first answer reaches the provider,
/// the second is told it was already answered, and both see it close.
#[test]
fn the_first_answer_wins_and_the_second_hears_already_answered() {
    let harness = start("answers");
    let mut first = attach(&harness.address);
    let mut second = attach(&harness.address);
    let (thread, provider) = open(&mut first, &harness);
    first.watch(thread);
    second.watch(thread);
    provider.send(decision()).unwrap();
    let pending = |window: &Window| {
        window
            .mirrors
            .view(thread)
            .is_some_and(|view| !view.activity().decisions().is_empty())
    };
    first.until(pending);
    second.until(pending);
    let handle: protocol::WireHandle =
        (&first.mirrors.view(thread).unwrap().pending_decisions()[0].handle).into();
    let answer = |handle: &protocol::WireHandle| Op::Answer {
        thread,
        handle: handle.clone(),
        answer: WireAnswer::Allow {
            input: serde_json::json!({}),
        },
    };
    let won = first.command(10, answer(&handle));
    let lost = second.command(20, answer(&handle));

    assert!(
        matches!(won, ServerMessage::Reply { error: None, .. }),
        "{won:?}"
    );
    assert!(
        matches!(&lost, ServerMessage::Reply { error: Some(error), .. }
            if error.code == ErrorCode::AlreadyAnswered),
        "{lost:?}"
    );
    assert_eq!(
        harness.answers.lock().unwrap().len(),
        1,
        "never answered twice"
    );
    first.until(|window| !pending(window));
    second.until(|window| !pending(window));
    for window in [&mut first, &mut second] {
        window.until(|window| !window.closed().is_empty());
        assert!(matches!(
            &window.decisions[0],
            ServerMessage::Decision { handle: asked, .. } if *asked == handle
        ));
        // The first window to attach is the Server's client 1.
        assert_eq!(window.closed(), vec![ClosedBy::Answered { client: 1 }]);
    }
}

/// The handle of the Decision `window` sees pending on `thread`, other
/// than `but`, once its watch has shown it: the watch may land after the
/// Decision's own message.
fn pending_handle(
    window: &mut Window,
    thread: ThreadId,
    but: Option<&protocol::WireHandle>,
) -> protocol::WireHandle {
    let pending = |window: &Window| {
        let view = window.mirrors.view(thread)?;
        let decisions = view.activity().decisions();
        let handle: protocol::WireHandle = (&decisions.first()?.handle).into();
        (Some(&handle) != but).then_some(handle)
    };
    window.until(|window| pending(window).is_some());
    pending(window).unwrap()
}

pub(super) fn allow(thread: ThreadId, handle: &protocol::WireHandle) -> Op {
    Op::Answer {
        thread,
        handle: handle.clone(),
        answer: WireAnswer::Allow {
            input: serde_json::json!({}),
        },
    }
}

fn refused_with(reply: &ServerMessage, code: ErrorCode) -> bool {
    matches!(reply, ServerMessage::Reply { error: Some(error), .. } if error.code == code)
}

/// An answer that does not fit its Decision is refused `invalid_answer`
/// and never reaches the provider; the Decision stays pending, and the
/// next valid answer wins.
#[test]
fn an_invalid_answer_leaves_the_decision_pending() {
    let harness = start("invalid");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    provider.send(decision()).unwrap();
    window.until(|window| window.decisions.len() == 1);
    let handle = pending_handle(&mut window, thread, None);

    let reply = window.command(
        10,
        Op::Answer {
            thread,
            handle: handle.clone(),
            answer: WireAnswer::Form {
                values: serde_json::json!({}),
            },
        },
    );
    assert!(refused_with(&reply, ErrorCode::InvalidAnswer), "{reply:?}");
    assert!(harness.answers.lock().unwrap().is_empty());
    let reply = window.command(11, allow(thread, &handle));
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
    assert_eq!(harness.answers.lock().unwrap().len(), 1);
    window.until(|window| !window.closed().is_empty());
    assert_eq!(window.closed(), vec![ClosedBy::Answered { client: 1 }]);
}

/// A window holding a machine browses the machine's folders through its Server
/// (ADR 0026): `list_dir` answers the directory's entries in name order,
/// each saying whether it is a directory.
#[test]
fn list_dir_answers_a_directory_on_the_servers_computer() {
    let harness = start("list-dir");
    let folder = harness.dir.join("src");
    std::fs::create_dir_all(folder.join("ferrite")).unwrap();
    std::fs::write(folder.join("notes.md"), "").unwrap();
    let mut window = attach(&harness.address);

    let reply = window.command(
        1,
        Op::ListDir {
            path: folder.clone(),
        },
    );
    let ServerMessage::Reply {
        ok: Some(Done::Listing { path, entries }),
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert_eq!(path, folder);
    assert_eq!(
        entries,
        [
            WireEntry {
                name: "ferrite".into(),
                directory: true,
            },
            WireEntry {
                name: "notes.md".into(),
                directory: false,
            },
        ]
    );

    let reply = window.command(
        2,
        Op::ListDir {
            path: folder.join("nowhere"),
        },
    );
    assert!(refused_with(&reply, ErrorCode::Failed), "{reply:?}");
}

/// Another machine's row names its branch (ADR 0045): the Server that owns
/// the checkout reads it and says it in the Thread's digest, once. While
/// nothing changes the link carries nothing at all, over several sweeps;
/// a branch switched in the checkout then reaches the window by itself.
#[test]
fn a_branch_travels_in_the_digest_and_an_idle_link_carries_nothing() {
    let harness = start("branch-digest");
    let repo = repository(&harness.dir);
    let mut window = attach(&harness.address);
    let reply = window.command(
        1,
        Op::Open {
            provider: Provider::Claude,
            workspace: WireChoice::Main {
                checkout: repo.clone(),
            },
        },
    );
    let ServerMessage::Reply {
        ok: Some(Done::Thread { thread }),
        ..
    } = reply
    else {
        panic!("open failed: {reply:?}");
    };
    let _agent = harness.sessions.recv_timeout(PATIENCE).unwrap();
    let on = |window: &Window, branch: &str| {
        window
            .digest(thread)
            .is_some_and(|digest| digest.branch.as_deref() == Some(branch))
    };
    window.until(|window| on(window, "main"));

    let quiet_until = Instant::now() + 3 * SWEEP_INTERVAL;
    let mut carried = Vec::new();
    while let Some(left) = quiet_until.checked_duration_since(Instant::now()) {
        if let Ok(message) = window.client.messages.recv_timeout(left) {
            carried.push(format!("{message:?}"));
            window.receive(message);
        }
    }
    assert!(carried.is_empty(), "an idle link carried: {carried:?}");

    ferrite_engine::workspace::git_for_tests(&repo, &["checkout", "-q", "-b", "next"]);
    window.until(|window| on(window, "next"));
}

/// A Thread let go holds only its digest, and its checkout can still move:
/// the branch goes out on that digest, with no Activity to fold, and only
/// when it changed.
#[test]
fn a_let_go_threads_branch_still_reaches_its_windows() {
    let (spawner, _started, providers) = recorded();
    let (mut engine, thread, agent, clock) = at_rest("branch-let-go", spawner, &providers);
    agent.send(text("All done here.

")).unwrap();
    agent
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    pump_engine_until(&mut engine, "the turn never ended", |engine| {
        engine.thread(thread).unwrap().transcript().turn_completed()
    });
    engine.set_watched(BTreeSet::new());
    clock.advance(HELD_AT_REST);
    engine.pump();
    engine.take_messages();
    let blocks = engine.thread(thread).unwrap().transcript().blocks().len();
    assert_eq!(blocks, 0, "let go: nothing held but the digest");
    let branches = |messages: Vec<ServerMessage>| -> Vec<Option<String>> {
        messages
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::Digest { digest, .. } => Some(digest.branch),
                _ => None,
            })
            .collect()
    };

    engine.set_branch(thread, Some("next".into()));
    engine.pump();
    assert_eq!(branches(engine.take_messages()), [Some("next".to_string())]);
    engine.set_branch(thread, Some("next".into()));
    engine.pump();
    assert_eq!(branches(engine.take_messages()), [], "it did not move");
}

/// (ADR 0026): `list_repo` reads the Project's repo with git where the
/// Server runs, off its pump, naming the main checkout's branch apart.
#[test]
fn list_repo_answers_a_projects_worktrees_and_branches_read_by_the_server() {
    let harness = start("list-repo");
    let repo = repository(&harness.dir);
    let tree = harness.dir.join("fix");
    let git = |args: &[&str]| ferrite_engine::workspace::git_for_tests(&repo, args);
    git(&["worktree", "add", "-q", "-b", "fix", tree.to_str().unwrap()]);
    git(&["branch", "spare"]);
    let mut window = cockpit(&harness);
    let asked = window.register_project(window.first_machine(), &repo);
    let project = window.wait_for(asked).unwrap();

    let answer = window.list_repo(project).unwrap();
    let listed = std::cell::RefCell::new(None);
    pump_until(&mut window, |_| {
        if let Ok(answered) = answer.try_recv() {
            *listed.borrow_mut() = Some(answered);
        }
        listed.borrow().is_some()
    });
    let listing = listed.into_inner().unwrap().unwrap();
    assert_eq!(listing.checked_out.as_deref(), Some("main"));
    // Git uses forward slashes on Windows, while canonicalize may return
    // a verbatim path. Compare directory identity, not those spellings.
    let mut worktrees = listing.worktrees;
    for worktree in &mut worktrees {
        worktree.path = dunce::canonicalize(&worktree.path).unwrap();
    }
    assert_eq!(
        worktrees,
        [ferrite_core::checkout::ListedWorktree {
            path: dunce::canonicalize(&tree).unwrap(),
            branch: Some("fix".into()),
        }]
    );
    assert_eq!(listing.branches, ["fix", "main", "spare"]);
}

/// A window finds a Project's counterpart on a machine by the repository
/// the machine's Server reads each of its Projects to be (ADR 0048).
#[test]
fn repositories_answers_each_project_that_is_a_repository_with_a_remote() {
    let harness = start("repositories");
    let repo = repository(&harness.dir);
    ferrite_engine::workspace::git_for_tests(&repo, &["remote", "add", "origin", "git@github.com:Acme/App.git"]);
    let plain = harness.dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let mut window = cockpit(&harness);
    let machine = window.first_machine();
    let asked = window.register_project(machine, &repo);
    let project = window.wait_for(asked).unwrap();
    let asked = window.register_project(machine, &plain);
    window.wait_for(asked).unwrap();

    let answer = window.repositories(machine).unwrap();
    let heard = std::cell::RefCell::new(None);
    pump_until(&mut window, |_| {
        if let Ok(answered) = answer.try_recv() {
            *heard.borrow_mut() = Some(answered);
        }
        heard.borrow().is_some()
    });
    assert_eq!(
        heard.into_inner().unwrap().unwrap(),
        [(project.project(), "github.com/acme/app".to_string())].into()
    );
}

/// A review reads git where the Server runs (ADR 0021): a window asks
/// for a checkout's uncommitted work, its branch's commits and one
/// commit's diff, a file of it, a search of it and its pull request, and
/// hears why when the path is no repo.
#[test]
fn a_review_is_read_by_git_where_the_server_runs() {
    let harness = start("review");
    let repo = repository(&harness.dir);
    let git = |args: &[&str]| ferrite_engine::workspace::git_for_tests(&repo, args);
    git(&["checkout", "-q", "-b", "dev"]);
    std::fs::write(repo.join("README.md"), "app, reviewed\n").unwrap();
    git(&[
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "user.name=test",
        "commit",
        "-qam",
        "reviewed",
    ]);
    std::fs::write(repo.join("notes.md"), "fresh\n").unwrap();
    let mut window = cockpit(&harness);
    use ferrite_reviewr::ferrite::Read;
    let asked = window.review_diff(window.first_machine(), &repo, Read::Uncommitted);
    let uncommitted = landed(&mut window, asked).unwrap();
    assert_eq!(uncommitted.len(), 1);
    assert_eq!(uncommitted[0].file.path, "notes.md");
    assert_eq!(
        uncommitted[0].sides,
        Ok((String::new(), "fresh\n".to_string()))
    );

    let asked = window.review_commits(window.first_machine(), &repo);
    let commits = landed(&mut window, asked).unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject, "reviewed");
    assert_eq!(commits[0].author, "test");
    let pick = ferrite_reviewr::model::CommitPick::single(&commits[0].sha);
    let asked = window.review_diff(window.first_machine(), &repo, Read::Commits(pick));
    let files = landed(&mut window, asked).unwrap();
    assert_eq!(files[0].file.path, "README.md");
    let (old, new) = files[0].sides.clone().unwrap();
    assert_eq!(new, "app, reviewed\n");
    assert_ne!(old, new);

    let asked = window.read_review_file(window.first_machine(), &repo, "notes.md");
    assert_eq!(landed(&mut window, asked).unwrap(), "fresh\n");
    let asked = window.read_review_file(window.first_machine(), &repo, "../elsewhere");
    assert!(
        landed(&mut window, asked).is_err(),
        "only inside the checkout"
    );

    let asked = window.search_repo(window.first_machine(), &repo, "reviewed");
    let found = landed(&mut window, asked).unwrap();
    assert!(
        found.code.iter().any(|hit| hit.path == "README.md"),
        "{found:?}"
    );

    let asked = window.review_pull_request(window.first_machine(), &repo, None, None);
    let pr = landed(&mut window, asked).unwrap();
    assert!(
        pr.pr
            .is_err_and(|note| note.contains("remote named upstream or origin")),
        "no forge remote, so the note says what the PR tab needs"
    );

    let asked = window.review_diff(window.first_machine(), &harness.dir, Read::Branch);
    let refused = landed(&mut window, asked).unwrap_err();
    assert!(
        refused.to_string().contains("not a git repository"),
        "{refused}"
    );
}

/// What the Server answers, waited for.
fn landed<T>(
    window: &mut ferrite_client::cockpit::Cockpit,
    answer: io::Result<Receiver<io::Result<T>>>,
) -> io::Result<T> {
    let answer = answer.unwrap();
    let landed = std::cell::RefCell::new(None);
    pump_until(window, |_| {
        if let Ok(read) = answer.try_recv() {
            *landed.borrow_mut() = Some(read);
        }
        landed.borrow().is_some()
    });
    landed.into_inner().unwrap()
}

/// A Thread row's PR is read where the Server runs: a window asks for a
/// checkout's PR and hears the Server's reading. One it cannot read is an
/// error, never "this branch has no PR".
#[test]
fn a_pull_request_is_read_by_gh_where_the_server_runs() {
    let harness = start("pull-request");
    let mut window = cockpit(&harness);
    let gone = harness.dir.join("no-such-checkout");
    let asked = window.pull_request(window.first_machine(), &gone);
    assert!(landed(&mut window, asked).is_err());
}

/// A request id is unique only within one provider process: an answer to
/// a replaced Session's Decision is refused even when its successor asks
/// with the same id, and the successor's own Decision stays pending.
#[test]
fn an_answer_to_a_replaced_sessions_decision_is_refused() {
    let harness = start("replaced");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    provider.send(decision()).unwrap();
    window.until(|window| window.decisions.len() == 1);
    let replaced = pending_handle(&mut window, thread, None);
    exit(provider);
    window.until(|window| !window.closed().is_empty());

    window.command(
        2,
        Op::Send {
            thread,
            text: "again".into(),
            prompt_id: None,
        },
    );
    let successor = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    successor.send(decision()).unwrap();
    window.until(|window| window.decisions.len() == 3);
    let current = pending_handle(&mut window, thread, Some(&replaced));
    assert_eq!(current.request_id, replaced.request_id);
    assert_ne!(current, replaced);

    let reply = window.command(10, allow(thread, &replaced));
    assert!(
        refused_with(&reply, ErrorCode::AlreadyAnswered),
        "{reply:?}"
    );
    assert!(harness.answers.lock().unwrap().is_empty());
    let reply = window.command(11, allow(thread, &current));
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
}

/// A Decision pending when its Session ends closes for every window as
/// `session_ended`; one pending when the Server stops, as `server_restart`.
#[test]
fn a_decision_closes_for_every_window_with_why() {
    let harness = start("closes");
    let mut window = attach(&harness.address);
    let (_, provider) = open(&mut window, &harness);
    provider.send(decision()).unwrap();
    window.until(|window| window.decisions.len() == 1);
    exit(provider);
    window.until(|window| !window.closed().is_empty());
    assert_eq!(window.closed(), vec![ClosedBy::SessionEnded]);

    let (_, provider) = open(&mut window, &harness);
    provider.send(decision()).unwrap();
    window.until(|window| window.decisions.len() == 3);
    window.command(3, Op::Stop { when: When::Now });
    window.until(|window| window.closed().len() == 2);
    assert_eq!(window.closed()[1], ClosedBy::ServerRestart);
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// A Thread whose log outweighs how far a window may fall behind still
/// reaches a window that starts watching it: the history is read on the
/// connection's own thread and crosses in pieces that never count as lag.
#[test]
fn a_history_larger_than_the_lag_limit_still_arrives() {
    let tuning = Tuning { lag_bytes: 1 << 20, ..Tuning::default() };
    let harness = serve_tuned(scratch("large"), None, tuning);
    let mut steady = attach(&harness.address);
    let (thread, provider) = open(&mut steady, &harness);
    steady.watch(thread);
    // Anywhere: a turn's completion row follows its text.
    let shows_turn = |said: String| {
        move |window: &Window| {
            window.mirrors.view(thread).is_some_and(|view| {
                view.transcript()
                    .blocks()
                    .iter()
                    .any(|block| format!("{:?}", block.body).contains(&said))
            })
        }
    };
    let turn = "x".repeat(64 << 10);
    let turns = tuning.lag_bytes / turn.len() + 4;
    for nth in 0..turns {
        provider.send(text(&format!("{turn} turn {nth}"))).unwrap();
        provider
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        // One turn at a time, so the steady window never lags either.
        steady.until(shows_turn(format!("turn {nth}")));
    }

    let mut late = attach(&harness.address);
    late.watch(thread);
    late.until(shows_turn(format!("turn {}", turns - 1)));
    assert!(late.replies.is_empty(), "{:?}", late.replies);
    let reply = late.command(4, Op::SettingsChanged);
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }));
}

/// A window that drops mid-turn and comes back within this boot resumes
/// from the ring: its transcript then reads as an uninterrupted window's.
#[test]
fn a_resume_within_the_ring_reads_as_if_never_gone() {
    let harness = start("resume");
    let mut steady = attach(&harness.address);
    let (thread, provider) = open(&mut steady, &harness);
    steady.watch(thread);
    let mut leaving = attach(&harness.address);
    leaving.watch(thread);
    provider.send(text("before ")).unwrap();
    let heard = |text: &'static str| {
        move |window: &Window| window.said(thread).iter().any(|said| said.contains(text))
    };
    leaving.until(heard("before"));

    provider.send(text("while away")).unwrap();
    steady.until(heard("while away"));
    let mut back = attach(&harness.address);
    back.go_on(leaving);
    back.until(heard("while away"));

    assert_eq!(back.said(thread), steady.said(thread));
}

/// A reopened Thread replays its log before anyone watches it; the first
/// window to watch still leaves a ring behind it to resume from.
#[test]
fn a_resume_after_a_reopen_needs_no_second_history() {
    let harness = start("resume-reopened");
    let mut steady = attach(&harness.address);
    let (thread, provider) = open(&mut steady, &harness);
    provider.send(text("first life ")).unwrap();
    steady.command(2, Op::Park { thread });
    steady.command(3, Op::Revive { thread });
    steady.command(
        4,
        Op::Composing {
            thread,
            unsent: true,
        },
    );
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let heard = |text: &'static str| {
        move |window: &Window| window.said(thread).iter().any(|said| said.contains(text))
    };
    steady.watch(thread);
    let mut leaving = attach(&harness.address);
    leaving.watch(thread);
    provider.send(text("before ")).unwrap();
    leaving.until(heard("before"));

    provider.send(text("while away")).unwrap();
    steady.until(heard("while away"));
    let mut back = attach(&harness.address);
    back.go_on(leaving);
    back.until(heard("while away"));

    assert_eq!(back.openings, 0, "resumed from the ring");
    assert_eq!(back.said(thread), steady.said(thread));
}

/// A resume into another boot (or past the ring) cannot be met: the
/// window rebuilds the Thread from its history and the live state.
#[test]
fn a_resume_the_server_cannot_meet_rebuilds_from_history() {
    let harness = start("rebuild");
    let mut steady = attach(&harness.address);
    let (thread, provider) = open(&mut steady, &harness);
    steady.watch(thread);
    provider.send(text("from the log")).unwrap();
    provider
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    provider.send(decision()).unwrap();
    steady.until(|window| {
        window
            .mirrors
            .view(thread)
            .is_some_and(|view| !view.activity().decisions().is_empty())
    });

    let mut back = attach(&harness.address);
    back.mirrors.watch_only(&[thread]);
    back.mirrors.say();
    let resume = Some(Resume { boot_id: "another boot".into(), after: 3 });
    back.client.send(&ClientMessage::Watch { thread, resume }).unwrap();
    back.until(|window| {
        window
            .mirrors
            .view(thread)
            .is_some_and(|view| !view.activity().decisions().is_empty())
    });

    assert_eq!(back.said(thread), steady.said(thread));
    assert!(back
        .said(thread)
        .iter()
        .any(|said| said.contains("from the log")));
}

/// A Thread closed and opened again while a window was away is a new
/// Activity: the window's `seq` from before cannot resume into it.
#[test]
fn a_resume_never_crosses_a_reopened_thread() {
    let harness = start("reopen");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    provider.send(text("first life")).unwrap();
    window.until(|window| window.said(thread).iter().any(|said| said.contains("first life")));

    let mut other = attach(&harness.address);
    other.command(2, Op::Park { thread });
    other.command(3, Op::Revive { thread });
    other.command(
        4,
        Op::Composing {
            thread,
            unsent: true,
        },
    );
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let dots = ".".repeat(64);
    for _ in 0..dots.len() {
        provider.send(text(".")).unwrap();
    }
    other.watch(thread);
    other.until(|window| window.said(thread).iter().any(|said| said.contains(&dots)));

    let mut back = attach(&harness.address);
    back.go_on(window);
    back.until(|window| window.said(thread) == other.said(thread));
}

/// An unknown command, and an older window's Group commands, which this
/// Server no longer carries out.
#[test]
fn a_command_this_server_does_not_know_is_answered_unsupported() {
    let harness = start("unknown");
    let mut window = attach(&harness.address);
    let group = ferrite_core::protocol::GroupId::new(1);
    let ops = [
        Op::Unknown,
        Op::Group {
            change: ferrite_core::protocol::WireGroupChange::Create {
                first: ThreadId::new(1),
                second: ThreadId::new(2),
            },
        },
        Op::Layout { group, tree: None },
        Op::ReviveGroup { group },
    ];
    for (id, op) in (5..).zip(ops) {
        let reply = window.command(id, op);
        assert!(
            matches!(&reply, ServerMessage::Reply { error: Some(error), .. }
                if error.code == ErrorCode::Unsupported),
            "{reply:?}"
        );
    }
}

#[test]
fn stop_now_ends_the_server_cleanly() {
    let harness = start("stop");
    let mut window = attach(&harness.address);
    let reply = window.command(9, Op::Stop { when: When::Now });
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }));
    window.until(|window| window.replies.is_empty());
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// `restart {when: idle}` waits for the agents: not while a turn runs,
/// and then once — windows told first, the Sessions ended, the successor
/// started, and this Server done. Asked again meanwhile, as a second
/// `ferrited restart` asks, it still waits, and still happens once.
#[test]
fn a_restart_when_idle_waits_for_the_turn_and_happens_once() {
    let harness = start("restart");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    window.command(
        2,
        Op::Send {
            thread,
            text: "go".into(),
            prompt_id: None,
        },
    );
    provider.send(text("working")).unwrap();
    window.until(|window| {
        window
            .said(thread)
            .iter()
            .any(|said| said.contains("working"))
    });

    let reply = window.command(3, Op::Restart { when: When::Idle });
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
    let mut again = attach(&harness.address);
    let reply = again.command(1, Op::Restart { when: When::Idle });
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
    assert!(
        harness
            .relaunched
            .recv_timeout(Duration::from_millis(300))
            .is_err(),
        "not mid-turn"
    );

    provider
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    let successor = harness
        .relaunched
        .recv_timeout(PATIENCE)
        .unwrap();
    assert_eq!(successor.executable, std::env::current_exe().unwrap());
    let restarting = loop {
        match window.client.messages.recv_timeout(PATIENCE) {
            Ok(ServerMessage::Restarting { when }) => break when,
            Ok(_) => continue,
            Err(error) => panic!("no restarting: {error}"),
        }
    };
    assert_eq!(restarting, When::Idle);
    assert_eq!(harness.server.join().unwrap(), 0);
    assert!(harness.relaunched.try_recv().is_err(), "restarted once");
}

/// A background shell outlives its turn; ending the Session would end it.
#[test]
fn a_restart_when_idle_waits_for_background_work() {
    use ferrite_core::progress::{ProgressEvent, TaskStatus};
    let background = |status| SessionEvent::Progress {
        event: ProgressEvent::Background {
            id: "shell".into(),
            label: "npm run dev".into(),
            status,
            detail: String::new(),
        },
    };
    let harness = start("restart-background");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    window.command(
        2,
        Op::Send {
            thread,
            text: "go".into(),
            prompt_id: None,
        },
    );
    provider.send(background(TaskStatus::Working)).unwrap();
    provider
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    let reply = window.command(3, Op::Restart { when: When::Idle });
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
    assert!(
        harness
            .relaunched
            .recv_timeout(Duration::from_millis(300))
            .is_err(),
        "not while the shell runs"
    );

    provider.send(background(TaskStatus::Completed)).unwrap();
    harness
        .relaunched
        .recv_timeout(PATIENCE)
        .expect("restarted once the shell ended");
}

/// A Cockpit attached to the harness's Server, as the app attaches.
fn cockpit(harness: &Harness) -> ferrite_client::cockpit::Cockpit {
    ferrite_client::cockpit::Cockpit::attach(ferrite_client::cockpit::Attach {
        store: harness.dir.join("threads"),
        server: ferrite_client::cockpit::Endpoint::Local {
            executable: "/bin/false".into(),
        },
        saved_as: ferrite_core::MachineKey(None),
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    })
}

/// `thread` of the harness's Server as `window` names it: this computer's,
/// which saved files name `MachineKey(None)`.
fn here(window: &ferrite_client::cockpit::Cockpit, thread: ThreadId) -> ThreadKey {
    let saved = ferrite_core::SavedThread {
        machine: ferrite_core::MachineKey(None),
        thread,
    };
    window.resolve(&saved).expect("the window holds this computer")
}

/// Pump a window until `done` holds, for at most [`PATIENCE`].
fn pump_until(
    window: &mut ferrite_client::cockpit::Cockpit,
    mut done: impl FnMut(&ferrite_client::cockpit::Cockpit) -> bool,
) {
    let deadline = Instant::now() + PATIENCE;
    while !done(window) {
        assert!(Instant::now() < deadline, "timed out");
        window.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Pump a window until what it was asked holds `done`, for at most
/// [`PATIENCE`], answering all it was asked. A Task's alert follows the board
/// that shows it, so a wait on the board alone can end before the alert.
fn pump_until_asked(
    window: &mut ferrite_client::cockpit::Cockpit,
    done: impl Fn(&[ferrite_client::cockpit::Asked]) -> bool,
) -> Vec<ferrite_client::cockpit::Asked> {
    let deadline = Instant::now() + PATIENCE;
    let mut asked = window.take_asked();
    while !done(&asked) {
        assert!(Instant::now() < deadline, "timed out: {asked:?}");
        window.pump();
        asked.extend(window.take_asked());
        std::thread::sleep(Duration::from_millis(5));
    }
    asked
}

/// Whether the window's digest of `thread` reads `said` as the answer of
/// its latest turn, the one row of words the bell says.
fn digest_says(window: &ferrite_client::cockpit::Cockpit, thread: ThreadKey, said: &str) -> bool {
    window
        .thread(thread)
        .is_some_and(|open| answered(&open.digest(), said))
}

/// Whether `digest` reads `said` as its latest turn's answer.
fn answered(digest: &ferrite_core::digest::Digest, said: &str) -> bool {
    digest
        .finish
        .answer
        .as_deref()
        .is_some_and(|answer| answer.contains(said))
}

fn shows(window: &ferrite_client::cockpit::Cockpit, thread: ThreadKey, said: &str) -> bool {
    window.thread(thread).is_some_and(|open| {
        let drawn = open.drawn(&ferrite_core::activity::Subject::Main).unwrap_or_default();
        let mut rows = drawn.rows();
        rows.any(|block| format!("{:?}", block.body).contains(said))
    })
}

/// A window knows which Server it is attached to, the one its Store keeps,
/// and reads its clock as agreeing with its own: they share one.
#[test]
fn a_window_attached_to_a_server_knows_its_id_and_clock() {
    let harness = start("server-id");
    let window = cockpit(&harness);
    let Some(ferrite_client::cockpit::ServerState::Attached { id, clock, .. }) = window.server(window.first_machine())
    else {
        panic!("attached");
    };
    let kept = server_id::open(&harness.dir.join("threads")).unwrap();
    assert_eq!(id, Some(kept));
    assert_eq!(clock, ferrite_core::clock::ServerClock::default());
}

/// The app's window over the socket: its acts are commands, what it reads
/// is what the Server's messages built, and a second window sees the same
/// Threads. Of two answers to one Decision only the first is delivered.
#[test]
fn a_window_attached_over_the_socket_drives_the_servers_threads() {
    let harness = start("cockpit");
    let mut window = cockpit(&harness);
    assert!(matches!(
        window.server(window.first_machine()),
        Some(ferrite_client::cockpit::ServerState::Attached { .. })
    ));
    let thread = window
        .open(
            window.first_machine(),
            Provider::Claude,
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: harness.dir.clone(),
            },
        )
        .unwrap();
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    assert!(window
        .visible()
        .contains(&ferrite_core::roster::PaneIdentity::Thread(thread)));
    let _ = window.send(thread, "go".into());
    told_prompts(&harness, 1);
    provider.send(text("on it")).unwrap();
    pump_until(&mut window, |window| shows(window, thread, "on it"));
    let asked = window.register_project(window.first_machine(), &harness.dir);
    let project = window.wait_for(asked).unwrap();
    assert!(window.registry(window.first_machine()).project(project.project()).is_some());

    // The second window names the same Thread by its own key.
    let mut second = cockpit(&harness);
    let theirs = second.resolve(&window.saved(thread).unwrap()).unwrap();
    second.draws_transcripts([theirs]);
    pump_until(&mut second, |second| shows(second, theirs, "on it"));

    provider.send(decision()).unwrap();
    let pending = |window: &ferrite_client::cockpit::Cockpit, thread| {
        window
            .thread(thread)
            .is_some_and(|open| open.pending().is_some())
    };
    pump_until(&mut window, |window| pending(window, thread));
    pump_until(&mut second, |second| pending(second, theirs));
    let handle = window.thread(thread).unwrap().pending_decisions()[0]
        .handle
        .clone();
    let allow = DecisionAnswer::Allow {
        input: serde_json::json!({}),
    };
    let answered = window.respond_decision(thread, &handle, allow.clone());
    assert!(window.wait_for(answered).unwrap());
    let again = second.respond_decision(theirs, &handle, allow);
    assert!(
        !second.wait_for(again).unwrap(),
        "already answered"
    );
    assert_eq!(harness.answers.lock().unwrap().len(), 1);
    pump_until(&mut second, |second| !pending(second, theirs));

    let asked = window.park(thread);

    window.wait_for(asked).unwrap();
    assert!(window.thread(thread).is_none());
    // Its row arrives once the Server has read it.
    pump_until(&mut window, |window| window.parked().unwrap() == [thread]);
    pump_until(&mut second, |second| second.thread(theirs).is_none());
}

/// A window's first send still starting is told its Thread, whose start
/// the draft shows; the reply still settles it, and the draft is done.
#[test]
fn a_first_send_still_starting_names_its_thread_to_its_window() {
    let (harness, gate) = start_gated("first-send-named");
    let mut window = cockpit(&harness);
    let machine = window.first_machine();
    let draft = window.open_draft();
    let started = window
        .bootstrap_draft(
            machine,
            draft,
            ferrite_core::provider::ProviderChoice {
                provider: Provider::Claude,
                model: None,
            },
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: harness.dir.clone(),
            },
            "go",
            None,
            None,
            None,
        )
        .unwrap();
    assert!(started.is_none(), "it is still starting");
    pump_until(&mut window, |window| window.draft_thread(draft).is_some());
    let thread = window.draft_thread(draft).unwrap();
    pump_until(&mut window, |window| window.thread(thread).is_some_and(|open| open.starting()));

    gate.send(()).unwrap();
    pump_until(&mut window, |window| !window.draft_starting(draft));
    assert_eq!(window.draft_thread(draft), None);
}

/// A window never saw the requests answered before it attached. Their
/// serials still belong to the Server, for both providers' question forms.
#[test]
fn a_reopened_window_can_answer_questions() {
    for (delivery, already_pending) in [
        (ferrite_core::DecisionDelivery::Blocking, false),
        (ferrite_core::DecisionDelivery::Blocking, true),
        (ferrite_core::DecisionDelivery::Async, false),
        (ferrite_core::DecisionDelivery::Async, true),
    ] {
        let harness = start(&format!("reopen-{delivery:?}-{already_pending}"));
        let mut window = cockpit(&harness);
        let thread = window
            .open(
                window.first_machine(),
                Provider::Claude,
                ferrite_core::checkout::WorkspaceChoice::Main {
                    checkout: harness.dir.clone(),
                },
            )
            .unwrap();
        let provider = harness
            .sessions
            .recv_timeout(PATIENCE)
            .unwrap();
        provider.send(decision()).unwrap();
        let pending = |window: &ferrite_client::cockpit::Cockpit, thread| {
            window
                .thread(thread)
                .is_some_and(|open| open.pending().is_some())
        };
        pump_until(&mut window, |window| pending(window, thread));
        let first_handle = window.thread(thread).unwrap().pending_decisions()[0]
            .handle
            .clone();
        let answered = window.respond_decision(
            thread,
            &first_handle,
            DecisionAnswer::Allow {
                input: serde_json::json!({}),
            },
        );
        assert!(window.wait_for(answered).unwrap());
        pump_until(&mut window, |window| !pending(window, thread));

        let question = SessionEvent::DecisionRequested {
            decision: Decision {
                id: "question-after-reopen".into(),
                delivery,
                kind: ferrite_core::DecisionKind::Questions(vec![ferrite_core::questions::Question {
                    id: None,
                    question: "Does typing work now?".into(),
                    header: String::new(),
                    options: vec![ferrite_core::questions::Choice {
                        label: "Yes".into(),
                        description: String::new(),
                        preview: None,
                    }],
                    multi_select: false,
                    secret: false,
                    allow_other: true,
                }]),
                policy: Default::default(),
                tool_use_id: "question-call".into(),
                tool_name: "Question".into(),
                description: String::new(),
                input: serde_json::json!({}),
                suggestions: vec![],
            },
        };
        if already_pending {
            provider.send(question.clone()).unwrap();
            pump_until(&mut window, |window| pending(window, thread));
        }
        drop(window);
        // The reopened window is a new Cockpit, which names the Thread by
        // a key of its own.
        let mut reopened = cockpit(&harness);
        let thread = here(&reopened, thread.thread());
        reopened.draws_transcripts([thread]);
        pump_until(&mut reopened, |window| {
            window
                .thread(thread)
                .is_some_and(|open| open.activity().connected())
        });
        if !already_pending {
            provider.send(question).unwrap();
        }
        // The window must retain the Server's identity. The question and
        // the Server's handle for it are two messages, and until the handle
        // lands the window numbers the question itself, so wait for the
        // Server's serial rather than read the first one shown.
        pump_until(&mut reopened, |window| {
            pending(window, thread)
                && window.thread(thread).unwrap().pending_decisions()[0]
                    .handle
                    .serial
                    == first_handle.serial + 1
        });
        let handle = reopened.thread(thread).unwrap().pending_decisions()[0]
            .handle
            .clone();
        let answer = DecisionAnswer::Questions {
            answers: vec![if already_pending {
                ferrite_core::questions::Answer {
                    picks: vec![],
                    other: Some("Typing works".into()),
                }
            } else {
                ferrite_core::questions::Answer {
                    picks: vec![0],
                    other: None,
                }
            }],
        };
        let sent = reopened.respond_decision(thread, &handle, answer.clone());
        let sent = reopened.wait_for(sent).unwrap();
        assert!(
            sent,
            "Send must reach the provider after reopening the window: {delivery:?}, {handle:?}"
        );
        assert_eq!(harness.answers.lock().unwrap().len(), 2);
        assert_eq!(harness.answers.lock().unwrap().last().unwrap().1, answer);
        if delivery == ferrite_core::DecisionDelivery::Async {
            pump_until(&mut reopened, |window| {
                window.thread(thread).unwrap().pending_decisions()[0].submitting
            });
            provider
                .send(SessionEvent::Activity(
                    ferrite_core::activity::ActivityEvent::DecisionReply {
                        id: handle.request_id.clone(),
                        error: None,
                    },
                ))
                .unwrap();
        }
        pump_until(&mut reopened, |window| !pending(window, thread));
    }
}

/// An Engine on its own Store, its Sessions scripted.
pub(super) fn engine(dir: &Path, spawner: Box<dyn Spawner>) -> Engine {
    Engine::try_new(Store::open(dir).unwrap(), spawner).unwrap()
}

/// Scripted Sessions, and where their providers arrive: held, so each
/// Session lives as long as the test.
pub(super) fn spawn() -> (Box<dyn Spawner>, Receiver<doorbell::Sender<SessionEvent>>) {
    let (spawner, providers) = Spawn::new(None);
    (Box::new(spawner), providers)
}

/// A Thread an earlier Server left open, and this one's Engine on the same
/// Store after its boot reopened it, its agents started by `spawner`.
fn restored(name: &str, spawner: Box<dyn Spawner>) -> (Engine, ThreadId) {
    restored_after(name, spawner, |_, _, _| {})
}

/// `restored`, once the earlier Server's Thread had `lived`: given its
/// Engine, the Thread and the Sender playing its agent.
fn restored_after(
    name: &str,
    spawner: Box<dyn Spawner>,
    lived: impl FnOnce(&mut Engine, ThreadId, &doorbell::Sender<SessionEvent>),
) -> (Engine, ThreadId) {
    let dir = scratch(name);
    let store = dir.join("threads");
    let (first_spawner, providers) = spawn();
    let mut first = engine(&store, first_spawner);
    let thread = open_in(&mut first, &dir);
    let agent = providers.recv().unwrap();
    lived(&mut first, thread, &agent);
    first.halt_sessions();
    drop(first);
    let mut next = engine(&store, spawner);
    revive_launch(&mut next, launch_threads(&Store::open(&store).unwrap()));
    // A window shows it.
    next.set_watched([thread].into());
    (next, thread)
}

/// A Thread the operator spoke in, left open, after the next Server's
/// start, with no window attached.
fn restored_unwatched(name: &str) -> (Engine, ThreadId) {
    let dir = scratch(name);
    let store = dir.join("threads");
    let (spawner, providers) = spawn();
    let mut first = engine(&store, spawner);
    let thread = open_in(&mut first, &dir);
    let agent = providers.recv().unwrap();
    spoken(&mut first, thread, &agent);
    first.halt_sessions();
    drop(first);
    let (spawner, _providers) = spawn();
    let mut next = engine(&store, spawner);
    revive_launch(&mut next, launch_threads(&Store::open(&store).unwrap()));
    (next, thread)
}

/// The operator spoke to the agent, which named its conversation `claude-1`.
fn spoken(engine: &mut Engine, thread: ThreadId, agent: &doorbell::Sender<SessionEvent>) {
    agent
        .send(SessionEvent::Init {
            session_id: "claude-1".into(),
            model: "claude-model".into(),
        })
        .unwrap();
    let _ = engine.send(thread, "first".into());
    pump_engine_until(engine, "the Init never landed", |engine| {
        engine.thread(thread).unwrap().provider_session() == Some("claude-1")
    });
}

/// Pump `engine` until `done`, failing as `what` after [`PATIENCE`].
fn pump_engine_until(engine: &mut Engine, what: &str, done: impl Fn(&Engine) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(engine) {
        assert!(Instant::now() < deadline, "{what}");
        engine.settle_saves();
        engine.pump();
    }
}

/// An agent says it read the prompt it was handed under `client_id`.
fn reads_queued(agent: &doorbell::Sender<SessionEvent>, client_id: String) {
    agent
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started { historical: false, client_id, text: None }))
        .unwrap();
}

/// The operator's prompts in `thread`'s transcript, in order.
fn prompts(engine: &Engine, thread: ThreadId) -> Vec<String> {
    engine
        .thread(thread)
        .unwrap()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            Body::Prompt(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// A new Thread, its agent started.
pub(super) fn open_in(engine: &mut Engine, dir: &Path) -> ThreadId {
    let thread = open_starting(engine, dir);
    agent_starts(engine, thread);
    thread
}

/// A new Thread, its agent still starting.
pub(super) fn open_starting(engine: &mut Engine, dir: &Path) -> ThreadId {
    engine
        .open(
            Provider::Claude,
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: dir.to_path_buf(),
            },
        )
        .unwrap()
}

fn agent_starts(engine: &mut Engine, thread: ThreadId) {
    pump_engine_until(engine, "the agent never started", |engine| {
        !engine.thread(thread).unwrap().starting()
    });
}

#[test]
fn threads_the_operator_parked_stay_parked_at_the_next_boot() {
    let dir = scratch("parked-stay");
    let store = dir.join("threads");
    let (spawner, _providers) = spawn();
    let mut first = engine(&store, spawner);
    let older = open_in(&mut first, &dir);
    let newer = open_in(&mut first, &dir);
    let _ = first.send(older, "worked here last".into());
    first.park(older).unwrap();
    first.park(newer).unwrap();
    drop(first);

    assert_eq!(launch_threads(&Store::open(&store).unwrap()), vec![]);
}

/// ADR 0032: the open Threads come back open, but nothing is running in
/// them, so no agent starts until one is used.
#[test]
fn a_boot_reopens_every_open_thread_without_starting_its_agent() {
    let dir = scratch("open-resume");
    let store = dir.join("threads");
    let (spawner, _providers) = spawn();
    let mut first = engine(&store, spawner);
    let one = open_in(&mut first, &dir);
    let two = open_in(&mut first, &dir);
    first.halt_sessions();
    drop(first);

    let (spawner, resumed) = spawn();
    let mut next = engine(&store, spawner);
    revive_launch(&mut next, launch_threads(&Store::open(&store).unwrap()));
    assert_eq!(next.threads(), vec![one, two]);
    assert!(resumed.try_recv().is_err(), "no agent started");
}

/// Codex keeps a Thread's queued prompts across its Session, but only a
/// running agent sends them: a Thread whose saved queue still holds some
/// starts its agent at boot.
#[test]
fn a_boot_starts_the_agent_of_a_thread_with_queued_prompts() {
    let dir = scratch("open-queued");
    let store = dir.join("threads");
    let (spawner, providers) = Spawn::new(None);
    let handed = spawner.queued.clone();
    let mut first = engine(&store, Box::new(spawner));
    let idle = open_in(&mut first, &dir);
    let _idles = providers.recv().unwrap();
    let checkout = ferrite_core::checkout::WorkspaceChoice::Main { checkout: dir.clone() };
    let queued = first.open(Provider::Codex, checkout).unwrap();
    agent_starts(&mut first, queued);
    let agent = providers.recv().unwrap();
    let init = SessionEvent::Init { session_id: "codex-1".into(), model: "codex-model".into() };
    agent.send(init).unwrap();
    pump_engine_until(&mut first, "the Init never landed", |engine| {
        engine.thread(queued).unwrap().provider_session().is_some()
    });
    let _ = first.send(queued, "fix it".into());
    pump_engine_until(&mut first, "its turn never began", |engine| !prompts(engine, queued).is_empty());
    assert!(first.queue(queued, "after this, run the tests".into()));
    pump_engine_until(&mut first, "its agent was never handed the prompt", |_| {
        !handed.lock().unwrap().is_empty()
    });
    first.halt_sessions();
    drop(first);

    let (spawner, resumed) = spawn();
    let mut next = engine(&store, spawner);
    revive_launch(&mut next, launch_threads(&Store::open(&store).unwrap()));
    assert_eq!(next.threads(), vec![idle, queued]);
    resumed
        .recv_timeout(PATIENCE)
        .expect("the queued Thread's agent started");
    assert!(resumed.try_recv().is_err(), "and only that one");
}

/// What the `nth` Thread `left_open` leaves was asked.
fn asked(nth: usize) -> String {
    format!("question {nth}")
}

/// `count` Threads an earlier Server left open, each asked its own
/// question. The first one's agent answered at length, so its log takes
/// the longest to read. The Store, and the Threads in order.
fn left_open(name: &str, count: usize) -> (PathBuf, Vec<ThreadId>) {
    let dir = scratch(name);
    let store = dir.join("threads");
    let (spawner, agents) = spawn();
    let mut first = engine(&store, spawner);
    let threads: Vec<ThreadId> = (0..count).map(|_| open_in(&mut first, &dir)).collect();
    for (nth, &thread) in threads.iter().enumerate() {
        let _ = first.send(thread, asked(nth));
    }
    let longest = agents.recv_timeout(PATIENCE).unwrap();
    let paragraph = "a long answer, ".repeat(1 << 10);
    for _ in 0..32 {
        longest.send(text(&paragraph)).unwrap();
    }
    turn_ends(&longest);
    pump_engine_until(&mut first, "the long answer never ended", |engine| {
        engine.ended_turn(threads[0]).is_some()
    });
    first.halt_sessions();
    drop(first);
    (store, threads)
}

/// A boot reads its open Threads side by side, the longest log finishing
/// last, yet takes them in in the order the last Server left them, each
/// with its own history.
#[test]
fn a_boot_keeps_the_roster_order_whatever_order_the_logs_are_read_in() {
    let (store, threads) = left_open("open-order", 4);

    let (spawner, _resumed) = spawn();
    let mut next = engine(&store, spawner);
    revive_launch(&mut next, launch_threads(&Store::open(&store).unwrap()));
    assert_eq!(next.open_threads(), threads.as_slice());
    let titles: BTreeMap<ThreadId, Option<String>> = next
        .snapshot()
        .digests
        .unwrap_or_default()
        .into_iter()
        .map(|shown| (shown.thread, shown.digest.prompt_title))
        .collect();
    for (nth, thread) in threads.iter().enumerate() {
        assert_eq!(titles[thread], Some(asked(nth)), "Thread {nth}");
    }
    assert_eq!(
        next.ended_turn(threads[0]),
        Some(ferrite_core::TurnOutcome::Completed),
        "the long answer is the first Thread's"
    );
}

/// A caller who asks while the launch is still reading the open Threads
/// waits for it: the first answer names every one of them, in order.
#[test]
fn a_request_made_during_the_launch_is_answered_about_every_open_thread() {
    let (store, threads) = left_open("launch-wait", 3);
    let api = ferrite_core::link::api_address(&store);
    let (heard, hear) = mpsc::channel();
    // As `run` does: callers are taken before the launch.
    ferrite_engine::api::accept_all(link::listen(&api).unwrap(), &api, heard.clone()).unwrap();
    let mut caller = caller(&api);
    caller.ask("1", "thread.list", serde_json::json!({}));

    std::thread::spawn(move || {
        let id = server_id::open(&store).unwrap();
        let opened = Store::open(&store).unwrap();
        let reopen = launch_threads(&opened);
        let (spawner, _sessions) = spawn();
        let mut engine = Engine::try_new(opened, spawner).unwrap();
        revive_launch(&mut engine, reopen);
        let info = ServerInfo {
            version: "0.9.0".into(),
            executable: "/bin/ferrite".into(),
        };
        let (_, renders) = render::remote();
        let settings_dir = store.parent().unwrap().to_path_buf();
        Server::new(engine, info, id, renders, Arc::default(), settings_dir, heard).serve(hear)
    });
    let listed = caller.next();
    assert_eq!(listed["id"], "1", "{listed}");
    let named: Vec<serde_json::Value> = listed["result"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| thread["thread"].clone())
        .collect();
    assert_eq!(serde_json::Value::Array(named), serde_json::json!(threads));
}

/// What an agent was started with.
#[derive(Debug, PartialEq)]
struct Start {
    provider: Provider,
    model: Option<String>,
    effort: Option<String>,
    resume: Option<String>,
    permission_mode: Option<String>,
}

impl Start {
    fn of(request: &SpawnRequest) -> Self {
        let owned = |word: Option<&str>| word.map(str::to_string);
        Self {
            provider: request.provider,
            model: owned(request.model),
            effort: owned(request.effort),
            resume: owned(request.resume),
            permission_mode: owned(request.permission_mode),
        }
    }

    /// `provider`'s agent with nothing chosen and nothing to resume.
    fn bare(provider: Provider) -> Self {
        Self {
            provider,
            model: None,
            effort: None,
            resume: None,
            permission_mode: None,
        }
    }
}

/// Each agent started, in order.
type Started = Arc<Mutex<Vec<Start>>>;

/// `inner`'s Sessions, each start recorded.
struct Recorded {
    inner: Box<dyn Spawner>,
    started: Started,
}

impl Spawner for Recorded {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        self.started.lock().unwrap().push(Start::of(&request));
        self.inner.spawn(request)
    }
    fn start(&mut self, request: SpawnRequest) -> io::Result<ferrite_engine::session::SessionLifecycle> {
        self.started.lock().unwrap().push(Start::of(&request));
        self.inner.start(request)
    }
}

/// `inner`, each start recorded.
fn recording(inner: Box<dyn Spawner>) -> (Box<dyn Spawner>, Started) {
    let started = Started::default();
    let spawner = Recorded {
        inner,
        started: started.clone(),
    };
    (Box::new(spawner), started)
}

/// `spawn`, each start recorded.
fn recorded() -> (Box<dyn Spawner>, Started, Receiver<doorbell::Sender<SessionEvent>>) {
    let (inner, providers) = spawn();
    let (spawner, started) = recording(inner);
    (spawner, started, providers)
}

/// A Thread that came back with nothing running starts its agent when it
/// is sent a prompt, on the conversation it left, and reads as if the agent
/// had been there all along.
#[test]
fn a_restored_thread_starts_its_agent_on_send_without_a_trace() {
    let (spawner, started, _agents) = recorded();
    let (mut next, thread) = restored_after("restored-send", spawner, spoken);
    let rows = |engine: &Engine| {
        engine
            .thread(thread)
            .unwrap()
            .transcript()
            .blocks()
            .iter()
            .map(|block| block.body.clone())
            .collect::<Vec<_>>()
    };
    let before = rows(&next);
    assert!(
        !before.iter().any(|body| matches!(body, Body::Meta(_))),
        "{before:?}"
    );

    let _ = next.send(thread, "carry on".into());
    next.pump();
    assert_eq!(
        *started.lock().unwrap(),
        vec![Start {
            resume: Some("claude-1".into()),
            ..Start::bare(Provider::Claude)
        }]
    );
    let mut expected = before;
    expected.push(Body::Prompt("carry on".into()));
    assert_eq!(rows(&next), expected);
}

/// Whether the Engine still holds the Session `agent` plays.
fn running(agent: &doorbell::Sender<SessionEvent>) -> bool {
    agent
        .send(SessionEvent::ModelChanged {
            model: "claude-model".into(),
        })
        .is_ok()
}

/// A Thread whose agent named its conversation `claude-1` and has nothing
/// to do, on a clock frozen for the test: the Engine, the Thread, the
/// agent and the clock.
fn at_rest(
    name: &str,
    spawner: Box<dyn Spawner>,
    providers: &Receiver<doorbell::Sender<SessionEvent>>,
) -> (
    Engine,
    ThreadId,
    doorbell::Sender<SessionEvent>,
    ferrite_core::clock::ThreadFixture,
) {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let dir = scratch(name);
    let mut engine = engine(&dir.join("threads"), spawner);
    let thread = open_in(&mut engine, &dir);
    let agent = providers.recv().unwrap();
    agent
        .send(SessionEvent::Init {
            session_id: "claude-1".into(),
            model: "claude-model".into(),
        })
        .unwrap();
    pump_engine_until(&mut engine, "the Init never landed", |engine| {
        engine.thread(thread).unwrap().provider_session() == Some("claude-1")
    });
    (engine, thread, agent, clock)
}

/// An agent with nothing to do for its span at rest stops, and nothing shows
/// it: the transcript, status and generation stand, and the next prompt
/// starts one on the same conversation.
#[test]
fn an_agent_settled_its_span_stops_without_a_trace() {
    let (spawner, started, providers) = recorded();
    let (mut engine, thread, agent, clock) = at_rest("settled-stops", spawner, &providers);
    let seen = |engine: &Engine| {
        let view = engine.thread(thread).unwrap();
        let rows: Vec<Body> = view
            .transcript()
            .blocks()
            .iter()
            .map(|block| block.body.clone())
            .collect();
        (rows, view.generation(), view.starting(), view.busy())
    };
    let before = seen(&engine);

    clock.advance(HELD_AT_REST - Duration::from_secs(1));
    engine.pump();
    assert!(running(&agent), "not yet its span");
    engine.pump();
    clock.advance(Duration::from_secs(1));
    engine.pump();
    assert!(!running(&agent), "the agent stopped");
    assert_eq!(seen(&engine), before);

    started.lock().unwrap().clear();
    let _ = engine.send(thread, "carry on".into());
    engine.pump();
    assert_eq!(
        *started.lock().unwrap(),
        vec![Start {
            resume: Some("claude-1".into()),
            ..Start::bare(Provider::Claude)
        }]
    );
}

/// A provider's CLI replaced on disk ends its settled agents at once, as
/// unseen as its span at rest would, so the next start runs the new release.
#[test]
fn an_updated_cli_ends_a_settled_agent_without_a_trace() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, _clock) = at_rest("updated-cli", spawner, &providers);
    let rows = |engine: &Engine| engine.thread(thread).unwrap().transcript().blocks().len();
    let before = rows(&engine);
    engine.end_stale_sessions(Provider::Claude);
    engine.pump();
    assert!(!running(&agent), "the agent stopped");
    assert_eq!(rows(&engine), before, "nothing shows it");
}

/// A settled agent whose place on its self-hosted server another wants
/// ends at once, unseen (ADR 0057); one whose place no one wants rests
/// its span.
#[test]
fn a_wanted_place_ends_a_settled_agent_at_once() {
    let (spawn, providers) = Spawn::new(None);
    let wanted = spawn.wanted.clone();
    let (mut engine, thread, agent, clock) = at_rest("wanted-place", Box::new(spawn), &providers);
    let rows = |engine: &Engine| engine.thread(thread).unwrap().transcript().blocks().len();
    let before = rows(&engine);
    engine.pump();
    clock.advance(HELD_AT_REST - Duration::from_secs(1));
    engine.pump();
    assert!(running(&agent), "a place no one wants rests");
    wanted.store(true, std::sync::atomic::Ordering::SeqCst);
    engine.pump();
    assert!(!running(&agent), "the agent stopped");
    assert_eq!(rows(&engine), before, "nothing shows it");
}

/// Work in flight holds the agent however long it runs, and its ten
/// minutes count from when the work settled, not from before it.
#[test]
fn work_in_flight_keeps_the_agent_and_restarts_its_span() {
    let (spawner, providers) = spawn();
    let (mut engine, _thread, agent, clock) = at_rest("in-flight", spawner, &providers);
    let background = |tasks: Vec<ferrite_core::progress::BackgroundTask>| SessionEvent::Progress {
        event: ferrite_core::progress::ProgressEvent::BackgroundSnapshot { tasks },
    };
    clock.advance(HELD_AT_REST / 2);
    engine.pump();
    agent
        .send(background(vec![ferrite_core::progress::BackgroundTask {
            id: "build".into(),
            label: "cargo build".into(),
            status: ferrite_core::progress::TaskStatus::Working,
            detail: String::new(),
        }]))
        .unwrap();
    engine.pump();
    clock.advance(HELD_AT_REST);
    engine.pump();
    assert!(running(&agent), "a background task holds it");

    agent.send(background(Vec::new())).unwrap();
    engine.pump();
    clock.advance(HELD_AT_REST - Duration::from_secs(1));
    engine.pump();
    assert!(running(&agent), "its span counts from the settle");
    clock.advance(Duration::from_secs(1));
    engine.pump();
    assert!(!running(&agent), "the agent stopped");
}

/// Asking an agent something it answers in its own time (a control, a
/// file search) is using it: its its span at rest count from the ask.
#[test]
fn an_ask_restarts_the_agents_ten_minutes() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, clock) = at_rest("asked", spawner, &providers);
    clock.advance(HELD_AT_REST - Duration::from_secs(1));
    engine.pump();
    engine
        .control(thread, ferrite_core::SessionControl::RefreshMcp)
        .unwrap();
    clock.advance(Duration::from_secs(1));
    engine.pump();
    assert!(running(&agent), "a control was just asked of it");

    clock.advance(HELD_AT_REST - Duration::from_secs(2));
    engine.pump();
    let _answer = engine.search_files(thread, "main.rs").unwrap();
    clock.advance(HELD_AT_REST - Duration::from_secs(1));
    engine.pump();
    assert!(running(&agent), "a file search was just asked of it");
    clock.advance(Duration::from_secs(1));
    engine.pump();
    assert!(!running(&agent), "the agent stopped");
}

/// An agent holding work it will start itself, out of Ferrite's sight,
/// stays however long it is settled, until that work is gone.
#[test]
fn scheduled_work_keeps_the_agent() {
    let (spawner, providers) = spawn();
    let (mut engine, _thread, agent, clock) = at_rest("scheduled", spawner, &providers);
    agent
        .send(SessionEvent::ScheduledWork { pending: true })
        .unwrap();
    engine.pump();
    clock.advance(HELD_AT_REST * 3);
    engine.pump();
    assert!(running(&agent), "scheduled work holds it");

    agent
        .send(SessionEvent::ScheduledWork { pending: false })
        .unwrap();
    engine.pump();
    clock.advance(HELD_AT_REST);
    engine.pump();
    assert!(!running(&agent), "the agent stopped");
}

/// Scheduled work is the Thread's to hold, not its Activity's: windows
/// are told nothing of it, and what the agent says after still crosses.
#[test]
fn scheduled_work_crosses_to_no_window() {
    let (spawner, providers) = spawn();
    let (mut engine, _thread, agent, _clock) = at_rest("scheduled-wire", spawner, &providers);
    let _ = engine.take_messages();
    for pending in [true, false] {
        agent.send(SessionEvent::ScheduledWork { pending }).unwrap();
    }
    agent.send(text("after\n\n")).unwrap();
    engine.pump();

    let messages = engine.take_messages();
    let inputs = messages
        .iter()
        .filter(|message| matches!(message, ServerMessage::Input { .. }))
        .count();
    assert_eq!(inputs, 1, "only what it said: {messages:?}");
}

/// A model, effort or Provider chosen for a Thread whose agent is not
/// running starts none: the choice is kept, and the next agent starts with
/// it, in the permission mode the last one ran in.
#[test]
fn a_choice_made_without_an_agent_is_the_next_agents() {
    let (spawner, started, _agents) = recorded();
    let (mut engine, thread) =
        restored_after("restored-model", spawner, |engine, thread, agent| {
            spoken(engine, thread, agent);
            agent
                .send(SessionEvent::PermissionMode {
                    mode: "plan".into(),
                })
                .unwrap();
            pump_engine_until(engine, "the mode never landed", |engine| {
                engine.thread(thread).unwrap().permission_mode() == Some("plan")
            });
        });
    engine.set_model(thread, Some("opus".into())).unwrap();
    engine.set_effort(thread, Some("high".into())).unwrap();
    assert!(started.lock().unwrap().is_empty(), "no agent started");
    let view = engine.thread(thread).unwrap();
    assert_eq!((view.model(), view.effort()), (Some("opus"), Some("high")));
    let _ = engine.send(thread, "carry on".into());
    engine.pump();
    assert_eq!(
        *started.lock().unwrap(),
        vec![Start {
            model: Some("opus".into()),
            effort: Some("high".into()),
            resume: Some("claude-1".into()),
            permission_mode: Some("plan".into()),
            ..Start::bare(Provider::Claude)
        }]
    );

    let (spawner, started, _agents) = recorded();
    let (mut engine, thread) = restored_after("restored-provider", spawner, spoken);
    engine
        .set_provider(
            thread,
            ferrite_core::provider::ProviderChoice {
                provider: Provider::Codex,
                model: None,
            },
        )
        .unwrap();
    pump_engine_until(&mut engine, "the switch was never made", |engine| {
        engine.thread(thread).unwrap().provider() == Provider::Codex
    });
    assert!(started.lock().unwrap().is_empty(), "no agent started");
    let _ = engine.send(thread, "carry on".into());
    engine.pump();
    assert_eq!(*started.lock().unwrap(), vec![Start::bare(Provider::Codex)]);
}

/// A model chosen while the agent started for the operator's writing is
/// still starting is not refused: the next agent starts with it.
#[test]
fn a_choice_made_while_the_agent_starts_unseen_is_kept() {
    let (inner, _agents, _gate) = spawn_gated();
    let (spawner, started) = recording(inner);
    let (mut engine, thread) = restored("restored-unseen-choice", spawner);
    composing(&mut engine, thread);
    assert_eq!(started.lock().unwrap().len(), 1);

    engine.set_model(thread, Some("opus".into())).unwrap();
    let started = started.lock().unwrap();
    assert_eq!(started.len(), 2, "still writing: the next starts at once");
    assert_eq!(started[1].model.as_deref(), Some("opus"));
}

/// Escape while a prompt waits for the agent to start stops it: the prompt
/// goes back to the Composer, and nothing starts again for it.
#[test]
fn escape_while_the_agent_starts_gives_the_prompt_back() {
    let (spawner, started, _gate) = spawn_gated();
    let (mut engine, thread) = restored("restored-escape", spawner);
    let _ = engine.send(thread, "go".into());
    started
        .recv_timeout(PATIENCE)
        .expect("the send started the agent");
    engine.interrupt(thread);
    engine.pump();
    engine.pump();
    assert!(started.try_recv().is_err(), "nothing started again");
    assert_eq!(
        engine.take_retrieved_prompt(thread),
        Some(("go".to_string(), false))
    );
    assert!(!engine.thread(thread).unwrap().starting());
}

/// Scripted Sessions that start only as the returned Sender lets each
/// through, and where their providers arrive.
fn spawn_gated() -> (Box<dyn Spawner>, Receiver<doorbell::Sender<SessionEvent>>, Sender<()>) {
    let (gate, opens) = mpsc::channel();
    let (spawner, providers) = Spawn::new(Some(Arc::new(Mutex::new(opens))));
    (Box::new(spawner), providers, gate)
}

fn composing(engine: &mut Engine, thread: ThreadId) {
    engine.window_says(
        1,
        &Op::Composing {
            thread,
            unsent: true,
        },
    );
    engine.pump();
}

/// What the agent last said of itself: its commands, models, permission
/// modes, controls and MCP servers.
fn announcements() -> Vec<SessionEvent> {
    vec![
        SessionEvent::Commands {
            commands: vec![ferrite_core::SessionCommand {
                name: "review".into(),
                description: "Review the change".into(),
                path: None,
                source: None,
            }],
        },
        SessionEvent::Models {
            models: vec![ferrite_core::ModelInfo::bare("opus")],
        },
        SessionEvent::PermissionMode {
            mode: "plan".into(),
        },
        SessionEvent::McpServers {
            servers: vec![ferrite_core::McpServer {
                name: "linear".into(),
                status: ferrite_core::McpStatus::NeedsAuth,
                error: None,
            }],
        },
    ]
}

/// A Thread with no agent still offers what its last one said of itself,
/// after a restart too, without starting one to ask.
#[test]
fn a_thread_without_its_agent_offers_what_the_agent_last_said() {
    let (spawner, started) = spawn();
    let (engine, thread) =
        restored_after("restored-announced", spawner, |engine, thread, agent| {
            for event in announcements() {
                agent.send(event).unwrap();
            }
            pump_engine_until(engine, "the agent was not heard", |engine| {
                let view = engine.thread(thread).unwrap();
                !view.transcript().mcp_servers().is_empty()
                    && view.supports_control(ferrite_core::ControlKind::RefreshMcp)
            });
        });
    let view = engine.thread(thread).unwrap();
    assert_eq!(view.commands()[0].name, "review");
    assert_eq!(view.models()[0].value, "opus");
    assert_eq!(view.permission_mode(), Some("plan"));
    assert_eq!(view.permission_modes().len(), 2);
    assert!(view.supports_control(ferrite_core::ControlKind::RefreshMcp));
    assert!(!view.supports_control(ferrite_core::ControlKind::StopTask));
    assert_eq!(view.transcript().mcp_servers()[0].name, "linear");
    assert!(started.try_recv().is_err(), "no agent started to ask");
}

/// The operator starting to write to a restored Thread starts its agent,
/// so it is ready by the time the prompt is sent; nothing shows it, and
/// nothing is sent for it.
#[test]
fn writing_to_a_restored_thread_starts_its_agent_unseen() {
    let (spawner, started, _gate) = spawn_gated();
    let (mut engine, thread) = restored("restored-compose", spawner);
    let view = engine.thread(thread).unwrap();
    let before = (view.transcript().blocks().to_vec(), view.generation());
    composing(&mut engine, thread);

    started
        .recv_timeout(PATIENCE)
        .expect("the agent started");
    let view = engine.thread(thread).unwrap();
    assert!(!view.starting(), "a wake shows nothing");
    assert_eq!(
        (view.transcript().blocks().to_vec(), view.generation()),
        before,
        "and invalidates nothing a window holds"
    );

    let _ = engine.send(thread, "go".into());
    assert!(
        engine.thread(thread).unwrap().starting(),
        "a prompt waiting on it shows it starting"
    );
}

/// A Thread whose session project root is gone starts no agent for a
/// keystroke: the send it leads to refuses, naming the path.
#[test]
fn writing_to_a_thread_whose_root_is_gone_starts_no_agent() {
    let (spawner, started) = spawn();
    let (mut engine, thread) = restored("restored-vanished", spawner);
    let root = scratch("restored-vanished-root");
    engine
        .set_session_project_root(thread, Some(root.clone()))
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    composing(&mut engine, thread);
    assert!(started.try_recv().is_err(), "no agent started");
}

/// A Provider change while the Thread's agent starts starts the new one;
/// writing to the Thread meanwhile starts no other.
#[test]
fn writing_during_a_provider_change_starts_no_other_agent() {
    let (spawner, started, _gate) = spawn_gated();
    let (mut engine, thread) = restored("restored-switch", spawner);
    composing(&mut engine, thread);
    started
        .recv_timeout(PATIENCE)
        .expect("writing started the agent");
    engine
        .set_provider(
            thread,
            ferrite_core::provider::ProviderChoice {
                provider: Provider::Codex,
                model: None,
            },
        )
        .unwrap();
    pump_engine_until(&mut engine, "the change started no agent", |_| started.try_recv().is_ok());
    composing(&mut engine, thread);
    assert!(started.try_recv().is_err(), "and nothing else did");
}

/// A control or file search asked of a Thread whose agent is not running
/// starts it, unseen, and reaches it once it is up.
#[test]
fn asking_a_thread_without_its_agent_starts_it_and_asks_it() {
    let (gate, opens) = mpsc::channel();
    let (spawner, started) = Spawn::new(Some(Arc::new(Mutex::new(opens))));
    let controls = spawner.controls.clone();
    let (mut engine, thread) =
        restored_after("restored-ask", Box::new(spawner), |engine, thread, _| {
            pump_engine_until(engine, "the agent's controls were not heard", |engine| {
                let view = engine.thread(thread).unwrap();
                view.supports_control(ferrite_core::ControlKind::RefreshMcp)
            });
        });

    assert!(
        engine
            .control(thread, ferrite_core::SessionControl::ReloadMcp)
            .is_err(),
        "one the agent did not offer is refused, and starts nothing"
    );
    assert!(started.try_recv().is_err());
    engine
        .control(thread, ferrite_core::SessionControl::RefreshMcp)
        .unwrap();
    let files = engine.search_files(thread, "parser.rs").unwrap();
    let _agent = started
        .recv_timeout(PATIENCE)
        .expect("asking started the agent");
    assert!(started.try_recv().is_err(), "once");
    assert!(!engine.thread(thread).unwrap().starting(), "unseen");
    assert!(controls.lock().unwrap().is_empty(), "not before it is up");

    gate.send(()).unwrap();
    pump_engine_until(&mut engine, "the control never reached the agent", |_| {
        !controls.lock().unwrap().is_empty()
    });
    assert_eq!(
        *controls.lock().unwrap(),
        vec![ferrite_core::SessionControl::RefreshMcp]
    );
    let found = files.recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(found[0].path, "parser.rs");
}

/// A restored Thread's agent takes a moment to start; what the operator
/// queues meanwhile waits for it, in order, instead of being refused.
#[test]
fn prompts_queued_while_the_agent_starts_wait_for_it() {
    let (gate, opens) = mpsc::channel();
    let (spawn, _providers) = Spawn::new(Some(Arc::new(Mutex::new(opens))));
    let queued = spawn.queued.clone();
    let (mut engine, thread) = restored("restored-queue", Box::new(spawn));
    let _ = engine.send(thread, "first".into());
    assert!(engine.thread(thread).unwrap().starting());
    assert!(engine.queue(thread, "second".into()), "queued, not refused");
    assert_eq!(
        engine.thread(thread).unwrap().queued_all(),
        vec!["second", "first"]
    );

    gate.send(()).unwrap();
    pump_engine_until(&mut engine, "second never reached its queue", |_| {
        queued.lock().unwrap().len() == 1
    });
    assert_eq!(prompts(&engine, thread), vec!["first"]);
}

/// Claude can queue a prompt only once its first turn has started. What
/// waited behind the first prompt for its agent waits on, in order, until
/// the provider can queue it, or goes out as its own turn when the one
/// ahead ends first.
#[test]
fn prompts_wait_for_a_provider_that_cannot_queue_yet() {
    let (gate, opens) = mpsc::channel();
    let (spawn, providers) = Spawn::new(Some(Arc::new(Mutex::new(opens))));
    let queued = spawn.queued.clone();
    let can_queue = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let spawn = Spawn {
        can_queue: Some(can_queue.clone()),
        ..spawn
    };
    let (mut engine, thread) = restored("restored-cannot-queue", Box::new(spawn));
    let _ = engine.send(thread, "first".into());
    assert!(engine.queue(thread, "second".into()));
    assert!(engine.queue(thread, "third".into()));

    gate.send(()).unwrap();
    pump_engine_until(&mut engine, "first never went out", |engine| {
        !prompts(engine, thread).is_empty()
    });
    assert_eq!(prompts(&engine, thread), vec!["first"]);
    assert_eq!(
        engine.thread(thread).unwrap().queued_all(),
        vec!["third", "second"],
        "nothing is lost while the provider cannot queue"
    );

    let provider: doorbell::Sender<SessionEvent> = providers.recv().unwrap();
    provider
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    pump_engine_until(&mut engine, "second never went out", |engine| {
        prompts(engine, thread).len() == 2
    });
    assert_eq!(prompts(&engine, thread), vec!["first", "second"]);
    assert_eq!(engine.thread(thread).unwrap().queued_all(), vec!["third"]);

    can_queue.store(true, std::sync::atomic::Ordering::SeqCst);
    pump_engine_until(&mut engine, "third never reached the queue", |_| {
        queued.lock().unwrap().len() == 1
    });
    assert_eq!(prompts(&engine, thread), vec!["first", "second"]);
}

/// The same for an agent that was up before anything was sent: a prompt
/// sent right behind the first, before the agent said it can queue, waits
/// for it, and so does what is sent after that.
#[test]
fn prompts_sent_right_behind_the_first_wait_for_a_new_agent_to_queue() {
    for provider in [Provider::Claude, Provider::Codex] {
        let dir = scratch(&format!("new-cannot-queue-{provider:?}"));
        let (spawn, agents) = Spawn::new(None);
        let told = spawn.told.clone();
        let can_queue = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spawn = Spawn {
            can_queue: Some(can_queue.clone()),
            ..spawn
        };
        let mut engine = engine(&dir.join("threads"), Box::new(spawn));
        let checkout = ferrite_core::checkout::WorkspaceChoice::Main { checkout: dir.clone() };
        let thread = engine.open(provider, checkout).unwrap();
        let agent = agents.recv().unwrap();
        let _ = engine.send(thread, "first".into());
        assert!(engine.queue(thread, "second".into()), "{provider:?}: held, not refused");
        assert!(engine.queue(thread, "third".into()));
        pump_engine_until(&mut engine, "first never went out", |_| {
            !told.lock().unwrap().heard.is_empty()
        });
        assert_eq!(told.lock().unwrap().heard, ["first"]);
        assert_eq!(engine.thread(thread).unwrap().queued_all(), ["third", "second"]);

        can_queue.store(true, std::sync::atomic::Ordering::SeqCst);
        pump_engine_until(&mut engine, "the rest never went out", |_| {
            told.lock().unwrap().heard.len() == 3
        });
        assert_eq!(told.lock().unwrap().heard, ["first", "second", "third"], "{provider:?}: once, in order");
        drop(agent);
    }
}

/// Reopening a parked Thread shows it again; its agent starts only when
/// the Thread is used (ADR 0032).
#[test]
fn reopening_a_thread_starts_no_agent() {
    let harness = start("reopen-lazy");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    window.command(2, Op::Park { thread });
    let reply = window.command(3, Op::Revive { thread });
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
    assert!(
        harness
            .sessions
            .recv_timeout(Duration::from_millis(300))
            .is_err(),
        "no agent started"
    );
}

/// The rows of the next `parked` message: the Engine reads them off its
/// pump thread.
fn next_parked(engine: &mut Engine) -> Vec<protocol::ParkedThread> {
    for _ in 0..500 {
        let rows = engine
            .take_messages()
            .into_iter()
            .rev()
            .find_map(|message| match message {
                ServerMessage::Parked { threads, .. } => Some(threads),
                _ => None,
            });
        if let Some(rows) = rows {
            return rows;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no parked message");
}

/// ADR 0026: every window lists its parked Threads off the `parked`
/// message, and a row is read again whenever its Thread changes while it
/// stays parked.
#[test]
fn the_parked_rows_follow_every_change_to_a_parked_thread() {
    let dir = scratch("parked-rows");
    let (spawner, _providers) = spawn();
    let mut engine = engine(&dir.join("threads"), spawner);
    let thread = open_in(&mut engine, &dir);
    engine.park(thread).unwrap();

    let rows = next_parked(&mut engine);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].thread, thread);
    assert_eq!(rows[0].provider, Some(Provider::Claude));

    engine.rename_thread(thread, "Release notes").unwrap();
    assert_eq!(
        next_parked(&mut engine)[0].title.as_deref(),
        Some("Release notes")
    );

    engine
        .set_provider(
            thread,
            ferrite_core::provider::ProviderChoice {
                provider: Provider::Codex,
                model: None,
            },
        )
        .unwrap();
    assert_eq!(next_parked(&mut engine)[0].provider, Some(Provider::Codex));

    let file = dir.join("adopted.jsonl");
    std::fs::write(
        &file,
        concat!(
            r#"{"type":"user","sessionId":"rows-9c1d","cwd":"/workspace","message":{"role":"user","content":"first question"}}"#,
            "\n",
            r#"{"type":"assistant","sessionId":"rows-9c1d","message":{"model":"claude-haiku-4-5","content":[{"type":"text","text":"first answer"}]}}"#,
            "\n",
        ),
    )
    .unwrap();
    let session = ferrite_engine::import::read(&file).unwrap();
    let imported = engine.saved(std::io::Error::other, |engine| engine.import(session)).unwrap();
    let listed = |rows: Vec<protocol::ParkedThread>| -> Vec<ThreadId> {
        rows.into_iter().map(|row| row.thread).collect()
    };
    assert_eq!(listed(next_parked(&mut engine)), [thread, imported]);

    engine.delete(thread).unwrap();
    assert_eq!(listed(next_parked(&mut engine)), [imported]);
}

/// A row is read again only for the Thread that changed: the others are
/// published as they were last read, whatever their logs now say.
#[test]
fn a_change_to_one_parked_thread_reads_only_its_row() {
    let dir = scratch("parked-one-row");
    let (spawner, _providers) = spawn();
    let mut engine = engine(&dir.join("threads"), spawner);
    let renamed = open_in(&mut engine, &dir);
    let untouched = open_in(&mut engine, &dir);
    engine.park(renamed).unwrap();
    engine.park(untouched).unwrap();
    let rows = next_parked(&mut engine);
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|row| row.provider == Some(Provider::Claude)));

    // Behind the Engine's back: a read of this log would say nothing now.
    let log = dir
        .join("threads")
        .join(untouched.to_string())
        .join("log.jsonl");
    std::fs::rename(&log, dir.join("moved.jsonl")).unwrap();
    engine.rename_thread(renamed, "Release notes").unwrap();
    let rows = next_parked(&mut engine);
    assert_eq!(rows[0].title.as_deref(), Some("Release notes"));
    assert_eq!(
        rows[1].provider,
        Some(Provider::Claude),
        "the untouched row was not read again"
    );
}

/// A Thread revived, prompted and parked again before the Engine next
/// publishes is read again: its row says the later park, not the one before.
#[test]
fn a_thread_parked_again_is_read_again() {
    let dir = scratch("parked-again");
    let (spawner, _providers) = spawn();
    let mut engine = engine(&dir.join("threads"), spawner);
    let thread = open_in(&mut engine, &dir);
    engine.park(thread).unwrap();
    assert_eq!(next_parked(&mut engine)[0].turns, Some(0));

    engine.saved(|why| why, |engine| engine.revive(thread, None).map_err(|error| error.to_string())).unwrap();
    let _ = engine.send(thread, "again".into());
    pump_engine_until(&mut engine, "it never went out", |engine| {
        !prompts(engine, thread).is_empty()
    });
    engine.park(thread).unwrap();
    assert_eq!(next_parked(&mut engine)[0].turns, Some(1));
}

/// A window on this computer lists its parked Threads as a machine's
/// window does (ADR 0026), off the rows its Server publishes: what a row
/// says is never read off the log on the window's thread, and a delete
/// drops the row at once.
#[test]
fn a_window_on_this_computer_lists_its_parked_threads_off_the_published_rows() {
    let harness = start("parked-off-rows");
    let mut window = cockpit(&harness);
    let thread = window
        .open(
            window.first_machine(),
            Provider::Claude,
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: harness.dir.clone(),
            },
        )
        .unwrap();
    let renamed = window.rename_thread(thread, "Release notes");
    window.wait_for(renamed).unwrap();
    let asked = window.park_thread(thread);
    window.wait_for(asked).unwrap();
    pump_until(&mut window, |window| {
        window.parked().unwrap() == [thread]
            && window.display_title(thread, true) == "Release notes"
    });

    // The log goes where the window cannot read it.
    let log = harness
        .dir
        .join("threads")
        .join(thread.thread().to_string())
        .join("log.jsonl");
    let moved = harness.dir.join("moved.jsonl");
    std::fs::rename(&log, &moved).unwrap();
    assert_eq!(window.display_title(thread, true), "Release notes");
    assert_eq!(window.peek(thread).unwrap().provider, Provider::Claude);
    // Never prompted: nothing to date it by, and the marks parking wrote are
    // Ferrite's own (`Store::last_activity`), so its time is not known.
    assert!(window.last_used(thread).is_none());
    assert!(window.parked_turns(thread).is_some());
    std::fs::rename(&moved, &log).unwrap();

    let asked = window.delete(thread);

    window.wait_for(asked).unwrap();
    assert_eq!(window.parked().unwrap(), [], "the row drops at once");
}

/// The far end of `ssh box ferrited bridge`, played by the harness's own
/// socket: every byte the window sends is kept, and the window closing its
/// end closes the Server's, as ssh does.
pub(crate) fn fake_ssh(address: PathBuf, sent: Arc<Mutex<Vec<u8>>>) -> ferrite_core::machine::Dial {
    struct Upload(link::Stream, Arc<Mutex<Vec<u8>>>);
    impl io::Write for Upload {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.lock().unwrap().extend_from_slice(buf);
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    impl Drop for Upload {
        fn drop(&mut self) {
            let _ = link::TryClone::shutdown(&self.0);
        }
    }
    Box::new(move || {
        let stream = link::connect(&address)?;
        Ok(ferrite_core::machine::Tunnel {
            from: Box::new(link::TryClone::try_clone(&stream)?),
            to: Box::new(Upload(stream, sent.clone())),
            ended: Box::new(|| None),
        })
    })
}

fn bridge(harness: &Harness, sent: &Arc<Mutex<Vec<u8>>>) -> Arc<ferrite_core::machine::Bridge> {
    Arc::new(ferrite_core::machine::Bridge::new(
        "box",
        harness.dir.join("box").join("bridge.sock"),
        fake_ssh(harness.address.clone(), sent.clone()),
    ))
}

fn peer() -> Peer {
    Peer {
        name: "test".into(),
        version: "0".into(),
    }
}

/// What a client sent, as message types.
fn said(sent: &Arc<Mutex<Vec<u8>>>) -> Vec<String> {
    sent.lock()
        .unwrap()
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let message: serde_json::Value = serde_json::from_slice(line).unwrap();
            message["type"].as_str().unwrap_or_default().to_string()
        })
        .collect()
}

/// ADR 0026: a window holding a machine is a window on its Server, through the
/// bridge — attached in the background, then driving its Threads exactly
/// as a window on this computer's does.
#[test]
fn a_window_on_a_machine_drives_its_threads_through_the_bridge() {
    let harness = start("machine-window");
    let sent = Arc::default();
    let mut window = ferrite_client::cockpit::Cockpit::attach(ferrite_client::cockpit::Attach {
        store: harness.dir.join("box").join("threads"),
        server: ferrite_client::cockpit::Endpoint::Machine(bridge(&harness, &sent)),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: peer(),
        renderer: None,
        browser: false,
        driven: false,
    });
    assert!(
        matches!(
            window.server(window.first_machine()),
            Some(ferrite_client::cockpit::ServerState::Detached { .. })
        ),
        "a machine is connected to in the background"
    );
    pump_until(&mut window, |window| {
        matches!(
            window.server(window.first_machine()),
            Some(ferrite_client::cockpit::ServerState::Attached { .. })
        )
    });
    let thread = window
        .open(
            window.first_machine(),
            Provider::Claude,
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: harness.dir.clone(),
            },
        )
        .unwrap();
    // A machine's Thread streams whole only while the window draws it.
    window.draws_transcripts([thread]);
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let _ = window.send(thread, "go".into());
    told_prompts(&harness, 1);
    provider.send(text("on it")).unwrap();
    pump_until(&mut window, |window| shows(window, thread, "on it"));
    assert!(said(&sent).contains(&"watch".to_string()));
}

/// A window on this computer's Server and one on a machine's, through
/// the bridge, each learn that their Server names the Thread a fork was
/// made from.
#[test]
fn every_window_learns_its_server_names_fork_owners() {
    let harness = start("fork-of");
    let local = cockpit(&harness);
    assert!(local.names_fork_owners(local.first_machine()), "this computer's Server says it");
    let sent = Arc::default();
    let mut machine = ferrite_client::cockpit::Cockpit::attach(ferrite_client::cockpit::Attach {
        store: harness.dir.join("box").join("threads"),
        server: ferrite_client::cockpit::Endpoint::Machine(bridge(&harness, &sent)),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: peer(),
        renderer: None,
        browser: false,
        driven: false,
    });
    pump_until(&mut machine, |window| {
        matches!(
            window.server(window.first_machine()),
            Some(ferrite_client::cockpit::ServerState::Attached { .. })
        )
    });
    assert!(machine.names_fork_owners(machine.first_machine()), "a machine's Server says it");
}

/// A machine other than this computer is a link away: the window streams
/// one of its Threads whole only while it is drawn, and lets it go as it
/// leaves the screen though it still works (F-A2). Every one of its
/// Threads' state, Decisions and Notices arrive all the same, drawn or not.
#[test]
fn a_machine_streams_a_thread_whole_only_while_drawn() {
    let harness = start("machine-drawn");
    let sent = Arc::default();
    let mut window = ferrite_client::cockpit::Cockpit::attach(ferrite_client::cockpit::Attach {
        store: harness.dir.join("box").join("threads"),
        server: ferrite_client::cockpit::Endpoint::Machine(bridge(&harness, &sent)),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: peer(),
        renderer: None,
        browser: false,
        driven: false,
    });
    let machine = window.first_machine();
    pump_until(&mut window, |window| {
        matches!(
            window.server(machine),
            Some(ferrite_client::cockpit::ServerState::Attached { .. })
        )
    });
    let mut other = attach(&harness.address);
    let (drawn, drawn_provider) = open(&mut other, &harness);
    let (undrawn, undrawn_provider) = open(&mut other, &harness);
    let on_box = |thread| ferrite_core::SavedThread {
        machine: ferrite_core::MachineKey(Some("box".into())),
        thread,
    };
    let drawn = window.resolve(&on_box(drawn)).unwrap();
    let undrawn = window.resolve(&on_box(undrawn)).unwrap();
    window.draws_transcripts([drawn]);

    let _ = window.send(drawn, "go".into());
    told_prompts(&harness, 1);
    drawn_provider.send(text("on it\n\n")).unwrap();
    pump_until(&mut window, |window| shows(window, drawn, "on it"));

    let _ = window.send(undrawn, "go".into());
    told_prompts(&harness, 2);
    undrawn_provider.send(text("far off\n\n")).unwrap();
    turn_ends(&undrawn_provider);
    pump_until(&mut window, |window| {
        window
            .notifications(machine)
            .reading()
            .notices()
            .any(|notice| notice.thread == undrawn.thread())
    });
    let _ = window.send(undrawn, "again".into());
    told_prompts(&harness, 3);
    undrawn_provider.send(decision()).unwrap();
    pump_until(&mut window, |window| {
        window
            .notifications(machine)
            .reading()
            .decisions()
            .any(|decision| decision.id.thread == undrawn.thread())
            && window
                .thread(undrawn)
                .is_some_and(|open| !open.digest().pending.is_empty())
    });
    assert!(
        !shows(&window, undrawn, "far off"),
        "an undrawn Thread on a machine is never streamed whole"
    );

    window.draws_transcripts([]);
    pump_until(&mut window, |window| !shows(window, drawn, "on it"));
    assert!(
        window
            .thread(drawn)
            .is_some_and(|open| open.digest().working),
        "its state still arrives"
    );
}

// ------------------------------------------------------------- the API

/// An API caller's end (ADR 0027): one connection, every line it is sent.
struct Caller {
    stream: link::Stream,
    heard: Receiver<serde_json::Value>,
}

fn call(harness: &Harness) -> Caller {
    caller(&harness.api)
}

/// A caller of the API listening at `api`.
fn caller(api: &Path) -> Caller {
    let stream = link::connect(api).unwrap();
    let mut lines = link::Lines::new(link::TryClone::try_clone(&stream).unwrap());
    let (tell, heard) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(Some(line)) = lines.next_line() {
            if tell.send(serde_json::from_slice(&line).unwrap()).is_err() {
                return;
            }
        }
    });
    Caller { stream, heard }
}

impl Caller {
    fn ask(&mut self, id: &str, method: &str, params: serde_json::Value) {
        let request = serde_json::json!({ "id": id, "method": method, "params": params });
        link::send(&mut self.stream, &request).unwrap();
    }

    /// The next line, within [`PATIENCE`].
    fn next(&self) -> serde_json::Value {
        self.heard
            .recv_timeout(PATIENCE)
            .expect("an answer in time")
    }

    /// Nothing arrives for a while.
    fn quiet(&self) {
        let line = self.heard.recv_timeout(Duration::from_millis(300));
        assert!(line.is_err(), "unexpected {line:?}");
    }

    fn answer(&mut self, id: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.ask(id, method, params);
        let answer = self.next();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }
}

pub(super) fn turn_ends(provider: &doorbell::Sender<SessionEvent>) {
    provider
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
}

/// `thread.start` opens a titled Thread a window sees; `agent.prompt` with
/// `wait` holds its answer while the agent works and gives it once the
/// turn has ended.
#[test]
fn a_prompt_with_wait_answers_once_the_agent_worked_and_settled() {
    let harness = start("api-wait");
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "title": "reviewer" }),
    );
    let info = &started["result"]["thread"];
    assert_eq!(info["title"], "reviewer", "{started}");
    assert_eq!(info["provider"], "claude");
    let thread = info["thread"].as_u64().unwrap();
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();

    caller.ask(
        "2",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "review", "wait": true }),
    );
    caller.quiet();
    turn_ends(&provider);
    let settled = caller.next();
    assert_eq!(settled["id"], "2", "{settled}");
    assert_ne!(
        settled["result"]["thread"]["attention"], "working",
        "{settled}"
    );

    let read = caller.answer("3", "agent.read", serde_json::json!({ "thread": thread }));
    assert!(
        read["result"]["text"]
            .as_str()
            .unwrap()
            .contains("> review"),
        "{read}"
    );
}

/// Herdr's rule: a prompt never goes to an agent a Decision blocks. The
/// Decision is listed under its provider's id, an `agent.wait` for
/// `blocked` hears it, and the API's answer wins like a window's would.
#[test]
fn a_blocked_agent_refuses_prompts_and_its_decision_is_answered_once() {
    let harness = start("api-blocked");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    let mut caller = call(&harness);

    caller.ask(
        "1",
        "agent.wait",
        serde_json::json!({ "thread": thread, "until": "blocked" }),
    );
    caller.quiet();
    provider.send(decision()).unwrap();
    let blocked = caller.next();
    assert_eq!(
        blocked["result"]["thread"]["attention"], "blocked",
        "{blocked}"
    );

    let refused = caller.answer(
        "2",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "carry on" }),
    );
    assert_eq!(refused["error"]["code"], "agent_blocked", "{refused}");

    let listed = caller.answer("3", "decision.list", serde_json::json!({}));
    assert_eq!(
        listed["result"]["decisions"][0]["decision"]["id"], "perm_01",
        "{listed}"
    );

    let answered = caller.answer(
        "4",
        "decision.answer",
        serde_json::json!({
            "thread": thread,
            "decision": "perm_01",
            "answer": { "kind": "allow", "input": {} },
        }),
    );
    assert!(answered.get("result").is_some(), "{answered}");
    assert_eq!(harness.answers.lock().unwrap().len(), 1);
    let again = caller.answer(
        "5",
        "decision.answer",
        serde_json::json!({
            "thread": thread,
            "decision": "perm_01",
            "answer": { "kind": "allow", "input": {} },
        }),
    );
    assert_eq!(again["error"]["code"], "unknown_decision", "{again}");
    window.until(|window| !window.closed().is_empty());
    assert!(matches!(
        window.closed()[..],
        [ClosedBy::Answered { client }] if client >= 1 << 32
    ));
}

/// A Decision whose answer is being submitted (an async one's, which the
/// provider closes later) is answered already: `decision.list` no longer
/// offers it, so a key meant for the next Decision never answers it twice.
#[test]
fn a_decision_whose_answer_is_being_submitted_is_not_listed() {
    let harness = start("api-submitting");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    let mut caller = call(&harness);

    let SessionEvent::DecisionRequested { mut decision } = decision() else {
        unreachable!()
    };
    decision.delivery = ferrite_core::DecisionDelivery::Async;
    provider
        .send(SessionEvent::DecisionRequested { decision })
        .unwrap();
    window.until(|window| !window.decisions.is_empty());
    let listed = caller.answer("1", "decision.list", serde_json::json!({}));
    assert_eq!(
        listed["result"]["decisions"][0]["decision"]["id"], "perm_01",
        "{listed}"
    );

    let answered = caller.answer(
        "2",
        "decision.answer",
        serde_json::json!({
            "thread": thread,
            "decision": "perm_01",
            "answer": { "kind": "allow", "input": {} },
        }),
    );
    assert!(answered.get("result").is_some(), "{answered}");
    let listed = caller.answer("3", "decision.list", serde_json::json!({}));
    assert_eq!(
        listed["result"]["decisions"],
        serde_json::json!([]),
        "{listed}"
    );
    assert_eq!(harness.answers.lock().unwrap().len(), 1);
}

/// Subscribed before the snapshot is read: the first answer is the state
/// now, and every change after it follows as an event under the same id.
#[test]
fn a_subscriber_hears_the_threads_now_then_every_change() {
    let harness = start("api-events");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    let mut subscriber = call(&harness);
    let now = subscriber.answer(
        "events",
        "events.subscribe",
        serde_json::json!({ "threads": [thread] }),
    );
    assert_eq!(now["result"]["threads"][0]["attention"], "idle", "{now}");
    assert_eq!(now["result"]["decisions"], serde_json::json!([]));

    let mut caller = call(&harness);
    caller.answer(
        "1",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "go" }),
    );
    let working = subscriber.next();
    assert_eq!(working["id"], "events");
    assert_eq!(
        working["event"],
        serde_json::json!({ "event": "attention", "thread": thread, "attention": "working" })
    );
    provider.send(decision()).unwrap();
    let asked = subscriber.next();
    assert_eq!(asked["event"]["event"], "decision_requested", "{asked}");
    let blocked = subscriber.next();
    assert_eq!(blocked["event"]["attention"], "blocked", "{blocked}");
}

/// `thread.focus` and `notification.show` reach every window.
#[test]
fn focus_and_toasts_reach_the_windows() {
    let harness = start("api-windows");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut caller = call(&harness);

    caller.answer("1", "thread.focus", serde_json::json!({ "thread": thread }));
    let shown = caller.answer(
        "2",
        "notification.show",
        serde_json::json!({ "title": "Review ready" }),
    );
    assert_eq!(shown["result"]["windows"], 1, "{shown}");
    let mut told = Vec::new();
    while told.len() < 2 {
        let message = window
            .client
            .messages
            .recv_timeout(PATIENCE)
            .unwrap();
        if matches!(
            message,
            ServerMessage::Focus { .. } | ServerMessage::Notification { .. }
        ) {
            told.push(message);
        }
    }
    assert_eq!(
        told,
        [
            ServerMessage::Focus {
                thread,
                fork_of: None
            },
            ServerMessage::Notification {
                title: "Review ready".into(),
                body: None,
                sound: protocol::WireSound::None,
                important: false,
            },
        ]
    );
    let unknown = caller.answer("3", "thread.focus", serde_json::json!({ "thread": 999 }));
    assert_eq!(unknown["error"]["code"], "unknown_thread", "{unknown}");
}

/// A line that is not a request is answered with why, and the connection
/// stays open for the next.
#[test]
fn an_unknown_method_is_answered_and_the_connection_goes_on() {
    let harness = start("api-unknown");
    let mut caller = call(&harness);
    let unknown = caller.answer("9", "agent.dance", serde_json::json!({}));
    assert_eq!(unknown["error"]["code"], "unknown_method", "{unknown}");
    let listed = caller.answer("10", "thread.list", serde_json::json!({}));
    assert_eq!(listed["result"]["threads"], serde_json::json!([]));
}

/// A prompt to a working agent waits in the provider's queue, and its wait
/// is not answered by the turn before it: between that turn's end and the
/// queued prompt's start the agent is still at work.
#[test]
fn a_prompt_queued_behind_a_turn_waits_for_its_own() {
    let harness = start("api-queued");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    let mut caller = call(&harness);
    caller.answer(
        "1",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "first" }),
    );

    caller.ask(
        "2",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "second", "wait": true }),
    );
    caller.quiet();
    turn_ends(&provider);
    caller.quiet();
    // The prompt reaches the provider's queue on the server's own thread.
    let deadline = Instant::now() + PATIENCE;
    let client_id = loop {
        if let Some(id) = harness.queued.lock().unwrap().first() {
            break id.clone();
        }
        assert!(Instant::now() < deadline, "the second prompt never queued");
        std::thread::sleep(Duration::from_millis(10));
    };
    provider
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started {
            historical: false,
            client_id,
            text: None,
        }))
        .unwrap();
    caller.quiet();
    turn_ends(&provider);
    let settled = caller.next();
    assert_eq!(settled["id"], "2", "{settled}");
    assert_ne!(
        settled["result"]["thread"]["attention"], "working",
        "{settled}"
    );
}

/// A prompt to a Session still starting is held until it is up, and its
/// wait does not stall meanwhile; a second waits behind it, in the
/// provider's queue once the Session is up (ADR 0032).
#[test]
fn a_starting_session_holds_one_prompt_and_queues_another() {
    let (harness, gate) = start_gated("api-starting");
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir }),
    );
    let thread = started["result"]["thread"]["thread"].as_u64().unwrap();
    let _provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();

    caller.ask(
        "2",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "review", "wait": true }),
    );
    caller.quiet();
    let again = caller.answer(
        "3",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "and again" }),
    );
    assert!(again.get("error").is_none(), "{again}");

    gate.send(()).unwrap();
    let working = caller.answer(
        "4",
        "agent.wait",
        serde_json::json!({ "thread": thread, "until": "working" }),
    );
    assert!(working.get("result").is_some(), "{working}");
    let deadline = Instant::now() + PATIENCE;
    while harness.queued.lock().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the second never reached the provider's queue"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(harness.queued.lock().unwrap().len(), 1);
    let read = caller.answer("5", "agent.read", serde_json::json!({ "thread": thread }));
    let text = read["result"]["text"].as_str().unwrap();
    assert!(text.contains("> review"), "{read}");
    assert!(!text.contains("and again"), "{read}");
}

/// A prompt held for a starting Session is work: a plain `agent.wait` after
/// it is not answered by the idle before the agent even has it.
#[test]
fn a_held_prompt_keeps_a_plain_wait_waiting() {
    let (harness, gate) = start_gated("api-held");
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir }),
    );
    let thread = started["result"]["thread"]["thread"].as_u64().unwrap();
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let sent = caller.answer(
        "2",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "review" }),
    );
    assert!(sent.get("result").is_some(), "{sent}");

    caller.ask("3", "agent.wait", serde_json::json!({ "thread": thread }));
    caller.quiet();
    gate.send(()).unwrap();
    assert_eq!(told_prompts(&harness, 1), ["review"]);
    caller.quiet();
    turn_ends(&provider);
    let settled = caller.next();
    assert_eq!(settled["id"], "3", "{settled}");
    assert_ne!(
        settled["result"]["thread"]["attention"], "working",
        "{settled}"
    );
}

/// A caller that half-closes once it has asked (`echo … | nc -U`) still
/// hears its wait's answer.
#[cfg(unix)]
#[test]
fn a_half_closed_caller_still_hears_its_wait() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let harness = start("api-half-closed");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    let mut caller = call(&harness);
    caller.answer(
        "1",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "go" }),
    );

    let mut script = UnixStream::connect(&harness.api).unwrap();
    let request = serde_json::json!({
        "id": "w",
        "method": "agent.wait",
        "params": { "thread": thread },
    });
    writeln!(script, "{request}").unwrap();
    script.shutdown(std::net::Shutdown::Write).unwrap();
    caller.quiet();
    turn_ends(&provider);
    script
        .set_read_timeout(Some(PATIENCE))
        .unwrap();
    let mut line = String::new();
    BufReader::new(script).read_line(&mut line).unwrap();
    let settled: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(settled["id"], "w", "{settled}");
    assert_ne!(
        settled["result"]["thread"]["attention"], "working",
        "{settled}"
    );
}

/// A window's own word about itself, as its Cockpit says it.
fn tell(window: &mut Window, id: u64, op: Op) {
    let reply = window.command(id, op);
    assert!(
        matches!(reply, ServerMessage::Reply { error: None, .. }),
        "{reply:?}"
    );
}

/// The next message of one kind a window is told, within [`PATIENCE`].
fn told(window: &mut Window, wanted: impl Fn(&ServerMessage) -> bool) -> ServerMessage {
    loop {
        let message = window
            .client
            .messages
            .recv_timeout(PATIENCE)
            .expect("a message in time");
        if wanted(&message) {
            return message;
        }
    }
}

/// A window lands only on a Thread its Roster carries: told first, it
/// would try to reopen a Thread that is open and say it could not.
#[test]
fn a_focused_start_is_told_after_the_roster_that_carries_it() {
    let harness = start("api-focus-after-roster");
    let mut window = attach(&harness.address);
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "ready": true, "focus": true }),
    );
    let thread = ThreadId::new(started["result"]["thread"]["thread"].as_u64().unwrap());
    let mut carried = false;
    loop {
        match told(&mut window, |message| {
            matches!(message, ServerMessage::Roster { .. } | ServerMessage::Focus { .. })
        }) {
            ServerMessage::Roster { roster, .. } => carried |= roster.open.contains(&thread),
            message => {
                assert_eq!(message, ServerMessage::Focus { thread, fork_of: None });
                break;
            }
        }
    }
    assert!(carried, "the Roster came first");
}

/// What a coordinating agent reads of another (ADR 0030): a Thread started
/// `ready` answers once it is up, landing the windows on it; the windows
/// say which Thread the operator is looking at and which Composer holds
/// unsent text; Attention changes are counted; a prompt `until` working
/// answers as soon as the agent took it.
#[test]
fn a_thread_reports_what_a_coordinator_reads_of_it() {
    let harness = start("api-facts");
    let mut window = attach(&harness.address);
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "ready": true, "focus": true }),
    );
    let info = &started["result"]["thread"];
    let thread = info["thread"].as_u64().unwrap();
    assert_eq!(info["attention"], "idle", "{started}");
    assert!(info["project"].is_string(), "{started}");
    for (fact, value) in [
        ("focused", serde_json::json!(false)),
        ("draft", serde_json::json!(false)),
        ("held_prompt", serde_json::json!(false)),
        ("queued_prompts", serde_json::json!(0)),
        ("attention_seq", serde_json::json!(0)),
    ] {
        assert_eq!(info[fact], value, "{fact}: {started}");
    }
    assert!(info.get("worktree").is_none(), "{started}");
    assert!(
        info.get("completion_seq").is_none(),
        "no turn ended: {started}"
    );
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let thread_id = ThreadId::new(thread);
    assert_eq!(
        told(&mut window, |message| matches!(
            message,
            ServerMessage::Focus { .. }
        )),
        ServerMessage::Focus {
            thread: thread_id,
            fork_of: None
        }
    );

    tell(
        &mut window,
        50,
        Op::Focused {
            thread: Some(thread_id),
        },
    );
    tell(
        &mut window,
        51,
        Op::Composing {
            thread: thread_id,
            unsent: true,
        },
    );
    let got = caller.answer("2", "thread.get", serde_json::json!({ "thread": thread }));
    assert_eq!(got["result"]["thread"]["focused"], true, "{got}");
    assert_eq!(got["result"]["thread"]["draft"], true, "{got}");
    let projects = caller.answer("3", "project.list", serde_json::json!({}));
    let project = &projects["result"]["projects"][0];
    assert_eq!(
        project["id"], got["result"]["thread"]["project"],
        "{projects}"
    );
    assert_eq!(project["focused"], true, "{projects}");
    assert_eq!(project["thread_count"], 1, "{projects}");

    let confirmed = caller.answer(
        "4",
        "agent.prompt",
        serde_json::json!({
            "thread": thread,
            "text": "go",
            "until": ["working", "blocked"],
            "timeout_ms": 8000,
        }),
    );
    assert_eq!(
        confirmed["result"]["thread"]["attention"], "working",
        "{confirmed}"
    );
    let counted = caller.answer("5", "thread.get", serde_json::json!({ "thread": thread }));
    assert_eq!(counted["result"]["thread"]["attention_seq"], 1, "{counted}");
    assert!(
        counted["result"]["thread"].get("completion_seq").is_none(),
        "{counted}"
    );

    // A turn that ends is counted, and named by the count it ended at.
    told_prompts(&harness, 1);
    provider
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    let ended = loop {
        let got = caller.answer("5", "thread.get", serde_json::json!({ "thread": thread }));
        if got["result"]["thread"]["attention_seq"] == 2 || Instant::now() >= deadline {
            break got;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(ended["result"]["thread"]["completion_seq"], 2, "{ended}");

    // A window that left takes what it said with it.
    drop(window);
    let deadline = Instant::now() + PATIENCE;
    let away = loop {
        let got = caller.answer("6", "thread.get", serde_json::json!({ "thread": thread }));
        if got["result"]["thread"]["focused"] == false || Instant::now() >= deadline {
            break got;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(away["result"]["thread"]["focused"], false, "{away}");
    assert_eq!(away["result"]["thread"]["draft"], false, "{away}");
}

/// Herdr's trust dialog: an agent blocked as it starts is not ready, and
/// the refusal names the Thread, which stays.
#[test]
fn a_thread_blocked_as_it_starts_is_not_ready() {
    let (harness, gate) = start_gated("api-not-ready");
    let mut caller = call(&harness);
    caller.ask(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "ready": true, "timeout_ms": 10000 }),
    );
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    caller.quiet();
    provider.send(decision()).unwrap();
    gate.send(()).unwrap();
    let refused = caller.next();
    assert_eq!(refused["error"]["code"], "agent_not_ready", "{refused}");
    let thread = refused["error"]["thread"].clone();
    let got = caller.answer("2", "thread.get", serde_json::json!({ "thread": thread }));
    assert_eq!(got["result"]["thread"]["attention"], "blocked", "{got}");
}

/// An agent not up within its time is not ready either.
#[test]
fn a_thread_not_up_in_time_is_not_ready() {
    let (harness, _gate) = start_gated("api-not-up");
    let mut caller = call(&harness);
    let refused = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "ready": true, "timeout_ms": 200 }),
    );
    assert_eq!(refused["error"]["code"], "agent_not_ready", "{refused}");
    assert!(refused["error"]["thread"].is_u64(), "{refused}");
}

/// A Thread is interrupted and closed by id, as Herdr's `send-keys esc`
/// and pane close; a closed one is found parked.
#[test]
fn a_thread_is_interrupted_and_closed_by_id() {
    let harness = start("api-close");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut caller = call(&harness);
    caller.answer(
        "1",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "go" }),
    );
    let stopped = caller.answer(
        "2",
        "agent.interrupt",
        serde_json::json!({ "thread": thread }),
    );
    assert!(stopped.get("result").is_some(), "{stopped}");
    let closed = caller.answer("3", "thread.close", serde_json::json!({ "thread": thread }));
    assert_eq!(
        closed["result"]["thread"],
        serde_json::json!(thread),
        "{closed}"
    );
    // Closed already: closing it again changes nothing, as stopping it.
    let again = caller.answer("4", "thread.close", serde_json::json!({ "thread": thread }));
    assert_eq!(again["result"]["thread"], serde_json::json!(thread), "{again}");
    let gone = caller.answer(
        "5",
        "agent.interrupt",
        serde_json::json!({ "thread": thread }),
    );
    assert_eq!(gone["error"]["code"], "thread_parked", "{gone}");
}

/// Herdr's `pane quit` then `agent start` in that pane: a closed Thread
/// is started again in place, keeping its id, once its agent is ready.
#[test]
fn a_closed_thread_is_revived_in_place() {
    let harness = start("api-revive");
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "args": ["--model", "opus"] }),
    );
    let thread = started["result"]["thread"]["thread"].clone();
    let open = caller.answer(
        "2",
        "thread.revive",
        serde_json::json!({ "thread": thread }),
    );
    assert_eq!(open["error"]["code"], "invalid_request", "{open}");
    caller.answer("3", "thread.close", serde_json::json!({ "thread": thread }));
    let revived = caller.answer(
        "4",
        "thread.revive",
        serde_json::json!({ "thread": thread, "resume": "4f2a", "ready": true }),
    );
    assert_eq!(revived["result"]["thread"]["thread"], thread, "{revived}");
    assert_eq!(
        revived["result"]["thread"]["attention"], "idle",
        "{revived}"
    );
    let got = caller.answer("5", "thread.get", serde_json::json!({ "thread": thread }));
    assert!(got.get("result").is_some(), "{got}");
    let unknown = caller.answer("6", "thread.revive", serde_json::json!({ "thread": 999 }));
    assert_eq!(unknown["error"]["code"], "unknown_thread", "{unknown}");
}

/// The board scopes restart flags to its remembered Provider. A stale
/// request preserves the actual Provider's launch and conversation.
#[test]
fn api_revival_scopes_launch_overrides_to_their_provider() {
    let harness = start("api-revive-provider");
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({
            "cwd": harness.dir, "provider": "codex", "ready": true,
            "args": ["-c", "shell_environment_policy.inherit=all"],
        }),
    );
    let thread = started["result"]["thread"]["thread"].clone();
    let provider = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    provider
        .send(SessionEvent::Init {
            session_id: "codex-current".into(),
            model: "codex-model".into(),
        })
        .unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let got = caller.answer("2", "thread.get", serde_json::json!({ "thread": thread }));
        if got["result"]["thread"]["provider_session"] == "codex-current" {
            break;
        }
        assert!(Instant::now() < deadline, "Init was not observed: {got}");
        std::thread::sleep(Duration::from_millis(10));
    }
    caller.answer("3", "thread.close", serde_json::json!({ "thread": thread }));
    let revived = caller.answer(
        "4",
        "thread.revive",
        serde_json::json!({
            "thread": thread, "launch_provider": "claude", "ready": true,
            "args": ["--session-id", "claude-old", "--dangerously-skip-permissions"],
            "resume": "claude-old",
        }),
    );
    assert_eq!(
        revived["result"]["thread"]["provider"], "codex",
        "{revived}"
    );
    assert_eq!(
        revived["result"]["thread"]["provider_session"], "codex-current",
        "{revived}"
    );
    let saved = harness
        .dir
        .join("threads")
        .join(thread.as_u64().unwrap().to_string())
        .join("args.json");
    let args: serde_json::Value = serde_json::from_slice(&std::fs::read(saved).unwrap()).unwrap();
    assert_eq!(args["provider"], "codex");
    assert_eq!(
        args["args"],
        serde_json::json!(["-c", "shell_environment_policy.inherit=all"])
    );
}

/// Herdr's `state_change_seq` never repeats within a run: a Thread's turn
/// after its revive counts past every turn before its park, so a turn
/// handled once is never taken for the next one. The boot names the run.
#[test]
fn a_revived_thread_counts_on_from_its_boot() {
    let harness = start("api-revive-count");
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "ready": true }),
    );
    let thread = started["result"]["thread"]["thread"].clone();
    let boot = started["result"]["thread"]["boot"].clone();
    assert!(
        boot.as_str().is_some_and(|boot| !boot.is_empty()),
        "{started}"
    );
    let turn = |caller: &mut Caller, id: &str, prompts: usize| {
        let provider = harness
            .sessions
            .recv_timeout(PATIENCE)
            .unwrap();
        caller.answer(
            id,
            "agent.prompt",
            serde_json::json!({ "thread": thread, "text": "go", "until": ["working"], "timeout_ms": 8000 }),
        );
        told_prompts(&harness, prompts);
        provider
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let got = caller.answer(id, "thread.get", serde_json::json!({ "thread": thread }));
            if got["result"]["thread"]["completion_seq"].is_u64() || Instant::now() >= deadline {
                break (got, provider);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let (first, _provider) = turn(&mut caller, "2", 1);
    let handled = first["result"]["thread"]["completion_seq"]
        .as_u64()
        .unwrap();

    caller.answer("3", "thread.close", serde_json::json!({ "thread": thread }));
    let revived = caller.answer(
        "4",
        "thread.revive",
        serde_json::json!({ "thread": thread, "ready": true }),
    );
    assert!(
        revived["result"]["thread"]["attention_seq"]
            .as_u64()
            .unwrap()
            > handled,
        "its opening is counted past the handled turn: {revived}"
    );
    assert!(
        revived["result"]["thread"].get("completion_seq").is_none(),
        "{revived}"
    );
    let (second, _provider) = turn(&mut caller, "5", 2);
    let info = &second["result"]["thread"];
    assert!(
        info["completion_seq"].as_u64().unwrap() > handled,
        "{second}"
    );
    assert_eq!(info["boot"], boot, "{second}");
}

/// Herdr's `workspace focus`: every window lands on the Project's first
/// open Thread.
#[test]
fn a_project_is_focused_by_id() {
    let harness = start("api-project-focus");
    let mut window = attach(&harness.address);
    let mut caller = call(&harness);
    // Side by side: a folder inside a Project's root is that Project's.
    let busy = harness.dir.join("busy");
    std::fs::create_dir_all(&busy).unwrap();
    let started = caller.answer("1", "thread.start", serde_json::json!({ "cwd": busy }));
    let info = &started["result"]["thread"];
    let thread = ThreadId::new(info["thread"].as_u64().unwrap());
    let focused = caller.answer(
        "2",
        "project.focus",
        serde_json::json!({ "project": info["project"] }),
    );
    assert_eq!(
        focused["result"]["project"]["id"], info["project"],
        "{focused}"
    );
    assert_eq!(focused["result"]["thread"], info["thread"], "{focused}");
    assert_eq!(
        told(&mut window, |message| matches!(
            message,
            ServerMessage::Focus { .. }
        )),
        ServerMessage::Focus {
            thread,
            fork_of: None
        }
    );
    let missing = caller.answer(
        "3",
        "project.focus",
        serde_json::json!({ "project": "999" }),
    );
    assert_eq!(missing["error"]["code"], "project_not_found", "{missing}");

    // A Project with no open Thread has nothing to land on: nothing moves.
    let empty = harness.dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let opened = caller.answer("4", "project.open", serde_json::json!({ "cwd": empty }));
    let unfocused = caller.answer(
        "5",
        "project.focus",
        serde_json::json!({ "project": opened["result"]["project"]["id"] }),
    );
    assert!(unfocused["result"]["project"].is_object(), "{unfocused}");
    assert!(unfocused["result"].get("thread").is_none(), "{unfocused}");
}

/// Herdr's Spaces are Ferrite's Projects: opened by directory (once),
/// labelled, renamed, started in, and closed, which parks their Threads.
#[test]
fn projects_are_opened_renamed_and_closed() {
    let harness = start("api-projects");
    let mut caller = call(&harness);
    let home = harness.dir.join("demo");
    std::fs::create_dir_all(&home).unwrap();

    let opened = caller.answer(
        "1",
        "project.open",
        serde_json::json!({ "cwd": home, "label": "demo" }),
    );
    let project = opened["result"]["project"].clone();
    assert_eq!(project["label"], "demo", "{opened}");
    assert_eq!(project["thread_count"], 0, "{opened}");
    assert!(project["worktree"].is_null(), "{opened}");
    let id = project["id"].as_str().unwrap().to_string();
    let again = caller.answer(
        "2",
        "project.open",
        serde_json::json!({ "cwd": home, "label": "other" }),
    );
    assert_eq!(again["result"]["project"]["id"], id.as_str(), "{again}");
    assert_eq!(again["result"]["project"]["label"], "demo", "{again}");

    let renamed = caller.answer(
        "3",
        "project.rename",
        serde_json::json!({ "project": id, "label": "billing" }),
    );
    assert_eq!(
        renamed["result"]["project"]["label"], "billing",
        "{renamed}"
    );

    let started = caller.answer(
        "4",
        "thread.start",
        serde_json::json!({ "cwd": home, "project": id }),
    );
    let thread = started["result"]["thread"]["thread"].clone();
    assert_eq!(
        started["result"]["thread"]["project"],
        id.as_str(),
        "{started}"
    );
    // As Herdr's tab starts in its cwd, a Thread started in a directory
    // inside the Project works there, in that Project.
    let inside = home.join("crates").join("api");
    std::fs::create_dir_all(&inside).unwrap();
    let nested = caller.answer(
        "4b",
        "thread.start",
        serde_json::json!({ "cwd": inside, "project": id }),
    );
    assert_eq!(
        nested["result"]["thread"]["project"],
        id.as_str(),
        "{nested}"
    );
    assert_eq!(
        nested["result"]["thread"]["cwd"],
        dunce::canonicalize(&inside).unwrap().display().to_string(),
        "{nested}"
    );
    let elsewhere = caller.answer(
        "5",
        "thread.start",
        serde_json::json!({ "cwd": harness.dir, "project": id }),
    );
    assert_eq!(elsewhere["error"]["code"], "invalid_request", "{elsewhere}");
    let got = caller.answer("6", "project.get", serde_json::json!({ "project": id }));
    assert_eq!(got["result"]["project"]["thread_count"], 2, "{got}");

    let closed = caller.answer("10", "project.close", serde_json::json!({ "project": id }));
    assert_eq!(
        closed["result"]["parked"],
        serde_json::json!([thread, nested["result"]["thread"]["thread"]]),
        "{closed}"
    );
    assert_eq!(closed["result"]["project"]["thread_count"], 0, "{closed}");
    let parked = caller.answer("11", "thread.get", serde_json::json!({ "thread": thread }));
    assert_eq!(parked["error"]["code"], "thread_parked", "{parked}");
    let missing = caller.answer("12", "project.get", serde_json::json!({ "project": "999" }));
    assert_eq!(missing["error"]["code"], "project_not_found", "{missing}");
}

/// A repository with one commit on `main`, under `dir`.
fn repo_in(dir: &Path) -> PathBuf {
    use ferrite_engine::workspace::git_for_tests as git;
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("file.txt"), "base\n").unwrap();
    git(&repo, &["add", "file.txt"]);
    git(
        &repo,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "commit",
            "-qm",
            "base",
        ],
    );
    repo
}

/// A Thread opened again while its worktree is being removed opens once
/// that is over, in the repository's main checkout.
#[test]
fn a_thread_opened_while_its_worktree_goes_opens_on_main() {
    let harness = start("reopened-while-removed");
    let repo = repo_in(&harness.dir);
    let mut window = attach(&harness.address);
    let mut caller = call(&harness);
    let start = serde_json::json!({ "cwd": repo, "worktree": true, "branch": "going" });
    let started = caller.answer("1", "thread.start", start);
    let info = &started["result"]["thread"];
    let thread: ThreadId = serde_json::from_value(info["thread"].clone()).unwrap();
    let tree = PathBuf::from(info["worktree"].as_str().expect("a worktree"));
    window.until(|window| window.mirrors.view(thread).is_some());

    caller.ask("2", "worktree.remove", serde_json::json!({ "path": tree }));
    window.until(|window| window.mirrors.view(thread).is_none());
    window.command(7, Op::Revive { thread });
    let removed = caller.next();
    assert_eq!(removed["result"]["parked"], serde_json::json!([thread]), "{removed}");
    window.until(|window| window.mirrors.view(thread).is_some());
    let open = caller.answer("3", "thread.get", serde_json::json!({ "thread": thread }));
    assert!(open["result"]["thread"]["worktree"].is_null(), "{open}");
    assert!(!tree.exists());
}

/// A new Thread asked for in a worktree that is being removed waits for that
/// to be over, and does not start in a directory that is gone.
#[test]
fn no_thread_starts_in_a_worktree_that_is_being_removed() {
    let harness = start("started-while-removed");
    let repo = repo_in(&harness.dir);
    let mut caller = call(&harness);
    let create = serde_json::json!({ "cwd": repo, "branch": "going", "base": "main" });
    let created = caller.answer("1", "worktree.create", create);
    let tree = PathBuf::from(created["result"]["worktree"]["path"].as_str().unwrap());

    caller.ask("2", "worktree.remove", serde_json::json!({ "path": tree }));
    caller.ask("3", "thread.start", serde_json::json!({ "cwd": tree }));
    let answers = [caller.next(), caller.next()];
    for answer in &answers {
        assert_eq!(answer.get("error").is_some(), answer["id"] == "3", "{answers:?}");
    }
    assert!(!tree.exists());
    assert!(harness.sessions.try_recv().is_err(), "no agent started");
}

/// A Thread from before the registry, bound to an unregistered worktree,
/// takes its clean tree with it, once no other Thread works there. The pump
/// runs none of the git.
#[test]
fn deleting_a_legacy_worktree_thread_removes_its_tree() {
    use ferrite_engine::workspace::git_for_tests as git;
    let dir = scratch("delete-legacy-worktree");
    let repo = repo_in(&dir);
    let tree = dir.join("legacy-tree");
    git(&repo, &["worktree", "add", "-q", "-b", "legacy", tree.to_str().unwrap()]);
    let (thread, fork) = {
        let store = Store::open(dir.join("threads")).unwrap();
        let binding = ferrite_core::checkout::WorkspaceBinding::Worktree { repo: repo.clone(), path: tree.clone() };
        let (thread, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        let fork = store.fork(store.log_at(thread, &mut writer), None, None).unwrap();
        (thread, fork)
    };
    let harness = serve_in(dir.clone(), None);
    let mut window = attach(&harness.address);
    let mut delete = |id, thread| window.command(id, Op::Delete { thread });
    let deleted = |reply: ServerMessage| matches!(reply, ServerMessage::Reply { error: None, .. });

    assert!(deleted(delete(1, fork)));
    assert!(tree.exists(), "the Thread it was forked from works there");
    std::fs::write(tree.join("notes.txt"), "mine\n").unwrap();
    assert!(!deleted(delete(2, thread)), "it holds uncommitted work");
    assert!(dir.join("threads").join(thread.to_string()).exists(), "nothing went");
    std::fs::remove_file(tree.join("notes.txt")).unwrap();
    assert!(deleted(delete(3, thread)));
    assert!(!tree.exists(), "the clean tree is removed");
    assert!(!dir.join("threads").join(thread.to_string()).exists());
    assert!(!git(&repo, &["branch", "--list", "legacy"]).trim().is_empty(), "its branch stays");
}

/// Herdr's worktree rules: a Thread starts in a new worktree on the branch
/// it names, or opens one that stands; its worktree is removed only when
/// clean, never forced, and its branch stays.
#[test]
fn a_worktree_is_removed_only_when_clean_and_its_branch_stays() {
    use ferrite_engine::workspace::git_for_tests as git;
    let harness = start("api-worktree");
    let repo = repo_in(&harness.dir);
    let mut caller = call(&harness);
    let started = caller.answer(
        "1",
        "thread.start",
        serde_json::json!({
            "cwd": repo,
            "worktree": true,
            "branch": "hp/demo/t-0001",
            "base": "main",
        }),
    );
    let info = &started["result"]["thread"];
    let thread = info["thread"].clone();
    let tree = PathBuf::from(info["worktree"].as_str().expect("a worktree"));
    assert_eq!(info["cwd"], info["worktree"], "{started}");
    assert_eq!(info["branch"], "hp/demo/t-0001", "{started}");
    assert!(tree.join("file.txt").exists(), "{started}");
    let projects = caller.answer("2", "project.list", serde_json::json!({}));
    assert_eq!(
        projects["result"]["projects"][0]["worktree"]["is_linked_worktree"], false,
        "{projects}"
    );

    std::fs::write(tree.join("notes.txt"), "mine\n").unwrap();
    let dirty = caller.answer("3", "worktree.remove", serde_json::json!({ "path": tree }));
    assert_eq!(
        dirty["error"]["code"], "dirty_worktree_requires_force",
        "{dirty}"
    );
    assert!(tree.exists());
    let still = caller.answer("4", "thread.get", serde_json::json!({ "thread": thread }));
    assert!(
        still.get("result").is_some(),
        "a refusal leaves the Thread open: {still}"
    );

    std::fs::remove_file(tree.join("notes.txt")).unwrap();
    let removed = caller.answer("5", "worktree.remove", serde_json::json!({ "path": tree }));
    assert_eq!(
        removed["result"]["parked"],
        serde_json::json!([thread]),
        "{removed}"
    );
    assert!(!tree.exists());
    assert!(!git(&repo, &["branch", "--list", "hp/demo/t-0001"])
        .trim()
        .is_empty());
    let parked = caller.answer("6", "thread.get", serde_json::json!({ "thread": thread }));
    assert_eq!(parked["error"]["code"], "thread_parked", "{parked}");
    let again = caller.answer("6", "worktree.remove", serde_json::json!({ "path": tree }));
    assert_eq!(again["error"]["code"], "worktree_not_found", "{again}");
    let main = caller.answer("6", "worktree.remove", serde_json::json!({ "path": repo }));
    assert_eq!(main["error"]["code"], "worktree_not_found", "{main}");

    let standing = harness.dir.join("standing");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "standing",
            standing.to_str().unwrap(),
        ],
    );
    let opened = caller.answer(
        "7",
        "thread.start",
        serde_json::json!({ "cwd": standing, "worktree": true }),
    );
    assert_eq!(
        opened["result"]["thread"]["worktree"],
        serde_json::json!(standing),
        "{opened}"
    );

    // Herdr's `worktree create`, then the agent started in it: the Thread
    // opens the worktree that stands.
    let created = caller.answer(
        "8",
        "worktree.create",
        serde_json::json!({ "cwd": repo, "branch": "hp/demo/t-0002", "base": "main" }),
    );
    let made = PathBuf::from(created["result"]["worktree"]["path"].as_str().unwrap());
    assert_eq!(
        created["result"]["worktree"]["branch"], "hp/demo/t-0002",
        "{created}"
    );
    assert!(created["result"]["project"].is_string(), "{created}");
    assert!(made.join("file.txt").exists(), "{created}");
    let taken = caller.answer(
        "9",
        "worktree.create",
        serde_json::json!({ "cwd": repo, "branch": "hp/demo/t-0002" }),
    );
    assert_eq!(
        taken["error"]["code"], "failed",
        "an existing branch is never taken over: {taken}"
    );
    let started = caller.answer("10", "thread.start", serde_json::json!({ "cwd": made }));
    assert_eq!(
        started["result"]["thread"]["worktree"],
        serde_json::json!(made),
        "{started}"
    );
    assert_eq!(
        started["result"]["thread"]["branch"], "hp/demo/t-0002",
        "{started}"
    );
    // Nothing bound to it is lost: the Thread is parked with it.
    let thread = started["result"]["thread"]["thread"].clone();
    let removed = caller.answer("11", "worktree.remove", serde_json::json!({ "path": made }));
    assert_eq!(
        removed["result"]["parked"],
        serde_json::json!([thread]),
        "{removed}"
    );
}

/// The saved machines a coordinator can ask, by name, as Herdr's
/// `machine list` gives them; one turned off is never asked.
#[test]
fn the_saved_machines_are_listed_by_name() {
    let harness = start("api-machines");
    std::fs::write(
        harness.dir.join("settings.json"),
        r#"{"machines":[{"name":"box","target":"me@box"},{"name":"off","target":"me@off","enabled":false}]}"#,
    )
    .unwrap();
    let listed = call(&harness).answer("1", "machine.list", serde_json::json!({}));
    assert_eq!(
        listed["result"]["machines"],
        serde_json::json!([{ "id": "box", "label": "box", "target": "me@box", "expires_at": null }]),
        "{listed}"
    );
    assert_eq!(listed["result"]["server_id"], call(&harness).answer("2", "identity.get", serde_json::json!({}))["result"]["server_id"]);
}

/// What the CLI prints, one write per line.
struct Printed(Sender<String>);

impl io::Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = self.0.send(String::from_utf8_lossy(bytes).into_owned());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn printed() -> (Printed, Receiver<String>) {
    let (tell, told) = mpsc::channel();
    (Printed(tell), told)
}

fn line(text: &str) -> serde_json::Value {
    assert!(text.ends_with('\n'), "{text:?}");
    serde_json::from_str(text).unwrap()
}

fn request(method: &str, params: serde_json::Value) -> ferrite_engine::api::Request {
    serde_json::from_value(serde_json::json!({ "id": "1", "method": method, "params": params }))
        .unwrap()
}

/// One CLI call: its exit status, and what it printed to stdout and stderr.
fn cli(
    socket: &Path,
    method: &str,
    params: serde_json::Value,
) -> (i32, Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let ((mut out, said), (mut err, refused)) = (printed(), printed());
    let status = ferrite_engine::api::cli::call(&request(method, params), socket, &mut out, &mut err);
    drop((out, err));
    let lines = |told: Receiver<String>| told.iter().map(|text| line(&text)).collect();
    (status, lines(said), lines(refused))
}

/// One CLI call from inside `thread` (`FERRITE_THREAD_ID`), as [`cli`].
fn cli_in(
    socket: &Path,
    thread: ThreadId,
    method: &str,
    params: serde_json::Value,
) -> (i32, Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let mut request = request(method, params);
    request.caller = Some(thread);
    let ((mut out, said), (mut err, refused)) = (printed(), printed());
    let status = ferrite_engine::api::cli::call(&request, socket, &mut out, &mut err);
    drop((out, err));
    let lines = |told: Receiver<String>| told.iter().map(|text| line(&text)).collect();
    (status, lines(said), lines(refused))
}

/// One CLI call to a machine through `dial`, as [`cli`].
fn cli_machine(
    dial: &ferrite_core::machine::Dial,
    method: &str,
    params: serde_json::Value,
) -> (i32, Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let ((mut out, said), (mut err, refused)) = (printed(), printed());
    let status =
        ferrite_engine::api::cli::call_machine(&request(method, params), "box", dial, &mut out, &mut err);
    drop((out, err));
    let lines = |told: Receiver<String>| told.iter().map(|text| line(&text)).collect();
    (status, lines(said), lines(refused))
}

/// The CLI over a real socket: an answer on stdout with status 0, a
/// refusal on stderr with status 1, no Server as `server_unavailable`, and
/// a subscription's events as they come.
#[test]
fn the_cli_prints_answers_refusals_and_events() {
    let harness = start("api-cli");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);

    let (status, said, refused) = cli(
        &harness.api,
        "thread.get",
        serde_json::json!({ "thread": thread }),
    );
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    assert_eq!(
        said[0]["result"]["thread"]["thread"],
        serde_json::json!(thread)
    );

    let (status, said, refused) = cli(
        &harness.api,
        "thread.get",
        serde_json::json!({ "thread": 999 }),
    );
    assert_eq!((status, said.len()), (1, 0), "{said:?}");
    assert_eq!(refused[0]["error"]["code"], "unknown_thread");

    let (status, _, refused) = cli(
        &harness.dir.join("nobody.sock"),
        "thread.list",
        serde_json::json!({}),
    );
    assert_eq!(status, 1);
    assert_eq!(refused[0]["error"]["code"], "server_unavailable");

    let (mut out, said) = printed();
    let subscribe = request(
        "events.subscribe",
        serde_json::json!({ "threads": [thread] }),
    );
    let api = harness.api.clone();
    std::thread::spawn(move || ferrite_engine::api::cli::call(&subscribe, &api, &mut out, &mut io::sink()));
    let next = || line(&said.recv_timeout(PATIENCE).unwrap());
    assert_eq!(next()["result"]["threads"][0]["attention"], "idle");
    call(&harness).answer(
        "1",
        "agent.prompt",
        serde_json::json!({ "thread": thread, "text": "go" }),
    );
    assert_eq!(next()["event"]["attention"], "working");
}

/// `--machine`: the same call through a machine's Tunnel (here a socket
/// to this Server's API, where `ssh … ferrited api-bridge` would be),
/// and an ssh that ends without an answer, or before it could be asked,
/// refused as `server_unavailable` in the words of its Failure.
#[test]
fn the_cli_asks_a_machine_through_its_tunnel() {
    let harness = start("api-cli-machine");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let call = |dial: &ferrite_core::machine::Dial| {
        cli_machine(dial, "thread.get", serde_json::json!({ "thread": thread }))
    };

    let api = harness.api.clone();
    let tunnel: ferrite_core::machine::Dial = Box::new(move || {
        let stream = link::connect(&api)?;
        Ok(ferrite_core::machine::Tunnel {
            from: Box::new(link::TryClone::try_clone(&stream)?),
            to: Box::new(stream),
            ended: Box::new(|| None),
        })
    });
    let (status, said, refused) = call(&tunnel);
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    assert_eq!(
        said[0]["result"]["thread"]["thread"],
        serde_json::json!(thread)
    );

    /// An ssh already gone: its stdin is a broken pipe.
    struct Gone;
    impl io::Write for Gone {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let usage = "usage: ferrited server | ferrited bridge".to_string();
    for (failure, says) in [
        (ferrite_core::machine::Failure::SignIn, "sign in"),
        (ferrite_core::machine::Failure::NotInstalled, "`ferrited`"),
        (ferrite_core::machine::Failure::Unreachable(usage), "older"),
    ] {
        for gone in [false, true] {
            let failure = failure.clone();
            let ended: ferrite_core::machine::Dial = Box::new(move || {
                let failure = failure.clone();
                Ok(ferrite_core::machine::Tunnel {
                    from: Box::new(io::empty()),
                    to: if gone {
                        Box::new(Gone)
                    } else {
                        Box::new(io::sink())
                    },
                    ended: Box::new(move || Some(failure)),
                })
            });
            let (status, said, refused) = call(&ended);
            assert_eq!((status, said.len()), (1, 0), "{said:?}");
            assert_eq!(refused[0]["error"]["code"], "server_unavailable");
            let message = refused[0]["error"]["message"].as_str().unwrap();
            assert!(message.contains(says), "{message}");
        }
    }
}

/// `ferrited api-bridge` never starts a Server: with none it says so and
/// fails, which the CLI's ssh hands back as `server_unavailable`.
#[test]
fn the_api_bridge_with_no_server_fails_without_starting_one() {
    let store = std::env::temp_dir().join(format!("ferrite-api-bridge-{}", std::process::id()));
    std::fs::create_dir_all(&store).unwrap();
    assert_eq!(super::bridge::api(&store), 1);
    assert!(
        std::fs::read_dir(&store).unwrap().next().is_none(),
        "no Server was started in the Store"
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A repository with one commit, under `dir`: a Project Threads can make
/// worktrees of.
fn repository(dir: &Path) -> PathBuf {
    let repo = dir.join("app");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| ferrite_engine::workspace::git_for_tests(&repo, args);
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "app\n").unwrap();
    git(&["add", "README.md"]);
    git(&[
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "user.name=test",
        "commit",
        "-qm",
        "base",
    ]);
    repo
}

/// A window reads every open Thread it does not watch from its digest
/// (ADR 0032): what the agent does, the Decision it waits on, its Wall
/// card. Nothing of its history or stream crosses; a window attaching
/// later reads the same digest from its snapshot; a closed Thread's goes.
#[test]
fn a_window_that_watches_nothing_reads_each_thread_from_its_digest() {
    let harness = start("digests");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    provider.send(text("Reading the spike notes\n\n")).unwrap();
    provider.send(decision()).unwrap();

    window.until(|window| {
        window
            .digest(thread)
            .is_some_and(|digest| !digest.pending.is_empty())
    });

    let digest = window.digest(thread).unwrap();
    assert_eq!(digest.wall.context, "Write \u{b7} ferrite-perm.txt");
    assert!(!format!("{digest:?}").contains("spike notes"), "none of its words");
    assert_eq!(window.openings, 0, "no history crossed");
    assert!(window.said(thread).is_empty(), "no input crossed");
    let late = attach(&harness.address);
    assert_eq!(late.digest(thread), Some(digest));

    window.command(2, Op::Park { thread });
    window.until(|window| window.digest(thread).is_none());
}

/// A Thread at work that no window watches costs the link its digest
/// alone, and the digest carries none of its transcript (F-A2): a long
/// answer streamed through it leaves the digest as small as a short one,
/// only what its rows and the bell read.
#[test]
fn an_unwatched_thread_at_work_sends_none_of_its_transcript() {
    let harness = start("unwatched-cost");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    let paragraph = "streamed words ".repeat(64);
    for _ in 0..32 {
        provider.send(text(&format!("{paragraph}

"))).unwrap();
    }
    window.until(|window| {
        window
            .digest(thread)
            .is_some_and(|digest| digest.working && digest.at_work)
    });
    turn_ends(&provider);
    window.until(|window| window.digest(thread).is_some_and(|digest| !digest.at_work));

    let digest = window.digest(thread).unwrap();
    assert!(
        !format!("{digest:?}").contains("streamed words"),
        "the digest holds no transcript: {digest:?}"
    );
    let bytes = serde_json::to_vec(&ServerMessage::Digest { thread, digest }).unwrap().len();
    assert!(bytes < 512, "a digest of {bytes} bytes");
    assert_eq!(window.openings, 0, "no history crossed");
    assert!(window.said(thread).is_empty(), "no input crossed");
}

/// A window that does not watch a Thread is not sent what its Session
/// offers a Composer (F-A2): its `/` commands and models are tens of KB,
/// and the state that holds them moves with every turn. Watching brings
/// them, and a window attaching later is sent none until it watches.
#[test]
fn a_sessions_catalog_goes_only_to_the_windows_watching() {
    let harness = start("catalog-cost");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    for event in announcements() {
        provider.send(event).unwrap();
    }
    window.until(|window| {
        window
            .mirrors
            .view(thread)
            .is_some_and(|view| view.permission_mode() == Some("plan"))
    });
    let view = window.mirrors.view(thread).unwrap();
    assert!(view.commands().is_empty(), "{:?}", view.commands());
    assert!(view.models().is_empty(), "{:?}", view.models());

    let later = attach(&harness.address);
    let view = later.mirrors.view(thread).unwrap();
    assert!(view.commands().is_empty(), "nor in a snapshot");
    assert!(view.models().is_empty(), "nor in a snapshot");

    window.watch(thread);
    window.until(|window| {
        window.mirrors.view(thread).is_some_and(|view| {
            view.commands().first().is_some_and(|command| command.name == "review")
                && view.models().first().is_some_and(|model| model.value == "opus")
        })
    });
}

/// A Thread's digest goes out as it changes, and the words a turn streams
/// do not change it (F-A2): what does change mid-turn, a test run's
/// count, goes at most four times a second, and a Decision at once.
#[test]
fn a_digest_refolds_four_times_a_second_and_a_decision_at_once() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, clock) = at_rest("digest-pace", spawner, &providers);
    let holds = |engine: &Engine, said: &str| {
        engine
            .thread(thread)
            .unwrap()
            .transcript()
            .blocks()
            .iter()
            .any(|block| format!("{:?}", block.body).contains(said))
    };
    let digests = |engine: &mut Engine| -> Vec<ferrite_core::digest::Digest> {
        engine
            .take_messages()
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::Digest { thread: of, digest } if of == thread => Some(digest),
                _ => None,
            })
            .collect()
    };
    let failing = |digest: &ferrite_core::digest::Digest| digest.wall.failing_count;
    let ran = |engine: &mut Engine, run: usize| {
        let id = format!("run-{run}");
        agent
            .send(SessionEvent::ToolStarted {
                id: id.clone(),
                name: "Bash".into(),
                input: serde_json::json!({ "command": "cargo test" }),
            })
            .unwrap();
        let output = format!("test result: FAILED. 10 passed; {run} failed");
        agent
            .send(SessionEvent::ToolCompleted {
                id,
                output: output.clone(),
                is_error: true,
                result: ferrite_core::ToolResult::Opaque,
            })
            .unwrap();
        pump_engine_until(engine, "the run never landed", |engine| holds(engine, &output));
    };
    agent.send(text("Reading the notes")).unwrap();
    pump_engine_until(&mut engine, "the text never landed", |engine| {
        holds(engine, "Reading the notes")
    });
    clock.advance(Duration::from_millis(250));
    engine.pump();
    assert!(
        digests(&mut engine).iter().all(|digest| !format!("{digest:?}").contains("Reading")),
        "the stream's words are in no digest"
    );

    ran(&mut engine, 1);
    clock.advance(Duration::from_millis(250));
    engine.pump();
    assert_eq!(digests(&mut engine).last().and_then(failing), Some(1));

    clock.advance(Duration::from_millis(250));
    ran(&mut engine, 2);
    assert_eq!(
        digests(&mut engine).last().and_then(failing),
        Some(2),
        "a quarter second since the last: at once"
    );
    ran(&mut engine, 3);
    clock.advance(Duration::from_millis(249));
    engine.pump();
    assert_eq!(digests(&mut engine), Vec::new(), "not yet a quarter second");
    clock.advance(Duration::from_millis(1));
    engine.pump();
    assert_eq!(digests(&mut engine).last().and_then(failing), Some(3));

    agent.send(decision()).unwrap();
    pump_engine_until(&mut engine, "the Decision never landed", |engine| {
        engine.thread(thread).unwrap().pending().is_some()
    });
    assert_eq!(
        digests(&mut engine)
            .last()
            .map(|digest| digest.pending.len()),
        Some(1),
        "at once"
    );
}

/// A digest says when its Server last wrote the Thread's log: what a
/// window reads for a working Thread's order and its last use, which it
/// once read off the log itself (ADR 0049). A rename is not the Thread's
/// own work, and hides none that follows it.
#[test]
fn a_digest_says_when_its_log_was_last_written() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, _clock) = at_rest("digest-written", spawner, &providers);
    engine.rename_thread(thread, "Release notes").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let began = std::time::SystemTime::now();
    agent.send(text("All done")).unwrap();
    agent
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    pump_engine_until(&mut engine, "the turn never ended", |engine| {
        engine.thread(thread).unwrap().transcript().turn_completed()
    });
    engine.pump();

    let written = engine
        .take_messages()
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::Digest { thread: of, digest } if of == thread => digest.written_ms,
            _ => None,
        })
        .last();
    let ms = |at: std::time::SystemTime| {
        at.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
    };
    let written = written.expect("the digest says it");
    assert!(
        (ms(began)..=ms(std::time::SystemTime::now())).contains(&written),
        "the turn's end is written, then folded"
    );
}

/// A Thread an earlier Server wrote says when, before this one writes to it.
#[test]
fn a_digest_says_when_an_earlier_server_last_wrote_its_log() {
    let (store, threads) = left_open("digest-earlier", 1);
    // The earlier Server's last marks are in, so nothing dates it again.
    Store::open(&store).unwrap().settle_all();
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(store.join(threads[0].to_string()).join("log.jsonl"))
        .unwrap()
        .set_modified(hour_ago)
        .unwrap();

    let (spawner, _agents) = spawn();
    let mut engine = engine(&store, spawner);
    revive_launch(&mut engine, threads);

    let digests = engine.snapshot().digests.unwrap_or_default();
    let ms = hour_ago.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    assert_eq!(digests[0].digest.written_ms, Some(ms));
}

/// A window mirrors the settled Threads it draws at Transcript level (ADR
/// 0032). One off screen reads from its digest and holds none of its
/// transcript; drawn, its history arrives; five minutes off screen, the
/// window lets it go again.
#[test]
fn a_window_mirrors_only_the_threads_it_draws() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let harness = start("mirrors-drawn");
    let mut other = attach(&harness.address);
    let (thread, provider) = open(&mut other, &harness);
    let mut window = cockpit(&harness);
    let key = here(&window, thread);
    let _ = window.send(key, "go".into());
    told_prompts(&harness, 1);
    provider.send(text("on it\n\n")).unwrap();
    turn_ends(&provider);

    pump_until(&mut window, |window| digest_says(window, key, "on it"));
    pump_until(&mut window, |window| {
        window
            .thread(key)
            .is_some_and(|open| !open.digest().at_work)
    });
    // Held while it worked, and as long after as the Server holds it.
    clock.advance(HELD_AT_REST);
    window.pump();
    assert!(!shows(&window, key, "on it"), "no transcript off screen");

    window.draws_transcripts([key]);
    pump_until(&mut window, |window| shows(window, key, "on it"));
    clock.advance(Duration::from_secs(31 * 60));
    window.pump();
    assert!(
        shows(&window, key, "on it"),
        "still drawn, however long nothing redraws"
    );

    window.draws_transcripts([]);
    clock.advance(Duration::from_secs(5 * 60 - 1));
    window.pump();
    assert!(shows(&window, key, "on it"), "kept a while off screen");
    clock.advance(Duration::from_secs(1));
    window.pump();
    assert!(!shows(&window, key, "on it"), "let go");
}

/// A Thread at work stays streamed whole however long it is off screen:
/// the operator comes back to it as it is, never to a reload. Five minutes
/// after it settles the window lets it go.
#[test]
fn a_thread_at_work_stays_mirrored_off_screen() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let harness = start("mirrors-working");
    let mut other = attach(&harness.address);
    let (thread, provider) = open(&mut other, &harness);
    let mut window = cockpit(&harness);
    let key = here(&window, thread);
    window.draws_transcripts([key]);
    let _ = window.send(key, "go".into());
    told_prompts(&harness, 1);
    provider.send(text("on it\n\n")).unwrap();
    pump_until(&mut window, |window| shows(window, key, "on it"));
    pump_until(&mut window, |window| {
        window
            .thread(key)
            .is_some_and(|open| open.digest().working)
    });

    window.draws_transcripts([]);
    clock.advance(Duration::from_secs(20 * 60));
    window.pump();
    assert!(shows(&window, key, "on it"), "kept while it works");

    turn_ends(&provider);
    pump_until(&mut window, |window| {
        window
            .thread(key)
            .is_some_and(|open| !open.digest().at_work)
    });
    clock.advance(Duration::from_secs(5 * 60 - 1));
    window.pump();
    assert!(
        shows(&window, key, "on it"),
        "kept a while after it settles"
    );
    clock.advance(Duration::from_secs(1));
    window.pump();
    assert!(!shows(&window, key, "on it"), "let go");
}

/// A Thread watched mid-turn reads as it is: working, as its digest said
/// before its history arrived, never idle until its next event.
#[test]
fn a_thread_watched_mid_turn_reads_working() {
    let harness = start("watched-mid-turn");
    let mut other = attach(&harness.address);
    let (thread, provider) = open(&mut other, &harness);
    provider
        .send(SessionEvent::RunState {
            state: ferrite_core::RunState::Running,
        })
        .unwrap();
    provider.send(text("thinking\n\n")).unwrap();
    other.until(|other| other.digest(thread).is_some_and(|digest| digest.working));

    // Attached mid-turn: what it reads of the turn comes in the history.
    let mut window = cockpit(&harness);
    let key = here(&window, thread);
    pump_until(&mut window, |window| shows(window, key, "thinking"));
    let status = window.thread(key).map(|open| open.turn().status);
    assert_eq!(status, Some(ferrite_core::transcript::Status::Streaming));
}

/// A Thread at work is streamed whole whether or not this window has
/// drawn it: the operator opens it to find it as it is, never loading.
/// Five minutes after it settles the window lets it go.
#[test]
fn a_thread_at_work_is_mirrored_though_never_drawn() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let harness = start("working-unseen");
    let mut window = cockpit(&harness);
    window.draws_transcripts([]);
    let mut other = attach(&harness.address);
    let (thread, provider) = open(&mut other, &harness);
    let key = here(&window, thread);
    other.command(
        2,
        Op::Send {
            thread,
            text: "go".into(),
            prompt_id: None,
        },
    );
    provider.send(text("on it\n\n")).unwrap();
    pump_until(&mut window, |window| {
        window
            .thread(key)
            .is_some_and(|open| open.digest().working)
    });

    clock.advance(Duration::from_secs(20 * 60));
    window.pump();
    pump_until(&mut window, |window| shows(window, key, "on it"));

    turn_ends(&provider);
    pump_until(&mut window, |window| {
        window
            .thread(key)
            .is_some_and(|open| !open.digest().at_work)
    });
    clock.advance(Duration::from_secs(5 * 60 - 1));
    window.pump();
    assert!(
        shows(&window, key, "on it"),
        "kept a while after it settles"
    );
    clock.advance(Duration::from_secs(1));
    window.pump();
    assert!(!shows(&window, key, "on it"), "let go");
}

/// A small Thread's history never waits on a big one's: watched together,
/// the small one is drawn first though the big one was asked for first.
#[test]
fn a_small_history_never_waits_on_a_big_one() {
    let harness = start("histories-together");
    let mut other = attach(&harness.address);
    let (big, big_provider) = open(&mut other, &harness);
    let (small, small_provider) = open(&mut other, &harness);
    let long = "x".repeat(400 * 1024);
    for _ in 0..16 {
        big_provider.send(text(&format!("{long}\n\n"))).unwrap();
        turn_ends(&big_provider);
    }
    small_provider.send(text("small\n\n")).unwrap();
    turn_ends(&small_provider);
    other.until(|other| {
        [big, small].iter().all(|thread| {
            other
                .digest(*thread)
                .is_some_and(|digest| !digest.at_work && digest.outcome.is_some())
        })
    });

    let mut window = attach(&harness.address);
    window.watch(big);
    window.watch(small);
    let mut ended = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while ended.len() < 2 {
        assert!(Instant::now() < deadline, "timed out: {ended:?}");
        if let Ok(ServerMessage::Opening { thread, .. }) =
            window.client.messages.recv_timeout(Duration::from_secs(1))
        {
            ended.push(thread);
        }
    }
    assert_eq!(ended, vec![small, big]);
}

/// A window drawing a Thread it let go shows its transcript whole or not
/// at all: a long history crossing the link in pieces never draws its
/// oldest part on the way to the latest.
#[test]
fn a_thread_drawn_again_arrives_whole() {
    let harness = start("arrives-whole");
    let mut other = attach(&harness.address);
    let (thread, provider) = open(&mut other, &harness);
    other.command(
        2,
        Op::Send {
            thread,
            text: "go".into(),
            prompt_id: None,
        },
    );
    let long = "x".repeat(400 * 1024);
    // Turns of their own, so the log holds them as inputs of their own.
    provider.send(text(&format!("oldest {long}\n\n"))).unwrap();
    for _ in 0..12 {
        turn_ends(&provider);
        provider.send(text(&format!("{long}\n\n"))).unwrap();
    }
    turn_ends(&provider);
    provider.send(text("latest\n\n")).unwrap();
    // The digest holds none of those words: its test run says the last
    // turn has landed.
    provider
        .send(SessionEvent::ToolStarted {
            id: "run".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo test" }),
        })
        .unwrap();
    provider
        .send(SessionEvent::ToolCompleted {
            id: "run".into(),
            output: "test result: FAILED. 10 passed; 3 failed".into(),
            is_error: true,
            result: ferrite_core::ToolResult::Opaque,
        })
        .unwrap();
    turn_ends(&provider);
    other.until(|other| {
        other
            .digest(thread)
            .is_some_and(|digest| !digest.at_work && digest.wall.failing_count == Some(3))
    });
    // A window that comes to it settled holds none of it until it draws it.
    let mut window = cockpit(&harness);
    let key = here(&window, thread);
    pump_until(&mut window, |window| {
        window
            .thread(key)
            .is_some_and(|open| open.digest().wall.failing_count == Some(3))
    });
    assert!(!shows(&window, key, "latest"));

    // Drawn every frame as fast as the window can, as the app draws while
    // the pieces cross.
    window.draws_transcripts([key]);
    let deadline = Instant::now() + PATIENCE;
    while !shows(&window, key, "latest") {
        assert!(Instant::now() < deadline, "timed out");
        window.pump();
        assert!(
            !shows(&window, key, "oldest") || shows(&window, key, "latest"),
            "drew part of its history"
        );
    }
}

/// A window that says what it draws before its first frame streams no
/// Thread it does not draw: attaching to a Server with Threads open reads
/// their digests, and none of their histories (ADR 0032).
#[test]
fn a_window_attaching_streams_no_thread_it_does_not_draw() {
    let harness = start("attach-draws-nothing");
    let mut other = attach(&harness.address);
    let (thread, provider) = open(&mut other, &harness);
    provider.send(text("before the window\n\n")).unwrap();
    turn_ends(&provider);
    other.until(|other| {
        other
            .digest(thread)
            .is_some_and(|digest| answered(&digest, "before the window"))
    });

    let mut window = cockpit(&harness);
    let key = here(&window, thread);
    pump_until(&mut window, |window| {
        digest_says(window, key, "before the window")
    });
    for _ in 0..20 {
        window.pump();
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(!shows(&window, key, "before the window"));
}

/// A window showing a Subagent reads its card in the digest at once, though
/// nothing streams: the shown Subject is a moment of its own.
#[test]
fn showing_a_subagent_refolds_the_digest_at_once() {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, ExecutionEvent, Subject};
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, _clock) = at_rest("digest-shown", spawner, &providers);
    let key = AgentKey::new(Provider::Claude, "claude-1", "child");
    let mut info = AgentInfo::new(key.clone());
    info.parent = Some(Subject::Main);
    agent
        .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
        .unwrap();
    agent
        .send(SessionEvent::Activity(ActivityEvent::Content {
            key: key.clone(),
            id: None,
            event: ExecutionEvent::TextDelta {
                text: "Reading the spike notes".into(),
            },
        }))
        .unwrap();
    pump_engine_until(&mut engine, "the Subagent never spoke", |engine| {
        engine
            .thread(thread)
            .unwrap()
            .activity()
            .children()
            .iter()
            .any(|child| !child.transcript().blocks().is_empty())
    });
    engine.take_messages();

    let subject = Subject::Subagent(key);
    engine.set_visible_subject(thread, subject.clone());
    engine.pump();

    let shown = engine
        .take_messages()
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::Digest { thread: of, digest } if of == thread => digest.shown,
            _ => None,
        })
        .last();
    assert_eq!(
        shown.map(|shown| shown.subject),
        Some(ferrite_core::protocol::WireSubject::from(&subject))
    );
}

/// A Thread whose agent has ended and that no window watches holds only its
/// digest (ADR 0032). Watched, read or sent to, it reads exactly as it did,
/// on the same generation, and the next prompt resumes its conversation.
#[test]
fn a_thread_nobody_uses_holds_only_its_digest_until_used() {
    let (spawner, started, providers) = recorded();
    let (mut engine, thread, agent, clock) = at_rest("held", spawner, &providers);
    agent.send(text("All done here.\n\n")).unwrap();
    agent
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    pump_engine_until(&mut engine, "the turn never ended", |engine| {
        engine.thread(thread).unwrap().transcript().turn_completed()
    });
    let said = |engine: &Engine| -> Vec<String> {
        engine
            .thread(thread)
            .unwrap()
            .transcript()
            .blocks()
            .iter()
            .map(|block| format!("{:?}", block.body))
            .collect()
    };
    let before = said(&engine);
    let generation = engine.thread(thread).unwrap().generation();
    engine.set_watched(BTreeSet::new());
    let let_go = |engine: &mut Engine| {
        clock.advance(HELD_AT_REST);
        engine.pump();
        engine.take_messages();
    };

    let_go(&mut engine);
    assert!(said(&engine).is_empty(), "nothing held but the digest");
    let digest = engine.snapshot().digests.unwrap().remove(0).digest;
    assert_eq!(digest.finish.answer.as_deref(), Some("All done here."));

    engine.set_watched([thread].into());
    assert_eq!(said(&engine), before, "watched, it reads as it did");
    assert_eq!(engine.thread(thread).unwrap().generation(), generation);

    engine.set_watched(BTreeSet::new());
    let_go(&mut engine);
    assert!(said(&engine).is_empty());
    started.lock().unwrap().clear();
    engine
        .execute_saved(&Op::Send {
            thread,
            text: "and the docs".into(),
            prompt_id: None,
        })
        .unwrap();
    engine.pump();
    let mut expected = before.clone();
    expected.push(format!("{:?}", Body::Prompt("and the docs".into())));
    assert_eq!(said(&engine), expected);
    assert_eq!(engine.thread(thread).unwrap().generation(), generation);
    assert_eq!(
        *started.lock().unwrap(),
        vec![Start {
            resume: Some("claude-1".into()),
            ..Start::bare(Provider::Claude)
        }]
    );
}

/// A Thread whose agent exited and that no window watches is let go to its
/// digest; the API's read and a window's watch read it back whole, what
/// its last agent announced included.
#[test]
fn a_thread_let_go_reads_back_whole_for_the_api_and_a_watch() {
    let harness = start("let-go");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    for event in announcements() {
        provider.send(event).unwrap();
    }
    provider.send(text("Kept on disk\n\n")).unwrap();
    turn_ends(&provider);
    exit(provider);
    window.until(|window| {
        window
            .digest(thread)
            .is_some_and(|digest| digest.status == ferrite_core::protocol::WireStatus::Closed)
    });
    std::thread::sleep(Duration::from_millis(100));

    let mut caller = call(&harness);
    let read = caller.answer("1", "agent.read", serde_json::json!({ "thread": thread }));
    assert!(
        read["result"]["text"]
            .as_str()
            .unwrap()
            .contains("Kept on disk"),
        "{read}"
    );
    window.watch(thread);
    window.until(|window| window.said(thread).iter().any(|said| said.contains("Kept on disk")));
    let mirror = window.mirrors.view(thread).unwrap();
    assert_eq!(
        mirror.transcript().mcp_servers()[..],
        [ferrite_core::McpServer {
            name: "linear".into(),
            status: ferrite_core::McpStatus::NeedsAuth,
            error: None,
        }],
        "the watch carries what the last agent announced"
    );
}

/// A Thread let go to its digest, as
/// `a_thread_nobody_uses_holds_only_its_digest_until_used` leaves one:
/// the Engine, the Thread, what its transcript reads and the clock.
fn let_go(
    name: &str,
) -> (
    Engine,
    ThreadId,
    Vec<String>,
    ferrite_core::clock::ThreadFixture,
    Receiver<doorbell::Sender<SessionEvent>>,
) {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, clock) = at_rest(name, spawner, &providers);
    agent.send(text("All done here.\n\n")).unwrap();
    agent
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    pump_engine_until(&mut engine, "the turn never ended", |engine| {
        engine.thread(thread).unwrap().transcript().turn_completed()
    });
    let before = said_in(&engine, thread);
    engine.set_watched(BTreeSet::new());
    clock.advance(HELD_AT_REST);
    engine.pump();
    engine.take_messages();
    assert!(said_in(&engine, thread).is_empty(), "let go");
    (engine, thread, before, clock, providers)
}

fn said_in(engine: &Engine, thread: ThreadId) -> Vec<String> {
    engine
        .thread(thread)
        .unwrap()
        .transcript()
        .blocks()
        .iter()
        .map(|block| format!("{:?}", block.body))
        .collect()
}

/// What a window says of a Thread on every tick (its worktree listing, the
/// Subject it shows) never reads a let-go Thread's log back: only an act
/// that reads its transcript does (ADR 0032).
#[test]
fn a_windows_routine_acts_leave_a_let_go_thread_let_go() {
    let (mut engine, thread, _, _clock, _providers) = let_go("routine-acts");

    engine
        .execute(&Op::WorktreesListed {
            thread,
            listed: Vec::new(),
            age_ms: 0,
        })
        .unwrap();
    engine
        .execute(&Op::ShowSubject {
            thread,
            subject: protocol::WireSubject::Main,
        })
        .unwrap();
    engine.take_messages();

    assert!(said_in(&engine, thread).is_empty(), "still let go");
}

/// A let-go Thread is read back beside the pump: its log is still being
/// written, and nobody waits for that.
#[test]
fn a_let_go_thread_is_read_back_without_waiting_for_the_disk() {
    use ferrite_core::disk::slow;
    let (mut engine, thread, before, _clock, _providers) = let_go("read-back-apart");

    slow::crash_after(Some(0));
    engine.rename_thread(thread, "Renamed").unwrap();
    let read = engine.ready(thread).expect("it is read first");
    engine.settle_saves();
    engine.pump();
    assert!(read.poll().is_none());
    assert!(said_in(&engine, thread).is_empty(), "not read yet");

    slow::crash_after(None);
    let deadline = Instant::now() + PATIENCE;
    while read.poll().is_none() {
        assert!(Instant::now() < deadline, "it was never read back");
        engine.settle_saves();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(said_in(&engine, thread), before);
    assert!(engine.ready(thread).is_none());
}

/// Read back, a Thread stays held a minute before it may be let go again,
/// so whatever reads it often does not read its log each time.
#[test]
fn a_thread_read_back_stays_held_a_minute() {
    let (mut engine, thread, before, clock, _providers) = let_go("held-a-minute");

    engine.set_watched([thread].into());
    engine.set_watched(BTreeSet::new());
    engine.pump();
    engine.take_messages();
    assert_eq!(said_in(&engine, thread), before, "held");
    clock.advance(Duration::from_secs(59));
    engine.pump();
    engine.take_messages();
    assert_eq!(said_in(&engine, thread), before, "still held");
    clock.advance(Duration::from_secs(1));
    engine.pump();
    engine.take_messages();
    assert!(said_in(&engine, thread).is_empty(), "let go again");
}

/// A window that revives a Thread watches it next. The watch finds it
/// still held, so the revive is the only read of its log on the pump.
#[test]
fn a_revived_thread_is_still_held_when_its_window_watches_it() {
    let (mut engine, thread, _, clock, _providers) = let_go("revive-then-watch");
    engine.park(thread).unwrap();
    // Its row in the list of parked Threads is read off the pump: not in what
    // is counted below.
    let deadline = Instant::now() + PATIENCE;
    let listed = |message: &ServerMessage| matches!(message, ServerMessage::Parked { threads, .. } if !threads.is_empty());
    while !engine.take_messages().iter().any(listed) {
        assert!(Instant::now() < deadline, "its row never came");
        engine.pump();
    }

    let start = engine.log_bytes_read();
    engine.saved(|why| why, |engine| engine.revive(thread, None).map_err(|error| error.to_string())).unwrap();
    engine.take_messages();
    let revived = engine.log_bytes_read() - start;
    assert!(revived > 0, "the revive reads the log");
    clock.advance(Duration::from_secs(59));
    engine.pump();
    engine.take_messages();
    assert!(!said_in(&engine, thread).is_empty(), "held until its window watches it");
    let sends = Connection::unserved();
    let owed = sends.owe(thread, None).unwrap();
    engine.open_for_window(thread, owed).expect("it is open");
    assert_eq!(
        engine.log_bytes_read() - start,
        revived,
        "the watch reads none of the log on the pump"
    );
    while sends.pop().is_none() {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        engine.log_bytes_read() - start <= 2 * revived,
        "its history is the second and last read"
    );
}

/// The API's read of a let-go Thread is of its log, off the pump, and the
/// Thread stays let go.
#[test]
fn a_read_of_a_let_go_thread_leaves_it_let_go() {
    let (mut engine, thread, before, _clock, _providers) = let_go("read-off-pump");

    let read = engine.read_log(thread, |pages, end| pages.last_rows(end, |_| false));
    let rows = read.expect("open").recv().unwrap().unwrap();
    let said: Vec<_> = rows.iter().map(|row| format!("{:?}", row.body)).collect();
    assert_eq!(said, before, "it reads as a hold would read it");
    engine.pump();
    engine.take_messages();
    assert!(said_in(&engine, thread).is_empty(), "still let go");
}

/// A read off the pump that a hold overtook is dropped: the Thread holds
/// what the hold read.
#[test]
fn a_read_off_the_pump_is_dropped_once_the_thread_is_held() {
    let (mut engine, thread, before, _clock, _providers) = let_go("read-overtaken");

    let read = engine.ready(thread).expect("let go");
    engine.set_watched([thread].into());
    engine.rename_thread(thread, "Renamed").unwrap();
    while read.poll().is_none() {
        engine.settle_saves();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(said_in(&engine, thread), before);
}

/// A Server's start reopens each open Thread and lets it go at once, so it
/// holds one Thread's history at a time, however many are open (ADR 0032).
#[test]
fn a_boot_lets_each_thread_go_once_it_is_read() {
    let (mut engine, thread) = restored_unwatched("boot-lets-go");
    engine.take_messages();
    assert!(said_in(&engine, thread).is_empty(), "let go to its digest");
    engine.set_watched([thread].into());
    assert!(!said_in(&engine, thread).is_empty(), "read back when watched");
}

/// An act that writes to a let-go Thread reads it back first, so what it
/// writes lands on its history and stays: an effort change says so.
#[test]
fn an_act_that_writes_reads_a_let_go_thread_back_first() {
    let (mut engine, thread, before, _clock, _providers) = let_go("writes-read-back");

    engine
        .execute(&Op::SetEffort {
            thread,
            effort: Some("high".into()),
        })
        .unwrap();

    let said = said_in(&engine, thread);
    assert_eq!(said[..before.len()], before[..], "on its history");
    assert!(said.len() > before.len(), "{said:?}");
}

/// The old Server's endpoint, gone as `exec` would take it: its socket's
/// file stays behind a test thread's Server.
#[cfg(unix)]
fn gone(address: &Path) {
    std::fs::remove_file(address).unwrap();
}

/// A window that asks for a restart sees it through: restarting, then
/// restarted once it reaches the successor, the same boot on another
/// Server process, with the version it runs.
// The successor listens where `exec` would have it (Unix): the old
// Server's named pipe outlives it in a test's process on Windows.
#[cfg(unix)]
#[test]
fn a_window_sees_its_restart_through() {
    use ferrite_client::cockpit::ServerRestart;
    let harness = start("restart-seen");
    let mut window = cockpit(&harness);
    let here = window.first_machine();
    pump_until(&mut window, |window| {
        matches!(
            window.server(here),
            Some(ferrite_client::cockpit::ServerState::Attached { .. })
        )
    });

    window.restart_server(here, When::Now).unwrap();
    assert_eq!(window.server_restart(here), Some(&ServerRestart::Restarting));
    let restart::Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    // Down, and expected back: neither attached nor detached.
    pump_until(&mut window, |window| {
        matches!(
            window.server(here),
            Some(ferrite_client::cockpit::ServerState::Restarting)
        )
    });
    assert_eq!(window.server_restart(here), Some(&ServerRestart::Restarting));
    // Pressed again while it is down: the restart under way is the one.
    window.restart_server(here, When::Now).unwrap();
    assert_eq!(window.server_restart(here), Some(&ServerRestart::Restarting));

    // `exec` closes the old Server's socket; this thread's stays open. The
    // API's went when the restart stopped taking its callers.
    gone(&harness.address);
    let base = harness.dir.join("threads");
    let _successor = restart::serve_successor(harness, taken, &base);
    pump_until(&mut window, |window| {
        window.server_restart(here) != Some(&ServerRestart::Restarting)
    });
    assert_eq!(
        window.server_restart(here),
        Some(&ServerRestart::Restarted {
            version: "0.9.0".into()
        })
    );
}

/// A restart the window does not see come back in time reads as failed,
/// with why, rather than as nothing at all; back at last, on the same boot
/// in another Server process, restarted.
// The successor listens where `exec` would have it (Unix): the old
// Server's named pipe outlives it in a test's process on Windows.
#[cfg(unix)]
#[test]
fn a_restart_not_back_in_time_reads_failed_until_it_is() {
    use ferrite_client::cockpit::ServerRestart;
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let harness = start("restart-lost");
    let mut window = cockpit(&harness);
    let here = window.first_machine();
    pump_until(&mut window, |window| {
        matches!(
            window.server(here),
            Some(ferrite_client::cockpit::ServerState::Attached { .. })
        )
    });

    window.restart_server(here, When::Now).unwrap();
    let restart::Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    // The Server says it restarts only after its successor took the
    // hand-off: the window is let go before its clock runs out.
    pump_until(&mut window, |window| {
        matches!(
            window.server(here),
            Some(ferrite_client::cockpit::ServerState::Restarting)
        )
    });
    clock.advance(Duration::from_secs(29));
    window.pump();
    assert_eq!(window.server_restart(here), Some(&ServerRestart::Restarting));
    clock.advance(Duration::from_secs(1));
    window.pump();
    assert!(
        matches!(window.server_restart(here), Some(ServerRestart::Failed { .. })),
        "{:?}",
        window.server_restart(here)
    );

    // Back at last: it did restart, and now reads so.
    gone(&harness.address);
    let base = harness.dir.join("threads");
    let _successor = restart::serve_successor(harness, taken, &base);
    pump_until(&mut window, |window| {
        matches!(
            window.server_restart(here),
            Some(ServerRestart::Restarted { .. })
        )
    });
}

#[test]
fn browser_requests_use_an_attached_thread_window_without_a_synthetic_client() {
    use ferrite_core::browser::Action;
    let harness = start("browser-request-routing");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    window.watch(thread);
    let request = || {
        browser_test_action(Action::Open {
            url: "https://example.com/account".into(),
        })
    };
    let unavailable = harness.browser.for_thread(thread).submit(request());
    assert!(unavailable
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let Attached { mut client, .. } = Client::attach(
        &harness.address,
        ClientMessage::Hello {
            generation: 1,
            client: Peer {
                name: "browser-owner".into(),
                version: "0".into(),
            },
            capabilities: vec![Capability::ConversationBrowser],
            history: None,
        },
    )
    .unwrap();
    client
        .send(&ClientMessage::Watch {
            thread,
            resume: None,
        })
        .unwrap();
    // The synchronous command also orders Watch ahead of the agent request.
    client
        .send(&ClientMessage::Command(Command {
            id: 4,
            op: Op::SettingsChanged,
        }))
        .unwrap();
    loop {
        if matches!(
            client
                .messages
                .recv_timeout(PATIENCE)
                .unwrap(),
            ServerMessage::Reply { id: 4, .. }
        ) {
            break;
        }
    }
    let reply = harness.browser.for_thread(thread).submit(request());
    let result = reply.recv_timeout(PATIENCE).unwrap().unwrap();
    assert_eq!(result.state.tabs[0].url, "https://example.com/account");
    let mut realized = false;
    while !realized {
        if let ServerMessage::Browser {
            thread: got,
            state,
            action: Some(Action::Open { .. }),
            ..
        } = client
            .messages
            .recv_timeout(PATIENCE)
            .unwrap()
        {
            assert_eq!(got, thread);
            assert_eq!(state.tabs[0].id, result.state.tabs[0].id);
            realized = true;
        }
    }
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

fn browser_test_action(action: ferrite_core::browser::Action) -> ferrite_core::browser::Operation {
    ferrite_core::browser::Operation::Action {
        action,
        observation: None,
    }
}

fn browser_test_window(harness: &Harness, thread: ThreadId) -> ferrite_core::link::Client {
    let Attached { mut client, .. } = Client::attach(
        &harness.address,
        ClientMessage::Hello {
            generation: 1,
            client: Peer {
                name: "browser-owner".into(),
                version: "0".into(),
            },
            capabilities: vec![Capability::ConversationBrowser, Capability::BrowserDispatch],
            history: None,
        },
    )
    .unwrap();
    client
        .send(&ClientMessage::Watch {
            thread,
            resume: None,
        })
        .unwrap();
    client
        .send(&ClientMessage::Command(Command {
            id: 77,
            op: Op::SettingsChanged,
        }))
        .unwrap();
    loop {
        if matches!(
            client
                .messages
                .recv_timeout(PATIENCE)
                .unwrap(),
            ServerMessage::Reply { id: 77, .. }
        ) {
            return client;
        }
    }
}

fn browser_test_answer(
    client: &mut ferrite_core::link::Client,
    expected: ferrite_core::browser::Control,
    outcome: ferrite_core::browser::Outcome,
) {
    loop {
        if let ServerMessage::BrowserRequest {
            request,
            thread,
            owner,
            document,
            revision,
            control,
            dispatch,
        } = client
            .messages
            .recv_timeout(PATIENCE)
            .unwrap()
        {
            assert_eq!(control, expected);
            let boot_id = dispatch.expect("dispatch capability");
            browser_test_dispatch(client, request, &boot_id, thread, owner, document, revision);
            client
                .send(&ClientMessage::BrowserReply {
                    request,
                    boot_id: Some(boot_id),
                    thread,
                    owner,
                    document,
                    revision,
                    outcome,
                })
                .unwrap();
            return;
        }
    }
}

fn browser_test_dispatch(
    client: &mut ferrite_core::link::Client,
    request: u64,
    boot_id: &str,
    thread: ThreadId,
    owner: ferrite_core::browser::Owner,
    document: ferrite_core::browser::Document,
    revision: u64,
) {
    assert!(matches!(
        browser_test_command(client, 10_000 + request, Op::BrowserDispatch {
            request, boot_id: boot_id.into(), thread, owner, document, revision,
        }),
        ServerMessage::Reply { ok: Some(Done::BrowserDispatch { remaining_ms: 1.. }), error: None, .. }
    ));
}

#[test]
fn browser_requests_require_readable_observation_after_operator_or_uncertain_input() {
    use ferrite_core::browser::{Action, Control, Operation, Outcome};
    let harness = start("browser-input-arbitration");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut owner_window = browser_test_window(&harness, thread);
    let agent = harness.browser.for_thread(thread);
    let opened = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/form".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    let owner = opened.state.owner.unwrap();
    let document = opened.state.tabs[0].document();
    owner_window
        .send(&ClientMessage::Command(Command {
            id: 78,
            op: Op::BrowserInput {
                thread,
                owner,
                document,
            },
        }))
        .unwrap();
    let revision = loop {
        if let ServerMessage::Reply {
            id: 78,
            ok: Some(Done::BrowserInput { revision }),
            error: None,
        } = owner_window
            .messages
            .recv_timeout(PATIENCE)
            .unwrap()
        {
            break revision;
        }
    };
    browser_test_command(
        &mut owner_window,
        79,
        Op::BrowserSettled {
            thread,
            owner,
            document,
            revision,
        },
    );
    let click = Control::Click {
        reference: "@e1".into(),
    };
    let paused = agent.submit(Operation::Control {
        observation: None,
        document,
        revision,
        control: click.clone(),
    });
    assert!(paused
        .recv_timeout(Duration::from_secs(2))
        .expect("manual input must reject a queued agent input immediately")
        .is_err());
    let shot = agent.submit(Operation::Control {
        observation: None,
        document,
        revision,
        control: Control::Screenshot,
    });
    browser_test_answer(
        &mut owner_window,
        Control::Screenshot,
        Outcome::Success {
            value: serde_json::json!({"png":"fixture"}),
        },
    );
    shot.recv_timeout(PATIENCE).unwrap().unwrap();
    assert!(agent
        .submit(Operation::Control {
            observation: None,
            document,
            revision,
            control: click.clone()
        })
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    assert!(agent
        .submit(browser_test_action(Action::Navigate {
            document,
            url: "https://example.com/other".into()
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let observe = agent.submit(Operation::Control {
        observation: None,
        document,
        revision,
        control: Control::Observe,
    });
    browser_test_answer(
        &mut owner_window,
        Control::Observe,
        Outcome::Success {
            value: serde_json::json!({"text":"Save button","references":["@e1"]}),
        },
    );
    let fresh = observe
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap()
        .observation
        .expect("only a readable observation mints a receipt");
    let other_agent = harness.browser.for_thread(thread);
    let state = other_agent
        .submit(Operation::State)
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert!(
        state.observation.is_none(),
        "State must never reveal another agent's receipt"
    );
    assert!(other_agent
        .submit(Operation::Control {
            document,
            revision: state.revision,
            observation: None,
            control: click.clone()
        })
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    assert!(other_agent
        .submit(browser_test_action(Action::Navigate {
            document,
            url: "https://example.com/other".into()
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let write = agent.submit(Operation::Control {
        observation: Some(fresh.clone()),
        document,
        revision,
        control: click.clone(),
    });
    browser_test_answer(
        &mut owner_window,
        click.clone(),
        Outcome::Uncertain {
            error: "connection lost after click dispatch".into(),
        },
    );
    assert!(write.recv_timeout(PATIENCE).unwrap().is_err());
    assert!(agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/other".into()
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let shot = agent.submit(Operation::Control {
        observation: None,
        document,
        revision,
        control: Control::Screenshot,
    });
    browser_test_answer(
        &mut owner_window,
        Control::Screenshot,
        Outcome::Success {
            value: serde_json::json!({"png":"fixture"}),
        },
    );
    shot.recv_timeout(PATIENCE).unwrap().unwrap();
    assert!(agent
        .submit(Operation::Control {
            observation: None,
            document,
            revision,
            control: click.clone()
        })
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let observe = agent.submit(Operation::Control {
        observation: None,
        document,
        revision,
        control: Control::Observe,
    });
    browser_test_answer(
        &mut owner_window,
        Control::Observe,
        Outcome::Success {
            value: serde_json::json!({"text":"Saved"}),
        },
    );
    let fresh = observe
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap()
        .observation
        .expect("only a readable observation mints a receipt");
    let write = agent.submit(Operation::Control {
        observation: Some(fresh.clone()),
        document,
        revision,
        control: click.clone(),
    });
    browser_test_answer(
        &mut owner_window,
        click,
        Outcome::Success {
            value: serde_json::json!({"clicked":true}),
        },
    );
    write.recv_timeout(PATIENCE).unwrap().unwrap();
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

fn browser_test_command(client: &mut ferrite_core::link::Client, id: u64, op: Op) -> ServerMessage {
    client
        .send(&ClientMessage::Command(Command { id, op }))
        .unwrap();
    loop {
        let message = client
            .messages
            .recv_timeout(PATIENCE)
            .unwrap();
        if matches!(message, ServerMessage::Reply { id: got, .. } if got == id) {
            return message;
        }
    }
}

#[test]
fn browser_requests_reject_old_input_and_retain_unwatched_dirty_pages() {
    use ferrite_core::browser::{Action, Dirty, Operation, PageState};
    let harness = start("browser-owner-retirement");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut owner_window = browser_test_window(&harness, thread);
    let agent = harness.browser.for_thread(thread);
    let first = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/first".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    let owner = first.state.owner.unwrap();
    let old = first.state.tabs[0].document();
    agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/second".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            browser_test_command(
                &mut owner_window,
                80,
                Op::BrowserInput {
                    thread,
                    owner,
                    document: old
                }
            ),
            ServerMessage::Reply {
                ok: None,
                error: Some(_),
                ..
            }
        ),
        "queued input for the previous selected tab must fail"
    );
    let ServerMessage::Reply {
        ok: Some(Done::Browser { state }),
        error: None,
        ..
    } = browser_test_command(
        &mut owner_window,
        81,
        Op::BrowserPage {
            thread,
            owner,
            page: PageState {
                document: old,
                navigation: true,
                visible: false,
                url: "https://example.com/changed".into(),
                loading: false,
                can_back: true,
                can_forward: false,
                error: None,
                dirty: Dirty::Clean,
            },
        },
    )
    else {
        panic!("navigation must synchronously return its new document");
    };
    let current = state.tabs[0].document();
    assert_ne!(current, old);
    browser_test_command(
        &mut owner_window,
        82,
        Op::Browser {
            thread,
            action: Action::Select { tab: current.tab },
        },
    );
    assert!(matches!(
        browser_test_command(
            &mut owner_window,
            83,
            Op::BrowserInput {
                thread,
                owner,
                document: old
            }
        ),
        ServerMessage::Reply {
            ok: None,
            error: Some(_),
            ..
        }
    ));
    assert!(matches!(
        browser_test_command(
            &mut owner_window,
            84,
            Op::BrowserInput {
                thread,
                owner,
                document: current
            }
        ),
        ServerMessage::Reply {
            ok: Some(Done::BrowserInput { revision: 1 }),
            error: None,
            ..
        }
    ));
    owner_window
        .send(&ClientMessage::Unwatch { thread })
        .unwrap();
    // Transcript inactivity is not page retirement. The existing owner still
    // reports and receives browser state after letting the transcript go.
    owner_window
        .send(&ClientMessage::BrowserPage {
            thread,
            owner,
            page: PageState {
                document: current,
                navigation: false,
                visible: false,
                url: "https://example.com/changed".into(),
                loading: false,
                can_back: true,
                can_forward: false,
                error: None,
                dirty: Dirty::Dirty,
            },
        })
        .unwrap();
    loop {
        if let ServerMessage::Browser {
            thread: got,
            owner: Some(got_owner),
            owned: true,
            state,
            ..
        } = owner_window
            .messages
            .recv_timeout(PATIENCE)
            .expect("inactive transcript must retain its browser owner")
        {
            assert_eq!(got, thread);
            assert_eq!(got_owner, owner);
            assert!(state.tabs[0].live);
            assert_eq!(state.tabs[0].document(), current);
            assert_eq!(state.tabs[0].dirty, Dirty::Dirty);
            break;
        }
    }
    let retained = agent
        .submit(Operation::State)
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert_eq!(retained.state.owner, Some(owner));
    assert_eq!(retained.state.tabs[0].document(), current);
    let mut next_window = browser_test_window(&harness, thread);
    assert!(matches!(
        browser_test_command(&mut next_window, 85, Op::BrowserAttach { thread }),
        ServerMessage::Reply { error: Some(_), .. }
    ));
    drop(owner_window);
    loop {
        if let ServerMessage::Browser {
            owner: None, state, ..
        } = next_window
            .messages
            .recv_timeout(PATIENCE)
            .expect("actual connection loss must retire its browser documents")
        {
            assert!(state.tabs.iter().all(|tab| !tab.live));
            break;
        }
    }
    let ServerMessage::Reply {
        ok: Some(Done::Browser { state }),
        error: None,
        ..
    } = browser_test_command(&mut next_window, 86, Op::BrowserAttach { thread })
    else {
        panic!("a new window must be able to own the disconnected browser");
    };
    assert_ne!(state.owner, Some(owner));
    assert!(state.tabs.iter().all(|tab| !tab.live));
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

fn browser_test_observe(
    client: &mut ferrite_core::link::Client,
    agent: &ferrite_core::browser::ThreadClient,
    document: ferrite_core::browser::Document,
    revision: u64,
) -> ferrite_core::browser::Response {
    let answer = agent.submit(ferrite_core::browser::Operation::Control {
        document,
        revision,
        observation: None,
        control: ferrite_core::browser::Control::Observe,
    });
    browser_test_answer(
        client,
        ferrite_core::browser::Control::Observe,
        ferrite_core::browser::Outcome::Success {
            value: serde_json::json!({"text":"Current fixture page","references":["@save"]}),
        },
    );
    answer
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap()
}

fn browser_test_input(
    client: &mut ferrite_core::link::Client,
    id: u64,
    thread: ThreadId,
    owner: ferrite_core::browser::Owner,
    document: ferrite_core::browser::Document,
) -> u64 {
    let ServerMessage::Reply {
        ok: Some(Done::BrowserInput { revision }),
        error: None,
        ..
    } = browser_test_command(
        client,
        id,
        Op::BrowserInput {
            thread,
            owner,
            document,
        },
    )
    else {
        panic!("manual input must acknowledge its revision before native dispatch");
    };
    revision
}

#[test]
fn browser_requests_wait_for_the_latest_manual_gesture_to_settle() {
    use ferrite_core::browser::{Action, Control, Operation, Outcome};
    let harness = start("browser-manual-gesture");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut owner_window = browser_test_window(&harness, thread);
    let agent = harness.browser.for_thread(thread);
    let opened = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/form".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    let owner = opened.state.owner.unwrap();
    let document = opened.state.tabs[0].document();
    let before = browser_test_observe(&mut owner_window, &agent, document, 0)
        .observation
        .unwrap();
    let first = browser_test_input(&mut owner_window, 301, thread, owner, document);
    let held = browser_test_observe(&mut owner_window, &agent, document, first);
    assert!(
        held.observation.is_none(),
        "a readable snapshot during held input cannot authorize agent writes"
    );
    assert!(
        agent
            .submit(Operation::State)
            .recv_timeout(PATIENCE)
            .unwrap()
            .unwrap()
            .state
            .tabs[0]
            .protected
    );
    let latest = browser_test_input(&mut owner_window, 302, thread, owner, document);
    browser_test_command(
        &mut owner_window,
        303,
        Op::BrowserSettled {
            thread,
            owner,
            document,
            revision: first,
        },
    );
    assert!(
        browser_test_observe(&mut owner_window, &agent, document, latest)
            .observation
            .is_none(),
        "an older end event cannot settle a newer typing burst"
    );
    browser_test_command(
        &mut owner_window,
        304,
        Op::BrowserSettled {
            thread,
            owner,
            document,
            revision: latest,
        },
    );
    let fresh = browser_test_observe(&mut owner_window, &agent, document, latest);
    assert!(
        !fresh.state.tabs[0].protected,
        "settled input and a completed read must release their transient protections"
    );
    let fresh = fresh.observation.unwrap();
    assert_ne!(fresh, before);
    let click = Control::Click {
        reference: "@save".into(),
    };
    let write = agent.submit(Operation::Control {
        document,
        revision: latest,
        observation: Some(fresh),
        control: click.clone(),
    });
    browser_test_answer(
        &mut owner_window,
        click,
        Outcome::Success {
            value: serde_json::json!({"saved":true}),
        },
    );
    write.recv_timeout(PATIENCE).unwrap().unwrap();
    let cancelled = browser_test_input(&mut owner_window, 305, thread, owner, document);
    let ServerMessage::Reply {
        ok: Some(Done::Browser { state }),
        error: None,
        ..
    } = browser_test_command(
        &mut owner_window,
        306,
        Op::Browser {
            thread,
            action: Action::Navigate {
                document,
                url: "https://example.com/next".into(),
            },
        },
    )
    else {
        panic!("operator navigation must cancel the previous document's gesture");
    };
    let next_document = state.tabs[0].document();
    assert!(
        browser_test_observe(&mut owner_window, &agent, next_document, cancelled)
            .observation
            .is_some(),
        "navigation must not leave the new document permanently paused"
    );
    let next = browser_test_input(&mut owner_window, 307, thread, owner, next_document);
    browser_test_command(
        &mut owner_window,
        308,
        Op::BrowserSettled {
            thread,
            owner,
            document,
            revision: cancelled,
        },
    );
    assert!(
        browser_test_observe(&mut owner_window, &agent, next_document, next)
            .observation
            .is_none()
    );
    browser_test_command(
        &mut owner_window,
        309,
        Op::BrowserSettled {
            thread,
            owner,
            document: next_document,
            revision: next,
        },
    );
    assert!(
        browser_test_observe(&mut owner_window, &agent, next_document, next)
            .observation
            .is_some()
    );
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

#[test]
fn browser_requests_hold_uncertain_work_when_the_caller_misses_its_reply() {
    use ferrite_core::browser::{Action, Control, Operation, Outcome};
    let harness = start("browser-undelivered-write");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut owner_window = browser_test_window(&harness, thread);
    let agent = harness.browser.for_thread(thread);
    let opened = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/form".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    let document = opened.state.tabs[0].document();
    let receipt = browser_test_observe(&mut owner_window, &agent, document, 0)
        .observation
        .unwrap();
    let click = Control::Click {
        reference: "@save".into(),
    };
    let abandoned = agent.submit(Operation::Control {
        document,
        revision: 0,
        observation: Some(receipt),
        control: click.clone(),
    });
    // A provider timeout can drop this receiver while the native operation is
    // still in flight. Its later success is not delivered to that caller.
    drop(abandoned);
    browser_test_answer(
        &mut owner_window,
        click,
        Outcome::Success {
            value: serde_json::json!({"saved":true}),
        },
    );
    browser_test_command(&mut owner_window, 401, Op::SettingsChanged);
    let state = agent
        .submit(Operation::State)
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert!(
        state.state.tabs[0].protected,
        "undelivered completion must retain its page and require fresh evidence"
    );
    assert!(agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/other".into()
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let observed = browser_test_observe(&mut owner_window, &agent, document, 0);
    assert!(observed.observation.is_some());
    assert!(!observed.state.tabs[0].protected);
    let opened = agent
        .submit(Operation::Action {
            action: Action::Open {
                url: "https://example.com/other".into(),
            },
            observation: observed.observation,
        })
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert_eq!(opened.state.tabs.len(), 2);
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

// The in-process restart harness releases Unix socket paths explicitly.
#[cfg(unix)]
#[test]
fn snooze_is_shared_and_survives_server_restart_without_a_session() {
    let harness = start("snooze-shared");
    let mut first = cockpit(&harness);
    let thread = first
        .open(
            first.first_machine(),
            Provider::Claude,
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: harness.dir.clone(),
            },
        )
        .unwrap();
    harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let until = ferrite_core::clock::system_time() + Duration::from_secs(3600);
    let snoozed = first.snooze_thread(thread, Some(until));
    first.wait_for(snoozed).unwrap();
    pump_until(&mut first, |window| {
        window
            .thread(thread)
            .and_then(|open| open.snooze())
            .is_some()
    });
    // Each window names the Thread by a key of its own.
    let mut second = cockpit(&harness);
    let theirs = here(&second, thread.thread());
    pump_until(&mut second, |window| {
        window
            .thread(theirs)
            .and_then(|open| open.snooze())
            .is_some_and(|snooze| snooze.until == until)
    });
    let mut control = attach(&harness.address);
    control.command(198, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
    // The in-process harness keeps listener threads alive after shutdown;
    // a real exec closes these sockets before the successor listens.
    gone(&harness.address);
    gone(&harness.api);
    let successor = serve_in(harness.dir.clone(), None);
    let mut reopened = cockpit(&successor);
    let thread = here(&reopened, thread.thread());
    pump_until(&mut reopened, |window| {
        window
            .thread(thread)
            .and_then(|open| open.snooze())
            .is_some_and(|snooze| snooze.until == until)
    });
    assert!(
        successor.sessions.try_recv().is_err(),
        "listing Snooze starts no Session"
    );
    let woken = reopened.snooze_thread(thread, None);
    reopened.wait_for(woken).unwrap();
    pump_until(&mut reopened, |window| {
        window
            .thread(thread)
            .is_some_and(|open| open.snooze().is_none())
    });
}

#[test]
fn browser_requests_allow_operator_recovery_without_discarding_annotation_protection() {
    use ferrite_core::browser::{Action, Control, Operation, Outcome, Protection};
    let harness = start("browser-operator-recovery");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut owner_window = browser_test_window(&harness, thread);
    let agent = harness.browser.for_thread(thread);
    let opened = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/form".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    let owner = opened.state.owner.unwrap();
    let document = opened.state.tabs[0].document();
    let receipt = browser_test_observe(&mut owner_window, &agent, document, 0)
        .observation
        .unwrap();
    let pending = agent.submit(Operation::Control {
        document,
        revision: 0,
        observation: Some(receipt.clone()),
        control: Control::Type {
            reference: "@save".into(),
            text: "possibly written".into(),
        },
    });
    let (number, revision) = loop {
        if let ServerMessage::BrowserRequest {
            request, revision, ..
        } = owner_window
            .messages
            .recv_timeout(PATIENCE)
            .unwrap()
        {
            break (request, revision);
        }
    };
    browser_test_dispatch(&mut owner_window, number, &window.boot_id, thread, owner, document, revision);
    assert!(
        agent
            .submit(Operation::Action {
                action: Action::Reload { document },
                observation: Some(receipt)
            })
            .recv_timeout(PATIENCE)
            .unwrap()
            .is_err(),
        "agent operations cannot impersonate operator recovery"
    );
    // The trusted window has fenced its native writer before this explicit
    // operator Reload. Its protocol intent can retire that command routing.
    let ServerMessage::Reply {
        ok: Some(Done::Browser { state }),
        error: None,
        ..
    } = browser_test_command(
        &mut owner_window,
        501,
        Op::Browser {
            thread,
            action: Action::Reload { document },
        },
    )
    else {
        panic!("the operator must recover without asking a running agent");
    };
    let next = state.tabs[0].document();
    assert_ne!(next, document);
    assert!(pending
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap_err()
        .contains("uncertain"));
    owner_window
        .send(&ClientMessage::BrowserReply {
            request: number,
            boot_id: Some(window.boot_id.clone()),
            thread,
            owner,
            document,
            revision,
            outcome: Outcome::Success {
                value: serde_json::json!({"typed":true}),
            },
        })
        .unwrap();
    browser_test_command(&mut owner_window, 502, Op::SettingsChanged);
    let receipt = browser_test_observe(&mut owner_window, &agent, next, 0)
        .observation
        .unwrap();
    let uncertain = agent.submit(Operation::Control {
        document: next,
        revision: 0,
        observation: Some(receipt),
        control: Control::Click {
            reference: "@save".into(),
        },
    });
    browser_test_answer(
        &mut owner_window,
        Control::Click {
            reference: "@save".into(),
        },
        Outcome::Uncertain {
            error: "native writer stopped after dispatch".into(),
        },
    );
    assert!(uncertain
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let ServerMessage::Reply {
        ok: Some(Done::BrowserProtection { lease }),
        error: None,
        ..
    } = browser_test_command(
        &mut owner_window,
        503,
        Op::BrowserProtect {
            thread,
            owner,
            document: next,
            protection: Protection::Annotation,
        },
    )
    else {
        panic!("operator feedback must remain available after the uncertain writer has drained");
    };
    assert!(
        agent
            .submit(Operation::Control {
                document: next,
                revision: 0,
                observation: None,
                control: Control::Observe
            })
            .recv_timeout(PATIENCE)
            .unwrap()
            .is_err(),
        "read-only capture must not allow an agent observation to discharge uncertainty"
    );
    assert!(
        matches!(
            browser_test_command(
                &mut owner_window,
                504,
                Op::Browser {
                    thread,
                    action: Action::Reload { document: next }
                }
            ),
            ServerMessage::Reply { error: Some(_), .. }
        ),
        "recovery cannot discard a live annotation capture"
    );
    browser_test_command(
        &mut owner_window,
        505,
        Op::BrowserRelease {
            thread,
            owner,
            lease,
        },
    );
    let retained = agent
        .submit(Operation::State)
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert!(
        retained.state.tabs[0].protected,
        "capture never discharges the command's uncertainty"
    );
    assert!(retained.observation.is_none());
    assert!(agent
        .submit(browser_test_action(Action::Close { tab: next.tab }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let ServerMessage::Reply {
        ok: Some(Done::Browser { state }),
        error: None,
        ..
    } = browser_test_command(
        &mut owner_window,
        506,
        Op::Browser {
            thread,
            action: Action::Close { tab: next.tab },
        },
    )
    else {
        panic!("explicit operator Close must retire an abandoned uncertain command");
    };
    assert!(state.tabs.is_empty());
    let reopened = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/next".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert_ne!(reopened.state.tabs[0].id, next.tab);
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

#[test]
fn browser_requests_cannot_promote_reads_started_before_operator_settlement() {
    use ferrite_core::browser::{Action, Control, Operation, Outcome, Protection};
    let harness = start("browser-observation-phase");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let mut owner_window = browser_test_window(&harness, thread);
    let agent = harness.browser.for_thread(thread);
    let opened = agent
        .submit(browser_test_action(Action::Open {
            url: "https://example.com/form".into(),
        }))
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    let owner = opened.state.owner.unwrap();
    let document = opened.state.tabs[0].document();
    let revision = browser_test_input(&mut owner_window, 601, thread, owner, document);
    let early = agent.submit(Operation::Control {
        document,
        revision,
        observation: None,
        control: Control::Observe,
    });
    let request = loop {
        if let ServerMessage::BrowserRequest { request, .. } = owner_window
            .messages
            .recv_timeout(PATIENCE)
            .unwrap()
        {
            break request;
        }
    };
    browser_test_dispatch(&mut owner_window, request, &window.boot_id, thread, owner, document, revision);
    browser_test_command(
        &mut owner_window,
        602,
        Op::BrowserSettled {
            thread,
            owner,
            document,
            revision,
        },
    );
    owner_window
        .send(&ClientMessage::BrowserReply {
            request,
            boot_id: Some(window.boot_id.clone()),
            thread,
            owner,
            document,
            revision,
            outcome: Outcome::Success {
                value: serde_json::json!({"text":"captured before key-up"}),
            },
        })
        .unwrap();
    assert!(
        early
            .recv_timeout(PATIENCE)
            .unwrap()
            .unwrap()
            .observation
            .is_none(),
        "an early read cannot become fresh merely because settlement beat its reply"
    );
    let receipt = browser_test_observe(&mut owner_window, &agent, document, revision)
        .observation
        .unwrap();
    let uncertain = agent.submit(Operation::Control {
        document,
        revision,
        observation: Some(receipt),
        control: Control::Click {
            reference: "@save".into(),
        },
    });
    browser_test_answer(
        &mut owner_window,
        Control::Click {
            reference: "@save".into(),
        },
        Outcome::Uncertain {
            error: "writer drained with unknown result".into(),
        },
    );
    assert!(uncertain
        .recv_timeout(PATIENCE)
        .unwrap()
        .is_err());
    let overlapping = agent.submit(Operation::Control {
        document,
        revision,
        observation: None,
        control: Control::Observe,
    });
    let request = loop {
        if let ServerMessage::BrowserRequest { request, .. } = owner_window
            .messages
            .recv_timeout(PATIENCE)
            .unwrap()
        {
            break request;
        }
    };
    browser_test_dispatch(&mut owner_window, request, &window.boot_id, thread, owner, document, revision);
    let ServerMessage::Reply {
        ok: Some(Done::BrowserProtection { lease }),
        error: None,
        ..
    } = browser_test_command(
        &mut owner_window,
        603,
        Op::BrowserProtect {
            thread,
            owner,
            document,
            protection: Protection::Annotation,
        },
    )
    else {
        panic!("capture may coexist with a drained uncertain writer");
    };
    owner_window
        .send(&ClientMessage::BrowserReply {
            request,
            boot_id: Some(window.boot_id.clone()),
            thread,
            owner,
            document,
            revision,
            outcome: Outcome::Success {
                value: serde_json::json!({"text":"snapshot while capture holds the page"}),
            },
        })
        .unwrap();
    assert!(
        overlapping
            .recv_timeout(PATIENCE)
            .unwrap()
            .is_err(),
        "capture cannot let an already queued read discharge uncertainty"
    );
    browser_test_command(
        &mut owner_window,
        604,
        Op::BrowserRelease {
            thread,
            owner,
            lease,
        },
    );
    let state = agent
        .submit(Operation::State)
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert!(state.state.tabs[0].protected);
    assert!(
        browser_test_observe(&mut owner_window, &agent, document, revision)
            .observation
            .is_some()
    );
    window.command(99, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

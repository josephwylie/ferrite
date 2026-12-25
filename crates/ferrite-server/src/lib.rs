//! The Server (ADR 0025): `ferrite server`, the headless process that owns
//! every Session, the Store and the pending Decisions, so the agents keep
//! running when no window is open. Windows attach over `link`.
//!
//! One thread owns the Engine and pumps it: each pass applies what the
//! clients said, in arrival order, drains the Sessions, and hands every
//! message the Engine published to the clients that want it. It sleeps
//! until a client speaks or the doorbell rings (ADR 0041), as a Session's
//! events and every answer it reads off the pump do, or until its [`Pace`]
//! is due.

#[cfg(test)]
#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake, Waker};
use std::time::{Duration, Instant};

use ferrite_engine::api::tools::Tools;
use ferrite_engine::api::{Api, ApiError, Code};
use ferrite_engine::engine::{folders, Engine, Reopen, Sent};
use ferrite_engine::connection::{self, ClientId, Connection, Heard, Lagged, Ring};
use ferrite_core::disk::pump::{self, Excuse};
use ferrite_core::doorbell::{self, Hears};
use ferrite_core::link;
use ferrite_core::protocol::{
    self, Capability, ClientMessage, ClosedBy, Command, Done, ErrorCode, HistoryShape, Op, ServerInfo,
    ServerMessage, TaskAction, When, WireError, WireFile, WireHandle,
};
use ferrite_core::header::LoadError;
use ferrite_core::project::ProjectId;
use ferrite_core::provider::Provider;
use ferrite_core::roster::DraftId;
use ferrite_engine::providers::clis::{Clis, Host};
use ferrite_engine::github::{GitHub, Gh};
use ferrite_core::server::{settings_dir, store_dir, ServerId};
use ferrite_core::settings::{ServerDefaults, SessionDefaults, Settings};
use ferrite_engine::spawner::{ProcessRss, Spawn, RSS_LIMIT};
use ferrite_engine::store::{poll_all, Change, Owing, Receipt, Saved, Settles, Store};
use ferrite_engine::workspace::Looked;
use ferrite_engine::usage_history;
use ferrite_core::ThreadId;

mod accounts;
mod bridge;
mod browser;
mod calls;
mod checkouts;
mod clis;
mod coordinator;
mod delegates;
mod drive;
mod factory;
mod github;
mod handoff;
mod keep_awake;
mod machine_load;
#[cfg(unix)]
mod open_files;
pub mod peers;
mod places;
mod pr_watch;
mod render;
pub mod remote;
mod restart;
mod server_id;
mod sign_in;
mod signals;
mod subagents;
mod tree;
mod wake;

/// How long the pump sleeps when neither a client nor the doorbell wakes it.
#[derive(Clone, Copy)]
struct Pace {
    /// After a pass that was woken or moved a Thread: a frame, for what that
    /// pass left (a Thread's events past one pass's 256, a failed write's
    /// retry).
    busy: Duration,
    /// After a pass that did nothing: only to notice a signal, and for work
    /// the clock is due for (the sweep, a wait's timeout).
    idle: Duration,
}

const PACE: Pace = Pace {
    busy: Duration::from_millis(16),
    idle: Duration::from_millis(250),
};
/// Yield to Sessions and pending replies even while clients keep sending.
const INTAKE_BATCH: usize = 64;
/// How often the memory watchdog samples the Sessions.
const SWEEP_INTERVAL: Duration = Duration::from_secs(2);
/// How long a going Server waits for its clients to hear it go.
const LAST_WORDS: Duration = Duration::from_millis(500);

pub struct Options {
    /// Where the Threads live (`FERRITE_STORE`, else `~/.ferrite/threads`).
    pub store: PathBuf,
    /// `~/.ferrite`: settings, and the Server's log under `logs/`.
    pub settings_dir: PathBuf,
    /// This build's version, as `welcome` names it.
    pub version: String,
    /// `--after <pid>`: the Server this one replaces, on Windows, where a
    /// restart cannot `exec`. It must be gone before the Store is claimed.
    pub after: Option<u32>,
    /// `--handoff <file>`: what the Server this one replaces handed over
    /// (`handoff`). Without it, no hand-off is read.
    pub handoff: Option<PathBuf>,
}

impl Options {
    /// `server [--after <pid>] [--handoff <file>]`, on this machine's Store.
    pub fn from_args(args: &[String], version: &str) -> Self {
        let value = |flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .and_then(|at| args.get(at + 1))
        };
        Self {
            store: store_dir(),
            settings_dir: settings_dir(),
            version: version.into(),
            after: value("--after").and_then(|pid| pid.parse().ok()),
            handoff: value("--handoff").map(PathBuf::from),
        }
    }
}

/// `ferrited` (ADR 0026): the Server alone, for a machine a window reaches
/// over ssh — no window, so none of its libraries. `ferrited server` runs
/// it; `ferrited restart` restarts it, its agents running on (ADR 0054);
/// `ferrited bridge` is what the window's ssh runs, and `ferrited
/// api-bridge` the CLI's (ADR 0027), `ferrited endpoint-bridge` one
/// connection to a self-hosted server (ADR 0057); on Linux, `ferrited service
/// install|uninstall` has systemd keep it running.
pub fn ferrited(args: &[String]) -> i32 {
    let executable = std::env::current_exe().unwrap_or_else(|_| "ferrited".into());
    match args.get(1).map(String::as_str) {
        Some("--version" | "-V") => {
            println!("ferrited {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some("server") => run(Options::from_args(args, env!("CARGO_PKG_VERSION"))),
        Some("restart") => restart::cli(&args[2..], &store_dir()),
        Some("remote") => remote::cli(&args[2..], &store_dir(), &executable),
        Some("--remote-terminal") => ferrite_core::machine::remote::terminal_dispatch(args).unwrap_or(2),
        Some("api-bridge") => bridge::api(&store_dir()),
        Some("endpoint-bridge") => bridge::endpoint(&store_dir(), args.get(2).map(String::as_str)),
        Some("mcp") => ferrite_engine::api::mcp::run(&store_dir()),
        Some("bridge") => bridge::run(&store_dir(), &executable),
        #[cfg(target_os = "linux")]
        Some("service") => ferrite_core::server::agent::service(&executable, args.get(2).map(String::as_str)),
        _ => {
            eprintln!(
                "usage: ferrited --version | ferrited server | ferrited restart [--when idle|now] | ferrited bridge | ferrited api-bridge | ferrited endpoint-bridge NAME{USAGE_SERVICE}"
            );
            2
        }
    }
}

/// `ferrited service`, where there is one.
#[cfg(target_os = "linux")]
const USAGE_SERVICE: &str = " | ferrited service install|uninstall";
#[cfg(not(target_os = "linux"))]
const USAGE_SERVICE: &str = "";

/// Run the Server until it is stopped. The process's exit code: 0 for a
/// clean stop, and for a second Server that found the Store taken — a
/// failure would have launchd (or systemd) start it again and again.
pub fn run(options: Options) -> i32 {
    // Read before an update can replace it: on Linux the running image's
    // path reads `… (deleted)` once it has.
    let executable = std::env::current_exe().unwrap_or_default();
    ferrite_core::diagnostics::open_server(&options.settings_dir);
    #[cfg(unix)]
    open_files::raise();
    // A successor runs in the environment of the Server it replaces, which
    // adopted it already, and the Store waits unclaimed meanwhile.
    if options.handoff.is_none() {
        ferrite_core::login_shell::adopt_login_environment();
    }
    let taken = match options.handoff.as_deref().map(|file| handoff::take(file, options.after)) {
        None => handoff::Taken::default(),
        Some(Ok(taken)) => taken,
        Some(Err(error)) => {
            ferrite_core::log!("server: not starting: the hand-off does not read here, so the server that wrote it carries on: {error}");
            return 1;
        }
    };
    taken.wait_for_predecessor(options.after);
    let store = match taken.open_store(&options.store) {
        Ok(store) => store,
        Err(error) => {
            ferrite_core::log!("server: cannot open the Thread store: {error}");
            return 1;
        }
    };
    if store.read_only().is_some() {
        ferrite_core::log!("server: not starting: another Ferrite server holds this store");
        return 0;
    }
    handoff::clear(&options.store);
    let id = match server_id::open(&options.store) {
        Ok(id) => id,
        Err(error) => {
            ferrite_core::log!("server: cannot keep the Server's id: {error}");
            return 1;
        }
    };
    let listener = match link::listen(&link::address(&options.store)) {
        Ok(listener) => listener,
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            ferrite_core::log!("server: not starting: {error}");
            return 0;
        }
        Err(error) => {
            ferrite_core::log!("server: cannot listen: {error}");
            return 1;
        }
    };
    // The API is the agents' (ADR 0027): without it they still run.
    let api_address = ferrite_core::link::api_address(&options.store);
    let api = match link::listen(&api_address) {
        Ok(listener) => Some(listener),
        Err(error) => {
            ferrite_core::log!("server: the API is unavailable: {error}");
            None
        }
    };
    handoff::restart_over(&options.store);
    let settings = Settings::load(&options.settings_dir).unwrap_or_else(|error| {
        ferrite_core::log!("server: settings.json could not be read: {error}");
        Settings::default()
    });
    let defaults = Arc::new(Mutex::new(SessionDefaults::from_settings(&settings)));
    let (renderer, renders) = render::remote();
    let (browser_client, browser_requests) = ferrite_core::browser::channel();
    let (heard, hear) = mpsc::channel();
    let tools = Tools::new(heard.clone());
    let peers = Arc::new(peers::Peers::new(options.settings_dir.clone()));
    let held = Arc::new(accounts::Accounts::open(store.documents(), &options.settings_dir, accounts::Vault::System, id.clone()));
    let hosted = places::Places::hosted(Arc::clone(&held), &options.settings_dir, Arc::new(ferrite_core::clock::instant));
    let holders = places::Holders::new(Arc::clone(&peers), &id);
    let taking = places::Taken::new(hosted.clone(), holders, Arc::clone(&held), id.clone(), options.settings_dir.clone());
    let spawner = Spawn {
        browser: Some(browser_client),
        api: api.is_some().then(|| api_address.clone()),
        api_tools: Some(tools.clone()),
        credentials: Some(held.clone()),
        places: Some(Arc::new(taking)),
        ..Spawn::new(defaults.clone(), Some(Arc::new(renderer)))
    };
    let given = subagents::given(Arc::clone(&peers));
    let started = handoff::start(store, Box::new(spawner), given, taken);
    let (mut engine, reopen, carried) = match started {
        Ok(started) => started,
        Err(error) => {
            ferrite_core::log!("server: cannot open the workspace registry: {error}");
            return 1;
        }
    };
    engine.watch_memory(Box::new(ProcessRss::default()), RSS_LIMIT);
    let accepting = api.and_then(|api| {
        ferrite_engine::api::accept_all(api, &api_address, heard.clone())
            .inspect_err(|error| ferrite_core::log!("server: cannot accept API connections: {error}"))
            .ok()
    });
    if let Err(error) = connection::accept_all(listener, heard.clone(), link::LAGGED_BYTES) {
        ferrite_core::log!("server: cannot accept connections: {error}");
        return 1;
    }
    signals::watch();
    let info = ServerInfo {
        version: options.version,
        executable,
    };
    let mut server = Server::new(engine, info, id, renders, defaults, options.settings_dir, heard);
    server.delegation = delegates::Delegation::new(peers);
    server.places = hosted;
    server.held = held;
    server.browser_requests = browser_requests;
    server.tools = tools;
    server.accepting = accepting;
    server.loads = machine_load::Loads::new(machine_load::system());
    server.keep_awake = keep_awake::KeepAwake::new(Box::new(keep_awake::take));
    server.apply_settings(&settings);
    // What it runs on, before any Thread it reopens starts.
    server.accounts_to_engine();
    server.boot(carried, reopen);
    drop(server.engine.store().index_logs());
    ferrite_core::log!(
        "server: {} listening, boot {}",
        server.info.version,
        server.engine.boot_id()
    );
    server.serve(hear)
}

/// A machine for the window's tests (ADR 0026): a Server on a thread of
/// this process, for the Store at `store`, whose Sessions `spawner` makes,
/// and the Dial that reaches it as ssh reaches a machine's. It serves until
/// the process ends.
#[cfg(feature = "test-support")]
pub fn fixture_machine(
    store: PathBuf,
    spawner: Box<dyn ferrite_engine::engine::Spawner + Send>,
) -> io::Result<ferrite_core::machine::Dial> {
    fixture_browser_machine(store, |_| spawner)
}

/// The same machine/Server fixture, with its real Thread-bound browser channel
/// available to a Provider spawner. The Server owns the receiving end, exactly
/// as production startup does; no test-only browser request router is involved.
#[cfg(feature = "test-support")]
pub fn fixture_browser_machine(
    store: PathBuf,
    spawner_factory: impl FnOnce(ferrite_core::browser::Client) -> Box<dyn ferrite_engine::engine::Spawner + Send>,
) -> io::Result<ferrite_core::machine::Dial> {
    let (browser, browser_requests) = ferrite_core::browser::channel();
    let spawner = spawner_factory(browser);
    /// The machine's CLIs: none. A test's machine never runs this
    /// computer's, which would answer for its real sign-ins.
    struct NoClis;
    impl Clis for NoClis {
        fn binary(&self, _: Provider) -> Option<ferrite_core::protocol::CliBinary> {
            None
        }
        fn check(&self, _: Provider) -> io::Result<ferrite_core::cli_update::Status> {
            Err(io::Error::other("a test's machine has no CLIs"))
        }
        fn update(&self, _: Provider) -> Result<ferrite_core::protocol::CliBinary, String> {
            Err("a test's machine has no CLIs".into())
        }
    }
    /// The window's end: dropped, it hangs up, as ssh does.
    struct Upload(link::Stream);
    impl io::Write for Upload {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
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
    let address = link::address(&store);
    let (heard, hear) = mpsc::channel();
    connection::accept_all(link::listen(&address)?, heard.clone(), link::LAGGED_BYTES)?;
    std::thread::spawn(move || {
        let id = server_id::open(&store).expect("the Store keeps an id");
        let engine = Engine::try_new(Store::open(&store).expect("the Store opens"), spawner)
            .expect("the registry opens");
        let info = ServerInfo {
            version: env!("CARGO_PKG_VERSION").into(),
            executable: PathBuf::new(),
        };
        let (_, renders) = render::remote();
        let settings_dir = store.parent().unwrap_or(&store).to_path_buf();
        let mut server = Server::new(engine, info, id, renders, Arc::default(), settings_dir, heard);
        server.browser_requests = browser_requests;
        server.clis = Arc::new(NoClis);
        server.serve(hear)
    });
    /// The Server's words, each read held back by `FERRITE_FIXTURE_LINK_DELAY_MS`
    /// when a run sets it: a slow link, which shows a test that acts on
    /// the window before the window has what the Server said.
    struct Slow(link::Stream, Option<Duration>);
    impl io::Read for Slow {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(delay) = self.1 {
                std::thread::sleep(delay);
            }
            self.0.read(buf)
        }
    }
    let delay = std::env::var("FERRITE_FIXTURE_LINK_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(Duration::from_millis);
    Ok(Box::new(move || {
        let stream = link::connect(&address)?;
        Ok(ferrite_core::machine::Tunnel {
            from: Box::new(Slow(link::TryClone::try_clone(&stream)?, delay)),
            to: Box::new(Upload(stream)),
            ended: Box::new(|| None),
        })
    }))
}

/// The Threads whose Panes were open when the last Server stopped — after
/// a crash, a reboot or a restart — which resume without a window. A store
/// from before open-state persistence falls back once to its most recently
/// used Thread, creation order breaking ties; an intentionally all-parked
/// store opens none, and a window offers a Draft instead (#29).
fn launch_threads(store: &Store) -> Vec<ThreadId> {
    if store.tracks_open_state() {
        return store.open_threads().unwrap_or_default();
    }
    store
        .thread_ids()
        .unwrap_or_default()
        .into_iter()
        .max_by_key(|thread| (store.last_used(*thread), *thread))
        .into_iter()
        .collect()
}

/// Reopen each Thread with nothing running in it (ADR 0032, 0018). No
/// window is attached yet. Each log is read and replayed on a thread of its
/// own, as many at once as there are cores, and taken in in launch order,
/// the roster's: only the Threads being read are held whole, and each is
/// let go to its digest as soon as it is taken in. The Server serves once
/// every one is, so whoever asks meanwhile waits and is answered about all
/// of them.
fn revive_launch(engine: &mut Engine, threads: Vec<ThreadId>) {
    engine.set_watched(BTreeSet::new());
    let at_once = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut threads = threads.into_iter();
    let mut reading = VecDeque::new();
    loop {
        let room = at_once - reading.len();
        let next = threads.by_ref().take(room);
        reading.extend(next.map(|thread| (thread, engine.reopen_later(thread).map(Reopen::begin))));
        let Some((thread, read)) = reading.pop_front() else {
            return;
        };
        let read = read.and_then(|read| {
            read.recv()
                .unwrap_or_else(|_| Err(LoadError::Io(io::Error::other("its read panicked"))))
        });
        if let Err(error) = read.and_then(|reopened| engine.take_unwatched(reopened)) {
            ferrite_core::log!("thread {thread} could not be revived: {error:?}");
        }
        // Nobody to tell: a window attaching reads the snapshot.
        drop(engine.take_messages());
    }
}

struct Client {
    connection: Connection,
    /// Said hello in a generation this Server speaks.
    welcomed: bool,
    renders_visuals: bool,
    browser_capable: bool,
    browser_dispatch: bool,
    /// A `ferrite --headless` window: the `window.*` actions are its.
    driven: bool,
    watching: BTreeSet<ThreadId>,
}

/// A file search a Session is answering: who asked, in which command.
type Search = (
    ClientId,
    u64,
    Receiver<io::Result<Vec<ferrite_core::prompt_files::FileSuggestion>>>,
);

/// A browser capture's image read off the pump: who asked, in which
/// command, and the reply it makes.
type Read = (ClientId, u64, Receiver<Result<Option<Done>, WireError>>);

/// An API request answered off the pump: who asked, under which id, and
/// the reply.
type ApiRead = (
    ferrite_engine::api::CallerId,
    String,
    Receiver<Result<serde_json::Value, ferrite_engine::api::ApiError>>,
);

/// The doorbell as the pump hears it. Rung past what a pass saw as it
/// began, it ends the pump's next sleep with a [`Heard::Rang`] on the
/// channel the clients' words come on.
struct Bell {
    seen: u64,
    waker: Waker,
}

impl Bell {
    fn new(heard: mpsc::Sender<Heard>) -> Self {
        Self {
            seen: doorbell::rung(),
            waker: Arc::new(Rang(heard)).into(),
        }
    }

    /// Whether it rang since the last pass began. If not, its next ring
    /// wakes the pump.
    fn rang(&self) -> bool {
        std::pin::pin!(doorbell::rung_past(self.seen, Hears::AnyThread))
            .poll(&mut Context::from_waker(&self.waker))
            .is_ready()
    }

    /// A pass begins: a ring from here on is for the next one.
    fn pass(&mut self) {
        self.seen = doorbell::rung();
    }
}

struct Rang(mpsc::Sender<Heard>);

impl Wake for Rang {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(Heard::Rang);
    }
}

struct Server {
    engine: Engine,
    info: ServerInfo,
    id: ServerId,
    clients: BTreeMap<ClientId, Client>,
    /// Each window's newest command whose folders are looked at first: over
    /// once that is carried out, though the window closed.
    looking: BTreeMap<ClientId, Receipt>,
    /// Each watched open Thread's recent inputs, for a client that
    /// reconnects. A Thread no client has watched has none: nobody holds a
    /// `seq` to resume from, so a boot's replay never fills one.
    rings: HashMap<ThreadId, Ring>,
    /// The pending Decisions the clients were told of.
    decisions: BTreeSet<(ThreadId, WireHandle)>,
    /// What the Engine was last told the windows watch (`tell_watched`).
    told_watched: Option<BTreeSet<ThreadId>>,
    /// Who answered each of them that an answer was delivered for.
    answered: BTreeMap<(ThreadId, WireHandle), ClientId>,
    renders: render::Renders,
    drives: drive::Drives,
    browser: ferrite_core::browser::Service,
    browser_requests: ferrite_core::browser::Requests,
    browser_disk: browser::Disk,
    browser_write: Option<browser::Write>,
    browser_captures: Vec<browser::CaptureWrite>,
    browser_changes: std::collections::VecDeque<(ClientId, Option<u64>, Op)>,
    browser_pending: BTreeMap<u64, browser::Pending>,
    browser_next: u64,
    browser_uncertain: BTreeMap<ThreadId, ferrite_core::browser::Lease>,
    browser_observed:
        BTreeMap<ThreadId, (ferrite_core::browser::Document, u64, ferrite_core::browser::Observation)>,
    searches: Vec<Search>,
    /// What waits for the disk to have what it relies on, or for its Thread
    /// to be open (`once_saved`), in the order it came.
    unsaved: Vec<(Vec<Receipt>, Box<dyn FnOnce(&mut Server, Saved)>)>,
    reads: Vec<Read>,
    /// The pump's own channel: what is answered off the pump is heard on
    /// it, and replied to at once.
    heard: mpsc::Sender<Heard>,
    /// No connection can reach this Server any more: it ends, so a window
    /// starts one that listens.
    deaf: bool,
    attachments: HashMap<ClientId, Arc<Mutex<ferrite_core::attachment_transfer::Session>>>,
    usage_history: usage_history::History,
    trees: HashMap<ClientId, tree::Lane>,
    changes_watched: Arc<ferrite_core::changes::Watches>,
    /// What its past Threads say, while a window searches them (ADR 0060).
    said: Arc<ferrite_engine::store::Said>,
    api_reads: Vec<ApiRead>,
    /// First sends still starting, by the tag the Engine knows them by:
    /// who asked, in which command.
    starting: HashMap<DraftId, (ClientId, u64)>,
    next_start: u64,
    swept: Instant,
    defaults: Arc<Mutex<SessionDefaults>>,
    settings_dir: PathBuf,
    /// `stop` was asked for: at once, or once every agent is idle.
    stopping: Option<When>,
    /// When it stops whatever is under way (`stops`).
    stops_by: Option<Instant>,
    /// `restart` was asked for, likewise, and how far it has come.
    restart: Option<handoff::Restart>,
    /// How long a restart that is due waits for every Thread to be frozen,
    /// and a stop for what is under way
    /// ([`handoff::QUIESCE`], or a test's).
    quiesce: Duration,
    /// This process among every Server's (`welcome`): a restart that hands
    /// the boot on keeps the boot and changes this.
    instance: String,
    /// When this process started serving: a window reads from it which
    /// build it runs, since its boot may have started in another.
    started: Instant,
    /// Where every Session's tools are bound: a restart hurries the ones
    /// that wait.
    tools: Tools,
    /// The automation API's connections, waits and subscriptions.
    api: Api,
    /// What takes the API's connections, where it listens: a restart stops
    /// it while it hands over.
    accepting: Option<ferrite_engine::api::Accepting>,
    /// The operator's Provider, for a `thread.start` that names none.
    default_provider: Provider,
    /// How this Server starts its successor (`handoff::relaunch`; a
    /// test's own).
    relaunch: Box<handoff::Relaunch>,
    /// The self-hosted forges a review's pull request is read from.
    forge: ferrite_reviewr::config::PluginConfig,
    /// Every Project's Factory (ADR 0037), stepped once a pass.
    factory: ferrite_engine::factory::Factory,
    /// Who waits to hear what a deleted Task's worktree, by its path, left
    /// behind.
    deletions: HashMap<PathBuf, factory::Deleted>,
    /// How many Workers each Task has asked for since boot: only the last
    /// one asked for is opened.
    hires: HashMap<String, u64>,
    /// Who said something to a Coordinator that is being started, until the
    /// disk has its Thread.
    hails: BTreeMap<ProjectId, Vec<(ferrite_engine::api::CallerId, String)>>,
    /// The board revision the windows were last told.
    told_factory: Option<u64>,
    /// Task alerts held until the board that shows them goes, so a window
    /// never hears one before its Task is in that state.
    task_alerts: Vec<ServerMessage>,
    /// The Archive's revision the windows were last sent.
    told_archive: Option<u64>,
    /// What a one-off Task's Worker runs on: the operator's defaults.
    factory_agent: ferrite_core::factory_board::Agent,
    /// The settings each Coordinator's Session was last tuned to (#224),
    /// so one it refused is not tried again every pass.
    coordinators_tuned: std::collections::BTreeMap<ferrite_core::ThreadId, ferrite_core::factory_board::Agent>,
    /// What the Factory's GitHub starts are read through (#225): the
    /// operator's `gh`, or a test's scripted reader.
    github: Arc<dyn GitHub>,
    /// The provider CLIs this machine has, as a window asks after them
    /// (`Op::Cli`): the machine's own, or a test's scripted ones.
    clis: Arc<dyn Clis>,
    /// The sign-ins of this machine's CLIs running for a window (ADR 0051).
    sign_ins: Vec<sign_in::Running>,
    /// The accounts this machine holds (ADR 0055), whose tokens its
    /// Sessions' spawner reads.
    held: Arc<accounts::Accounts>,
    /// The places on the self-hosted servers this machine is home to
    /// (ADR 0057).
    places: places::Places,
    /// Where each server this machine rests stood when windows were last
    /// told (ADR 0058).
    resting: std::collections::BTreeMap<ferrite_core::endpoint::EndpointName, places::Standing>,
    /// An account being added for a window: `claude setup-token` running.
    adding: Option<accounts::Adding>,
    /// GitHub reads still out.
    github_reads: Vec<github::Reading>,
    /// Task PR head reads still out (#223).
    head_reads: Vec<github::HeadReading>,
    /// Each Project root's skills per Provider, as the Server last listed
    /// them and when (`None`: it could not), for a Workflow's check (G7).
    skills_seen: Vec<factory::SkillsSeen>,
    /// The Server's wall clock, in milliseconds (the Factory's, the PR
    /// watcher's, and the welcome's `now_ms`): a test passes its own.
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// The PR watcher (ADR 0046).
    watcher: pr_watch::Watcher,
    /// Each open Thread's branch, for the windows on other computers.
    checkouts: checkouts::Checkouts,
    /// Server wakes waiting for their Thread.
    wakes: wake::Wakes,
    /// The Delegates this Server follows (ADR 0047), through its client
    /// of the saved machines: the machines' own, or a test's.
    delegation: delegates::Delegation,
    /// Ephemeral hosted remote subagent Sessions and pending MCP tool calls.
    subagents: subagents::SubagentRuntime,
    /// This computer's load.
    loads: machine_load::Loads,
    /// Holds this computer awake while its agents work.
    keep_awake: keep_awake::KeepAwake,
    /// How long the pump sleeps when nothing wakes it: [`PACE`], or a
    /// test's.
    pace: Pace,
    /// How many passes the pump has run, for a test to count.
    #[cfg(test)]
    passes: Arc<std::sync::atomic::AtomicUsize>,
    /// It plays a Server from before Endpoints: its welcome does not say
    /// `Capability::Endpoints`, nor its `identity.get` `endpoints`.
    #[cfg(test)]
    before_endpoints: bool,
}

/// How an act the disk refused is refused to whoever asked for it.
trait Refusal: 'static {
    fn of_disk(why: impl ToString) -> Self;
}

impl Refusal for WireError {
    fn of_disk(why: impl ToString) -> Self {
        failed(why)
    }
}

impl Refusal for ApiError {
    fn of_disk(why: impl ToString) -> Self {
        ApiError::new(Code::Failed, why.to_string())
    }
}

impl Refusal for String {
    fn of_disk(why: impl ToString) -> Self {
        why.to_string()
    }
}

impl Server {
    fn new(
        engine: Engine,
        info: ServerInfo,
        id: ServerId,
        renders: render::Renders,
        defaults: Arc<Mutex<SessionDefaults>>,
        settings_dir: PathBuf,
        heard: mpsc::Sender<Heard>,
    ) -> Self {
        let browser = browser::load(engine.store());
        let browser_disk = browser::Disk::new(engine.store().clone());
        let factory = factory::load(engine.store());
        let tools = Tools::new(heard.clone());
        let usage_history = usage_history::History::new(engine.store().dir(), usage_history::roots());
        // A machine run for a test keeps no token in the operator's
        // credential store: `run` gives the system's.
        let held = Arc::new(accounts::Accounts::open(engine.store().documents(), &settings_dir, accounts::Vault::Files, id.clone()));
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| ferrite_core::clock::now().timestamp_millis());
        Self {
            engine,
            info,
            id,
            clients: BTreeMap::new(),
            rings: HashMap::new(),
            decisions: BTreeSet::new(),
            told_watched: None,
            answered: BTreeMap::new(),
            renders,
            drives: Default::default(),
            browser,
            browser_disk,
            browser_write: None,
            browser_captures: Vec::new(),
            browser_changes: Default::default(),
            browser_requests: Default::default(),
            browser_pending: BTreeMap::new(),
            browser_next: 0,
            browser_uncertain: BTreeMap::new(),
            browser_observed: BTreeMap::new(),
            searches: Vec::new(),
            looking: BTreeMap::new(),
            unsaved: Vec::new(),
            reads: Vec::new(),
            heard,
            deaf: false,
            attachments: HashMap::new(),
            usage_history,
            trees: HashMap::new(),
            changes_watched: Default::default(),
            said: Default::default(),
            api_reads: Vec::new(),
            starting: HashMap::new(),
            next_start: 0,
            swept: Instant::now(),
            defaults,
            stopping: None,
            stops_by: None,
            restart: None,
            quiesce: handoff::QUIESCE,
            instance: handoff::instance(),
            started: ferrite_core::clock::instant(),
            tools,
            api: Api::default(),
            accepting: None,
            default_provider: Provider::Claude,
            relaunch: Box::new(handoff::relaunch),
            forge: Default::default(),
            factory,
            deletions: HashMap::new(),
            hires: HashMap::new(),
            hails: BTreeMap::new(),
            told_factory: None,
            task_alerts: Vec::new(),
            told_archive: None,
            factory_agent: factory::default_agent(&Settings::default()),
            coordinators_tuned: Default::default(),
            github: Arc::new(Gh),
            clis: Arc::new(Host),
            sign_ins: Vec::new(),
            places: places::Places::hosted(Arc::clone(&held), &settings_dir, Arc::new(ferrite_core::clock::instant)),
            resting: Default::default(),
            held,
            adding: None,
            github_reads: Vec::new(),
            head_reads: Vec::new(),
            skills_seen: Vec::new(),
            clock,
            watcher: Default::default(),
            checkouts: Default::default(),
            wakes: Default::default(),
            delegation: delegates::Delegation::new(Arc::new(peers::Peers::new(settings_dir.clone()))),
            subagents: Default::default(),
            settings_dir,
            // Nor does it read the operator's computer.
            loads: machine_load::Loads::new(Box::new(|_| ferrite_core::machine_load::MachineLoad::default().judged())),
            // Nor does it hold the operator's computer awake.
            keep_awake: keep_awake::KeepAwake::new(Box::new(|| Err(io::Error::other("a test's machine")))),
            pace: PACE,
            #[cfg(test)]
            passes: Arc::default(),
            #[cfg(test)]
            before_endpoints: false,
        }
    }

    fn serve(mut self, hear: Receiver<Heard>) -> i32 {
        ferrite_core::spawn::serve_the_operator();
        self.accounts_to_engine();
        let _pump = pump::serving();
        let mut bell = Bell::new(self.heard.clone());
        let mut wait = self.pace.busy;
        loop {
            let woken = bell.rang()
                || match hear.recv_timeout(wait) {
                    Ok(heard) => {
                        #[cfg(any(test, feature = "test-support"))]
                        let _pass = ferrite_core::disk::slow::call(ferrite_core::disk::slow::Call::Pass);
                        self.hear(heard);
                        true
                    }
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => {
                        self.deaf = true;
                        true
                    }
                };
            bell.pass();
            #[cfg(any(test, feature = "test-support"))]
            let _pass = ferrite_core::disk::slow::call(ferrite_core::disk::slow::Call::Pass);
            #[cfg(test)]
            self.passes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            for _ in 1..INTAKE_BATCH {
                let Ok(heard) = hear.try_recv() else {
                    break;
                };
                self.hear(heard);
            }
            if self.deaf {
                ferrite_core::log!("server: the listener stopped");
                self.stop();
                return 1;
            }
            self.engine.settle_saves();
            self.factory.settle(self.now_ms());
            self.answer_saved();
            self.tell_watched();
            for (thread, branch) in self.checkouts.answered() {
                self.engine.set_branch(thread, branch);
            }
            let moved = !self.engine.pump().is_empty();
            wait = if woken || moved {
                self.pace.busy
            } else {
                self.pace.idle
            };
            self.step_factory();
            self.serve_pr_watches();
            self.serve_delegates();
            self.serve_subagents();
            self.serve_wakes();
            let at_work = self.at_work();
            self.keep_awake.step(at_work);
            self.warn_expiring();
            self.warn_of_load();
            self.places.rest();
            self.tell_resting();
            if self.swept.elapsed() >= SWEEP_INTERVAL {
                self.swept = Instant::now();
                self.engine.sweep();
                if self.clients.values().any(|client| client.welcomed) {
                    self.checkouts.look(self.engine.checkouts());
                }
                for uploads in self.attachments.values() {
                    if let Ok(mut uploads) = uploads.try_lock() { uploads.expire(); }
                }
                self.changes_watched.expire();
                self.said.expire();
            }
            self.answer_bootstraps();
            self.answer_searches();
            self.answer_reads();
            self.answer_api_reads();
            self.answer_browser_disk();
            self.forward_renders();
            self.forward_browser_requests();
            self.broadcast();
            self.api.pump(&self.engine);
            if let Some(why) = self.stops() {
                ferrite_core::log!("server: stopping: {why}");
                self.stop();
                return 0;
            }
            if let Some(code) = self.serve_restart() {
                return code;
            }
        }
    }

    fn hear(&mut self, heard: Heard) {
        match heard {
            Heard::Joined(id, connection) => {
                self.clients.insert(
                    id,
                    Client {
                        connection,
                        welcomed: false,
                        renders_visuals: false,
                        browser_capable: false,
                        browser_dispatch: false,
                        driven: false,
                        watching: BTreeSet::new(),
                    },
                );
            }
            Heard::Gone(id) => self.gone(id),
            Heard::Message(id, message) => self.message(id, message),
            Heard::Api(heard) => self.api_heard(heard),
            Heard::Answered(id, request, answer) => self.answered(id, request, answer),
            Heard::Stopped => self.deaf = true,
            Heard::Rang => {}
        }
    }

    fn message(&mut self, id: ClientId, message: ClientMessage) {
        let runs_endpoints = self.runs_endpoints();
        let Some(client) = self.clients.get_mut(&id) else {
            // Its window closed while this waited its turn.
            if matches!(&message, ClientMessage::Command(Command { op, .. }) if op.outlives_its_window()) {
                self.message_once_looked(id, message);
            }
            return;
        };
        if !client.welcomed {
            if let ClientMessage::Hello {
                generation,
                capabilities,
                history,
                ..
            } = message
            {
                let now = ferrite_core::clock::instant();
                let mut welcome = protocol::welcome(
                    generation,
                    self.info.clone(),
                    self.engine.boot_id().into(),
                    protocol::ms_since(now, self.engine.boot()),
                    self.id.clone(),
                    (self.clock)(),
                    self.instance.clone(),
                    protocol::ms_since(now, self.started),
                );
                if let ServerMessage::Welcome { capabilities: ours, error, .. } = &mut welcome {
                    ours.retain(|said| runs_endpoints || *said != Capability::Endpoints);
                    if error.is_none() {
                        *error = HistoryShape::refusal(history, &capabilities);
                    }
                }
                let accepted = !matches!(welcome, ServerMessage::Welcome { error: Some(_), .. });
                let _ = client.connection.send(welcome);
                if accepted {
                    // What is already published goes to the others: this
                    // client's stream starts with its snapshot.
                    self.broadcast();
                    let Some(client) = self.clients.get_mut(&id) else {
                        return;
                    };
                    client.welcomed = true;
                    client.renders_visuals = capabilities.contains(&Capability::RenderVisual);
                    client.browser_capable =
                        capabilities.contains(&Capability::ConversationBrowser);
                    client.browser_dispatch = capabilities.contains(&Capability::BrowserDispatch);
                    client.driven = capabilities.contains(&Capability::Driven);
                    let mut snapshot = self.engine.snapshot();
                    // It watches nothing yet.
                    snapshot.threads = snapshot
                        .threads
                        .into_iter()
                        .map(protocol::ThreadState::unwatched)
                        .collect();
                    snapshot.factory = Some(self.factory.board());
                    self.send(id, ServerMessage::Snapshot(snapshot));
                    let held = self.held_now();
                    self.send(id, held);
                }
            }
            return;
        }
        self.message_once_looked(id, message);
    }

    /// Take a welcomed client's `message` once the folders it names were
    /// looked at.
    fn message_once_looked(&mut self, id: ClientId, message: ClientMessage) {
        let ClientMessage::Command(Command { op, .. }) = &message else {
            return self.message_in_turn(id, message, None);
        };
        self.looking.retain(|_, looking| looking.poll().is_none());
        let folders = folders(op);
        // Starts and Projects are taken in the order they are asked for,
        // and a start before what cancels it.
        if !folders.is_empty() || matches!(op, Op::CancelBootstrap { .. } | Op::Project { .. }) {
            if let Some(looking) = self.looking.get(&id).cloned() {
                return self.once_saved(vec![looking], move |server, _| server.message(id, message));
            }
        }
        if folders.is_empty() {
            return self.message_in_turn(id, message, None);
        }
        let (done, looking) = Settles::pending();
        self.looking.insert(id, looking);
        self.knowing(folders, move |server| server.message_in_turn(id, message, Some(done)));
    }

    /// Take a welcomed client's `message` once what it waits behind is over,
    /// and settle `done`.
    fn message_in_turn(&mut self, id: ClientId, message: ClientMessage, done: Option<Settles>) {
        // What is asked of a Thread being read waits its turn behind that.
        let turn = match &message {
            ClientMessage::Watch { thread, .. } => {
                self.engine.ready(*thread).or_else(|| self.engine.untold(*thread))
            }
            ClientMessage::Unwatch { thread } => self.engine.waits_for(*thread),
            ClientMessage::ReadHistory { thread, .. } => self.engine.untold(*thread),
            ClientMessage::Command(command) => self.engine.ready_for(&command.op),
            _ => None,
        };
        if let Some(turn) = turn {
            self.once_saved(vec![turn], move |server, _| {
                drop(done);
                server.message(id, message);
            });
            return;
        }
        match message {
            ClientMessage::Watch { thread, resume } => self.watch(id, thread, resume),
            ClientMessage::Unwatch { thread } => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.watching.remove(&thread);
                }
            }
            ClientMessage::ReadHistory { thread, question } => {
                let Some(client) = self.clients.get(&id) else {
                    return;
                };
                match client.connection.owe(thread, Some(question.number())) {
                    Ok(owed) => self.engine.answer_window(thread, question, owed),
                    Err(Lagged) => self.lagged(id),
                }
            }
            ClientMessage::Command(command) => self.command(id, command),
            ClientMessage::BrowserReply {
                request,
                boot_id,
                thread,
                owner,
                document,
                revision,
                outcome,
            } => {
                self.answer_browser(id, request, boot_id.as_deref(), thread, owner, document, revision, outcome);
            }
            ClientMessage::BrowserPage {
                thread,
                owner,
                page,
            } => {
                // Kept for older window peers; new windows synchronously ACK
                // the document generation through Op::BrowserPage.
                if self.browser_write.is_some() {
                    self.browser_changes.push_back((
                        id,
                        None,
                        Op::BrowserPage {
                            thread,
                            owner,
                            page,
                        },
                    ));
                } else {
                    let _ = self.browser_page(id, thread, owner, page);
                }
            }
            ClientMessage::Rendered {
                request,
                png,
                error,
            } => self.renders.answer(request, png, error),
            ClientMessage::Driven { request, ok, error } => self.driven(id, request, ok, error),
            ClientMessage::Hello { .. } | ClientMessage::Unknown => {}
        }
    }

    /// Stream a Thread to a client: from the ring when it resumes this boot
    /// within it, otherwise what opens it first, which waits in its place
    /// until that is read off the log.
    fn watch(&mut self, id: ClientId, thread: ThreadId, resume: Option<protocol::Resume>) {
        self.broadcast();
        let missed = resume
            .filter(|resume| resume.boot_id == self.engine.boot_id())
            .and_then(|resume| self.rings.get(&thread)?.since(resume.after));
        match missed {
            Some(missed) => {
                for message in missed {
                    self.send(id, message);
                }
            }
            None => {
                let Some(client) = self.clients.get(&id) else {
                    return;
                };
                let Ok(owed) = client.connection.owe(thread, None) else {
                    self.lagged(id);
                    return;
                };
                let Some(seq) = self.engine.open_for_window(thread, owed) else {
                    return;
                };
                self.rings.entry(thread).or_insert_with(|| Ring::after(seq));
            }
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.watching.insert(thread);
        }
        if let Some(whole) = self.engine.published_thread(thread) {
            self.send(id, whole);
        }
        self.publish_browser(thread, None);
    }

    fn command(&mut self, id: ClientId, Command { id: request, op }: Command) {
        let sent = Sent::of(&op);
        let act = self.owing(|server| server.carry_out_command(id, request, op));
        if let Some(act) = act.transpose() {
            self.answer(act, move |server, executed| {
                let executed = sent.answer(&server.engine, executed);
                server.reply(id, request, executed);
            });
        }
    }

    /// Carry out a window's `op`: what it gives, or none where it answers
    /// `request` itself once it knows.
    fn carry_out_command(&mut self, id: ClientId, request: u64, op: Op) -> Option<Result<Option<Done>, WireError>> {
        if self.browser_write.is_some()
            && matches!(
                &op,
                Op::Browser { .. }
                    | Op::BrowserPage { .. }
                    | Op::BrowserProtect { .. }
                    | Op::BrowserReclaim { .. }
                    | Op::BrowserReclaimed { .. }
            )
        {
            self.browser_changes.push_back((id, Some(request), op));
            return None;
        }
        let executed = match &op {
            Op::BrowserDispatch { request, boot_id, thread, owner, document, revision } => {
                self.dispatch_browser(id, *request, boot_id, *thread, *owner, *document, *revision)
            }
            Op::BrowserCapture {
                thread,
                owner,
                lease,
                capture,
                png,
            } => self.browser_capture(id, request, *thread, *owner, *lease, capture.clone(), png.as_ref()),
            Op::BrowserCaptureImage { thread, hash } => {
                self.browser_capture_image(id, request, *thread, hash)
            }
            Op::BrowserProtect {
                thread,
                owner,
                document,
                protection,
            } => self.browser_owned(id, *thread, *owner).and_then(|_| {
                let lease = self
                    .browser
                    .protect(*thread, *owner, *document, *protection)
                    .map_err(failed)?;
                self.publish_browser(*thread, None);
                Ok(Some(Done::BrowserProtection { lease }))
            }),
            Op::BrowserRelease {
                thread,
                owner,
                lease,
            } => self.browser_owned(id, *thread, *owner).and_then(|_| {
                if let Some(capture) = self.browser_captures.iter_mut().find(|capture| {
                    capture.thread == *thread && capture.owner == *owner && capture.lease == *lease
                }) {
                    capture.release = true;
                } else {
                    self.browser
                        .release(*thread, *owner, *lease)
                        .map_err(failed)?;
                }
                self.publish_browser(*thread, None);
                Ok(None)
            }),
            Op::BrowserReclaim {
                thread,
                owner,
                document,
            } => self.browser_owned(id, *thread, *owner).and_then(|_| {
                let lease = self
                    .browser
                    .begin_reclaim(*thread, *owner, *document)
                    .map_err(failed)?;
                Ok(Some(Done::BrowserReclaim { lease }))
            }),
            Op::BrowserReclaimed {
                thread,
                owner,
                lease,
                released,
            } => self.browser_owned(id, *thread, *owner).and_then(|_| {
                let state = self
                    .browser
                    .finish_reclaim(*thread, *owner, *lease, *released)
                    .map_err(failed)?;
                self.publish_browser(*thread, None);
                Ok(Some(Done::Browser { state }))
            }),
            Op::BrowserPage {
                thread,
                owner,
                page,
            } => self.browser_page(id, *thread, *owner, page.clone()),
            Op::BrowserSettled {
                thread,
                owner,
                document,
                revision,
            } => self.browser_owned(id, *thread, *owner).and_then(|_| {
                if self
                    .browser
                    .operator_settled(*thread, *owner, *document, *revision)
                    .map_err(failed)?
                {
                    self.browser_observed.remove(thread);
                    self.publish_browser(*thread, None);
                }
                Ok(None)
            }),
            Op::BrowserInput {
                thread,
                owner,
                document,
            } => self.browser_owned(id, *thread, *owner).and_then(|_| {
                let revision = self
                    .browser
                    .operator_input(*thread, *owner, *document)
                    .map_err(failed)?;
                self.browser_observed.remove(thread);
                self.publish_browser(*thread, None);
                Ok(Some(Done::BrowserInput { revision }))
            }),
            Op::BrowserAttach { thread } => self.attach_browser(id, *thread),
            Op::Browser { thread, action } => self.browser_action(id, *thread, action.clone()),
            Op::ServerDefaults { set } => {
                let applies = set.is_some();
                self.settings_in_turn(set.clone(), move |server, settings| {
                    let defaults = settings.map_err(failed).map(|settings| {
                        if applies {
                            server.apply_settings(&settings);
                        }
                        Some(Done::ServerDefaults { defaults: settings.server_defaults() })
                    });
                    server.reply(id, request, defaults);
                });
                return None;
            }
            Op::Cli { action } => {
                self.cli(id, request, action);
                return None;
            }
            Op::SignIn { provider, step } => {
                self.sign_in(id, request, *provider, step);
                return None;
            }
            Op::Accounts { step } => {
                self.accounts(id, request, step);
                return None;
            }
            Op::SettingsChanged => {
                self.settings_in_turn(None, move |server, settings| {
                    let applied = settings.map(|settings| server.apply_settings(&settings));
                    server.reply(id, request, applied.map(|()| None).map_err(failed));
                });
                return None;
            }
            Op::SearchFiles { thread, query } => match self.engine.search_files(*thread, query) {
                Ok(answer) => {
                    self.searches.push((id, request, answer));
                    return None;
                }
                Err(error) => Err(failed(error)),
            },
            Op::ListRepo { project } => match self.engine.registry().project(*project) {
                Some(project) => {
                    let root = project.root.clone();
                    self.read_off_pump(id, request, move || {
                        Ok(Some(ferrite_core::git_read::repo_listing(&root).into()))
                    });
                    return None;
                }
                None => Err(failed("no such Project")),
            },
            Op::MachineLoad => {
                let load = self.loads.ask(self.load_subject(false));
                self.read_off_pump(id, request, move || {
                    let load = load.recv().map_err(failed)?;
                    Ok(Some(Done::MachineLoad { load }))
                });
                return None;
            }
            Op::Repositories => {
                let read = self.engine.repositories();
                self.read_off_pump(id, request, move || Ok(Some(read().into())));
                return None;
            }
            Op::ListCommands { provider, cwd } => match self.engine.discover_commands(*provider, cwd) {
                Some(listing) => {
                    self.read_off_pump(id, request, move || {
                        let commands = listing.recv().map_err(failed)?.map_err(failed)?;
                        Ok(Some(Done::Commands {
                            commands: commands.iter().map(Into::into).collect(),
                        }))
                    });
                    return None;
                }
                None => Err(failed("this server lists no commands")),
            },
            Op::ListSessions { cap } => {
                let roots = ferrite_core::session_file::default_roots();
                match self.engine.discover_sessions(roots, *cap) {
                    Some(listing) => {
                        self.read_off_pump(id, request, move || {
                            let found = listing.recv().map_err(failed)?.map_err(failed)?;
                            Ok(Some(Done::Sessions {
                                sessions: found.sessions.into_iter().map(Into::into).collect(),
                                roots: found.roots,
                            }))
                        });
                        return None;
                    }
                    None => Err(failed("this server lists no sessions")),
                }
            }
            Op::UsageHistory => Ok(Some(Done::UsageHistory { history: self.usage_history.count() })),
            Op::Import { path } => {
                let path = path.clone();
                let read = move || ferrite_engine::import::read(&path).map_err(failed);
                self.apart(read, move |server, session| {
                    let imported = server.owing(|server| session.and_then(|session| server.engine.import(session).map_err(failed)));
                    server.answer(imported, move |server, thread| {
                        server.reply(id, request, thread.map(|thread| Some(Done::Thread { thread })));
                    });
                });
                return None;
            }
            Op::Attachment { request: operation } => {
                if !self.attachments.contains_key(&id) && self.attachments.len() >= 16 {
                    return Some(Err(failed("Too many attachment transfers are active. Retry shortly.")));
                }
                let store = self.engine.store().dir().to_path_buf();
                let uploads = self.attachments.entry(id).or_insert_with(|| {
                    Arc::new(Mutex::new(ferrite_core::attachment_transfer::Session::new(store)))
                }).clone();
                let operation = operation.clone();
                self.read_off_pump(id, request, move || {
                    uploads.lock().map_err(|_| failed("Attachment worker stopped"))?
                        .execute(operation)
                        .map(|reply| Some(Done::Attachment { reply })).map_err(failed)
                });
                return None;
            }
            Op::Tree { request: operation } => {
                if !self.trees.contains_key(&id) && self.trees.len() >= tree::MOST {
                    return Some(Err(failed("Too many tree transfers are active. Retry shortly.")));
                }
                let heard = self.heard.clone();
                self.trees.entry(id).or_insert_with(|| tree::Lane::open(id, heard, self.settings_dir.clone())).ask(request, operation.clone());
                return None;
            }
            Op::Changes { request: operation } => {
                let (operation, watched) = (operation.clone(), self.changes_watched.clone());
                self.read_off_pump(id, request, move || {
                    ferrite_core::changes::execute(operation, &watched)
                        .map(|reply| Some(Done::Changes { reply })).map_err(failed)
                });
                return None;
            }
            Op::Search { request: asked } => {
                match asked.clone() {
                    ferrite_core::search::Request::Find { query } => {
                        let (said, store) = (self.said.clone(), self.engine.store().clone());
                        self.read_off_pump(id, request, move || {
                            let found = said.find(&store, &query).map_err(failed)?;
                            Ok(Some(Done::Search { reply: ferrite_core::search::Reply::Found(found) }))
                        });
                    }
                    ferrite_core::search::Request::Within { thread, subject, needle } => {
                        let rows = self.engine.find_within(id, thread, subject, needle, |rows| rows);
                        self.read_off_pump(id, request, move || {
                            let rows = rows.recv().map_err(|_| failed("its history was closed"))?;
                            Ok(Some(Done::Search { reply: ferrite_core::search::Reply::Within(rows.map_err(failed)?) }))
                        });
                    }
                }
                return None;
            }
            Op::FileOperation { request: operation } => {
                let operation = operation.clone();
                self.read_off_pump(id, request, move || {
                    ferrite_core::file_operations::execute(operation)
                        .map(|reply| Some(Done::FileOperation { reply }))
                        .map_err(failed)
                });
                return None;
            }
            Op::ListDir { path } => {
                let path = path.clone();
                self.read_off_pump(id, request, move || {
                    ferrite_engine::workspace::list_dir(&path)
                        .map(|listing| Some(listing.into()))
                        .map_err(failed)
                });
                return None;
            }
            Op::ReviewDiff {
                path,
                scope,
                commit,
            } => match scope.read(commit.clone(), None) {
                Some(read) => {
                    let path = path.clone();
                    self.read_off_pump(id, request, move || {
                        ferrite_reviewr::ferrite::review(&path, &read)
                            .map(|files| {
                                Some(Done::Diff {
                                    text: ferrite_core::protocol::unified(&files),
                                })
                            })
                            .map_err(failed)
                    });
                    return None;
                }
                None => Err(failed("this server cannot read that scope")),
            },
            Op::ReviewRead {
                path,
                scope,
                commit,
                since,
            } => match scope.read(commit.clone(), since.clone()) {
                Some(read) => {
                    let path = path.clone();
                    self.read_off_pump(id, request, move || {
                        ferrite_reviewr::ferrite::review(&path, &read)
                            .map(|files| {
                                Some(Done::Review {
                                    files: files.into_iter().map(Into::into).collect(),
                                })
                            })
                            .map_err(failed)
                    });
                    return None;
                }
                None => Err(failed("this server cannot read that scope")),
            },
            Op::ListCommits { path } => {
                let path = path.clone();
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::ferrite::commits(&path)
                        .map(|commits| {
                            Some(Done::Commits {
                                commits: commits.into_iter().map(Into::into).collect(),
                            })
                        })
                        .map_err(failed)
                });
                return None;
            }
            Op::SearchRepo { path, query } => {
                let (path, query) = (path.clone(), query.clone());
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::ferrite::search(&path, &query)
                        .map(|results| Some(results.into()))
                        .map_err(failed)
                });
                return None;
            }
            Op::ReadTranscript { thread } => {
                let (store, thread) = (self.engine.store().clone(), *thread);
                self.read_off_pump(id, request, move || {
                    let text = store.full_history_text(thread).map_err(failed)?;
                    Ok(Some(Done::Text { text }))
                });
                return None;
            }
            Op::ReadRows { thread, subject, first, last } => {
                let rows = self.engine.read_rows(*thread, subject.clone(), *first..=*last, |page| page);
                self.read_off_pump(id, request, move || {
                    let page = rows.recv().map_err(|_| failed("its history was closed"))?;
                    Ok(Some(Done::Rows { page: Box::new(page.map_err(failed)?) }))
                });
                return None;
            }
            Op::ReadFile { path, file } => {
                let (path, file) = (path.clone(), file.clone());
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::ferrite::read_file(&path, &file)
                        .map(|text| Some(Done::Text { text }))
                        .map_err(|notice| failed(notice.message()))
                });
                return None;
            }
            Op::ReviewPullRequestDiff { path, number, url } => {
                let (path, number, url, forge) = (path.clone(), *number, url.clone(), self.forge.clone());
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::forge::diff_numbered(&path, &forge, number, url.as_deref())
                        .map(|files| Some(Done::Review {
                            files: files.into_iter().map(Into::into).collect(),
                        }))
                        .map_err(failed)
                });
                return None;
            }
            Op::ReviewPullRequest { path, number, url } => {
                let (path, number, url, forge) =
                    (path.clone(), *number, url.clone(), self.forge.clone());
                self.read_off_pump(id, request, move || {
                    let (view, noun) = match number {
                        Some(number) => {
                            ferrite_reviewr::ferrite::pull_request_numbered(&path, &forge, number, url.as_deref())
                        }
                        None => ferrite_reviewr::ferrite::pull_request(&path, &forge),
                    };
                    Ok(Some(
                        ferrite_core::protocol::ReviewPullRequest::of(view, noun).into(),
                    ))
                });
                return None;
            }
            Op::WritePullRequest { path, url, write } => {
                let (path, url, write) = (path.clone(), url.clone(), write.clone());
                self.read_off_pump(id, request, move || {
                    write.run(&path, &url)
                        .map(|()| Some(Done::Changed { changed: true }))
                        .map_err(failed)
                });
                return None;
            }
            Op::ReadCheckLog { path, url } => {
                let (path, url) = (path.clone(), url.clone());
                self.read_off_pump(id, request, move || {
                    ferrite_core::pull_request::failed_log(&path, &url)
                        .map(|log| Some(Done::CheckLog { log }))
                        .map_err(failed)
                });
                return None;
            }
            Op::ListPullRequests { path, filter } => {
                let (path, filter, forge) = (path.clone(), *filter, self.forge.clone());
                self.read_off_pump(id, request, move || {
                    let list = ferrite_reviewr::forge::list(&path, &forge, filter.into());
                    Ok(Some(
                        ferrite_core::protocol::ReviewPullRequests::of(list, "PR").into(),
                    ))
                });
                return None;
            }
            Op::ListFiles { path } => {
                let path = path.clone();
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::ferrite::all_files(&path)
                        .map(|entries| {
                            Some(Done::AllFiles {
                                entries: entries.into_iter().map(Into::into).collect(),
                            })
                        })
                        .map_err(failed)
                });
                return None;
            }
            Op::ListBases { path } => {
                let path = path.clone();
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::ferrite::bases(&path)
                        .map(|bases| Some(bases.into()))
                        .map_err(failed)
                });
                return None;
            }
            Op::PickBase { path, base } => {
                let (path, base) = (path.clone(), base.clone());
                self.read_off_pump(id, request, move || {
                    ferrite_reviewr::ferrite::pick_base(&path, &base)
                        .map(|()| Some(Done::Changed { changed: true }))
                        .map_err(failed)
                });
                return None;
            }
            Op::PullRequest { path } => {
                let path = path.clone();
                self.read_off_pump(id, request, move || {
                    Ok(Some(Done::PullRequest {
                        json: ferrite_engine::workspace::pr_view(&path).map_err(failed)?,
                    }))
                });
                return None;
            }
            Op::WatchPr {
                thread,
                url,
                watching: true,
            } => {
                return self.window_watch_pr(id, request, *thread, url);
            }
            Op::LocalServers { thread } => {
                let owner = self.engine.local_servers(*thread);
                self.read_off_pump(id, request, move || {
                    let servers = owner.servers().map_err(failed)?;
                    Ok(Some(Done::LocalServers { servers }))
                });
                return None;
            }
            // The operator's cancel is the agent's `delegate.cancel`.
            Op::CancelDelegate { thread, delegate } => self
                .api_delegate_cancel(
                    None,
                    &ferrite_engine::api::schema::DelegateCancelParams {
                        delegate: ferrite_engine::api::schema::DelegateParams {
                            thread: Some(*thread),
                            delegate: *delegate,
                        },
                        reason: None,
                    },
                )
                .map(|_| Some(Done::Changed { changed: true }))
                .map_err(|error| failed(error.message)),
            Op::Focused { .. } | Op::Composing { .. } => {
                self.engine.window_says(id, &op);
                Ok(None)
            }
            Op::Bootstrap { .. } => {
                self.next_start += 1;
                let tag = DraftId::new(self.next_start);
                match self.engine.bootstrap_command(tag, &op) {
                    Ok(thread) => {
                        self.starting.insert(tag, (id, request));
                        // Before the Thread's first state, so the window
                        // knows whose wait that state shows.
                        self.send(id, ServerMessage::Starting { request, thread });
                        self.broadcast();
                        return None;
                    }
                    Err(error) => Err(error),
                }
            }
            Op::CancelBootstrap { request: started } => {
                let tag = self
                    .starting
                    .iter()
                    .find(|(_, asked)| **asked == (id, *started))
                    .map(|(tag, _)| *tag);
                match tag {
                    Some(tag) => {
                        self.starting.remove(&tag);
                        let cancelled = self.engine.cancel_draft_start(tag);
                        self.reply(id, *started, Err(failed("the first send was cancelled")));
                        cancelled
                            .map(|changed| Some(Done::Changed { changed }))
                            .map_err(failed)
                    }
                    None => Ok(Some(Done::Changed { changed: false })),
                }
            }
            Op::Stop { when } => {
                self.stopping = Some(*when);
                Ok(None)
            }
            Op::Delete { thread } => {
                self.delete_thread(*thread, move |server, deleted| {
                    server.reply(id, request, deleted.map_err(factory::wire_error));
                });
                return None;
            }
            Op::Task { action: TaskAction::Delete { task } } => {
                self.delete_task(task.clone(), move |server, deleted| {
                    let deleted = deleted
                        .map(|kept| Some(Done::Deleted { kept }))
                        .map_err(factory::wire_error);
                    server.reply(id, request, deleted);
                });
                return None;
            }
            Op::Task { action } => self.task_command(action),
            Op::Workflow { action } => self.workflow_command(action),
            Op::Coordinator { action } => self.coordinator_command(action),
            Op::GitHub { ask } => {
                let github = Arc::clone(&self.github);
                let ask = ask.clone();
                self.read_off_pump(id, request, move || github::list(&*github, &ask));
                return None;
            }
            Op::Restart { when } => {
                let (when, executable) = (*when, self.info.executable.clone());
                self.apart(move || handoff::successor(&executable).map_err(failed), move |server, found| {
                    let asked = found.map(|_| {
                        server.ask_restart(when);
                        None
                    });
                    server.reply(id, request, asked);
                });
                return None;
            }
            op => {
                // A prompt sent again under its id was heard the first time.
                let again = match op {
                    Op::Send {
                        thread,
                        prompt_id: Some(prompt),
                        ..
                    }
                    | Op::Queue {
                        thread,
                        prompt_id: Some(prompt),
                        ..
                    } => self.engine.took_prompt(*thread, prompt),
                    _ => false,
                };
                let executed = self.engine.execute(op);
                match (op, &executed) {
                    (Op::Answer { thread, handle, .. }, Ok(_)) => {
                        self.answered.insert((*thread, handle.clone()), id);
                    }
                    (Op::Send { thread, text, .. } | Op::Queue { thread, text, .. }, Ok(_))
                        if !again =>
                    {
                        self.heard_operator(*thread, text);
                    }
                    _ => {}
                }
                executed
            }
        };
        if executed.is_ok() {
            if matches!(&op, Op::Browser { .. } | Op::BrowserPage { .. }) {
                if let Some(write) = &mut self.browser_write {
                    write.reply = browser::Reply::Window(id, request);
                    return None;
                }
            }
            if matches!(
                &op,
                Op::BrowserCapture { .. } | Op::BrowserCaptureImage { .. }
            ) {
                return None;
            }
        }
        Some(executed)
    }

    fn reply(&mut self, id: ClientId, request: u64, executed: Result<Option<Done>, WireError>) {
        let (ok, error) = match executed {
            Ok(done) => (done, None),
            Err(error) => (None, Some(error)),
        };
        // What the command changed goes out before its reply.
        self.broadcast();
        self.send(
            id,
            ServerMessage::Reply {
                id: request,
                ok,
                error,
            },
        );
    }

    /// Run `then` with this machine's `settings.json`, with `set` written
    /// to it first, once the disk has it. A window writes the file too, so
    /// it is read in its turn, never from memory.
    fn settings_in_turn(
        &mut self,
        set: Option<ServerDefaults>,
        then: impl FnOnce(&mut Self, Result<Settings, String>) + 'static,
    ) {
        let (read, settings) = mpsc::channel();
        let edit = Change::Edit(Box::new(move |bytes| {
            let mut settings = bytes.map_or_else(|| Ok(Settings::default()), |bytes| Settings::parse(&bytes))?;
            let change = match set {
                Some(defaults) => {
                    settings.set_server_defaults(defaults);
                    Change::Whole(settings.to_bytes()?)
                }
                None => Change::Nothing,
            };
            let _ = read.send(settings);
            Ok(change)
        }));
        let path = self.settings_dir.join(Settings::FILE);
        match self.engine.store().documents().promise(path, edit, Vec::new()) {
            Ok(receipt) => self.once_saved(vec![receipt], move |server, saved| {
                then(server, saved.map(|()| settings.recv().expect("it was read before it was saved")));
            }),
            Err(error) => then(self, Err(error.to_string())),
        }
    }

    /// Run `then` on the pump once every one of `receipts` is over: at once
    /// when there are none.
    fn once_saved(&mut self, receipts: Vec<Receipt>, then: impl FnOnce(&mut Self, Saved) + 'static) {
        match poll_all(&receipts) {
            Some(saved) => then(self, saved),
            None => self.unsaved.push((receipts, Box::new(then))),
        }
    }

    /// Run `work` on a thread of its own, then `then` on the pump with what
    /// it gave.
    fn apart<T: Send + 'static, E: Refusal + Send>(
        &mut self,
        work: impl FnOnce() -> Result<T, E> + Send + 'static,
        then: impl FnOnce(&mut Self, Result<T, E>) + 'static,
    ) {
        let (told, given) = mpsc::channel();
        let over = Receipt::of(move || {
            let _ = told.send(work());
            Ok(())
        });
        self.once_saved(vec![over], move |server, over| {
            let given = over
                .map_err(E::of_disk)
                .and_then(|()| given.recv().expect("sent before it was over"));
            then(server, given);
        });
    }

    /// Run `act` once the disk was asked about `folders`, which it goes by:
    /// at once when there are none, and again where a worktree went
    /// meanwhile.
    fn knowing(&mut self, folders: Vec<PathBuf>, act: impl FnOnce(&mut Self) + 'static) {
        if folders.is_empty() {
            return act(self);
        }
        let (removals, asked) = (self.engine.removals_over(), folders.clone());
        self.apart(
            move || Ok(Looked::at(asked)),
            move |server, looked: Result<_, String>| match server.engine.removals_over() == removals {
                true => server.with(looked.unwrap_or_default(), act),
                false => server.knowing(folders, act),
            },
        );
    }

    /// `act`, which goes by what the disk said of the folders it names.
    fn with(&mut self, looked: Looked, act: impl FnOnce(&mut Self)) {
        let before = self.engine.know(looked);
        act(self);
        self.engine.know(before);
    }

    /// Run `act`, and hold what it gives until the saves it made are over
    /// (`answer`).
    fn owing<T>(&mut self, act: impl FnOnce(&mut Self) -> T) -> Owing<T> {
        let documents = self.engine.store().documents().clone();
        documents.owing(|| act(self))
    }

    /// Run `then` on the pump with how `act` went, once the disk has what it
    /// saved or refused it. The windows see what it changed meanwhile.
    fn answer<T: 'static, E: Refusal>(
        &mut self,
        act: Owing<Result<T, E>>,
        then: impl FnOnce(&mut Self, Result<T, E>) + 'static,
    ) {
        let (saves, answer) = act.split(E::of_disk);
        if poll_all(&saves).is_none() {
            self.broadcast();
        }
        self.once_saved(saves, move |server, saved| then(server, answer(saved)));
    }

    /// Go on with what waited for a save that is over now, and with what
    /// waited behind that: nothing heard later goes ahead of it.
    fn answer_saved(&mut self) {
        let mut went_on = true;
        while std::mem::take(&mut went_on) {
            for (receipts, then) in std::mem::take(&mut self.unsaved) {
                match poll_all(&receipts) {
                    Some(saved) => {
                        then(self, saved);
                        went_on = true;
                    }
                    None => self.unsaved.push((receipts, then)),
                }
            }
        }
    }

    /// Settings apply to the next Session, as they always have.
    fn apply_settings(&mut self, settings: &Settings) {
        *self.defaults.lock().unwrap_or_else(|e| e.into_inner()) =
            SessionDefaults::from_settings(settings);
        self.engine.apply_settings(settings);
        self.default_provider = settings.default_provider;
        self.forge = settings.forge_hosts.review_config();
        self.factory_agent = factory::default_agent(settings);
        self.factory.set_limit(settings.factory_tasks_at_once);
        self.keep_awake.on = settings.keep_awake;
    }

    /// A first send that settled answers the command that started it.
    fn answer_bootstraps(&mut self) {
        for settled in self.engine.take_bootstrap_results() {
            let asked = settled.draft.and_then(|tag| self.starting.remove(&tag));
            match (asked, settled.result) {
                (Some((client, request)), result) => {
                    let executed = result
                        .map(|started| {
                            Some(Done::Thread {
                                thread: started.thread,
                            })
                        })
                        .map_err(failed);
                    self.reply(client, request, executed);
                }
                (None, Err(error)) => {
                    ferrite_core::log!("server: a first send did not start: {error}");
                }
                (None, Ok(_)) => {}
            }
        }
    }

    fn answer_searches(&mut self) {
        let mut answered = Vec::new();
        self.searches
            .retain(|(client, request, answer)| match answer.try_recv() {
                Ok(found) => {
                    answered.push((*client, *request, found));
                    false
                }
                Err(mpsc::TryRecvError::Empty) => true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    answered.push((
                        *client,
                        *request,
                        Err(io::Error::other("the Session ended before answering")),
                    ));
                    false
                }
            });
        for (client, request, found) in answered {
            let executed = found
                .map(|files| {
                    Some(Done::Files {
                        files: files
                            .into_iter()
                            .map(|file| WireFile {
                                path: file.path,
                                is_directory: file.is_directory,
                                matched: file.matched,
                            })
                            .collect(),
                    })
                })
                .map_err(failed);
            self.reply(client, request, executed);
        }
    }

    /// Read on a thread of its own, so a slow disk or a hung mount holds
    /// up only the window that asked, not every Thread on the pump.
    fn read_off_pump(
        &mut self,
        client: ClientId,
        request: u64,
        read: impl FnOnce() -> Result<Option<Done>, WireError> + Send + 'static,
    ) {
        let heard = self.heard.clone();
        std::thread::spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
                .unwrap_or_else(|_| Err(failed("the read ended")));
            let _ = heard.send(Heard::Answered(client, request, answer));
        });
    }

    /// What this computer's load is read for: the volumes of the Store, the
    /// temp folder and every open Thread, and with `named` the agents to
    /// name the heaviest of.
    fn load_subject(&self, named: bool) -> machine_load::Subject {
        let mut places = vec![self.engine.store().dir().to_path_buf(), std::env::temp_dir()];
        places.extend(self.engine.checkouts().into_iter().map(|(_, cwd)| cwd));
        let agents = named.then(|| self.engine.agent_processes()).unwrap_or_default();
        machine_load::Subject {
            places,
            agents: agents
                .into_iter()
                .map(|(thread, title, pid)| machine_load::Process { thread, title, pid })
                .collect(),
        }
    }

    /// Look for severe pressure while there are agents to make it and a
    /// window to say it in.
    fn warn_of_load(&mut self) {
        if self.loads.due() && self.windows() > 0 {
            let subject = self.load_subject(true);
            self.loads.check(subject);
        }
        for (title, body) in self.loads.warnings() {
            ferrite_core::log!("server: {title}: {body}");
            self.say(ServerMessage::Notification {
                title,
                body: Some(body),
                sound: Default::default(),
                important: true,
            });
        }
    }

    /// Reply to each browser capture's image read that finished.
    fn answer_reads(&mut self) {
        let mut answered = Vec::new();
        self.reads
            .retain(|(client, request, answer)| match answer.try_recv() {
                Ok(executed) => {
                    answered.push((*client, *request, executed));
                    false
                }
                Err(mpsc::TryRecvError::Empty) => true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    answered.push((*client, *request, Err(failed("the read ended"))));
                    false
                }
            });
        for (client, request, executed) in answered {
            self.reply(client, request, executed);
        }
    }

    /// Visuals to draw go to the window that can, most recently attached;
    /// with none, the agent is told at once.
    fn forward_renders(&mut self) {
        let drawer = self
            .clients
            .iter()
            .rev()
            .find(|(_, client)| client.welcomed && client.renders_visuals)
            .map(|(id, _)| *id);
        for message in self.renders.take(drawer) {
            if let Some(drawer) = drawer {
                self.send(drawer, message);
            }
        }
    }

    /// Tell the Engine what the windows watch, when that changed: what
    /// nobody watches may be let go to its digest (ADR 0032).
    fn tell_watched(&mut self) {
        let watched: BTreeSet<ThreadId> = self
            .clients
            .values()
            .filter(|client| client.welcomed)
            .flat_map(|client| client.watching.iter().copied())
            .collect();
        if self.told_watched.as_ref() != Some(&watched) {
            self.engine.set_watched(watched.clone());
            self.told_watched = Some(watched);
        }
    }

    /// Hand every message the Engine published to the clients that want
    /// it: a Thread's stream to its watchers, the rest to everyone.
    fn broadcast(&mut self) {
        let mut messages = self.engine.take_messages();
        messages.extend(self.decision_changes());
        messages.extend(self.factory_changes());
        messages.append(&mut self.task_alerts);
        for message in messages {
            self.api.relay(&message);
            match &message {
                ServerMessage::Input { thread, heard } => {
                    if let Some(ring) = self.rings.get_mut(thread) {
                        ring.push(heard.seq, message.clone());
                    }
                }
                // A new Activity: a resume cannot cross its start.
                ServerMessage::Reset { thread, seq } => {
                    if let Some(ring) = self.rings.get_mut(thread) {
                        *ring = Ring::after(*seq);
                    }
                }
                ServerMessage::Roster { roster, .. } => {
                    self.rings.retain(|thread, _| roster.open.contains(thread));
                    for client in self.clients.values_mut() {
                        client
                            .watching
                            .retain(|thread| roster.open.contains(thread));
                    }
                }
                _ => {}
            }
            let scope = match &message {
                ServerMessage::Input { thread, .. }
                | ServerMessage::ToolDraft { thread, .. }
                | ServerMessage::Reset { thread, .. } => Some(*thread),
                _ => None,
            };
            let receivers: Vec<ClientId> = self
                .clients
                .iter()
                .filter(|(_, client)| {
                    client.welcomed && scope.is_none_or(|thread| client.watching.contains(&thread))
                })
                .map(|(id, _)| *id)
                .collect();
            for id in receivers {
                let watched = |thread| {
                    self.clients
                        .get(&id)
                        .is_some_and(|client| client.watching.contains(&thread))
                };
                let sent = match &message {
                    ServerMessage::Thread { revision, state } if !watched(state.thread) => {
                        ServerMessage::Thread {
                            revision: *revision,
                            state: state.clone().unwatched(),
                        }
                    }
                    message => message.clone(),
                };
                self.send(id, sent);
            }
        }
    }

    /// Each Decision asked since the last pass, and each that closed, and
    /// why: the answer one client delivered, the provider withdrawing it,
    /// or its Session ending.
    fn decision_changes(&mut self) -> Vec<ServerMessage> {
        let pending = self.engine.pending_decisions();
        let now: BTreeSet<_> = pending
            .iter()
            .map(|entry| (entry.thread, entry.handle.clone()))
            .collect();
        let mut changes = Vec::new();
        for (thread, handle) in self.decisions.difference(&now) {
            let session_lives = self.engine.thread(*thread).is_some_and(|open| {
                open.generation() == handle.generation && open.activity().connected()
            });
            let by = match self.answered.get(&(*thread, handle.clone())) {
                Some(&client) => ClosedBy::Answered { client },
                None if session_lives => ClosedBy::Cancelled,
                None => ClosedBy::SessionEnded,
            };
            changes.push(ServerMessage::DecisionClosed {
                thread: *thread,
                handle: handle.clone(),
                by,
            });
        }
        for entry in pending {
            if !self
                .decisions
                .contains(&(entry.thread, entry.handle.clone()))
            {
                changes.push(ServerMessage::Decision {
                    thread: entry.thread,
                    subject: entry.subject,
                    handle: entry.handle,
                    decision: entry.decision,
                });
            }
        }
        self.answered.retain(|asked, _| now.contains(asked));
        self.decisions = now;
        changes
    }

    /// Close for the clients each pending Decision of a Thread `going`
    /// says ends with this Server.
    fn close_decisions(&mut self, going: impl Fn(ThreadId) -> bool) {
        let (closed, kept) = std::mem::take(&mut self.decisions)
            .into_iter()
            .partition(|(thread, _)| going(*thread));
        self.decisions = kept;
        for (thread, handle) in closed {
            self.say(ServerMessage::DecisionClosed {
                thread,
                handle,
                by: ClosedBy::ServerRestart,
            });
        }
    }

    /// Queue a message for one client; one too far behind is let go, and
    /// reconnects.
    fn send(&mut self, id: ClientId, message: ServerMessage) {
        let Some(client) = self.clients.get(&id) else {
            return;
        };
        if client.connection.send(message).is_err() {
            self.lagged(id);
        }
    }

    fn lagged(&mut self, id: ClientId) {
        ferrite_core::log!("server: client {id} fell too far behind");
        self.gone(id);
    }

    /// A client's connection ended: what it held or was asked goes too.
    fn gone(&mut self, id: ClientId) {
        self.clients.remove(&id);
        self.attachments.remove(&id);
        self.trees.remove(&id);
        self.engine.window_gone(id);
        self.renders.client_gone(id);
        self.undriven(id);
        self.browser_owner_gone(id);
        self.sign_ins.retain(|running| running.client != id);
        if self.adding.as_ref().is_some_and(|adding| adding.client == id) {
            self.adding = None;
        }
    }

    /// Why this Server stops now, if it does: it was asked to, and each act
    /// it took on before is done, or had [`handoff::QUIESCE`] to be.
    fn stops(&mut self) -> Option<&'static str> {
        let asked = signals::stop_requested().or_else(|| {
            let when = self.stopping?;
            (when == When::Now || self.engine.idle()).then_some("a window asked")
        });
        let Some(why) = asked else {
            self.stops_by = None;
            return None;
        };
        let by = *self.stops_by.get_or_insert_with(|| Instant::now() + self.quiesce);
        let done =
            self.unsaved.is_empty() && self.factory.pending().is_empty() && !self.engine.places_a_park();
        (done || Instant::now() >= by).then_some(why)
    }

    /// Flush every writer and end every Session without parking it: the
    /// open markers stay, so the next Server resumes the same Threads.
    fn stop(&mut self) {
        self.close_decisions(|_| true);
        self.say(ServerMessage::Stopping);
        pump::excused(Excuse::Leaving, || self.halt());
    }

    /// Tell every client that said hello.
    fn say(&mut self, message: ServerMessage) {
        let welcomed: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.welcomed)
            .map(|(id, _)| *id)
            .collect();
        for id in welcomed {
            self.send(id, message.clone());
        }
    }

    /// End every Session, then let every client go once it has heard the
    /// last words, before the process takes them.
    fn halt(&mut self) {
        self.engine.halt_sessions();
        self.answer_saved();
        self.sign_ins.clear();
        self.adding = None;
        self.let_clients_go();
    }

    /// Let every client go once it has heard the last words.
    fn let_clients_go(&mut self) {
        let deadline = Instant::now() + LAST_WORDS;
        for (_, client) in std::mem::take(&mut self.clients) {
            client.connection.finish(deadline);
        }
    }
}

fn failed(error: impl ToString) -> WireError {
    WireError {
        code: ErrorCode::Failed,
        message: error.to_string(),
    }
}

impl Server {
    /// Whether it keeps and runs self-hosted models (ADR 0056): this
    /// build does, unless a test plays one from before them.
    fn runs_endpoints(&self) -> bool {
        #[cfg(test)]
        return !self.before_endpoints;
        #[cfg(not(test))]
        true
    }
}

#[cfg(test)]
mod tests;

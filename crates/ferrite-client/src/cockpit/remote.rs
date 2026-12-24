//! A window's link to its Server (ADR 0025): the socket, the acts as
//! commands, and staying attached. An act waits for its reply, reading
//! what the Server says before it into the inbox, so the window is up to
//! date when the act returns. An ask (`Ask`, ADR 0041), a first send and a
//! file search answer later.
//! When the Server goes, the window keeps what it drew and attaches again
//! in the background, resuming each Thread where it left off. What the
//! operator sends while a restart is under way is held and sent once the
//! window reaches the Server that took over the boot (ADR 0054).

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use base64::Engine as _;

use super::held::Link;

use ferrite_core::activity::Subject;
use ferrite_core::thread_log::page::Page;
use ferrite_core::transcript::BlockId;
use ferrite_core::ThreadId;
use ferrite_core::server::restart::{self, Back, Process};
use ferrite_core::clock::ServerClock;
// A Remote's answers ring as the pump routes them (ADR 0041).
use ferrite_core::checkout::{ListedWorktree, RepoListing};
use ferrite_core::doorbell::Sender;
use ferrite_core::folder::{DirEntry, Listing};
use ferrite_core::link;
use ferrite_core::local_server::LocalServer;
use ferrite_core::machine::{self, Bridge, Failure};
use ferrite_core::machine_load::MachineLoad;
use ferrite_core::project::ProjectId;
use ferrite_core::prompt_files::FileSuggestion;
use ferrite_core::protocol::{
    self, Capability, ClientMessage, Command, Done, ErrorCode, HistoryShape, Op, Peer, ServerInfo,
    ServerMessage, Snapshot, When, WireError, WirePng,
};
use ferrite_core::protocol::{ReviewPullRequest, ReviewPullRequests, WirePrFilter, WirePrList};
use ferrite_core::pull_request::{parse_pr_json, PrWrite, PullRequest};
use ferrite_core::roster::{BootstrapResult, Bootstrapped, DraftId};
use ferrite_core::search;
use ferrite_core::server::ServerId;
use ferrite_core::visual::{RenderRequest, Renderer};
use ferrite_reviewr::ferrite::{Bases, FileSides, Read};

/// Where a review's read goes, and what it read: asked again as a
/// `review_diff` of a Server from before `review_read`.
type Review = (PathBuf, Read, Sender<io::Result<Vec<FileSides>>>);
use ferrite_reviewr::git::{CommitRow, WorktreeEntry};
use ferrite_reviewr::search::SearchResults;

/// Where a later-answered command's reply goes (`Remote::ask`).
pub(super) type Answer = Box<dyn FnOnce(Result<Option<Done>, WireError>) + Send>;

/// A command whose reply the window takes later: where it goes, and when
/// it is answered that the Server did not answer, if ever.
struct Waiting {
    answer: Answer,
    by: Option<Instant>,
    /// The act itself, when a restart must not lose it (`kept`).
    act: Option<Act>,
}

/// An act of the operator's that a restart must not lose: a prompt, a
/// queued prompt or a Decision's answer (`kept`), the boot it was made
/// on, and whether the Server it went to takes it a second time as the
/// first (`once`).
struct Act {
    op: Op,
    boot: String,
    once: bool,
}

/// An act held through a restart: sent once the window reaches the Server
/// that took over its boot, or answered that it was not.
struct Held {
    act: Act,
    answer: Answer,
    /// It went out on a connection that closed before its reply: the
    /// Server may have taken it. Sent again only where each side takes a
    /// second as the first.
    cut: bool,
}

impl Held {
    /// Not sent after all: `why`, and whether it may have arrived.
    fn give_back(self, why: &str) {
        let error = if self.cut {
            gone(why)
        } else {
            WireError {
                code: ErrorCode::Restarting,
                message: format!("{why}; this was not sent"),
            }
        };
        (self.answer)(Err(error));
    }
}

/// Whether a restart holds `op`: what the operator says to an agent.
fn kept(op: &Op) -> bool {
    matches!(op, Op::Send { .. } | Op::Queue { .. } | Op::Answer { .. })
}

/// Whether the reply to `op` carries the operator's own words, which leave
/// the Server with it: given up as late, they would be lost.
fn hands_back(op: &Op) -> bool {
    matches!(op, Op::TakeRecovered { .. } | Op::Unqueue { .. })
}

/// Whether a Server takes `op` a second time as the first: an answer
/// always (its Decision's handle answers once; a second reads already
/// answered, which the window takes as no news), a prompt by its id where
/// the Server says it does (`Capability::PromptIds`).
fn once(op: &Op, prompt_ids: bool) -> bool {
    match op {
        Op::Answer { .. } => true,
        Op::Send { prompt_id, .. } | Op::Queue { prompt_id, .. } => {
            prompt_ids && prompt_id.is_some()
        }
        _ => false,
    }
}

/// Why acts held through a restart go back when the Server came back on
/// another boot: its Sessions did not carry on.
const NEW_BOOT: &str = "the Ferrite server restarted without carrying its agents over";

/// How long an act waits for the Server's reply, and an ask (`ask_in_time`)
/// before it is answered that the Server did not answer.
const REPLY_WAIT: Duration = Duration::from_secs(10);
/// How long the window waits before attaching again, at first and at most;
/// a machine's attempts each start an ssh, so they back off further.
const RETRY_FIRST: Duration = Duration::from_millis(250);
const RETRY_MOST: Duration = Duration::from_secs(5);
const MACHINE_RETRY_MOST: Duration = Duration::from_secs(30);
/// How long a restarting Server is given to come back before the window
/// starts one of its own: one it started would take the Store from the
/// successor. Meanwhile this computer's is tried every `RESTART_POLL`,
/// since a successor a restart hands its boot to answers within
/// milliseconds.
const RESTART_GRACE: Duration = Duration::from_secs(2);
const RESTART_POLL: Duration = Duration::from_millis(25);
/// How long the operator's click waits for each answer of a Server this window
/// is not attached to.
const RESTART_WAIT: Duration = Duration::from_secs(2);

/// What attaching needs: where the Server is, how to start one, and who
/// this window is.
pub struct Attach {
    /// For this computer's Server, the Store it serves, its socket beside
    /// it, which the window reads an open Thread's header from. A
    /// machine's path only names the window's copy of its Projects.
    /// Either's parked Threads are what its Server publishes (ADR 0026).
    pub store: PathBuf,
    pub server: Endpoint,
    /// What saved files name the machine (ADR 0045).
    pub saved_as: ferrite_core::MachineKey,
    pub client: Peer,
    /// Draws the Visuals the Server's agents ask for; none, and this window
    /// does not offer to.
    pub renderer: Option<Arc<dyn Renderer>>,
    /// This window can realize general website pages.
    pub browser: bool,
    /// This window takes the API's `window.*` actions: a `ferrite
    /// --headless` one (ADR 0038).
    pub driven: bool,
}

/// Where the Server is.
#[derive(Clone)]
pub enum Endpoint {
    /// This computer's, started as `<executable> server` when none answers.
    Local { executable: PathBuf },
    /// A machine's, through its bridge (ADR 0026). Never started from here.
    Machine(Arc<Bridge>),
}

/// A restart of the Server this window asked for or heard of, as far as
/// the window has seen it through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerRestart {
    /// Asked for, or the Server said it is restarting: not back yet.
    Restarting,
    /// The window reached the successor, another Server process running
    /// `version`.
    Restarted { version: String },
    /// Refused, said not to have happened, back at the same Server
    /// process, or no successor within `restart::TIMEOUT`: why.
    Failed { reason: String },
}

/// A restart being seen through: where it stands, the Server process it
/// restarts away from (none for one the Server refused: nothing
/// restarts), and when it was asked for.
struct Watch {
    state: ServerRestart,
    from: Option<Process>,
    asked: Instant,
    /// The Server said it is restarting and let this window go: back at
    /// the same process, the restart did not happen. Until then, a
    /// connection that drops while the restart waits for idle is no sign.
    let_go: bool,
}

impl Watch {
    fn fail(&mut self, reason: String) {
        ferrite_core::log!("the Ferrite server did not restart: {reason}");
        self.state = ServerRestart::Failed { reason };
    }
}

/// What a window knows of its Server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    Attached {
        server: ServerInfo,
        /// Which Server it is; `None` for a Server from before every
        /// Server had an id.
        id: Option<ServerId>,
        /// When this Server process started, on this side's clock: it runs
        /// its executable as that was then. A restart that hands the boot
        /// on starts it again.
        since: Instant,
        /// How its wall clock reads on this side's.
        clock: ServerClock,
    },
    /// Gone for a restart, and expected back until the restart reads
    /// failed: what the window holds of it stays as it is meanwhile.
    Restarting,
    /// No Server answers: why, and the window keeps trying. `attention`:
    /// what the operator must do first (sign in, install `ferrited`) for
    /// trying again to help.
    Detached {
        reason: String,
        attention: Option<Failure>,
    },
}

/// What arrived from the Server for the window.
pub(crate) enum Arrival {
    Message(ServerMessage),
    /// Attached afresh: the shared state is this snapshot's.
    Attached {
        snapshot: Snapshot,
    },
    /// A first send settled: its Thread, or why not.
    Started(BootstrapResult),
    /// A command the window takes the reply of later was answered, or ran
    /// out of time, or a first send named the Thread it starts: what asked
    /// hears it (ADR 0041).
    Answered,
}

/// A first send in flight: its Draft and prompt, and the Thread it is
/// starting once the Server says (`ServerMessage::Starting`).
struct Starting {
    draft: DraftId,
    prompt: String,
    thread: Option<ThreadId>,
}

/// The open connection.
struct Attachment {
    client: link::Client,
    boot_id: String,
    server: ServerInfo,
    id: Option<ServerId>,
    /// The Server's boot on this side's clock: `at_ms` counts from it.
    boot: Instant,
    /// When the Server's process started, on this side's clock.
    started: Instant,
    /// It welcomed this connection with `Capability::ForkOf`.
    names_fork_owners: bool,
    /// It welcomed this connection with `Capability::PromptIds`.
    prompt_ids: bool,
    /// It welcomed this connection with `Capability::BootstrapAccount`.
    starts_pinned: bool,
    /// The Server keeps Endpoints in its set (`Capability::Endpoints`).
    holds_endpoints: bool,
    /// It welcomed this connection with `Capability::GivesBack`.
    gives_back: bool,
}

pub(crate) struct Remote {
    attach: Attach,
    attachment: Option<Attachment>,
    /// How the Server's wall clock reads on this side's, as last measured:
    /// a time it stamped keeps reading on this computer's clock after its
    /// link has gone.
    clock: ServerClock,
    /// Why there is no attachment, while there is none.
    detached: String,
    /// The last attach failed in a way only the operator can fix.
    attention: Option<Failure>,
    /// An attach running in the background.
    attaching: Option<Receiver<io::Result<link::Attached>>>,
    /// A retry was asked for while `attaching` ran. That attach began
    /// before the ask, so unless it attaches, the next starts once it ends.
    retry_asked: bool,
    retry_at: Instant,
    backoff: Duration,
    /// Until when this computer's restarting Server is tried without
    /// starting one (`RESTART_GRACE`).
    restart_grace: Option<Instant>,
    /// The Server process the window last attached to.
    last: Option<Process>,
    /// The restart being seen through.
    restart: Option<Watch>,
    next_request: u64,
    /// What the Server said while an act waited for its reply.
    inbox: VecDeque<ServerMessage>,
    /// First sends in flight, by command.
    starting: BTreeMap<u64, Starting>,
    /// First sends the connection took with it, for the next `poll`.
    abandoned: Vec<Arrival>,
    searches: BTreeMap<u64, Sender<io::Result<Vec<FileSuggestion>>>>,
    /// Commands whose reply the window takes later, each with where its
    /// answer goes and by when (`ask`, `ask_in_time`).
    answers: BTreeMap<u64, Waiting>,
    /// The operator's acts a restart caught, in the order made: sent once
    /// the window reaches the Server that took over their boot, answered
    /// otherwise. Kept only while the restart reads `Restarting`.
    held: VecDeque<Held>,
    /// `review_read`s in flight, by command.
    reviews: BTreeMap<u64, Review>,
    /// Visuals drawn here, answered from the renderer's threads.
    rendered: (
        ferrite_core::doorbell::Sender<ClientMessage>,
        Receiver<ClientMessage>,
    ),
}

impl Remote {
    /// Detached, attaching from the first `poll`.
    pub(crate) fn new(attach: Attach) -> Self {
        let detached = match &attach.server {
            Endpoint::Local { .. } => "attaching to the Ferrite server".into(),
            Endpoint::Machine(bridge) => format!("connecting to {}", bridge.name()),
        };
        Self {
            attach,
            attachment: None,
            clock: ServerClock::default(),
            detached,
            attention: None,
            attaching: None,
            retry_asked: false,
            retry_at: Instant::now(),
            backoff: RETRY_FIRST,
            restart_grace: None,
            last: None,
            restart: None,
            next_request: 0,
            inbox: VecDeque::new(),
            starting: BTreeMap::new(),
            abandoned: Vec::new(),
            searches: BTreeMap::new(),
            answers: BTreeMap::new(),
            held: VecDeque::new(),
            reviews: BTreeMap::new(),
            rendered: ferrite_core::doorbell::channel(),
        }
    }

    /// Attach now, waiting for it: when a Server answers or can be
    /// started. Otherwise the window stays detached and keeps trying.
    pub(crate) fn attach_now(&mut self) -> Option<Arrival> {
        let attached = attach_to(&self.attach.store, &self.attach.server, hello(&self.attach), None, true);
        self.attached(attached)
    }

    pub(crate) fn state(&self) -> ServerState {
        match &self.attachment {
            Some(attachment) => ServerState::Attached {
                server: attachment.server.clone(),
                id: attachment.id.clone(),
                since: attachment.started,
                clock: self.clock,
            },
            None if self.restart() == Some(&ServerRestart::Restarting) => ServerState::Restarting,
            None => ServerState::Detached {
                reason: self.detached.clone(),
                attention: self.attention.clone(),
            },
        }
    }

    /// Attach again now rather than at the next retry. An attach under way
    /// began before this ask: its failure does not answer it.
    pub(crate) fn retry(&mut self) {
        self.retry_at = Instant::now();
        self.backoff = RETRY_FIRST;
        self.attention = None;
        self.retry_asked = self.attaching.is_some();
    }

    /// Whether attaching waits for the operator: a machine that needs a
    /// sign-in is not asked again (each ask is a refused login on it) until
    /// they have signed in, or ask.
    fn waits_for_operator(&mut self) -> bool {
        if !self.attention.as_ref().is_some_and(Failure::needs_sign_in) {
            return false;
        }
        if self.bridge().is_some_and(|bridge| bridge.take_signed_in()) {
            self.retry();
            return false;
        }
        true
    }

    /// Each ask whose time is up is answered so; true when one was.
    fn time_out_asks(&mut self) -> bool {
        let now = ferrite_core::clock::instant();
        let late: Vec<u64> = self
            .answers
            .iter()
            .filter(|(_, waiting)| waiting.by.is_some_and(|by| now >= by))
            .map(|(id, _)| *id)
            .collect();
        for id in &late {
            if let Some(waiting) = self.answers.remove(id) {
                (waiting.answer)(Err(WireError {
                    code: ErrorCode::Unconfirmed,
                    message: "the Ferrite server did not answer in time".into(),
                }));
            }
        }
        !late.is_empty()
    }

    /// Wait, until `deadline`, for a stopping Server to be gone: it lets
    /// its windows go once the Store is flushed, and its socket stops
    /// answering when its process ends. Nothing attaches again meanwhile.
    pub(crate) fn wait_gone(&mut self, deadline: Instant) -> io::Result<()> {
        if let Some(attachment) = &self.attachment {
            while let Ok(message) = attachment
                .client
                .messages
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                self.inbox.push_back(message);
            }
        }
        self.detach("the Ferrite server stopped");
        let address = link::address(&self.attach.store);
        loop {
            match link::connect(&address) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    return Ok(());
                }
                _ if Instant::now() >= deadline => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the Ferrite server is still running",
                    ));
                }
                _ => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }

    /// A connection of its own to this Server, attached when the returned
    /// function runs, for a transfer that must neither wait behind the
    /// window's acts nor hold them up. Its endpoint goes with it: a
    /// machine's bridge carries it.
    /// A connection of its own to the Server, `patience` how long the
    /// Server is given to welcome it, if any.
    fn side_connection(
        &self,
        patience: Option<Duration>,
    ) -> io::Result<impl FnOnce() -> io::Result<(link::Attached, Endpoint)> + Send + 'static> {
        if self.attachment.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, &*self.detached));
        }
        let endpoint = self.attach.server.clone();
        let store = self.attach.store.clone();
        let hello = side_hello(&self.attach);
        Ok(move || Ok((attach_to(&store, &endpoint, hello, patience, true)?, endpoint)))
    }

    fn attachment_connection(&self) -> io::Result<impl FnOnce() -> io::Result<ferrite_core::attachment_transfer::Exchange> + Send + 'static> {
        let expected_boot = self.attachment.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, &*self.detached))?.boot_id.clone();
        let connect = self.side_connection(None)?;
        Ok(move || {
            let (attached, endpoint) = connect()?;
            if attached.snapshot.boot_id != expected_boot {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "The attachment server changed. Reconnect and retry."));
            }
            let mut client = attached.client;
            let mut next = 0;
            Ok(Box::new(move |request| {
                let _route = &endpoint;
                next += 1;
                match client.ask(next, Op::Attachment { request }, Duration::from_secs(30))? {
                    Some(Done::Attachment { reply }) => Ok(reply),
                    _ => Err(io::Error::new(io::ErrorKind::InvalidData, "The server did not answer the attachment operation")),
                }
            }) as ferrite_core::attachment_transfer::Exchange)
        })
    }

    fn directory_upload_connection(
        &self,
    ) -> io::Result<
        impl FnOnce() -> io::Result<(PathBuf, Box<dyn ferrite_core::tree::Exchange>)>
            + Send
            + 'static,
    > {
        let expected_boot = self
            .attachment
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, &*self.detached))?
            .boot_id
            .clone();
        let connect = self.side_connection(Some(ferrite_core::tree::PATIENCE))?;
        Ok(move || {
            let (mut attached, endpoint) = connect()?;
            if attached.snapshot.boot_id != expected_boot {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "The attachment server changed. Reconnect and retry.",
                ));
            }
            let home = match attached.client.ask(
                0,
                Op::ListDir {
                    path: PathBuf::from("~"),
                },
                ferrite_core::tree::PATIENCE,
            )? {
                Some(Done::Listing { path, .. }) => path,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "The server did not report its home directory",
                    ));
                }
            };
            let attachments_root =
                ferrite_core::attachment_transfer::join_remote(&home, &[".ferrite", "attachments"]);
            Ok((
                attachments_root,
                Box::new(Routed {
                    exchange: ferrite_core::tree::Remote::new(attached.client),
                    _route: endpoint,
                }) as Box<dyn ferrite_core::tree::Exchange>,
            ))
        })
    }

    /// A tree's own connection: a Server that takes it and never welcomes
    /// it is given `tree::PATIENCE`, so a copy cancelled meanwhile ends.
    pub(crate) fn tree(&self) -> io::Result<ferrite_core::tree::Connect> {
        let connect = self.side_connection(Some(ferrite_core::tree::PATIENCE))?;
        Ok(Box::new(move || {
            let (attached, endpoint) = connect()?;
            Ok(Box::new(Routed {
                exchange: ferrite_core::tree::Remote::new(attached.client),
                _route: endpoint,
            }) as Box<dyn ferrite_core::tree::Exchange>)
        }))
    }

    pub(crate) fn list_dir(&mut self, path: &Path) -> io::Result<Receiver<io::Result<Listing>>> {
        let op = Op::ListDir {
            path: path.to_path_buf(),
        };
        self.ask(op, |done| match done {
            Done::Listing { path, entries } => Some(Listing {
                path,
                entries: entries
                    .into_iter()
                    .map(|entry| DirEntry {
                        name: entry.name,
                        directory: entry.directory,
                    })
                    .collect(),
            }),
            _ => None,
        })
    }

    pub(crate) fn list_repo(
        &mut self,
        project: ProjectId,
    ) -> io::Result<Receiver<io::Result<RepoListing>>> {
        self.ask(Op::ListRepo { project }, |done| match done {
            Done::RepoListing {
                checked_out,
                worktrees,
                branches,
            } => Some(RepoListing {
                checked_out,
                worktrees: worktrees
                    .into_iter()
                    .map(|worktree| ListedWorktree {
                        path: worktree.path,
                        branch: worktree.branch,
                    })
                    .collect(),
                branches,
            }),
            _ => None,
        })
    }

    /// A `review_read`'s reply: its files, or — from a Server that does
    /// not know the command — what its `review_diff` answers.
    fn reviewed(&mut self, (path, read, answer): Review, reply: Result<Option<Done>, WireError>) {
        let files = match reply {
            Err(error) if error.code == ErrorCode::Unsupported => {
                return self.review_as_before(&path, &read, answer);
            }
            Err(error) => Err(error.into()),
            Ok(Some(Done::Review { files })) => Ok(files.into_iter().map(Into::into).collect()),
            Ok(_) => Err(io::Error::other("the server answered something else")),
        };
        let _ = answer.send(files);
    }

    /// `read` by a Server from before `review_read`: its `review_diff`'s
    /// hunks as the files' sides. A last turn or a run of commits it cannot
    /// read, so it is never asked one as something else.
    fn review_as_before(
        &mut self,
        path: &Path,
        read: &Read,
        answer: Sender<io::Result<Vec<FileSides>>>,
    ) {
        let Some(op) = Op::review_diff(path, read) else {
            let _ = answer.send(Err(io::Error::other(
                "this Ferrite server is too old to review that: update it",
            )));
            return;
        };
        match self.send_command(op) {
            Ok(id) => self.answer(id, answer, |done| match done {
                Done::Diff { text } => Some(protocol::sides_of_unified(&text)),
                _ => None,
            }),
            Err(error) => {
                let _ = answer.send(Err(error.into()));
            }
        }
    }

    pub(crate) fn browser_dispatch(
        &mut self,
        request: u64,
        boot_id: String,
        thread: ThreadId,
        owner: ferrite_core::browser::Owner,
        document: ferrite_core::browser::Document,
        revision: u64,
    ) -> io::Result<Receiver<io::Result<u64>>> {
        self.ask(
            Op::BrowserDispatch { request, boot_id, thread, owner, document, revision },
            |done| match done {
                Done::BrowserDispatch { remaining_ms } => Some(remaining_ms),
                _ => None,
            },
        )
    }

    pub(crate) fn browser_capture(
        &mut self,
        thread: ThreadId,
        owner: ferrite_core::browser::Owner,
        lease: ferrite_core::browser::Lease,
        capture: ferrite_core::browser_annotations::Capture,
        png: Option<ferrite_core::protocol::WirePng>,
    ) -> io::Result<Receiver<io::Result<ferrite_core::browser_annotations::Annotation>>> {
        let attachment = self
            .attachment
            .as_mut()
            .ok_or_else(|| io::Error::from(gone(&self.detached)))?;
        self.next_request += 1;
        let id = self.next_request;
        let op = Op::BrowserCapture {
            thread,
            owner,
            lease,
            capture,
            png,
        };
        {
            #[cfg(any(test, feature = "test-support"))]
            let _sent = waits::Timing::of(&op, false);
            attachment
                .client
                .send_capture(ClientMessage::Command(Command { id, op }))?;
        }
        let (answer, answered) = ferrite_core::doorbell::channel();
        self.answer(id, answer, |done| match done {
            Done::BrowserCapture { annotation } => Some(annotation),
            _ => None,
        });
        Ok(answered)
    }

    pub(crate) fn browser_capture_image(
        &mut self,
        thread: ThreadId,
        hash: String,
    ) -> io::Result<Receiver<io::Result<ferrite_core::protocol::WirePng>>> {
        self.ask(
            Op::BrowserCaptureImage { thread, hash },
            |done| match done {
                Done::BrowserCaptureImage { png } => Some(png),
                _ => None,
            },
        )
    }

    /// The Server's defaults as its own file says, or, with `set`, after
    /// writing them there.
    pub(crate) fn server_defaults(
        &mut self,
        set: Option<ferrite_core::settings::ServerDefaults>,
    ) -> io::Result<Receiver<io::Result<ferrite_core::settings::ServerDefaults>>> {
        self.ask(Op::ServerDefaults { set }, |done| match done {
            Done::ServerDefaults { defaults } => Some(defaults),
            _ => None,
        })
    }

    /// Send `op` and answer its reply later, as `read` makes of it.
    fn ask<T: Send + 'static>(
        &mut self,
        op: Op,
        read: fn(Done) -> Option<T>,
    ) -> io::Result<Receiver<io::Result<T>>> {
        let id = self.send_command(op).map_err(io::Error::from)?;
        let (answer, answered) = ferrite_core::doorbell::channel();
        self.answer(id, answer, read);
        Ok(answered)
    }

    /// Command `id`'s reply, read by `read`, goes to `answer`.
    fn answer<T: Send + 'static>(
        &mut self,
        id: u64,
        answer: Sender<io::Result<T>>,
        read: fn(Done) -> Option<T>,
    ) {
        self.answers.insert(
            id,
            Waiting {
                answer: Box::new(move |result| {
                    let read = result.map_err(io::Error::from).and_then(|done| {
                        done.and_then(read)
                            .ok_or_else(|| io::Error::other("the server answered something else"))
                    });
                    let _ = answer.send(read);
                }),
                by: None,
                act: None,
            },
        );
    }

    fn send_command(&mut self, op: Op) -> Result<u64, WireError> {
        #[cfg(any(test, feature = "test-support"))]
        let _sent = waits::Timing::of(&op, false);
        let Some(attachment) = &mut self.attachment else {
            return Err(WireError {
                code: ErrorCode::Failed,
                message: self.detached.clone(),
            });
        };
        self.next_request += 1;
        let id = self.next_request;
        attachment
            .client
            .send(&ClientMessage::Command(Command { id, op }))
            .map(|()| id)
            .map_err(|error| gone(&format!("the Ferrite server went away: {error}")))
    }

    /// Send `message`, as far as the connection takes it. One it refuses
    /// does not end the attachment: the Server may have said why it closed,
    /// and `poll` hears that first.
    pub(super) fn say(&mut self, message: &ClientMessage) {
        if let Some(attachment) = &mut self.attachment {
            let _ = attachment.client.send(message);
        }
    }

    fn attached(&mut self, attached: io::Result<link::Attached>) -> Option<Arrival> {
        let link::Attached {
            client,
            welcome,
            clock,
            snapshot,
        } = match attached.and_then(reads_ours) {
            Ok(attached) => attached,
            Err(error) => {
                let most = match &self.attach.server {
                    Endpoint::Local { .. } => {
                        self.detached = format!("no Ferrite server: {error}");
                        RETRY_MOST
                    }
                    Endpoint::Machine(bridge) => {
                        self.detached = format!("{}: {error}", bridge.name());
                        MACHINE_RETRY_MOST
                    }
                };
                self.attention = match error.kind() {
                    io::ErrorKind::Unsupported => Some(Failure::OtherVersion),
                    _ => machine::failure(&error)
                        .filter(|failure| failure.needs_operator())
                        .cloned(),
                };
                if self.restart_grace.is_some_and(|until| Instant::now() < until) {
                    self.retry_at = Instant::now() + RESTART_POLL;
                    return None;
                }
                self.retry_at = Instant::now() + self.backoff;
                self.backoff = (self.backoff * 2).min(most);
                return None;
            }
        };
        let ServerMessage::Welcome {
            server,
            uptime_ms,
            capabilities,
            server_id,
            instance,
            instance_uptime_ms,
            ..
        } = welcome
        else {
            return None;
        };
        let now = ferrite_core::clock::instant();
        let ago = |ms: Option<u64>| {
            now.checked_sub(Duration::from_millis(ms.unwrap_or(0)))
                .unwrap_or(now)
        };
        let boot = ago(uptime_ms);
        let started = ago(instance_uptime_ms.or(uptime_ms));
        let reached = Process {
            boot_id: snapshot.boot_id.clone(),
            instance,
        };
        // Another Server process sees a restart through, even one that
        // came back after the window said it had not. The same one, named
        // by its instance, carried on in its place.
        if let Some(watch) = &mut self.restart {
            let back = watch.from.as_ref().map(|from| from.back(&reached, watch.let_go));
            match back {
                Some(Back::Restarted) if !matches!(watch.state, ServerRestart::Restarted { .. }) => {
                    watch.state = ServerRestart::Restarted {
                        version: server.version.clone(),
                    };
                    ferrite_core::log!("the Ferrite server restarted: {}", server.version);
                }
                Some(Back::StillRunning) if watch.state == ServerRestart::Restarting => {
                    watch.fail(restart::STILL_RUNNING.into());
                }
                _ => {}
            }
        }
        self.last = Some(reached);
        self.restart_grace = None;
        self.clock = clock;
        self.attachment = Some(Attachment {
            client,
            boot_id: snapshot.boot_id.clone(),
            server,
            id: server_id,
            boot,
            started,
            names_fork_owners: capabilities.contains(&Capability::ForkOf),
            prompt_ids: capabilities.contains(&Capability::PromptIds),
            starts_pinned: capabilities.contains(&Capability::BootstrapAccount),
            holds_endpoints: capabilities.contains(&Capability::Endpoints),
            gives_back: capabilities.contains(&Capability::GivesBack),
        });
        self.backoff = RETRY_FIRST;
        self.attention = None;
        ferrite_core::log!("attached to the Ferrite server, boot {}", snapshot.boot_id);
        self.release_held();
        Some(Arrival::Attached { snapshot })
    }

    /// Attached again: each act a restart held goes out now, in the order
    /// made and before anything made after, where this Server carries on
    /// its boot and the restart did not fail. One the restart cut off goes
    /// out only where both Servers take a second as the first. Any other
    /// is answered that it was not sent.
    fn release_held(&mut self) {
        let Some(attachment) = &self.attachment else {
            return;
        };
        let (boot, prompt_ids) = (attachment.boot_id.clone(), attachment.prompt_ids);
        let failed = match self.restart() {
            Some(ServerRestart::Failed { reason }) => Some(not_restarted(reason)),
            _ => None,
        };
        for held in std::mem::take(&mut self.held) {
            if let Some(why) = &failed {
                held.give_back(why);
            } else if held.act.boot != boot {
                held.give_back(NEW_BOOT);
            } else if held.cut && !(held.act.once && once(&held.act.op, prompt_ids)) {
                held.give_back("the Ferrite server restarted");
            } else {
                let Held { act, answer, .. } = held;
                self.send_kept(act.op, answer);
            }
        }
    }

    /// Send an act a restart must not lose: its reply is waited for, and a
    /// connection that closes first holds it, as `detach` decides.
    fn send_kept(&mut self, op: Op, answer: Answer) {
        let Some(attachment) = &self.attachment else {
            return;
        };
        let act = Act {
            once: once(&op, attachment.prompt_ids),
            boot: attachment.boot_id.clone(),
            op: op.clone(),
        };
        match self.send_command(op) {
            Ok(id) => {
                self.answers.insert(
                    id,
                    Waiting {
                        answer,
                        by: Some(ferrite_core::clock::instant() + REPLY_WAIT),
                        act: Some(act),
                    },
                );
            }
            Err(_) => self.held.push_back(Held {
                act,
                answer,
                cut: true,
            }),
        }
    }

    /// Answer every held act that it was not sent, for `why`.
    fn give_back_held(&mut self, why: &str) {
        for held in std::mem::take(&mut self.held) {
            held.give_back(why);
        }
    }

    /// The connection is gone: what was in flight is answered here, since
    /// the Server will not answer it, and nothing is sent again. Only the
    /// operator's acts a restart caught are held, ahead of any held
    /// already, until the window reaches the Server that takes over.
    fn detach(&mut self, reason: &str) {
        if self.attachment.take().is_none() {
            return;
        }
        ferrite_core::log!("{reason}");
        self.detached = reason.to_string();
        self.retry_at = Instant::now();
        self.searches.clear();
        let cut = std::mem::take(&mut self.answers)
            .into_values()
            .filter_map(|waiting| {
                Some(Held {
                    act: waiting.act?,
                    answer: waiting.answer,
                    cut: true,
                })
            })
            .collect::<VecDeque<_>>();
        let later = std::mem::replace(&mut self.held, cut);
        self.held.extend(later);
        if self.restart() != Some(&ServerRestart::Restarting) {
            self.give_back_held(reason);
        }
        self.reviews.clear();
        self.abandon_starting();
    }

    fn heard(&mut self, message: ServerMessage) -> Vec<Arrival> {
        match message {
            ServerMessage::Reply { id, ok, error } => {
                if let Some(error) = error
                    .as_ref()
                    .filter(|error| error.code == ErrorCode::Lagged)
                {
                    self.detach(&error.message);
                    return Vec::new();
                }
                if let Some(review) = self.reviews.remove(&id) {
                    let reply = error.map_or(Ok(ok), Err);
                    self.reviewed(review, reply);
                    return vec![Arrival::Answered];
                }
                let result = error.map_or(Ok(ok), Err);
                if let Some(Starting { draft, prompt, .. }) = self.starting.remove(&id) {
                    let result = result.map_err(io::Error::from).and_then(|done| match done {
                        Some(Done::Thread { thread }) => Ok(Bootstrapped { thread }),
                        _ => Err(io::Error::other("the server started no Thread")),
                    });
                    return vec![Arrival::Started(BootstrapResult {
                        draft: Some(draft),
                        prompt,
                        result,
                    })];
                }
                let answered = vec![Arrival::Answered];
                if let Some(answer) = self.searches.remove(&id) {
                    let _ = answer.send(result.map_err(io::Error::from).map(|done| {
                        match done {
                            Some(Done::Files { files }) => files
                                .into_iter()
                                .map(|file| FileSuggestion {
                                    path: file.path,
                                    is_directory: file.is_directory,
                                    matched: file.matched,
                                })
                                .collect(),
                            _ => Vec::new(),
                        }
                    }));
                    return answered;
                } else if let Some(waiting) = self.answers.remove(&id) {
                    (waiting.answer)(result);
                    return answered;
                }
                Vec::new()
            }
            ServerMessage::Render {
                request,
                id,
                title,
                html,
            } => {
                self.render(request, RenderRequest { id, title, html });
                Vec::new()
            }
            ServerMessage::Starting { request, thread } => {
                if let Some(starting) = self.starting.get_mut(&request) {
                    starting.thread = Some(thread);
                }
                vec![Arrival::Answered]
            }
            // The connection closes after either; attaching again follows.
            ServerMessage::Restarting { .. } => {
                self.restarting();
                if let Some(watch) = &mut self.restart {
                    watch.let_go = true;
                }
                self.detach("the Ferrite server is restarting");
                let grace = Instant::now() + RESTART_GRACE;
                match self.attach.server {
                    Endpoint::Local { .. } => self.restart_grace = Some(grace),
                    // Each try starts an ssh, and nothing is started there
                    // from here: a machine's waits the grace out.
                    Endpoint::Machine(_) => self.retry_at = grace,
                }
                Vec::new()
            }
            ServerMessage::Stopping => {
                self.detach("the Ferrite server stopped");
                Vec::new()
            }
            // Said of the restart being seen through, it is that restart's
            // failure, and says so in its place.
            ServerMessage::Notification { title, body, .. }
                if title == protocol::NOT_RESTARTED
                    && self.restart() == Some(&ServerRestart::Restarting) =>
            {
                if let Some(watch) = &mut self.restart {
                    watch.fail(body.unwrap_or_else(|| restart::STILL_RUNNING.into()));
                }
                Vec::new()
            }
            message => vec![Arrival::Message(message)],
        }
    }

    /// A restart is under way: seen through once the window reaches
    /// another Server process. Asked for again while one is, it keeps the
    /// first's clock.
    pub(crate) fn restarting(&mut self) {
        if self
            .restart
            .as_ref()
            .is_some_and(|watch| watch.state == ServerRestart::Restarting)
        {
            return;
        }
        ferrite_core::log!("the Ferrite server is restarting");
        self.restart = Some(Watch {
            state: ServerRestart::Restarting,
            from: self.last.clone(),
            asked: ferrite_core::clock::instant(),
            let_go: false,
        });
    }

    /// Restart a Server of another version, which this window is not attached
    /// to: a connection that asks for no Thread may still tell it to.
    pub(crate) fn restart_other_version(&mut self, when: When) -> io::Result<()> {
        let (store, server) = (&self.attach.store, &self.attach.server);
        let link::Attached { mut client, welcome, snapshot, .. } =
            attach_to(store, server, side_hello(&self.attach), Some(RESTART_WAIT), false)?;
        if let ServerMessage::Welcome { instance, .. } = welcome {
            self.last = Some(Process { boot_id: snapshot.boot_id, instance });
        }
        client.ask(1, Op::Restart { when }, RESTART_WAIT).map(drop)
    }

    /// The Server refused the restart.
    pub(crate) fn restart_refused(&mut self, reason: String) {
        ferrite_core::log!("the Ferrite server did not restart: {reason}");
        self.restart = Some(Watch {
            state: ServerRestart::Failed { reason },
            from: None,
            asked: ferrite_core::clock::instant(),
            let_go: false,
        });
    }

    /// Whether the Server process the window last attached to hands its
    /// boot on when it restarts, its agents running on. One from before
    /// restarts did names no instance, and ends every Session.
    pub(crate) fn hands_over(&self) -> bool {
        self.last
            .as_ref()
            .is_some_and(Process::hands_over)
    }

    /// The restart as far as the window has seen it through.
    pub(crate) fn restart(&self) -> Option<&ServerRestart> {
        self.restart.as_ref().map(|watch| &watch.state)
    }

    /// A restart not back within `restart::TIMEOUT` did not happen, as far
    /// as anyone can tell from here.
    fn time_out_restart(&mut self) {
        let detached = &self.detached;
        let attached = self.attachment.is_some();
        let Some(watch) = &mut self.restart else {
            return;
        };
        if watch.state != ServerRestart::Restarting
            || ferrite_core::clock::instant().saturating_duration_since(watch.asked) < restart::TIMEOUT
        {
            return;
        }
        // Attached to another Server process, it would read restarted
        // (`attached`).
        let reason = if attached {
            "Still the same server after 30 s".to_string()
        } else {
            format!("Not back after 30 s ({detached})")
        };
        // The process it left stays known: a late new one still reads
        // restarted.
        watch.fail(reason);
    }

    /// First sends the Server will never answer now: each Draft hears it
    /// may not have started, at the next `poll` — wherever the connection
    /// was found gone.
    fn abandon_starting(&mut self) {
        let abandoned = std::mem::take(&mut self.starting)
            .into_values()
            .map(|Starting { draft, prompt, .. }| {
                Arrival::Started(BootstrapResult {
                    draft: Some(draft),
                    prompt,
                    result: Err(io::Error::other(
                        "the Ferrite server went away; the Thread may not have started",
                    )),
                })
            });
        self.abandoned.extend(abandoned);
    }

    /// Draw a Visual for the Server's agent and answer it from the
    /// renderer's thread.
    fn render(&mut self, request: u64, visual: RenderRequest) {
        let Some(renderer) = &self.attach.renderer else {
            self.say(&ClientMessage::Rendered {
                request,
                png: None,
                error: Some("this window cannot draw visuals".into()),
            });
            return;
        };
        let (reply, drawn) = ferrite_core::visual::reply();
        renderer.render(visual, reply);
        let answers = self.rendered.0.clone();
        let waiter = std::thread::Builder::new()
            .name("ferrite-render-answer".into())
            .spawn(move || {
                let answer = match drawn.recv() {
                    Ok(Ok(rendered)) => ClientMessage::Rendered {
                        request,
                        png: Some(WirePng {
                            base64: base64::engine::general_purpose::STANDARD.encode(rendered.png),
                            width: rendered.width,
                            height: rendered.height,
                        }),
                        error: None,
                    },
                    Ok(Err(error)) => ClientMessage::Rendered {
                        request,
                        png: None,
                        error: Some(error),
                    },
                    Err(_) => ClientMessage::Rendered {
                        request,
                        png: None,
                        error: Some("the window could not draw it".into()),
                    },
                };
                let _ = answers.send(answer);
            });
        if let Err(error) = waiter {
            ferrite_core::log!("a visual could not be answered: {error}");
        }
    }
}

/// A Server's link: every act a command over its socket.
impl Link for Remote {
    /// Everything that arrived since the last call, attaching again first
    /// when the Server is gone and it is time. A closed connection ends
    /// only here, once all the Server said on it is heard: that may say
    /// why, and one that closed without a word went away.
    fn poll(&mut self) -> Vec<Arrival> {
        self.time_out_restart();
        let mut arrivals = Vec::new();
        if self.time_out_asks() {
            arrivals.push(Arrival::Answered);
        }
        if let Some(attaching) = &self.attaching {
            match attaching.try_recv() {
                Ok(attached) => {
                    self.attaching = None;
                    arrivals.extend(self.attached(attached));
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.attaching = None,
            }
            // Ended without attaching, it leaves a retry asked meanwhile
            // to the next attach, which starts below.
            if self.attaching.is_none()
                && std::mem::take(&mut self.retry_asked)
                && self.attachment.is_none()
            {
                self.retry();
            }
        }
        if self.attachment.is_none()
            && self.attaching.is_none()
            && Instant::now() >= self.retry_at
            && !self.waits_for_operator()
        {
            let (done, attaching) = ferrite_core::doorbell::channel();
            let store = self.attach.store.clone();
            let server = self.attach.server.clone();
            let hello = hello(&self.attach);
            let start = self
                .restart_grace
                .is_none_or(|until| Instant::now() >= until);
            let started = std::thread::Builder::new()
                .name("ferrite-attach".into())
                .spawn(move || {
                    let _ = done.send(attach_to(&store, &server, hello, None, start));
                });
            if started.is_ok() {
                self.attaching = Some(attaching);
            }
        }
        while let Ok(answer) = self.rendered.1.try_recv() {
            self.say(&answer);
        }
        let mut heard: Vec<ServerMessage> = self.inbox.drain(..).collect();
        let mut gone = false;
        if let Some(attachment) = &self.attachment {
            loop {
                match attachment.client.messages.try_recv() {
                    Ok(message) => heard.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        gone = true;
                        break;
                    }
                }
            }
        }
        for message in heard {
            arrivals.extend(self.heard(message));
        }
        if gone {
            self.detach("the Ferrite server went away");
        }
        // A restart that failed or timed out while the window was away
        // gives back what it held.
        if self.attachment.is_none() && !self.held.is_empty() {
            match self.restart() {
                Some(ServerRestart::Restarting) => {}
                Some(ServerRestart::Failed { reason }) => {
                    let why = not_restarted(reason);
                    self.give_back_held(&why);
                }
                _ => {
                    let why = self.detached.clone();
                    self.give_back_held(&why);
                }
            }
        }
        arrivals.append(&mut self.abandoned);
        arrivals
    }

    /// Where this boot's `at_ms` count from.
    fn boot(&self) -> Instant {
        self.attachment
            .as_ref()
            .map_or_else(ferrite_core::clock::instant, |attachment| attachment.boot)
    }

    /// How the Server's wall clock reads on this side's, as last measured.
    fn clock(&self) -> ServerClock {
        self.clock
    }

    /// The machine's bridge, when it is not this computer.
    fn bridge(&self) -> Option<&Arc<Bridge>> {
        match &self.attach.server {
            Endpoint::Local { .. } => None,
            Endpoint::Machine(bridge) => Some(bridge),
        }
    }

    /// Whether a command sent now reaches a Server.
    fn reaches_server(&self) -> bool {
        self.attachment.is_some()
    }

    /// Whether the Server attached now names a fork's owner in its focus
    /// (`Capability::ForkOf`); false while detached.
    fn names_fork_owners(&self) -> bool {
        self.attachment
            .as_ref()
            .is_some_and(|attachment| attachment.names_fork_owners)
    }

    /// Whether the Server attached now starts a draft on its pin
    /// (`Capability::BootstrapAccount`); false while detached.
    fn starts_pinned(&self) -> bool {
        self.attachment
            .as_ref()
            .is_some_and(|attachment| attachment.starts_pinned)
    }

    /// Whether the Server attached now keeps Endpoints in its set
    /// (`Capability::Endpoints`); false while detached.
    fn holds_endpoints(&self) -> bool {
        self.attachment
            .as_ref()
            .is_some_and(|attachment| attachment.holds_endpoints)
    }

    /// Whether the Server attached now gives back what no agent read
    /// (`Capability::GivesBack`); true while detached, for the next one to
    /// say.
    fn gives_back(&self) -> bool {
        self.attachment
            .as_ref()
            .is_none_or(|attachment| attachment.gives_back)
    }

    /// One act: sent, and its reply waited for. What the Server said
    /// before the reply waits in the inbox for the next `poll`.
    fn execute(&mut self, op: Op) -> Result<Option<Done>, WireError> {
        #[cfg(any(test, feature = "test-support"))]
        let _waited = waits::Timing::of(&op, true);
        let deadline = Instant::now() + REPLY_WAIT;
        let id = self.send_command(op)?;
        loop {
            let Some(attachment) = &self.attachment else {
                return Err(gone(&self.detached));
            };
            let left = deadline.saturating_duration_since(Instant::now());
            let received = if left.is_zero() {
                Err(RecvTimeoutError::Timeout)
            } else {
                attachment.client.messages.recv_timeout(left)
            };
            match received {
                Ok(ServerMessage::Reply {
                    id: replied,
                    ok,
                    error,
                }) if replied == id => {
                    return match error {
                        Some(error) => Err(error),
                        None => Ok(ok),
                    };
                }
                Ok(message) => self.inbox.push_back(message),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(WireError {
                        code: ErrorCode::Unconfirmed,
                        message: "the Ferrite server did not answer in time".into(),
                    });
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(gone("the Ferrite server went away"));
                }
            }
        }
    }

    /// One act whose reply nobody waits for: `poll` passes it over. Not
    /// sent while detached; the caller tells it again once attached.
    fn tell(&mut self, op: Op) {
        let _ = self.send_command(op);
    }

    /// An ask whose answer is all of the Server's reply, a refusal's code
    /// included (ADR 0041): sent now, and answered as it comes or, without
    /// a reply in `REPLY_WAIT`, that the Server did not answer in time,
    /// unless the reply `hands_back` the operator's words. It
    /// never waits: a send that cannot go is answered at once.
    /// A prompt, a queued prompt or a Decision's answer made while the
    /// Server is away for a restart is held instead, looking sent, and goes
    /// out once the window reaches the Server that takes over (ADR 0054).
    fn ask_act(&mut self, op: Op, answer: Answer) {
        if kept(&op) {
            if self.attachment.is_some() {
                return self.send_kept(op, answer);
            }
            let boot = self.last.as_ref().map(|last| last.boot_id.clone());
            if let Some(boot) = boot.filter(|_| self.restart() == Some(&ServerRestart::Restarting)) {
                self.held.push_back(Held {
                    act: Act {
                        op,
                        boot,
                        once: false,
                    },
                    answer,
                    cut: false,
                });
                return;
            }
        }
        let by = (!hands_back(&op)).then(|| ferrite_core::clock::instant() + REPLY_WAIT);
        match self.send_command(op) {
            Ok(id) => {
                self.answers.insert(
                    id,
                    Waiting {
                        answer,
                        by,
                        act: None,
                    },
                );
            }
            Err(error) => answer(Err(error)),
        }
    }

    fn say(&mut self, message: ClientMessage) -> Vec<ServerMessage> {
        Remote::say(self, &message);
        Vec::new()
    }

    /// A Draft's first send: answered when the Thread starts, in `poll`.
    fn bootstrap(&mut self, draft: DraftId, prompt: &str, op: Op) -> io::Result<Option<ThreadId>> {
        let id = self.send_command(op).map_err(io::Error::from)?;
        self.starting.insert(
            id,
            Starting {
                draft,
                prompt: prompt.to_string(),
                thread: None,
            },
        );
        Ok(None)
    }

    fn draft_starting(&self, draft: DraftId) -> bool {
        self.starting.values().any(|starting| starting.draft == draft)
    }

    fn draft_thread(&self, draft: DraftId) -> Option<ThreadId> {
        self.starting
            .values()
            .find(|starting| starting.draft == draft)
            .and_then(|starting| starting.thread)
    }

    /// Take back a first send still starting. True when one was.
    fn cancel_bootstrap(&mut self, draft: DraftId) -> io::Result<bool> {
        let Some(request) = self
            .starting
            .iter()
            .find(|(_, starting)| starting.draft == draft)
            .map(|(request, _)| *request)
        else {
            return Ok(false);
        };
        self.starting.remove(&request);
        match self.execute(Op::CancelBootstrap { request })? {
            Some(Done::Changed { changed }) => Ok(changed),
            _ => Ok(false),
        }
    }

    /// The Server reads its own settings again.
    fn settings_changed(&mut self, _: &ferrite_core::settings::Settings) {
        self.tell(Op::SettingsChanged);
    }

    fn factory(&mut self, op: Op) -> io::Result<Option<Done>> {
        self.execute(op).map_err(io::Error::from)
    }

    /// Untimed, as `list_dir`: the Server's listing keeps deadlines of its
    /// own, as long as `REPLY_WAIT`.
    fn list_sessions(&mut self, cap: usize) -> super::Ask<ferrite_core::session_file::Found> {
        let asked = self.ask(Op::ListSessions { cap }, |done| match done {
            Done::Sessions { sessions, roots } => Some(ferrite_core::session_file::Found {
                sessions: sessions.into_iter().map(Into::into).collect(),
                roots,
            }),
            _ => None,
        });
        match asked {
            Ok(answer) => super::Ask::of(answer),
            Err(error) => super::Ask::answered(Err(error)),
        }
    }

    fn usage_history(&mut self) -> super::Ask<ferrite_core::usage_history::UsageHistory> {
        let asked = self.ask(Op::UsageHistory, |done| match done {
            Done::UsageHistory { history } => Some(history),
            _ => None,
        });
        match asked {
            Ok(answer) => super::Ask::of(answer),
            Err(error) => super::Ask::answered(Err(error)),
        }
    }

    fn list_commands(
        &mut self,
        provider: ferrite_core::provider::Provider,
        cwd: &Path,
    ) -> super::Ask<Vec<ferrite_core::SessionCommand>> {
        let op = Op::ListCommands {
            provider,
            cwd: cwd.to_path_buf(),
        };
        let asked = self.ask(op, |done| match done {
            Done::Commands { commands } => Some(commands.iter().map(Into::into).collect()),
            _ => None,
        });
        match asked {
            Ok(answer) => super::Ask::of(answer),
            Err(error) => super::Ask::answered(Err(error)),
        }
    }

    /// Untimed, as `list_commands` is: a long log replays for a while.
    fn read_transcript(&mut self, thread: ThreadId) -> super::Ask<String> {
        let asked = self.ask(Op::ReadTranscript { thread }, |done| match done {
            Done::Text { text } => Some(text),
            _ => None,
        });
        match asked {
            Ok(answer) => super::Ask::of(answer),
            Err(error) => super::Ask::answered(Err(error)),
        }
    }

    fn read_rows(
        &mut self,
        thread: ThreadId,
        subject: Subject,
        names: &RangeInclusive<BlockId>,
    ) -> super::Ask<Page> {
        let (first, last) = (*names.start(), *names.end());
        let asked = self.ask(Op::ReadRows { thread, subject, first, last }, |done| match done {
            Done::Rows { page } => Some(*page),
            _ => None,
        });
        match asked {
            Ok(answer) => super::Ask::of(answer),
            Err(error) => super::Ask::answered(Err(error)),
        }
    }

    fn search_files(
        &mut self,
        thread: ThreadId,
        query: &str,
    ) -> io::Result<Receiver<io::Result<Vec<FileSuggestion>>>> {
        let id = self
            .send_command(Op::SearchFiles {
                thread,
                query: query.to_string(),
            })
            .map_err(io::Error::from)?;
        let (answer, answered) = ferrite_core::doorbell::channel();
        self.searches.insert(id, answer);
        Ok(answered)
    }

    fn upload_attachment(&self, path: PathBuf) -> io::Result<ferrite_core::attachment_transfer::Upload> {
        if std::fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            Ok(ferrite_core::attachment_transfer::upload_directory(
                path,
                self.directory_upload_connection()?,
            ))
        } else {
            Ok(ferrite_core::attachment_transfer::upload(
                path,
                self.attachment_connection()?,
            ))
        }
    }

    fn read_attachment(&self, path: PathBuf) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
        if !ferrite_core::attachment_transfer::is_retained_path(&path) {
            // The attachment op serves only what the Server retained; any
            // other file there is read as a tree's is.
            let connect = self.tree()?;
            return Ok(super::read_here(move || {
                let mut there = connect().map_err(|error| error.to_string())?;
                ferrite_core::tree::read_file(&mut *there, &path, ferrite_core::attachment_transfer::MAX_SIZE)
                    .map_err(|error| error.to_string())
            }));
        }
        let connect = self.attachment_connection()?;
        Ok(super::read_here(move || {
            ferrite_core::attachment_transfer::read(path, connect().map_err(|error| error.to_string())?).map_err(|error| error.to_string())
        }))
    }

    /// Read as the Server's image of it, the asynchronous Server read
    /// path. The display cache never replaces the Server-owned provider
    /// path.
    fn annotation_image(
        &mut self,
        thread: ThreadId,
        annotation: ferrite_core::browser_annotations::Annotation,
    ) -> super::Ask<PathBuf> {
        let Some(hash) = annotation.original_hash() else {
            return super::Ask::answered(Err(io::Error::other("This annotation has no screenshot")));
        };
        let image = match self.browser_capture_image(thread, hash.to_owned()) {
            Ok(image) => image,
            Err(error) => return super::Ask::answered(Err(error)),
        };
        super::Ask::of(super::read_here(move || {
            let png = image
                .recv_timeout(Duration::from_secs(30))
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            annotation
                .cache_wire_image(&png)
                .map_err(|error| error.to_string())
        }))
    }

    fn changes(&mut self, request: ferrite_core::changes::Request) -> io::Result<Receiver<io::Result<ferrite_core::changes::Snapshot>>> {
        self.ask(Op::Changes { request }, |done| match done {
            Done::Changes { reply } => reply.snapshot(),
            _ => None,
        })
    }

    fn set_file_staged(&mut self, request: ferrite_core::changes::Request) -> io::Result<Receiver<io::Result<()>>> {
        self.ask(Op::Changes { request }, |done| match done {
            Done::Changes { reply: ferrite_core::changes::Reply::Staged } => Some(()),
            _ => None,
        })
    }

    fn changes_revision(
        &mut self,
        request: ferrite_core::changes::Request,
    ) -> io::Result<Receiver<io::Result<Option<String>>>> {
        self.ask(Op::Changes { request }, |done| match done {
            Done::Changes { reply: ferrite_core::changes::Reply::Revision { revision } } => Some(revision),
            _ => None,
        })
    }

    fn search(&mut self, request: search::Request) -> io::Result<Receiver<io::Result<search::Reply>>> {
        self.ask(Op::Search { request }, |done| match done {
            Done::Search { reply } => Some(reply),
            _ => None,
        })
    }

    fn file_operation(
        &mut self,
        request: ferrite_core::file_operations::Request,
    ) -> io::Result<Receiver<io::Result<ferrite_core::file_operations::Reply>>> {
        self.ask(Op::FileOperation { request }, |done| match done {
            Done::FileOperation { reply } => Some(reply),
            _ => None,
        })
    }

    fn machine_load(&mut self) -> io::Result<Receiver<io::Result<MachineLoad>>> {
        self.ask(Op::MachineLoad, |done| match done {
            Done::MachineLoad { load } => Some(load),
            _ => None,
        })
    }

    fn repositories(&mut self) -> io::Result<Receiver<io::Result<ferrite_core::protocol::Repositories>>> {
        self.ask(Op::Repositories, |done| match done {
            Done::Repositories { projects } => Some(
                projects
                    .into_iter()
                    .map(|known| (known.project, known.repository))
                    .collect(),
            ),
            _ => None,
        })
    }

    fn review_diff(
        &mut self,
        path: &Path,
        read: &Read,
    ) -> io::Result<Receiver<io::Result<Vec<FileSides>>>> {
        let id = self
            .send_command(Op::review_read(path, read))
            .map_err(io::Error::from)?;
        let (answer, answered) = ferrite_core::doorbell::channel();
        self.reviews
            .insert(id, (path.to_path_buf(), read.clone(), answer));
        Ok(answered)
    }

    fn review_commits(
        &mut self,
        path: &Path,
    ) -> io::Result<Receiver<io::Result<Vec<CommitRow>>>> {
        let op = Op::ListCommits {
            path: path.to_path_buf(),
        };
        self.ask(op, |done| match done {
            Done::Commits { commits } => Some(commits.into_iter().map(Into::into).collect()),
            _ => None,
        })
    }

    fn search_repo(
        &mut self,
        path: &Path,
        query: &str,
    ) -> io::Result<Receiver<io::Result<SearchResults>>> {
        let op = Op::SearchRepo {
            path: path.to_path_buf(),
            query: query.to_string(),
        };
        self.ask(op, |done| match done {
            Done::Found {
                files,
                code,
                file_total,
                code_more,
            } => Some(ferrite_core::protocol::search_results(
                files, code, file_total, code_more,
            )),
            _ => None,
        })
    }

    fn read_review_file(
        &mut self,
        path: &Path,
        file: &str,
    ) -> io::Result<Receiver<io::Result<String>>> {
        let op = Op::ReadFile {
            path: path.to_path_buf(),
            file: file.to_string(),
        };
        self.ask(op, |done| match done {
            Done::Text { text } => Some(text),
            _ => None,
        })
    }

    fn review_pull_request_diff(
        &mut self,
        path: &Path,
        number: u64,
        url: Option<&str>,
    ) -> io::Result<Receiver<io::Result<Vec<FileSides>>>> {
        self.ask(
            Op::ReviewPullRequestDiff {
                path: path.to_path_buf(),
                number,
                url: url.map(Into::into),
            },
            |done| match done {
                Done::Review { files } => Some(files.into_iter().map(Into::into).collect()),
                _ => None,
            },
        )
    }

    fn review_pull_request(
        &mut self,
        path: &Path,
        number: Option<u64>,
        url: Option<&str>,
    ) -> io::Result<Receiver<io::Result<ReviewPullRequest>>> {
        let op = Op::ReviewPullRequest {
            path: path.to_path_buf(),
            number,
            url: url.map(Into::into),
        };
        self.ask(op, |done| match done {
            Done::ReviewPullRequest {
                noun,
                pr,
                note,
                unread,
            } => Some(ReviewPullRequest {
                noun,
                pr: pr.ok_or_else(|| note.unwrap_or_default()),
                unread,
            }),
            _ => None,
        })
    }

    fn write_pull_request(
        &mut self,
        path: &Path,
        url: &str,
        write: PrWrite,
    ) -> io::Result<Receiver<io::Result<()>>> {
        let op = Op::WritePullRequest {
            path: path.to_path_buf(),
            url: url.into(),
            write,
        };
        self.ask(op, |done| matches!(done, Done::Changed { .. }).then_some(()))
    }

    fn check_log(&mut self, path: &Path, url: &str) -> io::Result<Receiver<io::Result<String>>> {
        let op = Op::ReadCheckLog {
            path: path.to_path_buf(),
            url: url.to_string(),
        };
        self.ask(op, |done| match done {
            Done::CheckLog { log } => Some(log),
            _ => None,
        })
    }

    fn list_pull_requests(
        &mut self,
        path: &Path,
        filter: WirePrFilter,
    ) -> io::Result<Receiver<io::Result<ReviewPullRequests>>> {
        let op = Op::ListPullRequests {
            path: path.to_path_buf(),
            filter,
        };
        self.ask(op, |done| match done {
            Done::ReviewPullRequests {
                rows,
                more,
                note,
                unread,
            } => Some(ReviewPullRequests {
                list: match note {
                    Some(note) => Err(note),
                    None => Ok(WirePrList { rows, more }),
                },
                unread,
            }),
            _ => None,
        })
    }

    fn review_files(
        &mut self,
        path: &Path,
    ) -> io::Result<Receiver<io::Result<Vec<WorktreeEntry>>>> {
        let op = Op::ListFiles {
            path: path.to_path_buf(),
        };
        self.ask(op, |done| match done {
            Done::AllFiles { entries } => Some(entries.into_iter().map(Into::into).collect()),
            _ => None,
        })
    }

    fn review_bases(&mut self, path: &Path) -> io::Result<Receiver<io::Result<Bases>>> {
        let op = Op::ListBases {
            path: path.to_path_buf(),
        };
        self.ask(op, |done| match done {
            Done::Bases { bases, picked } => Some(ferrite_core::protocol::bases(bases, picked)),
            _ => None,
        })
    }

    fn pick_review_base(
        &mut self,
        path: &Path,
        base: &str,
    ) -> io::Result<Receiver<io::Result<()>>> {
        let op = Op::PickBase {
            path: path.to_path_buf(),
            base: base.to_string(),
        };
        self.ask(op, |done| match done {
            Done::Changed { .. } => Some(()),
            _ => None,
        })
    }

    fn pull_request(
        &mut self,
        path: &Path,
    ) -> io::Result<Receiver<io::Result<Option<PullRequest>>>> {
        let op = Op::PullRequest {
            path: path.to_path_buf(),
        };
        self.ask(op, |done| match done {
            Done::PullRequest { json } => Some(json.as_deref().and_then(parse_pr_json)),
            _ => None,
        })
    }

    /// A `watch_pr`: whether the PR is watched once the Server has it.
    fn watch_pr(&mut self, op: Op) -> io::Result<Receiver<io::Result<bool>>> {
        self.ask(op, |done| match done {
            Done::PrWatch { watching } => Some(watching),
            _ => None,
        })
    }

    /// A `cancel_delegate`: answered once the Server has cancelled it.
    fn cancel_delegate(&mut self, op: Op) -> io::Result<Receiver<io::Result<()>>> {
        self.ask(op, |done| matches!(done, Done::Changed { .. }).then_some(()))
    }

    /// A Server from before the ask refuses it.
    fn local_servers(&mut self, thread: ThreadId) -> io::Result<Receiver<io::Result<Vec<LocalServer>>>> {
        self.ask(Op::LocalServers { thread }, |done| match done {
            Done::LocalServers { servers } => Some(servers),
            _ => None,
        })
    }

    /// What a GitHub start's picker lists (#225).
    fn github_names(
        &mut self,
        ask: ferrite_core::protocol::GitHubAsk,
    ) -> io::Result<Receiver<io::Result<Vec<String>>>> {
        self.ask(Op::GitHub { ask }, |done| match done {
            Done::Names { names } => Some(names),
            _ => None,
        })
    }

    /// What the Server's machine has of the provider CLIs, or the update it
    /// ran: the Server's `Done`, for the caller to read.
    fn cli(
        &mut self,
        action: ferrite_core::protocol::CliAction,
    ) -> io::Result<Receiver<io::Result<Done>>> {
        self.ask(Op::Cli { action }, Some)
    }

    /// A step of signing the Server's machine's `provider` CLI in: an
    /// older Server answers `unsupported`.
    fn sign_in(
        &mut self,
        provider: ferrite_core::provider::Provider,
        step: ferrite_core::protocol::SignInStep,
    ) -> io::Result<Receiver<io::Result<Done>>> {
        self.ask(Op::SignIn { provider, step }, Some)
    }

    /// A step of the accounts the Server's machine holds: an older Server
    /// answers `unsupported`.
    fn accounts(&mut self, step: ferrite_core::protocol::AccountsStep) -> io::Result<Receiver<io::Result<Done>>> {
        self.ask(Op::Accounts { step }, Some)
    }

    fn remote(&mut self) -> Option<&mut Remote> {
        Some(self)
    }

    fn remote_ref(&self) -> Option<&Remote> {
        Some(self)
    }
}

/// A tree's side connection, and the endpoint that carries it.
struct Routed {
    exchange: ferrite_core::tree::Remote,
    _route: Endpoint,
}

impl ferrite_core::tree::Exchange for Routed {
    fn ask(&mut self, request: ferrite_core::tree::Request) -> io::Result<ferrite_core::tree::Asked> {
        self.exchange.ask(request)
    }

    fn answer(&mut self, asked: ferrite_core::tree::Asked) -> io::Result<ferrite_core::tree::Reply> {
        self.exchange.answer(asked)
    }
}

/// Attach to the Server: this computer's, started first when none runs
/// for `store` and `start` says so, or a machine's through its bridge.
/// `patience`: how long the Server is given to welcome it, if any.
fn attach_to(
    store: &std::path::Path,
    server: &Endpoint,
    hello: ClientMessage,
    patience: Option<Duration>,
    start: bool,
) -> io::Result<link::Attached> {
    match server {
        Endpoint::Local { executable } => {
            if start {
                ferrite_core::server::agent::ensure_running(store, executable)?;
            }
            match patience {
                Some(patience) => link::Client::attach_within(&link::address(store), hello, patience),
                None => link::Client::attach(&link::address(store), hello),
            }
        }
        Endpoint::Machine(bridge) => bridge.attach_within(hello, patience),
    }
}

/// `attached`, where its Server writes a Thread's history as this window reads
/// it. No Server that does not may show it anything (`HistoryShape`).
fn reads_ours(attached: link::Attached) -> io::Result<link::Attached> {
    match &attached.welcome {
        ServerMessage::Welcome { history, .. } if *history == Some(HistoryShape::OURS) => Ok(attached),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this server is another version of Ferrite than this window",
        )),
    }
}

/// This window on a connection that shows no Thread.
fn side_hello(attach: &Attach) -> ClientMessage {
    ClientMessage::Hello {
        generation: protocol::GENERATION,
        client: attach.client.clone(),
        capabilities: Vec::new(),
        history: None,
    }
}

/// Who this window is, that it draws Visuals when it can, and that it
/// lists the parked Threads its Server publishes (a Server from before
/// every window did sends them only to a window that says so).
fn hello(attach: &Attach) -> ClientMessage {
    let mut capabilities = Vec::new();
    if attach.renderer.is_some() {
        capabilities.push(Capability::RenderVisual);
    }
    if attach.browser {
        capabilities.push(Capability::ConversationBrowser);
        capabilities.push(Capability::BrowserDispatch);
    }
    capabilities.push(Capability::ParkedThreads);
    if attach.driven {
        capabilities.push(Capability::Driven);
    }
    ClientMessage::Hello {
        generation: protocol::GENERATION,
        client: attach.client.clone(),
        capabilities,
        history: Some(HistoryShape::OURS),
    }
}

/// Why what a failed restart held goes back.
fn not_restarted(reason: &str) -> String {
    format!("Ferrite did not restart: {reason}")
}

/// An act in flight when the connection went: the Server may have taken
/// it, and it is never sent again.
fn gone(reason: &str) -> WireError {
    WireError {
        code: ErrorCode::Unconfirmed,
        message: format!("{reason}; this may not have arrived"),
    }
}

/// How long the window's thread spent on each command it sent its Server:
/// waiting for the reply (`execute`), or only sending it (an ask). What the
/// tests read to show which asks hold the window (ADR 0041). It records
/// only between `start` and `take`, and only in tests and test-support
/// builds.
#[cfg(any(test, feature = "test-support"))]
pub mod waits {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use ferrite_core::protocol::Op;

    /// One command: its `op` as the wire names it, whether the window
    /// waited for its reply, and how long the window's thread spent on it.
    #[derive(Debug, Clone)]
    pub struct Wait {
        pub op: String,
        pub waited: bool,
        pub took: Duration,
    }

    static RECORDING: AtomicBool = AtomicBool::new(false);
    static WAITS: Mutex<Vec<Wait>> = Mutex::new(Vec::new());

    /// Record from now on, forgetting what was recorded before.
    pub fn start() {
        WAITS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        RECORDING.store(true, Ordering::SeqCst);
    }

    /// What was recorded since `start`, which stops recording.
    pub fn take() -> Vec<Wait> {
        RECORDING.store(false, Ordering::SeqCst);
        std::mem::take(&mut *WAITS.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Times one command from its making to its drop.
    pub(crate) struct Timing(Option<(String, bool, Instant)>);

    impl Timing {
        pub(crate) fn of(op: &Op, waited: bool) -> Self {
            if !RECORDING.load(Ordering::SeqCst) {
                return Self(None);
            }
            let name = serde_json::to_value(op)
                .ok()
                .and_then(|value| value["op"].as_str().map(str::to_owned))
                .unwrap_or_default();
            Self(Some((name, waited, Instant::now())))
        }
    }

    impl Drop for Timing {
        fn drop(&mut self) {
            if let Some((op, waited, from)) = self.0.take() {
                let took = from.elapsed();
                WAITS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Wait { op, waited, took });
            }
        }
    }
}

#[cfg(test)]
mod tests;

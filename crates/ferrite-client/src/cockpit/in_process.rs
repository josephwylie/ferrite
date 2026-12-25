//! An Engine in this process (ADR 0049): what the tests, the demo and the
//! visual reference run in place of a Server, behind the same `Link` a
//! Server is reached through. It is a fixture: only a build with
//! `test-support` compiles it, and a released window holds only Servers.
//! An act is the command a Server reads off its socket, answered by the
//! Engine code the Server runs; in debug builds each command, reply and
//! message crosses as its encoded line, so nothing escapes the contract.
//! It also stands in for what a Server's machine has besides its Engine —
//! the forge, the GitHub login, the Factory, the disk — with what a
//! fixture world says of them.

use std::collections::{HashMap, HashSet};
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use ferrite_engine::engine::{AgentLaunch, Engine, Preparation, RssSampler, SpawnRequest, Spawner};
use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::clock::ServerClock;
use ferrite_engine::connection::Connection;
use ferrite_engine::engine::Launch;
use ferrite_core::local_server::LocalServer;
use ferrite_core::machine::Bridge;
use ferrite_core::machine_load::MachineLoad;
use ferrite_core::protocol::{
    CliAction, ClientMessage, Command, Done, GitHubAsk, Op, ReviewPullRequest, ReviewPullRequests,
    ServerMessage, WirePrFilter,
};
use ferrite_core::provider::Provider;
use ferrite_core::pull_request::PrWrite;
use ferrite_core::roster::DraftId;
use ferrite_core::search;
use ferrite_engine::store::Store;
use ferrite_core::activity::Subject;
use ferrite_core::thread_log::page::Page;
use ferrite_core::transcript::{BlockId, Input};
use ferrite_core::{MachineId, MachineKey, ThreadId, ThreadKey};
use ferrite_reviewr::ferrite::{Bases, FileSides, Read};
use ferrite_reviewr::forge::PrView;
use ferrite_reviewr::git::{CommitRow, WorktreeEntry};
use ferrite_reviewr::search::SearchResults;

use super::held::{Executed, HeldMachine, Link};
use super::remote::{Answer, Arrival};
use super::{read_here, Ask, Cockpit};

mod factory;

/// The window number an Engine in this process knows its one window by.
const IN_PROCESS_WINDOW: u64 = 0;

/// One machine's Engine, run by its window, and the fixture world around
/// it.
pub(super) struct InProcess {
    pub(super) engine: Engine,
    /// Its Server is one from before `Capability::ForkOf`
    /// (`fixture_server_before_fork_of`).
    before_fork_of: bool,
    /// Its Server is one from before `Capability::GivesBack`
    /// (`fixture_server_gives_nothing_back`).
    gives_nothing_back: bool,
    /// The self-hosted forges a review's pull request is read from
    /// (`settings_changed`).
    forge: ferrite_reviewr::config::PluginConfig,
    /// What its forge says (`fixture_forge`), by checkout (`checkout_key`):
    /// answered in place of its CLI.
    forge_fixture: HashMap<PathBuf, PrView>,
    /// Its pull requests read by number, their diffs, and its lists.
    forge_numbered: HashMap<(PathBuf, u64), ReviewPullRequest>,
    forge_diffs: HashMap<(PathBuf, u64), Vec<FileSides>>,
    /// The address each published diff was asked for at.
    forge_diffs_asked: Vec<Option<String>>,
    forge_lists: HashMap<(PathBuf, WirePrFilter), ReviewPullRequests>,
    /// The checkouts whose whole-PR reads wait for a test's answer
    /// (`fixture_hold_pr_reads`), and the reads waiting.
    forge_held: HashSet<PathBuf>,
    held_reads: Vec<HeldRead>,
    held_writes: Vec<HeldWrite>,
    /// The logs of its failed checks (`fixture_check_log`), by url.
    check_logs: HashMap<String, String>,
    /// What its disk says is free (`fixture_free_disk`), in place of the
    /// volume.
    free_disk: Option<u64>,
    /// What its Server says of its load (`fixture_machine_load`).
    machine_load: Option<MachineLoad>,
    /// Where its sessions to import are (`fixture_session_roots`): none
    /// until a test gives it some.
    session_roots: Vec<(Provider, PathBuf)>,
    /// Its Server accepts every browser act (`fixture_browser_accepts`),
    /// answering an empty browser.
    browser_accepts: bool,
    /// Its Factory, answering Factory asks as a Server's would.
    factory: factory::FactoryFixture,
    changes_watched: std::sync::Arc<ferrite_core::changes::Watches>,
    said: std::sync::Arc<ferrite_engine::store::Said>,
    /// What its Server said besides its Engine, for the next `poll`.
    heard: Vec<ServerMessage>,
    /// What its window waits for of its Threads' histories (`say`).
    sends: Connection,
}

impl InProcess {
    /// What was asked is done by the time it is answered: no other window
    /// waits on this one's disk.
    fn await_changes(&mut self) {
        while self.engine.saves_a_change() || self.engine.reads_a_log() {
            std::thread::sleep(std::time::Duration::from_millis(1));
            self.engine.settle_saves();
            self.engine.pump();
        }
    }

    fn new(engine: Engine) -> Self {
        Self {
            engine,
            before_fork_of: false,
            gives_nothing_back: false,
            forge: Default::default(),
            forge_fixture: HashMap::new(),
            forge_numbered: HashMap::new(),
            forge_diffs: HashMap::new(),
            forge_diffs_asked: Vec::new(),
            forge_lists: HashMap::new(),
            forge_held: HashSet::new(),
            held_reads: Vec::new(),
            held_writes: Vec::new(),
            check_logs: HashMap::new(),
            free_disk: None,
            machine_load: None,
            session_roots: Vec::new(),
            browser_accepts: false,
            factory: Default::default(),
            changes_watched: Default::default(),
            said: Default::default(),
            heard: Vec::new(),
            sends: Connection::unserved(),
        }
    }

    /// Whether its forge answers for the checkout at `path`.
    fn has_forge_fixture(&self, path: &Path) -> bool {
        let path = checkout_key(path);
        self.forge_fixture.contains_key(&path)
            || self
                .forge_numbered
                .keys()
                .any(|(fixture, _)| *fixture == path)
            || self.forge_lists.keys().any(|(fixture, _)| *fixture == path)
            || self.forge_diffs.keys().any(|(fixture, _)| *fixture == path)
    }
}

/// The checkout at `path` as its forge fixtures name it: resolved, as the
/// registry holds a Project's root, so a path reached through a symlink
/// (macOS's `/var` is `/private/var`) names the same checkout.
fn checkout_key(path: &Path) -> PathBuf {
    ferrite_core::git_read::canonical(path)
}

impl Link for InProcess {
    /// What its Engine published, each message crossing as its encoded
    /// line in debug builds, then the first sends that settled and what
    /// its fixture world's Server said.
    fn poll(&mut self) -> Vec<Arrival> {
        let before_fork_of = self.before_fork_of;
        let gives_nothing_back = self.gives_nothing_back;
        let mut arrived: Vec<Arrival> = self
            .engine
            .take_messages()
            .into_iter()
            .map(|message| match message {
                ServerMessage::Focus { thread, .. } if before_fork_of => ServerMessage::Focus {
                    thread,
                    fork_of: None,
                },
                ServerMessage::Thread { revision, mut state } if gives_nothing_back => {
                    state.recovered.clear();
                    ServerMessage::Thread { revision, state }
                }
                message => message,
            })
            .map(|message| Arrival::Message(crossed(message)))
            .collect();
        arrived.extend(
            self.engine
                .take_bootstrap_results()
                .into_iter()
                .map(Arrival::Started),
        );
        arrived.extend(self.heard.drain(..).map(Arrival::Message));
        arrived
    }

    fn boot(&self) -> Instant {
        self.engine.boot()
    }

    /// This computer's.
    fn clock(&self) -> ServerClock {
        ServerClock::default()
    }

    fn bridge(&self) -> Option<&Arc<Bridge>> {
        None
    }

    fn reaches_server(&self) -> bool {
        true
    }

    /// It is this build's, so it does, unless its fixture world's Server
    /// is older.
    fn names_fork_owners(&self) -> bool {
        !self.before_fork_of
    }

    /// It is this build's, so it does.
    fn starts_pinned(&self) -> bool {
        true
    }

    /// It is this build's, so it does.
    fn holds_endpoints(&self) -> bool {
        true
    }

    /// It is this build's, so it does, unless its fixture world's Server
    /// is older.
    fn gives_back(&self) -> bool {
        !self.gives_nothing_back
    }

    fn answers_now(&self) -> bool {
        true
    }

    fn execute(&mut self, op: Op) -> Executed {
        let executed = self.engine.execute_saved(&commanded(op));
        self.await_changes();
        replied(executed)
    }

    fn tell(&mut self, op: Op) {
        match op {
            // What only a window knows, as a Server hears it of each.
            Op::Focused { .. } | Op::Composing { .. } => {
                self.engine.window_says(IN_PROCESS_WINDOW, &op)
            }
            op => said(self.execute(op)),
        }
    }

    fn ask_act(&mut self, op: Op, answer: Answer) {
        let reply = match op {
            Op::BrowserAttach { .. }
            | Op::Browser { .. }
            | Op::BrowserReclaimed { .. }
            | Op::BrowserPage { .. }
                if self.browser_accepts =>
            {
                Ok(Some(Done::Browser {
                    state: Default::default(),
                }))
            }
            op => self.execute(op),
        };
        answer(reply);
    }

    /// As its Server does, but that this waits for what is read of a log. Its
    /// window holds nothing more of a Thread than a Server's does.
    fn say(&mut self, message: ClientMessage) -> Vec<ServerMessage> {
        let owe = |thread, number| self.sends.owe(thread, number).expect("it never lags");
        match crossed(message) {
            ClientMessage::Watch { thread, .. } => {
                let owed = owe(thread, None);
                self.engine.open_for_window(thread, owed);
            }
            ClientMessage::ReadHistory { thread, question } => {
                let owed = owe(thread, Some(question.number()));
                self.engine.answer_window(thread, question, owed);
            }
            _ => {}
        }
        let mut answers = Vec::new();
        while self.sends.waiting() > 0 {
            match self.sends.pop() {
                Some(answer) => answers.push(crossed(answer)),
                None => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
        answers
    }

    fn bootstrap(&mut self, draft: DraftId, _: &str, op: Op) -> io::Result<Option<ThreadId>> {
        let started = self.engine.bootstrap_command(draft, &commanded(op));
        if let Ok(thread) = &started {
            self.engine.await_first_prompt(*thread);
        }
        if let Err(error) = replied(started.map(|_| None)) {
            return Err(error.into());
        }
        // Ready at once, it is answered now, not told of at the next poll.
        let settled = self.engine.take_bootstrap_result(draft);
        settled.map(|settled| Ok(settled.result?.thread)).transpose()
    }

    fn draft_starting(&self, draft: DraftId) -> bool {
        self.engine.draft_thread(draft).is_some()
    }

    fn draft_thread(&self, draft: DraftId) -> Option<ThreadId> {
        self.engine.draft_thread(draft)
    }

    fn cancel_bootstrap(&mut self, draft: DraftId) -> io::Result<bool> {
        self.engine.cancel_draft_start(draft)
    }

    fn settings_changed(&mut self, settings: &ferrite_core::settings::Settings) {
        self.forge = settings.forge_hosts.review_config();
        self.engine.apply_settings(settings);
    }

    fn pump(&mut self) {
        self.engine.pump();
        self.await_changes();
    }

    fn sweep(&mut self) -> Vec<ferrite_core::memory::Restart> {
        self.engine.sweep()
    }

    fn halt_sessions(&mut self) {
        self.engine.halt_sessions();
    }

    /// Answered by its fixture world's Factory, which tells the window its
    /// board as a Server's does; an Engine has no Factory of its own.
    fn factory(&mut self, op: Op) -> io::Result<Option<Done>> {
        let Some((done, board)) = self.factory.execute(op) else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this window runs its agents itself",
            ));
        };
        if let Some(board) = board {
            // It rings as a Server's message does (ADR 0041).
            ferrite_core::doorbell::ring();
            self.heard.push(ServerMessage::Factory { revision: 0, board });
        }
        done
    }

    /// What its Spawner lists, else the files under its roots, at once.
    fn list_sessions(&mut self, cap: usize) -> Ask<ferrite_core::session_file::Found> {
        let roots = self.session_roots.clone();
        match self.engine.discover_sessions(roots.clone(), cap) {
            Some(listing) => Ask::of(listing),
            None => Ask::answered(Ok(ferrite_core::session_file::Found {
                sessions: ferrite_core::session_file::candidates(&roots, cap),
                roots: roots.into_iter().map(|(_, root)| root).collect(),
            })),
        }
    }

    /// Only a Server counts it.
    fn usage_history(&mut self) -> Ask<ferrite_core::usage_history::UsageHistory> {
        Ask::answered(Ok(Default::default()))
    }

    /// What its Spawner lists; one that lists none says so, as a Server's
    /// does, rather than claim nothing is installed.
    fn list_commands(&mut self, provider: Provider, cwd: &Path) -> Ask<Vec<ferrite_core::SessionCommand>> {
        match self.engine.discover_commands(provider, cwd) {
            Some(listing) => Ask::of(listing),
            None => Ask::answered(Err(io::Error::other("this machine lists no commands"))),
        }
    }

    /// Read off its Store at once, as a Server reads it off its pump.
    fn read_transcript(&mut self, thread: ThreadId) -> Ask<String> {
        let text = self.engine.store().full_history_text(thread);
        Ask::answered(text.map_err(io::Error::other))
    }

    fn read_rows(
        &mut self,
        thread: ThreadId,
        subject: Subject,
        names: &RangeInclusive<BlockId>,
    ) -> Ask<Page> {
        let told = |page: Result<Page, String>| page.map_err(io::Error::other);
        Ask::of(self.engine.read_rows(thread, subject, names.clone(), told))
    }

    fn search_files(
        &mut self,
        thread: ThreadId,
        query: &str,
    ) -> io::Result<Receiver<io::Result<Vec<ferrite_core::prompt_files::FileSuggestion>>>> {
        self.engine.search_files(thread, query)
    }

    fn upload_attachment(&self, path: PathBuf) -> io::Result<ferrite_core::attachment_transfer::Upload> {
        let store = self.engine.store().dir().to_path_buf();
        if std::fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            let attachments_root = store.join("attachments");
            Ok(ferrite_core::attachment_transfer::upload_directory(path, move || {
                Ok((
                    attachments_root,
                    Box::new(ferrite_core::tree::Local::default())
                        as Box<dyn ferrite_core::tree::Exchange>,
                ))
            }))
        } else {
            Ok(ferrite_core::attachment_transfer::upload(path, move || {
                let mut session = ferrite_core::attachment_transfer::Session::new(store);
                Ok(Box::new(move |request| session.execute(request)))
            }))
        }
    }

    fn read_attachment(&self, path: PathBuf) -> io::Result<Receiver<io::Result<Vec<u8>>>> {
        let store = self.engine.store().dir().to_path_buf();
        Ok(read_here(move || {
            let mut session = ferrite_core::attachment_transfer::Session::new(store);
            ferrite_core::attachment_transfer::read(path, |request| session.execute(request))
                .map_err(|error| error.to_string())
        }))
    }

    /// Read from where its browser left it on this disk.
    fn annotation_image(
        &mut self,
        _: ThreadId,
        annotation: ferrite_core::browser_annotations::Annotation,
    ) -> Ask<PathBuf> {
        Ask::of(read_here(move || {
            annotation
                .local_image()
                .and_then(|bytes| annotation.cache_image(&bytes))
                .map_err(|error| error.to_string())
        }))
    }

    // Its machine's reads, each here on a thread of its own, as a Server's
    // would be answered.

    fn changes(
        &mut self,
        request: ferrite_core::changes::Request,
    ) -> io::Result<Receiver<io::Result<ferrite_core::changes::Snapshot>>> {
        let watched = self.changes_watched.clone();
        Ok(read_here(move || {
            ferrite_core::changes::execute(request, &watched)?
                .snapshot()
                .ok_or_else(|| "Missing Changes snapshot".into())
        }))
    }

    fn set_file_staged(&mut self, request: ferrite_core::changes::Request) -> io::Result<Receiver<io::Result<()>>> {
        let watched = self.changes_watched.clone();
        Ok(read_here(move || ferrite_core::changes::execute(request, &watched).map(|_| ())))
    }

    fn changes_revision(
        &mut self,
        request: ferrite_core::changes::Request,
    ) -> io::Result<Receiver<io::Result<Option<String>>>> {
        let watched = self.changes_watched.clone();
        Ok(read_here(move || match ferrite_core::changes::execute(request, &watched)? {
            ferrite_core::changes::Reply::Revision { revision } => Ok(revision),
            _ => Err("Missing Changes revision".into()),
        }))
    }

    fn search(&mut self, request: search::Request) -> io::Result<Receiver<io::Result<search::Reply>>> {
        match request {
            search::Request::Find { query } => {
                let (said, store) = (self.said.clone(), self.engine.store().clone());
                let find = move || said.find(&store, &query).map(search::Reply::Found);
                Ok(read_here(move || find().map_err(|error| error.to_string())))
            }
            search::Request::Within { thread, subject, needle } => {
                let told = |found: Result<_, String>| found.map(search::Reply::Within).map_err(io::Error::other);
                Ok(self.engine.find_within(IN_PROCESS_WINDOW, thread, subject, needle, told))
            }
        }
    }

    fn file_operation(
        &mut self,
        request: ferrite_core::file_operations::Request,
    ) -> io::Result<Receiver<io::Result<ferrite_core::file_operations::Reply>>> {
        Ok(read_here(move || {
            ferrite_core::file_operations::execute(request).map_err(|error| error.to_string())
        }))
    }

    /// The Server's to read: an Engine in the window has none but a
    /// fixture's.
    fn machine_load(&mut self) -> io::Result<Receiver<io::Result<MachineLoad>>> {
        let load = self.machine_load.clone().ok_or(io::ErrorKind::Unsupported)?;
        // Answered at once: a thread of its own lands whenever it runs,
        // while a test's clock moves on.
        let (answer, answered) = ferrite_core::doorbell::channel();
        let _ = answer.send(Ok(load));
        Ok(answered)
    }

    fn repositories(&mut self) -> io::Result<Receiver<io::Result<ferrite_core::protocol::Repositories>>> {
        let read = self.engine.repositories();
        Ok(read_here(move || Ok(read())))
    }

    fn review_diff(&mut self, path: &Path, read: &Read) -> io::Result<Receiver<io::Result<Vec<FileSides>>>> {
        let (path, read) = (path.to_path_buf(), read.clone());
        Ok(read_here(move || ferrite_reviewr::ferrite::review(&path, &read)))
    }

    fn review_commits(&mut self, path: &Path) -> io::Result<Receiver<io::Result<Vec<CommitRow>>>> {
        let path = path.to_path_buf();
        Ok(read_here(move || ferrite_reviewr::ferrite::commits(&path)))
    }

    fn search_repo(&mut self, path: &Path, query: &str) -> io::Result<Receiver<io::Result<SearchResults>>> {
        let (path, query) = (path.to_path_buf(), query.to_string());
        Ok(read_here(move || ferrite_reviewr::ferrite::search(&path, &query)))
    }

    fn read_review_file(&mut self, path: &Path, file: &str) -> io::Result<Receiver<io::Result<String>>> {
        let (path, file) = (path.to_path_buf(), file.to_string());
        Ok(read_here(move || {
            ferrite_reviewr::ferrite::read_file(&path, &file)
                .map_err(|notice| notice.message().to_string())
        }))
    }

    fn review_pull_request_diff(
        &mut self,
        path: &Path,
        number: u64,
        url: Option<&str>,
    ) -> io::Result<Receiver<io::Result<Vec<FileSides>>>> {
        self.forge_diffs_asked.push(url.map(Into::into));
        if let Some(files) = self.forge_diffs.get(&(checkout_key(path), number)).cloned() {
            return Ok(read_here(move || Ok(files)));
        }
        if self.has_forge_fixture(path) {
            return Ok(read_here(|| Err("No published diff fixture for this pull request".to_string())));
        }
        let (path, forge, url) = (path.to_path_buf(), self.forge.clone(), url.map(String::from));
        Ok(read_here(move || {
            ferrite_reviewr::forge::diff_numbered(&path, &forge, number, url.as_deref())
        }))
    }

    fn review_pull_request(
        &mut self,
        path: &Path,
        number: Option<u64>,
        url: Option<&str>,
    ) -> io::Result<Receiver<io::Result<ReviewPullRequest>>> {
        if self.forge_held.contains(&checkout_key(path)) {
            let (answer, answered) = ferrite_core::doorbell::channel();
            self.held_reads.push(HeldRead {
                path: path.to_path_buf(),
                url: url.map(Into::into),
                answer,
            });
            return Ok(answered);
        }
        if let Some(read) =
            number.and_then(|number| self.forge_numbered.get(&(checkout_key(path), number)))
        {
            let read = read.clone();
            return Ok(read_here(move || Ok(read)));
        }
        if let Some(view) = self.forge_fixture.get(&checkout_key(path)).cloned() {
            let view = if number.is_none_or(|number| matches!(&view, PrView::Pr(pr) if pr.number == number)) {
                view
            } else {
                PrView::NoPr
            };
            return Ok(read_here(move || Ok(ReviewPullRequest::of(view, "PR"))));
        }
        let (path, forge, url) = (path.to_path_buf(), self.forge.clone(), url.map(String::from));
        Ok(read_here(move || {
            let (view, noun) = match number {
                Some(number) => {
                    ferrite_reviewr::ferrite::pull_request_numbered(&path, &forge, number, url.as_deref())
                }
                None => ferrite_reviewr::ferrite::pull_request(&path, &forge),
            };
            Ok(ReviewPullRequest::of(view, noun))
        }))
    }

    fn write_pull_request(
        &mut self,
        path: &Path,
        url: &str,
        write: PrWrite,
    ) -> io::Result<Receiver<io::Result<()>>> {
        if self.has_forge_fixture(path) {
            let (answer, answered) = ferrite_core::doorbell::channel();
            self.held_writes.push(HeldWrite { url: url.into(), write, answer });
            return Ok(answered);
        }
        let (path, url) = (path.to_path_buf(), url.to_string());
        Ok(read_here(move || write.run(&path, &url)))
    }

    fn check_log(&mut self, path: &Path, url: &str) -> io::Result<Receiver<io::Result<String>>> {
        if self.has_forge_fixture(path) {
            let log = self.check_logs.get(url).cloned();
            return Ok(read_here(move || log.ok_or_else(|| "log not found".to_string())));
        }
        let (path, url) = (path.to_path_buf(), url.to_string());
        Ok(read_here(move || ferrite_core::pull_request::failed_log(&path, &url)))
    }

    fn list_pull_requests(
        &mut self,
        path: &Path,
        filter: WirePrFilter,
    ) -> io::Result<Receiver<io::Result<ReviewPullRequests>>> {
        if let Some(list) = self.forge_lists.get(&(checkout_key(path), filter)).cloned() {
            return Ok(read_here(move || Ok(list)));
        }
        let (path, forge) = (path.to_path_buf(), self.forge.clone());
        Ok(read_here(move || {
            let list = ferrite_reviewr::forge::list(&path, &forge, filter.into());
            Ok(ReviewPullRequests::of(list, "PR"))
        }))
    }

    fn review_files(&mut self, path: &Path) -> io::Result<Receiver<io::Result<Vec<WorktreeEntry>>>> {
        let path = path.to_path_buf();
        Ok(read_here(move || ferrite_reviewr::ferrite::all_files(&path)))
    }

    fn review_bases(&mut self, path: &Path) -> io::Result<Receiver<io::Result<Bases>>> {
        let path = path.to_path_buf();
        Ok(read_here(move || ferrite_reviewr::ferrite::bases(&path)))
    }

    fn pick_review_base(&mut self, path: &Path, base: &str) -> io::Result<Receiver<io::Result<()>>> {
        let (path, base) = (path.to_path_buf(), base.to_string());
        Ok(read_here(move || ferrite_reviewr::ferrite::pick_base(&path, &base)))
    }

    fn pull_request(
        &mut self,
        path: &Path,
    ) -> io::Result<Receiver<io::Result<Option<ferrite_core::pull_request::PullRequest>>>> {
        if let Some(view) = self.forge_fixture.get(&checkout_key(path)) {
            let reading = match view.retry_remedy() {
                Some(why) => Err(why),
                None => Ok(ferrite_core::pull_request::PullRequest::of_view(view)),
            };
            return Ok(read_here(move || reading));
        }
        let path = path.to_path_buf();
        Ok(read_here(move || ferrite_engine::workspace::pull_request(&path)))
    }

    /// Only stopped here: a new watch is a Server's watcher's.
    fn watch_pr(&mut self, op: Op) -> io::Result<Receiver<io::Result<bool>>> {
        let done = self.execute(op);
        Ok(read_here(move || match done {
            Ok(Some(Done::PrWatch { watching })) => Ok(watching),
            Ok(_) => Err("the server answered something else".to_string()),
            Err(error) => Err(error.message),
        }))
    }

    /// Refused: an Engine in this process follows no Delegate.
    fn cancel_delegate(&mut self, op: Op) -> io::Result<Receiver<io::Result<()>>> {
        let done = self.execute(op);
        Ok(read_here(move || done.map(drop).map_err(|error| error.message)))
    }

    fn local_servers(&mut self, thread: ThreadId) -> io::Result<Receiver<io::Result<Vec<LocalServer>>>> {
        let owner = self.engine.local_servers(thread);
        Ok(read_here(move || owner.servers().map_err(|error| error.to_string())))
    }

    /// Its fixture world's GitHub login, else `gh` on this computer.
    fn github_names(&mut self, ask: GitHubAsk) -> io::Result<Receiver<io::Result<Vec<String>>>> {
        if let Some(names) = self.factory.github_names(&ask) {
            return Ok(read_here(move || Ok(names)));
        }
        Ok(read_here(move || {
            use ferrite_engine::github::GitHub;
            let gh = ferrite_engine::github::Gh;
            match ask {
                GitHubAsk::Repositories => gh.repositories(),
                GitHubAsk::Labels { repository } => gh.labels(&repository),
                GitHubAsk::Unknown => Ok(Vec::new()),
            }
        }))
    }

    fn cli(&mut self, action: CliAction) -> io::Result<Receiver<io::Result<Done>>> {
        Ok(read_here(move || {
            ferrite_engine::providers::clis::perform(&ferrite_engine::providers::clis::Host, &action)
                .map_err(|error| error.message)
        }))
    }

    /// This computer's CLI signs in by itself: it opens its own browser.
    fn sign_in(
        &mut self,
        _: Provider,
        _: ferrite_core::protocol::SignInStep,
    ) -> io::Result<Receiver<io::Result<Done>>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a window that runs its own agents signs no CLI in",
        ))
    }

    /// Only a Server holds accounts.
    fn accounts(&mut self, _: ferrite_core::protocol::AccountsStep) -> io::Result<Receiver<io::Result<Done>>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a window that runs its own agents holds no accounts",
        ))
    }

    fn in_process(&mut self) -> Option<&mut InProcess> {
        Some(self)
    }

    fn in_process_ref(&self) -> Option<&InProcess> {
        Some(self)
    }
}

/// An Op as the Server reads it off the socket.
fn commanded(op: Op) -> Op {
    let ClientMessage::Command(Command { op, .. }) =
        crossed(ClientMessage::Command(Command { id: 0, op }))
    else {
        unreachable!("a command decodes as a command")
    };
    op
}

/// A command's outcome as the window reads the Server's reply.
fn replied(executed: Executed) -> Executed {
    let (ok, error) = match executed {
        Ok(ok) => (ok, None),
        Err(error) => (None, Some(error)),
    };
    let ServerMessage::Reply { ok, error, .. } = crossed(ServerMessage::Reply { id: 0, ok, error })
    else {
        unreachable!("a reply decodes as a reply")
    };
    error.map_or(Ok(ok), Err)
}

/// A message as the other end of a socket reads it: in debug builds, its
/// encoded line decoded again.
fn crossed<T: serde::Serialize + serde::de::DeserializeOwned>(message: T) -> T {
    #[cfg(debug_assertions)]
    let message = {
        let line = ferrite_core::protocol::encode(&message);
        ferrite_core::protocol::decode(&line[..line.len() - 1])
            .expect("every message decodes as it encoded")
    };
    message
}

/// A whole-PR read a fixture world holds (`Cockpit::fixture_hold_pr_reads`):
/// the window waits on it until a test answers.
pub struct HeldRead {
    pub path: PathBuf,
    pub url: Option<String>,
    answer: ferrite_core::doorbell::Sender<io::Result<ferrite_core::protocol::ReviewPullRequest>>,
}

impl HeldRead {
    pub fn answer(self, read: ferrite_core::protocol::ReviewPullRequest) {
        let _ = self.answer.send(Ok(read));
    }

    pub fn fail(self, why: &str) {
        let _ = self.answer.send(Err(io::Error::other(why.to_string())));
    }
}

/// A change to a pull request a fixture world's forge was asked for: the
/// window waits on it until a test answers.
pub struct HeldWrite {
    pub url: String,
    pub write: PrWrite,
    answer: ferrite_core::doorbell::Sender<io::Result<()>>,
}

impl HeldWrite {
    /// Done, or refused in the forge's words.
    pub fn answer(self, done: Result<(), &str>) {
        let _ = self.answer.send(done.map_err(|why| io::Error::other(why.to_string())));
    }
}

/// A command that changes something the window will hear about. A refusal
/// is logged: the act's own effect (or its absence) is what the window
/// shows.
fn said(executed: Executed) {
    if let Err(error) = executed {
        ferrite_core::log!("the server refused an act: {}", error.message);
    }
}

/// A window driving Engines of its own, in this process: a fixture world.
impl Cockpit {
    /// A window driving an Engine of its own, in this process: this
    /// computer.
    pub fn try_new(store: Store, spawner: Box<dyn Spawner>) -> io::Result<Self> {
        let mut cockpit = Self::empty();
        cockpit.hold_machine(Self::in_process_machine(store, spawner, MachineKey(None))?);
        Ok(cockpit)
    }

    /// Test and embedding convenience. The application uses `try_new` so a
    /// protected or incompatible registry is reported instead of replaced.
    pub fn new(store: Store, spawner: Box<dyn Spawner>) -> Self {
        Self::try_new(store, spawner).expect("the workspace registry opens")
    }

    /// An Engine of its own in this process, saved as `saved_as`.
    fn in_process_machine(
        store: Store,
        spawner: Box<dyn Spawner>,
        saved_as: MachineKey,
    ) -> io::Result<HeldMachine> {
        let mut engine = Engine::try_new(store, spawner)?;
        // Its window pumps it: a park is listed by the pump that parked it.
        engine.read_parked_in_place();
        Ok(HeldMachine::new(Box::new(InProcess::new(engine)), saved_as))
    }

    fn hold_machine(&mut self, machine: HeldMachine) -> MachineId {
        let id = machine.id;
        self.machines.insert(id, machine);
        self.roster.set_start(self.start_machine());
        self.receive_from(id);
        id
    }

    /// The first machine the window holds: what a fixture world with one
    /// machine names when it names none.
    fn first(&self) -> MachineId {
        *self.machines.keys().next().expect("the window holds a machine")
    }

    /// The Engine in this process of the first machine the window holds:
    /// what only the demo and the tests drive — fixtures, injected inputs,
    /// the launch-time revival a Server does for itself. It rings the
    /// bell, as an act does.
    fn in_process(&mut self) -> &mut Engine {
        let first = self.first();
        self.in_process_at(first)
    }

    /// The Engine in this process that `key`'s Thread runs in.
    fn in_process_of(&mut self, key: ThreadKey) -> &mut Engine {
        self.in_process_at(key.machine())
    }

    fn in_process_at(&mut self, machine: MachineId) -> &mut Engine {
        ferrite_core::doorbell::ring();
        let link = &mut self
            .machines
            .get_mut(&machine)
            .expect("the Thread's machine is held")
            .link;
        &mut link
            .in_process()
            .expect("only an Engine in this process takes this act")
            .engine
    }

    /// The fixture world: what the first machine's Engine in this process
    /// stands in for besides itself.
    fn fixture(&mut self) -> &mut InProcess {
        let first = self.first();
        self.machines
            .get_mut(&first)
            .expect("held")
            .link
            .in_process()
            .expect("a fixture world runs its Engine in this process")
    }

    /// The fixture world, when the window's first machine is one.
    fn fixture_ref(&self) -> Option<&InProcess> {
        self.machines.values().next()?.link.in_process_ref()
    }

    /// A message a fixture world's Server (its first machine's) would have
    /// sent.
    fn receive_fixture(&mut self, message: ServerMessage) {
        // It rings as a Server's message does (ADR 0041).
        ferrite_core::doorbell::ring();
        self.arrive(self.first(), vec![Arrival::Message(message)]);
    }
}

/// What only an Engine in this process is told: injected input and the
/// fixtures a test or a scene sets in it, each taken in at once.
impl Cockpit {
    /// Watch Session memory in this process. A Server watches its own.
    pub fn watch_memory(&mut self, sampler: Box<dyn RssSampler>, limit: u64) {
        self.in_process().watch_memory(sampler, limit);
        self.receive();
    }

    /// Something only `--demo` and the tests put in a Pane directly.
    pub fn apply_input(&mut self, thread: ThreadKey, input: Input) {
        self.in_process_of(thread)
            .apply_input(thread.thread(), input);
        self.receive_from(thread.machine());
    }

    pub fn answer(&mut self, thread: ThreadKey, id: &str) -> bool {
        let answered = self.in_process_of(thread).answer(thread.thread(), id);
        self.receive_from(thread.machine());
        answered
    }

    /// Whether completed turns predict a follow-up, in this process; a
    /// window attached to a Server says `settings_changed`.
    pub fn set_suggestions_enabled(&mut self, enabled: bool) {
        self.in_process().set_suggestions_enabled(enabled);
        self.receive();
    }

    pub fn deliver_suggestion(&mut self, thread: ThreadKey, text: String) {
        self.in_process_of(thread)
            .deliver_suggestion(thread.thread(), text)
    }

    pub fn set_notification_grace(&mut self, grace: Duration) {
        self.in_process().set_notification_grace(grace);
        self.receive();
    }

    /// A fixture world's owned Thread (ADR 0037): one a Task or a
    /// Factory started, as the Server's API starts one for it.
    pub fn fixture_open_owned(
        &mut self,
        provider: Provider,
        workspace: WorkspaceChoice,
        owner: ferrite_core::ThreadOwner,
    ) -> io::Result<ThreadKey> {
        let launch = Launch {
            owner: Some(owner),
            ..Default::default()
        };
        let first = self.first();
        let opened = self.in_process().open_with(provider, workspace, launch);
        self.receive_from(first);
        Ok(ThreadKey::new(first, opened?))
    }

    pub fn fixture_notice(&mut self, thread: ThreadKey, outcome: ferrite_core::TurnOutcome) {
        self.in_process_of(thread)
            .fixture_notice(thread.thread(), outcome);
        self.receive_from(thread.machine());
    }

    /// A fixture world's PR watches for `thread` (ADR 0046), as the
    /// Server's watcher would have saved them.
    pub fn fixture_pr_watch(&mut self, thread: ThreadKey, fact: ferrite_core::pull_request::WatchFact) {
        if let Err(error) = self.in_process_of(thread).set_pr_watch(thread.thread(), fact) {
            ferrite_core::log!("thread {}: a fixture watch was not saved: {error}", thread.thread());
        }
        // The digest it sends is left for the window's pump, which reads
        // the watch from it as a window of the Server does.
        self.receive_from(thread.machine());
    }

    /// A fixture world's Delegates for `thread` (ADR 0047), changed as its
    /// Server's follower would have changed them.
    pub fn fixture_delegates(
        &mut self,
        thread: ThreadKey,
        change: impl FnOnce(&mut ferrite_core::delegate::Delegates) -> bool,
    ) {
        if let Err(error) = self.in_process_of(thread).amend_delegates(thread.thread(), change) {
            ferrite_core::log!("thread {}: fixture Delegates were not saved: {error}", thread.thread());
        }
        self.receive_from(thread.machine());
    }

    /// A fixture world's `thread`, delegated from `from` (ADR 0047).
    pub fn fixture_delegated_from(&mut self, thread: ThreadKey, from: ferrite_core::DelegatedFrom) {
        self.in_process_of(thread)
            .fixture_delegated_from(thread.thread(), from);
        self.receive_from(thread.machine());
    }

    /// A turn of a fixture world's open `thread` ended at `stamp`, as its log
    /// alone says.
    pub fn fixture_did_something(&mut self, thread: ThreadKey, stamp: &str) {
        self.in_process_of(thread)
            .fixture_did_something(thread.thread(), stamp);
    }

    /// A fixture world's open `thread` was last written at `at`, as its
    /// digest says from the next pump.
    pub fn fixture_written(&mut self, thread: ThreadKey, at: std::time::SystemTime) {
        self.in_process_of(thread)
            .fixture_written(thread.thread(), at);
    }

    pub fn fixture_backdate_notices(&mut self, thread: ThreadKey, at: std::time::SystemTime) {
        self.in_process_of(thread)
            .fixture_backdate_notices(thread.thread(), at);
        self.receive_from(thread.machine());
    }

    /// A fixture world's Server is one from before `Capability::ForkOf`:
    /// its focus for a fork that opened names no `fork_of`.
    pub fn fixture_server_before_fork_of(&mut self) {
        self.fixture().before_fork_of = true;
    }

    /// A fixture world's Server is one from before `Capability::GivesBack`.
    pub fn fixture_server_gives_nothing_back(&mut self) {
        self.fixture().gives_nothing_back = true;
    }
}

/// What a fixture world's Server has besides its Engine — its forge, its
/// GitHub login, its Factory, its disk, its browser — said here in place
/// of a Server's.
impl Cockpit {
    /// A fixture world's forge: from now on both pull request reads of the
    /// checkout at `path` — the Review's whole snapshot
    /// (`review_pull_request`) and the nav label's (`pull_request`) — answer
    /// `view`, as its forge's CLI would, without running one.
    pub fn fixture_forge(&mut self, path: PathBuf, view: ferrite_reviewr::forge::PrView) {
        self.fixture().forge_fixture.insert(checkout_key(&path), view);
    }

    /// A fixture world's pull request `number` of the repository the
    /// checkout at `path` belongs to, as the read by number answers it.
    pub fn fixture_forge_numbered(
        &mut self,
        path: PathBuf,
        number: u64,
        read: ferrite_core::protocol::ReviewPullRequest,
    ) {
        self.fixture().forge_numbered.insert((checkout_key(&path), number), read);
    }

    pub fn fixture_forge_diff(&mut self, path: PathBuf, number: u64, files: Vec<ferrite_reviewr::ferrite::FileSides>) {
        self.fixture().forge_diffs.insert((checkout_key(&path), number), files);
    }

    /// The address each published diff was asked for at, since the last call.
    pub fn take_forge_diffs_asked(&mut self) -> Vec<Option<String>> {
        std::mem::take(&mut self.fixture().forge_diffs_asked)
    }

    /// A fixture world's list of the repository the checkout at `path`
    /// belongs to, as `filter` shows it.
    pub fn fixture_pr_list(
        &mut self,
        path: PathBuf,
        filter: ferrite_core::protocol::WirePrFilter,
        list: ferrite_core::protocol::ReviewPullRequests,
    ) {
        self.fixture().forge_lists.insert((checkout_key(&path), filter), list);
    }

    /// From now on the whole-PR reads of the checkout at `path` (a
    /// `fixture_forge` one) wait, each, for a test to answer it, in any
    /// order (`take_held_reads`).
    pub fn fixture_hold_pr_reads(&mut self, path: PathBuf) {
        self.fixture().forge_held.insert(checkout_key(&path));
    }

    /// The whole-PR reads held since the last call, oldest first.
    pub fn take_held_reads(&mut self) -> Vec<HeldRead> {
        std::mem::take(&mut self.fixture().held_reads)
    }

    /// What a failed check's log says in a fixture world.
    pub fn fixture_check_log(&mut self, url: &str, log: &str) {
        self.fixture().check_logs.insert(url.into(), log.into());
    }

    /// The changes to pull requests asked for since the last call, oldest
    /// first.
    pub fn take_held_writes(&mut self) -> Vec<HeldWrite> {
        std::mem::take(&mut self.fixture().held_writes)
    }

    /// Whether a fixture world's forge answers for the checkout at `path`:
    /// the one PR read tests and captures make, since they never run a CLI.
    pub fn has_forge_fixture(&self, path: &Path) -> bool {
        self.fixture_ref()
            .is_some_and(|fixture| fixture.has_forge_fixture(path))
    }

    /// A fixture world's GitHub login: the repositories it reaches and
    /// each one's labels, answered in place of `gh` (#225).
    pub fn fixture_github(&mut self, repositories: Vec<(String, Vec<String>)>) {
        self.fixture().factory.github = Some(repositories);
    }

    /// The Server's message about a browser, as a window linked to it
    /// would hear it; an in-process window hears none.
    pub fn fixture_browser_message(&mut self, message: ServerMessage) {
        let (ServerMessage::Browser { thread, .. } | ServerMessage::BrowserRequest { thread, .. }) =
            &message
        else {
            panic!("a browser message names its Thread");
        };
        let key = ThreadKey::new(self.first(), *thread);
        self.said.browser.push((key, message));
    }

    /// A fixture world's browser acts succeed, as a linked Server's would.
    pub fn fixture_browser_accepts(&mut self) {
        self.fixture().browser_accepts = true;
    }

    /// A fixture world's free disk: from now on the bar's `N GB free`
    /// reads `bytes` (`free_disk_fixture`) instead of the volume.
    pub fn fixture_free_disk(&mut self, bytes: u64) {
        self.fixture().free_disk = Some(bytes);
    }

    /// A fixture world's load, as its Server would read it.
    pub fn fixture_machine_load(&mut self, load: MachineLoad) {
        self.fixture().machine_load = Some(load);
    }

    /// A fixture world's sessions to import: the files under `roots`,
    /// unless its Spawner lists its own.
    pub fn fixture_session_roots(&mut self, roots: Vec<(Provider, PathBuf)>) {
        self.fixture().session_roots = roots;
    }

    /// The free bytes a fixture world stands in for the volume, if any.
    pub fn free_disk_fixture(&self) -> Option<u64> {
        self.fixture_ref()?.free_disk
    }

    /// A fixture world's Factory board, as a Server would say it.
    pub fn fixture_factory(&mut self, board: ferrite_core::factory_board::Board) {
        self.receive_fixture(ServerMessage::Factory { revision: 0, board });
    }

    /// A fixture world with a Factory of its own that answers Workflow
    /// asks as a Server's does, starting empty.
    pub fn fixture_live_factory(&mut self) {
        let factory = ferrite_engine::factory::Factory::in_memory();
        let board = factory.board();
        self.fixture().factory.factory = Some(factory);
        self.receive_fixture(ServerMessage::Factory { revision: 0, board });
    }

    /// A fixture world keeps its Task asks, each answered as changed, to
    /// be read back with `fixture_task_asks`.
    pub fn fixture_record_tasks(&mut self) {
        self.fixture().factory.asks = Some(Vec::new());
    }

    /// `fixture_record_tasks`, with each Start answered as a Task made.
    pub fn fixture_start_tasks(&mut self) {
        self.fixture_record_tasks();
        self.fixture().factory.starts = true;
    }

    pub fn fixture_task_asks(&self) -> &[ferrite_core::protocol::TaskAction] {
        self.fixture_ref()
            .and_then(|fixture| fixture.factory.asks.as_deref())
            .unwrap_or_default()
    }

    /// A fixture world's Factory hears `command` as a Server's would
    /// (a GitHub read's answer, say), and the window is told the board.
    pub fn fixture_factory_command(&mut self, command: ferrite_engine::factory::Command) {
        if let Some(board) = self.fixture().factory.hear(command) {
            self.receive_fixture(ServerMessage::Factory { revision: 0, board });
        }
    }

    /// A fixture world's Task alert, as a Server would say it.
    pub fn fixture_task_alert(&mut self, alert: ServerMessage) {
        self.receive_fixture(alert);
    }
}

#[cfg(feature = "test-support")]
impl Cockpit {
    /// A UI test's park that fails: the Engine reports this Thread's park
    /// as refused.
    pub fn refuse_park(&mut self, thread: ThreadKey) {
        self.in_process_of(thread).refuse_park(thread.thread());
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Cockpit {
    /// Thread `thread` of the first machine the window holds, for a test
    /// that names one by its number, or made it in a Store before the
    /// Cockpit held it.
    pub fn key(&self, thread: ThreadId) -> ThreadKey {
        ThreadKey::new(self.first(), thread)
    }

    /// The first machine the window holds: a fixture world's one machine.
    pub fn first_machine(&self) -> MachineId {
        self.first()
    }

    /// A window driving an Engine of its own that stands in for the
    /// machine saved as `saved_as`: a view test's window on that machine.
    pub fn new_saved_as(store: Store, spawner: Box<dyn Spawner>, saved_as: MachineKey) -> Self {
        let machine = Self::in_process_machine(store, spawner, saved_as)
            .expect("the workspace registry opens");
        let mut cockpit = Self::empty();
        cockpit.hold_machine(machine);
        cockpit
    }

    /// Another machine beside the rest, with an Engine of its own in this
    /// process saved as `saved_as`: a test's second machine.
    pub fn hold_in_process(
        &mut self,
        store: Store,
        spawner: Box<dyn Spawner>,
        saved_as: MachineKey,
    ) -> io::Result<MachineId> {
        let machine = Self::in_process_machine(store, spawner, saved_as)?;
        Ok(self.hold_machine(machine))
    }
}

#[cfg(test)]
impl Cockpit {
    pub(crate) fn set_session_project_root(
        &mut self,
        thread: ThreadKey,
        root: Option<PathBuf>,
    ) -> Result<(), ferrite_core::header::LoadError> {
        let set = self
            .in_process_of(thread)
            .set_session_project_root(thread.thread(), root);
        self.receive_from(thread.machine());
        set
    }

    /// The first machine's Engine in this process, for a test to reach
    /// into.
    pub(crate) fn engine(&self) -> &Engine {
        self.engine_of(self.first())
    }

    /// `machine`'s Engine in this process, for a test to reach into.
    pub(crate) fn engine_of(&self, machine: MachineId) -> &Engine {
        &self.machines[&machine]
            .link
            .in_process_ref()
            .expect("this window's Engine runs in its Server")
            .engine
    }

    pub(crate) fn engine_mut(&mut self) -> &mut Engine {
        self.in_process()
    }

    /// A first send on the first machine that blocks until its Thread
    /// opens: the tests' own. A window sends a Draft's first message with
    /// `bootstrap_draft`.
    pub fn bootstrap(
        &mut self,
        choice: ferrite_core::provider::ProviderChoice,
        workspace: WorkspaceChoice,
        prompt: &str,
    ) -> io::Result<ThreadKey> {
        let first = self.first();
        let started = self.in_process().bootstrap(choice, workspace, prompt);
        self.receive_from(first);
        Ok(ThreadKey::new(first, started?))
    }
}

#[cfg(test)]
mod parity {
    use std::fmt::Write;

    use ferrite_core::activity::ActivityView;

    /// What a window could read of one Thread, as text.
    macro_rules! seen {
        ($view:expr, $rows:expr) => {{
            let view = $view;
            format!(
                "generation={} provider={:?} model={:?} effort={:?} title={:?} \
                 suggestion={:?} pending={:?} queued={:?} starting={} busy={} working={} \
                 background={} tuning={} needs_queue={} workspace={:?} root={:?} \
                 first_prompt={} history={} commands={:?} models={:?} mode={:?} modes={:?} \
                 store_error={:?}\n{}",
                view.generation(),
                view.provider(),
                view.model(),
                view.effort(),
                view.title(),
                view.suggestion(),
                view.pending(),
                view.queue(),
                view.starting(),
                view.busy(),
                view.working(),
                view.background_work(),
                view.tuning(),
                view.needs_queue(),
                view.workspace(),
                view.session_project_root(),
                view.first_prompt_sent(),
                view.has_prompt_history(),
                view.commands(),
                view.models(),
                view.permission_mode(),
                view.permission_modes(),
                view.store_error(),
                crate::cockpit::in_process::parity::activity(view.activity(), $rows),
            )
        }};
    }
    pub(super) use seen;

    /// Main's last `rows`, and the rest but for the rows of Subagents, of
    /// which the Engine holds none, and what a row is called: the Engine
    /// names it by its line in the log.
    pub(super) fn activity(view: ActivityView<'_>, rows: usize) -> String {
        let main = view.main();
        let transcript = main.transcript();
        let blocks = transcript.blocks();
        let blocks = &blocks[blocks.len().saturating_sub(rows)..];
        let calls: std::collections::BTreeSet<_> = blocks.iter().filter_map(|block| block.body.call()).collect();
        let mut out = String::new();
        let mut timings: Vec<String> = main
            .tool_timings()
            .iter()
            .filter(|(id, _)| calls.contains(id))
            .map(|(id, timing)| format!("{id}={timing:?}"))
            .collect();
        timings.sort();
        writeln!(
            out,
            "main status={:?} transcript={:?} outcome={:?} model={:?} session={:?} \
             usage={:?} limits={:?} timings={timings:?}",
            main.status(),
            transcript.status(),
            transcript.turn_outcome(),
            transcript.model(),
            transcript.session_id(),
            transcript.usage(),
            transcript.rate_limits(),
        )
        .unwrap();
        for block in blocks {
            writeln!(out, "  {:?}", block.body).unwrap();
        }
        writeln!(out, "decisions={:?}", view.decisions()).unwrap();
        for child in view.children() {
            writeln!(
                out,
                "child {} {:?} status={:?} coverage={:?}",
                child.key().as_str(),
                child.info(),
                child.status(),
                child.coverage(),
            )
            .unwrap();
        }
        out
    }
}

/// Mirror parity (ADR 0025): after every message, each open Thread's
/// mirror reads exactly as the Engine's own Thread does. Every Cockpit
/// test checks it as it runs.
#[cfg(test)]
impl HeldMachine {
    pub(in crate::cockpit) fn assert_mirrors_match(&self) {
        let Some(InProcess { engine, .. }) = self.link.in_process_ref() else {
            return;
        };
        assert_eq!(self.shared.registry.to_wire(), engine.registry().to_wire());
        assert_eq!(
            self.shared.notifications.to_wire(),
            engine.notifications().to_wire()
        );
        for provider in [
            ferrite_core::provider::Provider::Claude,
            ferrite_core::provider::Provider::Codex,
        ] {
            assert_eq!(
                self.shared.announced_models(provider),
                engine.listed_models(provider)
            );
            assert_eq!(
                self.shared.live_sessions(provider),
                engine.live_sessions(provider)
            );
            let cli = ferrite_core::account::Account::Cli;
            assert_eq!(
                self.shared.account_limits(provider, &cli),
                engine.account_limits(provider, &cli)
            );
        }
        for &thread in engine.open_threads() {
            // A Thread this window does not stream reads from its digest.
            if !self.mirrors.watched(thread) {
                continue;
            }
            let engine = engine.thread(thread).expect("open in the Engine");
            let mirror = self
                .mirrors
                .view(thread)
                .unwrap_or_else(|| panic!("thread {thread} has no mirror"));
            // Each lets go of the oldest rows by a measure of its own.
            let main = [mirror.activity(), engine.activity()].map(|it| it.main().transcript());
            let rows = match main.iter().any(|main| main.earlier_dropped()) {
                true => main.map(|main| main.blocks().len()).into_iter().min().unwrap_or(0),
                false => usize::MAX,
            };
            assert_eq!(
                parity::seen!(mirror, rows),
                parity::seen!(engine, rows),
                "thread {thread}: the mirror drifted from the Engine"
            );
        }
    }
}

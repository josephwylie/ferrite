//! A restart that keeps every open Thread running: this Server freezes its
//! Engine (`ferrite_engine::engine::handoff`) and hands it, with what the
//! Server itself carries, to the Server that replaces it, which continues
//! the same boot. A window that attaches again resumes each Thread where it
//! left off, and its agents never stopped.
//!
//! A restart that is due holds back anything new, and the pump runs on
//! until every Thread can be frozen or [`QUIESCE`] has passed
//! (`serve_restart`). Then the Engine freezes, the successor is started and
//! given the processes' handles, and one [`Handoff`] is written for it,
//! atomically, named for this Server's pid. On Windows the successor adopts
//! every handle and deletes the file, which is its acknowledgement, then
//! waits for this Server to exit before it claims the Store; on Unix this
//! process `exec`s into it. Until then any failure thaws the Engine in
//! place and this Server carries on (`fall_back`). A successor that cannot
//! read the hand-off is such a failure: it exits. Past it, this Server
//! goes. A Thread left out of the freeze ended within it, as on any
//! restart, whichever way the restart goes.
//!
//! A hand-off is read only by a Server started with `--handoff`; every
//! Server that claims the Store deletes any left behind (`clear`).
//!
//! From the start of the restart until a Server listens again, a mark
//! beside the API socket tells the agents' callers that a refused
//! connection is the restart's gap (`mark_restart`, `restart_over`).

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use ferrite_core::disk::pump::{self, Excuse};
use ferrite_core::protocol::{ServerMessage, When, WireHandle, WireSound};
use ferrite_core::server::restart::Process;
use ferrite_core::thread_log::SCHEMA_VERSION;
use ferrite_core::ThreadId;
use ferrite_engine::connection::Ring;
use ferrite_engine::engine::{Engine, EngineHandoff, Frozen, Given, Spawner, Unfreezable};
use ferrite_engine::factory::Effect;
use ferrite_engine::providers::handoff::{ProcessHandoff, SessionHandoff, Transferred};
use ferrite_engine::store::Store;

pub(super) use self::predecessor::Predecessor;
use super::subagents::SubagentRuntime;
use super::wake::Wakes;
use super::{launch_threads, revive_launch, Server};

/// The hand-off this build writes: raised when a build that reads the last
/// one could not read this one, or would read it wrong, as
/// `scripts/check_versioned_shapes.py` finds. A field that can be
/// told from the rest is derived when an earlier build does not say it.
const VERSION: u32 = 2;
/// Those it takes on. 1 is that of a build before a prompt stood at one
/// stage (`engine::queue::earlier`).
const READS: RangeInclusive<u32> = 1..=VERSION;
/// How long a restart that is due waits for every Thread to be frozen.
pub(super) const QUIESCE: Duration = Duration::from_secs(10);
/// How long the Server going waits for its successor to take the hand-off.
const TAKE_WAIT: Duration = Duration::from_secs(10);
/// How long a successor waits for the hand-off to be written.
const WRITE_WAIT: Duration = Duration::from_secs(30);
/// How long a successor that took the hand-off gives its predecessor to
/// exit before it ends it.
const EXIT_WAIT: Duration = Duration::from_secs(30);
/// How long a successor that took the hand-off waits, once its predecessor
/// has exited, for the Store's claim the predecessor held.
const CLAIM_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);
/// Every hand-off file's name starts so, in the Store's directory.
const PREFIX: &str = "handoff-";

/// A restart asked for, as far as it has come.
#[derive(Clone, Copy)]
pub(super) enum Restart {
    /// Due at once, or once every agent is idle.
    Asked(When),
    /// Due: nothing new starts, and the pump runs on until every Thread
    /// can be frozen, or `until`.
    Quiescing { when: When, until: Instant },
}

/// What a restart writes for its successor, in one file.
#[derive(Serialize, Deserialize)]
struct Handoff {
    #[serde(flatten)]
    envelope: Envelope,
    /// The open Threads left out, and why: they ended here, and the
    /// successor reopens them.
    left: Vec<(ThreadId, String)>,
    engine: EngineHandoff<Transferred>,
    server: ServerHandoff,
}

/// What every version of a hand-off holds, so a successor that cannot read
/// the rest knows it, and on Unix still ends every process handed over.
#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u32,
    /// The schema of its Threads' logs: a build that cannot open those would
    /// end the agents it took. Absent from a build before it was said.
    #[serde(default)]
    log_schema: u32,
    /// A handle to the Server that wrote it, as the successor holds it, to
    /// end that Server should it never exit. `None` on Unix, where the
    /// successor is that same process.
    #[serde(default)]
    predecessor: Option<Transferred>,
    /// Every process the Engine's hand-off holds, by its handles alone.
    #[serde(default)]
    processes: Vec<ProcessHandoff<Transferred>>,
}

/// What the Server carries across a restart beside the Engine. The rest
/// of it is the Store's, read again; a client's, which reconnects; or work
/// in flight, which the quiesce let finish or the restart ends.
#[derive(Serialize, Deserialize)]
pub(super) struct ServerHandoff {
    /// Each handed-over Thread's recent inputs: a window resumes from them.
    rings: Vec<(ThreadId, Ring)>,
    /// The handed-over Threads' pending Decisions the windows were told
    /// of: none is told again, and one gone meanwhile reads closed.
    decisions: BTreeSet<(ThreadId, WireHandle)>,
    /// The wakes waiting for their Thread: a PR's news is saved before its
    /// wake is held, so a wake left behind is news lost.
    wakes: Wakes,
    /// What the Factory decided and did not carry out, put off while the
    /// restart was due (`restart_due`): the successor carries it out.
    #[serde(default)]
    factory: Vec<Effect>,
    /// Where the requests handed to the windows are numbered up to.
    #[serde(default)]
    numbering: Numbering,
    /// The Subagents it hosted for Threads on other machines, written
    /// down (`SubagentRuntime::carry`): their Sessions are the Engine's
    /// hand-off's to carry.
    #[serde(default)]
    subagents: Option<serde_json::Value>,
}

/// What the Server this one replaces carried: its own hand-off, and the
/// Sessions of the Subagents it hosted, taken out of the Engine's.
pub(super) struct Carried {
    server: ServerHandoff,
    hosted: Vec<(String, SessionHandoff)>,
}

/// The last request of each kind handed to a window. A window answers on
/// whatever link it holds, so the numbering belongs to the boot and the
/// successor continues it: an answer to a request handed out here answers
/// none of the successor's.
#[derive(Default, Serialize, Deserialize)]
struct Numbering {
    drives: u64,
    renders: u64,
    browser: u64,
}

/// How a Server starts its successor, given this executable and the file
/// the hand-off is written to.
pub(super) type Relaunch = dyn FnMut(&Path, &Path) -> io::Result<Box<dyn Successor>>;

/// The Server a restart hands the boot to, as the one going sees it.
/// Dropped before it took the hand-off, it is ended.
pub(super) trait Successor {
    /// `handoff`, as it will hold it.
    fn transfer(&self, handoff: &EngineHandoff) -> io::Result<EngineHandoff<Transferred>>;

    /// This process, as it will hold it, to end it should it never exit;
    /// `None` when it will be this process.
    fn predecessor(&self) -> io::Result<Option<Transferred>>;

    /// Wait, bounded, until it has taken the hand-off written to `file`.
    fn taken(&mut self, file: &Path) -> io::Result<()>;

    /// Become it: the last thing this Server does. Where it runs already
    /// this does nothing; `exec` returns only when it failed.
    fn replace(&mut self, handoff: &EngineHandoff) -> io::Result<()>;
}

/// What a restart starts: the executable at the path this Server started
/// from, `executable`, as it is on disk now. An update may have replaced it
/// — that is the point — but one that is gone would leave no Server at all.
/// Not the running image's own path: on Linux, once an update replaced the
/// file, that reads `… (deleted)`.
pub(super) fn successor(executable: &Path) -> io::Result<PathBuf> {
    if ferrite_core::disk::exists(executable) {
        Ok(executable.to_path_buf())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "this server's executable is gone",
        ))
    }
}

impl Server {
    /// A window asked for a restart. One already due stands.
    pub(super) fn ask_restart(&mut self, when: When) {
        if !self.restart_due() {
            self.restart = Some(Restart::Asked(when));
        }
    }

    /// Whether a restart is due, holding back anything new until it goes.
    pub(super) fn restart_due(&self) -> bool {
        matches!(self.restart, Some(Restart::Quiescing { .. }))
    }

    /// Move a restart on, once a pass. `Some` with the exit code once this
    /// Server has handed over and goes.
    pub(super) fn serve_restart(&mut self) -> Option<i32> {
        if let Some(Restart::Asked(when)) = self.restart {
            if when != When::Now && !self.engine.idle() {
                return None;
            }
            self.hold_for_restart(true);
            self.restart = Some(Restart::Quiescing {
                when,
                until: Instant::now() + self.quiesce,
            });
        }
        let Some(Restart::Quiescing { when, until }) = self.restart else {
            return None;
        };
        // A tool call an agent asks through the API is answered on a
        // connection the restart drops: the hold hurries one that waits.
        let waiting = self.engine.unfreezable().iter().any(|(_, why)| why.passes())
            || self.subagents.answering_tool_calls()
            || self.subagents.hosted_unfreezable();
        // What a window asked for and the disk has not taken: its answer
        // goes out before the restart. So is a prompt's way to its agent
        // saved, which the successor takes to be.
        let saving = !self.unsaved.is_empty() || self.engine.store().saving() || self.engine.saves_a_change();
        if (waiting || saving) && Instant::now() < until {
            return None;
        }
        self.restart = None;
        if saving {
            self.not_restarted(&io::Error::other("the disk is not keeping up"));
            return None;
        }
        pump::excused(Excuse::Leaving, || self.restart(when))
    }

    /// Hand every Thread that can be frozen to the successor, and go. The
    /// rest end within the freeze, as on any restart, and the successor
    /// reopens them; they stay ended should the restart fail. `None` when
    /// the restart failed and this Server carries on.
    fn restart(&mut self, when: When) -> Option<i32> {
        let executable = match successor(&self.info.executable) {
            Ok(executable) => executable,
            Err(error) => {
                self.not_restarted(&error);
                return None;
            }
        };
        ferrite_core::log!("server: restarting ({when:?})");
        mark_restart(
            self.engine.store().dir(),
            &Process {
                boot_id: self.engine.boot_id().into(),
                instance: Some(self.instance.clone()),
            },
        );
        // A caller is refused from here, and asks again, the mark standing:
        // this Server would hear it but never answer.
        if let Some(accepting) = &mut self.accepting {
            accepting.stop();
        }
        let Frozen { mut handoff, left } = self.engine.freeze();
        self.subagents.freeze(&mut handoff, &mut self.api);
        for (thread, why) in &left {
            ferrite_core::log!("thread {thread}: not handed over, so it ended: {why}");
        }
        // The freeze ended each Thread left out: its Decisions close with
        // the restart, and a Draft whose first send it refused hears why.
        let ended: BTreeSet<ThreadId> = left.iter().map(|(thread, _)| *thread).collect();
        self.close_decisions(|thread| ended.contains(&thread));
        self.answer_bootstraps();
        // What the freeze took from the Sessions, into the rings carried.
        self.broadcast();
        let file = self
            .engine
            .store()
            .dir()
            .join(format!("{PREFIX}{}.json", std::process::id()));
        let mut successor = match self.hand_over(&executable, &file, &handoff, &left) {
            Ok(successor) => successor,
            Err(error) => {
                self.fall_back(&file, handoff, &error);
                return None;
            }
        };
        // reviewr's private index copies leave each checkout's git dir.
        ferrite_reviewr::git::end_sessions();
        self.say(ServerMessage::Restarting { when });
        self.sign_ins.clear();
        self.let_clients_go();
        if let Err(error) = self.engine.store().flush() {
            ferrite_core::log!("server: not every record was written before restarting: {error}");
        }
        self.keep_awake.let_go();
        match successor.replace(&handoff) {
            Ok(()) => {
                self.engine.quit();
                Some(0)
            }
            Err(error) => {
                self.fall_back(&file, handoff, &error);
                None
            }
        }
    }

    /// Start the successor and write the hand-off for it, its handles
    /// transferred into it. Answers the successor once it has taken it.
    fn hand_over(
        &mut self,
        executable: &Path,
        file: &Path,
        handoff: &EngineHandoff,
        left: &[(ThreadId, Unfreezable)],
    ) -> io::Result<Box<dyn Successor>> {
        pump::waits();
        // One a failed restart of this Server could not delete would be
        // read by the successor before this one is written.
        if let Err(error) = fs::remove_file(file) {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error);
            }
        }
        self.factory.settle(self.now_ms());
        let mut successor = (self.relaunch)(executable, file)?;
        let engine = successor.transfer(handoff)?;
        let document = Handoff {
            envelope: Envelope {
                version: VERSION,
                log_schema: SCHEMA_VERSION,
                predecessor: successor.predecessor()?,
                processes: engine.processes(),
            },
            left: left
                .iter()
                .map(|(thread, why)| (*thread, why.to_string()))
                .collect(),
            engine,
            server: self.carry(handoff),
        };
        let partial = file.with_extension("partial");
        fs::write(&partial, serde_json::to_vec(&document)?)?;
        fs::rename(&partial, file)?;
        successor.taken(file)?;
        Ok(successor)
    }

    /// What this Server carries for the Threads `handoff` holds.
    fn carry(&self, handoff: &EngineHandoff) -> ServerHandoff {
        let handed: BTreeSet<ThreadId> = handoff.threads().collect();
        ServerHandoff {
            rings: self
                .rings
                .iter()
                .filter(|(thread, _)| handed.contains(thread))
                .map(|(thread, ring)| (*thread, ring.clone()))
                .collect(),
            decisions: self
                .decisions
                .iter()
                .filter(|(thread, _)| handed.contains(thread))
                .cloned()
                .collect(),
            wakes: self.wakes.clone(),
            factory: self.factory.pending().to_vec(),
            numbering: Numbering {
                drives: self.drives.next,
                renders: self.renders.next,
                browser: self.browser_next,
            },
            subagents: self.subagents.carry(),
        }
    }

    /// The restart failed before the successor took the hand-off, or
    /// `exec` returned: every handed-over Thread thaws here, its processes
    /// having run on, and this Server carries on.
    fn fall_back(&mut self, file: &Path, mut handoff: EngineHandoff, error: &io::Error) {
        pump::waits();
        ferrite_core::log!("server: could not restart, carrying on: {error}");
        if let Err(error) = fs::remove_file(file) {
            if error.kind() != io::ErrorKind::NotFound {
                ferrite_core::log!("server: the hand-off {} stays: {error}", file.display());
            }
        }
        let hosted = handoff.take_ephemeral();
        self.thaw_hosted(hosted);
        for failure in self.engine.thaw(handoff) {
            ferrite_core::log!(
                "thread {}: did not thaw, so it ends: {}",
                failure.thread,
                failure.error
            );
        }
        // The API takes its callers again, who no longer wait through a gap.
        if let Some(accepting) = &mut self.accepting {
            if let Err(error) = accepting.resume() {
                ferrite_core::log!("server: the API is unavailable: {error}");
            }
        }
        restart_over(self.engine.store().dir());
        self.not_restarted(error);
    }

    /// No restart happened: new work starts again, and the windows hear why.
    fn not_restarted(&mut self, error: &io::Error) {
        self.hold_for_restart(false);
        self.say(ServerMessage::Notification {
            title: ferrite_core::protocol::NOT_RESTARTED.into(),
            body: Some(error.to_string()),
            sound: WireSound::None,
            important: true,
        });
    }

    /// Hold back, or no longer, whatever would keep a Thread from being
    /// frozen, and hurry the tool calls that wait.
    fn hold_for_restart(&mut self, pending: bool) {
        self.engine.hold_for_restart(pending);
        self.tools.hold_for_restart(pending);
    }

    /// Take up what the Server this one replaces carried, then reopen the
    /// Threads it did not hand over.
    pub(super) fn boot(&mut self, carried: Option<Carried>, reopen: Vec<ThreadId>) {
        if let Some(Carried {
            server:
                ServerHandoff {
                    rings,
                    decisions,
                    wakes,
                    factory,
                    numbering,
                    subagents,
                },
            hosted,
        }) = carried
        {
            self.rings.extend(rings);
            self.decisions.extend(decisions);
            self.wakes = wakes;
            self.factory.take_up(factory);
            self.drives.next = numbering.drives;
            self.renders.next = numbering.renders;
            self.browser_next = numbering.browser;
            self.subagents = subagents
                .map(serde_json::from_value)
                .transpose()
                .unwrap_or_else(|error| {
                    ferrite_core::log!("server: the hosted subagents do not read back: {error}");
                    None
                })
                .unwrap_or_default();
            self.thaw_hosted(hosted);
            // What a thaw that failed published goes into its ring before
            // the reopening below lets the rest go untold.
            self.broadcast();
        }
        revive_launch(&mut self.engine, reopen);
    }
}

/// What a Server started with `--handoff` took from the one it replaces.
/// Dropped untaken on (`start`), every process it holds is ended.
#[derive(Default)]
pub(super) struct Taken {
    adopted: Option<Adopted>,
    /// The handle the predecessor gave, to end it should it never exit.
    /// Unix has none: a restart there `exec`s.
    #[cfg(windows)]
    predecessor: Option<Predecessor>,
}

struct Adopted {
    engine: EngineHandoff,
    server: ServerHandoff,
    left: Vec<(ThreadId, String)>,
}

impl Taken {
    /// Wait for the Server this one replaces (`after`) to exit: it holds
    /// the Store's claim and the link's name until it does. One that handed
    /// this Server a way to end it is given [`EXIT_WAIT`], then ended: what
    /// it handed over is this Server's to run now.
    pub(super) fn wait_for_predecessor(&self, after: Option<u32>) {
        #[cfg(windows)]
        if let Some(handed) = &self.predecessor {
            if !handed.exited(EXIT_WAIT) {
                ferrite_core::log!("server: the server this one replaces did not exit, so it is ended");
                handed.end();
                handed.exited(EXIT_WAIT);
            }
            return;
        }
        if let Some(predecessor) = after.and_then(Predecessor::by_pid) {
            while !predecessor.exited(Duration::from_secs(1)) {}
        }
    }

    /// The Store at `dir`, once its predecessor has exited. One that took
    /// a hand-off waits up to [`CLAIM_WAIT`] for the claim the predecessor
    /// held: read-only, it would not run, and every agent it took would
    /// end.
    pub(super) fn open_store(&self, dir: &Path) -> io::Result<Store> {
        let wait = if self.adopted.is_some() {
            CLAIM_WAIT
        } else {
            Duration::ZERO
        };
        Store::open_within(dir, wait)
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        if let Some(adopted) = self.adopted.take() {
            ferrite_core::log!("server: not running, so the handed-over agents end");
            adopted.engine.end();
        }
    }
}

/// Take the hand-off at `file` once the Server this one replaces (`after`)
/// has written it, and acknowledge it by deleting the file: every handle
/// in it is this process's then. One this build cannot read is refused
/// before a handle is owned, its file left there: this Server is to go,
/// and the one that wrote it carries on with its agents (`fall_back`). On
/// Unix this process was that Server, with nothing left to go back to, so
/// every process handed over is ended and its Threads are reopened.
pub(super) fn take(file: &Path, after: Option<u32>) -> io::Result<Taken> {
    pump::waits();
    let Some(text) = written(file, after) else {
        return Ok(Taken::default());
    };
    let taken = match read(&text) {
        Ok(handoff) => adopt(handoff),
        Err(error) if after.is_some() => return Err(error),
        Err(error) => {
            ferrite_core::log!("server: the hand-off is not taken on ({error}): its Threads are reopened");
            end_processes(&text);
            Taken::default()
        }
    };
    if let Err(error) = fs::remove_file(file) {
        ferrite_core::log!("server: could not acknowledge the hand-off: {error}");
    }
    Ok(taken)
}

/// The hand-off's text, once written: waited for, bounded, while the
/// Server that writes it runs.
fn written(file: &Path, after: Option<u32>) -> Option<Vec<u8>> {
    pump::waits();
    let predecessor = after.and_then(Predecessor::by_pid);
    let until = Instant::now() + WRITE_WAIT;
    loop {
        match fs::read(file) {
            Ok(text) => return Some(text),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && Instant::now() < until
                    && predecessor.as_ref().is_some_and(|it| !it.exited(POLL)) => {}
            Err(error) => {
                ferrite_core::log!("server: no hand-off at {}: {error}", file.display());
                return None;
            }
        }
    }
}

/// The hand-off in `text`, all of it read, down to what each part of it
/// keeps for its own reader: nothing is found unreadable once it is taken.
fn read(text: &[u8]) -> io::Result<Handoff> {
    let Envelope { version, log_schema, .. } = serde_json::from_slice(text)?;
    if !READS.contains(&version) {
        return Err(io::Error::other(format!("it is version {version}, and this build reads {READS:?}")));
    }
    if log_schema > SCHEMA_VERSION {
        return Err(io::Error::other(format!("its logs are of schema {log_schema}, and this build reads {SCHEMA_VERSION}")));
    }
    let handoff: Handoff = serde_json::from_slice(text)?;
    handoff.engine.check()?;
    if let Some(subagents) = &handoff.server.subagents {
        SubagentRuntime::deserialize(subagents)?;
    }
    Ok(handoff)
}

fn adopt(Handoff { envelope, left, engine, server }: Handoff) -> Taken {
    let mut taken = Taken::default();
    #[cfg(windows)]
    {
        // SAFETY: transferred into this process for this hand-off, and
        // adopted only here.
        taken.predecessor = envelope
            .predecessor
            .map(|value| unsafe { Predecessor::adopt(value) });
    }
    #[cfg(unix)]
    drop(envelope);
    // SAFETY: every handle it names was transferred into this process for
    // it, and nothing here owns one yet.
    match unsafe { engine.adopt() } {
        Ok(engine) => taken.adopted = Some(Adopted { engine, server, left }),
        // Adopted whole or not at all: every process it held has ended, and
        // its Threads are reopened.
        Err(error) => ferrite_core::log!(
            "server: the hand-off could not be adopted, so its agents end and its Threads are reopened: {error}"
        ),
    }
    taken
}

/// End every process the hand-off in `text` names, by its envelope alone.
fn end_processes(text: &[u8]) {
    let processes = serde_json::from_slice(text).map_or_else(|_| Vec::new(), |Envelope { processes, .. }| processes);
    for process in processes {
        // SAFETY: transferred into this process for this hand-off, which
        // nothing else here adopts.
        match unsafe { process.adopt() } {
            Ok(process) => process.end(),
            Err(error) => ferrite_core::log!("server: a handed-over agent's handles would not adopt: {error}"),
        }
    }
}

/// The Engine this Server runs on `store`: the boot its predecessor handed
/// over, continued, or a new one. Either thaws the Sessions it was given
/// through `given`. Answers it with the open Threads still to reopen and
/// what the predecessor's Server carried.
pub(super) fn start(
    store: Store,
    spawner: Box<dyn Spawner>,
    given: Box<dyn Given>,
    mut taken: Taken,
) -> io::Result<(Engine, Vec<ThreadId>, Option<Carried>)> {
    let mut reopen = launch_threads(&store);
    let Some(Adopted {
        mut engine,
        server,
        left,
    }) = taken.adopted.take()
    else {
        let mut engine = Engine::try_new(store, spawner)?;
        engine.thaw_given_with(given);
        return Ok((engine, reopen, None));
    };
    for (thread, why) in &left {
        ferrite_core::log!("thread {thread}: was not handed over, so it is reopened: {why}");
    }
    let handed: BTreeSet<ThreadId> = engine.threads().collect();
    reopen.retain(|thread| !handed.contains(thread));
    let hosted = engine.take_ephemeral();
    let (engine, failures) = match Engine::try_continue(store, spawner, given, engine) {
        Ok(continued) => continued,
        Err(error) => {
            hosted.into_iter().for_each(|(_, session)| session.end());
            return Err(error);
        }
    };
    for failure in failures {
        ferrite_core::log!(
            "thread {}: {} did not thaw, so it starts again when next used: {}",
            failure.thread,
            failure.subagent.as_deref().unwrap_or("its agent"),
            failure.error
        );
    }
    ferrite_core::log!(
        "server: continuing boot {}, {} threads handed over",
        engine.boot_id(),
        handed.len()
    );
    Ok((engine, reopen, Some(Carried { server, hosted })))
}

/// Delete every hand-off left in the Store's directory `store`: called
/// once this Server holds the Store's claim, so none is any Server's now.
pub(super) fn clear(store: &Path) {
    pump::waits();
    let Ok(entries) = fs::read_dir(store) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(PREFIX) {
            ferrite_core::log!("server: deleting a stale hand-off {}", entry.path().display());
            if let Err(error) = fs::remove_file(entry.path()) {
                ferrite_core::log!("server: it stays: {error}");
            }
        }
    }
}

/// Mark, beside the API socket of the Store in `store`, that `process` is
/// restarting (`ferrite_core::server::restart::mark`): set before this
/// Server lets go of the socket, so until a Server listens there again a
/// refused call is the restart's gap, asked again, and not a Server that is
/// gone. A mark left by a Server that died mid-restart grows stale by its
/// age.
fn mark_restart(store: &Path, process: &Process) {
    let api = ferrite_core::link::api_address(store);
    if let Err(error) = ferrite_core::server::restart::set_mark(&api, process) {
        ferrite_core::log!("server: the API's callers will not wait through this restart: {error}");
    }
}

/// No restart's gap stands at the API socket of the Store in `store`: a
/// Server listens there, or the one that marked it carries on.
pub(super) fn restart_over(store: &Path) {
    pump::waits();
    let mark = ferrite_core::server::restart::mark(&ferrite_core::link::api_address(store));
    if let Err(error) = fs::remove_file(mark) {
        if error.kind() != io::ErrorKind::NotFound {
            ferrite_core::log!("server: a restart's mark stays until it is stale: {error}");
        }
    }
}

/// This Server process among every other: a restart that hands its boot
/// on keeps the boot and changes this.
pub(super) fn instance() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{:x}-{nanos:x}", std::process::id())
}

/// Start this Server's successor, to take the hand-off at `file`. On Unix
/// it is this process once it `exec`s: the same pid, so launchd and
/// systemd see no exit and the agents stay its children. On Windows, a
/// detached Server that takes the hand-off, then waits for this one to
/// exit before it claims the Store.
pub(super) fn relaunch(executable: &Path, file: &Path) -> io::Result<Box<dyn Successor>> {
    #[cfg(unix)]
    {
        Ok(Box::new(Exec {
            executable: executable.into(),
            file: file.into(),
        }))
    }
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        let pid = std::process::id().to_string();
        let args = [
            OsStr::new("--after"),
            OsStr::new(&pid),
            OsStr::new("--handoff"),
            file.as_os_str(),
        ];
        let child = ferrite_core::server::agent::spawn_successor(executable, &args)?;
        Ok(Box::new(Spawned {
            child,
            taken: false,
        }))
    }
}

/// The successor `exec` makes of this process.
#[cfg(unix)]
struct Exec {
    executable: PathBuf,
    file: PathBuf,
}

#[cfg(unix)]
impl Successor for Exec {
    fn transfer(&self, handoff: &EngineHandoff) -> io::Result<EngineHandoff<Transferred>> {
        Ok(handoff.transfer())
    }

    fn predecessor(&self) -> io::Result<Option<Transferred>> {
        Ok(None)
    }

    /// It takes the hand-off once it runs, as this process.
    fn taken(&mut self, _: &Path) -> io::Result<()> {
        Ok(())
    }

    fn replace(&mut self, handoff: &EngineHandoff) -> io::Result<()> {
        use std::os::unix::process::CommandExt;
        let error = match handoff.keep_across_exec(true) {
            Ok(()) => std::process::Command::new(&self.executable)
                .arg("server")
                .arg("--handoff")
                .arg(&self.file)
                .exec(),
            Err(error) => error,
        };
        if let Err(error) = handoff.keep_across_exec(false) {
            ferrite_core::log!("server: an agent's pipes stay open to children: {error}");
        }
        Err(error)
    }
}

/// The successor as a process of its own, started detached.
#[cfg(windows)]
struct Spawned {
    child: std::process::Child,
    taken: bool,
}

#[cfg(windows)]
impl Successor for Spawned {
    fn transfer(&self, handoff: &EngineHandoff) -> io::Result<EngineHandoff<Transferred>> {
        use std::os::windows::io::AsHandle;
        handoff.transfer(self.child.as_handle())
    }

    fn predecessor(&self) -> io::Result<Option<Transferred>> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{DuplicateHandle, HANDLE};
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        };
        let mut target: HANDLE = std::ptr::null_mut();
        // SAFETY: both process handles are valid for the call and `target`
        // outlives it. Not inheritable.
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                GetCurrentProcess(),
                self.child.as_raw_handle(),
                &mut target,
                PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                0,
                0,
            )
        };
        if duplicated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(target as Transferred))
    }

    fn taken(&mut self, file: &Path) -> io::Result<()> {
        pump::waits();
        let until = Instant::now() + TAKE_WAIT;
        while file.try_exists()? {
            if let Some(status) = self.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "the new server exited before it took over ({status})"
                )));
            }
            if Instant::now() >= until {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the new server did not take over in time",
                ));
            }
            std::thread::sleep(POLL);
        }
        self.taken = true;
        Ok(())
    }

    /// It runs already, unless it died after taking the hand-off: then
    /// this Server still holds every handle, and carries on.
    fn replace(&mut self, _: &EngineHandoff) -> io::Result<()> {
        match self.child.try_wait()? {
            None => Ok(()),
            Some(status) => Err(io::Error::other(format!(
                "the new server exited after it took over ({status})"
            ))),
        }
    }
}

#[cfg(windows)]
impl Drop for Spawned {
    fn drop(&mut self) {
        if !self.taken {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The Server this one replaces.
#[cfg(windows)]
mod predecessor {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    use super::Transferred;

    pub(crate) struct Predecessor(OwnedHandle);

    impl Predecessor {
        /// By its pid, only to wait on. `None` once it is gone.
        pub(crate) fn by_pid(pid: u32) -> Option<Self> {
            // SAFETY: a plain call; the handle it answers is owned here.
            let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            // SAFETY: a handle just opened, owned by nothing else.
            (!process.is_null()).then(|| Self(unsafe { OwnedHandle::from_raw_handle(process) }))
        }

        /// By the handle it transferred into this process, which may also
        /// end it.
        ///
        /// # Safety
        ///
        /// `value` names a handle transferred into this process for this,
        /// adopted at most once.
        pub(super) unsafe fn adopt(value: Transferred) -> Self {
            // SAFETY: the caller's.
            Self(unsafe { OwnedHandle::from_raw_handle(value as RawHandle) })
        }

        /// Whether it has exited, waiting up to `within` for it to.
        pub(crate) fn exited(&self, within: Duration) -> bool {
            let ms = u32::try_from(within.as_millis()).unwrap_or(u32::MAX - 1);
            // SAFETY: a handle this process owns.
            unsafe { WaitForSingleObject(self.0.as_raw_handle(), ms) != WAIT_TIMEOUT }
        }

        /// End it: only through the handle it gave (`adopt`).
        pub(super) fn end(&self) {
            // SAFETY: a handle this process owns.
            unsafe { TerminateProcess(self.0.as_raw_handle(), 1) };
        }
    }
}

/// The Server this one replaces: on Unix only ever waited on by its pid,
/// since a restart there `exec`s and hands no process over.
#[cfg(unix)]
mod predecessor {
    use std::time::{Duration, Instant};

    use super::POLL;

    pub(crate) struct Predecessor(u32);

    impl Predecessor {
        pub(crate) fn by_pid(pid: u32) -> Option<Self> {
            Some(Self(pid))
        }

        /// Whether it has exited, waiting up to `within` for it to.
        pub(crate) fn exited(&self, within: Duration) -> bool {
            let until = Instant::now() + within;
            // SAFETY: signal 0 only asks whether the process exists.
            while unsafe { libc::kill(self.0 as libc::pid_t, 0) } == 0 {
                if Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(POLL.min(within));
            }
            true
        }
    }
}

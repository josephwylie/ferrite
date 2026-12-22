//! A Server's launch (ADR 0018, 0032). The Threads its last Server left open
//! come back in two steps: every one is listed from its log's tail before
//! the Server hears anyone, and then each log is replayed while windows are
//! already welcomed.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use ferrite_core::header::LoadError;
use ferrite_core::ThreadId;
use ferrite_engine::connection::Heard;
use ferrite_engine::engine::{Engine, Reopened};
use ferrite_engine::store::Store;

use super::Server;

/// The Threads whose Panes were open when the last Server stopped — after
/// a crash, a reboot or a restart — which resume without a window. A store
/// from before open-state persistence falls back once to its most recently
/// used Thread, creation order breaking ties; an intentionally all-parked
/// store opens none, and a window offers a Draft instead (#29).
pub(super) fn launch_threads(store: &Store) -> Vec<ThreadId> {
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

/// The open Threads' logs being replayed.
pub(super) struct Launch {
    /// How many are not taken in yet.
    pub(super) left: usize,
    pub(super) replays: Receiver<(ThreadId, Result<Reopened, LoadError>)>,
}

impl Launch {
    /// List `threads` in `engine` as open, in the order given, the roster's,
    /// and start replaying their logs, `heard` rung as each lands. No window
    /// watches any of them yet, so each is let go to its digest as soon as
    /// its replay is taken in.
    pub(super) fn start(engine: &mut Engine, threads: Vec<ThreadId>, heard: &Sender<Heard>) -> Self {
        engine.set_watched(BTreeSet::new());
        let reads = threads.iter().map(|&thread| (thread, engine.list_later(thread))).collect();
        let mut read: BTreeMap<_, _> = side_by_side(reads, || {}).into_iter().collect();
        let mut listed = Vec::new();
        for thread in threads {
            match read.remove(&thread).expect("every Thread is answered") {
                Ok(row) => {
                    engine.list(row);
                    listed.push(thread);
                }
                Err(error) => not_revived(thread, &error),
            }
        }
        let reopens: Vec<_> = listed
            .into_iter()
            .map(|thread| {
                let reopen = engine.reopen_later(thread);
                (thread, move || reopen?.read())
            })
            .collect();
        let heard = heard.clone();
        Self {
            left: reopens.len(),
            replays: side_by_side(reopens, move || drop(heard.send(Heard::Rang))),
        }
    }

    /// Take in one replay that has landed.
    pub(super) fn take_in(&mut self, engine: &mut Engine) {
        let Ok((thread, replayed)) = self.replays.try_recv() else {
            return;
        };
        self.left -= 1;
        match replayed {
            Ok(reopened) => engine.take_unwatched(reopened),
            Err(error) => {
                not_revived(thread, &error);
                engine.unlist(thread);
            }
        }
    }
}

fn not_revived(thread: ThreadId, error: &LoadError) {
    ferrite_core::log!("thread {thread} could not be revived: {error:?}");
}

/// Do each Thread's `work` on as many threads at once as there are cores,
/// answering each as it ends and saying so through `landed`.
fn side_by_side<R: Send + 'static>(
    work: Vec<(ThreadId, impl FnOnce() -> Result<R, LoadError> + Send + 'static)>,
    landed: impl Fn() + Clone + Send + 'static,
) -> Receiver<(ThreadId, Result<R, LoadError>)> {
    let (answer, answers) = mpsc::channel();
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let workers = cores.min(work.len());
    let work = Arc::new(Mutex::new(work.into_iter()));
    for _ in 0..workers {
        let (work, answer, landed) = (work.clone(), answer.clone(), landed.clone());
        std::thread::spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            loop {
                let next = work.lock().expect("no worker panics holding it").next();
                let Some((thread, read)) = next else {
                    return;
                };
                let done = catch_unwind(AssertUnwindSafe(read))
                    .unwrap_or_else(|_| Err(LoadError::Io(io::Error::other("its read panicked"))));
                let _ = answer.send((thread, done));
                landed();
            }
        });
    }
    answers
}

impl Server {
    /// Take in every replay the boot started. Whoever attaches meanwhile is
    /// welcomed at once: the snapshot lists every open Thread, each
    /// `replaying` until its own is in. Anything else a client or an API
    /// caller asks waits, in the order it came, so no answer leaves out an
    /// open Thread and nothing acts on one whose conversation is not known
    /// yet.
    pub(super) fn finish_launch(&mut self, hear: &Receiver<Heard>) {
        let Some(mut launch) = self.launch.take() else {
            return;
        };
        let mut asked = Vec::new();
        while launch.left > 0 {
            match hear.recv() {
                Ok(Heard::Stopped) | Err(_) => {
                    self.deaf = true;
                    return;
                }
                Ok(Heard::Rang) => launch.take_in(&mut self.engine),
                Ok(heard) if self.attaches(&heard) => self.hear(heard),
                Ok(heard) => asked.push(heard),
            }
            self.broadcast();
        }
        for heard in asked {
            self.hear(heard);
        }
    }

    /// Whether `heard` is a client coming, saying hello or going.
    fn attaches(&self, heard: &Heard) -> bool {
        match heard {
            Heard::Joined(..) | Heard::Gone(_) => true,
            Heard::Message(id, _) => self.clients.get(id).is_some_and(|client| !client.welcomed),
            _ => false,
        }
    }
}

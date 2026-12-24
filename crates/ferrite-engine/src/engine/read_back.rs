//! Reading a let-go Thread back (ADR 0032): one with no Session that no
//! window watches keeps only its digest (`Engine::let_go_unused`), and its
//! log is read again when it is used. A Server reads it on another thread
//! and keeps what is asked of the Thread meanwhile (`Engine::ready`).

use std::sync::mpsc::TryRecvError;

use super::*;
use ferrite_core::activity::ActivityView;

pub(super) struct Reading {
    read: Receiver<Result<ReadThread, LoadError>>,
    told: Settles,
}

impl Engine {
    /// What `thread` waits for, whatever is asked of it: it is being read,
    /// to open or to be held again, it is shut (`shut`), or where its agent
    /// was as it parked is being judged (`following`).
    pub fn waits_for(&self, thread: ThreadId) -> Option<Receipt> {
        let opening = self.openings.get(&thread).map(reopen::Opening::over);
        opening
            .or_else(|| self.readings.get(&thread).map(|reading| reading.told.receipt()))
            .or_else(|| self.shut.get(&thread).filter(|open| open.poll().is_none()).cloned())
            .or_else(|| self.roots.get(&thread).and_then(root::Root::over))
            .or_else(|| self.partings.get(&thread).map(following::Parting::over))
    }

    /// Keep these parked Threads from opening until what is given back is
    /// settled or dropped: what they work in is being changed.
    pub fn shut(&mut self, threads: impl IntoIterator<Item = ThreadId>) -> Settles {
        let (open, over) = Settles::pending();
        self.shut.retain(|_, open| open.poll().is_none());
        self.shut.extend(threads.into_iter().map(|thread| (thread, over.clone())));
        open
    }

    /// Keep new Threads from starting until what is given back is settled or
    /// dropped: a worktree one might start in is being removed.
    pub fn removing_worktree(&mut self) -> Settles {
        let (told, over) = Settles::pending();
        self.removals.retain(|removal| removal.poll().is_none());
        self.removals.push(over);
        self.removals_begun += 1;
        told
    }

    /// How many worktree removals are over: what was seen of a folder before
    /// one ended may be gone.
    pub fn removals_over(&self) -> usize {
        self.removals_begun - self.removals.iter().filter(|removal| removal.poll().is_none()).count()
    }

    /// What a new Thread waits for before it starts.
    pub fn start_waits_for(&self) -> Option<Receipt> {
        self.removals.iter().find(|removal| removal.poll().is_none()).cloned()
    }

    /// What must be over before `thread` is acted on or watched
    /// (`waits_for`). A let-go Thread begins to be read back here.
    pub fn ready(&mut self, thread: ThreadId) -> Option<Receipt> {
        if let Some(turn) = self.waits_for(thread) {
            return Some(turn);
        }
        let read = self.read_back_later(thread)?.begin();
        let (told, over) = Settles::pending();
        self.readings.insert(thread, Reading { read, told });
        Some(over)
    }

    pub(super) fn settle_readings(&mut self) {
        for (thread, mut reading) in std::mem::take(&mut self.readings) {
            let failed = match reading.read.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.readings.insert(thread, reading);
                    continue;
                }
                Ok(Ok(read)) => {
                    self.adopt(read);
                    // Its log grew meanwhile.
                    if let Some(again) = self.read_back_later(thread) {
                        reading.read = again.begin();
                        self.readings.insert(thread, reading);
                        continue;
                    }
                    None
                }
                Ok(Err(error)) => Some(error.to_string()),
                Err(TryRecvError::Disconnected) => Some("its read stopped".into()),
            };
            if let Some(why) = failed {
                self.hold_unread(thread, &why);
            }
            self.tell_server_holds(thread);
            reading.told.settle(Ok(()));
        }
    }

    /// Held as it is: its digest and notifications go on.
    fn hold_unread(&mut self, thread: ThreadId, why: &str) {
        ferrite_core::log!("thread {thread}: its log could not be read back: {why}");
        if let Some(state) = self.threads.get_mut(&thread) {
            state.held = true;
        }
    }

    /// Read a let-go Thread's Activity back from its log, as a revive does
    /// but on its live writer, its Session's generation kept: nothing a
    /// window holds of it changes. It waits for the disk: a Server has it
    /// held already (`ready`).
    pub(crate) fn hold(&mut self, thread: ThreadId) {
        let Some(state) = self.threads.get_mut_if(&thread, |state| !state.held) else {
            return;
        };
        let replay = match self.store.log_at(thread, &mut state.writer).load() {
            Ok(replay) => replay,
            Err(error) => return self.hold_unread(thread, &error.to_string()),
        };
        let servers = state.announced.mcp_servers().to_vec();
        let now = ferrite_core::clock::instant();
        for input in read_back_inputs(replay.activity_inputs(), servers, now) {
            state.activity.apply(input);
        }
        state.read_back_at = Some(now);
        state.activity.apply(ActivityInput::Connect {
            generation: state.generation,
        });
        state.activity.settle();
        state.held = true;
    }

    /// A let-go Thread's log, to read back off the pump thread for
    /// `agent.read`. `None` when the Thread is held, or not open: its
    /// Activity is read where it is.
    pub fn read_back_later(&mut self, thread: ThreadId) -> Option<ReadBack> {
        let state = self.threads.get_mut_if(&thread, |state| !state.held)?;
        Some(ReadBack {
            thread,
            accepted: state.writer.accepted(),
            log: self.store.log_at(thread, &mut state.writer),
            activity: Journaled::new(state.activity.boot, state.activity.limits),
            servers: state.announced.mcp_servers().to_vec(),
            at: ferrite_core::clock::instant(),
        })
    }

    /// Hold what a read off the pump read back (`read_back_later`), as
    /// `hold` would have read it, so the next read reads none of the log.
    /// Dropped when the Thread was held meanwhile or its log has grown.
    pub fn adopt(&mut self, read: ReadThread) {
        let Some(state) = self.threads.get_mut_if(&read.thread, |state| !state.held) else {
            return;
        };
        if state.writer.accepted() != read.accepted {
            return;
        }
        state.activity.activity = read.activity.activity;
        state.activity.apply(ActivityInput::Connect {
            generation: state.generation,
        });
        state.activity.settle();
        state.held = true;
        state.read_back_at = Some(ferrite_core::clock::instant());
    }
}

/// A let-go Thread's log, read back on another thread as `Engine::hold`
/// would read it (`Engine::read_back_later`).
pub struct ReadBack {
    thread: ThreadId,
    log: crate::store::LogAt,
    /// How many records its log had accepted.
    accepted: u64,
    activity: Journaled,
    servers: Vec<ferrite_core::McpServer>,
    at: Instant,
}

impl ReadBack {
    fn begin(self) -> Receiver<Result<ReadThread, LoadError>> {
        let (told, read) = ferrite_core::doorbell::channel();
        std::thread::spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            let _ = told.send(self.read());
        });
        read
    }

    pub fn read(mut self) -> Result<ReadThread, LoadError> {
        let inputs = self.log.load()?.activity_inputs();
        for input in read_back_inputs(inputs, self.servers, self.at) {
            self.activity.apply(input);
        }
        self.activity.settle();
        Ok(ReadThread {
            thread: self.thread,
            accepted: self.accepted,
            activity: self.activity,
        })
    }
}

/// A Thread's Activity read back off the pump, for the Engine to hold
/// (`Engine::adopt`).
pub struct ReadThread {
    thread: ThreadId,
    accepted: u64,
    activity: Journaled,
}

impl ReadThread {
    pub fn view(&self) -> ActivityView<'_> {
        self.activity.view()
    }
}

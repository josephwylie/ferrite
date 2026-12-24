//! Reading a let-go Thread back (ADR 0032): one with no Session that no
//! window watches keeps only its digest (`Engine::let_go_unused`), and its
//! log is read again when it is used. A Server has it read off the pump and
//! keeps what is asked of the Thread meanwhile (`Engine::ready`).

use std::sync::mpsc::TryRecvError;

use super::*;
use crate::store::{LogPages, Unread};
use ferrite_core::thread_log::page::{Opening, Place};
use ferrite_core::transcript::Block;

pub(super) struct Reading {
    read: Read,
    told: Settles,
}

/// A let-go Thread's log being read, which had taken `accepted` lines by
/// then.
struct Read {
    opening: Receiver<Result<Opening, Unread>>,
    accepted: u64,
}

impl Read {
    fn of(state: &Thread) -> Self {
        Self {
            opening: state.desk.ask(|pages| pages.opening(None)),
            accepted: state.writer.accepted(),
        }
    }
}

impl Thread {
    /// Be what `opening` says, read off its log: nothing a window holds of
    /// it changes, and its Session's generation is kept.
    fn read_back(&mut self, opening: Opening) {
        self.activity.be(Reader::open(opening));
        let connect = ActivityInput::connect(self.generation);
        for input in reopen::goes_on(&self.announced).chain([connect]) {
            self.activity.hear(input, &mut self.writer);
        }
        self.activity.applied.clear();
        self.held = true;
        self.read_back_at = Some(ferrite_core::clock::instant());
    }

    /// Held as it is: its digest and notifications go on.
    fn hold_unread(&mut self, thread: ThreadId, why: &str) {
        ferrite_core::log!("thread {thread}: its log could not be read back: {why}");
        self.held = true;
        self.read_back_at = Some(ferrite_core::clock::instant());
    }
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

    /// What must be saved before a window that comes now is told of `thread`.
    pub fn untold(&self, thread: ThreadId) -> Option<Receipt> {
        let unsaved = self.threads.get(&thread)?.activity.unsaved.as_ref();
        unsaved.filter(|saved| saved.poll().is_none()).cloned()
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
        let state = self.threads.get(&thread).filter(|state| !state.held)?;
        let (told, over) = Settles::pending();
        self.readings.insert(thread, Reading { read: Read::of(state), told });
        Some(over)
    }

    pub(super) fn settle_readings(&mut self) {
        for (thread, mut reading) in std::mem::take(&mut self.readings) {
            let read = match reading.read.opening.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.readings.insert(thread, reading);
                    continue;
                }
                Ok(read) => read.map_err(|error| error.to_string()),
                Err(TryRecvError::Disconnected) => Err("its read stopped".into()),
            };
            if let Some(state) = self.threads.get_mut_if(&thread, |state| !state.held) {
                match read {
                    // Its log may say more by now.
                    Ok(_) if state.writer.accepted() != reading.read.accepted => {
                        reading.read = Read::of(state);
                        self.readings.insert(thread, reading);
                        continue;
                    }
                    Ok(opening) => state.read_back(opening),
                    Err(why) => state.hold_unread(thread, &why),
                }
            }
            self.tell_server_holds(thread);
            reading.told.settle(Ok(()));
        }
    }

    /// Read a let-go Thread back here and now. It waits for the disk: a
    /// Server has it held already (`ready`).
    pub(crate) fn hold(&mut self, thread: ThreadId) {
        let Some(state) = self.threads.get_mut_if(&thread, |state| !state.held) else {
            return;
        };
        ferrite_core::disk::pump::waits();
        match Read::of(state).opening.recv() {
            Ok(Ok(opening)) => state.read_back(opening),
            Ok(Err(error)) => state.hold_unread(thread, &error.to_string()),
            Err(_) => state.hold_unread(thread, "its read stopped"),
        }
    }

    /// Have `read` read the log of `thread` off the pump, to where it ends
    /// now. `None` where that is not open.
    pub fn read_log<T: Send + 'static>(
        &self,
        thread: ThreadId,
        read: impl FnOnce(&mut LogPages, Place) -> T + Send + 'static,
    ) -> Option<Receiver<T>> {
        let state = self.threads.get(&thread)?;
        let end = state.writer.end();
        Some(state.desk.ask(move |pages| read(pages, end)))
    }
}

impl<'a> ThreadView<'a> {
    /// Whether its Activity is here, or let go to its digest.
    pub fn held(&self) -> bool {
        self.state.held
    }

    /// Main's last rows, where those held are `enough` or are all there are;
    /// else its log has them (`LogPages::last_rows`).
    pub fn last_rows(&self, enough: impl Fn(&[Block]) -> bool) -> Option<&'a [Block]> {
        let activity = &self.state.activity;
        self.state.held.then(|| activity.last_rows(enough)).flatten()
    }

    /// What Main last answered, if anything, where that is held; else its log
    /// says (`LogPages::turn_result`).
    pub fn last_reply(&self) -> Option<Option<String>> {
        let activity = &self.state.activity;
        let reply = activity.view().main().reply();
        let known = self.state.held && (reply.is_some() || !activity.is_lacking());
        known.then_some(reply)
    }
}

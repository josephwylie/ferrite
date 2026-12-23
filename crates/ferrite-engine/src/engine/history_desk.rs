//! What reads an open Thread's log: one owner of its `LogPages`, which is
//! asked on the pump and answers off it.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferrite_core::doorbell;

use super::*;
use crate::store::LogPages;

/// The reads of one Thread's log, made in the order they were asked for, on
/// a thread that lasts while there are any. A read of the log waits for
/// nothing its writer does, nor its writer for a read.
#[derive(Clone)]
pub(super) struct Desk(Arc<Mutex<Reads>>);

struct Reads {
    /// `None` while they are read, and once this is closed.
    pages: Option<LogPages>,
    asked: VecDeque<Read>,
    closed: bool,
    /// When the log was last asked for something, unless what was read of it
    /// is let go.
    used: Option<Instant>,
}

type Read = Box<dyn FnOnce(&mut LogPages) + Send>;

impl Desk {
    pub(super) fn new(pages: LogPages) -> Self {
        Self(Arc::new(Mutex::new(Reads {
            pages: Some(pages),
            asked: VecDeque::new(),
            closed: false,
            used: Some(ferrite_core::clock::instant()),
        })))
    }

    /// Have `read` made, after all that was asked before. Its answer never
    /// comes once this is closed, or where it panics.
    pub(super) fn ask<T: Send + 'static>(
        &self,
        read: impl FnOnce(&mut LogPages) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (told, answer) = doorbell::channel();
        let mut reads = self.reads();
        if !reads.closed {
            reads.used = Some(ferrite_core::clock::instant());
            self.begin(reads, Box::new(move |pages| drop(told.send(read(pages)))));
        }
        answer
    }

    /// Let go of what was read, unless it was used in the last `keep`.
    pub(super) fn let_go_unused(&self, keep: Duration) {
        let mut reads = self.reads();
        let now = ferrite_core::clock::instant();
        let idle = |at: &mut Instant| now.saturating_duration_since(*at) >= keep;
        if reads.asked.is_empty() && reads.used.take_if(idle).is_some() {
            self.begin(reads, Box::new(LogPages::let_go));
        }
    }

    /// Read nothing more. Over once its file is closed, for Windows may not
    /// delete one that is open.
    pub(super) fn close(self) -> Receipt {
        let (told, closed) = Settles::pending();
        let mut reads = self.reads();
        reads.closed = true;
        reads.asked.clear();
        self.begin(
            reads,
            Box::new(move |pages| {
                pages.let_go();
                told.settle(Ok(()));
            }),
        );
        closed
    }

    fn begin(&self, mut reads: MutexGuard<Reads>, read: Read) {
        reads.asked.push_back(read);
        // Whoever has them reads on until nothing is asked.
        if let Some(pages) = reads.pages.take() {
            let desk = self.clone();
            drop(reads);
            std::thread::spawn(move || desk.read(pages));
        }
    }

    fn read(self, mut pages: LogPages) {
        ferrite_core::spawn::serve_the_operator();
        loop {
            let read = {
                let mut reads = self.reads();
                match reads.asked.pop_front() {
                    Some(read) => read,
                    None => {
                        reads.pages = Some(pages);
                        return;
                    }
                }
            };
            if catch_unwind(AssertUnwindSafe(|| read(&mut pages))).is_err() {
                // It may have half of what it was reading.
                pages.let_go();
            }
        }
    }

    fn reads(&self) -> MutexGuard<'_, Reads> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

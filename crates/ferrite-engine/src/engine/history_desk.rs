//! What reads an open Thread's log: one owner of its `LogPages`, which is
//! asked on the pump and answers off it.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ferrite_core::doorbell;

use super::*;
use crate::store::LogPages;

/// The reads of one Thread's log, made in the order they were asked for, on
/// a thread that lasts while there are any. The log's file is open as long. To
/// open, read or close it waits for nothing its writer does but, on Windows, a
/// sync; its writer never waits for a read. The pump takes this lock, so none
/// of the three is done under it.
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
    pub(super) fn new(mut pages: LogPages) -> Self {
        pages.rest();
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
            let next = self.reads().asked.pop_front();
            let Some(read) = next else {
                pages.rest();
                let mut reads = self.reads();
                if reads.asked.is_empty() {
                    reads.pages = Some(pages);
                    return;
                }
                // Asked while its file closed.
                continue;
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

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::checkout::WorkspaceBinding;

    /// What a Thread nobody reads costs is let go of, and is read again when
    /// it is asked for.
    #[test]
    fn what_was_read_is_kept_until_it_goes_unused() {
        let dir = std::env::temp_dir().join("ferrite-engine-desk-unused");
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let binding = WorkspaceBinding::Main { checkout: dir.clone() };
        let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        writer.record_prompt("asked once");
        writer.write_fully().unwrap();
        let desk = Desk::new(store.log_pages(id, &writer));
        let read = || {
            let before = store.bytes_read();
            let answer = desk.ask(|pages| pages.opening(None).map(drop));
            answer.recv().unwrap().unwrap();
            store.bytes_read() - before
        };
        let whole = read();
        let page = read();
        assert!(page < whole, "it goes on from what it has");
        desk.let_go_unused(Duration::from_secs(60));
        assert_eq!(read(), page, "it was used just now");
        desk.let_go_unused(Duration::ZERO);
        assert!(read() > page, "it is read again");
    }
}

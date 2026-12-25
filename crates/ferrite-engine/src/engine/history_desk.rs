//! What reads an open Thread's log: one owner of its `LogPages`, which is
//! asked on the pump and answers off it.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use ferrite_core::doorbell;
use ferrite_core::thread_log::page::Place;

use super::*;
use crate::store::LogPages;

/// The reads of one Thread's log, made in the order they were asked for, on
/// a thread that lasts while there are any, and then for as long as the log's
/// file stays open (`LogPages::lingers`). Once the last of these is gone, or
/// one is closed, the file closes after the reads that were asked for.
#[derive(Clone)]
pub(super) struct Desk(Arc<Askers>);

struct Askers(Arc<Room>);

/// What the pump and the thread that reads share. To open, read or close the
/// file waits for nothing its writer does but, on Windows, a sync; its writer
/// never waits for a read. The pump takes this lock, so none of the three is
/// done under it.
struct Room {
    reads: Mutex<Reads>,
    /// Notified of each read asked for, and once this is closed.
    asked: Condvar,
}

struct Reads {
    /// `None` while a thread has them. Their file is closed here.
    pages: Option<LogPages>,
    asked: VecDeque<Read>,
    /// Where the log has to end before its index is to be saved again
    /// (`LogPages::save_due`), as of the last read that was made.
    save_due: Place,
    /// No more is asked for.
    closed: bool,
    /// When the log was last asked for something, unless what was read of it
    /// is let go.
    used: Option<Instant>,
}

type Read = Box<dyn FnOnce(&mut LogPages) + Send>;

impl Desk {
    pub(super) fn new(mut pages: LogPages) -> Self {
        pages.rest();
        let reads = Reads {
            save_due: pages.save_due(),
            pages: Some(pages),
            asked: VecDeque::new(),
            closed: false,
            used: Some(ferrite_core::clock::instant()),
        };
        Self(Arc::new(Askers(Arc::new(Room {
            reads: Mutex::new(reads),
            asked: Condvar::new(),
        }))))
    }

    /// Have `read` made, after all that was asked before. Its answer never
    /// comes once this is closed, or where it panics.
    pub(super) fn ask<T: Send + 'static>(
        &self,
        read: impl FnOnce(&mut LogPages) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (told, answer) = doorbell::channel();
        let mut reads = self.room().reads();
        if !reads.closed {
            reads.used = Some(ferrite_core::clock::instant());
            self.room().begin(reads, Box::new(move |pages| drop(told.send(read(pages)))));
        }
        answer
    }

    /// Have the index saved beside its log again once that, which is on the
    /// disk to `written`, has grown enough.
    pub(super) fn keep_up(&self, written: Place) {
        let due = written >= self.room().reads().save_due;
        if due {
            drop(self.ask(move |pages| pages.save_to(written)));
        }
    }

    /// Let go of what was read, unless it was used in the last `keep`.
    pub(super) fn let_go_unused(&self, keep: Duration) {
        let mut reads = self.room().reads();
        let now = ferrite_core::clock::instant();
        let idle = |at: &mut Instant| now.saturating_duration_since(*at) >= keep;
        if reads.asked.is_empty() && reads.used.take_if(idle).is_some() {
            self.room().begin(
                reads,
                Box::new(|pages| {
                    pages.save();
                    pages.let_go();
                }),
            );
        }
    }

    /// Read nothing more. Over once its file is closed, for Windows may not
    /// delete one that is open.
    pub(super) fn close(self) -> Receipt {
        let (told, closed) = Settles::pending();
        let mut reads = self.room().reads();
        reads.closed = true;
        reads.asked.clear();
        self.room().begin(
            reads,
            Box::new(move |pages| {
                pages.let_go();
                told.settle(Ok(()));
            }),
        );
        closed
    }

    fn room(&self) -> &Arc<Room> {
        &self.0 .0
    }
}

impl Drop for Askers {
    fn drop(&mut self) {
        self.0.reads().closed = true;
        self.0.asked.notify_one();
    }
}

impl Room {
    fn begin(self: &Arc<Self>, mut reads: MutexGuard<Reads>, read: Read) {
        reads.asked.push_back(read);
        match reads.pages.take() {
            Some(pages) => {
                let room = self.clone();
                drop(reads);
                std::thread::spawn(move || room.read(pages));
            }
            None => self.asked.notify_one(),
        }
    }

    fn read(&self, mut pages: LogPages) {
        ferrite_core::spawn::serve_the_operator();
        loop {
            let Some(read) = self.next(pages.lingers()) else {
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
                pages.distrust();
            }
            self.reads().save_due = pages.save_due();
        }
    }

    /// The next read, waited for no longer than `linger`, nor once no more is
    /// asked for.
    fn next(&self, linger: Duration) -> Option<Read> {
        let more_may_come = |reads: &mut Reads| reads.asked.is_empty() && !reads.closed;
        let waited = self.asked.wait_timeout_while(self.reads(), linger, more_may_come);
        waited.unwrap_or_else(PoisonError::into_inner).0.asked.pop_front()
    }

    fn reads(&self) -> MutexGuard<'_, Reads> {
        self.reads.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// The index of a log that is read again and again, so that its file never
    /// closes, is saved each time that has grown by a step, and once more as
    /// what was read of it is let go, if that is due.
    #[test]
    fn the_index_beside_a_log_keeps_up_with_it() {
        const STEP: u64 = 20_000;
        let dir = std::env::temp_dir().join("ferrite-engine-desk-index");
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap().indexed_every(STEP).lingering(Duration::from_secs(3600));
        let binding = WorkspaceBinding::Main { checkout: dir.clone() };
        let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        let index = dir.join(id.to_string()).join("log.index");
        let covers = || {
            let index = std::fs::read_to_string(&index).ok()?;
            let head: serde_json::Value = serde_json::from_str(index.lines().next()?).unwrap();
            head["end"].as_u64()
        };
        let desk = Desk::new(store.log_pages(id, &writer));
        // Whatever was asked before is done.
        let done = || desk.ask(|_| ()).recv().unwrap();
        let mut saved = Vec::new();
        for _ in 0..200 {
            writer.record_prompt(&"word ".repeat(100));
            writer.write_now().unwrap();
            desk.keep_up(writer.on_disk().unwrap());
            done();
            if covers() != saved.last().copied() {
                saved.extend(covers());
            }
        }
        assert!(saved.len() >= 4, "{saved:?}");
        assert!(saved[0] >= STEP && saved.windows(2).all(|two| two[1] - two[0] >= STEP), "{saved:?}");

        writer.record_prompt(&"word ".repeat(2 * STEP as usize));
        writer.write_now().unwrap();
        let end = writer.end();
        drop(desk.ask(move |pages| pages.opening(None).map(drop)));
        done();
        assert_eq!(covers(), saved.last().copied());
        desk.let_go_unused(Duration::ZERO);
        done();
        assert_eq!(covers(), Some(end.offset()));
    }

    /// To make one reads all of the log. The pump asks on every pass.
    #[test]
    fn an_index_whose_making_panics_is_made_again_once_the_log_has_grown() {
        const STEP: u64 = 20_000;
        let dir = std::env::temp_dir().join("ferrite-engine-desk-panics");
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap().indexed_every(STEP);
        let binding = WorkspaceBinding::Main { checkout: dir.clone() };
        let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        let tried = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tries = tried.clone();
        *crate::store::worker_lock(&store.faults().on_index) = Some(Arc::new(move || {
            tries.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            panic!("injected panic");
        }));
        let desk = Desk::new(store.log_pages(id, &writer));
        let mut passes = |said: usize| {
            writer.record_prompt(&"word ".repeat(said));
            writer.write_now().unwrap();
            for _ in 0..5 {
                desk.keep_up(writer.on_disk().unwrap());
                desk.ask(|_| ()).recv().unwrap();
            }
            tried.load(std::sync::atomic::Ordering::Relaxed)
        };
        assert_eq!(passes(STEP as usize / 4), 1);
        assert_eq!(passes(1), 1);
        assert_eq!(passes(STEP as usize / 4), 2);
    }

    /// A Thread that says something and is read back, again and again, with
    /// logs that stay open unused for longer than a test lasts.
    fn read_back(name: &str) -> (Store, PathBuf, ThreadWriter, Desk, impl FnMut(&mut ThreadWriter, &Desk)) {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap().lingering(Duration::from_secs(3600));
        let binding = WorkspaceBinding::Main { checkout: dir.clone() };
        let (id, writer) = store.create(Provider::Claude, None, binding).unwrap();
        let desk = Desk::new(store.log_pages(id, &writer));
        let written = store.clone();
        let turn = move |writer: &mut ThreadWriter, desk: &Desk| {
            writer.record_prompt("again");
            writer.write_now().unwrap();
            written.settle_all();
            desk.ask(|pages| pages.opening(None).map(drop)).recv().unwrap().unwrap();
        };
        let folder = dir.join(id.to_string());
        (store, folder, writer, desk, turn)
    }

    #[test]
    fn writes_and_reads_in_a_row_open_the_log_once_each() {
        let (_store, _, mut writer, desk, mut turn) = read_back("ferrite-engine-desk-row");
        let before = crate::store::logs_opened();
        for _ in 0..20 {
            turn(&mut writer, &desk);
        }
        // To write, to sync and to read.
        assert_eq!(crate::store::logs_opened() - before, 3);
    }

    /// Windows moves no folder a file is open in.
    #[test]
    fn a_folder_can_be_moved_once_nobody_uses_its_log() {
        let (_store, folder, mut writer, desk, mut turn) = read_back("ferrite-engine-desk-moved");
        turn(&mut writer, &desk);
        assert!(!ferrite_core::disk::slow::open_files(&folder).unwrap().is_empty());
        let other = desk.clone();
        drop(desk);
        turn(&mut writer, &other);
        drop(other);
        writer.close();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ferrite_core::disk::slow::open_files(&folder).unwrap().is_empty() {
            assert!(Instant::now() < deadline, "its log is still open");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::fs::rename(&folder, folder.with_extension("moved")).unwrap();
    }

    /// A share or a drive that went away and came back leaves the open file
    /// bad for good.
    #[test]
    fn a_file_that_went_bad_is_opened_again_for_the_next_read() {
        let (_store, _, mut writer, desk, mut turn) = read_back("ferrite-engine-desk-bad");
        turn(&mut writer, &desk);
        let read = || desk.ask(|pages| pages.opening(None).is_ok()).recv().unwrap();
        desk.ask(LogPages::lose_file).recv().unwrap();
        assert!(!read());
        assert!(read(), "it is opened again");
    }

    /// The one asked next may be here before the bad file is closed.
    #[test]
    fn a_file_that_went_bad_fails_one_read_of_those_in_a_row() {
        let (_store, _, mut writer, desk, mut turn) = read_back("ferrite-engine-desk-bad-row");
        turn(&mut writer, &desk);
        let read = |pages: &mut LogPages| pages.opening(None).is_ok();
        let in_a_row = desk.ask(move |pages| {
            pages.lose_file();
            [read(pages), read(pages)]
        });
        assert_eq!(in_a_row.recv().unwrap(), [false, true]);
    }

    /// Whoever deletes a Thread waits for its log to be closed, and that does
    /// not wait for more to be asked.
    #[test]
    fn a_desk_that_is_closed_has_its_log_closed() {
        let (_store, folder, mut writer, desk, mut turn) = read_back("ferrite-engine-desk-closed");
        turn(&mut writer, &desk);
        let open = || ferrite_core::disk::slow::open_files(&folder).unwrap().len();
        assert_eq!(open(), 3);
        desk.close().wait().unwrap();
        assert_eq!(open(), 2, "its writer still has it");
    }
}

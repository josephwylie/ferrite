//! An index for each log that has none that is good (`history::saved`), made
//! before anybody opens its Thread: after an update that folds logs in
//! another way, or of a log from before there were any.

use std::io::{self, BufRead, BufReader};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;

use ferrite_core::thread_log::{Header, SCHEMA_VERSION};
use ferrite_core::ThreadId;

use super::worker::lock;
use super::{Shared, Store};

/// Who makes or writes an index, whichever thread that is. The Server's pump
/// takes none of these locks.
#[derive(Default)]
pub(super) struct Indexing {
    /// The Thread each of them does it of, whose files are not deleted
    /// meanwhile.
    of: Mutex<Vec<ThreadId>>,
    done: Condvar,
    /// Held while one is put in the place of another.
    placing: Mutex<()>,
}

impl Indexing {
    /// Wait until nobody makes that of `thread`. Nobody begins to while it is
    /// `going`.
    pub(super) fn wait_for(&self, thread: ThreadId) {
        ferrite_core::disk::pump::waits();
        let of = lock(&self.of);
        drop(self.done.wait_while(of, |of| of.contains(&thread)).unwrap_or_else(PoisonError::into_inner));
    }
}

/// One of `Indexing::of`, for as long as this is.
pub(super) struct Making<'a> {
    indexing: &'a Indexing,
    thread: ThreadId,
}

impl Drop for Making<'_> {
    fn drop(&mut self) {
        let mut of = lock(&self.indexing.of);
        let this = of.iter().position(|thread| *thread == self.thread);
        of.swap_remove(this.expect("it was put there"));
        drop(of);
        self.indexing.done.notify_all();
    }
}

impl Shared {
    /// Have the files of `thread` kept from being deleted, unless they are
    /// being.
    pub(super) fn making(&self, thread: ThreadId) -> Option<Making<'_>> {
        lock(&self.indexing.of).push(thread);
        let making = Making { indexing: &self.indexing, thread };
        // Asked last: whoever deletes says so first, then waits for this.
        let going = lock(&self.going).contains(&thread);
        (!going).then_some(making)
    }

    pub(super) fn placing_an_index(&self) -> MutexGuard<'_, ()> {
        lock(&self.indexing.placing)
    }
}

impl Store {
    /// Make those indexes, the log that was used last first, on a thread that
    /// gives way to every other as it reads.
    pub fn index_logs(&self) -> JoinHandle<()> {
        let store = self.clone();
        std::thread::spawn(move || store.index_each())
    }

    fn index_each(&self) {
        if self.read_only().is_some() {
            return;
        }
        let mut logs: Vec<_> = self
            .thread_ids()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| Some((self.log_stat(id).ok()?, id)))
            .filter(|((len, _), _)| *len >= self.index_step)
            .collect();
        logs.sort_by_key(|((_, written), _)| std::cmp::Reverse(*written));
        for (_, id) in logs {
            // One that panics is nothing to the others.
            let made = catch_unwind(AssertUnwindSafe(|| self.index(id)));
            if let Ok(Err(error)) = made {
                ferrite_core::log!("thread {id}: its log could not be indexed: {error}");
            }
        }
    }

    fn index(&self, id: ThreadId) -> io::Result<()> {
        let Some(_making) = self.shared.making(id).filter(|_| self.rests(id)) else {
            return Ok(());
        };
        self.sweep_index_temps(id);
        let mut pages = self.pages(id, Weak::new());
        pages.has_room()?;
        let mut header = Vec::new();
        BufReader::new(self.read_log(id)?).read_until(b'\n', &mut header)?;
        // Whoever opens the Thread puts a newer log in its place, which cannot
        // be done while this one is read.
        if serde_json::from_slice::<Header>(&header)?.schema != SCHEMA_VERSION {
            return Ok(());
        }
        pages.save_all(|| self.rests(id))
    }

    /// Whether nobody opened `thread` or is deleting it. An open Thread has
    /// its own reader see to its index.
    fn rests(&self, thread: ThreadId) -> bool {
        let open = self.shared.worker.get().and_then(|worker| worker.log(&self.log_path(thread)));
        open.is_none() && !lock(&self.shared.going).contains(&thread)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    use ferrite_core::thread_log::page::Place;

    use super::*;
    use crate::store::compat_tests::scratch;
    use crate::store::history::world::World;
    use crate::store::temp_beside;

    fn index_of(store: &Store, id: ThreadId) -> PathBuf {
        store.log_path(id).with_file_name("log.index")
    }

    /// A Store with parked Threads that have no index, as an update finds it.
    fn unindexed(name: &str, threads: u64) -> (Store, Vec<ThreadId>) {
        let store = Store::open(scratch(name)).unwrap().indexed_every(1);
        let threads: Vec<_> = (0..threads).map(|seed| World::write(&store, seed, 4)).collect();
        store.settle_all();
        (store, threads)
    }

    #[test]
    fn every_log_gets_an_index_but_that_of_an_open_thread() {
        let (store, threads) = unindexed("indexing", 4);
        let open = store.writer(threads[1]).unwrap();
        store.index_each();
        for id in &threads {
            assert_eq!(index_of(&store, *id).exists(), *id != threads[1]);
        }
        drop(open);
        store.settle_all();
        // Windows moves no folder a file is open in.
        for id in &threads {
            let folder = store.dir().join(id.to_string());
            fs::rename(&folder, folder.with_extension("moved")).unwrap();
        }
    }

    /// Windows deletes no file that is open, and nothing is written into a
    /// folder as it goes.
    #[test]
    fn a_thread_is_deleted_once_its_index_is_made() {
        let (store, threads) = unindexed("indexing-deleted", 2);
        let folder = store.dir().join(threads[0].to_string());
        let making = store.shared.making(threads[0]).unwrap();
        let deleted = store.begin_delete(threads[0], Vec::new()).unwrap();
        store.delete(threads[1]).unwrap();
        assert!(deleted.poll().is_none() && folder.exists());
        store.index(threads[0]).unwrap();
        assert!(!index_of(&store, threads[0]).exists(), "whoever makes it leaves off");
        drop(making);
        deleted.wait().unwrap();
        assert!(!folder.exists());
    }

    /// Have whoever is about to write an index of `store` call `told`.
    fn on_index(store: &Store, told: impl Fn() + Send + Sync + 'static) {
        *lock(&store.faults().on_index) = Some(Arc::new(told));
    }

    /// The desk of a Thread that was parked may still save.
    #[test]
    fn a_thread_is_deleted_once_nobody_writes_its_index() {
        let (store, threads) = unindexed("indexing-saved", 1);
        let folder = store.dir().join(threads[0].to_string());
        let (written, saves) = mpsc::channel();
        let (go_on, waits) = mpsc::channel::<()>();
        let waits = Mutex::new(waits);
        on_index(&store, move || {
            written.send(()).unwrap();
            let _ = lock(&waits).recv();
        });
        let mut pages = store.pages(threads[0], Weak::new());
        let desk = std::thread::spawn(move || pages.save_to(Place::at(2_000)));
        saves.recv().unwrap();
        let deleted = store.begin_delete(threads[0], Vec::new()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let waited = deleted.poll().is_none() && folder.exists();
        drop(go_on);
        desk.join().unwrap();
        deleted.wait().unwrap();
        assert!(waited && !folder.exists());
    }

    #[test]
    fn a_log_whose_index_panics_leaves_the_others_theirs() {
        let (store, threads) = unindexed("indexing-panics", 3);
        let first = AtomicBool::new(true);
        on_index(&store, move || assert!(!first.swap(false, Relaxed), "injected panic"));
        store.index_each();
        let made = threads.iter().filter(|id| index_of(&store, **id).exists());
        assert_eq!(made.count(), 2);
        for id in threads {
            store.delete(id).unwrap();
        }
    }

    /// `lock` panics where a thread takes one while it gives way.
    #[test]
    fn the_sweep_holds_no_lock_while_it_gives_way() {
        let (store, threads) = unindexed("indexing-gives-way", 2);
        store.index_logs().join().expect("it takes none");
        assert!(threads.iter().all(|id| index_of(&store, *id).exists()));
    }

    #[test]
    fn no_log_is_read_for_an_index_the_disk_has_no_room_for() {
        let (store, threads) = unindexed("indexing-full", 2);
        *lock(&store.faults().free) = Some(1_000_000);
        let read = store.bytes_read();
        store.index_each();
        assert_eq!(store.bytes_read(), read);
        *lock(&store.faults().free) = None;
        store.index_each();
        assert!(threads.iter().all(|id| index_of(&store, *id).exists()));
    }

    /// Nobody may open the Thread again, so the sweep clears it away. On macOS
    /// and Linux a Server that took over by `exec` has the pid of the one that
    /// left it.
    #[test]
    fn what_a_crash_left_of_an_index_goes_and_what_is_being_written_stays() {
        let (store, threads) = unindexed("indexing-left", 1);
        let index = index_of(&store, threads[0]);
        let left = [0, std::process::id()].map(|pid| index.with_file_name(format!("log.index.tmp-{pid}-0")));
        let written = temp_beside(&index);
        for file in left.iter().chain([&written]) {
            fs::write(file, "half").unwrap();
        }
        store.index_each();
        assert_eq!(left.map(|file| file.exists()), [false; 2]);
        assert!(written.exists());
    }
}

//! An index for each log that has none that is good (`history::saved`), made
//! before anybody opens its Thread: after an update that folds logs in
//! another way, or of a log from before there were any.

use std::io::{self, BufRead, BufReader};
use std::sync::{Condvar, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;

use ferrite_core::thread_log::{Header, SCHEMA_VERSION};
use ferrite_core::ThreadId;

use super::worker::lock;
use super::{Shared, Store};

/// Which Thread's index is being made: its files are not deleted meanwhile.
#[derive(Default)]
pub(super) struct Indexing {
    of: Mutex<Option<ThreadId>>,
    done: Condvar,
}

impl Indexing {
    /// Wait until `thread` is not the one. A thread that is `going` will not
    /// be again.
    pub(super) fn wait_for(&self, thread: ThreadId) {
        ferrite_core::disk::pump::waits();
        let of = lock(&self.of);
        drop(self.done.wait_while(of, |of| *of == Some(thread)).unwrap_or_else(PoisonError::into_inner));
    }
}

/// `Shared::indexing` is of a Thread for as long as this is.
struct Making<'a>(&'a Shared);

impl Drop for Making<'_> {
    fn drop(&mut self) {
        *lock(&self.0.indexing.of) = None;
        self.0.indexing.done.notify_all();
    }
}

impl Store {
    /// Make those indexes, the log that was used last first, on a thread that
    /// gives way to every other.
    pub fn index_logs(&self) -> JoinHandle<()> {
        let store = self.clone();
        std::thread::spawn(move || {
            ferrite_core::spawn::give_way();
            store.index_each();
        })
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
            let made = self.making(id).map_or(Ok(()), |_making| self.index(id));
            if let Err(error) = made {
                ferrite_core::log!("thread {id}: its log could not be indexed: {error}");
            }
        }
    }

    fn index(&self, id: ThreadId) -> io::Result<()> {
        let mut header = Vec::new();
        BufReader::new(self.read_log(id)?).read_until(b'\n', &mut header)?;
        // Whoever opens the Thread puts a newer log in its place, which cannot
        // be done while this one is read.
        if serde_json::from_slice::<Header>(&header)?.schema != SCHEMA_VERSION {
            return Ok(());
        }
        self.pages(id, Weak::new()).save_all(|| self.rests(id))
    }

    /// Have `thread` kept from being deleted, unless it is being or is open.
    fn making(&self, thread: ThreadId) -> Option<Making<'_>> {
        let mut of = lock(&self.shared.indexing.of);
        *of = self.rests(thread).then_some(thread);
        of.map(|_| Making(&self.shared))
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
        let making = store.making(threads[0]).unwrap();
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

    /// Nobody may open the Thread again, so the sweep clears it away.
    #[test]
    fn what_a_crash_left_of_an_index_goes_and_what_is_being_written_stays() {
        let (store, threads) = unindexed("indexing-left", 1);
        let beside = |of: u32| index_of(&store, threads[0]).with_file_name(format!("log.index.tmp-{of}-0"));
        let [left, written] = [beside(0), beside(std::process::id())];
        for file in [&left, &written] {
            fs::write(file, "half").unwrap();
        }
        store.index_each();
        assert!(!left.exists() && written.exists());
    }
}

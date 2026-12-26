//! The store's worker (ADR 0009): it looks after every open log's syncs.
//! Records are written into the page cache, which every reader sees at once,
//! and synced behind a barrier as soon as they are, through the drive's
//! cache at least every 30 s. The marks that vouch for what precedes them
//! are appended only once that is synced; and a parked Thread is finished:
//! its open marker removed, a final mark, a full sync. Each log syncs on a
//! thread of its own (`Log::sync`), so a slow drive under one delays no
//! other; the worker says when, and tries again what failed.

use super::log::Log;
use super::Shared;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

/// How often the worker looks without being asked: for full syncs that
/// have come due, and what failed and is tried again.
const SWEEP: Duration = Duration::from_millis(500);

pub(super) struct Worker {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Notified after every pass, for those waiting on a Thread to settle.
    pub(super) passed: Condvar,
}

#[derive(Default)]
pub(super) struct Queue {
    /// Every log there is. A Thread has one at a time: whoever opens or
    /// changes one that is still followed is given that one.
    live: Vec<Weak<Log>>,
    /// Logs their owners let go of (parked Threads, dropped writers), held
    /// until all they were handed is synced.
    pub(super) held: Vec<Arc<Log>>,
    dirty: bool,
}

/// Every lock of the Store. The Server's pump takes some of them, and would
/// wait for a thread that holds one and is not let run.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    debug_assert!(!ferrite_core::spawn::gives_way(), "a thread that gives way takes a lock of the Store");
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Queue {
    pub(super) fn logs(&self) -> Vec<Arc<Log>> {
        self.live.iter().filter_map(Weak::upgrade).collect()
    }

    fn log(&self, path: &Path) -> Option<Arc<Log>> {
        self.live
            .iter()
            .filter_map(Weak::upgrade)
            .find(|log| log.path() == path && log.closed().is_none())
    }
}

/// `SWEEP`, unless a test has the worker look only when asked.
fn sweeps_every(_shared: &Weak<Shared>) -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if _shared.upgrade().is_some_and(|shared| shared.faults.no_sweep.load(std::sync::atomic::Ordering::Relaxed)) {
        return Duration::MAX;
    }
    SWEEP
}

impl Worker {
    /// Wait for the worker's next pass, or `timeout`. Holds no log.
    pub(super) fn wait_pass(&self, timeout: Duration) {
        ferrite_core::disk::pump::waits();
        let queue = self.queue();
        let _ = self
            .passed
            .wait_timeout(queue, timeout)
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// Write what waits for the log at `path`, then close it for good: its
    /// Thread is going.
    pub(super) fn forget(&self, path: &Path) {
        let logs: Vec<_> = self.queue().logs();
        for log in logs.iter().filter(|log| log.path() == path) {
            let _ = log.write();
            log.close("its Thread was deleted");
            // A sync under way holds the file too.
            while log.syncing() {
                self.wait_pass(Duration::from_millis(20));
            }
        }
        self.queue().held.retain(|log| log.path() != path);
    }

    /// The logs it holds, collected without locking any of them.
    pub(super) fn held(&self) -> Vec<Arc<Log>> {
        self.queue().held.clone()
    }

    pub(super) fn log(&self, path: &Path) -> Option<Arc<Log>> {
        self.queue().log(path)
    }

    /// The log followed at `path`, or the one `make` gives, followed from
    /// here on.
    pub(super) fn log_or(&self, path: &Path, make: impl FnOnce() -> Arc<Log>) -> Arc<Log> {
        let mut queue = self.queue();
        queue.log(path).unwrap_or_else(|| {
            let log = make();
            queue.live.push(Arc::downgrade(&log));
            log
        })
    }

    /// Start the worker for one store. It lives while the store or any of
    /// its logs does.
    pub(super) fn start(shared: Weak<Shared>) -> Arc<Self> {
        let worker = Arc::new(Self {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            passed: Condvar::new(),
        });
        let running = worker.clone();
        std::thread::Builder::new()
            .name("ferrite-store".into())
            .spawn(move || running.run(shared))
            .expect("the store's worker thread starts");
        worker
    }

    pub(super) fn queue(&self) -> MutexGuard<'_, Queue> {
        lock(&self.queue)
    }

    /// Hold a log its owner let go of until it is finished.
    pub(super) fn hold(&self, log: &Arc<Log>) {
        let mut queue = self.queue();
        if !queue.held.iter().any(|held| Arc::ptr_eq(held, log)) {
            queue.held.push(log.clone());
        }
        queue.dirty = true;
        self.wake.notify_all();
    }

    /// Something was written: look now.
    pub(super) fn poke(&self) {
        self.queue().dirty = true;
        self.wake.notify_all();
    }

    fn run(&self, shared: Weak<Shared>) {
        let mut swept = Instant::now();
        loop {
            let logs: Vec<_> = {
                let mut queue = self.queue();
                if !queue.dirty {
                    queue = self
                        .wake
                        .wait_timeout(queue, sweeps_every(&shared))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                queue.dirty = false;
                queue.live.retain(|log| log.strong_count() > 0);
                if shared.strong_count() == 0 && queue.live.is_empty() && queue.held.is_empty() {
                    return;
                }
                queue.logs()
            };
            let sweep = swept.elapsed() >= SWEEP;
            if sweep {
                swept = Instant::now();
            }
            for log in &logs {
                if sweep {
                    log.sweep();
                }
                log.sync();
            }
            drop(logs);
            // Asked while the queue is held, so a log changed meanwhile is
            // held again after this (`Log::end_again`). It waits for no
            // log's file: whoever writes one takes the queue to poke.
            self.queue().held.retain(|log| !log.finished());
            self.passed.notify_all();
        }
    }
}

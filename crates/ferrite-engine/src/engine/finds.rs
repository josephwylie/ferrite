//! The searches windows make of a Thread's history: each window has one that
//! runs, whatever its reader types.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::*;

/// Every window's, by the window.
#[derive(Default)]
pub(super) struct Finds(HashMap<WindowId, Lane>);

/// One window's: a search runs, the latest question of each history it looks in
/// waits, and one that a later question took the place of is given up.
#[derive(Default)]
struct Lane(Arc<Mutex<Asked>>);

#[derive(Default)]
struct Asked {
    running: Option<(History, Wanted)>,
    next: VecDeque<(History, Search)>,
}

type History = (ThreadId, Subject);
type Search = Box<dyn FnOnce(&Wanted) + Send>;

/// Whether the answer of a search is still waited for.
#[derive(Clone)]
pub(super) struct Wanted(Arc<AtomicBool>);

impl Wanted {
    pub(super) fn is_so(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn end(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Finds {
    /// Have `search` made of `history` for `window`, on a thread of its own, in
    /// place of what it asked of that history before.
    pub(super) fn ask(&mut self, window: WindowId, history: History, search: impl FnOnce(&Wanted) + Send + 'static) {
        let lane = &self.0.entry(window).or_default().0;
        let mut asked = lock(lane);
        if let Some((_, wanted)) = asked.running.as_ref().filter(|(of, _)| *of == history) {
            wanted.end();
        }
        asked.next.retain(|(of, _)| *of != history);
        asked.next.push_back((history, Box::new(search)));
        if asked.running.is_none() {
            if let Some((search, wanted)) = asked.begin() {
                let lane = lane.clone();
                std::thread::spawn(move || run(&lane, search, wanted));
            }
        }
    }

    pub(super) fn window_gone(&mut self, window: WindowId) {
        self.0.remove(&window);
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        let mut asked = lock(&self.0);
        asked.next.clear();
        if let Some((_, wanted)) = &asked.running {
            wanted.end();
        }
    }
}

impl Asked {
    /// Have the next one be what runs; with none left, nothing does.
    fn begin(&mut self) -> Option<(Search, Wanted)> {
        let wanted = Wanted(Arc::new(AtomicBool::new(true)));
        let (history, search) = self.next.pop_front().unzip();
        self.running = history.map(|history| (history, wanted.clone()));
        Some((search?, wanted))
    }
}

fn run(lane: &Mutex<Asked>, mut search: Search, mut wanted: Wanted) {
    loop {
        // One that panics gives no answer, and the next is made still.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| search(&wanted)));
        let Some(next) = lock(lane).begin() else { return };
        (search, wanted) = next;
    }
}

fn lock(lane: &Mutex<Asked>) -> MutexGuard<'_, Asked> {
    lane.lock().unwrap_or_else(PoisonError::into_inner)
}

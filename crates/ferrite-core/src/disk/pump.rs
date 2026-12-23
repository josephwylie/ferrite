//! The Server's pump, the one thread that serves every window, does not
//! wait for the disk (ADR 0009). It says that it is the pump ([`serving`]),
//! whatever waits for the disk says so ([`waits`]), and where the two meet a
//! debug build panics, so every test that runs a Server checks the rule. A
//! release build logs it, once for each place.

use std::cell::Cell;
use std::panic::Location;
use std::sync::{Mutex, PoisonError};

/// Everything the pump may still wait for ([`excused`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Excuse {
    /// It stops, or hands its Threads to the Server that replaces it: no
    /// window is served any more.
    Leaving,
    /// `settings.json`, read when a call asks about linked machines.
    Settings,
    /// A parked Thread's facts, read from the end of its log.
    Parked,
    /// `queue.json`, saved before a prompt is handed to the agent.
    Queue,
    /// What a scripted agent's start waits for. A provider's start waits on
    /// a thread of its own.
    Scripted,
}

thread_local! {
    static SERVING: Cell<bool> = const { Cell::new(false) };
}

/// While it lives, this thread serves the windows, or does not.
#[must_use]
pub struct Serving {
    before: bool,
}

impl Serving {
    fn set(serving: bool) -> Self {
        Self { before: SERVING.replace(serving) }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        SERVING.set(self.before);
    }
}

/// This thread is the pump until what this gives drops.
pub fn serving() -> Serving {
    Serving::set(true)
}

/// `work`, which may wait for the disk even on the pump.
pub fn excused<T>(_: Excuse, work: impl FnOnce() -> T) -> T {
    let _excused = Serving::set(false);
    work()
}

/// The caller is about to wait for the disk.
#[track_caller]
pub fn waits() {
    if !SERVING.get() {
        return;
    }
    let place = Location::caller();
    if first_at(place) {
        crate::log!("{place}: the pump waits for the disk here, and every window with it");
    }
    debug_assert!(false, "the pump waits for the disk here, and every window with it");
}

/// Whether the pump is found waiting at `place` for the first time.
fn first_at(place: &'static Location<'static>) -> bool {
    static FOUND: Mutex<Vec<&'static Location<'static>>> = Mutex::new(Vec::new());
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    let first = !found.contains(&place);
    if first {
        found.push(place);
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pump_may_wait_only_where_it_is_excused() {
        waits();
        let pump = serving();
        assert!(std::panic::catch_unwind(waits).is_err());
        excused(Excuse::Leaving, waits);
        assert!(std::panic::catch_unwind(waits).is_err());
        drop(pump);
        waits();
    }

    #[test]
    fn a_place_where_the_pump_waits_is_told_once() {
        let here = Location::caller();
        let there = Location::caller();
        assert!(first_at(here));
        assert!(!first_at(here));
        assert!(first_at(there));
    }
}

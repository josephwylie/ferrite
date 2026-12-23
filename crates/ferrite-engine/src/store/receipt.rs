//! A receipt for a save handed to its file's lane: whoever must not act
//! before the save is on disk waits for its receipt, and nobody else does.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// How a save ended: on disk, or why not.
pub type Saved = Result<(), String>;

#[derive(Default)]
struct Slot {
    over: Mutex<Option<Saved>>,
    settled: Condvar,
}

/// One save, or an act the disk holds up, from its hand-over until it is
/// done or refused. The doorbell rings when it is over.
#[derive(Clone)]
pub struct Receipt(Arc<Slot>);

impl Receipt {
    /// The receipt of `work`, done on a thread of its own.
    pub fn of(work: impl FnOnce() -> Saved + Send + 'static) -> Self {
        let (told, over) = Settles::pending();
        std::thread::spawn(move || {
            ferrite_core::spawn::serve_the_operator();
            told.settle(work());
        });
        over
    }

    fn over(&self) -> MutexGuard<'_, Option<Saved>> {
        self.0.over.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How it ended, or `None` while it is pending. Never waits.
    pub fn poll(&self) -> Option<Saved> {
        self.over().clone()
    }

    /// Wait for the disk.
    #[track_caller]
    pub fn wait(&self) -> Saved {
        ferrite_core::disk::pump::waits();
        self.0
            .settled
            .wait_while(self.over(), |over| over.is_none())
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .expect("it is over")
    }
}

/// The end of a receipt that says how the act went, and the only way to
/// make one. Dropped before it did (a panic, or an act nobody ran), it
/// settles the receipt as refused, so nobody waits for ever.
pub struct Settles(Receipt);

impl Settles {
    /// An act not over yet, and its receipt.
    pub fn pending() -> (Self, Receipt) {
        let over = Receipt(Arc::default());
        (Self(over.clone()), over)
    }

    pub(crate) fn receipt(&self) -> Receipt {
        self.0.clone()
    }

    pub fn settle(self, saved: Saved) {
        self.end(saved);
    }

    fn end(&self, saved: Saved) {
        let mut over = self.0.over();
        if over.is_none() {
            *over = Some(saved);
            drop(over);
            self.0 .0.settled.notify_all();
            ferrite_core::doorbell::ring();
        }
    }
}

impl Drop for Settles {
    fn drop(&mut self) {
        self.end(Err("the work stopped".into()));
    }
}

/// Wait until each of `receipts` in turn is over, or one was refused.
pub fn wait_all(receipts: &[Receipt]) -> Saved {
    receipts.iter().try_for_each(Receipt::wait)
}

/// How `receipts` ended together: the first refusal among them, or `None`
/// while any is pending.
pub fn poll_all(receipts: &[Receipt]) -> Option<Saved> {
    receipts
        .iter()
        .map(Receipt::poll)
        .try_fold(Ok(()), |all, saved| Some(all.and(saved?)))
}

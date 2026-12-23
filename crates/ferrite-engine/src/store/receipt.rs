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
    pub(crate) fn pending() -> Self {
        Self(Arc::default())
    }

    fn over(&self) -> MutexGuard<'_, Option<Saved>> {
        self.0.over.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How it ended, or `None` while it is pending. Never waits.
    pub fn poll(&self) -> Option<Saved> {
        self.over().clone()
    }

    /// Wait for the disk. Never on the pump.
    pub fn wait(&self) -> Saved {
        self.0
            .settled
            .wait_while(self.over(), |over| over.is_none())
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .expect("it is over")
    }

    pub(crate) fn settle(&self, saved: Saved) {
        *self.over() = Some(saved);
        self.0.settled.notify_all();
        ferrite_core::doorbell::ring();
    }
}

/// The end of a receipt that says how the act went. Dropped before it did
/// (a panic, or an act nobody ran), it settles the receipt as refused, so
/// nobody waits for ever.
pub(crate) struct Settles(Receipt);

impl Settles {
    pub(crate) fn pending() -> (Self, Receipt) {
        let over = Receipt::pending();
        (Self(over.clone()), over)
    }

    pub(crate) fn settle(self, saved: Saved) {
        self.0.settle(saved);
    }
}

impl Drop for Settles {
    fn drop(&mut self) {
        if self.0.poll().is_none() {
            self.0.settle(Err("the work stopped".into()));
        }
    }
}

/// `work`, done on a thread of its own.
pub fn apart(work: impl FnOnce() -> Saved + Send + 'static) -> Receipt {
    let (told, over) = Settles::pending();
    std::thread::spawn(move || {
        ferrite_core::spawn::serve_the_operator();
        told.settle(work());
    });
    over
}

/// Wait until each of `receipts` in turn is over, or one was refused.
/// Never on the pump.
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

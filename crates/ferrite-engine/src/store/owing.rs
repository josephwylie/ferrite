//! What an act gives, held until the saves it made are over: whoever asked
//! cannot be told it is done before the disk has it.

use super::receipt::{wait_all, Receipt, Saved};
use super::worker::lock;
use std::sync::{Arc, Mutex};

/// The saves made for the act under way. While there is none, nobody waits
/// for a save and none is kept.
#[derive(Clone, Default)]
pub(super) struct Owed(Arc<Mutex<Option<Vec<Receipt>>>>);

impl Owed {
    pub(super) fn owe(&self, receipt: Receipt) {
        if let Some(saves) = lock(&self.0).as_mut() {
            saves.push(receipt);
        }
    }

    /// Run `act`. One it runs inside keeps its own saves alone.
    pub(super) fn during<T>(&self, act: impl FnOnce() -> T) -> Owing<T> {
        let outer = lock(&self.0).replace(Vec::new());
        let given = act();
        let saves = std::mem::replace(&mut *lock(&self.0), outer).unwrap_or_default();
        Owing { given, saves }
    }
}

/// What an act gave, and the saves its answer waits for. The only ways to
/// it by value (`split`, `wait`) are told how those saves ended.
#[must_use = "whoever asked is answered once the act's saves are over"]
pub struct Owing<T> {
    given: T,
    saves: Vec<Receipt>,
}

impl<T> Owing<T> {
    /// What the act gave, to go on with here; nobody is told of it yet.
    pub fn given(&self) -> &T {
        &self.given
    }
}

impl<T> Owing<Option<T>> {
    /// None where the act is answered elsewhere, by an act of its own.
    pub fn transpose(self) -> Option<Owing<T>> {
        let Owing { given, saves } = self;
        given.map(|given| Owing { given, saves })
    }
}

impl<T, E> Owing<Result<T, E>> {
    /// An act refused before it saved anything.
    pub fn refused(error: E) -> Self {
        Owing { given: Err(error), saves: Vec::new() }
    }

    pub fn map<U>(self, map: impl FnOnce(T) -> U) -> Owing<Result<U, E>> {
        Owing { given: self.given.map(map), saves: self.saves }
    }

    /// The saves to wait for, and the answer once they are over: what the
    /// act gave, or the disk's refusal as `refusal` words it. An act that
    /// failed waits for nothing.
    pub fn split(self, refusal: impl FnOnce(String) -> E) -> (Vec<Receipt>, impl FnOnce(Saved) -> Result<T, E>) {
        let saves = if self.given.is_ok() { self.saves } else { Vec::new() };
        let given = self.given;
        (saves, move |saved| given.and_then(|given| saved.map(|()| given).map_err(refusal)))
    }

    /// The answer, once this thread has waited for the disk. Never on the
    /// pump.
    pub fn wait(self, refusal: impl FnOnce(String) -> E) -> Result<T, E> {
        let (saves, answer) = self.split(refusal);
        answer(wait_all(&saves))
    }
}

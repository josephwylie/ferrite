//! The small whole-file documents beside the logs: the Projects, the
//! settings, the accounts, and what Ferrite can learn again. Handing one
//! to its lane never waits for the disk.

use super::lanes::{read_file, Change};
use super::receipt::{Receipt, Saved};
use super::worker::lock;
use super::Shared;
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Hands documents to their lanes, and keeps the receipts of those it
/// promised until `owed` takes them.
#[derive(Clone)]
pub struct Documents {
    shared: Arc<Shared>,
    owed: Arc<Mutex<Vec<Receipt>>>,
}

impl Documents {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            owed: Arc::default(),
        }
    }

    /// Another handle, which owes nobody what is promised through this one.
    pub fn apart(&self) -> Self {
        Self::new(self.shared.clone())
    }

    /// Change the document at `path` once every one of `after` is on disk.
    /// Refused at once where this process may not write the store.
    pub fn promise(&self, path: PathBuf, change: Change, after: Vec<Receipt>) -> io::Result<Receipt> {
        self.shared.writable()?;
        let document = path.clone();
        let job = Box::new(move |ready: Saved| {
            ready.map_err(io::Error::other)?;
            change.make(&document).map_err(|error| {
                io::Error::new(error.kind(), format!("{} could not be saved: {error}", document.display()))
            })
        });
        let receipt = self.shared.lanes.promise(&self.shared, path, after, job)?;
        self.owe(receipt.clone());
        Ok(receipt)
    }

    /// Save what can be learned again: nobody waits for it, and a newer
    /// one takes its place.
    pub fn derive(&self, path: PathBuf, value: &impl serde::Serialize) {
        let handed = self
            .shared
            .writable()
            .and_then(|()| Ok(serde_json::to_vec(value)?))
            .and_then(|bytes| self.shared.lanes.derive(&self.shared, path.clone(), bytes));
        if let Err(error) = handed {
            ferrite_core::log!("{} could not be kept: {error}", path.display());
        }
    }

    /// The document at `path` once all that was handed over of it is on
    /// disk; none where there is no file. It waits for the disk.
    pub fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        self.shared.lanes.wait(|lane| lane == path, None);
        read_file(path)
    }

    /// The act being carried out relies on this save, whoever asked for it.
    pub fn owe(&self, receipt: Receipt) {
        let mut owed = lock(&self.owed);
        owed.retain(|receipt| receipt.poll().is_none());
        owed.push(receipt);
    }

    /// What was promised since this was last asked: what the answer to the
    /// act that promised it waits for.
    pub fn owed(&self) -> Vec<Receipt> {
        std::mem::take(&mut *lock(&self.owed))
    }
}

/// A document's memory: as the disk holds it, and as it was changed since.
/// A change the disk refuses is withdrawn, and with it every change made
/// from it.
pub struct Document<T> {
    saved: T,
    pending: VecDeque<(T, Receipt)>,
}

impl<T> std::ops::Deref for Document<T> {
    type Target = T;

    /// As it was last changed, saved yet or not.
    fn deref(&self) -> &T {
        self.pending.back().map_or(&self.saved, |(now, _)| now)
    }
}

impl<T> Document<T> {
    pub fn new(saved: T) -> Self {
        Self {
            saved,
            pending: VecDeque::new(),
        }
    }

    /// The save its latest change waits for, while it does.
    pub fn unsaved(&self) -> Option<&Receipt> {
        self.pending.back().map(|(_, receipt)| receipt)
    }

    /// Change it to `next`, once `save` hands it over. `save` is given what
    /// it must come after: the change `next` was made from.
    pub fn change(
        &mut self,
        next: T,
        save: impl FnOnce(Vec<Receipt>) -> io::Result<Receipt>,
    ) -> io::Result<()> {
        let receipt = save(self.unsaved().cloned().into_iter().collect())?;
        self.pending.push_back((next, receipt));
        Ok(())
    }

    /// Take what the disk said since: why it refused a change, if it did, and
    /// the document went back to what the disk holds.
    pub fn settle(&mut self) -> Option<String> {
        while let Some((_, receipt)) = self.pending.front() {
            match receipt.poll() {
                None => return None,
                Some(Ok(())) => self.saved = self.pending.pop_front().expect("the front").0,
                Some(Err(why)) => {
                    self.pending.clear();
                    return Some(why);
                }
            }
        }
        None
    }
}

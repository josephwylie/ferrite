//! The root of its own that a Thread from before Projects may name (#24): a
//! prompt is refused once that folder is gone, never answered from another.
//! Whether it stands is a question for the disk, so it is asked before the
//! prompt is taken, and what else is asked of the Thread waits its turn
//! behind that (`Engine::waits_for`).

use super::*;

/// Whether the root a Thread names stands: being asked, then said to the
/// next prompt.
pub(super) struct Root {
    look: Receipt,
    /// Settled on the pump (`Engine::settle_roots`), so that nothing asked of
    /// the Thread meanwhile finds it over before the prompt that waits on it
    /// is taken.
    told: Option<Settles>,
}

impl Root {
    /// Over once it is said, while it is still being asked.
    pub(super) fn over(&self) -> Option<Receipt> {
        self.told.as_ref().map(Settles::receipt)
    }
}

impl Engine {
    /// What must be over before a prompt for `thread` is taken: whether the
    /// root it names still stands. None for a Thread that names none.
    pub fn ready_for_prompt(&mut self, thread: ThreadId) -> Option<Receipt> {
        let root = self.threads.get(&thread)?.session_project_root.clone()?;
        let asked = self.roots.entry(thread).or_insert_with(|| Root {
            look: Receipt::of(move || standing(&root)),
            told: Some(Settles::pending().0),
        });
        asked.over()
    }

    pub(super) fn settle_roots(&mut self) {
        for root in self.roots.values_mut().filter(|root| root.look.poll().is_some()) {
            if let Some(told) = root.told.take() {
                told.settle(Ok(()));
            }
        }
    }

    /// Why `thread` takes no prompt, if the root it names is gone: what
    /// `ready_for_prompt` found, or the disk says now to a host with nothing
    /// else to serve.
    pub(super) fn vanished_root(&mut self, thread: ThreadId) -> Option<String> {
        let root = self.threads.get(&thread)?.session_project_root.as_deref()?;
        let looked = self.roots.remove(&thread).and_then(|root| root.look.poll());
        looked.unwrap_or_else(|| standing(root)).err()
    }
}

/// Readably, naming the path and the remedy.
pub(super) fn standing(root: &Path) -> Saved {
    if ferrite_core::disk::exists(root) {
        return Ok(());
    }
    Err(format!(
        "send refused: session project root {} no longer exists — re-pick it",
        root.display()
    ))
}

//! The root of its own that a Thread from before Projects may name (#24): a
//! prompt is refused once that folder is gone, never answered from another.
//! Whether it stands is a question for the disk, so it is asked before the
//! prompt is taken, and what else is asked of the Thread waits its turn
//! behind that (`Engine::waits_for`).

use super::*;

impl Engine {
    /// What must be over before a prompt for `thread` is taken: whether the
    /// root it names still stands. None for a Thread that names none.
    pub fn ready_for_prompt(&mut self, thread: ThreadId) -> Option<Receipt> {
        let root = self.threads.get(&thread)?.session_project_root.clone()?;
        let look = self.roots.entry(thread).or_insert_with(|| Receipt::of(move || standing(&root)));
        look.poll().is_none().then(|| look.clone())
    }

    /// Why `thread` takes no prompt, if the root it names is gone: what
    /// `ready_for_prompt` found, or the disk says now to a host with nothing
    /// else to serve.
    pub(super) fn vanished_root(&mut self, thread: ThreadId) -> Option<String> {
        let root = self.threads.get(&thread)?.session_project_root.as_deref()?;
        let looked = self.roots.remove(&thread).and_then(|look| look.poll());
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

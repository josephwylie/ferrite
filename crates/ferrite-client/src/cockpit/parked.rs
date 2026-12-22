//! The Threads not open, as every window lists them (ADR 0026): the rows
//! its Server last published. Nothing here reads a log — on a machine the
//! logs are not here, and on this computer a log read per row held the UI
//! thread for hundreds of milliseconds with a few hundred parked Threads.
//!
//! A Server names what it parked before it has read the rows, so which
//! Threads are parked and what each row says are kept apart.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use ferrite_core::header::{LoadError, ThreadMeta};
use ferrite_core::protocol::{ParkedThread, ServerMessage, Snapshot};
use ferrite_core::ThreadId;

#[derive(Default)]
pub(crate) struct Parked {
    /// By Thread, which is creation order.
    rows: BTreeMap<ThreadId, ParkedThread>,
    /// Every parked Thread, as its Server last named them: with the
    /// Roster, or with the rows. `None` until it has.
    named: Option<BTreeSet<ThreadId>>,
    /// The rows moved since the window last asked.
    changed: bool,
}

impl Parked {
    pub(crate) fn attached(&mut self, snapshot: &Snapshot) {
        self.name(&snapshot.roster.parked);
        if let Some(rows) = &snapshot.parked {
            self.adopt(rows);
        }
    }

    pub(crate) fn receive(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Roster { roster, .. } => self.name(&roster.parked),
            ServerMessage::Parked { threads, .. } => self.adopt(threads),
            _ => {}
        }
    }

    fn name(&mut self, parked: &[ThreadId]) {
        self.named = Some(parked.iter().copied().collect());
    }

    fn adopt(&mut self, rows: &[ParkedThread]) {
        self.rows = rows.iter().map(|row| (row.thread, row.clone())).collect();
        self.named = Some(self.rows.keys().copied().collect());
        self.changed = true;
    }

    /// The window deleted `thread`: its row goes now, not when the Server
    /// next publishes.
    pub(crate) fn forget(&mut self, thread: ThreadId) {
        self.rows.remove(&thread);
        if let Some(named) = &mut self.named {
            named.remove(&thread);
        }
    }

    /// Whether the published rows moved since the last ask.
    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// The parked Threads the Server published, in creation order.
    pub(crate) fn thread_ids(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.rows.keys().copied()
    }

    /// Every parked Thread, its row read or not: `None` until its Server
    /// has said which.
    pub(crate) fn named(&self) -> Option<&BTreeSet<ThreadId>> {
        self.named.as_ref()
    }

    /// Whether `thread` is parked: `None` until its Server has said which
    /// Threads it parked.
    pub(crate) fn has(&self, thread: ThreadId) -> Option<bool> {
        Some(self.named()?.contains(&thread))
    }

    /// A row's meta says no model, effort or summary: the window reads
    /// none of a parked Thread.
    pub(crate) fn peek(&self, thread: ThreadId) -> Result<ThreadMeta, LoadError> {
        let Some((row, Some(provider))) = self.rows.get(&thread).map(|row| (row, row.provider))
        else {
            return Err(unsaid(thread));
        };
        Ok(ThreadMeta {
            snooze: None,
            provider,
            workspace: row
                .workspace
                .as_ref()
                .and_then(|binding| binding.try_into().ok()),
            session_project_root: row.session_project_root.clone(),
            model: None,
            project_id: row.project,
            title: row.title.clone(),
            effort: None,
            owner: row.owner.clone(),
            delegated_from: None,
            request: None,
            cap: None,
            pr_watch: Default::default(),
            delegates: Default::default(),
            summary: None,
        })
    }

    /// When its log was last written, in milliseconds since the epoch on
    /// its Server's clock.
    pub(crate) fn last_used_ms(&self, thread: ThreadId) -> Option<i64> {
        let ms = self.rows.get(&thread)?.last_used_ms?;
        Some(i64::try_from(ms).unwrap_or(i64::MAX))
    }

    /// The first prompt, shortened: what an untitled Thread is called.
    pub(crate) fn prompt_title(&self, thread: ThreadId) -> Option<String> {
        self.rows.get(&thread)?.prompt_title.clone()
    }

    /// Whose a parked Thread is when not the operator's (ADR 0037).
    pub(crate) fn owner(&self, thread: ThreadId) -> Option<ferrite_core::ThreadOwner> {
        self.rows.get(&thread)?.owner.clone()
    }

    /// The turns the Server counted off the log's tail.
    pub(crate) fn turns(&self, thread: ThreadId) -> Option<usize> {
        self.rows.get(&thread)?.turns
    }

    /// The Subagents the Server counted off the log's tail.
    pub(crate) fn subagents(&self, thread: ThreadId) -> Option<usize> {
        self.rows.get(&thread)?.subagents
    }
}

/// What a Thread the Server published no row for says: nothing.
fn unsaid(thread: ThreadId) -> LoadError {
    LoadError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        format!("thread {thread}: the Server did not say"),
    ))
}

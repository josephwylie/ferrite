//! The open Threads a Server's launch lists before it has replayed their
//! logs (ADR 0018), so a window is welcomed without waiting for a replay.

use super::*;

/// An open Thread as its log's header and tail say it, `replaying`: what a
/// window names and orders its row by. How its last turn ended, its Wall
/// card and its changed files are the replay's to say.
pub struct Listed {
    pub(super) state: protocol::ThreadState,
    pub(super) digest: Digest,
}

impl Listed {
    fn read(store: &Store, active: &ActiveAccounts, thread: ThreadId) -> Result<Self, LoadError> {
        let meta = store.peek(thread)?;
        let counts = meta.summary.as_ref();
        let turns = counts.map_or(0, |counts| counts.turns);
        let ms = |at: std::time::SystemTime| {
            let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(since.as_millis() as i64)
        };
        let digest = Digest {
            prompt_title: store
                .peek_first_prompt(thread)?
                .map(|text| title_from_prompt(&text)),
            active_ms: store.last_activity(thread).and_then(ms),
            written_ms: store.last_used(thread).and_then(ms),
            turns,
            subagents: counts.and_then(|counts| counts.subagents).unwrap_or(0),
            model: meta.model.clone(),
            delegated_from: meta.delegated_from,
            watching: meta.pr_watch.watching(false),
            delegating: ferrite_core::delegate::Delegating::of(&meta.delegates),
            ..Digest::default()
        };
        let account = runs_on(meta.provider, meta.model.as_deref(), meta.pin.as_ref(), active);
        let state = protocol::ThreadState {
            thread,
            generation: 0,
            provider: meta.provider,
            project: meta.project_id,
            model: meta.model,
            effort: meta.effort,
            title: meta.title,
            snooze: meta.snooze,
            owner: meta.owner,
            workspace: meta.workspace.as_ref().map(Into::into),
            session_project_root: meta.session_project_root,
            first_prompt_sent: counts.is_some_and(|counts| counts.prompted),
            has_prompt_history: turns > 0,
            starting: false,
            waiting: None,
            working: false,
            tuning: false,
            native_queue_pending: false,
            queued: Vec::new(),
            queue: Vec::new(),
            suggestion: None,
            commands: Vec::new(),
            models: Vec::new(),
            permission_mode: None,
            sandbox: None,
            permission_modes: Vec::new(),
            controls: Vec::new(),
            store_error: None,
            for_draft: false,
            resume_lost: false,
            recovered: Vec::new(),
            wants_listing: false,
            history_errors: Vec::new(),
            titling: false,
            replaying: true,
            account: (&account).into(),
            pin: meta.pin.as_ref().map(Into::into),
        };
        Ok(Self { state, digest })
    }
}

impl Engine {
    /// A parked Thread as a launch lists it, to read on any thread.
    pub fn list_later(&self, thread: ThreadId) -> impl FnOnce() -> Result<Listed, LoadError> + Send + 'static {
        let (store, active) = (self.store.clone(), self.active_accounts.clone());
        move || Listed::read(&store, &active, thread)
    }

    /// `listed` is open: every window lists it, and nothing may be asked of
    /// it until its reopening is taken in (`take_unwatched`) or refused
    /// (`unlist`).
    pub fn list(&mut self, listed: Listed) {
        let thread = listed.state.thread;
        self.listed.insert(thread, listed);
        self.note_open(thread);
    }

    /// A listed Thread's log could not be replayed: it is parked, its open
    /// marker left for the next launch to try again.
    pub fn unlist(&mut self, thread: ThreadId) {
        self.listed.remove(&thread);
        self.open.retain(|open| *open != thread);
    }
}

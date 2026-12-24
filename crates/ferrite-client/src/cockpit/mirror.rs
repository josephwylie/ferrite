//! One open Thread as a window holds it (ADR 0025, ADR 0061): the newest page
//! of its history and whatever older ones its Panes look at, and the Thread's
//! state from its latest `thread` message. What `ThreadView` reads, the window
//! draws.

use std::time::Instant;

use ferrite_core::activity::{Look, Subject};
use ferrite_core::digest::Digest;
use ferrite_core::pane_update::PaneUpdate;
use ferrite_core::protocol::{self, ClientMessage, Follower, ServerMessage, ThreadState, Told};
use ferrite_core::ThreadId;

mod view;
pub use view::ThreadView;
use view::{Facts, HeldDigest};

/// One whose Thread is not open has neither facts nor digest, and only says
/// where the Thread was read, for when it opens again.
#[derive(Default)]
struct Mirror {
    /// Empty while this window does not stream the Thread (ADR 0032).
    follower: Follower,
    facts: Option<Facts>,
    /// What every window reads of the Thread away from its Transcript.
    digest: Option<HeldDigest>,
}

impl Mirror {
    /// Its Thread is not open: closed, or not opened yet by a Server that was
    /// started again.
    fn close(&mut self) {
        self.follower.unwatch();
        (self.facts, self.digest) = (None, None);
    }

    fn is_open(&self) -> bool {
        self.facts.is_some() || self.digest.is_some()
    }

    /// What the Server holds of the Thread, its PR watches (ADR 0046) and
    /// its Delegates (ADR 0047), comes with its digest, never with its
    /// inputs.
    fn server_holds_from_digest(&mut self) {
        if let Some(held) = &self.digest {
            let reader = self.follower.reader_mut();
            reader.set_watching(held.digest.watching.clone());
            reader.set_delegating(held.digest.delegating.clone());
        }
    }
}

/// The open Threads' mirrors, fed from the Engine's messages.
#[derive(Default)]
pub struct Mirrors {
    /// The boot of the Server every mirror's `seq` counts in; `None` for an
    /// Engine in this process. A resume names it, so a Server is never
    /// asked to resume from another boot's `seq`.
    boot: Option<String>,
    threads: std::collections::BTreeMap<ThreadId, Mirror>,
    /// The Threads let go of since the Server was last told.
    unwatched: Vec<ThreadId>,
    /// What changed for each Pane since the window last asked.
    updates: Vec<PaneUpdate>,
    /// Threads that were opened: every Block is new to the Pane.
    restarted: Vec<ThreadId>,
    /// A Session announced other models, or a Thread's model or effort
    /// moved, since the window last asked: an open model picker's ✓.
    models_changed: bool,
}

impl Mirrors {
    /// Attached to a Server on `boot_id`: on the boot the mirrors count in,
    /// a restart that handed the boot on included, they carry on; on any
    /// other they start over, but for where each is read.
    pub fn attached_to(&mut self, boot_id: &str) {
        self.unwatched.clear();
        if self.boot.as_deref() != Some(boot_id) {
            let mut threads = std::mem::take(&mut self.threads);
            threads.values_mut().for_each(Mirror::close);
            *self = Self {
                boot: Some(boot_id.to_owned()),
                threads,
                ..Self::default()
            };
        }
        for mirror in self.threads.values_mut() {
            mirror.follower.attached(true);
        }
    }

    /// Apply one message. `boot` is the Engine's clock zero on this side.
    pub fn receive(&mut self, message: ServerMessage, boot: Instant) {
        match message {
            ServerMessage::Opening { thread, .. }
            | ServerMessage::Answer { thread, .. }
            | ServerMessage::Unread { thread, .. }
            | ServerMessage::Reset { thread, .. }
            | ServerMessage::Input { thread, .. }
            | ServerMessage::ToolDraft { thread, .. } => self.hear(thread, message, boot),
            ServerMessage::Thread { state, .. } => {
                let thread = state.thread;
                let mirror = self.threads.entry(thread).or_default();
                let facts = Facts::from(state);
                self.models_changed |= mirror.facts.as_ref().is_none_or(|before| {
                    (&before.models, &before.model, &before.effort)
                        != (&facts.models, &facts.model, &facts.effort)
                });
                mirror.facts = Some(facts);
                updated(&mut self.updates, thread).activity_changed = true;
            }
            ServerMessage::Digest { thread, digest } => {
                let mirror = self.threads.entry(thread).or_default();
                mirror.digest = Some(HeldDigest::of(digest, boot));
                mirror.server_holds_from_digest();
                updated(&mut self.updates, thread).activity_changed = true;
            }
            ServerMessage::Roster { roster, .. } => {
                self.retain(&roster.open);
            }
            _ => {}
        }
    }

    fn hear(&mut self, thread: ThreadId, message: ServerMessage, boot: Instant) {
        let Some(mirror) = self.threads.get_mut(&thread) else {
            return;
        };
        let was_unread = mirror.follower.unread().is_some();
        let (updates, restarted) = (&mut self.updates, &mut self.restarted);
        mirror.follower.hear(message, boot, &mut |told| match told {
            Told::Opened => restarted.push(thread),
            Told::Changed { update, content } => {
                updated(updates, thread).absorb(update, content);
            }
        });
        if mirror.follower.unread().is_some() != was_unread {
            updated(&mut self.updates, thread).activity_changed = true;
        }
    }

    /// Everything this window has to tell the Server to hold what it streams:
    /// each Thread it watches or let go of, and what it lacks of one.
    pub fn say(&mut self) -> Vec<ClientMessage> {
        let unwatched = self.unwatched.drain(..);
        let mut says: Vec<_> = unwatched.map(|thread| ClientMessage::Unwatch { thread }).collect();
        for (&thread, mirror) in &mut self.threads {
            says.extend(mirror.follower.say(thread, self.boot.as_deref()));
        }
        says
    }

    /// Hold the rows of `subject`, which a Pane shows, until `hide`.
    pub fn show(&mut self, thread: ThreadId, subject: &Subject) {
        if let Some(mirror) = self.threads.get_mut(&thread) {
            mirror.follower.show(subject);
        }
    }

    pub fn hide(&mut self, thread: ThreadId, subject: &Subject) {
        if let Some(mirror) = self.threads.get_mut(&thread) {
            mirror.follower.hide(subject);
        }
    }

    /// A Pane looks elsewhere in `subject` now (`Follower::look`).
    pub fn look(&mut self, thread: ThreadId, subject: &Subject, look: Look) -> bool {
        let mirror = self.threads.get_mut(&thread);
        mirror.is_some_and(|mirror| mirror.follower.look(subject, look))
    }

    /// Ask at once for what of its history could not be read.
    pub fn ask_again(&mut self, thread: ThreadId) {
        if let Some(mirror) = self.threads.get_mut(&thread) {
            mirror.follower.ask_again();
        }
    }

    /// Each mirror's highlighter answers, as the Engine drains its own.
    pub(crate) fn drain_highlights(&mut self) {
        for (&thread, mirror) in &mut self.threads {
            let coloured = mirror.follower.reader_mut().colour();
            updated(&mut self.updates, thread).absorb(coloured, false);
        }
    }

    pub(crate) fn take_models_changed(&mut self) -> bool {
        std::mem::take(&mut self.models_changed)
    }

    /// What changed for each Pane since the last call.
    pub(crate) fn take_updates(&mut self) -> Vec<PaneUpdate> {
        for thread in std::mem::take(&mut self.restarted) {
            if let Some(mirror) = self.threads.get(&thread) {
                let update = updated(&mut self.updates, thread);
                let rows = mirror.follower.reader().rows(&Subject::Main);
                update.dirty = rows.iter().map(|block| block.id).collect();
                update.activity_changed = true;
            }
        }
        std::mem::take(&mut self.updates)
            .into_iter()
            .filter(|update| {
                update.activity_changed || !update.dirty.is_empty() || !update.subjects.is_empty()
            })
            .collect()
    }

    /// Each open Thread's digest, from a Server's snapshot.
    pub(crate) fn attached(&mut self, digests: Option<Vec<protocol::ThreadDigest>>, boot: Instant) {
        for protocol::ThreadDigest { thread, digest } in digests.unwrap_or_default() {
            self.receive(ServerMessage::Digest { thread, digest }, boot);
        }
    }

    /// The Threads whose digest says the Server holds them at work.
    pub(crate) fn at_work(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.threads
            .iter()
            .filter(|(_, mirror)| {
                mirror
                    .digest
                    .as_ref()
                    .is_some_and(|held| held.digest.at_work)
            })
            .map(|(&thread, _)| thread)
    }

    /// Whether this window streams `thread` (`Mirrors::watch_only`).
    #[cfg(test)]
    pub(crate) fn watched(&self, thread: ThreadId) -> bool {
        let mirror = self.threads.get(&thread);
        mirror.is_some_and(|mirror| mirror.follower.is_watching())
    }

    /// Stream only these Threads: the rest let go of their history and
    /// read from their digests.
    pub fn watch_only(&mut self, watched: &[ThreadId]) {
        for &thread in watched {
            self.threads.entry(thread).or_default().follower.watch();
        }
        for (&thread, mirror) in &mut self.threads {
            if mirror.follower.is_watching() && !watched.contains(&thread) {
                mirror.follower.unwatch();
                mirror.server_holds_from_digest();
                self.unwatched.push(thread);
                updated(&mut self.updates, thread).activity_changed = true;
            }
        }
    }

    /// Only these Threads are open.
    pub(crate) fn retain(&mut self, open: &[ThreadId]) {
        let closed = self.threads.iter_mut().filter(|(thread, _)| !open.contains(thread));
        closed.for_each(|(_, mirror)| mirror.close());
    }

    /// The open ones.
    pub(crate) fn threads(&self) -> Vec<ThreadId> {
        let open = self.threads.iter().filter(|(_, mirror)| mirror.is_open());
        open.map(|(&thread, _)| thread).collect()
    }

    /// Whether a Draft's first send is starting this Thread.
    pub(crate) fn for_draft(&self, thread: ThreadId) -> bool {
        self.facts(thread).is_some_and(|facts| facts.for_draft)
    }

    /// Whether some Thread's binding waits on a fresh worktree listing.
    pub(crate) fn wants_listing(&self) -> bool {
        self.threads
            .values()
            .filter_map(|mirror| mirror.facts.as_ref())
            .any(|facts| facts.wants_listing)
    }

    fn facts(&self, thread: ThreadId) -> Option<&Facts> {
        self.threads.get(&thread)?.facts.as_ref()
    }

    pub fn view(&self, thread: ThreadId) -> Option<ThreadView<'_>> {
        let mirror = self.threads.get(&thread)?;
        let opened = mirror.follower.is_opened();
        Some(ThreadView {
            thread,
            history: &mirror.follower,
            facts: mirror.facts.as_ref()?,
            stand_in: mirror.digest.as_ref().filter(|_| !opened),
            digest: mirror.digest.as_ref().map(|held| &held.digest),
        })
    }
}

fn updated(updates: &mut Vec<PaneUpdate>, thread: ThreadId) -> &mut PaneUpdate {
    let index = match updates.iter().position(|update| update.thread == thread) {
        Some(index) => index,
        None => {
            updates.push(PaneUpdate::new(thread));
            updates.len() - 1
        }
    };
    &mut updates[index]
}

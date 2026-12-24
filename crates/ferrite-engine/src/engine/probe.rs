//! What a test in another crate reads and bends of the Engine's insides.
//! The window model's tests (`ferrite-client`) drive a real Engine and
//! need these few seams; nothing else may reach past the Engine's own API.

use super::Engine;
use crate::suggest::Suggestion;
use ferrite_core::ThreadId;

impl Engine {
    pub fn has_session(&self, thread: ThreadId) -> bool {
        self.threads[&thread].session.is_some()
    }

    pub fn generation(&self, thread: ThreadId) -> u64 {
        self.threads[&thread].generation
    }

    pub fn suggestion_revision(&self, thread: ThreadId) -> u64 {
        self.threads[&thread].suggestion_revision
    }

    /// A prediction arriving from the suggester, as its worker sends one.
    pub fn land_suggestion(&self, suggestion: Suggestion) {
        self.suggestions.0.send(suggestion).unwrap();
    }

    /// Report this Thread's next park as refused.
    pub fn refuse_park(&mut self, thread: ThreadId) {
        self.refuse_park.insert(thread);
    }

    /// Make every later write to this Thread's log fail.
    pub fn break_writes(&self, thread: ThreadId) {
        self.threads[&thread].writer.break_writes();
    }
}

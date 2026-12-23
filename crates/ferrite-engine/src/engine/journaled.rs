//! A Thread's Activity and what its windows are still to be told of it.

use super::*;

/// A Thread's Activity, and every input applied to it since the Engine
/// last published: what its clients' mirrors apply, in the same order.
/// Each input's instant is put on the millisecond grid of the Engine's boot,
/// the precision the wire carries, so a mirror applies exactly it.
pub(super) struct Journaled {
    pub(super) activity: Activity,
    /// What each Activity it makes retains: the Store's.
    pub(super) limits: ActivityLimits,
    pub(super) boot: Instant,
    pub(super) applied: Vec<Heard>,
    /// The Activity was replaced since the last publish: mirrors start over.
    pub(super) reset: bool,
    /// What must be on disk before any of `applied` is told.
    pub(super) unsaved: Option<Receipt>,
}

impl Journaled {
    /// A new Activity: its mirrors start from nothing.
    pub(super) fn new(boot: Instant, limits: ActivityLimits) -> Self {
        Self {
            activity: Activity::new(limits),
            limits,
            boot,
            applied: Vec::new(),
            reset: true,
            unsaved: None,
        }
    }

    /// Tell nothing more until `saved` is over: a power cut must not take
    /// back what a window was told.
    pub(super) fn tell_after(&mut self, saved: Receipt) {
        self.unsaved = Some(saved);
    }

    /// Whether what it applied may be told by now.
    pub(super) fn may_tell(&mut self) -> bool {
        self.unsaved.take_if(|saved| saved.poll().is_some());
        self.unsaved.is_none()
    }

    /// Apply `input` and log nothing: what the log says already, or never
    /// keeps. What a Thread hears goes through `Thread::take`.
    pub(super) fn apply_unlogged(&mut self, input: ActivityInput) -> ActivityUpdate {
        self.apply_logged(Heard::unlogged(input))
    }

    /// Apply what a line of the log says already.
    pub(super) fn apply_logged(&mut self, heard: Heard) -> ActivityUpdate {
        let place = heard.place();
        let (input, update) = self.apply(heard.into_input());
        self.tell(Heard::new(place, input));
        update
    }

    /// Apply `input`, at its instant on the grid. Whoever calls this tells
    /// the clients.
    pub(super) fn apply(&mut self, mut input: ActivityInput) -> (ActivityInput, ActivityUpdate) {
        if let ActivityInput::Main { at, .. }
        | ActivityInput::Observe { at, .. }
        | ActivityInput::Connect { at, .. }
        | ActivityInput::Disconnect { at }
        | ActivityInput::Answered { at, .. } = &mut input
        {
            *at = ferrite_core::protocol::instant_at(ferrite_core::protocol::ms_since(*at, self.boot), self.boot);
        }
        let update = self.activity.apply(input.clone());
        (input, update)
    }

    pub(super) fn tell(&mut self, heard: Heard) {
        // The highlighter is each side's own: a mirror drains its own.
        if !matches!(heard.input(), ActivityInput::DrainHighlights) {
            self.applied.push(heard);
        }
    }

    pub(super) fn view(&self) -> ActivityView<'_> {
        self.activity.view()
    }

    /// Forget the Activity without telling the mirrors: a Thread let go to
    /// its digest (`Engine::let_go_unused`).
    pub(super) fn forget(&mut self) {
        self.activity = Activity::new(self.limits);
        self.applied.clear();
        self.reset = false;
    }

    /// What was applied since the last publish is not news: an Activity
    /// read back as every window was already told it (`Engine::hold`).
    pub(super) fn settle(&mut self) {
        self.applied.clear();
    }

    /// A fresh Activity, for a Session that starts the conversation over.
    pub(super) fn replace(&mut self) {
        self.activity = Activity::new(self.limits);
        self.applied.clear();
        self.reset = true;
    }
}

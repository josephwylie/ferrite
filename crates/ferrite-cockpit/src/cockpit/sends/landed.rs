//! What ⌘⏎ goes on to is not sent or answered before the operator could
//! have seen it: the second tap of a double press falls on the Thread the
//! first one opened.

use ferrite_core::activity::DecisionHandle;
use ferrite_core::roster::PaneIdentity;
use std::time::{Duration, Instant};

/// How long it stands before a key acts on it: longer than the second tap
/// of a double press takes, shorter than reading a request.
const UNREAD: Duration = Duration::from_millis(500);

/// What a key acts on: the Pane on screen, and the request it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shown {
    pub(super) pane: PaneIdentity,
    pub(super) request: Option<DecisionHandle>,
}

/// What the last ⌘⏎ went on to, while its Pane is the one on screen.
pub(super) struct Landed {
    on: Shown,
    /// The frame that first drew it.
    since: Option<Instant>,
}

impl Landed {
    pub(super) fn on(on: Shown) -> Self {
        Self { on, since: None }
    }

    /// Once `shown` is on screen: gone with its Pane, and as unseen as at
    /// first when another request came in.
    pub(super) fn follow(self, shown: Option<Shown>) -> Option<Self> {
        let on = shown.filter(|shown| shown.pane == self.on.pane)?;
        let news = on.request.is_some() && on.request != self.on.request;
        Some(Self { on, since: self.since.filter(|_| !news) })
    }

    pub(super) fn drawn(self, now: Instant) -> Self {
        Self { since: self.since.or(Some(now)), ..self }
    }

    pub(super) fn unread(&self, now: Instant) -> bool {
        self.since.is_none_or(|since| now < since + UNREAD)
    }
}

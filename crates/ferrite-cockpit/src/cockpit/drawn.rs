//! How often each part of the window was built on this thread, the frame
//! budgets' measure: each part counts itself where it builds
//! (`ferrite_ui::testing::built`), and these read the counts.

use ferrite_core::roster::PaneIdentity;
use ferrite_ui::testing::builds;

/// How many times the root Cockpit has rendered.
pub(crate) fn cockpit_renders() -> usize {
    builds("cockpit")
}

/// How many times the window has worked out which Threads the nav
/// lists, and in which section.
pub(crate) fn lists() -> usize {
    builds("lists")
}

/// How many times the pump's body has run.
pub(crate) fn pumps() -> usize {
    builds("pumps")
}

/// How many times the view head over the board has been built.
pub(crate) fn head_renders() -> usize {
    builds("head")
}

/// How many times the toasts have read the Notices and the machines'
/// news.
pub(crate) fn hearings() -> usize {
    builds("hearings")
}

/// How many times the toast float has been built.
pub(crate) fn toast_renders() -> usize {
    builds("toasts")
}

/// How many times this Pane's cell has been built.
pub(crate) fn pane_renders(identity: PaneIdentity) -> usize {
    builds(&format!("pane {identity:?}"))
}

/// How many times the nav has been built.
pub(crate) fn nav_renders() -> usize {
    builds("nav")
}

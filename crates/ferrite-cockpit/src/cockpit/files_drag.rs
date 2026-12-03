//! Native files dragged over a Pane: which Pane the drop sheet shows on
//! while the drag lasts. Nothing outlives the drag, and nothing is saved.

use ferrite_core::roster::PaneIdentity;

#[derive(Default)]
pub(super) struct FilesDrag {
    /// The Pane native files were last dragged over. Read only while a drag
    /// is live (`hovered_by_files`), so a drag that leaves the window
    /// leaves no sheet behind.
    files_over: Option<PaneIdentity>,
}

impl FilesDrag {
    /// Native files moved onto `pane` (`over`) or off it. Whether the Pane
    /// they hover changed.
    pub(super) fn files_moved(&mut self, pane: PaneIdentity, over: bool) -> bool {
        let next = match (over, self.files_over) {
            (true, _) => Some(pane),
            (false, Some(current)) if current == pane => None,
            (false, current) => current,
        };
        let changed = self.files_over != next;
        self.files_over = next;
        changed
    }

    /// The files were dropped: they hover no Pane.
    pub(super) fn files_dropped(&mut self) {
        self.files_over = None;
    }

    /// Whether native files hover `pane` right now: the last Pane their
    /// drag moved over, while that drag is still live.
    pub(super) fn hovered_by_files(&self, pane: PaneIdentity, cx: &gpui::App) -> bool {
        cx.has_active_drag() && self.files_over == Some(pane)
    }

    /// The Pane native files were last dragged over.
    #[cfg(test)]
    pub(super) fn files_over(&self) -> Option<PaneIdentity> {
        self.files_over
    }
}

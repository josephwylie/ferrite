//! The tools behind three of the Panel's Surfaces (ADR 0039): Files
//! (`files`, the tree and its editor), Changes (`changes`, the diff) and the
//! Terminal (`terminal`, one shell a Surface). Each is per Thread: a
//! Thread's tools stay as they were left when focus moves away and back.
//! Their chords, ⇧⌘F, ⇧⌘D and ⌘J, open their Surface through the Panel's
//! one door (`upsert_surface`); pressed again they bring the same tab
//! forward. The Terminal keeps its shells, Changes its diffs and Files
//! its trees and editors in views of their own (`TerminalsView`,
//! `ChangesView`, `FilesView`, ADR 0041), each `ferrite-tools`'; `changes`,
//! `files` and `terminal` here are the window's side of them.

use std::collections::HashSet;

use ferrite_core::ThreadKey;

mod changes;
mod files;
pub(in crate::cockpit) mod remote_files;
mod terminal;

use super::surfaces::SurfaceId;
use super::*;

/// The window's side of its tools: the views that keep them, and what it
/// notes for them.
pub(crate) struct Tools {
    /// Every Thread's Files: its tree, editor tabs and their unsaved edits.
    pub(super) files: Entity<FilesView>,
    /// Every Thread's shells.
    pub(super) terminals: Entity<ferrite_tools::terminal::TerminalsView>,
    /// Every diff read: a Thread's Changes and each pull request's Code.
    pub(super) changes: Entity<ferrite_tools::changes::ChangesView>,
    /// Threads whose agent worked since the last sweep, so their checkout
    /// may have changed (`follow_workspace`).
    worked: HashSet<ThreadKey>,
}

impl Tools {
    pub(super) fn new(
        files: Entity<FilesView>,
        terminals: Entity<ferrite_tools::terminal::TerminalsView>,
        changes: Entity<ferrite_tools::changes::ChangesView>,
    ) -> Self {
        Self {
            files,
            terminals,
            changes,
            worked: HashSet::new(),
        }
    }

    /// Note that the agent of each of these Threads worked this frame.
    pub(super) fn note_work(&mut self, frame: &[ferrite_client::cockpit::PaneUpdate]) {
        self.worked.extend(frame.iter().map(|update| update.thread));
    }

    /// Every Thread `keep` refuses takes its tools with it: its Files and
    /// each diff read for it.
    pub(super) fn forget(&mut self, keep: impl Fn(ThreadKey) -> bool, cx: &mut gpui::App) {
        self.files.update(cx, |files, cx| files.forget(|thread| keep(thread), cx));
        self.changes.update(cx, |changes, _| changes.forget(&keep));
        self.worked.retain(|thread| keep(*thread));
    }

    /// How many of `thread`'s tools are held: its Files, and each diff read
    /// for it.
    #[cfg(test)]
    pub(super) fn held_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> usize {
        usize::from(self.files.read(cx).holds(thread)) + self.changes.read(cx).held(thread)
    }
}

gpui::actions!(cockpit, [ToggleTerminal, ToggleChanges, ToggleFiles, ToggleFileTree, GoToFile]);

#[cfg(test)]
pub(crate) use ferrite_tools::files::{Editor, FileSaveState as SaveState, FileStatus, AUTO_SAVE_AFTER};
pub(crate) use ferrite_tools::files::{FilesView, Sub as FilesSub, Verb as FilesVerb, WorkingSets};

impl CockpitView {
    /// Whether the shown shell or diff has the keyboard. The focus pump
    /// (`render`'s) leaves it there, else a press on a line would hand it
    /// back to the Composer the next frame.
    pub(super) fn tool_holds_focus(&self, window: &gpui::Window, cx: &gpui::App) -> bool {
        self.terminal_holds_focus(window, cx) || self.diff_holds_focus(window, cx)
    }

    /// Whether the diff shown, or a field of it, has the keyboard.
    pub(super) fn diff_holds_focus(&self, window: &gpui::Window, cx: &gpui::App) -> bool {
        self.shown_diff(cx).is_some_and(|diff| self.tools.changes.read(cx).holds_focus(diff, window, cx))
    }

    /// The diff the Panel shows: a Thread's Changes, or a pull request's Code.
    pub(super) fn shown_diff(&self, cx: &gpui::App) -> Option<ferrite_tools::changes::Diff> {
        use ferrite_tools::changes::Diff;
        let changes = self.shown_changes(cx).map(Diff::Changes);
        changes.or_else(|| self.shown_code(cx).map(Diff::PullRequest))
    }

    /// What may have changed in a checkout since the last call shows: the
    /// Changes in view, whoever changed it, and what the agents that worked
    /// did in theirs. The Changes are read again only if the checkout moved
    /// (`look_at_changes`; after each such work, from a Server that cannot
    /// tell), and each Files buffer that holds no edits of its own takes its
    /// file's new text.
    pub(super) fn follow_workspace(&mut self, cx: &mut Context<Self>) {
        let worked = std::mem::take(&mut self.tools.worked);
        for thread in &worked {
            let diff = ferrite_tools::changes::Diff::Changes(*thread);
            let changes = self.tools.changes.read(cx);
            if changes.holds(diff) && !changes.follows(diff) {
                self.read_diff(diff, true, cx);
            }
            self.tools.files.update(cx, |files, cx| files.follow_disk(*thread, cx));
        }
        let shown = self.shown_changes(cx).filter(|thread| !worked.contains(thread));
        for thread in worked.into_iter().chain(shown) {
            self.look_at_changes(thread, cx);
        }
        self.follow_comments(cx);
    }

    /// Read again the files that the review comments waiting in a prompt are
    /// on: each is sent at where its lines stand, also while no diff shows it.
    fn follow_comments(&mut self, cx: &mut Context<Self>) {
        use ferrite_reviewr::model::{Rev, Side};
        let mut waiting = Vec::new();
        for pane in &self.panes {
            let composer = pane.read(cx).composer.clone();
            let comments = composer.read(cx).review_comments().iter();
            let files: std::collections::BTreeSet<String> = comments
                .filter(|comment| comment.side == Side::New && comment.rev == Rev::Worktree)
                .map(|comment| comment.file.clone())
                .collect();
            let Some(thread) = pane.thread().filter(|_| !files.is_empty()) else {
                continue;
            };
            if let Some(root) = self.thread_path(thread, cx) {
                waiting.extend(files.into_iter().map(|file| (thread, root.clone(), file, composer.downgrade())));
            }
        }
        for (thread, root, file, composer) in waiting {
            let text = self
                .cockpit
                .update(cx, |cockpit, _| cockpit.read_review_file(thread.machine(), &root, &file));
            cx.spawn(async move |_, cx| {
                if let Ok(text) = ferrite_ui::answer::answered(text, cx).await {
                    composer
                        .update(cx, |composer, cx| composer.follow_review(&file, Side::New, &text.into(), cx))
                        .ok();
                }
            })
            .detach();
        }
    }

    /// The Thread whose Changes the Panel shows.
    fn shown_changes(&self, cx: &gpui::App) -> Option<ThreadKey> {
        let index = self.panel_pane(cx)?;
        let shown = self.shown_surface(index, cx)? == SurfaceId::Changes;
        self.panes[index].thread().filter(|_| shown)
    }

    /// ⌘J: the focused Thread's last shell brought forward, or its first
    /// started.
    pub(super) fn toggle_terminal(&mut self, _: Keyed, _: &ToggleTerminal, _: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.board_thread(cx) else {
            return;
        };
        if self.opener_unavailable(thread, panel::Opener::Terminal, cx).is_some() {
            return;
        }
        let open = self
            .panel
            .surfaces
            .get(thread)
            .and_then(|state| {
                state
                    .tabs
                    .iter()
                    .rev()
                    .find(|id| matches!(id, SurfaceId::Terminal(_)))
                    .cloned()
            });
        match open {
            Some(id) => {
                self.upsert_surface(thread, id, cx);
                self.tools.terminals.update(cx, |terminals, _| terminals.want_focus());
            }
            None => self.new_terminal_surface(thread, cx),
        }
    }

    /// ⇧⌘D.
    pub(super) fn toggle_changes(&mut self, _: Keyed, _: &ToggleChanges, _: &mut Window, cx: &mut Context<Self>) {
        self.open_tool_surface(panel::Opener::Changes, cx);
    }

    /// ⇧⌘F.
    pub(super) fn toggle_files(&mut self, _: Keyed, _: &ToggleFiles, _: &mut Window, cx: &mut Context<Self>) {
        self.open_tool_surface(panel::Opener::Files, cx);
    }

    fn open_tool_surface(&mut self, opener: panel::Opener, cx: &mut Context<Self>) {
        if let Some(thread) = self.board_thread(cx) {
            self.run_opener(thread, opener, cx);
        }
    }

    pub(super) fn toggle_file_tree_action(&mut self, _: Keyed, _: &ToggleFileTree, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.board_thread(cx) {
            self.tools.files
                .update(cx, |files, cx| files.run_verb(thread, FilesVerb::ToggleTree, cx));
        }
    }

    pub(super) fn go_to_file_action(&mut self, _: Keyed, _: &GoToFile, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.board_thread(cx) {
            self.go_to_file(thread, window, cx);
        }
    }
}

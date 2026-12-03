//! The empty board's side in the window: whether it shows, the Threads
//! used last it lists and what a press on one does. Its drawing is
//! `ferrite_nav::empty_board`'s. With it, the board with no environment.

use ferrite_nav::empty_board::RecentRow;

use super::*;

impl CockpitView {
    /// Whether the empty board is what the board draws this frame.
    pub(super) fn empty_board_shown(&self, cx: &gpui::App) -> bool {
        self.visible_indices(cx).is_empty()
    }

    /// The empty board over the `EMPTY_RECENT_MAX` Threads used last, open
    /// or parked, newest first (R13).
    pub(super) fn empty_board(&self, cx: &mut Context<Self>) -> Div {
        let now = ferrite_core::clock::system_time();
        let mut recent: Vec<ThreadKey> = self.cockpit.read(cx).threads();
        let side_chat = self.panel.side_chat.read(cx);
        recent.retain(|thread| !side_chat.owns(*thread));
        for thread in self.parked_threads(cx) {
            if !recent.contains(&thread) {
                recent.push(thread);
            }
        }
        recent.sort_by_key(|thread| std::cmp::Reverse(self.last_used(*thread)));
        recent.truncate(ferrite_ui::theme::EMPTY_RECENT_MAX);
        let recent = recent
            .into_iter()
            .map(|thread| {
                // Its age is the one its sidebar row reads: its last
                // activity, a parked Thread's too.
                let nav::ThreadRow { name, project, activity_at, .. } = self.thread_row(thread, cx);
                RecentRow {
                    thread,
                    name,
                    project,
                    age: activity_at
                        .or_else(|| self.facts.last_used(thread))
                        .map(|at| ferrite_ui::age::since_label(at, now)),
                }
            })
            .collect();
        let open = cx.listener(|view, thread: &ThreadKey, _, cx| view.open_recent(*thread, cx));
        ferrite_nav::empty_board::empty_board(recent, open, cx)
    }

    /// A recent Thread pressed on the empty board: focused where a Pane
    /// shows it, brought back where none does.
    fn open_recent(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        if self.pane_for(thread).is_some() {
            self.focus_thread(thread, cx);
        } else {
            self.revive_thread(thread, cx);
        }
    }

    pub(super) fn no_environment(&self, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::*;
        div()
            .debug_selector(|| "no-environment".into())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(S6))
            .px(px(S6 + S4))
            .child(
                div()
                    .text_size(px(T_2XL))
                    .text_color(rgb(TEXT))
                    .child("No environment enabled"),
            )
            .child(
                div()
                    .text_size(px(T_LG))
                    .text_color(rgb(TEXT_2))
                    .child("Add a remote environment or turn on Local in Connections."),
            )
            .child(
                ferrite_ui::components::text_button(
                    "no-environment-connections",
                    ferrite_ui::components::ButtonKind::Plain,
                    "Open Connections",
                    false,
                    cx,
                )
                    .debug_selector(|| "no-environment-connections".into())
                    .on_click(cx.listener(|view, _, _, cx| view.open_connections(cx))),
            )
    }
}

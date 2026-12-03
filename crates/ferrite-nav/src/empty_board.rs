//! The board with nothing on it (F-13): the home, the prototype's empty
//! board. Its `.empty` centre (`pane::start_block`) asks `What should we
//! work on?` over the Threads used last (R13), a row each that opens it.
//! ⌘N, ⌘⇧N and ⌘K start work from anywhere, so the home lists no ways to
//! start of its own.
//!
//! It holds no state: the window says which Threads were used last and
//! what a press on one does.

use ferrite_core::ThreadKey;
use ferrite_pane::pane::{in_column, start_block, Hero};
use ferrite_ui::components;
use ferrite_ui::icons;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, App, Div, SharedString, Window};

/// A Thread used lately: its name, its Project and how long since.
pub struct RecentRow {
    pub thread: ThreadKey,
    pub name: SharedString,
    pub project: Option<SharedString>,
    pub age: Option<SharedString>,
}

/// The empty board over `recent`, newest first; a press on a row asks
/// `open` for its Thread.
pub fn empty_board(
    recent: Vec<RecentRow>,
    open: impl Fn(&ThreadKey, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let open = std::rc::Rc::new(open);
    let rows = div().flex().flex_col().gap(px(HAIRLINE_W)).children(
        recent.into_iter().map(|row| {
            let open = open.clone();
            let thread = row.thread;
            recent_row(row, cx).on_click(move |_, window, cx| open(&thread, window, cx))
        }),
    );
    div()
        .debug_selector(|| "empty-board".into())
        .flex_1()
        .flex()
        .flex_col()
        .min_w_0()
        // The rows stand in the Composer's column, over its `S5` foot.
        .child(start_block(Hero::Scratch, Some(in_column(rows).pb(px(S5)).into_any_element())).under_head())
}

/// A recent Thread's row, the prototype's `.nrow` (`components::row_button`):
/// the clock, its name in `TEXT`, then its Project and its age, `AGE_W`
/// wide at the right, in `TEXT_3`.
fn recent_row(row: RecentRow, cx: &App) -> gpui::component::button::Button {
    let RecentRow {
        thread,
        name,
        project,
        age,
    } = row;
    let selector = format!("empty-board-recent-{}", thread.thread().get());
    let content = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(S4))
        .child(icons::icon(icons::CLOCK_FACE, ICON_SM, TEXT_2))
        .child(div().flex_1().min_w_0().truncate().text_color(rgb(TEXT)).child(name))
        .children(project.map(|project| div().flex_shrink_0().text_color(rgb(TEXT_3)).child(project)))
        .child(
            div()
                .flex_shrink_0()
                .w(px(AGE_W))
                .text_right()
                .text_color(rgb(TEXT_3))
                .children(age),
        );
    components::row_button(SharedString::from(selector.clone()), content, false, cx)
        .debug_selector(move || selector.clone())
}

#[cfg(test)]
mod tests;

//! A list row of two lines, the prototype's `.prrow`: the list row
//! (`components::row_button`) `ROW_TALL` high, its status mark's slot
//! (`status_mark`), then its title, 13/500 in `TEXT`, over a line of what
//! it is, 12px in `TEXT_3`, each cut at the row's end. A pull request
//! and an archived Task are each one.

use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{div, px, rgb, App, ElementId, SharedString};

use crate::components::row_button;
use crate::status_mark::{status_mark, Mark};
use crate::theme::*;

/// The row: `mark` in its slot (empty for none), `title` over `meta`;
/// `selected` stands in the pointer's fill.
pub fn two_line_row(
    id: impl Into<ElementId>,
    mark: Option<Mark>,
    title: impl Into<SharedString>,
    meta: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> Button {
    let lines = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .truncate()
                .font_weight(W_LABEL)
                .line_height(px(LH_MD))
                .text_color(rgb(TEXT))
                .child(title.into()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(T_SM))
                .line_height(px(LH_SM))
                .text_color(rgb(TEXT_3))
                .child(meta.into()),
        );
    let content = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(S4))
        .child(status_mark(mark))
        .child(lines);
    row_button(id, content, selected, cx).h(px(ROW_TALL))
}

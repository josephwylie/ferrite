//! Rows of two lines and the groups they stand in.
//!
//! - **`two_line_row`**, the prototype's `.prrow`: the list row
//!   (`components::row_button`) `ROW_TALL` high, its status mark's slot
//!   (`status_mark`), then its title, 13/500 in `TEXT`, over a line of what
//!   it is, 12px in `TEXT_3`, each cut at the row's end. A pull request and
//!   an archived Task are each one.
//! - **`group_head`** and **`group_row`**, the prototype's `.gh` and `.gr`:
//!   a group's name and count, then its rows, each its mark over the top of
//!   a line and what it is under that. A pull request's checks and
//!   comments are groups.

use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{div, px, rgb, App, Div, ElementId, SharedString};

use crate::components::{blended, row_button, tabular};
use crate::motion;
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

/// A group's head, the prototype's `.gh`: its `name`, then its `count` in
/// tabular figures, `S3` apart, `ROW` high and `S4` in, `T_MD` `W_LABEL`
/// in `TEXT_3`.
pub fn group_head(name: impl Into<SharedString>, count: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S3))
        .h(px(ROW))
        .px(px(S4))
        .text_size(px(T_MD))
        .font_weight(W_LABEL)
        .text_color(rgb(TEXT_3))
        .child(name.into())
        .child(tabular(div()).child(count.into()))
}

/// A group's row that presses, the prototype's `.gr`: `mark` in its slot
/// beside `line` (`T_MD` on `LH_MD` in `TEXT`), `S4` apart, over `meta`
/// (`T_SM` on `LH_SM` in `TEXT_3`, `S1` under it), each cut at the row's
/// end, inside `S3` and `S4` at `R_CARD`: `ROW_TALL` in all. Under the
/// pointer a `HOVER` fill over `motion::HOVER_ROW`, its ink unchanged; it
/// takes no press scale.
pub fn group_row(
    id: impl Into<ElementId>,
    mark: Option<Mark>,
    line: impl Into<SharedString>,
    meta: impl Into<SharedString>,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let ground = motion::mix(TRANSPARENT.into(), HOVER.into(), motion::hover_t(&key));
    let lines = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().line_height(px(LH_MD)).child(line.into()))
        .child(
            div()
                .mt(px(S1))
                .truncate()
                .text_size(px(T_SM))
                .line_height(px(LH_SM))
                .text_color(rgb(TEXT_3))
                .child(meta.into()),
        );
    blended(id, ground, ground, rgb(TEXT).into(), cx)
        .on_hover(motion::hover_row(key))
        .w_full()
        .h_auto()
        .px(px(S4))
        .py(px(S3))
        .rounded(px(R_CARD))
        .font_weight(W_BODY)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap(px(S4))
                .text_size(px(T_MD))
                .child(status_mark(mark))
                .child(lines),
        )
}

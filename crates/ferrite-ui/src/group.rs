//! A side panel's list, the prototype's `.groups`: named groups (`.gh`),
//! each over its two-line rows (`.gr`). The Overview's sections, the
//! Background tab's Running and Finished, a pull request's Checks and
//! Comments are all one of these. A file's row in Changes and in the Files
//! tree is the prototype's `.frow` (`file_row`).

use gpui::component::button::{Button, ButtonVariants};
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, Div, ElementId, SharedString};

use crate::status_mark::{status_mark, Mark};
use crate::theme::*;
use crate::{components, motion, pointer};

/// The list: its groups `S4` apart (the prototype's 2px gap and a head's
/// 6px above it), `S4` in from the column's sides and foot.
pub fn groups() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S4))
        .px(px(S4))
        .pb(px(S4))
}

/// A group, selected as `id` and its head as `{id}-head`: the head, then
/// the caller's rows `S1` apart. The head is `name` and, after it, `count`
/// when there is one: `ROW` high, `S4` in, 13/500 `TEXT_3`.
pub fn group(id: &'static str, name: impl Into<SharedString>, count: Option<String>) -> Div {
    div().debug_selector(move || id.into()).flex().flex_col().gap(px(S1)).child(
        div()
            .debug_selector(move || format!("{id}-head"))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S3))
            .h(px(ROW))
            .px(px(S4))
            .text_size(px(T_MD))
            .line_height(px(LH_MD))
            .font_weight(W_LABEL)
            .text_color(rgb(TEXT_3))
            .child(name.into())
            .children(count.map(|count| components::tabular(div()).child(count))),
    )
}

/// A row's height: two lines, `S1` apart, `S3` above and below.
pub const ROW_H: f32 = S3 + LH_MD + S1 + LH_SM + S3;

/// A group's row: `mark` in its slot by the first line, `title` in 13
/// `TEXT` over `sub` in 12 `TEXT_3`, both cut at the row's end, `S4`
/// either side at `R_CARD`; `HOVER` under the pointer over
/// `motion::HOVER_ROW`. A tab stop; the caller adds the press.
pub fn group_row(
    id: impl Into<ElementId>,
    mark: Option<Mark>,
    title: impl IntoElement,
    sub: impl IntoElement,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = pointer::hover_key(&id);
    let ground = motion::hover_blend(&key, TRANSPARENT.into(), HOVER.into());
    components::button(id)
        .custom(pointer::button_variant(ground, rgb(TEXT).into(), ground, cx))
        .when(ground.a > 0.0, |row| row.bg(ground))
        .on_hover(motion::hover_row(key))
        .tab_stop(true)
        .w_full()
        .h(px(ROW_H))
        .px(px(S4))
        .py(px(S3))
        .rounded(px(R_CARD))
        .font_weight(W_BODY)
        .child(
            div()
                .flex()
                .size_full()
                .min_w_0()
                .gap(px(S4))
                .child(status_mark(mark))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(S1))
                        .child(
                            div()
                                .h(px(LH_MD))
                                .truncate()
                                .text_size(px(T_MD))
                                .line_height(px(LH_MD))
                                .text_color(rgb(TEXT))
                                .child(title),
                        )
                        .child(
                            div()
                                .h(px(LH_SM))
                                .truncate()
                                .text_size(px(T_SM))
                                .line_height(px(LH_SM))
                                .text_color(rgb(TEXT_3))
                                .child(sub),
                        ),
                ),
        )
}

/// A file's row, the prototype's `.frow`: `ROW` high, `S6` either side,
/// its `parts` (a chevron, the path, the counts) `S4` apart, Geist Mono 12
/// in `TEXT_2`; `HOVER` under the pointer over `motion::HOVER_ROW`. `open`
/// (a file shown under its row) inks it `TEXT`; `selected` stands on `SEL`
/// in `TEXT`. A tab stop; the caller adds the press.
pub fn file_row(
    id: impl Into<ElementId>,
    open: bool,
    selected: bool,
    parts: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = pointer::hover_key(&id);
    let ground = if selected {
        SEL.into()
    } else {
        motion::hover_blend(&key, TRANSPARENT.into(), HOVER.into())
    };
    let ink = if open || selected { TEXT } else { TEXT_2 };
    components::button(id)
        .custom(pointer::button_variant(ground, rgb(ink).into(), ground, cx))
        .when(ground.a > 0.0, |row| row.bg(ground))
        .on_hover(motion::hover_row(key))
        .tab_stop(true)
        .w_full()
        .h(px(ROW))
        .px(px(S6))
        .text_color(rgb(ink))
        .child(
            // The kit lays a button's children in a face of its own, at its
            // own size and spacing: the parts carry the row's.
            div()
                .flex()
                .items_center()
                .size_full()
                .min_w_0()
                .gap(px(S4))
                .font_family(FONT_CODE)
                .font_weight(W_BODY)
                .text_size(px(T_SM))
                .children(parts),
        )
}

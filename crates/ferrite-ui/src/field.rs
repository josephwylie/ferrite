//! A field on a sheet, the prototype's text field (`.citepop input`): its
//! label over a `CTL` box at `R_CTL` on a `HOVER` fill, `S4` in, that holds
//! a live editor in 12px words, one row high or three for prose.

use gpui::prelude::*;
use gpui::{div, px, rgb, Div, SharedString};

use crate::components;
use crate::theme::*;

/// A one-line field whose value follows `prefix`, drawn in the box before
/// it in `TEXT_2` and cut from its start: a name in the folder the
/// prefix names.
pub fn prefixed_field(
    label: SharedString,
    prefix: SharedString,
    editor: impl IntoElement,
    focused: bool,
    focused_selector: &'static str,
) -> Div {
    field(
        label,
        editor,
        focused,
        focused_selector,
        false,
        Some(prefix),
    )
}

/// A path shown rather than typed, in a field's box with no label: the
/// folder it is in as `prefix` in `TEXT_2`, cut from its start, then
/// `name` in `TEXT`, and `action` at the box's end.
pub fn shown_path(prefix: SharedString, name: SharedString, action: impl IntoElement) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(S4))
        .h(px(CTL))
        .pl(px(S4))
        .pr(px(S2))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .text_size(px(T_SM))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(
                    components::text_ui()
                        .flex_shrink_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis_start()
                        .text_color(rgb(TEXT_2))
                        .child(prefix),
                )
                .child(components::text_ui().flex_shrink_0().child(name)),
        )
        .child(div().flex_shrink_0().child(action))
}

/// A one-line field: its label over the field's box, `CTL` high, the
/// box named `focused_selector` while the keyboard is in it. The caret
/// alone says so, as the prototype's field draws no focus ring.
pub fn text_field(
    label: SharedString,
    editor: impl IntoElement,
    focused: bool,
    focused_selector: &'static str,
) -> Div {
    field(label, editor, focused, focused_selector, false, None)
}

/// A field for prose: three lines tall at rest, growing with what is
/// written (to the Composer's own row limit, then it scrolls).
pub fn text_area(
    label: SharedString,
    editor: impl IntoElement,
    focused: bool,
    focused_selector: &'static str,
) -> Div {
    field(label, editor, focused, focused_selector, true, None)
}

/// A text area's least height: three lines and its padding.
const AREA_MIN_H: f32 = 3.0 * LH_LG + 2.0 * S3;

fn field(
    label: SharedString,
    editor: impl IntoElement,
    focused: bool,
    focused_selector: &'static str,
    area: bool,
    prefix: Option<SharedString>,
) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(components::section_label(label).pb(px(0.)))
        .child(
            div()
                .flex()
                .map(|field| {
                    if area {
                        field.items_start().min_h(px(AREA_MIN_H)).py(px(S3))
                    } else {
                        field.items_center().h(px(CTL))
                    }
                })
                .flex_shrink_0()
                .px(px(S4))
                .rounded(px(R_CTL))
                .bg(HOVER)
                .text_size(px(T_SM))
                .when(focused, |field| {
                    field.debug_selector(|| focused_selector.into())
                })
                .children(prefix.map(|prefix| {
                    components::text_ui()
                        .flex_shrink_1()
                        .min_w_0()
                        .max_w(gpui::relative(0.7))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                        .text_color(rgb(TEXT_2))
                        .child(prefix)
                }))
                .child(div().min_w(px(8.0 * CH)).flex_1().child(editor)),
        )
}

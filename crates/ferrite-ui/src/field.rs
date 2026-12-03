//! A field on a sheet, the prototype's text field (`.citepop input`): its
//! label over a `CTL` box at `R_CTL` on a `HOVER` fill, `S4` in, that holds
//! a live editor in 12px words, one row high or three for prose; and the
//! same box in a title's place while it is renamed (`in_place`). What to
//! type goes in the box as a hint (`hinted`, the input's `::placeholder`);
//! a field the place already names drops the label (`search_field`).

use gpui::prelude::*;
use gpui::{div, px, rgb, Div, SharedString};

use crate::components;
use crate::icons;
use crate::theme::*;

/// A live line and, while it is `empty`, its `hint` behind it in `TEXT_3`
/// (the prototype's `::placeholder`), so the caret stands at the hint's
/// start. The editor of any field, or a line of a caller's own.
pub fn hinted(line: impl IntoElement, hint: impl Into<SharedString>, empty: bool) -> Div {
    let hint = hint.into();
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .children(empty.then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(rgb(TEXT_3))
                .child(hint)
        }))
        .child(line)
}

/// A field with no label (the prototype's `.nav-search .field`): the
/// search glyph `S3` before the line, its `hint` inside while it is
/// `empty`, in the field's `CTL` box.
pub fn search_field(
    hint: impl Into<SharedString>,
    editor: impl IntoElement,
    empty: bool,
    focused: bool,
    focused_selector: &'static str,
) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S3))
        .h(px(CTL))
        .px(px(S4))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .text_size(px(T_SM))
        .when(focused, |field| {
            field.debug_selector(|| focused_selector.into())
        })
        .child(icons::icon(icons::SEARCH, ICON_SM, TEXT_3))
        .child(hinted(editor, hint, empty))
}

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

/// A field in a title's place, renaming it: the field's box with no
/// label, `CTL` high at `R_CTL` on `HOVER`, its well hung `hang` (the gap
/// the title keeps before it) out past the title's left edge and padded
/// back by as much, so the words being edited sit exactly where the
/// title's did, in the title's own face. The caret alone says the
/// keyboard is in it.
pub fn in_place(editor: impl IntoElement, hang: f32) -> Div {
    div()
        .debug_selector(|| "rename-field".into())
        .flex()
        .items_center()
        .flex_1()
        .min_w_0()
        .h(px(CTL))
        .ml(px(-hang))
        .px(px(hang))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .child(div().flex_1().min_w_0().child(editor))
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

/// A control under its label, set as a field's box sits under its own:
/// a chooser on a sheet among its fields.
pub fn labelled(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(components::section_label(label).pb(px(0.)))
        .child(control)
}

fn field(
    label: SharedString,
    editor: impl IntoElement,
    focused: bool,
    focused_selector: &'static str,
    area: bool,
    prefix: Option<SharedString>,
) -> Div {
    labelled(
        label,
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

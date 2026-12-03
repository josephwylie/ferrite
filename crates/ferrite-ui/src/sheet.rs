//! Ferrite's sheets: the modal recipe Settings, the Project editor and the
//! image preview share. The Settings sheet's rules live in `theme.rs`
//! (`Settings sheet`, WP-E).
//!
//! **The sheet recipe**, the prototype's `.sheet`: a `VEIL` over the
//! Cockpit; the sheet is `SURFACE` at sheet size, radius `R_PANE`, the
//! `lift`; a `MODAL_HEAD_H` head (the title in `TEXT` at `W_LABEL` and the
//! one close control, `×` with the tooltip `Close esc`) over a `LINE`; a
//! scrolling body; a footer pinned under a `LINE`. Inside: rows and rules,
//! words for controls.

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, Div, SharedString, Stateful};

use gpui::component::button::Button;

use crate::components;
use crate::icons;
use crate::theme::*;

/// A sheet as its owner draws it, for the Cockpit's one sheet host to lay
/// over the veil: the card, and what floats above the card and the veil
/// both (Settings' connection form).
pub struct Drawn {
    pub card: Stateful<Div>,
    pub above: Option<AnyElement>,
}

/// The dim veil over the Cockpit while a sheet is up: a press on it
/// closes the sheet (the Cockpit's sheet host wires that). It covers selectable
/// transcript text, so it owns the neutral cursor outside the sheet too.
pub fn veil() -> Div {
    components::veil().cursor_default()
}

/// Where a sheet that went fades out with its veil (`motion::veil_out`,
/// `motion::dialog_out`): the veil's box, answering no pointer.
pub fn leaving_veil() -> Div {
    components::veil_frame()
}

/// A modal sheet, `width` × `height` at most `MODAL_VIEWPORT_FRACTION` of
/// the window: the float at sheet size. Its definite height is what lets
/// the body scroll.
pub fn sheet(width: f32, height: f32) -> Div {
    sheet_frame(width)
        .h(px(height))
        .max_h(gpui::relative(MODAL_VIEWPORT_FRACTION))
}

/// `sheet` sized to its content, up to `max_height`: a short form draws a
/// short sheet; past the cap its body scrolls.
pub fn sheet_fit(width: f32, max_height: f32) -> Div {
    sheet_frame(width).max_h(px(max_height))
}

/// A dialog, the prototype's `.palette`: `width` on `FLOAT` (a sheet is
/// on `SURFACE`), otherwise the sheet's frame. It holds what it holds;
/// the caller caps its height.
pub fn dialog(width: f32) -> Div {
    frame(width, FLOAT)
}

fn sheet_frame(width: f32) -> Div {
    frame(width, SURFACE)
}

/// `width` at most `MODAL_VIEWPORT_FRACTION` of the window on `ground`,
/// radius `R_PANE`, clipped to it, the `lift` (its `LINE_2` ring and drop)
/// outside the box.
fn frame(width: f32, ground: u32) -> Div {
    components::text_ui()
        .flex()
        .flex_col()
        .w(px(width))
        .max_w(gpui::relative(MODAL_VIEWPORT_FRACTION))
        .overflow_hidden()
        .rounded(px(R_PANE))
        .bg(rgb(ground))
        .shadow(components::lift())
}

/// A sheet's head: its title, then the close button, over a `LINE`.
/// The close button's tooltip names `esc`; no keycap repeats it.
pub fn sheet_head(title: impl Into<SharedString>, close: impl IntoElement) -> Div {
    head(
        div()
            .min_w_0()
            .flex_1()
            .truncate()
            .font_weight(W_LABEL)
            .text_color(rgb(TEXT))
            .child(title.into()),
        close,
    )
}

/// `sheet_head` with `mark` before its title, `S4` apart: what the
/// sheet tells of at a glance, a finish's check.
pub fn sheet_head_marked(mark: impl IntoElement, title: impl Into<SharedString>, close: impl IntoElement) -> Div {
    head(
        div()
            .flex()
            .items_center()
            .gap(px(S4))
            .min_w_0()
            .flex_1()
            .child(mark)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(W_LABEL)
                    .text_color(rgb(TEXT))
                    .child(title.into()),
            ),
        close,
    )
}

fn head(title: Div, close: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(MODAL_GAP))
        .h(px(MODAL_HEAD_H))
        .pl(px(S6))
        .pr(px(S2))
        .child(title)
        // The kit button's own tooltip takes only a string; the chord
        // suffix rides a wrapper, as on every keyed control.
        .child(
            div()
                .id("sheet-close-tip")
                .flex_shrink_0()
                .tooltip(crate::menu::action_tooltip("Close", "cockpit::Interrupt"))
                .child(close),
        )
        .border_b_1()
        .border_color(LINE)
}

/// A sheet's close button, the one close control on every sheet: the
/// shared icon button's close. `sheet_head` gives it its tooltip, `Close`
/// with `esc` (esc closes it too); `label` is the longer name a screen
/// reader hears.
pub fn sheet_close(id: &'static str, label: &'static str, cx: &App) -> Button {
    components::icon_button(id, icons::CLOSE, components::IconSize::Standard, label, cx)
}

/// The pinned footer under a `LINE`: secondary actions left, the
/// completing action right. It never scrolls with the body.
pub fn sheet_footer(left: impl IntoElement, right: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(MODAL_GAP))
        .px(px(S6))
        .py(px(MODAL_GAP))
        .border_t_1()
        .border_color(LINE)
        .child(left)
        .child(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sheet is the prototype's `.sheet` — `SURFACE`, radius `R_PANE`,
    /// the `lift` and no border of its own — over the veil.
    #[test]
    fn the_sheet_is_the_float_over_the_veil() {
        let mut drawn = sheet(SETTINGS_W, SETTINGS_H);
        let style = drawn.style();
        assert_eq!(style.background, Some(rgb(SURFACE).into()));
        assert_eq!(style.border_color, None);
        assert_eq!(style.box_shadow, Some(components::lift()));
        assert_eq!(style.corner_radii.top_left, Some(px(R_PANE).into()));
        assert_eq!(veil().style().background, Some(VEIL.into()));
    }
}

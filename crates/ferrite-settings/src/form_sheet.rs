//! What the compact sheets share (`sign_in`, `endpoint`): the prototype's
//! dialog at the compact form's width, a line of its words, and the lines
//! it takes words on, where ↵ goes on and ⇥ walks them without leaving the
//! sheet.

use ferrite_pane::composer::{Composer, Role};
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, App, Div, Entity, FocusHandle, SharedString, Stateful, Window};

gpui::actions!(form_sheet, [Submit, Next, Previous]);

/// The key context of a compact sheet and its lines (`ferrite_ui::keymap`):
/// ↵ is `Submit`, ⇥ and ⇧⇥ are `Next` and `Previous`.
pub const KEY_CONTEXT: &str = "FormSheet";

/// A line the sheet takes words on, one row high however long its words,
/// so a long command never spills over the label below it.
pub fn field(cx: &mut App) -> Entity<Composer> {
    let field = cx.new(Composer::new);
    field.update(cx, |field, cx| {
        field.set_role(Role::Field(Some(KEY_CONTEXT)), cx);
        field.set_visible_row_limit(1, cx);
    });
    field
}

/// What `field` holds, trimmed; `None` while that is nothing.
pub fn typed(field: &Entity<Composer>, cx: &App) -> Option<String> {
    let text = field.read(cx).text().trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// A line of the sheet's words.
pub fn note(text: impl Into<SharedString>) -> Div {
    ferrite_ui::components::text_ui()
        .text_color(rgb(TEXT))
        .child(text.into())
}

/// The card, for the sheet host: the prototype's dialog
/// (`sheet::dialog`) at the compact form's width, on the form's head with
/// its `close`, body and footer, in the sheet's key context. Its owner
/// adds what its keys do and the focus it tracks.
pub fn card(
    id: &'static str,
    title: SharedString,
    close: impl IntoElement,
    body: impl IntoElement,
    left: impl IntoElement,
    right: impl IntoElement,
) -> Stateful<Div> {
    ferrite_ui::sheet::dialog(ferrite_ui::form::COMPACT_WIDTH)
        .max_h(gpui::relative(MODAL_VIEWPORT_FRACTION))
        .id(id)
        .debug_selector(move || id.into())
        .key_context(KEY_CONTEXT)
        .occlude()
        .child(ferrite_ui::form::head(title, close))
        .child(ferrite_ui::form::body().child(body))
        .child(ferrite_ui::form::footer(left, right))
}

/// The buttons at the footer's right, `S4` apart.
pub fn buttons() -> Div {
    div().flex().items_center().gap(px(S4))
}

/// ⇥ (`step` 1) or ⇧⇥ (-1): the keyboard to the next or the previous of
/// `lines`, round from the last to the first, so it never leaves the sheet.
/// From none of them, the first.
pub fn walk(lines: &[FocusHandle], step: isize, window: &mut Window, cx: &mut App) {
    let Some(last) = lines.len().checked_sub(1) else {
        return;
    };
    let next = match lines.iter().position(|line| line.is_focused(window)) {
        Some(at) => (at as isize + step).rem_euclid(last as isize + 1) as usize,
        None => 0,
    };
    window.focus(&lines[next], cx);
}

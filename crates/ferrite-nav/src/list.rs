//! The list's pieces past the rows: the list's frame and the spacer that
//! anchors the shelves over the foot, a shelf's header (the prototype's
//! `.shelf`), the Parked tail's `Show 25 more`, and the empty list's words.

use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Div, Hsla, SharedString, Stateful};

use ferrite_ui::icons;
use ferrite_ui::theme::*;
use ferrite_ui::{components, motion};

use super::{chord_glyphs, row, Shelf};

/// The list (the prototype's `.nav-list`): at least the scroll area's
/// height, so the spacer can push the shelves to its foot, `S4` under its
/// last; the ghosts of rows that left are placed over it.
pub fn body() -> Div {
    div()
        .debug_selector(|| "nav-list-body".into())
        .relative()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .min_h_full()
        .pb(px(S4))
}

/// What stands before the first shelf present (the prototype's `.grow`):
/// the list's slack, at least `S5`, so the rows stack from the top and the
/// shelves sit right over the foot while the list is shorter than the
/// column.
pub fn spacer() -> Div {
    div()
        .debug_selector(|| "nav-shelf-spacer".into())
        .flex_1()
        .min_h(px(S5))
}

/// A shelf's words.
pub fn shelf_label(shelf: Shelf) -> &'static str {
    match shelf {
        Shelf::Working => "Working",
        Shelf::Snoozed => "Snoozed",
        Shelf::Parked => "Parked",
    }
}

/// The selector and blend key of a shelf's header.
pub fn shelf_key(shelf: Shelf) -> SharedString {
    format!("nav-shelf-{}", shelf_label(shelf).to_lowercase()).into()
}

/// The ink of a shelf-faced row: `TEXT_3`, blending to `TEXT` under the
/// pointer or the keyboard's cursor.
fn shelf_ink(key: &str, cursor: bool) -> Hsla {
    let t = if cursor { 1.0 } else { motion::hover_t(key) };
    motion::mix(rgb(TEXT_3).into(), rgb(TEXT).into(), t)
}

/// A shelf-faced row (the prototype's `.shelf`): `ROW` high, `S4` in,
/// `T_SM` at `W_LABEL` in its ink. The keyboard's cursor gives it the
/// `HOVER` ground too, so the cursor can be seen.
fn shelf_face(key: SharedString, cursor: bool) -> Stateful<Div> {
    let selector = key.clone();
    div()
        .id(key.clone())
        .cursor_pointer()
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S3))
        .h(px(ROW))
        .px(px(S4))
        .rounded(px(R_CTL))
        .text_size(px(T_SM))
        .font_weight(W_LABEL)
        .text_color(shelf_ink(&key, cursor))
        .when(cursor, |face| face.bg(HOVER))
        .on_hover(motion::hover_row(key))
}

/// A shelf's header: the label, the slack, the count in tabular figures,
/// and a 12px caret, right when folded and down when open, turning over
/// `MOTION_CHEVRON`. The cockpit wires the press.
pub fn shelf_heading(shelf: Shelf, count: usize, open: bool, cursor: bool) -> Stateful<Div> {
    let key = shelf_key(shelf);
    let ink = shelf_ink(&key, cursor);
    let name = shelf_label(shelf).to_lowercase();
    shelf_face(key.clone(), cursor)
        .child(
            div()
                .debug_selector({
                    let name = name.clone();
                    move || format!("nav-shelf-{name}-label")
                })
                .min_w_0()
                .truncate()
                .child(shelf_label(shelf)),
        )
        .child(div().flex_1())
        .child(
            components::tabular(div().child(count.to_string())).debug_selector({
                let name = name.clone();
                move || format!("nav-shelf-{name}-count")
            }),
        )
        .child(
            div()
                .debug_selector(move || format!("nav-shelf-{name}-chevron"))
                .flex_shrink_0()
                .child(motion::settled(
                    SharedString::from(format!("{key}-chevron")),
                    open,
                    motion::CHEVRON,
                    move |turn| {
                        icons::icon(icons::CARET_RIGHT, ICON_SM, TEXT)
                            .text_color(ink)
                            .with_transformation(gpui::Transformation::rotate(gpui::radians(
                                std::f32::consts::FRAC_PI_2 * turn,
                            )))
                    },
                )),
        )
}

/// The Parked tail's paging row (`Show 25 more`), in a shelf's face.
pub fn show_more_parked() -> Stateful<Div> {
    shelf_face("nav-parked-more".into(), false).child(format!("Show {NAV_PARKED_PAGE} more"))
}

/// What a snoozed row says of its wake: how long until it, as a row's age
/// says how long since (`12m`, `3h`, `2d`).
pub fn until_wake(until: SystemTime, now: SystemTime) -> SharedString {
    let left = until.duration_since(now).unwrap_or_default();
    row::row_age(now, now + left)
}

/// What the empty list says: `No threads yet`, `No threads in {project}
/// yet` when the filter names one.
pub fn empty_words(project: Option<&str>) -> String {
    match project {
        Some(project) => format!("No threads in {project} yet"),
        None => "No threads yet".to_string(),
    }
}

/// The empty list (the prototype's `.nav-none`): its words at `T_SM` in
/// `TEXT_3`, `S3` × `S4` in, and under them the way forward — the Parked
/// shelf's link when it holds Threads, else the new-thread chord.
pub fn empty(key: &'static str, words: impl Into<SharedString>, parked: Option<AnyElement>) -> Div {
    let hint: Option<AnyElement> = match parked {
        Some(parked) => Some(parked),
        None => components::bound_chord("cockpit::NewThread").map(|keys| {
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(chord_glyphs(&keys))
                .child("New thread")
                .into_any_element()
        }),
    };
    div()
        .debug_selector(move || key.into())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(S2))
        .px(px(S4))
        .py(px(S3))
        .text_size(px(T_SM))
        .text_color(rgb(TEXT_3))
        .child(words.into())
        .children(hint)
}

/// The empty list's way to its parked Threads: `Show parked threads`,
/// strong under the pointer. Its press unfolds the Parked shelf.
pub fn parked_link() -> Stateful<Div> {
    const KEY: &str = "nav-empty-parked";
    let blend = SharedString::from(KEY);
    let t = motion::hover_t(&blend);
    div()
        .id(KEY)
        .debug_selector(|| KEY.into())
        .cursor_pointer()
        .text_color(motion::mix(rgb(TEXT_3).into(), rgb(TEXT).into(), t))
        .on_hover(motion::hover_row(blend))
        .child("Show parked threads")
}

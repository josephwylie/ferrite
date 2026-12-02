//! The Composer menus' rows: the `/`, `@` and `$` menu and the band pickers.

use super::*;

/// One row of the `/`, `@` or `$` menu, ready to draw: what a pick
/// inserts and what the row shows. Prepared by the cockpit when the menu
/// changes — never per frame.
pub struct MenuRow {
    /// What lands in the line on ↵ — a command name, or a file's relative
    /// path.
    pub insert: SharedString,
    /// The row's name: a command's or a skill's bare name, which the menu
    /// draws after its `/` or `$`, or the file's name.
    pub name: SharedString,
    /// The dimmer text after it: a command's description, or the file's
    /// directory. Empty draws nothing.
    pub detail: SharedString,
    /// Whether `detail` is Ferrite's description (cut at its end) or
    /// machine text such as a path (cut at its head so the useful tail
    /// survives).
    pub prose_detail: bool,
    /// A row kept visible but dead: muted ink, and its pick does nothing
    /// but dismiss.
    pub inert: bool,
}

/// The Composer menus' popover, the prototype's `.cmenu`: the floating
/// surface as the menu glass over its faint wash, its rows in its `S2`, as
/// wide as its slot, capped at `MENU_MAX_H` (its row list scrolls past
/// that).
pub fn menu_popover() -> ferrite_ui::glass::GlassSurface {
    ferrite_ui::glass::float(ferrite_ui::glass::Glass::Menu)
        .w_full()
        .max_h(px(theme::MENU_MAX_H))
        .child(ferrite_ui::art::wash(ferrite_ui::theme::ART.menu))
}

/// A `/`, `@` or `$` row, the prototype's `.cmenu .mi` in the shared
/// `row_frame`: a file's `mark` in the row's ink, the name typed after its
/// `sigil` in `FONT_CODE` `T_SM` `TEXT` (the `.cn`), the detail cut in
/// `TEXT_3`, and `⏎` on the cursor row's cap. A description or a path cut
/// at the menu's width keeps its whole text one hover away.
pub fn menu_row(
    id: impl Into<gpui::ElementId>,
    row: &MenuRow,
    cursor: bool,
    sigil: &'static str,
    mark: Option<&'static str>,
) -> Stateful<Div> {
    let live = !row.inert;
    let (ink, name) = match (live, cursor) {
        (false, _) => (theme::TEXT_3, theme::TEXT_3),
        (true, true) => (theme::TEXT, theme::TEXT),
        (true, false) => (theme::TEXT_2, theme::TEXT),
    };
    let detail = match row.prose_detail {
        true => row.detail.clone(),
        false => head_truncated(&row.detail, theme::MENU_PATH_TAIL),
    };
    let face = ferrite_ui::menu::row_frame(cursor && live)
        .text_color(rgb(ink))
        .children(mark.map(|path| icon(path, theme::ICON_SM, ink).flex_shrink_0()))
        .child(
            div()
                .flex_shrink_0()
                .font_family(theme::FONT_CODE)
                .text_size(px(theme::T_SM))
                .text_color(rgb(name))
                .child(format!("{sigil}{}", row.name)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(theme::TEXT_3))
                .child(detail),
        )
        .when(cursor && live, |face| face.child(components::key_cap("\u{23ce}")));
    let tip = (!row.detail.is_empty()).then(|| row.detail.clone());
    ferrite_ui::menu::with_role(id, face, cursor, live)
        .when_some(tip, |row, tip| row.tooltip(ferrite_ui::menu::tooltip(tip)))
}

/// A path cut at its head to about its last `tail` characters, behind
/// `…/`: gpui truncates only at the end, where a path keeps what matters.
pub(super) fn head_truncated(path: &SharedString, tail: usize) -> SharedString {
    let count = path.chars().count();
    if count <= tail {
        return path.clone();
    }
    let rest: String = path.chars().skip(count - tail).collect();
    let rest = rest.split_once('/').map_or(rest.as_str(), |(_, rest)| rest);
    format!("…/{rest}").into()
}

/// The ✓-row the pickers share — the band popovers (#29) — so "what this
/// Pane is on right now" can never be spelled two ways: the strong check on
/// the standing choice, the muted tag ("checked out", "worktree · dir")
/// after the label.
pub fn picker_row(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    detail: SharedString,
    cursor: bool,
    active: bool,
    inert: bool,
) -> Stateful<Div> {
    let mut item = components::MenuItem::new(label)
        .checked(active)
        .disabled(inert);
    if !detail.is_empty() {
        item = item.detail(detail);
    }
    ferrite_ui::menu::item_row(id, &item, cursor, false)
}

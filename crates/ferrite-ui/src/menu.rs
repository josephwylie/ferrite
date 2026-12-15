//! The float grammar (theme WP-E, SPEC §5.8 "Other floats") and the
//! context menu built on it: what a right-click on a Thread, a Group, a
//! Project or a Pane offers. Drawing only, like `nav.rs` — the cockpit
//! decides the rows and runs the verbs.
//!
//! Every menu, picker, popover and card draws in this one grammar, the
//! prototype's `.pop`: the float (`float`: `FLOAT`, radius `R_CARD`, the
//! `lift` ring and drop, `S2` inside), a head row (`head`), headings
//! (`section`, the `.mh`: 11px `TEXT_3`), rows `ROW` high, `S4` either
//! side, `R_CTL` (`row`, `item_row`, the `.mi`), `TEXT_2` at rest and the
//! cursor row (or the one under the pointer) a `HOVER` fill with its label
//! `TEXT`, separators (`rule`, the `.sep`: a `LINE`), and a footer of key
//! hints under a `LINE` (`footer`), every word of it `TEXT_2`.
//!
//! A destructive verb never runs on one press: its row arms on the first
//! (the cursor's ground, the label `DANGER` and `· press again` after it)
//! and runs on the second. Anything else pressed disarms it.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, Div, ElementId, HighlightStyle, SharedString, Stateful,
};

use crate::components::{self, MenuItem};
use crate::icons;
use crate::pointer::{Pointer, PointerPressed};
use crate::theme::*;

/// One row of a menu: the shared menu row's content. Its `shortcut` is the
/// key that does the same thing (`cmd-F`), drawn so the command key is a
/// glyph.
pub type Item = MenuItem;

/// The platform's own file manager, as a verb that shows a path in it
/// names it (`Reveal in Finder`, `Open in ▸ File Explorer`).
pub const FILE_MANAGER: &str = if cfg!(target_os = "macos") {
    "Finder"
} else if cfg!(target_os = "windows") {
    "File Explorer"
} else {
    "file manager"
};

// ------------------------------------------------------------ the grammar

/// A float that lays out its own inside (the find bar, a card, a toast):
/// `components::floating_surface` with no inset. A menu of rows is the
/// floating surface itself, its rows in its `S2`. The caller states its
/// width and position.
pub fn float() -> Div {
    components::floating_surface().p(px(0.))
}

/// A menu of rows' whole width, its rows `rows` across: the floating
/// surface's `S2` stands round them.
pub fn rows_float_w(rows: f32) -> f32 {
    rows + 2. * S2
}

/// A float's head row: its title in `TEXT` at `W_LABEL`, and at the
/// right whatever the caller adds (its command, a verb), in `TEXT_2`.
pub fn head(title: impl Into<SharedString>) -> Div {
    components::text_ui()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(S5))
        .h(px(ROW))
        .px(px(FLOAT_PAD_X))
        .whitespace_nowrap()
        .text_color(rgb(TEXT_2))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(W_LABEL)
                .text_color(rgb(TEXT))
                .child(title.into()),
        )
}

/// How tall a heading (`section`) stands.
pub const SECTION_H: f32 = CTL_SM + S1;

/// A heading, the prototype's `.mh`: `SECTION_H` high, its word in
/// `T_XS` `TEXT_3` on the rows' text edge, led by a provider's logomark in
/// its brand colour, an optional note after a `·`. The caller hangs
/// anything at its right (a key) after it.
pub fn section(
    title: impl Into<SharedString>,
    logo: Option<(&'static str, u32)>,
    note: Option<SharedString>,
) -> Div {
    components::text_ui()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S3))
        .h(px(SECTION_H))
        .px(px(FLOAT_PAD_X))
        .whitespace_nowrap()
        .cursor_default()
        .text_size(px(T_XS))
        .line_height(px(LH_SM))
        .font_weight(W_BODY)
        .text_color(rgb(TEXT_3))
        .when_some(logo, |line, (path, ink)| {
            line.child(icons::icon(path, ICON_SM, ink))
        })
        .child({
            let title: SharedString = title.into();
            let words = match note {
                Some(note) => SharedString::from(format!("{title} \u{b7} {note}")),
                None => title,
            };
            div().flex_1().min_w_0().truncate().child(words)
        })
}

/// What an armed destructive row adds to its label.
const ARMED_SEAM: &str = " \u{b7} ";
const ARMED_ASK: &str = "press again";

/// A key as a menu row draws it, the prototype's `.kbd`: Geist Mono
/// `T_XS`/`W_LABEL` in `TEXT_3`, a key table's spelling (`cmd-F`) through
/// `components::key_combo`, so the command key is a glyph; anything else
/// (`↵`, `esc`) as its own word.
pub fn key_label(keys: &str) -> Div {
    let spelled = ["cmd-", "alt-", "ctrl-", "shift-"]
        .iter()
        .any(|modifier| keys.contains(modifier));
    let key = if spelled {
        components::key_combo(keys, TEXT_3)
    } else {
        components::glyph(SharedString::from(keys.to_string()), TEXT_3).font_family(FONT_CODE)
    };
    key.text_size(px(T_XS)).line_height(px(T_XS)).font_weight(W_LABEL)
}

/// The prototype's `.mi` frame every menu row is drawn in: `ROW` high,
/// `MENU_ROW_PAD_X` either side, its parts `S4` apart, radius `R_CTL`, on
/// the `HOVER` ground while `filled` (the cursor's row, or an armed one).
pub fn row_frame(filled: bool) -> Div {
    components::text_ui()
        .flex()
        .items_center()
        .gap(px(S4))
        .min_w_0()
        .h(px(ROW))
        .px(px(MENU_ROW_PAD_X))
        .rounded(px(R_CTL))
        .whitespace_nowrap()
        .when(filled, |row| row.bg(HOVER))
}

/// A row's face with no id and no pointer role, in its `row_frame`: a
/// leading mark, the label (strong on its fuzzy matches) and its quiet
/// aside, the description after it, a reading, the 12px ringed check (the prototype's `check`) on the
/// standing choice in the row's ink, and the key hard right (`.kbd`). A
/// note takes the row's width under its label, `T_XS` on `LH_XS` and
/// wrapping, the label on `LH_MD`, and the row stands
/// `FLOAT_ROW_NOTE_PAD_Y` in above and below (the prototype's `.mi.tall`).
/// Its inks are `components::row_inks`.
pub fn row_face(item: &Item, cursor: bool, armed: bool) -> Div {
    let inks = components::row_inks(item, cursor, armed);
    let (ink, dim) = (inks.label, inks.detail);
    let quiet = HighlightStyle {
        color: Some(rgb(TEXT_3).into()),
        ..Default::default()
    };
    let at = item.label.len();
    let (label, highlights): (SharedString, _) = match &item.aside {
        _ if armed => {
            let text = format!("{}{ARMED_SEAM}{ARMED_ASK}", item.label);
            (text.into(), vec![(at..at + ARMED_SEAM.len(), quiet)])
        }
        Some(aside) => {
            let text = format!("{}{ARMED_SEAM}{aside}", item.label);
            let end = text.len();
            (text.into(), vec![(at..end, quiet)])
        }
        None => (item.label.clone(), Vec::new()),
    };
    let label = div()
        .min_w_0()
        .truncate()
        .child(gpui::StyledText::new(label).with_highlights(highlights));
    // A badge rides the label's line; a note takes the lines under it, and
    // the row grows to hold both.
    let label = match (&item.badge, &item.note) {
        (None, None) => label.into_any_element(),
        (badge, note) => div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_shrink(1.)
            .when(note.is_some(), |column| column.flex_1().line_height(px(LH_MD)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .min_w_0()
                    .child(label)
                    .children(badge.clone().map(badge_face)),
            )
            .children(note.clone().map(|note| {
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(T_XS))
                    .line_height(px(LH_XS))
                    .text_color(rgb(dim))
                    .child(note)
            }))
            .into_any_element(),
    };
    row_frame(armed || (cursor && !item.disabled))
        .when(item.note.is_some(), |row| row.h_auto().py(px(FLOAT_ROW_NOTE_PAD_Y)))
        .when(item.hint, |row| row.text_size(px(T_SM)))
        .text_color(rgb(ink))
        .when_some(item.leading, |row, (path, mark)| {
            row.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .child(icons::icon(path, ICON_SM, mark)),
            )
        })
        .child(label)
        .when_some(item.mark.clone(), |row, (path, tip)| {
            row.child(
                div()
                    .id("menu-row-mark")
                    .debug_selector(|| "menu-row-mark".into())
                    .flex()
                    .flex_shrink_0()
                    .tooltip(tooltip(tip))
                    .child(icons::icon(path, ICON_SM, dim)),
            )
        })
        .map(|row| match item.detail.clone() {
            Some(detail) => row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(dim))
                    .child(detail),
            ),
            None if item.note.is_none() => row.child(div().flex_1()),
            None => row,
        })
        .when_some(item.tag.clone(), |row, tag| row.child(badge_face(tag)))
        .when_some(item.reading.clone(), |row, (figure, ink)| {
            row.child(components::tabular(
                div()
                    .flex_shrink_0()
                    .text_size(px(T_XS))
                    .text_color(rgb(ink))
                    .child(figure),
            ))
        })
        .when(item.checked, |row| {
            row.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .debug_selector(|| "float-check".into())
                    .child(icons::icon(icons::CHECK_CIRCLE, ICON_SM, ink)),
            )
        })
        .when_some(item.shortcut.clone(), |row, keys| {
            row.child(key_label(&keys).flex_shrink_0())
        })
}

/// A row's tag (`Recommended`, `Default`): the badge size in `TEXT_2` in
/// a `LINE_2` hairline at `R_CTL`, no fill (Claude's) — a word set
/// apart, not a button.
fn badge_face(text: SharedString) -> Div {
    div()
        .flex_shrink_0()
        .px(px(S3))
        .rounded(px(R_CTL))
        .border_1()
        .border_color(LINE_2)
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .text_color(rgb(TEXT_2))
        .child(text)
}

/// A row face with its pointer role, keyed by `id`: `HOVER` under the
/// pointer and the press face; the cursor row keeps its fill under the
/// pointer (hover never moves the cursor). A row that is not `live` (armed
/// or disabled) takes none.
pub fn with_role(id: impl Into<ElementId>, face: Div, cursor: bool, live: bool) -> Stateful<Div> {
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let row = face.id(id);
    match (live, cursor) {
        (false, _) => row,
        (true, true) => row.float_cursor().press_float(),
        (true, false) => row.hover_float(key).press_float(),
    }
}

/// A row with its pointer role (`with_role`), its label `TEXT` under the
/// pointer as the cursor row's, a disabled one saying why in its tooltip.
/// Callers add selectors and handlers only.
pub fn item_row(id: impl Into<ElementId>, item: &Item, cursor: bool, armed: bool) -> Stateful<Div> {
    let id = id.into();
    let lit = cursor || crate::motion::hover_t(&crate::pointer::hover_key(&id)) > 0.0;
    with_role(id, row_face(item, lit, armed), cursor, !(item.disabled || armed))
        .when_some(item.why.clone(), |row, why| row.tooltip(tooltip(why)))
}

/// [`item_row`] that runs `press` on a left press while it is live: the
/// row feature code presses through (ADR 0044).
pub fn pressed_row(
    id: impl Into<ElementId>,
    item: &Item,
    cursor: bool,
    armed: bool,
    press: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let live = !(item.disabled || armed);
    item_row(id, item, cursor, armed)
        .when(live, |row| row.on_mouse_down(gpui::MouseButton::Left, press))
}

/// An inert line in a float (loading, empty, a refusal): one row in
/// `TEXT_2` on the rows' text edge.
pub fn note(text: impl Into<SharedString>) -> Div {
    components::text_ui()
        .flex()
        .flex_shrink_0()
        .items_center()
        .min_h(px(ROW))
        .px(px(FLOAT_PAD_X))
        .cursor_default()
        .text_color(rgb(TEXT_2))
        .child(text.into())
}

/// A float's footer: a `LINE` rule, then one row of key hints —
/// `↑↓ select · ⏎ open · esc` — all `TEXT_2`, its `·` too (FL-14).
pub fn footer(hints: &[(&str, &str)]) -> Div {
    let text = hints
        .iter()
        .map(|(key, verb)| {
            if verb.is_empty() {
                key.to_string()
            } else {
                format!("{key} {verb}")
            }
        })
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    footer_line(text)
}

/// A footer row of already-joined words, all `TEXT_2`: cut with an
/// ellipsis where the row is narrower than its hints.
pub fn footer_line(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    footer_shell().child(div().min_w_0().truncate().child(text))
}

/// The footer's row with nothing in it yet: `S2` of air,
/// the `LINE` rule, one row of 12 `TEXT_2`. For a footer whose
/// keys are set as key combinations (`⌘`, `components::key_combo`).
pub fn footer_shell() -> Div {
    components::text_ui()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(FLOAT_FOOT_H))
        .mt(px(S2))
        .px(px(FLOAT_PAD_X))
        .border_t_1()
        .border_color(LINE)
        .whitespace_nowrap()
        .overflow_hidden()
        .text_size(px(T_SM))
        .text_color(rgb(TEXT_2))
}

// --------------------------------------------------------- context menu

/// The context menu's shell (the prototype's `.pop`): the floating
/// surface over the popovers' faint wash, its rows in its `S2`, at least
/// `MENU_W`, as wide as its longest verb beside its shortcut so no verb is
/// cut. The caller positions it (`anchored`, which keeps it inside the
/// window).
pub fn shell() -> Div {
    components::floating_surface()
        .min_w(px(MENU_W))
        .child(crate::art::wash(ART.pop))
}

/// The rule between two groups of a menu's rows, the prototype's `.sep`:
/// a `LINE` across the float's inside, `S2` of air above and below it.
pub fn rule() -> Div {
    div()
        .flex_shrink_0()
        .h(px(HAIRLINE_W))
        .my(px(S2))
        .bg(LINE)
}

/// One row, its key hard right (a one-letter mnemonic, Claude's `P`, in the
/// label's size and `TEXT_2`). `armed` is a destructive row waiting
/// for its second press: `<label> · press again`, the label `DANGER`.
pub fn row(index: usize, item: &Item, cursor: bool, armed: bool) -> Stateful<Div> {
    let keys = item.shortcut.clone();
    let face = MenuItem {
        shortcut: None,
        ..item.clone()
    };
    item_row(("context-menu-row", index), &face, cursor, armed).when_some(
        keys.filter(|_| !armed),
        |row, keys| row.child(key_label(&keys).flex_shrink_0()),
    )
}

/// A tooltip in the float grammar: one meta line, `S4` and `S2` in, at
/// most `TOOLTIP_MAX_W` wide (a long path wraps), on the float's ground
/// and `lift` at `R_CTL`. It is also how a label that truncates keeps its
/// full value reachable. It comes in over `motion::TOOLTIP_IN` (`entering_as`).
pub fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    keyed_tooltip(text, None::<SharedString>, TipFace::BOARD)
}

/// A tooltip that names a verb and its key (`Toggle sidebar ⌘B`,
/// `Close esc`, `Send ↵`): the label, then the key in `TEXT_2`,
/// modifiers drawn as glyphs (`components::key_combo`). No parentheses,
/// and no suffix when `key` is `None` — a key is read from the key table
/// (`components::bound_chord`), never typed, so a tooltip never names a
/// key that would not act.
pub fn tooltip_with_key(
    label: impl Into<SharedString>,
    key: Option<impl Into<SharedString>>,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    keyed_tooltip(label, key, TipFace::BOARD)
}

/// How a tooltip comes in: the board's (over `motion::TOOLTIP_IN`, a 200ms
/// hand-off) or the nav's (over `motion::NAV_TOOLTIP_IN`, a 400ms
/// hand-off). Both wear one face (`tip_face`).
#[derive(Clone, Copy)]
struct TipFace {
    entrance: crate::motion::MotionSpec,
    handoff: std::time::Duration,
}

impl TipFace {
    const BOARD: TipFace = TipFace {
        entrance: crate::motion::TOOLTIP_IN,
        handoff: gpui::TOOLTIP_HANDOFF,
    };
    const NAV: TipFace = TipFace {
        entrance: crate::motion::NAV_TOOLTIP_IN,
        handoff: std::time::Duration::from_millis(NAV_TOOLTIP_HANDOFF_MS),
    };
}

/// The nav's tooltip: `tooltip`'s float, fading and growing in over
/// 150ms, the next one within 400ms there at once. The element opens it
/// after 150ms (`nav::NavTooltip`).
pub fn nav_tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    keyed_tooltip(text, None::<SharedString>, TipFace::NAV)
}

/// `nav_tooltip` naming a bound action's key, as `action_tooltip` does.
pub fn nav_action_tooltip(
    label: impl Into<SharedString>,
    action: &str,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    keyed_tooltip(label, components::bound_chord(action), TipFace::NAV)
}

/// Every tooltip's face, the float shell at `R_CTL`: `FLOAT`, the `lift`
/// in place of the kit's border, 12px words `S4` and `S2` in, at most
/// `max_w` wide.
fn tip_face(tip: gpui::component::tooltip::Tooltip, max_w: f32) -> gpui::component::tooltip::Tooltip {
    tip.font_family(FONT_UI)
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .px(px(S4))
        .py(px(S2))
        .max_w(px(max_w))
        .rounded(px(R_CTL))
        .bg(rgb(FLOAT))
        .border_0()
        .shadow(components::lift())
}

fn keyed_tooltip(
    label: impl Into<SharedString>,
    key: Option<impl Into<SharedString>>,
    face: TipFace,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    let label = label.into();
    let key: Option<SharedString> = key.map(Into::into);
    move |window, cx| {
        let (label, key) = (label.clone(), key.clone());
        let tip = gpui::component::tooltip::Tooltip::element(move |_, _| {
            // The label comes first: it wraps whole rather than cut, and
            // the key beside it never gives way either (a rail item's
            // tooltip is the one place its Thread's title is read).
            gpui::div()
                .flex()
                .items_center()
                .gap(px(CH))
                .child(gpui::div().min_w_0().child(label.clone()))
                .children(
                    key.as_ref()
                        .map(|key| components::key_combo(key, TEXT_2).flex_shrink_0()),
                )
        });
        let tip = tip_face(tip, TOOLTIP_MAX_W).build(window, cx);
        entering_as(tip, face, window, cx)
    }
}

/// A tooltip card of two parts: `title` in `TEXT_2`, then `body` in
/// `TEXT`, wrapped at `width` (a skill's name, then its description).
pub fn tooltip_card(
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    width: f32,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    let (title, body) = (title.into(), body.into());
    move |window, cx| {
        let (title, body) = (title.clone(), body.clone());
        let tip = gpui::component::tooltip::Tooltip::element(move |_, _| {
            gpui::div()
                .flex()
                .flex_col()
                .w(px(width - 2. * S4))
                .child(
                    gpui::div()
                        .debug_selector(|| "skill-tip-name".into())
                        .text_color(rgb(TEXT_2))
                        .child(title.clone()),
                )
                .child(
                    gpui::div()
                        .debug_selector(|| "skill-tip-description".into())
                        .text_color(rgb(TEXT))
                        .child(body.clone()),
                )
        });
        let tip = tip_face(tip, width).build(window, cx);
        entering_as(tip, TipFace::BOARD, window, cx)
    }
}

/// A tooltip `tip` as it comes in: fading and growing from its top left
/// over its face's entrance, unless one was up within its hand-off — then,
/// as Claude's do once one has shown, it is there at once. A tooltip has
/// no exit: gpui drops it on the frame the pointer leaves.
fn entering_as(
    tip: gpui::AnyView,
    face: TipFace,
    window: &gpui::Window,
    cx: &mut gpui::App,
) -> gpui::AnyView {
    let handoff = window.tooltip_shown_within(face.handoff, cx);
    cx.new(|_| Entering {
        tip,
        handoff,
        entrance: face.entrance,
    })
    .into()
}

struct Entering {
    tip: gpui::AnyView,
    handoff: bool,
    entrance: crate::motion::MotionSpec,
}

impl gpui::Render for Entering {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        let tip = gpui::div()
            .debug_selector(|| "tooltip".into())
            .child(self.tip.clone());
        if self.handoff {
            tip.into_any_element()
        } else {
            crate::motion::tooltip_in_over("tooltip-in", self.entrance, tip).into_any_element()
        }
    }
}

/// `tooltip_with_key` for a bound action: its chord read from the key
/// table (`components::bound_chord`), dropped when nothing binds it.
pub fn action_tooltip(
    label: impl Into<SharedString>,
    action: &str,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    tooltip_with_key(label, components::bound_chord(action))
}

// ---------------------------------------------------------- choice menu

/// What a summoned picker hears back: its open state changing, and a pick
/// by index into its choices.
pub type OpenChanged = Rc<dyn Fn(bool, &mut gpui::Window, &mut gpui::App)>;
pub type Picked = Rc<dyn Fn(usize, &mut gpui::Window, &mut gpui::App)>;

/// A row that opens a second list beside the menu (Claude's model menu:
/// `Effort  Medium ›`, `More models ›`, each list in a float of its own):
/// its label, the choice in force at its right, the list it opens, that
/// list's width, and what a pick there does. Submenu rows sit under the
/// menu's rows, each past an inset hairline — or, marked, as rows of it.
/// A submenu's own `submenus` stand under its choices and open one list
/// further out (the `+` menu's `Plugins ›` › each plugin); theirs are
/// not drawn.
#[derive(Clone)]
pub struct Submenu {
    /// A row's own mark: the row then stands among the menu's rows, no
    /// divider over it (the `+` menu's `Connectors ›`).
    pub icon: Option<(&'static str, u32)>,
    pub label: SharedString,
    pub value: SharedString,
    pub choices: Vec<components::Choice>,
    pub submenus: Vec<Submenu>,
    pub width: f32,
    pub on_pick: Picked,
}

/// A picker in the float grammar: the choices as rows — sections led by a
/// provider's mark, the cursor row's `HOVER` fill, a `✓` on the
/// standing choice, a digit on the rows that take one — and any `Submenu`
/// rows under them. No head and no key-hint footer: the keys are
/// on the rows (Claude's and Codex's menus). The kit `Popover` hangs it off
/// its trigger; the menu owns its keyboard (↑/↓ the cursor, → or ↵ opens
/// the submenu and ← closes it, ↵ picks, esc closes) in the kit's own
/// `PopupMenu` key context, so its bindings beat the bare enter and escape.
/// Rows keep the `choice-row-{index}` selectors, the submenu rows
/// `choice-submenu-row-{k}`, the open submenu's rows `choice-sub-{index}`. Every picker is one: the Composer toolbar's, and
/// the Subagents strip's `N done ▾`.
#[derive(IntoElement)]
pub struct ChoiceMenu {
    pub id: SharedString,
    pub trigger: gpui::component::button::Button,
    pub choices: Vec<components::Choice>,
    pub submenus: Vec<Submenu>,
    /// Open, with the keyboard on this handle; `None` while shut. The
    /// caller owns the handle, so it knows where the keyboard is.
    pub open: Option<gpui::FocusHandle>,
    pub return_focus: gpui::FocusHandle,
    pub on_open: OpenChanged,
    pub on_pick: Picked,
    /// Where the menu rests. Given one, the menu opens up from its trigger
    /// (the Composer's `+`, below the room it opens into) on its first
    /// frame, as the prototype's Composer pops do: by its left edge at the
    /// trigger's, its foot `S3` over the trigger's top, kept inside the
    /// limit. Until the trigger has been laid out it rests on the floor.
    /// Without one it drops below its trigger (the Subagents strip, across
    /// the card's top), where the kit hangs it.
    pub place: Option<components::FloatPlace>,
    /// A fixed width of its rows, the float's `S2` round them
    /// (`rows_float_w`) — a placed menu states one, so it lands whole on
    /// its first frame; else it hugs its rows between `CHOICE_MENU_MIN_W`
    /// and `SLASH_MENU_W`.
    pub width: Option<f32>,
}

/// A picker's trigger that never wears the kit's selected face while its
/// menu is open (FL-13): it wears `CONTROL_HOVER` instead, pressed, as Claude's
/// chip does under its menu. A placed menu's trigger reports its bounds, where the
/// menu hangs from.
#[derive(IntoElement)]
struct QuietTrigger {
    button: gpui::component::button::Button,
    measure: Option<gpui::Entity<ChoiceState>>,
}

impl gpui::component::Selectable for QuietTrigger {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl RenderOnce for QuietTrigger {
    fn render(self, _: &mut gpui::Window, _: &mut gpui::App) -> impl IntoElement {
        match self.measure {
            Some(state) => components::on_bounds(
                div().flex().min_w_0().child(self.button),
                move |bounds, _, cx| state.update(cx, |state, _| state.trigger = Some(bounds)),
            )
            .into_any_element(),
            None => self.button.into_any_element(),
        }
    }
}

#[derive(Default)]
struct ChoiceState {
    /// The cursor row (an index into the choices, or `choices.len() + k`
    /// for the `k`th submenu row); `None` while closed.
    cursor: Option<usize>,
    /// The open submenu's cursor (an index into its choices, then its own
    /// submenu rows); `None` while it is shut. The open submenu is the one
    /// whose row the cursor is on.
    sub: Option<usize>,
    /// The cursor in the list the open submenu's row under `sub` opens, one
    /// further out; `None` while that is shut.
    deep: Option<usize>,
    /// The keyboard has moved a cursor since the menu opened: only then is
    /// the cursor row filled. At rest no row is (Claude's menus): the ✓
    /// says what stands, and the pointer's hover fill says where it is.
    moved: bool,
    initialized: bool,
    /// The trigger as the last frame laid it out: a placed menu hangs from
    /// it, so it lands in place on its first frame.
    trigger: Option<gpui::Bounds<gpui::Pixels>>,
}

fn live(choice: &components::Choice) -> bool {
    !choice.section && !choice.disabled
}

/// The live row `delta` steps from `from` among `lives`, wrapping.
fn step_in(lives: &[usize], from: Option<usize>, delta: isize) -> Option<usize> {
    if lives.is_empty() {
        return None;
    }
    let at = from
        .and_then(|from| lives.iter().position(|live| *live == from))
        .map_or(0, |at| at as isize + delta);
    Some(lives[at.rem_euclid(lives.len() as isize) as usize])
}

/// Where the arrows start in a list: the standing choice, so a bare ↵
/// keeps everything as it is; else the first live row.
fn start(choices: &[components::Choice]) -> Option<usize> {
    choices
        .iter()
        .position(|choice| live(choice) && choice.checked)
        .or_else(|| choices.iter().position(live))
}

/// Where the arrows start in a list of `choices` then `submenus` rows:
/// as `start`, else on the first submenu row.
fn start_in(choices: &[components::Choice], submenus: &[Submenu]) -> Option<usize> {
    start(choices).or_else(|| (!submenus.is_empty()).then_some(choices.len()))
}

/// The submenu whose row `cursor` is on, with its index, in a list of
/// `choices` then `submenus` rows.
fn submenu_in<'a>(
    choices: &[components::Choice],
    submenus: &'a [Submenu],
    cursor: Option<usize>,
) -> Option<(usize, &'a Submenu)> {
    let k = cursor?.checked_sub(choices.len())?;
    submenus.get(k).map(|submenu| (k, submenu))
}

/// The rows ↑/↓ visit in such a list: the live choices, then the submenu
/// rows.
fn lives_in(choices: &[components::Choice], submenus: usize) -> Vec<usize> {
    (0..choices.len())
        .filter(|at| live(&choices[*at]))
        .chain((0..submenus).map(|k| choices.len() + k))
        .collect()
}

struct ChoiceContent {
    choices: Vec<components::Choice>,
    submenus: Vec<Submenu>,
    width: Option<f32>,
    on_pick: Picked,
    on_open: OpenChanged,
    return_focus: gpui::FocusHandle,
    place: Option<components::FloatPlace>,
    state: gpui::Entity<ChoiceState>,
    focus: gpui::FocusHandle,
    /// The view that draws the menu, redrawn when the menu's own state
    /// moves (the cursors): it alone, not the window.
    owner: gpui::EntityId,
}

impl ChoiceContent {
    /// The `k`th submenu row's place in the cursor's order: after the
    /// choices.
    fn sub_row(&self, k: usize) -> usize {
        self.choices.len() + k
    }

    /// The submenu whose row `cursor` is on, with its index.
    fn submenu_at(&self, cursor: Option<usize>) -> Option<(usize, &Submenu)> {
        submenu_in(&self.choices, &self.submenus, cursor)
    }

    /// The submenu open now: the one under the cursor, while one is open.
    fn open_submenu(&self, state: &ChoiceState) -> Option<&Submenu> {
        state.sub?;
        self.submenu_at(state.cursor).map(|(_, submenu)| submenu)
    }

    /// The list open one further out: the open submenu's own submenu under
    /// its cursor, while it is open.
    fn open_deep(&self, state: &ChoiceState) -> Option<&Submenu> {
        state.deep?;
        let submenu = self.open_submenu(state)?;
        submenu_in(&submenu.choices, &submenu.submenus, state.sub).map(|(_, deep)| deep)
    }

    /// The rows ↑/↓ visit: the live choices, then the submenu rows.
    fn lives(&self) -> Vec<usize> {
        lives_in(&self.choices, self.submenus.len())
    }

    fn update(self: &Rc<Self>, cx: &mut gpui::App, change: impl FnOnce(&Self, &mut ChoiceState)) {
        self.state.update(cx, |state, _| change(self, state));
        cx.notify(self.owner);
    }

    /// Pick the row at `at` (a live one), hand the keyboard back, close.
    fn pick(self: &Rc<Self>, at: usize, window: &mut gpui::Window, cx: &mut gpui::App) {
        if !self.choices.get(at).is_some_and(live) {
            return;
        }
        (self.on_pick)(at, window, cx);
        self.close(window, cx);
    }

    /// Pick the open submenu's row at `at`, hand the keyboard back, close.
    fn pick_sub(self: &Rc<Self>, at: usize, window: &mut gpui::Window, cx: &mut gpui::App) {
        let Some(submenu) = self.open_submenu(self.state.read(cx)) else {
            return;
        };
        if !submenu.choices.get(at).is_some_and(live) {
            return;
        }
        (submenu.on_pick)(at, window, cx);
        self.close(window, cx);
    }

    /// Pick the row at `at` in the list open furthest out, hand the
    /// keyboard back, close.
    fn pick_deep(self: &Rc<Self>, at: usize, window: &mut gpui::Window, cx: &mut gpui::App) {
        let Some(deep) = self.open_deep(self.state.read(cx)) else {
            return;
        };
        if !deep.choices.get(at).is_some_and(live) {
            return;
        }
        (deep.on_pick)(at, window, cx);
        self.close(window, cx);
    }

    fn close(self: &Rc<Self>, window: &mut gpui::Window, cx: &mut gpui::App) {
        self.return_focus.focus(window, cx);
        (self.on_open)(false, window, cx);
    }

    /// Open the `k`th submenu on its standing choice, the cursor on its
    /// row.
    fn open_sub(self: &Rc<Self>, k: usize, cx: &mut gpui::App) {
        let Some(submenu) = self.submenus.get(k) else {
            return;
        };
        let first = start_in(&submenu.choices, &submenu.submenus);
        self.update(cx, |menu, state| {
            state.cursor = Some(menu.sub_row(k));
            state.sub = first;
            state.deep = None;
        });
    }

    fn close_sub(self: &Rc<Self>, cx: &mut gpui::App) {
        if self.state.read(cx).sub.is_some() {
            self.update(cx, |_, state| {
                state.sub = None;
                state.deep = None;
            });
        }
    }

    /// Open the open submenu's own `j`th submenu, the cursor on its row.
    fn open_deep_at(self: &Rc<Self>, j: usize, cx: &mut gpui::App) {
        self.update(cx, |menu, state| {
            let Some(submenu) = menu.open_submenu(state) else {
                return;
            };
            let Some(deep) = submenu.submenus.get(j) else {
                return;
            };
            state.sub = Some(submenu.choices.len() + j);
            state.deep = start(&deep.choices);
        });
    }

    fn close_deep(self: &Rc<Self>, cx: &mut gpui::App) {
        if self.state.read(cx).deep.is_some() {
            self.update(cx, |_, state| state.deep = None);
        }
    }

    /// The open submenu's own submenu under its cursor, by index.
    fn deep_at_cursor(&self, state: &ChoiceState) -> Option<usize> {
        let submenu = self.open_submenu(state)?;
        submenu_in(&submenu.choices, &submenu.submenus, state.sub).map(|(j, _)| j)
    }

    fn step(self: &Rc<Self>, delta: isize, cx: &mut gpui::App) {
        self.update(cx, |menu, state| {
            if let (Some(deep), Some(at)) = (menu.open_deep(state), state.deep) {
                state.deep = step_in(&lives_in(&deep.choices, 0), Some(at), delta);
            } else if let (Some(submenu), Some(sub)) = (menu.open_submenu(state), state.sub) {
                let lives = lives_in(&submenu.choices, submenu.submenus.len());
                state.sub = step_in(&lives, Some(sub), delta);
            } else {
                state.cursor = step_in(&menu.lives(), state.cursor, delta);
            }
            state.moved = true;
        });
    }

    fn confirm(self: &Rc<Self>, window: &mut gpui::Window, cx: &mut gpui::App) {
        let (cursor, sub, deep, deep_row) = {
            let state = self.state.read(cx);
            (
                state.cursor,
                state.sub,
                state.deep,
                self.deep_at_cursor(state),
            )
        };
        match (deep, sub, deep_row, cursor, self.submenu_at(cursor)) {
            (Some(at), ..) => self.pick_deep(at, window, cx),
            (None, Some(_), Some(j), ..) => {
                self.update(cx, |_, state| state.moved = true);
                self.open_deep_at(j, cx);
            }
            (None, Some(sub), None, ..) => self.pick_sub(sub, window, cx),
            (None, None, _, _, Some((k, _))) => {
                self.update(cx, |_, state| state.moved = true);
                self.open_sub(k, cx);
            }
            (None, None, _, Some(at), None) => self.pick(at, window, cx),
            (None, None, _, None, None) => {}
        }
    }

    fn build(self: &Rc<Self>, cx: &gpui::App) -> AnyElement {
        use gpui::base::actions::{Cancel, Confirm, SelectDown, SelectLeft, SelectRight, SelectUp};
        let (cursor, sub, deep, trigger, moved) = {
            let state = self.state.read(cx);
            (
                state.cursor,
                state.sub,
                state.deep,
                state.trigger,
                state.moved,
            )
        };
        // The rows the keyboard's cursors fill: none at rest.
        let lit = cursor.filter(|_| moved);
        let mut surface = components::floating_surface()
            .debug_selector(|| "choice-menu".into())
            .key_context("PopupMenu")
            .track_focus(&self.focus)
            .map(|surface| match self.width {
                Some(rows) => surface.w(px(rows_float_w(rows))),
                None => surface.min_w(px(CHOICE_MENU_MIN_W)).max_w(px(SLASH_MENU_W)),
            })
            .on_action({
                let menu = self.clone();
                move |_: &SelectUp, _, cx| menu.step(-1, cx)
            })
            .on_action({
                let menu = self.clone();
                move |_: &SelectDown, _, cx| menu.step(1, cx)
            })
            .on_action({
                let menu = self.clone();
                move |_: &SelectRight, _, cx| {
                    let state = menu.state.read(cx);
                    let deep_row = menu.deep_at_cursor(state);
                    match (
                        state.sub,
                        state.deep,
                        deep_row,
                        menu.submenu_at(state.cursor),
                    ) {
                        (None, _, _, Some((k, _))) => {
                            menu.update(cx, |_, state| state.moved = true);
                            menu.open_sub(k, cx);
                        }
                        (Some(_), None, Some(j), _) => {
                            menu.update(cx, |_, state| state.moved = true);
                            menu.open_deep_at(j, cx);
                        }
                        _ => {}
                    }
                }
            })
            .on_action({
                let menu = self.clone();
                move |_: &SelectLeft, _, cx| {
                    if menu.state.read(cx).deep.is_some() {
                        menu.close_deep(cx);
                    } else {
                        menu.close_sub(cx);
                    }
                }
            })
            .on_action({
                let menu = self.clone();
                move |_: &Confirm, window, cx| menu.confirm(window, cx)
            })
            .on_action({
                let menu = self.clone();
                move |_: &Cancel, window, cx| {
                    if menu.state.read(cx).deep.is_some() {
                        menu.close_deep(cx);
                    } else if menu.state.read(cx).sub.is_some() {
                        menu.close_sub(cx);
                    } else {
                        menu.close(window, cx);
                    }
                }
            })
            // A row that shows a key (`1`…`5` on the modes) is picked by it.
            .on_key_down({
                let menu = self.clone();
                move |event: &gpui::KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if stroke.modifiers.modified() {
                        return;
                    }
                    let at = menu.choices.iter().position(|choice| {
                        !choice.disabled && choice.shortcut.as_deref() == Some(stroke.key.as_str())
                    });
                    if let Some(at) = at {
                        cx.stop_propagation();
                        menu.pick(at, window, cx);
                    }
                }
            });
        let mut rows = div()
            .id("choice-rows")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(MENU_MAX_H))
            .overflow_y_scroll();
        // A mark rides its section title; only a menu without sections marks
        // its rows.
        let marked = !self.choices.iter().any(|choice| choice.section);
        for (index, choice) in self.choices.iter().enumerate() {
            if choice.section {
                rows = rows.child(section(
                    choice.label.clone(),
                    choice.icon,
                    choice.detail.clone(),
                ));
                continue;
            }
            let item = choice.item(marked);
            // The pointer paints its own row (`HOVER`) and leaves the
            // cursor where the arrows put it: only ↑↓ move it. Moving onto
            // another row shuts the submenu, as a native menu's does.
            let pick = self.clone();
            let shut = self.clone();
            rows = rows.child(
                item_row(("choice-row", index), &item, lit == Some(index), false)
                    .debug_selector(move || format!("choice-row-{index}"))
                    .when_some(choice.why.clone(), |row, why| row.tooltip(tooltip(why)))
                    .on_mouse_move(move |_, _, cx| shut.close_sub(cx))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        pick.pick(index, window, cx);
                    }),
            );
        }
        // A marked submenu row is one of the rows; a bare one stands under
        // them past its divider.
        let mut side = None;
        let mut further = None;
        let mut under = Vec::new();
        for (k, submenu) in self.submenus.iter().enumerate() {
            let open = sub.is_some() && cursor == Some(self.sub_row(k));
            let face = self.sub_row_face(k, submenu, lit, open);
            if submenu.icon.is_some() {
                rows = rows.child(face);
            } else {
                under.push(face);
            }
            if open {
                // The submenu's own submenu open under its cursor.
                let deep_open = deep
                    .is_some()
                    .then(|| submenu_in(&submenu.choices, &submenu.submenus, sub))
                    .flatten();
                side = Some(self.sub_surface(
                    submenu,
                    sub.filter(|_| moved),
                    deep_open.map(|(j, _)| j),
                ));
                further = deep_open
                    .map(|(_, deep_menu)| self.deep_surface(deep_menu, deep.filter(|_| moved)));
            }
        }
        surface = surface.child(rows).children(under);
        let menu = self.clone();
        let surface = components::on_bounds(surface, move |_, window, cx| {
            let first = menu.state.update(cx, |state, _| {
                let first = !state.initialized;
                state.initialized = true;
                first
            });
            if first {
                menu.focus.focus(window, cx);
            }
        });
        // It comes in as every menu does (`motion::MENU`), in place, its
        // lift under its own rounded edge: a placed menu measures its own
        // box.
        let surface = crate::motion::float_in(
            crate::motion::MENU,
            ("choice-menu-in", self.state.entity_id().as_u64() as usize),
            surface,
            crate::motion::Opens::InPlace,
        );
        // The menu and its open submenu beside it, feet level; a press on
        // either is a press inside.
        let menus = div()
            .flex()
            .items_end()
            .gap(px(S1))
            .on_mouse_down_out({
                let menu = self.clone();
                move |_, window, cx| (menu.on_open)(false, window, cx)
            })
            .child(surface)
            .children(side)
            .children(further);
        let Some(place) = self.place else {
            return menus.into_any_element();
        };
        // Placed from the trigger the last frame laid out — a trigger is
        // drawn before it can open its menu — so the menu stands in place
        // on its first frame.
        let width = self.width.map_or(CHOICE_MENU_MIN_W, rows_float_w);
        let (left, top) = trigger.map_or((place.limit_right, place.floor), |trigger| {
            (f32::from(trigger.left()), f32::from(trigger.top()))
        });
        let left = left.min(place.limit_right - width);
        let floor = top - S3;
        gpui::anchored()
            .anchor(gpui::Anchor::BottomLeft)
            .position(gpui::point(px(left), px(floor)))
            .snap_to_window_with_margin(px(WINDOW_PAD))
            .child(menus)
            .into_any_element()
    }

    /// The `k`th submenu's row: its label, the choice in force and a `›`
    /// at the right, under a hairline. The pointer resting on it opens the
    /// submenu; a click toggles it.
    fn sub_row_face(
        self: &Rc<Self>,
        k: usize,
        submenu: &Submenu,
        cursor: Option<usize>,
        open: bool,
    ) -> Div {
        let lit = cursor == Some(self.sub_row(k)) || open;
        let mut item = MenuItem::new(submenu.label.clone());
        if let Some((path, ink)) = submenu.icon {
            item = item.leading(path, ink);
        }
        let hover = self.clone();
        let toggle = self.clone();
        // A marked submenu row is one more of the menu's rows; a bare one
        // stands past a separator (`rule`).
        let row = div().flex_shrink_0();
        let row = if submenu.icon.is_some() {
            row
        } else {
            row.child(rule())
        };
        row.child(
            item_row(("choice-submenu-row", k), &item, lit, false)
                .debug_selector(move || format!("choice-submenu-row-{k}"))
                .child(chevron_cell(&submenu.value, lit))
                .on_mouse_move(move |_, _, cx| {
                    if !open {
                        hover.open_sub(k, cx);
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if open {
                        toggle.close_sub(cx);
                    } else {
                        toggle.open_sub(k, cx);
                    }
                }),
        )
    }

    /// The open submenu: its own float, its rows `submenu.width` wide, a
    /// `✓` on the choice in force, `sub` the cursor row the keyboard fills;
    /// then its own submenu rows, each with its `›`, the one at `open` open
    /// beside it. Resting on one opens it; resting on a choice shuts it.
    fn sub_surface(
        self: &Rc<Self>,
        submenu: &Submenu,
        sub: Option<usize>,
        open: Option<usize>,
    ) -> Div {
        let mut rows = div()
            .id("choice-sub-rows")
            .flex()
            .flex_col()
            .max_h(px(MENU_MAX_H))
            .overflow_y_scroll();
        for (index, choice) in submenu.choices.iter().enumerate() {
            let pick = self.clone();
            let shut = self.clone();
            rows = rows.child(
                item_row(
                    ("choice-sub", index),
                    &choice.item(false),
                    sub == Some(index),
                    false,
                )
                .debug_selector(move || format!("choice-sub-{index}"))
                .when_some(choice.why.clone(), |row, why| row.tooltip(tooltip(why)))
                .on_mouse_move(move |_, _, cx| shut.close_deep(cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    pick.pick_sub(index, window, cx);
                }),
            );
        }
        for (j, deep) in submenu.submenus.iter().enumerate() {
            let row = submenu.choices.len() + j;
            let lit = sub == Some(row) || open == Some(j);
            let is_open = open == Some(j);
            let hover = self.clone();
            let toggle = self.clone();
            rows = rows.child(
                item_row(
                    ("choice-sub-submenu", j),
                    &MenuItem::new(deep.label.clone()),
                    lit,
                    false,
                )
                .debug_selector(move || format!("choice-sub-submenu-{j}"))
                .child(chevron_cell(&deep.value, lit))
                .on_mouse_move(move |_, _, cx| {
                    if !is_open {
                        hover.open_deep_at(j, cx);
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if is_open {
                        toggle.close_deep(cx);
                    } else {
                        toggle.open_deep_at(j, cx);
                    }
                }),
            );
        }
        components::floating_surface()
            .debug_selector(|| "choice-submenu".into())
            .w(px(rows_float_w(submenu.width)))
            .child(rows)
    }

    /// The list open furthest out (a plugin's commands): its own float,
    /// its rows `deep.width` wide, `at` the cursor row the keyboard fills.
    fn deep_surface(self: &Rc<Self>, deep: &Submenu, at: Option<usize>) -> Div {
        let mut rows = div()
            .id("choice-deep-rows")
            .flex()
            .flex_col()
            .max_h(px(MENU_MAX_H))
            .overflow_y_scroll();
        for (index, choice) in deep.choices.iter().enumerate() {
            let pick = self.clone();
            rows = rows.child(
                item_row(
                    ("choice-deep", index),
                    &choice.item(false),
                    at == Some(index),
                    false,
                )
                .debug_selector(move || format!("choice-deep-{index}"))
                .when_some(choice.why.clone(), |row, why| row.tooltip(tooltip(why)))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    pick.pick_deep(index, window, cx);
                }),
            );
        }
        components::floating_surface()
            .debug_selector(|| "choice-deep-menu".into())
            .w(px(rows_float_w(deep.width)))
            .child(rows)
    }
}

/// A submenu row's right end: the choice in force (none for a bare
/// parent row), then its `›` (the prototype's `right` at `sm`).
pub fn chevron_cell(value: &SharedString, lit: bool) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S2))
        .text_color(rgb(if lit { TEXT } else { TEXT_2 }))
        .when(!value.is_empty(), |cell| cell.child(value.clone()))
        .child(icons::icon(icons::CHEVRON_RIGHT, ICON_SM, TEXT_2))
}

impl RenderOnce for ChoiceMenu {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        use gpui::component::popover::Popover;
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| ChoiceState::default());
        if self.open.is_none() {
            state.update(cx, |state, _| {
                state.cursor = None;
                state.sub = None;
                state.deep = None;
                state.moved = false;
                state.initialized = false;
            });
        } else if state.read(cx).cursor.is_none() {
            let first = start(&self.choices)
                .or_else(|| (!self.submenus.is_empty()).then_some(self.choices.len()));
            state.update(cx, |state, _| state.cursor = first);
        }
        let on_open = self.on_open.clone();
        let mut popover = Popover::new(SharedString::from(format!("choice:{}", self.id)))
            .appearance(false)
            .overlay_closable(false)
            .trigger(QuietTrigger {
                // Pressed while its menu is open (Claude's chips).
                button: if self.open.is_some() {
                    self.trigger.bg(CONTROL_HOVER)
                } else {
                    self.trigger
                },
                measure: self.place.map(|_| state.clone()),
            })
            .open(self.open.is_some())
            .on_open_change(move |open, window, cx| on_open(*open, window, cx));
        if let Some(focus) = self.open {
            let content = Rc::new(ChoiceContent {
                choices: self.choices,
                submenus: self.submenus,
                width: self.width,
                on_pick: self.on_pick,
                on_open: self.on_open,
                return_focus: self.return_focus,
                place: self.place,
                state,
                focus: focus.clone(),
                owner: window.current_view(),
            });
            popover = popover
                .track_focus(&focus)
                .content(move |_, _, cx| content.build(cx));
        }
        popover
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disabled row says why in its tooltip and stays one line — a
    /// disabled Fork never wraps to "a turn is running; stop it first".
    #[test]
    fn a_disabled_rows_reason_is_its_tooltip_not_a_second_line() {
        let item = Item::new("Fork")
            .shortcut("F")
            .disabled_because("a turn is running; stop it first");
        assert!(item.disabled);
        assert_eq!(item.note, None);
        assert_eq!(
            item.why.as_deref(),
            Some("a turn is running; stop it first")
        );
        let mut row = row_face(&item, false, false);
        assert_eq!(row.style().size.height, Some(px(ROW).into()));
    }

    /// Every tooltip Ferrite draws is the measured one (`tooltip`, its
    /// keyed kin): nothing builds the kit's default `Tooltip` itself, and
    /// no kit button is handed bare text, which the kit draws in its own
    /// default (a kit button takes `tooltip_builder(tooltip(..))`).
    #[test]
    fn no_tooltip_falls_back_to_the_kits_default() {
        // Cargo runs a crate's tests in the crate's own directory.
        let crates = std::path::PathBuf::from("..");
        let mut stale = Vec::new();
        let mut dirs = vec![crates];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("menu.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                for (at, line) in text.lines().enumerate() {
                    let code = line.trim_start();
                    if code.starts_with("//") {
                        continue;
                    }
                    if code.contains("Tooltip::new(")
                        || code.contains(".tooltip(\"")
                        || code.contains(".tooltip(format!")
                    {
                        stale.push(format!("{}:{}", path.display(), at + 1));
                    }
                }
            }
        }
        assert!(stale.is_empty(), "the kit's default tooltip at {stale:?}");
    }
    use gpui::{deferred, div, Context, CursorStyle, Render};
    use std::{cell::Cell, rc::Rc};

    struct OcclusionHarness {
        card_hovered: Rc<Cell<bool>>,
        menu_hovered: Rc<Cell<bool>>,
    }

    impl Render for OcclusionHarness {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            let card_hovered = self.card_hovered.clone();
            let menu_hovered = self.menu_hovered.clone();
            div()
                .relative()
                .size(px(300.))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .on_mouse_move(move |_, _, _| card_hovered.set(true)),
                )
                .child(
                    deferred(
                        shell().absolute().top_0().left_0().child(
                            div()
                                .size(px(80.))
                                .on_mouse_move(move |_, _, _| menu_hovered.set(true)),
                        ),
                    )
                    .with_priority(2),
                )
        }
    }

    /// A menu row is UI text at the UI size, its details in the row's own
    /// face, never the code face.
    #[test]
    fn a_picker_row_is_ui_text_through_and_through() {
        let source = include_str!("menu.rs");
        let face = &source[source.find("pub fn row_face").unwrap()..];
        let face = &face[..face.find("\n}\n").unwrap()];
        assert!(!face.contains("FONT_CODE"), "a menu row names no code face");
        let item = Item::new("better-interface")
            .detail("User-invoked, cross-discipline interface work");
        let mut drawn = row_face(&item, false, false);
        assert_eq!(drawn.style().text.font_family.as_deref(), Some(FONT_UI));
        assert_eq!(drawn.style().text.font_size, Some(px(T_MD).into()));
    }

    #[test]
    fn a_live_row_is_a_button_and_a_disabled_one_is_not() {
        let live = Item::new("Rename").shortcut("↵");
        let mut drawn = row(0, &live, false, false);
        assert_eq!(drawn.style().mouse_cursor, Some(CursorStyle::PointingHand));
        let dead = Item::new("Reveal in Finder").disabled(true);
        let mut drawn = row(1, &dead, false, false);
        assert_eq!(drawn.style().mouse_cursor, None);
    }

    /// FL-14: a footer's words and seams are all `TEXT_2` (no faint
    /// `·`), under the float's own separator ink.
    #[test]
    fn a_footer_is_one_muted_line_under_the_float_rule() {
        let mut drawn = footer(&[
            ("\u{2191}\u{2193}", "model"),
            ("\u{23ce}", "apply"),
            ("esc", ""),
        ]);
        assert_eq!(drawn.style().text.color, Some(rgb(TEXT_2).into()));
        assert_eq!(drawn.style().border_color, Some(LINE.into()));
        // The cursor row keeps its bar under the pointer; another row only
        // takes the float's hover ink.
        let cursor = Item::new("Opus 5.5 (1M)");
        let mut drawn = item_row("c", &cursor, true, false);
        assert_eq!(drawn.style().background, Some(HOVER.into()));
        let mut rest = item_row("r", &cursor, false, false);
        assert_eq!(rest.style().background, None);
    }

    #[test]
    fn the_floating_shell_masks_the_cursor_beneath_it() {
        let mut drawn = shell();
        assert_eq!(drawn.style().mouse_cursor, Some(CursorStyle::Arrow));
        assert_eq!(drawn.style().min_size.width, Some(px(MENU_W).into()));
    }

    #[gpui::test]
    fn the_context_menu_blocks_hover_on_the_card_beneath_it(cx: &mut gpui::TestAppContext) {
        let card_hovered = Rc::new(Cell::new(false));
        let menu_hovered = Rc::new(Cell::new(false));
        let (_, window) = cx.add_window_view({
            let card_hovered = card_hovered.clone();
            let menu_hovered = menu_hovered.clone();
            move |_, _| OcclusionHarness {
                card_hovered,
                menu_hovered,
            }
        });
        window.update(|window, cx| window.draw(cx).clear(cx));
        window.simulate_mouse_move(
            gpui::point(px(20.), px(20.)),
            None,
            gpui::Modifiers::default(),
        );

        assert!(menu_hovered.get(), "the pointer still reaches the menu");
        assert!(
            !card_hovered.get(),
            "the covered Thread card must not receive hover"
        );
    }

    #[test]
    fn an_armed_destructive_row_holds_the_fill_and_colours_its_word() {
        let delete = Item::new("Delete thread").destructive();
        let mut drawn = row(2, &delete, false, true);
        assert_eq!(drawn.style().background, Some(HOVER.into()));
        let mut calm = row(2, &delete, false, false);
        assert_eq!(calm.style().background, None);
        assert_eq!(
            components::row_inks(&delete, false, false).label,
            DANGER,
            "a destructive verb is red before it arms, as Claude's"
        );
        assert_eq!(
            components::row_inks(&delete, false, true).label,
            DANGER,
            "armed, the word alone turns blocked"
        );
    }
}

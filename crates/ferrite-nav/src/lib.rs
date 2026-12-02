//! The left navigation column (ADR 0040, the prototype's `.nav`): the nav
//! is the Inbox, one list of Thread rows.
//!
//! - **The head**: the window's traffic lights, the brand and the history
//!   arrows (the cockpit hands those in).
//! - **The search row**: the field, then Factory, Filter, Add project and
//!   New thread.
//! - **The list**: Pinned rows, then the Active rows in the Inbox's order
//!   (pending Decisions first, oldest request first), then, anchored over
//!   the foot whatever the list's length, the **Working**, **Snoozed** and
//!   **Parked** shelves, each a `ROW` header with its count and caret. A
//!   shelf starts folded and remembers its fold (`Settings::open_shelves`);
//!   folded, it still shows the shown Thread's row. Every row is one line
//!   (`row::thread_row`); Snoozed and Parked rows have no status mark, and
//!   Parked shows ten at first and then `Show 25 more`.
//! - **The foot**: the undo bar after a Park or a Snooze, then Settings,
//!   Pull requests and Usage, and at the right free disk and the update
//!   door.
//!
//! Rows move as T3's do (`flip::ListMotion`): one that moves slides from
//! its old place over 150ms, one that enters drops in, one that leaves is
//! drawn as a fading ghost. A shelf's body eases open and shut
//! (`motion::fold_body`), the list's own motion standing still for it.
//!
//! The column stands on the bare ground; the prototype's still glyph wash
//! behind it waits on the renderer's blurred glyphs.
//!
//! Drawing only, like `pane.rs`: the cockpit assembles a `NavState` per
//! frame from O(1) reads plus its project/branch/parked caches —
//! `Store::load` and `Instruments::of` are banned here, which is what keeps
//! the 24-Pane wall smooth with the nav open. Click wiring stays in
//! `cockpit.rs` and `cockpit/nav_list.rs`.
//!
//! Every colour and metric is a `theme` token; this file holds no literal
//! of its own.
//!
//! Out of the Cockpit, in a crate of its own: the nav's elements, the
//! Inbox's rows and toasts (`notifications`), the nav itself (`view`) and
//! the views beside it (the empty board, the toasts). Each view owns its
//! own state, reads what it draws of the window through a `Source`
//! (`ferrite_ui::source`) and says what the operator asks as an event (ADR
//! 0041). Nothing here names the Cockpit, so an edit to one builds and
//! tests without it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::SystemTime;

use ferrite_core::provider::Provider;
use ferrite_core::ThreadKey;

use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, App, Div, FontWeight, Hsla, ScrollHandle, SharedString,
    Stateful,
};

pub use ferrite_pane::mark::{mark, NavTail, RowStatus};
use ferrite_ui::components;
use ferrite_ui::icons::{self, icon};
use ferrite_ui::motion;
use ferrite_ui::theme::*;

mod fade;
pub mod chrome;
pub mod empty_board;
pub mod flip;
pub mod list;
pub mod notifications;
mod row;
pub mod toasts;
pub mod view;
pub use row::{
    ghost_row, mark_of, park_button, pr_line, revive_button, row_age, row_key, snooze_button,
    tag_text, thread_row, wake_button, NavPr, NavPrState, RowDoors, RowKind,
};

pub use ferrite_ui::theme::SIDEBAR_W as WIDTH;

gpui::actions!(
    nav,
    [
        CloseView,
        Focus,
        SelectNext,
        SelectPrevious,
        Open,
        Fold,
        Unfold,
        Rename,
        SelectFirst,
        SelectLast,
        OpenMenu,
        Undo,
        SearchNext,
        SearchPrevious
    ]
);

/// The nav's tooltips (T3's `ui/tooltip.tsx`): `menu::nav_tooltip`'s face,
/// open after `NAV_TOOLTIP_DELAY_MS`, the next within
/// `NAV_TOOLTIP_HANDOFF_MS` at once.
pub trait NavTooltip: gpui::InteractiveElement + Sized {
    fn nav_tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.interactivity().tooltip(ferrite_ui::menu::nav_tooltip(text));
        self.nav_timing()
    }

    /// `nav_tooltip` naming a bound action's key.
    fn nav_action_tooltip(mut self, label: impl Into<SharedString>, action: &str) -> Self {
        self.interactivity()
            .tooltip(ferrite_ui::menu::nav_action_tooltip(label, action));
        self.nav_timing()
    }

    fn nav_timing(mut self) -> Self {
        let tip = self.interactivity();
        tip.tooltip_show_delay(std::time::Duration::from_millis(NAV_TOOLTIP_DELAY_MS));
        tip.tooltip_handoff(std::time::Duration::from_millis(NAV_TOOLTIP_HANDOFF_MS));
        self
    }
}

impl<E: gpui::InteractiveElement> NavTooltip for E {}

/// A row the nav's keyboard can stand on (`cockpit/nav_keys.rs`): a
/// shelf's header, or a Thread's row, wherever it is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavItem {
    Shelf(Shelf),
    Thread(ThreadKey),
}

/// The keyboard's place in the nav: its row, and the blend key that row's
/// hover face reads, so the cursor wears the pointer's face.
#[derive(Clone, Debug, PartialEq)]
pub struct NavCursor {
    pub item: NavItem,
    pub key: SharedString,
}

impl NavCursor {
    pub fn shelf(shelf: Shelf) -> Self {
        NavCursor {
            item: NavItem::Shelf(shelf),
            key: list::shelf_key(shelf),
        }
    }

    /// The key mirrors the row's own (`row::thread_row`).
    pub fn thread(row: &ThreadRow) -> Self {
        NavCursor {
            item: NavItem::Thread(row.key),
            key: row::row_key(row.tag()),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
const INNER_W: f32 = WIDTH - 2.0 * S4;

/// A shelf at the foot of the list (ADR 0040), in drawing order.
pub use ferrite_core::settings::NavShelf as Shelf;

/// The shelves, in the order the list draws them.
pub const SHELVES: [Shelf; 3] = [Shelf::Working, Shelf::Snoozed, Shelf::Parked];

/// What the nav draws this frame (ADR 0040): one list, section by section
/// in drawing order. A Thread is in one section, by priority: snoozed,
/// parked, pinned, working, active. Nothing here is a store read — the
/// cockpit assembles it from O(1) reads plus its caches.
#[derive(Clone, Default, PartialEq)]
pub struct NavState {
    /// Pinned rows (`Settings::pinned_threads`), in pin order.
    pub pinned: Vec<ThreadRow>,
    /// The Inbox: open Threads awaiting the operator, pending Decisions
    /// first, oldest request first, then the latest to arrive.
    pub active: Vec<ThreadRow>,
    /// Working Threads, the latest to start work first.
    pub working: Vec<ThreadRow>,
    /// Snoozed Threads, the soonest to wake first.
    pub snoozed: Vec<ThreadRow>,
    /// Parked Threads, every machine's, in the park order.
    pub parked: Vec<ThreadRow>,
}

impl NavState {
    /// A shelf's rows, folded or not.
    pub fn shelf(&self, shelf: Shelf) -> &[ThreadRow] {
        match shelf {
            Shelf::Working => &self.working,
            Shelf::Snoozed => &self.snoozed,
            Shelf::Parked => &self.parked,
        }
    }

    /// Every open Thread's row, every machine's.
    pub fn open_rows(&self) -> impl Iterator<Item = &ThreadRow> {
        self.pinned
            .iter()
            .chain(&self.active)
            .chain(&self.working)
            .chain(&self.snoozed)
    }
}

/// The section an open Thread is listed in, for `Arrivals`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Pinned,
    Active,
    Working,
    Snoozed,
}

/// When each open Thread came into the section it is listed in. The list
/// and the Working shelf put the latest arrival first, so a Thread comes
/// in at the top (truly done, it leaves Working for the top of the list)
/// and nothing but changing section moves it. A Thread first seen where it
/// is arrived at its last activity then, so a launch keeps the order the
/// work happened in.
#[derive(Default)]
pub struct Arrivals {
    /// `None` until a first-seen Thread's last activity is known.
    at: HashMap<ThreadKey, (Section, Option<SystemTime>)>,
}

impl Arrivals {
    /// Note where each Thread is listed now, with its last activity: one
    /// that moved arrived `now`. A Thread no longer listed is forgotten,
    /// so one that comes back (revived, reopened) is first seen again.
    /// True when any of it changed.
    pub fn note(
        &mut self,
        listed: &[(ThreadKey, Section, Option<SystemTime>)],
        now: SystemTime,
    ) -> bool {
        let mut at = HashMap::with_capacity(listed.len());
        for (thread, section, last_activity) in listed {
            let since = match self.at.get(thread) {
                Some((was, since)) if was == section => since.or(*last_activity),
                Some(_) => Some(now),
                None => *last_activity,
            };
            at.insert(*thread, (*section, since));
        }
        let changed = at != self.at;
        self.at = at;
        changed
    }

    /// When `thread` came into its section.
    pub fn since(&self, thread: ThreadKey) -> Option<SystemTime> {
        self.at.get(&thread).and_then(|(_, since)| *since)
    }

    /// The list's and the Working shelf's order: the latest arrival first,
    /// whatever machine it is on; arrivals alike keep creation order.
    pub fn latest_first(&self, thread: ThreadKey) -> (std::cmp::Reverse<Option<SystemTime>>, ThreadKey) {
        (std::cmp::Reverse(self.since(thread)), thread)
    }
}

/// What a set of rows rolls up to: the most urgent of them. `None` for
/// no rows.
pub fn roll_up<'a>(rows: impl IntoIterator<Item = &'a ThreadRow>) -> Option<RowStatus> {
    rows.into_iter().map(|row| row.status).max()
}

/// One Thread's row (`row::thread_row`), identical whether it is an open
/// Thread or a parked one; only the container differs. Every field is a
/// cache read (`CockpitView::thread_row`).
#[derive(Clone, PartialEq)]
pub struct ThreadRow {
    pub key: ThreadKey,
    pub name: SharedString,
    /// What the Thread is doing right now.
    pub status: RowStatus,
    /// The Project's name, from the facts cache: the badge's monogram and
    /// hue read it.
    pub project: Option<SharedString>,
    /// The board shows this Thread: the row carries the selection.
    pub selected: bool,
    /// Its state's word (C10), which the palette says.
    pub tail: NavTail,
    /// The branch its checkout is on.
    pub branch: Option<SharedString>,
    /// Where it works when that is a worktree (`~/…`).
    pub worktree: Option<SharedString>,
    /// The branch's pull request, on its hover card.
    pub pr: Option<NavPr>,
    /// The Provider running it (an open Thread's, live; a parked one's,
    /// from its log).
    pub provider: Option<Provider>,
    /// Its last activity, which its age reads.
    pub activity_at: Option<SystemTime>,
    /// Pinned (`Settings::pinned_threads`).
    pub pinned: bool,
    /// The titler is writing its title.
    pub retitling: bool,
    /// In the operator's ⌘/⇧-click selection, or swept by a Park press:
    /// it wears `SEL`, and Park takes it with the rest.
    pub picked: bool,
    /// The machine it lives on, when that is not this computer.
    pub elsewhere: Option<Elsewhere>,
}

impl ThreadRow {
    /// What its ids and selectors end with.
    pub fn tag(&self) -> RowTag {
        RowTag::of(self.key, self.elsewhere.is_some())
    }

    /// Its machine is not there: the row stays, dimmed.
    pub fn lost(&self) -> bool {
        self.elsewhere.as_ref().is_some_and(|elsewhere| elsewhere.lost)
    }
}

/// Another machine's Thread, as its row says so (ADR 0045): the line its
/// hover card gives the machine, and its row dimmed while the machine is
/// lost.
#[derive(Clone, Debug, PartialEq)]
pub struct Elsewhere {
    /// The machine's name.
    pub machine: SharedString,
    /// The window cannot reach it now.
    pub lost: bool,
}

/// What a Thread's row's ids and selectors end with: its Thread's number,
/// after its machine's for another machine's Thread — Thread numbers are
/// per Server. This computer's rows keep the bare number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowTag {
    thread: ThreadKey,
    elsewhere: bool,
}

impl RowTag {
    pub fn of(thread: ThreadKey, elsewhere: bool) -> Self {
        Self { thread, elsewhere }
    }

    /// `name-tag`, as a key or a selector.
    pub fn key(self, name: &str) -> SharedString {
        format!("{name}-{self}").into()
    }

    /// `name-tag`, as an element's id.
    pub fn id(self, name: &str) -> gpui::ElementId {
        self.key(name).into()
    }
}

impl std::fmt::Display for RowTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let thread = self.thread.thread().get();
        if self.elsewhere {
            write!(f, "{}-{thread}", self.thread.machine().get())
        } else {
            write!(f, "{thread}")
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ThreadRow {
    /// A row with nothing known but its Thread, name and state.
    pub fn bare(key: ThreadKey, name: impl Into<SharedString>, status: RowStatus) -> Self {
        ThreadRow {
            key,
            name: name.into(),
            status,
            project: None,
            selected: false,
            tail: NavTail::None,
            branch: None,
            worktree: None,
            pr: None,
            provider: None,
            activity_at: None,
            pinned: false,
            retitling: false,
            picked: false,
            elsewhere: None,
        }
    }
}

// ------------------------------------------------------------- measuring

/// The faces' own widths, a character at a time as each lays out alone:
/// what gpui's truncation sums (`LineWrapper::width_for_char`), and what a
/// truncating box is pinned against. Never the glyph's bare advance: the
/// system face lays out wider than its advances at the UI's sizes (its
/// optical size and tracking), so a box sized from them cut a name that
/// fits (`ferri…` for `ferrite`). A sum without kerning errs wide, which
/// keeps a name whole.
///
/// Each character's width is laid out once per face and size and kept
/// (`ADVANCES`): a CoreText line per character on every nav build was most
/// of the nav's draw time.
#[derive(Clone, Copy)]
pub enum Measure<'a> {
    Text(&'a App, f32),
    /// A fixed advance per character, for unit tests.
    #[cfg(any(test, feature = "test-support"))]
    Cells(f32),
}

impl Measure<'_> {
    pub fn inner_width(&self) -> f32 {
        match self {
            Self::Text(_, width) => *width - 2.0 * S4,
            #[cfg(any(test, feature = "test-support"))]
            Self::Cells(_) => INNER_W,
        }
    }

    /// `text` in the platform UI font at `size` and `weight`.
    pub fn ui(&self, text: &str, size: f32, weight: FontWeight) -> f32 {
        self.width(FONT_UI, text, size, weight)
    }

    /// `text` in the code face at `size` and `weight`.
    pub fn code(&self, text: &str, size: f32, weight: FontWeight) -> f32 {
        self.width(FONT_CODE, text, size, weight)
    }

    fn width(&self, family: &'static str, text: &str, size: f32, weight: FontWeight) -> f32 {
        match self {
            Measure::Text(cx, _) => {
                let system = cx.text_system();
                let font = gpui::Font {
                    weight,
                    ..gpui::font(family)
                };
                let id = system.resolve_font(&font);
                ADVANCES.with_borrow_mut(|advances| {
                    text.chars()
                        .map(|ch| {
                            *advances.entry((id, size.to_bits(), ch)).or_insert_with(|| {
                                #[cfg(any(test, feature = "test-support"))]
                                testing::SHAPED.with(|shaped| shaped.set(shaped.get() + 1));
                                f32::from(system.layout_width(id, px(size), ch))
                            })
                        })
                        .sum()
                })
            }
            #[cfg(any(test, feature = "test-support"))]
            Measure::Cells(advance) => text.chars().count() as f32 * advance,
        }
    }
}

thread_local! {
    /// `Measure::Text`'s width of each character, by face, size and character.
    static ADVANCES: RefCell<HashMap<(gpui::FontId, u32, char), f32>> = RefCell::default();
}

/// A line pinned to `width`, cut with an ellipsis where it runs past.
///
/// A pinned line needs a **definite** width on its very first measure.
/// gpui caches a nowrap line's first measure permanently, and taffy only
/// hands a text leaf a definite width when the leaf's flex container is a
/// **column** whose own available width is definite — which taffy derives
/// from the child's own min/max width. Hence: flex **column**, with min and
/// max width pinned to the box. A rename field in the box takes it whole.
fn fitted_in(
    width: f32,
    size: f32,
    ink: Hsla,
    weight: FontWeight,
    text: impl IntoElement,
) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_shrink(1.)
        .min_w_0()
        .w(px(width.max(0.0)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(width.max(0.0)))
                .max_w(px(width.max(0.0)))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(size))
                .font_weight(weight)
                .line_height(px(LH_LG))
                .text_color(ink)
                .child(text),
        )
}

// ------------------------------------------------------------- the column

/// The sidebar (the prototype's `.nav`): `WIDTH` wide on the bare ground,
/// from the window's pad at its top to the pad at its foot, `S4` in from
/// either side, under its still glyph wash; its head, then the nav's own
/// column (`content`).
pub fn column(head: impl IntoElement, body: impl IntoElement) -> Div {
    div()
        .debug_selector(|| "nav-column".into())
        .relative()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .h_full()
        .w(px(WIDTH))
        .py(px(WINDOW_PAD))
        .px(px(S4))
        .font_family(FONT_UI)
        .text_size(px(T_MD))
        .line_height(px(LH_MD))
        .text_color(rgb(TEXT))
        .child(
            ferrite_ui::art::wash(ART.nav)
                .top(px(WINDOW_PAD))
                .bottom(px(WINDOW_PAD)),
        )
        .child(head)
        .child(body)
}

/// The nav's own column under the head, inside the column's `S4` pads of a
/// nav `width` wide, the whole height it is given: the search row, the
/// list, the undo bar and the foot.
pub fn content(width: f32) -> Div {
    div().flex().flex_col().h_full().w(px(width - 2.0 * S4))
}

/// The sidebar's head (the prototype's `.nav-head`): `HEAD` high, the
/// window's traffic lights in their slot, the brand, and at the right
/// `arrows`.
pub fn head(arrows: impl IntoElement) -> Div {
    div()
        .debug_selector(|| "nav-head".into())
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .h(px(HEAD))
        .pl(px(S4))
        .gap(px(S1))
        .child(div().flex_shrink_0().w(px(TRAFFIC_W)))
        .child(
            div()
                .debug_selector(|| "nav-brand".into())
                .ml(px(S2))
                .font_weight(W_STRONG)
                .text_color(rgb(TEXT_2))
                .child("Ferrite"),
        )
        .child(div().flex_1())
        .child(arrows)
}

/// The narrowest the sidebar holds its head whole, the brand `brand` wide:
/// the column's and the head's pads, the traffic lights, the brand and the
/// two arrows, their gaps between.
pub fn head_width(brand: f32) -> f32 {
    2.0 * S4 + TRAFFIC_W + 3.0 * S1 + S2 + brand + 2.0 * CTL + S4
}

fn icon_ink(glyph: &'static str, size: f32, t: f32) -> gpui::Svg {
    icon(glyph, size, TEXT).text_color(motion::mix(
        rgb(TEXT_3).into(),
        rgb(TEXT).into(),
        t,
    ))
}

const EDGE_TAB_KEY: &str = "nav-edge-tab";

/// The sidebar's edge tab: `NAV_EDGE_TAB_W` by `HEAD` on the ground, its
/// caret pointing the way the sidebar would go.
pub fn edge_tab(open: bool) -> Stateful<Div> {
    let t = motion::hover_t(&SharedString::from(EDGE_TAB_KEY));
    let r = px(R_CTL);
    div()
        .id(EDGE_TAB_KEY)
        .debug_selector(|| EDGE_TAB_KEY.into())
        .flex()
        .items_center()
        .justify_center()
        .w(px(NAV_EDGE_TAB_W))
        .h(px(HEAD))
        .rounded_tr(r)
        .rounded_br(r)
        .bg(rgb(GROUND))
        .border_t_1()
        .border_r_1()
        .border_b_1()
        .border_color(LINE)
        .occlude()
        .on_hover(motion::hover_row(EDGE_TAB_KEY.into()))
        .child(
            icon_ink(icons::CARET_RIGHT, ICON_SM, t)
                .when(open, |glyph| {
                    glyph.with_transformation(gpui::Transformation::rotate(gpui::radians(
                        std::f32::consts::PI,
                    )))
                }),
        )
        .tooltip(ferrite_ui::menu::action_tooltip(
            "Toggle sidebar",
            "cockpit::ToggleNav",
        ))
}

/// A chord as it is drawn, its key a capital: `cmd-k` → `⌘K`.
fn chord_glyphs(keys: &str) -> String {
    components::chord_text(keys).to_uppercase()
}

// ------------------------------------------------------------- the list

/// The scrolling list under the head: the only thing in the column that
/// scrolls. Appending rows never moves the view (T3's
/// `overflow-anchor: none`): gpui anchors nothing.
pub fn list_scroll(scroll: &ScrollHandle) -> Stateful<Div> {
    div()
        .id(("nav-list", 0usize))
        .debug_selector(|| "nav-list".into())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(scroll)
}

/// The list's scrollbar (`NAV_SCROLLBAR_GUTTER`): the overlay thumb in
/// the column's right padding, beside the rows rather than over them, so
/// it never covers a count or cuts a selected row's fill. It shows while
/// the tree scrolls and while the pointer is over the nav (`revealed`),
/// then lingers and fades. A sibling of the tree, laid after it.
pub fn scrollbar(scroll: &ScrollHandle, revealed: bool) -> Div {
    components::scrollbar_layer()
        .debug_selector(|| "nav-scrollbar".into())
        .right(px(-S4))
        .child(
            components::scrollbar_bar("nav-scrollbar", scroll)
                .gutter(px(NAV_SCROLLBAR_GUTTER), px(HAIRLINE_W))
                .revealed(revealed),
        )
}

/// The list's edge fades, each drawn while rows run past its edge. Laid
/// after the scroller, so each reads the scroll this frame's layout left.
pub fn edge_fades(scroll: &ScrollHandle) -> [AnyElement; 2] {
    let fill: gpui::Hsla = rgb(GROUND).into();
    let top = div()
        .debug_selector(|| "nav-fade-top".into())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .child(components::edge_fade_over(fill, false, NAV_EDGE_FADE));
    let foot = div()
        .debug_selector(|| "nav-fade-foot".into())
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .child(components::edge_fade_over(fill, true, NAV_EDGE_FADE));
    [
        // As `f32`: the scroller clamps a list that fits to `-0`, which
        // `Pixels`' total order puts below zero.
        fade::past_edge(scroll, |scroll| f32::from(scroll.offset().y) < 0., top)
            .into_any_element(),
        fade::past_edge(
            scroll,
            |scroll| scroll.max_offset().y + scroll.offset().y > px(0.),
            foot,
        )
        .into_any_element(),
    ]
}

/// A Thread's listed row at rest, laid out with fixed advances.
#[cfg(any(test, feature = "test-support"))]
pub fn listed_row(row: &ThreadRow) -> Stateful<Div> {
    thread_row(
        row,
        RowKind::Listed,
        "2h".into(),
        row.name.clone(),
        RowDoors::default(),
        false,
        &Measure::Cells(7.0),
    )
}

/// A refusal from the last change (a Park's, a Snooze's), at the top of
/// the list, until the next change succeeds: a `DANGER` dot and the refusal, dim, wrapping.
/// Colour on the dot, never the row.
pub fn notice(text: SharedString) -> Div {
    notice_row(text, LH_LG)
        .debug_selector(|| "nav-notice".into())
        .py(px(S2))
        .text_size(px(T_SM))
        .text_color(rgb(TEXT_2))
}

/// A machine the window holds and cannot reach, at the top of the list in
/// T3 Code's words for it (`machine_notices`), on the rows' left edge in
/// the sidebar's notice type (T3's `SidebarThreadUndoNotice`: 11px on a
/// 24px line in the muted ink), strong under the pointer as T3's inline
/// button is. A button the cockpit wires: it signs in or tries again.
pub fn machine_notice(
    machine: u32,
    text: SharedString,
    cx: &App,
) -> gpui::component::button::Button {
    let id: gpui::ElementId = ("nav-machine-notice", machine as usize).into();
    let ink = motion::mix(
        rgb(TEXT_2).into(),
        rgb(TEXT).into(),
        motion::hover_t(&ferrite_ui::pointer::hover_key(&id)),
    );
    let clear: Hsla = TRANSPARENT.into();
    components::faded_button(id, clear, clear, clear, ink, cx)
        .debug_selector(move || format!("nav-machine-notice-{machine}"))
        .w_full()
        .h_auto()
        .p_0()
        .child(
            notice_row(text, LH_LG)
                .w_full()
                .text_size(px(T_XS))
                .text_color(ink),
        )
}

/// A notice's row on lines `line` tall, on a row's grid: a `DANGER` dot
/// on the first line in the mark's slot, and its words where a row's
/// title starts.
fn notice_row(text: SharedString, line: f32) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_start()
        .gap(px(S4))
        .px(px(S4))
        .line_height(px(line))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(px(ICON))
                .h(px(line))
                .child(
                    div()
                        .debug_selector(|| "nav-notice-dot".into())
                        .size(px(DOT))
                        .rounded_full()
                        .bg(rgb(DANGER)),
                ),
        )
        .child(
            div()
                .debug_selector(|| "nav-notice-words".into())
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(text),
        )
}

// ------------------------------------------------------------- rename and drag

/// A Thread title that can be renamed: the row's own title text, cut with
/// an ellipsis, and nothing else. It wears **no** hover wash: the double
/// click is the affordance; the row is the control.
pub fn rename_target_thread(tag: RowTag, title: SharedString) -> Stateful<Div> {
    let key = tag.key("rename-thread");
    div()
        .id(tag.id("rename-thread"))
        .debug_selector(move || key.to_string())
        .min_w_0()
        .truncate()
        .child(title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_pane::pane::WallState;

    /// Rule 10 over the nav's render code (`ferrite_ui::face`).
    #[test]
    fn render_code_draws_only_covered_glyphs() {
        ferrite_ui::face::assert_render_code_draws_only_covered_glyphs(&[
            ("lib.rs", include_str!("lib.rs")),
            ("notifications.rs", include_str!("notifications.rs")),
        ]);
    }

    fn thread() -> ThreadRow {
        selected_thread(false)
    }

    fn selected_thread(selected: bool) -> ThreadRow {
        ThreadRow {
            project: Some("ferrite".into()),
            selected,
            tail: NavTail::Age("2h".into()),
            ..ThreadRow::bare(ThreadKey::fixture(0, 8), "thread-08", RowStatus::Idle)
        }
    }

    /// The row (the prototype's `.nrow`): one line `ROW` high, `S4` in and
    /// between its parts, at `R_CTL`.
    #[test]
    fn a_row_is_one_line_of_the_base_set() {
        let mut row = listed_row(&thread());
        let style = row.style();
        assert_eq!(style.size.height, Some(px(ROW).into()));
        assert_eq!(style.corner_radii.top_left, Some(px(R_CTL).into()));
        assert_eq!(style.padding.left, Some(px(S4).into()));
        assert_eq!(style.padding.right, Some(px(S4).into()));
        assert_eq!(style.gap.width, Some(px(S4).into()));
        assert_eq!(style.margin.top, None, "the list's hairline gap parts the rows");
    }

    /// N-5, the selection rule: one selection, on the row of what the board
    /// shows — a fill, never a coloured outline. A row at rest is bare.
    #[test]
    fn one_selection_marks_what_the_board_shows() {
        let fill = |mut drawn: Stateful<Div>| drawn.style().background.clone();
        let active = Some(gpui::Hsla::from(SEL).into());
        assert_eq!(fill(listed_row(&selected_thread(true))), active);
        assert_eq!(fill(listed_row(&thread())), None, "no fill at rest");
    }

    /// The title reads `TEXT_ROW` at rest and `TEXT` under the pointer, on
    /// the shown Thread (at `W_LABEL`) and on a picked row.
    #[test]
    fn the_title_brightens_under_the_pointer_and_when_shown() {
        assert_eq!(row::title_face(&thread(), 0.0), (rgb(TEXT_ROW).into(), W_BODY));
        assert_eq!(row::title_face(&thread(), 1.0), (rgb(TEXT).into(), W_BODY));
        assert_eq!(
            row::title_face(&selected_thread(true), 0.0),
            (rgb(TEXT).into(), W_LABEL)
        );
        let picked = ThreadRow {
            picked: true,
            ..thread()
        };
        assert_eq!(row::title_face(&picked, 0.0), (rgb(TEXT).into(), W_BODY));
    }

    /// Interactive rows use the pointer.
    #[test]
    fn every_nav_row_uses_the_pointer() {
        let cursor = |mut drawn: Stateful<Div>| drawn.style().mouse_cursor;
        assert_eq!(cursor(listed_row(&thread())), Some(gpui::CursorStyle::PointingHand));
    }

    /// The word says one thing, in priority order, and the Pane's head slot
    /// decides it.
    #[test]
    fn the_word_is_one_fact_in_priority_order() {
        use ferrite_pane::pane::HeadSlot;
        let age = || SharedString::from("40m");
        fn of(slot: Option<&HeadSlot>) -> NavTail {
            NavTail::of(RowStatus::Idle, slot, "40m".into())
        }
        assert_eq!(
            of(Some(&HeadSlot::NeedsYou(words::PLAN))),
            NavTail::Waiting(words::PLAN)
        );
        assert_eq!(
            of(Some(&HeadSlot::Failing(Some(3)))),
            NavTail::Failing(Some(3))
        );
        assert_eq!(of(Some(&HeadSlot::Failed)), NavTail::Failed);
        assert_eq!(
            of(Some(&HeadSlot::Working("1m04s".into()))),
            NavTail::Working("1m04s".into())
        );
        assert_eq!(of(Some(&HeadSlot::Working(String::new()))), NavTail::None);
        assert_eq!(of(Some(&HeadSlot::Done)), NavTail::Done);
        assert_eq!(
            NavTail::of(RowStatus::Background, None, age()),
            NavTail::Background
        );
        for quiet in [None, Some(&HeadSlot::Interrupted), Some(&HeadSlot::Parked)] {
            assert_eq!(of(quiet), NavTail::Age(age()));
        }
    }

    /// The word never says `now` (C10).
    #[test]
    fn the_word_never_says_now() {
        let at = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10_000);
        for secs in [0, 1, 30, 59] {
            let age = ferrite_ui::age::since_label(at, at + std::time::Duration::from_secs(secs));
            let tail = NavTail::of(RowStatus::Idle, None, age);
            assert_eq!(tail.text(), None, "{secs}s says nothing");
        }
    }

    /// The marks other surfaces draw (`mark`): green only while it works,
    /// ochre while it waits, red when it failed.
    #[test]
    fn status_marks_say_state_and_green_only_means_live() {
        assert_eq!(RowStatus::Working.ink(), OK);
        assert_eq!(RowStatus::Background.ink(), OK);
        assert_eq!(RowStatus::Failing.ink(), DANGER);
        assert_eq!(RowStatus::Failed.ink(), DANGER);
        assert_eq!(RowStatus::NeedsYou.ink(), WARN);
        assert_eq!(RowStatus::Done.ink(), TEXT_2);
        assert_eq!(RowStatus::Idle.ink(), TEXT_2);
        assert_eq!(RowStatus::Parked.ink(), TEXT_2);
    }

    /// Herdr's four states over Ferrite's own, and a roll-up's order.
    #[test]
    fn a_row_is_one_of_four_states_and_a_heading_rolls_its_rows_up() {
        use WallState::*;
        assert_eq!(
            RowStatus::of(Done, true, true),
            RowStatus::Background,
            "no finish is done while work runs behind Main"
        );
        assert_eq!(RowStatus::of(Idle, true, false), RowStatus::Done);
        assert_eq!(RowStatus::of(Done, false, true), RowStatus::Background);
        assert_eq!(RowStatus::of(Done, false, false), RowStatus::Idle);
        assert_eq!(RowStatus::of(Working, true, true), RowStatus::Working);
        assert_eq!(RowStatus::of(Decision, true, false), RowStatus::NeedsYou);
        assert_eq!(RowStatus::of(Blocked, true, false), RowStatus::Failed);
        let all = [
            RowStatus::Parked,
            RowStatus::Idle,
            RowStatus::Failed,
            RowStatus::Background,
            RowStatus::Working,
            RowStatus::Failing,
            RowStatus::Done,
            RowStatus::NeedsYou,
        ];
        for pair in all.windows(2) {
            assert!(pair[0] < pair[1]);
            assert!(pair[0].attention() <= pair[1].attention(), "{pair:?}");
        }
    }

    /// For every Pane state and either side of unread, the row's mark says
    /// what the Pane says: the ring while it works or waits, a dot for an
    /// unseen finish or a failure, nothing at rest.
    #[test]
    fn every_pane_state_reads_as_one_mark() {
        use ferrite_ui::status_mark::Mark;
        use WallState::*;
        for (state, unread, mark) in [
            (Working, false, Some(Mark::Working)),
            (Failing, false, Some(Mark::Working)),
            (Decision, false, Some(Mark::Working)),
            (Blocked, false, Some(Mark::Dot(DANGER))),
            (Done, true, Some(Mark::Dot(OK))),
            (Done, false, None),
            (Idle, false, None),
            (Parked, false, None),
        ] {
            assert_eq!(
                mark_of(RowStatus::of(state, unread, false)),
                mark,
                "{state:?} unread={unread}"
            );
        }
    }

    /// The sidebar stands on the bare ground, `SIDEBAR_W` wide, between the
    /// window's pads and `S4` in from either side.
    #[test]
    fn the_nav_is_a_bare_column_in_the_window_pad() {
        let mut column = column(div(), div());
        let style = column.style();
        assert_eq!(style.size.width, Some(px(WIDTH).into()));
        assert_eq!(style.padding.top, Some(px(WINDOW_PAD).into()));
        assert_eq!(style.padding.bottom, Some(px(WINDOW_PAD).into()));
        assert_eq!(style.padding.left, Some(px(S4).into()));
        assert_eq!(style.padding.right, Some(px(S4).into()));
        assert_eq!(style.background, None, "the ground shows through");
        let mut head = head(div());
        let style = head.style();
        assert_eq!(style.size.height, Some(px(HEAD).into()));
        assert_eq!(style.padding.left, Some(px(S4).into()));
    }

    #[test]
    fn the_edge_tab_wears_the_ground_and_points_the_way() {
        for open in [true, false] {
            let mut tab = edge_tab(open);
            let style = tab.style();
            assert_eq!(style.background, Some(gpui::Hsla::from(rgb(GROUND)).into()));
            assert_eq!(style.border_color, Some(gpui::Hsla::from(LINE)));
            assert_eq!(style.border_widths.left, None, "no edge on the column's side");
            assert_eq!(style.corner_radii.top_right, Some(px(R_CTL).into()));
            assert_eq!(style.corner_radii.top_left, None);
        }
    }

    /// A title the box cuts ends in an ellipsis on one line.
    #[test]
    fn a_title_is_cut_with_an_ellipsis() {
        let mut title = rename_target_thread(
            RowTag::of(ThreadKey::fixture(0, 1), false),
            "UI test: color tokens and shell commands".into(),
        );
        let style = title.style().clone();
        assert!(style.text.text_overflow.is_some(), "…");
        assert_eq!(style.text.white_space, Some(gpui::WhiteSpace::Nowrap));
        assert_eq!(style.overflow.x, Some(gpui::Overflow::Hidden));
    }

    /// Thread 3 here and Thread 3 on another machine are two rows: each
    /// arrives in its own section at its own time.
    #[test]
    fn a_nav_keeps_two_machines_threads_apart() {
        let here = ThreadKey::fixture(0, 3);
        let there = ThreadKey::fixture(1, 3);
        let start = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);
        let later = start + std::time::Duration::from_secs(60);
        let mut arrivals = Arrivals::default();
        arrivals.note(
            &[(here, Section::Active, Some(start)), (there, Section::Active, Some(start))],
            start,
        );
        arrivals.note(
            &[(here, Section::Active, Some(start)), (there, Section::Working, Some(start))],
            later,
        );
        assert_eq!(arrivals.since(here), Some(start), "this computer's stays put");
        assert_eq!(arrivals.since(there), Some(later), "the other machine's moved");
    }

    /// Machines whose clocks disagree by an hour interleave as their work
    /// happened (F-A4): a machine's times read on this computer's clock
    /// (`ServerClock::local_ms`, as `Cockpit::last_used` reads them), so
    /// the latest arrival tops the list whatever machine it is on.
    #[test]
    fn skewed_clocks_interleave_as_the_work_happened() {
        use ferrite_core::clock::ServerClock;
        const MINUTE: i64 = 60_000;
        let now: i64 = 1_763_900_000_000;
        let hour = 60 * MINUTE;
        let at = |ms: i64| SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64);
        // Each Server said its time as this computer read `now`.
        let fast = ServerClock::sampled(Some(now + hour), now, now);
        let slow = ServerClock::sampled(Some(now - hour), now, now);
        let here = ThreadKey::fixture(0, 1);
        let ahead = ThreadKey::fixture(1, 1);
        let behind = ThreadKey::fixture(2, 1);
        let listed = [
            (here, Section::Active, Some(at(now - 5 * MINUTE))),
            // Two minutes ago on a clock an hour fast.
            (ahead, Section::Active, Some(at(fast.local_ms(now + hour - 2 * MINUTE)))),
            // Nine minutes ago on a clock an hour slow.
            (behind, Section::Active, Some(at(slow.local_ms(now - hour - 9 * MINUTE)))),
        ];
        let mut arrivals = Arrivals::default();
        arrivals.note(&listed, at(now));
        let mut order = vec![behind, here, ahead];
        order.sort_by_key(|thread| arrivals.latest_first(*thread));
        assert_eq!(order, [ahead, here, behind]);
    }

    /// The list's rows travel over T3's 150ms `ease-out`; a row's hover
    /// blends over the prototype's 120ms and the undo bar fades over
    /// Tailwind's 200ms.
    #[test]
    fn the_nav_keeps_its_clocks() {
        assert_eq!(motion::NAV_LIST.duration_ms, 150);
        assert_eq!(motion::NAV_LIST.curve, motion::EASE_OUT_CSS);
        assert_eq!(motion::HOVER_ROW.duration_ms, 120);
        assert_eq!(motion::UNDO_NOTICE.duration_ms, 200);
        assert_eq!(motion::UNDO_NOTICE.curve, motion::EASE_OUT_TW);
        assert_eq!(motion::NAV_TOOLTIP_IN.duration_ms, 150);
        assert_eq!((NAV_TOOLTIP_DELAY_MS, NAV_TOOLTIP_HANDOFF_MS), (150, 400));
    }
}

/// The hover each row's wash was last drawn at: the stale-chrome tests read
/// what is on screen, not the blend.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    use ferrite_core::ThreadKey;
    use gpui::{FontWeight, Hsla, SharedString};

    /// How many characters `Measure::Text` has laid out on this thread.
    pub fn shaped() -> usize {
        SHAPED.with(Cell::get)
    }

    thread_local! {
        pub(super) static SHAPED: Cell<usize> = const { Cell::new(0) };
        pub(super) static DRAWN_HOVER: RefCell<HashMap<SharedString, f32>> =
            RefCell::new(HashMap::new());
        pub(super) static DRAWN_ROWS: RefCell<HashMap<ThreadKey, DrawnRow>> =
            RefCell::new(HashMap::new());
        pub(super) static DRAWN_HOVER_CARD: RefCell<Vec<String>> = RefCell::default();
        static TOAST_RENDERS: Cell<usize> = const { Cell::new(0) };
        static NAV_RENDERS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn built_nav() {
        NAV_RENDERS.with(|renders| renders.set(renders.get() + 1));
    }

    /// How many times the nav has been built on this thread.
    pub fn nav_renders() -> usize {
        NAV_RENDERS.with(Cell::get)
    }

    pub(crate) fn built_toasts() {
        TOAST_RENDERS.with(|renders| renders.set(renders.get() + 1));
    }

    /// How many times the toast float has been built on this thread.
    pub fn toast_renders() -> usize {
        TOAST_RENDERS.with(Cell::get)
    }

    /// The lines under the title of the hover detail last drawn: what it
    /// says beyond the row, in order.
    pub fn drawn_hover_card() -> Vec<String> {
        DRAWN_HOVER_CARD.with(|drawn| drawn.borrow().clone())
    }

    /// A Thread's row as last drawn: its title's ink and weight, its
    /// status mark, whether its actions stood in its age's place, and the
    /// opacity it painted at.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DrawnRow {
        pub title: (Hsla, FontWeight),
        pub mark: Option<ferrite_ui::status_mark::Mark>,
        pub actions: bool,
        pub opacity: f32,
    }

    /// The row for `thread` as last drawn.
    pub fn drawn_row(thread: ThreadKey) -> Option<DrawnRow> {
        DRAWN_ROWS.with(|drawn| drawn.borrow().get(&thread).copied())
    }

    /// The hover the row behind `key` was last drawn at.
    pub fn drawn_hover(key: &str) -> Option<f32> {
        DRAWN_HOVER.with(|drawn| drawn.borrow().get(key).copied())
    }
}

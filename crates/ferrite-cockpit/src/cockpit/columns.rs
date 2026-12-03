//! The columns beside the board: the nav's, the Review's (`beside.rs`)
//! and the right panel's. Each slides open and shut over `SLIDE` (a
//! `motion::Reveal`), the board following the width on screen every frame.
//! The decisions (the nav's auto-fold, the panel's floor) read where each
//! slide ends (`nav_rest_w`, `review_target_w`, `panel_target_w`), so a
//! width sweeping through a
//! threshold never flaps them; a flip mid-slide turns around from the
//! width on screen, and a column sliding out is drawn under an occluding
//! veil, taking no input. Pointer drags, maximize and floor changes land
//! at once; the first frame, a switch to another Pane's panel and reduced
//! motion arrive in place.

use super::*;
use ferrite_ui::motion::{Reveal, SLIDE};
use std::cell::Cell;
use std::time::Instant;

/// One column's slide: how far in this frame draws it, 0 shut → 1 at rest.
struct ColumnSlide {
    reveal: Reveal,
    drawn: f32,
    moving: bool,
}

impl ColumnSlide {
    fn at_rest(open: bool, now: Instant) -> Self {
        let reveal = if open {
            Reveal::open(SLIDE, SLIDE, now)
        } else {
            Reveal::closed(SLIDE, SLIDE, now)
        };
        Self {
            reveal,
            drawn: f32::from(open),
            moving: false,
        }
    }

    fn tend(&mut self, open: bool, now: Instant, reduced: bool) {
        self.reveal.set(open, now, reduced);
        self.drawn = self.reveal.value(now, reduced);
        self.moving = self.reveal.running(now, reduced);
    }

    fn shut(&self, now: Instant, reduced: bool) -> bool {
        self.reveal.shut(now, reduced)
    }
}

struct NavResize {
    start_x: f32,
    start_width: f32,
    width: f32,
}

pub(crate) struct Columns {
    nav_viewport_width: f32,
    nav_brand_width: f32,
    nav_resize: Option<NavResize>,
    nav: ColumnSlide,
    panel: ColumnSlide,
    /// Whose panel the slide draws: the Pane whose panel is open, or was
    /// and is sliding shut.
    panel_owner: Option<PaneIdentity>,
    review: ColumnSlide,
    /// Whose review the Review's column draws: the Pane whose review is
    /// open, or was and is sliding shut.
    review_owner: Option<PaneIdentity>,
    /// The first frame has been tended: what is open by then arrives in
    /// place, with no entrance.
    tended: bool,
    /// The operator folded the nav away (cmd-B), as the launch read it
    /// from settings.
    nav_collapsed: bool,
    /// A window too narrow for the column beside a board folds the nav
    /// (rule 2.7.7): shown, never saved.
    nav_auto_fold: Cell<bool>,
    /// cmd-B held the column open against the auto-fold.
    nav_forced_open: bool,
    /// Measuring with the nav at its full width: what the auto-fold judges
    /// the board by.
    nav_measure_full: Cell<bool>,
}

impl Columns {
    pub(super) fn new(nav_collapsed: bool) -> Self {
        let now = Instant::now();
        Self {
            nav_viewport_width: f32::INFINITY,
            nav_brand_width: 0.0,
            nav_resize: None,
            nav: ColumnSlide::at_rest(true, now),
            panel: ColumnSlide::at_rest(false, now),
            panel_owner: None,
            review: ColumnSlide::at_rest(false, now),
            review_owner: None,
            tended: false,
            nav_collapsed,
            nav_auto_fold: Cell::new(false),
            nav_forced_open: false,
            nav_measure_full: Cell::new(false),
        }
    }

    /// A column slid this frame: the board moves, so frames keep coming.
    pub(super) fn moving(&self) -> bool {
        self.nav.moving || self.panel.moving || self.review.moving
    }

    /// Whose review the Review's column draws, open or sliding shut.
    pub(super) fn review_owner(&self) -> Option<PaneIdentity> {
        self.review_owner
    }

    /// How far in the Review's column is drawn this frame, while it draws.
    pub(super) fn review_drawn(&self) -> Option<f32> {
        self.review_owner.map(|_| self.review.drawn)
    }

    /// Whether the nav is folded: by the operator, or by a window too
    /// narrow for it that cmd-B has not held open.
    pub(super) fn nav_folded(&self) -> bool {
        self.nav_collapsed || (self.nav_auto_fold.get() && !self.nav_forced_open)
    }

    /// Whether the operator folded the nav, whatever the window's width
    /// does.
    pub(super) fn nav_collapsed(&self) -> bool {
        self.nav_collapsed
    }

    /// Whether the window's width folds the nav.
    pub(super) fn nav_auto_folded(&self) -> bool {
        self.nav_auto_fold.get()
    }

    pub(super) fn set_nav_auto_fold(&self, fold: bool) {
        self.nav_auto_fold.set(fold);
    }

    /// cmd-B on a nav the window folded and the operator did not: hold it
    /// open, or let it fold again. False, changing nothing, on any other.
    pub(super) fn toggle_nav_held_open(&mut self) -> bool {
        if self.nav_collapsed || !self.nav_auto_fold.get() {
            return false;
        }
        self.nav_forced_open = !self.nav_forced_open;
        true
    }

    /// Fold the nav or open it, as the operator asks: a fold lets go of a
    /// resize under way. Whether it moved.
    pub(super) fn set_nav_collapsed(&mut self, collapsed: bool) -> bool {
        if self.nav_collapsed == collapsed {
            return false;
        }
        self.nav_collapsed = collapsed;
        if collapsed {
            self.nav_resize = None;
        }
        true
    }

    /// The operator's cmd-B override of the narrow-window fold, as a test
    /// stands a narrow board beside the full column.
    #[cfg(test)]
    pub(super) fn hold_nav_open(&mut self, held: bool) {
        self.nav_forced_open = held;
    }

    /// `measure` with the nav at its full width, however the window folds
    /// it.
    pub(super) fn measured_with_full_nav<T>(&self, measure: impl FnOnce() -> T) -> T {
        self.nav_measure_full.set(true);
        let measured = measure();
        self.nav_measure_full.set(false);
        measured
    }

    /// Whether the board is being measured where the columns' slides end:
    /// with the nav at its full width (`measured_with_full_nav`).
    pub(super) fn measuring_rest(&self) -> bool {
        self.nav_measure_full.get()
    }

    /// Whether the nav's slide ends folded away: never while it is measured
    /// at its full width.
    fn nav_rests_folded(&self) -> bool {
        !self.nav_measure_full.get() && self.nav_folded()
    }
}

/// The board's least width beside the nav: a wider nav gives way to it, down
/// to the nav's own minimum.
const BOARD_MIN_W: f32 = 640.0;

fn clamp_nav_width(preferred: f32, viewport: f32, brand: f32) -> f32 {
    let minimum = ferrite_ui::theme::NAV_MIN_W.max(brand.ceil());
    let maximum = minimum.max(viewport.floor() - BOARD_MIN_W);
    let preferred = if preferred.is_finite() {
        preferred
    } else {
        nav::WIDTH
    };
    preferred.clamp(minimum, maximum)
}

impl CockpitView {
    pub(super) fn nav_expanded_width(&self) -> f32 {
        let preferred = self.columns.nav_resize.as_ref().map_or_else(
            || self.prefs.settings.nav_width_px.unwrap_or(nav::WIDTH),
            |drag| drag.width,
        );
        clamp_nav_width(
            preferred,
            self.columns.nav_viewport_width,
            self.columns.nav_brand_width,
        )
    }

    pub(super) fn measure_nav_width(&mut self, window: &Window, cx: &mut Context<Self>) {
        use ferrite_ui::theme::{FONT_UI, T_MD, TEXT, W_STRONG};
        let previous = self.nav_expanded_width();
        let width = f32::from(window.viewport_size().width);
        if self.columns.nav_viewport_width != width {
            self.cancel_nav_resize();
        }
        self.columns.nav_viewport_width = width;
        let brand = window.text_system().shape_line(
            "Ferrite".into(),
            px(T_MD),
            &[gpui::TextRun {
                len: "Ferrite".len(),
                font: gpui::Font {
                    weight: W_STRONG,
                    ..gpui::font(FONT_UI)
                },
                color: rgb(TEXT).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );
        self.columns.nav_brand_width = nav::head_width(f32::from(brand.width));
        let width = self.nav_expanded_width();
        if previous != width {
            // The Cockpit is drawing: the nav takes the width as it is.
            self.nav_view.update(cx, |nav, cx| nav.set_width(width, cx));
        }
    }

    pub(super) fn cancel_nav_resize(&mut self) {
        self.columns.nav_resize = None;
    }

    pub(super) fn finish_nav_resize(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.columns.nav_resize.take() else {
            return;
        };
        self.change_settings(|settings| settings.nav_width_px = Some(drag.width), cx);
        cx.notify();
    }

    pub(super) fn nav_pointer_moved(
        &mut self,
        position: Point<Pixels>,
        dragging: bool,
        cx: &mut Context<Self>,
    ) {
        if !dragging {
            if self.columns.nav_resize.take().is_some() {
                self.notify_part(parts::Part::Nav, cx);
                cx.notify();
            }
            return;
        }
        let Some(drag) = &mut self.columns.nav_resize else {
            return;
        };
        let width = clamp_nav_width(
            drag.start_width + f32::from(position.x) - drag.start_x,
            self.columns.nav_viewport_width,
            self.columns.nav_brand_width,
        );
        if drag.width != width {
            drag.width = width;
            self.nav_view.read(cx).snap.set(true);
            self.notify_part(parts::Part::Nav, cx);
            cx.notify();
        }
    }

    pub(super) fn nav_resize_rail(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("nav-resize-rail")
            .debug_selector(|| "nav-resize-rail".into())
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(self.nav_width() - ferrite_ui::theme::S4))
            .w(px(2.0 * ferrite_ui::theme::S4))
            .occlude()
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        view.cancel_nav_resize();
                        view.change_settings(|settings| settings.nav_width_px = None, cx);
                        view.notify_part(parts::Part::Nav, cx);
                    } else {
                        let width = view.nav_expanded_width();
                        view.columns.nav =
                            ColumnSlide::at_rest(true, cx.background_executor().now());
                        view.columns.nav_resize = Some(NavResize {
                            start_x: f32::from(event.position.x),
                            start_width: width,
                            width,
                        });
                    }
                    cx.notify();
                }),
            )
            // The rail follows the edge, so a drag ends on it, and its
            // click stops the release before the root's handler hears it.
            .on_click(cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                view.finish_nav_resize(cx);
            }))
    }

    /// Each frame, once the nav's auto-fold and the panel's Pane are
    /// settled and before the board is measured: a column that opened or
    /// shut starts sliding from where it is on screen; a panel sliding shut
    /// is let go when it has.
    pub(super) fn tend_columns(&mut self, cx: &gpui::App) {
        let now = cx.background_executor().now();
        let reduced = ferrite_ui::motion::reduced_motion(cx);
        let nav_open = !self.columns.nav_folded();
        if !nav_open {
            self.cancel_nav_resize();
        }
        let wanted = self.panel_pane(cx).map(|index| self.panes[index].identity);
        let owner_present = self
            .columns
            .panel_owner
            .is_some_and(|owner| self.index_of(owner).is_some());

        let columns = &mut self.columns;
        let first = !std::mem::replace(&mut columns.tended, true);
        if first {
            columns.nav = ColumnSlide::at_rest(nav_open, now);
        }
        columns.nav.tend(nav_open, now, reduced);

        match wanted {
            Some(identity) => {
                let switched = columns.panel_owner.is_some_and(|owner| owner != identity);
                if first || switched {
                    columns.panel = ColumnSlide::at_rest(true, now);
                }
                columns.panel.tend(true, now, reduced);
                columns.panel_owner = Some(identity);
            }
            None if columns.panel_owner.is_some() => {
                columns.panel.tend(false, now, reduced);
                if !owner_present || columns.panel.shut(now, reduced) {
                    columns.panel = ColumnSlide::at_rest(false, now);
                    columns.panel_owner = None;
                }
            }
            None => {}
        }

        let wanted = self.review_pane(cx).map(|index| self.panes[index].identity);
        let owner_present = self
            .columns
            .review_owner
            .is_some_and(|owner| self.index_of(owner).is_some());
        let columns = &mut self.columns;
        match wanted {
            Some(identity) => {
                let switched = columns.review_owner.is_some_and(|owner| owner != identity);
                if first || switched {
                    columns.review = ColumnSlide::at_rest(true, now);
                }
                columns.review.tend(true, now, reduced);
                columns.review_owner = Some(identity);
            }
            None if columns.review_owner.is_some() => {
                columns.review.tend(false, now, reduced);
                if !owner_present || columns.review.shut(now, reduced) {
                    columns.review = ColumnSlide::at_rest(false, now);
                    columns.review_owner = None;
                }
            }
            None => {}
        }
        // A review closed is drawn only while its column slides shut.
        let owner = self.columns.review_owner;
        for pane in &mut self.panes {
            if Some(pane.identity) != owner {
                pane.review.let_go();
            }
        }
    }

    /// The Review's edge grabbed mid-slide: the column lands where it was
    /// going, so the drag starts from the card at rest.
    pub(super) fn land_review(&mut self, cx: &gpui::App) {
        let now = cx.background_executor().now();
        let open = self.review_pane(cx).is_some();
        self.columns.review = ColumnSlide::at_rest(open, now);
        if !open {
            self.columns.review_owner = None;
        }
    }

    /// The panel's edge grabbed mid-slide: the panel lands where it was
    /// going, so the drag starts from the board at rest.
    pub(super) fn land_panel(&mut self, cx: &gpui::App) {
        let now = cx.background_executor().now();
        let open = self.panel_pane(cx).is_some();
        self.columns.panel = ColumnSlide::at_rest(open, now);
        if !open {
            self.columns.panel_owner = None;
        }
    }

    /// The nav's width where its slide ends.
    pub(super) fn nav_rest_w(&self) -> f32 {
        if self.columns.nav_rests_folded() {
            0.0
        } else {
            self.nav_expanded_width()
        }
    }

    /// The nav's width on screen this frame.
    pub(super) fn nav_width(&self) -> f32 {
        if self.columns.measuring_rest() {
            self.nav_rest_w()
        } else {
            self.nav_expanded_width() * self.columns.nav.drawn
        }
    }

    /// The Pane whose panel is drawn this frame: the one open, or the one
    /// sliding shut.
    pub(super) fn panel_drawn_pane(&self, cx: &gpui::App) -> Option<usize> {
        self.panel_pane(cx).or_else(|| {
            self.columns
                .panel_owner
                .and_then(|owner| self.index_of(owner))
        })
    }

    /// The panel's width on screen this frame.
    pub(super) fn panel_column_w(&self, cx: &gpui::App) -> f32 {
        if self.columns.measuring_rest() {
            return self.panel_target_w(cx);
        }
        self.panel_drawn_pane(cx).map_or(0.0, |index| {
            self.panel_rest_w(index) * self.columns.panel.drawn
        })
    }
}

impl CockpitView {
    /// Whether the keyboard is inside a column that is sliding shut. It
    /// draws for a few frames more, but a column that is going holds no
    /// keys: the focus pump takes the keyboard back to where it goes when
    /// a column snaps shut, so ⌥⌘B still reaches the window and a shell or
    /// an editor in the panel hears nothing typed during the slide.
    pub(super) fn closing_holds_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        let panel_closing =
            self.panel_pane(cx).is_none() && self.panel.closing_focus.contains_focused(window, cx);
        let nav_closing = self.columns.nav_folded() && self.nav_view.read(cx).focus.contains_focused(window, cx);
        let review_closing = self
            .columns
            .review_owner
            .and_then(|owner| self.index_of(owner))
            .is_some_and(|index| self.panes[index].review.closing_holds(window, cx));
        panel_closing || nav_closing || review_closing
    }
}

/// Over a column sliding out: it draws, and nothing in it hears the pointer.
pub(super) fn veil() -> Div {
    div()
        .debug_selector(|| "column-veil".into())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
}

impl CockpitView {
    pub(super) fn update_auto_fold(&mut self, window: &Window, cx: &gpui::App) {
        use ferrite_ui::theme::{NAV_AUTO_FOLD_BOARD_W, NAV_AUTO_FOLD_HYSTERESIS, NAV_AUTO_FOLD_PANE_W};
        let held = self.columns.nav_auto_folded();
        let slack = if held { NAV_AUTO_FOLD_HYSTERESIS } else { 0.0 };
        let width = f32::from(window.viewport_size().width);
        let right = self.panel_target_w(cx) + self.columns.measured_with_full_nav(|| self.review_target_w(cx));
        let board = width - self.nav_expanded_width() - right;
        let narrowest = |view: &Self| {
            view.pane_rects(window, cx)
                .iter()
                .map(|(_, rect)| rect.w)
                .fold(f32::INFINITY, f32::min)
        };
        let full = self.columns.measured_with_full_nav(|| narrowest(self));
        let gain = (width - right) / board.max(1.0);
        let folded = full * gain;
        let cramped = full < NAV_AUTO_FOLD_PANE_W + slack && folded >= NAV_AUTO_FOLD_PANE_W;
        let fold = board < NAV_AUTO_FOLD_BOARD_W + slack || cramped;
        self.columns.set_nav_auto_fold(fold);
        // `board_bounds` cached the full-column board while measuring.
        self.board_bounds(window, cx);
    }

    /// cmd-b (#21): fold the nav away, or open it back to the full column.
    pub(super) fn toggle_nav(&mut self, _: &ToggleNav, _window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_nav_now(cx);
    }

    pub(super) fn toggle_nav_now(&mut self, cx: &mut Context<Self>) {
        if self.columns.toggle_nav_held_open() {
            if self.columns.nav_folded() {
                self.nav_view.update(cx, |nav, cx| nav.close_snooze(cx));
            }
            cx.notify();
            return;
        }
        self.set_nav_collapsed(!self.columns.nav_collapsed(), cx);
    }

    pub(super) fn set_nav_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if !self.columns.set_nav_collapsed(collapsed) {
            return;
        }
        if collapsed {
            self.nav_view.update(cx, |nav, cx| nav.close_snooze(cx));
        }
        cx.notify();
    }

    /// The window's left gutter: the nav as far in as it is this frame, or
    /// the window's pad while it is narrower (the prototype's
    /// `.nav[hidden]+.content`). The content card starts at its edge.
    pub(super) fn nav_slot_w(&self) -> f32 {
        self.nav_width().max(ferrite_ui::theme::WINDOW_PAD)
    }

    /// The board in window coordinates, where the shell's row lays it out
    /// (`content_card`): what has to know it before layout does, the
    /// auto-fold and the floats anchored to the board.
    pub(super) fn board_bounds(&self, window: &Window, cx: &gpui::App) -> layout::Rect {
        let bounds = self.board_rect(window.viewport_size(), cx);
        self.board.set(bounds);
        bounds
    }

    /// The board at a window of `viewport`'s size (`board_bounds`), kept
    /// nowhere: what a read of the root may take. The content card stands
    /// the window's pad in from the window's edges and the nav's slot in
    /// from its left; the board is the card under its head, short of the
    /// Review's column and the panel's.
    pub(super) fn board_rect(&self, viewport: gpui::Size<Pixels>, cx: &gpui::App) -> layout::Rect {
        use ferrite_ui::theme::{HEAD, WINDOW_PAD};
        let (x, y) = (self.nav_slot_w(), WINDOW_PAD + HEAD);
        let right = WINDOW_PAD + self.review_column_w(cx) + self.panel_column_w(cx);
        layout::Rect {
            x,
            y,
            w: (f32::from(viewport.width) - x - right).max(0.0),
            h: (f32::from(viewport.height) - y - WINDOW_PAD).max(0.0),
        }
    }

    /// The shown Pane's rect, in window coordinates: the whole board.
    pub(super) fn pane_rects(&self, window: &Window, cx: &gpui::App) -> Vec<(usize, layout::Rect)> {
        self.pane_rects_in(self.board_bounds(window, cx), cx)
    }

    /// The shown Pane's rect (`pane_rects`) on a board at `bounds`.
    pub(super) fn pane_rects_in(&self, bounds: layout::Rect, cx: &gpui::App) -> Vec<(usize, layout::Rect)> {
        self.visible_indices(cx)
            .first()
            .map(|index| vec![(*index, bounds)])
            .unwrap_or_default()
    }

    /// The window (the prototype's `.win`): the nav's slot and the content
    /// card in a row, the window's pad around them but at the nav's side.
    pub(super) fn window_row(&self, card: Div, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::WINDOW_PAD;
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .pt(px(WINDOW_PAD))
            .pr(px(WINDOW_PAD))
            .pb(px(WINDOW_PAD))
            .child(self.nav_slot(cx))
            .child(card)
    }

    /// The content card (the prototype's `.content`): the pane column (the
    /// view head over the board), the Review's column and the side panel in
    /// a row, `R_PANE`, clipping what it holds. Its `LINE` ring hangs a
    /// hairline outside its box, as the prototype's box-shadow does: the
    /// ring is the border of a box a hairline larger all round, which the
    /// clip leaves to the ring.
    pub(super) fn content_card(
        &self,
        head: AnyElement,
        board: Div,
        review: Option<AnyElement>,
        panel: Option<AnyElement>,
    ) -> Div {
        use ferrite_ui::theme::{HAIRLINE_W, LINE, R_PANE};
        let pane_column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(head)
            .child(
                div()
                    .debug_selector(|| "board".into())
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(board),
            );
        div()
            .debug_selector(|| "content-card".into())
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .m(px(-HAIRLINE_W))
            .rounded(px(R_PANE + HAIRLINE_W))
            .border(px(HAIRLINE_W))
            .border_color(LINE)
            .overflow_hidden()
            .child(pane_column)
            .children(review)
            .children(panel)
    }

    /// The nav's slot: the column as far in as it is this frame, its face
    /// pinned to the card's edge and clipped as it slides, under a veil
    /// that takes the pointer while it slides out.
    fn nav_slot(&self, cx: &mut Context<Self>) -> Div {
        let drawn = self.nav_width();
        let slot = div()
            .relative()
            .flex_shrink_0()
            .w(px(self.nav_slot_w()))
            .overflow_hidden();
        if drawn <= 0.0 {
            return slot;
        }
        // The history arrows stand in the sidebar's head while it is open,
        // in the view head while it folds (`view_head`).
        let arrows = (!self.columns.nav_folded()).then(|| self.history_arrows(cx));
        let face = nav::column(nav::head(arrows), self.nav_rows())
            .w(px(self.nav_expanded_width()))
            .absolute()
            .top_0()
            .right_0();
        slot.child(face)
            .when(self.columns.nav_folded(), |column| column.child(columns::veil()))
    }

    /// The sidebar's edge tab, a float over the resize rail on the content
    /// card's left edge: its open side over the card's ring, halfway down
    /// the board.
    pub(super) fn nav_edge_tab(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let open = !self.columns.nav_folded();
        let board = self.board_bounds(window, cx);
        div()
            .absolute()
            .top(px(board.y))
            .h(px(board.h))
            .left(px(board.x - ferrite_ui::theme::HAIRLINE_W))
            .flex()
            .items_center()
            .child(nav::edge_tab(open).on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.toggle_nav_now(cx);
                }),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{clamp_nav_width, nav::WIDTH};
    use ferrite_ui::theme::NAV_MIN_W;

    #[test]
    fn sidebar_width_preserves_the_brand_and_main_content() {
        assert_eq!(clamp_nav_width(WIDTH, 1440.0, 180.0), WIDTH);
        assert_eq!(clamp_nav_width(100.0, 1440.0, 180.0), NAV_MIN_W);
        assert_eq!(clamp_nav_width(100.0, 1440.0, 226.2), 227.0);
        assert_eq!(clamp_nav_width(1000.0, 1440.9, 180.0), 800.0);
        assert_eq!(clamp_nav_width(WIDTH, 700.0, 226.2), 227.0);
        assert_eq!(clamp_nav_width(f32::NAN, 1440.0, 180.0), WIDTH);
        assert_eq!(clamp_nav_width(f32::INFINITY, 1440.0, 180.0), WIDTH);
    }
}

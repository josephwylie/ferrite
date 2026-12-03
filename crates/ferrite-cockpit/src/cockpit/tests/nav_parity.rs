//! The nav's parity behaviour: the selection following the board (N-5),
//! the scrollbar beside the rows, the one seam (N-8) and the rail.

use super::*;

fn sorted_threads(core: &Cockpit) -> Vec<ThreadKey> {
    let mut threads = core.threads();
    threads.sort();
    threads
}

#[gpui::test]
fn the_nav_scrollbar_sits_beside_the_rows(cx: &mut TestAppContext) {
    use ferrite_ui::theme::NAV_SCROLLBAR_GUTTER;
    let (core, _fake) = cockpit("nav-scrollbar-gutter", 2);
    let threads = sorted_threads(&core);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    // The panel off, so the board leaves the nav its full column at 1000.
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    let column = cx.debug_bounds("nav-column").expect("the column");
    let bar = cx.debug_bounds("nav-scrollbar").expect("the scrollbar");
    assert_eq!(bar.right(), column.right(), "in the column's padding, at its edge");
    let strip = bar.right() - px(NAV_SCROLLBAR_GUTTER);
    for thread in threads {
        let row = cx
            .debug_bounds(format!("nav-thread-{}", thread.thread().get()).leak())
            .expect("a row");
        assert!(row.right() <= strip, "{row:?} ends before the strip");
    }
}

/// The window (the prototype's `.win`): the sidebar on the bare ground
/// from the window's edge, its top and foot the window's pad in; the one
/// content card from the sidebar's edge to the window's pad, its `LINE`
/// ring a hairline outside it. Folded, the card takes the window's pad
/// from its left edge too.
#[gpui::test]
fn the_content_card_starts_at_the_sidebars_edge(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{HAIRLINE_W, WINDOW_PAD};
    let (core, _fake) = cockpit("nav-one-seam", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1400.), px(700.)));
    tick(cx);
    let column = cx.debug_bounds("nav-column").expect("the column");
    assert!(cx.debug_bounds("nav-seam").is_none(), "no seam");
    assert_eq!(column.left(), px(0.), "at the window edge");
    assert_eq!(column.top(), px(WINDOW_PAD), "the window's pad in");
    assert_eq!(column.bottom(), px(700. - WINDOW_PAD));
    let width = view.read_with(cx, |view, _| view.nav_width());
    assert!((width - f32::from(column.right())).abs() < 0.5, "the column is the nav's width");
    let board = cx.debug_bounds("board").expect("the board");
    assert_eq!(board.left(), column.right(), "the board starts at the column's edge");
    let ring = cx.debug_bounds("content-card").expect("the card's ring");
    assert_eq!(ring.left(), column.right() - px(HAIRLINE_W), "a hairline outside the card");
    assert_eq!(ring.top(), px(WINDOW_PAD - HAIRLINE_W));
    assert_eq!(ring.bottom(), px(700. - WINDOW_PAD + HAIRLINE_W));
    assert_eq!(ring.right(), px(1400. - WINDOW_PAD + HAIRLINE_W));
    view.update(cx, |view, cx| view.set_nav_collapsed(true, cx));
    tick(cx);
    assert!(cx.debug_bounds("nav-column").is_none(), "folded, no column");
    view.read_with(cx, |view, _| {
        assert_eq!(view.nav_width(), 0.0, "folded");
    });
    let board = cx.debug_bounds("board").expect("the board");
    assert_eq!(board.left(), px(WINDOW_PAD), "folded, the card takes the window's pad");
}

#[gpui::test]
fn the_edge_tab_folds_and_opens_the_nav(cx: &mut TestAppContext) {
    use ferrite_ui::theme::{HAIRLINE_W, HEAD, NAV_EDGE_TAB_W, S4, TRAFFIC_W, TRAFFIC_X, WINDOW_PAD};
    let (core, _fake) = cockpit("nav-edge-tab", 2);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    let column = cx.debug_bounds("nav-column").expect("open, the column");
    let tab = cx.debug_bounds("nav-edge-tab").expect("the tab");
    assert!((tab.left() - column.right()).abs() <= px(HAIRLINE_W), "on the card's edge: {tab:?}");
    let middle = (WINDOW_PAD + HEAD + 900. - WINDOW_PAD) / 2.;
    assert!((tab.center().y - px(middle)).abs() <= px(0.5), "at the card's mid-height under its head");
    let back = cx.debug_bounds("history-back").expect("the back arrow");
    assert!(back.bottom() <= px(WINDOW_PAD + HEAD), "open, back sits in the sidebar's head: {back:?}");
    assert!(back.right() <= column.right(), "inside the sidebar");
    assert!(cx.debug_bounds("nav-collapse").is_none(), "no other fold control");

    cx.simulate_click(tab.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.columns.nav_folded()), "the tab folds it");
    assert!(cx.debug_bounds("nav-column").is_none(), "folded, the column goes away");
    let tab = cx.debug_bounds("nav-edge-tab").expect("the tab stays");
    assert_eq!(tab.left(), px(WINDOW_PAD - HAIRLINE_W), "on the card's edge at the window's pad");
    assert_eq!(tab.size.width, px(NAV_EDGE_TAB_W));
    let back = cx.debug_bounds("history-back").expect("the back arrow");
    assert_eq!(back.left(), px(TRAFFIC_X + TRAFFIC_W + S4), "beside the traffic lights");

    cx.simulate_click(tab.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(!view.read_with(cx, |view, _| view.columns.nav_folded()), "and opens it");
    assert!(cx.debug_bounds("nav-column").is_some());
}

/// A point on the resize rail clear of the edge tab, which hangs at the
/// rail's middle.
fn rail_grip(cx: &mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels> {
    let rail = cx.debug_bounds("nav-resize-rail").unwrap();
    gpui::point(rail.center().x, rail.top() + rail.size.height / 4.)
}

#[gpui::test]
fn resizing_the_sidebar_persists_and_resets_without_losing_collapse(cx: &mut TestAppContext) {
    use ferrite_nav::WIDTH;
    let (core, _fake) = cockpit("nav-resize", 1);
    let title: &'static str = format!("nav-title-{}", core.threads()[0].thread().get()).leak();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let dir = scratch("nav-resize-settings");
    std::fs::create_dir_all(&dir).unwrap();
    view.update(cx, |view, _| {
        view.prefs.dir = dir.clone();
        view.prefs.settings.nav_width_px = None;
    });
    hide_panel(&view, cx);
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
    tick(cx);
    let before = cx.debug_bounds("nav-column").unwrap();
    let title_width = cx.debug_bounds(title).unwrap().size.width;
    assert_eq!(before.size.width, px(WIDTH));
    let dragged = WIDTH + 64.0;
    let start = rail_grip(cx);
    let end = start + gpui::point(px(64.0), px(0.0));
    cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(dragged));
    assert_eq!(cx.debug_bounds(title).unwrap().size.width, title_width + px(64.0));
    assert_eq!(view.read_with(cx, |view, _| view.prefs.settings.nav_width_px), None);
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: end,
        modifiers: gpui::Modifiers::none(),
        click_count: 1,
    });
    tick(cx);
    assert_eq!(ferrite_core::settings::Settings::load(&dir).unwrap().nav_width_px, Some(dragged));
    assert_eq!(cx.debug_bounds("board").unwrap().left(), px(dragged));

    cx.simulate_resize(gpui::size(px(900.0), px(900.0)));
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(260.0));
    assert_eq!(ferrite_core::settings::Settings::load(&dir).unwrap().nav_width_px, Some(dragged));
    cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(dragged));
    view.update(cx, |view, cx| view.set_nav_collapsed(true, cx));
    tick(cx);
    assert!(cx.debug_bounds("nav-resize-rail").is_none());
    view.update(cx, |view, cx| view.set_nav_collapsed(false, cx));
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(dragged));

    let at = rail_grip(cx);
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: gpui::Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: gpui::Modifiers::none(),
        click_count: 2,
    });
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(WIDTH));
    assert_eq!(ferrite_core::settings::Settings::load(&dir).unwrap().nav_width_px, None);
    assert!(!view.read_with(cx, |view, _| view.columns.nav_folded()));

    // As narrow as it goes, the head stays whole: the brand clear of the
    // arrows, both inside the column.
    view.update(cx, |view, cx| {
        view.prefs.settings.nav_width_px = Some(0.0);
        cx.notify();
    });
    tick(cx);
    let column = cx.debug_bounds("nav-column").unwrap();
    assert_eq!(column.size.width, px(ferrite_ui::theme::NAV_MIN_W));
    let brand = cx.debug_bounds("nav-brand").expect("the brand");
    let back = cx.debug_bounds("history-back").expect("the back arrow");
    let forward = cx.debug_bounds("history-forward").expect("the forward arrow");
    assert!(brand.right() < back.left(), "the brand clear of the arrows: {brand:?} {back:?}");
    assert!(forward.right() <= column.right(), "the arrows inside the column");
}

#[gpui::test]
fn collapsing_the_sidebar_cancels_an_uncommitted_resize(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("nav-resize-cancel", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    hold_nav_open(&view, cx);
    view.update(cx, |view, _| view.prefs.settings.nav_width_px = Some(300.0));
    cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
    tick(cx);
    let start = rail_grip(cx);
    cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(start + gpui::point(px(80.0), px(0.0)), Some(MouseButton::Left), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(380.0));
    view.update(cx, |view, cx| {
        view.set_nav_collapsed(true, cx);
        view.finish_nav_resize(cx);
        assert_eq!(view.prefs.settings.nav_width_px, Some(300.0));
    });
    tick(cx);
    view.update(cx, |view, cx| view.set_nav_collapsed(false, cx));
    tick(cx);
    assert_eq!(cx.debug_bounds("nav-column").unwrap().size.width, px(300.0));
}

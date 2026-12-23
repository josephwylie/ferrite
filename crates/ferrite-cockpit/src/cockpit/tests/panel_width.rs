//! The Panel's width: the one the operator drags to is theirs, and every
//! tab draws at it.
use super::*;
use crate::cockpit::panel::least_w;
use crate::cockpit::surfaces::SurfaceId;
use ferrite_ui::theme::{CAPTION_ALLOWANCE, DOCK_THREAD_MIN_W, FILES_TREE_W, SIDE_PANEL_DEFAULT_W};
use std::time::Duration;

fn window<'a>(
    name: &str,
    width: f32,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    ThreadKey,
    &'a mut gpui::VisualTestContext,
) {
    let (core, _fake, _checkout) = bound_cockpit(name, Provider::Claude);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(width), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    (view, thread, cx)
}

fn drawn(cx: &mut gpui::VisualTestContext) -> f32 {
    f32::from(
        cx.debug_bounds("panel")
            .expect("the Panel is open")
            .size
            .width,
    )
}

fn chosen(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<f32> {
    view.read_with(cx, |view, _| view.panel.surfaces.width())
}

/// Drag the Panel's left edge until the Panel is `width` wide.
fn drag_to(width: f32, window: f32, cx: &mut gpui::VisualTestContext) {
    let edge = cx.debug_bounds("panel-edge").expect("the edge").center();
    let to = gpui::point(px(window - ferrite_ui::theme::WINDOW_PAD - width), edge.y);
    cx.simulate_mouse_down(edge, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::none());
    tick(cx);
}

fn show(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    id: SurfaceId,
    cx: &mut gpui::VisualTestContext,
) {
    view.update(cx, |view, cx| view.upsert_surface(thread, id, cx));
    leap(cx, Duration::from_secs(1));
}

/// The operator's click on the Overview tab, once the strip's left chevron
/// has brought it back into view: showing a tool scrolls the strip to it,
/// and in a strip that overflows that can take the first tab out of sight.
fn back_to_overview(cx: &mut gpui::VisualTestContext) {
    settles(cx);
    let mut presses = 0;
    let tab = loop {
        let tab = cx.debug_bounds("panel-tab-Overview").expect("the Overview tab");
        let strip = cx.debug_bounds("panel-tabs").expect("the strip");
        if tab.left() >= strip.left() {
            break tab.center();
        }
        presses += 1;
        assert!(presses < 20, "the chevron brings the Overview tab back: {tab:?} {strip:?}");
        let left = cx
            .debug_bounds("panel-tabs-left")
            .expect("a chevron toward the Overview tab out of view");
        cx.simulate_click(left.center(), gpui::Modifiers::none());
        settles(cx);
    };
    cx.simulate_click(tab, gpui::Modifiers::none());
    leap(cx, Duration::from_secs(1));
}

/// Never dragged, the Panel gives way before it folds the nav, and takes its
/// full default back with room for it. As dragged, it gives way to nothing.
#[gpui::test]
fn an_undragged_panel_leaves_the_nav_its_room(cx: &mut TestAppContext) {
    let small = 1200. + CAPTION_ALLOWANCE;
    let (view, _, cx) = window("panel-width-yields", small, cx);
    let nav = |cx: &mut gpui::VisualTestContext| cx.debug_bounds("nav-column").is_some();
    let yielded = drawn(cx);
    assert!(yielded >= least_w() && yielded < SIDE_PANEL_DEFAULT_W, "{yielded}");
    assert!(nav(cx), "the nav stands");
    view.update(cx, |view, cx| view.set_nav_collapsed(true, cx));
    leap(cx, Duration::from_secs(1));
    assert_eq!((nav(cx), drawn(cx)), (false, yielded), "folding the nav moves no edge of the Panel");
    view.update(cx, |view, cx| view.set_nav_collapsed(false, cx));
    leap(cx, Duration::from_secs(1));
    cx.simulate_resize(gpui::size(px(1600.), px(900.)));
    leap(cx, Duration::from_secs(1));
    assert_eq!((nav(cx), drawn(cx)), (true, SIDE_PANEL_DEFAULT_W));
    let to = 520. + CAPTION_ALLOWANCE;
    drag_to(to, 1600., cx);
    cx.simulate_resize(gpui::size(px(small), px(900.)));
    leap(cx, Duration::from_secs(1));
    assert_eq!((nav(cx), drawn(cx)), (false, to), "the operator's own width stays");
}

/// A drag made on any tab is the width every tab draws at: Files at it,
/// and Overview after.
#[gpui::test]
fn a_drag_on_any_tab_is_every_tabs_width(cx: &mut TestAppContext) {
    let (view, thread, cx) = window("panel-width-drag", 1400., cx);
    show(&view, thread, SurfaceId::Files, cx);
    assert_eq!(drawn(cx), SIDE_PANEL_DEFAULT_W, "Files at the Panel's width");
    let to = 380. + CAPTION_ALLOWANCE;
    drag_to(to, 1400., cx);
    assert_eq!(chosen(&view, cx), Some(to), "what the pointer chose");
    assert_eq!(drawn(cx), to, "Files follows the drag");
    show(&view, thread, SurfaceId::Overview, cx);
    assert_eq!(drawn(cx), to, "Overview is the width chosen");
}

/// At each window width, each tool opened and left again: the width chosen
/// is the one saved, every tab draws at it, and the chat keeps its
/// least. Each width is wider by the head's allowance, which the Panel
/// takes from the window, and the window by the content card's two pads.
#[gpui::test]
fn every_tool_leaves_the_chosen_width_alone_at_any_window_width(cx: &mut TestAppContext) {
    let pads = 2. * ferrite_ui::theme::WINDOW_PAD;
    for (window_w, chosen_w) in [(800., 360.), (1000., 380.), (1400., 440.)] {
        let (window_w, chosen_w) = (window_w + CAPTION_ALLOWANCE + pads, chosen_w + CAPTION_ALLOWANCE);
        let (view, thread, cx) = window(&format!("panel-width-{window_w}"), window_w, cx);
        drag_to(chosen_w, window_w, cx);
        let saved = chosen(&view, cx);
        assert!(saved >= Some(least_w()));
        let rest = drawn(cx);
        for id in [SurfaceId::Files, SurfaceId::Changes, SurfaceId::Browser] {
            show(&view, thread, id.clone(), cx);
            assert_eq!(drawn(cx), rest, "{id:?} at the chosen width at {window_w}");
            if id == SurfaceId::Files {
                let tree = f32::from(cx.debug_bounds("files-tree-column").expect("the tree").size.width);
                let editor = f32::from(cx.debug_bounds("files-editor").expect("the editor").size.width);
                assert_eq!(tree, FILES_TREE_W, "the tree keeps its width at {window_w}");
                assert!(editor > 0., "the editor takes the rest at {window_w}: {editor}");
            }
            let card = cx.update(|window, cx| view.read(cx).pane_rects(window, cx))[0].1;
            assert!(
                card.w >= DOCK_THREAD_MIN_W,
                "chat keeps its least beside {id:?} at {window_w}: {}",
                card.w
            );
            back_to_overview(cx);
            assert_eq!(chosen(&view, cx), saved, "{id:?} at {window_w}");
            assert_eq!(drawn(cx), rest, "Overview again after {id:?} at {window_w}");
        }
        view.update(cx, |view, cx| view.new_terminal_surface(thread, cx));
        tick(cx);
        show(&view, thread, SurfaceId::Overview, cx);
        assert_eq!(chosen(&view, cx), saved, "terminal at {window_w}");
        assert_eq!(
            drawn(cx),
            rest,
            "Overview again after a terminal at {window_w}"
        );
    }
}

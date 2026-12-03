//! When a request or a finish toasts, and where its toast stands.
#[allow(unused_imports)]
use super::*;

/// FL-18 and C8: a request from a Thread off the focused Pane rings, but
/// with the nav open its row is the queue and no toast draws; with the nav
/// folded it toasts as one float `TOAST_W` wide, `TOAST_GAP` in from the
/// top right corner of the board's pane (the prototype's `.toast`) — never
/// over a Details card or the right panel.
#[gpui::test]
fn a_request_toast_stands_in_the_panes_top_right_corner(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("toast-side", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    let off_focus = view.read_with(cx, |view, cx| {
        threads
            .iter()
            .copied()
            .find(|thread| Some(*thread) != view.focused_thread(cx))
            .unwrap()
    });
    let stream = threads
        .iter()
        .position(|thread| *thread == off_focus)
        .unwrap();
    fake.streams.borrow()[stream]
        .send(super::decision("toast-side"))
        .unwrap();
    tick(cx);
    ring(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.toasts.read(cx).needs_you().toasts().len(), 1, "it rings");
    });
    let selector: &'static str = format!("toast-{}", off_focus.thread().get()).leak();
    assert!(
        cx.debug_bounds(selector).is_none(),
        "the nav is open: its row is the queue, nothing toasts"
    );
    view.update(cx, |view, cx| view.set_nav_collapsed(true, cx));
    ring(cx);
    let toast = cx
        .debug_bounds(selector)
        .expect("the nav folded: it toasts");
    use ferrite_ui::theme::{TOAST_GAP, TOAST_W};
    let shown = cx.debug_bounds("panel").expect("the premise: the panel shows");
    let head = cx.debug_bounds("view-head").expect("the pane's head");
    // Over the pane's head, `TOAST_GAP` in from its top and from the
    // panel's left, or from a Details card standing there: neither is ever
    // covered.
    let card = cx.debug_bounds("details-card");
    let edge = card.map_or(shown.left(), |card| card.left().min(shown.left()));
    assert!(
        (toast.size.width - px(TOAST_W)).abs() <= px(1.),
        "{TOAST_W} wide: {toast:?}"
    );
    assert!(
        (toast.right() - (edge - px(TOAST_GAP))).abs() <= px(1.),
        "{TOAST_GAP} in from {edge:?}: {toast:?}, Details card {card:?}"
    );
    assert!(
        (toast.top() - (head.top() + px(TOAST_GAP))).abs() <= px(1.),
        "{TOAST_GAP} under the pane's top {head:?}: {toast:?}"
    );
    assert!(
        card.is_none_or(|card| !card.intersects(&toast)),
        "{toast:?} covers the Details card {card:?}"
    );
    assert!(
        !shown.intersects(&toast),
        "{toast:?} covers the panel {shown:?}"
    );
    // The kit's toasts are not this float: they stand on the Composer's
    // right edge (`toast_home`, ADR 0048 §2).
    let composer = cx.debug_bounds("composer-block").expect("the Composer");
    let window = cx.update(|window, _| window.viewport_size());
    let kit_right = cx.update(|_, cx| gpui::component::Theme::global(cx).notification.margins.right);
    assert!(
        (window.width - kit_right - composer.right()).abs() <= px(1.),
        "the kit's toasts stand on the Composer's right edge: margin {kit_right:?}, Composer {composer:?}"
    );
}

/// A finished turn keeps its toast rule: with the nav folded, a Thread off
/// screen toasts its finish, and a press anywhere on the toast lands on
/// that Thread, the toast gone at once.
#[gpui::test]
fn a_finish_toast_pressed_lands_on_its_thread(cx: &mut TestAppContext) {
    // One Thread on screen, and another off it.
    let (mut core, fake) = cockpit("toast-geometry", 3);
    let threads = core.threads();
    let _ = core.send(threads[2], "task".into());
    core.pump();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    view.update(cx, |view, cx| {
        view.focus_thread(threads[0], cx);
        view.set_nav_collapsed(true, cx);
    });
    tick(cx);
    fake.streams.borrow()[2]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    ring(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.toasts.read(cx).needs_you().toasts().len(), 1, "one toast, off screen")
    });
    let selector: &'static str = format!("toast-{}", threads[2].thread().get()).leak();
    let toast = cx.debug_bounds(selector).expect("the toast is up");
    cx.simulate_click(toast.center(), gpui::Modifiers::none());
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused_thread(cx), Some(threads[2]), "it landed on its Thread");
        assert!(
            view.toasts.read(cx).needs_you().toasts().is_empty(),
            "a Thread on screen has no toast"
        )
    });
    assert!(cx.debug_bounds(selector).is_none());
}

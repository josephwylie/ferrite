//! The Review's column (`beside.rs`): a column of the content card beside
//! the pane column, at the prototype's 1.1 : 1, its head level with the
//! view head. It slides open and shut as the side panel does, the Pane
//! giving way and taking the room back, turns around mid-flight, never
//! slides again for a scope switched in place, keeps the width its edge
//! is dragged to, takes the panel's place, and snaps under reduced motion.

use super::*;
use ferrite_ui::theme::{HAIRLINE_W, HEAD, MOTION_SLIDE, READER_SHARE, WINDOW_PAD};

/// The focused Pane's Review, shown in the column as the Changes tab's
/// button opens one, no checkout read.
fn read(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let index = view.focused(cx);
        let review = view.panes[index].review.review().unwrap_or_else(|| {
            let composer = view.panes[index].read(cx).composer.clone();
            let reading = view.prefs.settings.reading_size;
            cx.new(|cx| {
                ferrite_review::ReviewView::new(
                    composer,
                    ferrite_reviewr::model::Scope::Uncommitted,
                    reading,
                    cx,
                )
            })
        });
        view.panes[index].review.show(review);
        cx.notify();
    });
    cx.run_until_parked();
}

fn close(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| view.close_review(0, cx));
    cx.run_until_parked();
}

/// Deliver the frames the last draw asked for: how many it asked for.
fn frame(cx: &mut gpui::VisualTestContext) -> usize {
    let frames = cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    frames
}

/// Step the clock `ms` and draw the frame due then.
fn at(ms: u64, cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    frame(cx);
}

fn settle(cx: &mut gpui::VisualTestContext) {
    for _ in 0..64 {
        if frame(cx) == 0 {
            return;
        }
        cx.executor().advance_clock(Duration::from_millis(16));
    }
    panic!("the window never stopped asking for frames");
}

/// The shown Pane's rect as the last frame drew it.
fn pane(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> layout::Rect {
    cx.update(|window, cx| {
        view.read(cx)
            .pane_rects(window, cx)
            .into_iter()
            .next()
            .expect("the Pane is on the board")
            .1
    })
}

/// The Pane's width with the Review at rest beside it, on a card `card`
/// wide: the card less the Review's share, its hairline the Review's.
fn beside(card: f32) -> f32 {
    (card - HAIRLINE_W) * (1.0 - READER_SHARE)
}

fn solo<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
    ferrite_ui::motion::testing::drive();
    let (core, _fake) = cockpit(name, 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    settle(cx);
    (view, cx)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.0
}

/// At rest the Review is the prototype's `.reader`: the content card's
/// right column at 1.1 : 1 against the pane column, from the card's top
/// (its head level with the view head) to its foot, with no ring of its
/// own.
#[gpui::test]
fn the_review_is_a_column_of_the_content_card(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-column", cx);
    let card = pane(&view, cx);
    read(&view, cx);
    settle(cx);
    let column = cx.debug_bounds("review-column").expect("the column is drawn");
    let head = cx.debug_bounds("review-head").expect("its head");
    assert!(near(f32::from(column.right()), 1440. - WINDOW_PAD), "on the card's right edge: {column:?}");
    assert!(near(f32::from(column.top()), WINDOW_PAD), "from the card's top: {column:?}");
    assert!(near(f32::from(column.bottom()), 900. - WINDOW_PAD), "to its foot: {column:?}");
    assert!(
        near(f32::from(column.size.width), card.w - beside(card.w)),
        "its share of the card: {column:?} of {}",
        card.w
    );
    assert!(near(pane(&view, cx).w, beside(card.w)), "the Pane has the rest");
    assert!(near(f32::from(head.size.height), HEAD), "its head is the view head's height: {head:?}");
    assert!(near(f32::from(head.top()), WINDOW_PAD), "level with it: {head:?}");
    assert!(near(f32::from(head.left()), f32::from(column.left()) + HAIRLINE_W), "inside its hairline");
}

/// Opening, the Pane narrows over `SLIDE` while the Review's column slides
/// in from the card's edge, its face laid out at its width at rest and
/// pinned to that edge, so its text never re-wraps; closing, the keyboard
/// is the Pane's at once, the column slides out and only then is the
/// review let go. Frames come only while it moves.
#[gpui::test]
fn the_review_slides_open_and_shut_beside_its_pane(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-slide", cx);
    let whole = pane(&view, cx);
    let rest = beside(whole.w);

    read(&view, cx);
    assert!(near(pane(&view, cx).w, whole.w), "its first frame is the board as it was");
    assert!(cx.debug_bounds("review-slot").is_some(), "yet the review is drawn, so it can take the keys");
    at(MOTION_SLIDE.ms / 4, cx);
    let opening = pane(&view, cx);
    assert!(
        opening.w < whole.w - 50.0 && opening.w > rest + 1.0,
        "a quarter in, the Pane is giving way: {} of {} → {rest}",
        opening.w,
        whole.w
    );
    let head = cx.debug_bounds("review-head").expect("the review is in");
    assert!(
        near(f32::from(head.size.width), whole.w - rest - HAIRLINE_W),
        "laid out at its width at rest: {head:?}"
    );
    assert!(
        near(f32::from(head.right()), 1440. - WINDOW_PAD),
        "and pinned to the card's edge it slides in from: {head:?}"
    );

    at(MOTION_SLIDE.ms, cx);
    assert!(near(pane(&view, cx).w, rest), "it lands at its share");
    assert_eq!(frame(cx), 0, "at rest, nothing asks for a frame");

    close(&view, cx);
    assert!(view.read_with(cx, |view, _| !view.panes[0].review.is_open()), "closed at once");
    assert!(cx.debug_bounds("review-head").is_some(), "yet still drawn, sliding out");
    at(MOTION_SLIDE.ms / 4, cx);
    let closing = pane(&view, cx).w;
    assert!(closing > rest + 50.0 && closing < whole.w - 1.0, "the Pane takes its room back: {closing}");
    at(MOTION_SLIDE.ms, cx);
    frame(cx);
    assert!(near(pane(&view, cx).w, whole.w), "the board as it was");
    assert!(cx.debug_bounds("review-head").is_none(), "the column is gone");
    assert!(
        view.read_with(cx, |view, _| view.panes[0].review.review().is_none()),
        "and its review let go"
    );
    assert_eq!(frame(cx), 0);
}

/// A flip mid-slide turns around from the width on screen, either way.
#[gpui::test]
fn a_review_turns_around_mid_slide(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-turn", cx);
    let whole = pane(&view, cx).w;

    read(&view, cx);
    at(MOTION_SLIDE.ms / 3, cx);
    let opening = pane(&view, cx).w;
    close(&view, cx);
    assert!(near(pane(&view, cx).w, opening), "the close starts where the open was: {opening}");
    at(MOTION_SLIDE.ms / 4, cx);
    let closing = pane(&view, cx).w;
    assert!(closing > opening + 1.0, "and widens from there: {closing}");

    read(&view, cx);
    assert!(near(pane(&view, cx).w, closing), "reopened, it turns around on screen");
    settle(cx);
    assert!(near(pane(&view, cx).w, beside(whole)));
    assert!(view.read_with(cx, |view, _| view.panes[0].review.is_open()));
}

/// A review opening again in an open column (another scope) reads in
/// place: the board holds still and no slide runs.
#[gpui::test]
fn a_review_reopened_in_place_does_not_slide(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-swap", cx);
    read(&view, cx);
    settle(cx);
    let open = pane(&view, cx);

    read(&view, cx);
    assert!(!view.read_with(cx, |view, _| view.columns.moving()), "no slide for a review read in place");
    for _ in 0..4 {
        at(30, cx);
        assert_eq!(pane(&view, cx), open, "the board holds still");
    }
}

/// The Review's left edge dragged draws where the pointer holds it, and
/// let go it stays there for the session.
#[gpui::test]
fn the_review_keeps_the_width_its_edge_is_dragged_to(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-edge-kept", cx);
    read(&view, cx);
    settle(cx);
    let rest = pane(&view, cx);
    let edge = cx.debug_bounds("review-edge").expect("its left edge");
    let from = edge.center();
    let to = gpui::point(from.x - px(120.), from.y);
    cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::none());
    frame(cx);
    let held = pane(&view, cx).w;
    assert!(near(held, f32::from(to.x) - rest.x), "mid-drag the Review's edge follows the pointer: {held} from {rest:?}");
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::none());
    settle(cx);
    close(&view, cx);
    settle(cx);
    read(&view, cx);
    settle(cx);
    assert!(near(pane(&view, cx).w, held), "it opens again at the width it was left");
}

/// The panel gives way to the Review: it is not drawn while the Review is
/// open, and showing it closes the Review in its place.
#[gpui::test]
fn the_panel_takes_the_reviews_place(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-panel", cx);
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    settle(cx);
    assert!(cx.debug_bounds("panel").is_some(), "the panel shows");
    read(&view, cx);
    settle(cx);
    assert!(cx.debug_bounds("panel").is_none(), "it gives way to the Review");
    assert!(cx.debug_bounds("review-column").is_some());
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    settle(cx);
    assert!(view.read_with(cx, |view, _| !view.panes[0].review.is_open()), "showing the panel closes the Review");
    assert!(cx.debug_bounds("panel").is_some(), "and the panel shows in its place");
    assert!(cx.debug_bounds("review-column").is_none());
}

/// Reduced motion: the column is in, and gone, on the frame it opens and
/// closes, and nothing asks for a frame.
#[gpui::test]
fn reduced_motion_snaps_the_review(cx: &mut TestAppContext) {
    let (view, cx) = solo("reader-slide-reduced", cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let whole = pane(&view, cx).w;
    read(&view, cx);
    assert!(near(pane(&view, cx).w, beside(whole)));
    assert_eq!(frame(cx), 0);
    close(&view, cx);
    assert!(near(pane(&view, cx).w, whole));
    assert!(cx.debug_bounds("review-head").is_none());
    assert!(view.read_with(cx, |view, _| view.panes[0].review.review().is_none()));
    assert_eq!(frame(cx), 0);
}

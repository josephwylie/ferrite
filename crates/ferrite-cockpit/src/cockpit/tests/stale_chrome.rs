//! The stale-chrome matrix: the Cockpit draws its nav and each Pane as a
//! cached part, rebuilt only when something it shows changes — so for every
//! way chrome changes, a test that what is on screen (what the last frame
//! drew) follows. One Thread on screen, the motion kit live, an active
//! window, the keyboard in the first Pane.

use super::transcript_pointer::copied;
use super::*;
use ferrite_core::roster::PaneIdentity;
use ferrite_ui::status_mark::Mark;
use ferrite_ui::testing::{fill, status_mark_in};

/// Let `ms` pass a display frame at a time, delivering each frame asked for.
fn frames(cx: &mut gpui::VisualTestContext, ms: u64) {
    for _ in 0..ms / 16 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

struct Board<'a> {
    view: Entity<CockpitView>,
    fake: Fake,
    threads: Vec<ThreadKey>,
    cx: &'a mut gpui::VisualTestContext,
}

/// One Thread, Solo, mid-turn when `working`.
fn solo<'a>(name: &str, working: bool, cx: &'a mut TestAppContext) -> Board<'a> {
    ferrite_ui::motion::testing::drive();
    let (core, fake) = cockpit(name, 1);
    let working: &[usize] = if working { &[0] } else { &[] };
    open(core, fake, working, cx)
}

/// A window on `core`, the keyboard in the first Pane, `working` mid-turn, first paint settled.
fn open<'a>(
    mut core: Cockpit,
    fake: Fake,
    working: &[usize],
    cx: &'a mut TestAppContext,
) -> Board<'a> {
    let threads = core.threads().to_vec();
    for index in working {
        let _ = core.send(threads[*index], "Keep going".into());
    }
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
    cx.update(|window, _| window.activate_window());
    view.update(cx, |view, cx| {
        view.focus_pane(0, cx);
        cx.notify();
    });
    for index in working {
        fake.streams.borrow()[*index]
            .send(SessionEvent::ReasoningSummaryDelta {
                text: "**Working**".into(),
                summary_index: 0,
            })
            .unwrap();
    }
    tick(cx);
    frames(cx, 600);
    Board {
        view,
        fake,
        threads,
        cx,
    }
}

impl Board<'_> {
    /// Thread `thread`'s nav row's selector.
    fn row(&self, thread: usize) -> &'static str {
        format!("nav-thread-{}", self.threads[thread].thread().get()).leak()
    }

    /// The width Thread `thread`'s Pane was laid out at.
    fn cell_width(&mut self, thread: usize) -> f32 {
        let cell = format!("view-thread-{}", self.threads[thread].thread().get());
        let bounds = self.cx.debug_bounds(cell.leak()).expect("the Pane is drawn");
        f32::from(bounds.size.width)
    }

    /// Whether a line's caret blinks: a line holds the keyboard in the
    /// active window, its blink drawn by the loops overlay.
    fn blinking(&mut self) -> bool {
        self.cx.update(|window, _| ferrite_ui::loops_overlay::hosted_marks(window)) > 0
    }

    /// The working clock the Pane shows (`12s`).
    fn clock(&mut self) -> Option<String> {
        let clock = self.cx.update(|window, _| window.debug_text("progress-clock"))?;
        clock.first().map(ToString::to_string)
    }

    fn send(&self, thread: usize, event: SessionEvent) {
        self.fake.streams.borrow()[thread].send(event).unwrap();
    }

    fn rect(&mut self, thread: usize) -> layout::Rect {
        let identity = PaneIdentity::Thread(self.threads[thread]);
        let view = self.view.clone();
        self.cx.update(|window, cx| {
            let view = view.read(cx);
            let index = view.index_of(identity).expect("on the board");
            view.pane_rects(window, cx)
                .into_iter()
                .find(|(at, _)| *at == index)
                .map(|(_, rect)| rect)
                .expect("laid out")
        })
    }
}

/// Seen: a Thread on the board finishes while the window is away; its nav
/// row says done at once, and redraws it read the moment the window comes
/// back.
#[gpui::test]
fn a_finish_while_the_window_is_away_is_drawn_done_until_it_returns(cx: &mut TestAppContext) {
    let b = solo("stale-attention", true, cx);
    assert_eq!(status_mark_in(b.cx, b.row(0)), Some(Mark::Working));
    b.cx.deactivate_window();
    b.send(
        0,
        SessionEvent::TextDelta {
            text: "Done here.".into(),
        },
    );
    b.send(
        0,
        SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        },
    );
    tick(b.cx);
    frames(b.cx, 300);
    assert_eq!(
        status_mark_in(b.cx, b.row(0)),
        Some(Mark::Dot(ferrite_ui::theme::OK)),
        "its nav row draws it done"
    );
    b.cx.update(|window, _| window.activate_window());
    tick(b.cx);
    frames(b.cx, 300);
    assert_eq!(status_mark_in(b.cx, b.row(0)), None, "seen: its nav row redraws it read");
}

/// cmd-B slides the column to the rail: the Panes take the board's width
/// on screen every frame, and rest on the wider one.
#[gpui::test]
fn the_panes_ride_the_nav_fold(cx: &mut TestAppContext) {
    let mut b = solo("stale-nav-ride", false, cx);
    let view = b.view.clone();
    let before = b.cell_width(0);
    view.update(b.cx, |view, cx| view.set_nav_collapsed(true, cx));
    let mut last = before;
    for _ in 0..6 {
        frames(b.cx, 16);
        let width = b.cell_width(0);
        assert!(
            (width - b.rect(0).w).abs() < 0.5,
            "on the board's own width each frame: {width} vs {}",
            b.rect(0).w
        );
        assert!(width > last, "widening: {last} -> {width}");
        last = width;
    }
    frames(b.cx, 400);
    let landed = b.cell_width(0);
    assert!(landed > last, "wider beside the rail: {last} -> {landed}");
    frames(b.cx, 400);
    assert_eq!(b.cell_width(0), landed, "and stays there");
}

/// Window activation: leaving the window takes the keyboard from every
/// line; coming back gives it to the focused Pane's again.
#[gpui::test]
fn leaving_and_returning_to_the_window_reaches_the_panes(cx: &mut TestAppContext) {
    let mut b = solo("stale-activation", false, cx);
    assert!(b.blinking());
    b.cx.deactivate_window();
    frames(b.cx, 100);
    assert!(!b.blinking(), "an inactive window edits nowhere");
    b.cx.update(|window, _| window.activate_window());
    frames(b.cx, 100);
    assert!(b.blinking(), "back: the focused line edits again");
}

/// Hover in the nav: a row under the pointer draws its wash at once, and
/// drops it once the pointer leaves.
#[gpui::test]
fn a_nav_rows_hover_fades_in_and_out(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (core, fake) = cockpit("stale-hover", 2);
    let b = open(core, fake, &[], cx);
    // The second Thread's row: the first is shown, its row washed as such.
    let row = b.row(1);
    let at = b.cx.debug_bounds(row).expect("a row");
    assert_eq!(fill(b.cx, row), None, "at rest");
    b.cx.simulate_mouse_move(at.center(), None, gpui::Modifiers::none());
    frames(b.cx, 200);
    let wash = fill(b.cx, row).expect("drawn in");
    assert!((wash.a - ferrite_ui::theme::HOVER.hsla().a).abs() < 0.005, "drawn in: {wash:?}");
    b.cx.simulate_mouse_move(
        gpui::point(px(1200.), px(500.)),
        None,
        gpui::Modifiers::none(),
    );
    frames(b.cx, 300);
    assert!(
        fill(b.cx, row).is_none_or(|wash| wash.a == 0.0),
        "drawn out: {:?}",
        fill(b.cx, row)
    );
}

/// A popover: the `/` menu opens over the focused Pane's line as it is
/// typed, and closes on escape.
#[gpui::test]
fn the_slash_menu_opens_and_closes_over_its_pane(cx: &mut TestAppContext) {
    let b = solo("stale-popover", false, cx);
    bind_production_keys(b.cx);
    b.cx.simulate_input("/");
    frames(b.cx, 100);
    assert!(
        b.cx.debug_bounds("composer-menu-rows").is_some(),
        "the menu is drawn"
    );
    b.cx.simulate_keystrokes("escape");
    frames(b.cx, 100);
    assert!(
        b.cx.debug_bounds("composer-menu-rows").is_none(),
        "and gone on escape"
    );
}

/// A working clock turns over on its Pane while the board sits still.
#[gpui::test]
fn a_working_clock_turns_over_on_its_pane(cx: &mut TestAppContext) {
    let clock = hold_wall_clock();
    let mut b = solo("stale-clock", true, cx);
    let before = b.clock().expect("the premise: a working clock");
    // The turn's clock is Ferrite's: move it a second, and the pulse
    // clock's ride for it.
    clock.advance(Duration::from_millis(1_100));
    frames(b.cx, 1_100);
    let after = b.clock().unwrap_or_default();
    assert_ne!(after, before, "the Pane redrew its clock");
}

/// The model picker opens placed over its box with no frame asked for
/// beyond its own, and its cursor follows the arrows.
/// The chip is Solo's (SPEC §5.5): the board's Pane fills it first.
#[gpui::test]
fn the_model_picker_opens_placed_and_its_cursor_follows_the_arrows(cx: &mut TestAppContext) {
    let b = solo("stale-picker", false, cx);
    bind_production_keys(b.cx);
    let thread = b.threads[0];
    b.view
        .update(b.cx, |view, cx| view.open_provider_picker(thread, cx));
    frames(b.cx, 300);
    let menu =
        b.cx.debug_bounds("model-picker")
            .expect("the picker is open");
    b.cx.update(|window, _| window.refresh());
    frames(b.cx, 50);
    assert_eq!(
        b.cx.debug_bounds("model-picker"),
        Some(menu),
        "already where a full redraw puts it"
    );
    let cursor = |view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.model_picker_view(cx).map(|picker| picker.selected))
    };
    let start = cursor(&b.view, b.cx);
    b.cx.simulate_keystrokes("down");
    frames(b.cx, 50);
    let moved = cursor(&b.view, b.cx);
    assert_ne!(moved, start, "↓ moves the cursor");
    b.cx.simulate_keystrokes("up");
    frames(b.cx, 50);
    assert_eq!(cursor(&b.view, b.cx), start, "and ↑ back");
}

/// The pointer rests on a prompt while an answer streams under it for
/// longer than any redraw of the prompt's own: the row's controls stay
/// shown when something at last draws every row again.
#[gpui::test]
fn a_resting_hover_outlives_a_stream_into_another_row(cx: &mut TestAppContext) {
    let _clock = hold_wall_clock();
    let b = solo("stale-row-hover", true, cx);
    let shown = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.debug_text("prompt-sent-at"))
            .is_some_and(|text| !text.is_empty())
    };
    b.send(0, SessionEvent::TextDelta { text: "The answer".into() });
    tick(b.cx);
    frames(b.cx, 300);
    let time = b.cx.debug_bounds("prompt-sent-at").expect("the prompt's send time");
    assert!(!shown(b.cx), "hidden at rest");
    let beside = gpui::point(time.left() - px(60.), time.center().y);
    b.cx.simulate_mouse_move(beside, None, gpui::Modifiers::none());
    frames(b.cx, 300);
    assert!(shown(b.cx), "shown under the pointer");
    for _ in 0..30 {
        b.send(0, SessionEvent::TextDelta { text: " goes on".into() });
        tick(b.cx);
        frames(b.cx, 100);
    }
    b.send(
        0,
        SessionEvent::ToolStarted {
            id: "after-the-words".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "echo hi" }),
        },
    );
    tick(b.cx);
    frames(b.cx, 100);
    assert!(shown(b.cx), "the pointer never left it");
}

/// Words that arrive while another Thread is on screen are drawn on the way
/// back, and so are the ones after them.
#[gpui::test]
fn a_thread_shown_again_draws_the_words_it_was_sent_meanwhile(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let (core, fake) = cockpit("stale-switch", 2);
    let mut b = open(core, fake, &[0], cx);
    let say = |b: &mut Board, text: &str| {
        b.send(0, SessionEvent::TextDelta { text: text.into() });
        tick(b.cx);
        frames(b.cx, 300);
    };
    let show = |b: &mut Board, thread: usize| {
        let thread = b.threads[thread];
        b.view.update(b.cx, |view, cx| view.focus_thread(thread, cx));
        tick(b.cx);
        frames(b.cx, 300);
    };
    let answer = |b: &mut Board| {
        b.cx.update(|window, _| window.debug_text("transcript-answer"))
            .map(|lines| lines.concat())
    };
    say(&mut b, "Before");
    say(&mut b, " the switch");
    assert_eq!(answer(&mut b).as_deref(), Some("Before the switch"));
    show(&mut b, 1);
    assert_eq!(answer(&mut b), None, "the other Thread is on screen");
    say(&mut b, ", during it");
    show(&mut b, 0);
    assert_eq!(answer(&mut b).as_deref(), Some("Before the switch, during it"));
    say(&mut b, " and after");
    assert_eq!(
        answer(&mut b).as_deref(),
        Some("Before the switch, during it and after")
    );
}

/// A selection over several rows lives through words streaming into another:
/// mid-drag, where the rows it goes on to are still there to select, and
/// once let go, where every row goes on painting its part.
#[gpui::test]
fn a_selection_over_several_rows_survives_streamed_words(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("drag-over-streamed-words", 1);
    let thread = core.threads()[0];
    let _ = core.send(thread, "the prompt words".into());
    bind_production_keys(cx);
    let Board { view, fake, cx, .. } = open(core, fake, &[], cx);
    let send = |event| fake.streams.borrow()[0].send(event).unwrap();
    for (call, words) in [("one", "alpha beta gamma"), ("two", "bravo delta")] {
        send(SessionEvent::TextDelta { text: format!("{words}\n\n") });
        send(SessionEvent::ToolStarted {
            id: call.into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": format!("echo {call}") }),
        });
        send(SessionEvent::ToolCompleted {
            id: call.into(),
            output: "done".into(),
            is_error: false,
            result: ferrite_core::ToolResult::Opaque,
        });
    }
    let stream = |text: &str, cx: &mut gpui::VisualTestContext| {
        fake.streams.borrow()[0]
            .send(SessionEvent::TextDelta { text: text.into() })
            .unwrap();
        tick(cx);
    };
    let washes = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.painted_quads())
            .into_iter()
            .filter(|quad| quad.background.as_solid() == Some(ferrite_ui::theme::SELECTION.hsla()))
            .map(|quad| quad.bounds)
            .collect::<Vec<_>>()
    };
    stream("The last", cx);
    stream(" step", cx);

    let (from, over, to) = (caret(&view, cx, 0, 4), caret(&view, cx, 1, 5), caret(&view, cx, 3, 5));
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_down(from, left, none);
    cx.simulate_mouse_move(over, left, none);
    stream(" goes", cx);
    stream(" on", cx);
    cx.simulate_mouse_move(to, left, none);
    cx.simulate_mouse_up(to, left, none);
    tick(cx);
    let held = copied(cx).expect("the selection");
    assert!(held.starts_with("prompt words\n"), "{held}");
    assert!(held.contains("alpha beta gamma"), "{held}");
    assert!(held.ends_with("bravo"), "{held}");
    let painted = washes(cx);
    assert!(painted.len() >= 3, "a wash on each row: {painted:?}");

    for _ in 0..3 {
        stream(" and on", cx);
        assert_eq!(washes(cx), painted, "each row paints its part");
        assert_eq!(copied(cx).as_ref(), Some(&held));
    }
    let answer = cx.update(|window, _| window.debug_text("transcript-answer")).unwrap();
    assert_eq!(answer.concat(), "The last step goes on and on and on and on");
}

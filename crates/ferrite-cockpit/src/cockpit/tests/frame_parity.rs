//! The frame package's parity tests (F-1 … F-18): the Solo card, the
//! empty board, the foot, a file in the panel, retry and the transcript's
//! top.
#[allow(unused_imports)]
use super::*;

/// One Thread, Solo, at the app's size.
fn solo_of<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, &'a mut gpui::VisualTestContext) {
    let (core, fake) = cockpit(name, 1);
    solo_on(core, fake, cx)
}

/// `core`'s one Thread, Solo, at the app's size.
fn solo_on(
    core: Cockpit,
    fake: Fake,
    cx: &mut TestAppContext,
) -> (Entity<CockpitView>, Fake, &mut gpui::VisualTestContext) {
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    (view, fake, cx)
}

/// F-13, through the window: the empty board offers only what would do
/// something (no parked Thread to reopen here, no Thread used last), the
/// window hands its list the keys, and ⏎ runs the way the cursor is on.
/// The list's own walk is `ferrite_nav::empty_board`'s tests'.
#[gpui::test]
fn the_empty_board_offers_only_what_would_do_something(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("frame-empty-board", 0);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(cx.debug_bounds("empty-board").is_some());
    for at in 0..3 {
        assert!(debug_bounds(cx, format!("empty-board-command-{at}")).is_some());
    }
    assert!(
        debug_bounds(cx, "empty-board-command-3".to_string()).is_none(),
        "no `Reopen last` with nothing to reopen"
    );
    assert!(cx.debug_bounds("empty-board-recent").is_none(), "no Thread used last");
    let cursor = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, cx| view.empty_board.read(cx).cursor());
    cx.simulate_keystrokes("down");
    tick(cx);
    assert_eq!(cursor(cx), 1, "the window handed the list the keys");
    cx.simulate_keystrokes("up");
    tick(cx);
    assert_eq!(cursor(cx), 0);
    // Its first row, a new Thread, leaves the empty board.
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(cx.debug_bounds("empty-board").is_none());
}

/// F-13, through the window: closing the last Pane leaves the empty board,
/// which offers `Reopen last` and the Thread under Recent once a Thread is
/// parked. A press answers as the keys do: the recent Thread's row brings
/// it back on the board, and a way to start does what its row says, a new
/// Thread taking the empty board's place.
#[gpui::test]
fn the_empty_board_answers_a_press(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("frame-empty-board-press", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    assert!(cx.debug_bounds("empty-board").is_none());
    let thread = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    view.read_with(cx, |view, _| assert!(view.panes.is_empty()));
    assert!(cx.debug_bounds("empty-board").is_some());
    assert!(
        debug_bounds(cx, "empty-board-command-3".to_string()).is_some(),
        "`Reopen last`, with a Thread parked"
    );
    let recent = bounds(cx, format!("empty-board-recent-{}", thread.thread().get()));
    cx.simulate_click(recent.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("empty-board").is_none());
    assert!(view.read_with(cx, |view, _| view.pane_for(thread).is_some()));

    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    let start = bounds(cx, "empty-board-command-0".to_string());
    cx.simulate_click(start.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(cx.debug_bounds("empty-board").is_none(), "New thread left the empty board");
    assert!(view.read_with(cx, |view, _| view.pane_for(thread).is_none()));
}

/// The nav's foot is Claude's account row alone: no view switcher over it
/// and no bar under the board.
#[gpui::test]
fn the_foot_is_the_account_row_alone(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("frame-foot-alone", 2);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    assert!(cx.debug_bounds("nav-foot").is_some());
    assert!(cx.debug_bounds("nav-view-tabs").is_none(), "no switcher");
    assert!(cx.debug_bounds("bottom-bar").is_none(), "no bottom bar");
}

/// Free disk shows in the nav's foot only under 20 GB, and never while
/// unknown.
#[gpui::test]
fn the_foot_says_free_disk_only_when_it_runs_low(cx: &mut TestAppContext) {
    let (view, _fake, cx) = solo_of("frame-foot-disk", cx);
    for (free, shown) in [
        (None, false),
        (Some(30_000_000_000), false),
        (Some(7_500_000_000), true),
    ] {
        view.update(cx, |view, cx| view.free_disk_landed(free, cx));
        tick(cx);
        assert_eq!(
            cx.debug_bounds("nav-free-disk").is_some(),
            shown,
            "{free:?} free"
        );
    }
}

/// Free disk is read as the window opens, and again by the sweep once a
/// minute: never on every sweep.
#[gpui::test]
fn free_disk_is_read_at_launch_and_again_each_minute(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("frame-foot-disk-read", 1);
    core.fixture_free_disk(7_500_000_000);
    let (view, _fake, cx) = solo_on(core, fake, cx);
    assert!(cx.debug_bounds("nav-free-disk").is_some(), "read as the window opens");

    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |core, _| core.fixture_free_disk(30_000_000_000))
    });
    cx.executor().advance_clock(sweep::SWEEP_INTERVAL);
    cx.run_until_parked();
    tick(cx);
    assert!(
        cx.debug_bounds("nav-free-disk").is_some(),
        "a sweep within the minute reads nothing"
    );
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    tick(cx);
    assert!(cx.debug_bounds("nav-free-disk").is_none(), "the minute's sweep reads it again");
}

/// F-14: a file opens at a line in the Panel's preview — the Panel wide,
/// the board giving up the width — and closing it gives the Pane its board
/// back.
#[gpui::test]
fn a_file_opens_in_the_panel_and_closes(cx: &mut TestAppContext) {
    let dir = scratch("frame-reader");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("nav.rs");
    std::fs::write(
        &file,
        "fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\n",
    )
    .unwrap();
    let (core, _fake) = cockpit("frame-reader-view", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    tick(cx);
    let whole = cx.update(|window, cx| view.read(cx).pane_rects(window, cx)[0].1.w);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_preview(file.clone(), Some(3), window, cx)
        })
    });
    tick(cx);
    cx.executor().advance_clock(Duration::from_millis(250));
    tick(cx);
    let (line, narrowed) = cx.update(|window, cx| {
        let view = view.read(cx);
        (
            view.panes[0].read(cx).preview.document().and_then(|doc| doc.line()),
            view.pane_rects(window, cx)[0].1.w,
        )
    });
    assert_eq!(line, Some(3));
    // The Panel widens to read it (SPEC §5.6.3): the board gives up what
    // it gains.
    let wide = view.read_with(cx, |view, cx| view.panel_column_w(cx));
    assert!(wide > crate::cockpit::panel::least_w());
    assert!(
        (narrowed - (whole - (wide - crate::cockpit::panel::least_w()))).abs() <= 1.0,
        "the board gives way: {narrowed} of {whole}"
    );
    assert!(cx.debug_bounds("panel-preview").is_some());
    view.update(cx, |view, cx| view.close_preview(0, cx));
    tick(cx);
    cx.executor().advance_clock(Duration::from_millis(250));
    tick(cx);
    // Closed, the Panel is back at the operator's width: the file's floor
    // was never saved.
    let back = cx.update(|window, cx| view.read(cx).pane_rects(window, cx)[0].1.w);
    assert!(cx.debug_bounds("panel-preview").is_none());
    assert!(
        (back - whole).abs() <= 0.5,
        "the board as it was before the file: {back} / {whole}"
    );
}

/// The Solo Pane fills the content card (the prototype's `.content`,
/// `WINDOW_PAD` in from the window's top, right and foot, flush right of
/// the nav) under its 44px head row, down to the card's foot (no bottom
/// bar) and to the panel's column (§5.6), which runs the card's height:
/// at the mockups' 1600×960.
#[gpui::test]
fn the_solo_card_sits_on_the_frame(cx: &mut TestAppContext) {
    use crate::cockpit::panel::least_w;
    use ferrite_ui::theme::{HEAD, WINDOW_PAD};
    let (core, _fake) = cockpit("frame-solo-card", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1600.), px(960.)));
    tick(cx);
    let rects = cx.update(|window, cx| view.read(cx).pane_rects(window, cx));
    let card = rects[0].1;
    assert_eq!((card.x, card.y), (nav::WIDTH, WINDOW_PAD + HEAD));
    assert_eq!(card.x + card.w, 1600. - WINDOW_PAD - least_w());
    assert_eq!(card.y + card.h, 960. - WINDOW_PAD, "no gutter under it");
    let panel = cx.debug_bounds("panel").expect("the panel");
    assert_eq!(
        panel,
        gpui::Bounds::new(
            gpui::point(px(1600. - WINDOW_PAD - least_w()), px(WINDOW_PAD)),
            gpui::size(px(least_w()), px(960. - 2. * WINDOW_PAD))
        )
    );
    let key = view.read_with(cx, |view, _| view.panes[0].thread().unwrap().thread().get());
    let root = bounds(cx, format!("pane-root-{key}"));
    assert!((root.left() - px(card.x)).abs() < px(1.) && (root.top() - px(card.y)).abs() < px(1.));
    assert!(cx.debug_bounds("bottom-bar").is_none(), "no bottom bar");
}

/// SPEC §5.9: a turn that failed leaves the failure strip under it, and
/// its `Retry` sends the failed turn's prompt again.
#[gpui::test]
fn retry_re_sends_the_failed_turns_prompt(cx: &mut TestAppContext) {
    let (view, fake, cx) = solo_of("frame-retry", cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.send(thread, "build the range sheet".into()));
        cx.notify();
    });
    tick(cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Error("boom".into()),
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    let sent = |fake: &Fake| {
        fake.sent
            .borrow()
            .iter()
            .filter(|prompt| prompt.contains("build the range sheet"))
            .count()
    };
    assert_eq!(sent(&fake), 1);
    let key = thread.thread().get();
    assert!(
        debug_bounds(cx, format!("failure-strip-{key}")).is_some(),
        "the strip stands under the failed turn"
    );
    let retry = bounds(cx, format!("failure-retry-{key}"));
    cx.simulate_click(retry.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(sent(&fake), 2, "Retry sent the prompt again");
}

/// A Session that closes mid-turn failed that turn: the strip says so,
/// and offers `Retry`, as the prototype's `.fail` does; the send starts
/// the Session again.
#[gpui::test]
fn a_session_closed_mid_turn_still_offers_retry(cx: &mut TestAppContext) {
    let (view, fake, cx) = solo_of("frame-closed-mid-turn", cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.send(thread, "build the range sheet".into()));
        cx.notify();
    });
    tick(cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "Working on it".into(),
        })
        .unwrap();
    fake.streams.borrow()[0]
        .send(SessionEvent::Closed {
            reason: "exited".into(),
        })
        .unwrap();
    tick(cx);
    let key = thread.thread().get();
    assert!(
        debug_bounds(cx, format!("failure-strip-{key}")).is_some(),
        "the strip stands under the unfinished turn"
    );
    assert!(
        debug_bounds(cx, format!("failure-retry-{key}")).is_some(),
        "a send starts the closed Session again"
    );
}

/// A transcript shorter than its viewport reads down from the top, as a new
/// conversation does, the empty space under it.
#[gpui::test]
fn a_short_transcript_reads_from_the_top(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("frame-bottom-solo", 2);
    let thread = core.threads()[0];
    let _ = core.send(thread, "Explain the board".into());
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "One regression in the board.".into(),
        })
        .unwrap();
    tick(cx);
    let body = bounds(cx, format!("pane-body-{}", thread.thread().get()));
    let prompt = cx.debug_bounds("transcript-prompt").expect("the prompt");
    let answer = cx.debug_bounds("transcript-answer").expect("the answer");
    assert!(
        (prompt.top() - body.top() - px(ferrite_ui::theme::S7)).abs() <= px(2.),
        "the first row heads the body, `.tx`'s 20px in: {prompt:?} / {body:?}"
    );
    assert!(
        body.bottom() - answer.bottom() > px(100.),
        "the empty space is under the rows: {answer:?} / {body:?}"
    );
}

/// This computer's own CLI is signed in here, in a terminal: its strip
/// offers no sign-in from the window.
#[gpui::test]
fn a_signed_out_cli_here_offers_no_sign_in(cx: &mut TestAppContext) {
    let (view, fake, cx) = solo_of("frame-signed-out-here", cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.send(thread, "build the range sheet".into()));
        cx.notify();
    });
    tick(cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Error("Not logged in · Please run /login".into()),
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    let key = thread.thread().get();
    assert!(debug_bounds(cx, format!("failure-retry-{key}")).is_some());
    assert!(debug_bounds(cx, format!("failure-sign-in-{key}")).is_none());
}

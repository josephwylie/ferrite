//! Solo's layout: the view head names the Thread, the transcript keeps
//! its column, and the Composer's box stands inside the card.
#[allow(unused_imports)]
use super::*;

/// SPEC §5.5: Solo's Composer is a box framing the reading column (at
/// most `COMPOSER_W`, the column and 16 either side, centred,
/// `S5` from the card's sides at least), its line after the
/// `+`, the 41 footer under it; the bar carries no status line.
#[gpui::test]
fn the_composer_box_stands_inside_the_card(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("composer-reading-column", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    spoken(&fake, 0);
    for (width, height) in [(1600., 900.), (700., 700.)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        tick(cx);
        let block = cx.debug_bounds("composer-block").unwrap();
        let editor = cx
            .debug_bounds("focused-prompt-editor")
            .or_else(|| cx.debug_bounds("prompt-editor"))
            .unwrap();
        let pane = cx.update(|window, cx| view.read(cx).pane_rects(window, cx)[0].1);
        // The reading column and its outset: at most `COMPOSER_W`,
        // centred in the card, never nearer its sides than `S5`.
        let inset = ferrite_ui::theme::S5;
        let w = (pane.w - 2. * inset).min(ferrite_ui::theme::COMPOSER_W);
        let left = pane.x + (pane.w - w) / 2.;
        assert!(
            (block.left() - px(left)).abs() <= px(1.) && (block.size.width - px(w)).abs() <= px(1.),
            "{block:?} / {pane:?}"
        );
        // The footer (model and effort, mode) stands under the box, all
        // there is between it and the card's foot.
        let foot = ferrite_ui::theme::BAR_LG;
        assert!(
            (block.bottom() - px(pane.y + pane.h - foot)).abs() <= px(1.),
            "{block:?} / {pane:?}"
        );
        // The line starts after the `+`.
        let lead = ferrite_ui::theme::S3
            + ferrite_ui::theme::CTL
            + ferrite_ui::theme::S3;
        assert!(
            (editor.left() - block.left() - px(lead)).abs() <= px(0.5),
            "{editor:?} / {block:?}"
        );
        assert!(cx.debug_bounds("composer-meta").is_none(), "no status line");
    }
}

/// Solo has no Pane head: the view head in the head row names the Thread
/// (SPEC §5.2), as the nav's row does. A plan draws no meter in the
/// chrome (its plan card carries it); the PR/CI chip is not chrome (F-11).
#[gpui::test]
fn the_solo_thread_is_named_by_the_view_head_and_meters_no_plan(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("head-one-row", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hide_panel(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    let thread = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    view.update(cx, |view, cx| {
        view.facts.pr_answered(thread, Some(pr_with_checks()));
        cx.notify();
    });
    for (id, status) in [
        ("1", ferrite_core::progress::StepStatus::Completed),
        ("2", ferrite_core::progress::StepStatus::Pending),
    ] {
        fake.streams.borrow()[0]
            .send(SessionEvent::Progress {
                event: ferrite_core::progress::ProgressEvent::Task {
                    id: id.into(),
                    subject: format!("step {id}"),
                    status: Some(status),
                    deleted: false,
                },
            })
            .unwrap();
    }
    tick(cx);
    assert!(cx.debug_bounds("pane-head-1").is_none(), "Solo has no head");
    assert!(cx.debug_bounds("titlebar-location").is_none());
    let row: &'static str = format!("nav-thread-{}", thread.thread().get()).leak();
    assert!(cx.debug_bounds(row).is_some(), "the nav's row names it");
    let head = cx
        .debug_bounds("view-title")
        .expect("the view head names it");
    assert!(
        head.bottom() <= px(ferrite_ui::theme::HEAD),
        "in the head row"
    );
    // The plan reads in its plan card alone, and Main wears no strip.
    assert!(cx.debug_bounds("tasks-meter-1").is_none(), "no plan meter");
    assert!(cx.debug_bounds("pane-subagent-1").is_none(), "no strip");
    assert!(
        cx.debug_bounds("ci-mark-1").is_none(),
        "no PR/CI chip in the chrome"
    );
}

/// The transcript's text column is the Pane's width less `S6` either side,
/// at most `TX_TEXT_W`, centred: the answer's row starting on its left
/// edge, the prompt's bubble ending on its right.
#[gpui::test]
fn the_prompt_bubble_keeps_the_transcript_column(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("board-mark-axis", 1);
    let thread = core.threads()[0];
    let _ = core.send(thread, "Line the marks up".into());
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    super::hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "They line up.".into(),
        })
        .unwrap();
    tick(cx);
    let rect = cx.update(|window, cx| view.read(cx).pane_rects(window, cx)[0].1);
    use ferrite_ui::theme::{S6, TX_TEXT_W};
    let text = (rect.w - 2. * S6).min(TX_TEXT_W);
    let column = px(rect.x + (rect.w - text) / 2.);
    let column_end = px(rect.x + (rect.w + text) / 2.);
    let bubble = cx.debug_bounds("transcript-prompt").unwrap();
    assert!(
        (bubble.right() - column_end).abs() <= px(1.),
        "the bubble {bubble:?} ends on the column {column_end:?}"
    );
    let answer = cx.debug_bounds("transcript-answer").unwrap();
    assert!(
        (answer.left() - column).abs() <= px(1.),
        "the answer {answer:?} starts on the column {column:?}"
    );
}

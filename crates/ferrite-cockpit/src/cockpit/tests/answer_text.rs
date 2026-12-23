//! An answer's text: a copy sweep across disclosed output, and a heading
//! that opens an answer.
#[allow(unused_imports)]
use super::*;

/// A copy sweep crosses a disclosed 40-line output and takes the prose
/// before it, the whole output and the prose after it (ADR 0006's logical
/// selection membership). Output stays inline below the byte cap for this:
/// the scrolling viewport owns its own selection.
#[gpui::test]
fn a_sweep_across_long_disclosed_output_copies_prose_output_and_prose(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("sweep-long-output", 1);
    cx.update(|cx| cx.bind_keys([KeyBinding::new("cmd-c", CopySelection, None)]));
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(1400.)));
    let output = (1..=40)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let stream = fake.streams.borrow();
    stream[0]
        .send(SessionEvent::TextDelta {
            text: "before\n\n".into(),
        })
        .unwrap();
    stream[0]
        .send(SessionEvent::ToolStarted {
            id: "sweep".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "seq 40" }),
        })
        .unwrap();
    stream[0]
        .send(SessionEvent::ToolCompleted {
            id: "sweep".into(),
            output: output.clone(),
            is_error: false,
            result: ferrite_core::ToolResult::Opaque,
        })
        .unwrap();
    stream[0]
        .send(SessionEvent::TextDelta {
            text: "after\n\n".into(),
        })
        .unwrap();
    drop(stream);
    tick(cx);
    let control = view.read_with(cx, |view, cx| {
        view.panes[0]
            .read(cx).tool_bounds(pane::DisclosureId::Tool("sweep".into()), cx)
            .unwrap()
            .center()
    });
    cx.simulate_click(control, gpui::Modifiers::none());
    tick(cx);

    let from = caret(&view, cx, 0, 0);
    let mut to = caret(&view, cx, 2, "after".len() - 1);
    to.x += px(40.);
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_keystrokes("cmd-c");
    let copied = clipboard(cx).unwrap_or_default();
    assert!(copied.starts_with("before"), "{copied:?}");
    // The elbow's first line, then the open fold's lines: every output
    // line copies, in order.
    let mut at = 0;
    for line in output.lines() {
        let found = copied[at..]
            .find(line)
            .unwrap_or_else(|| panic!("{line} copies, in order: {copied:?}"));
        at += found + line.len();
    }
    assert!(copied.ends_with("after"), "{copied:?}");
    assert!(
        !copied.contains('$') && !copied.contains('⎿'),
        "the `$` and the elbows are chrome: {copied:?}"
    );
}

/// Copy takes the message line's own selection while it has one, and the
/// transcript's while it has none.
#[gpui::test]
fn copy_takes_the_lines_selection_then_the_transcripts(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("copy-line", 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(800.)));
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta { text: "an answer\n\n".into() })
        .unwrap();
    tick(cx);
    cx.simulate_input("my line");
    cx.simulate_keystrokes("cmd-a cmd-c");
    assert_eq!(clipboard(cx).as_deref(), Some("my line"));

    cx.simulate_keystrokes("right");
    let from = caret(&view, cx, 0, 0);
    let mut to = caret(&view, cx, 0, "an answer".len() - 1);
    to.x += px(40.);
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(clipboard(cx).as_deref(), Some("an answer"));
}

/// UI-14 in the new grammar: an answer that opens with a heading starts
/// on the row's top edge, with no margin above it.
#[gpui::test]
fn a_leading_heading_starts_on_the_answer_rows_top(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("answer-heading-top", 1);
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "# Heading one\n\nBody text under it.\n\n".into(),
        })
        .unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    tick(cx);
    let answer = debug_bounds(cx, "transcript-answer".into()).unwrap();
    let heading = view.read_with(cx, |view, cx| {
        let thread = view.panes[0].thread().unwrap();
        let block = &view.cockpit.read(cx).thread(thread).unwrap().transcript().blocks()[0];
        let id = format!(
            "markdown-{}-{:?}",
            view.panes[0].read(cx).text_namespace(),
            block.markdown_run.unwrap_or(block.id)
        );
        ferrite_pane::rich::testing::bounds(&id, 0, cx).unwrap()
    });
    assert!(
        (heading.top() - answer.top()).abs() <= px(1.),
        "the leading heading carries no top margin: {heading:?} / {answer:?}"
    );
}

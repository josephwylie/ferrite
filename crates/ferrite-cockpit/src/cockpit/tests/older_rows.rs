//! What acts on a row older than all its Pane draws, or than the page it
//! holds: it is done all the same, or the Thread says why it cannot be.
use super::background_work::{drawn, launch_command_in, open_background_tab};
use super::*;
use ferrite_core::activity::Subject;
use ferrite_core::delegate::{DelegateId, Started};
use ferrite_core::pane_update::DRAWN_ROWS;
use ferrite_core::server::ServerId;

fn say(fake: &Fake, event: SessionEvent) {
    fake.streams.borrow()[0].send(event).unwrap();
}

fn ends(fake: &Fake, outcome: ferrite_core::TurnOutcome) {
    say(fake, SessionEvent::TurnEnded { outcome, cost_usd: None });
}

/// `count` more rows of a turn than any Pane draws.
fn go_on(fake: &Fake, cx: &mut gpui::VisualTestContext) {
    for at in 0..DRAWN_ROWS + 40 {
        say(fake, SessionEvent::TextDelta { text: format!("line {at}\n\n") });
    }
    tick(cx);
}

/// Three quarters of the rows a Pane draws, of several pages.
fn go_on_for_pages(fake: &Fake, part: &str, cx: &mut gpui::VisualTestContext) {
    for at in 0..DRAWN_ROWS * 3 / 8 {
        say(fake, SessionEvent::TextDelta { text: format!("{}\n\n", "word ".repeat(2400)) });
        // A page starts where a call does.
        let (id, name) = (format!("{part}-{at}"), "Read".to_string());
        say(fake, SessionEvent::ToolStarted { id: id.clone(), name, input: serde_json::json!({}) });
        let result = ferrite_core::ToolResult::Opaque;
        say(fake, SessionEvent::ToolCompleted { id, output: "ok".into(), is_error: false, result });
        if at % 25 == 24 {
            tick(cx);
        }
    }
}

/// A window on one Thread that was asked `prompt`.
fn asked<'a>(
    name: &str,
    prompt: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, ThreadKey, &'a mut gpui::VisualTestContext) {
    let (mut core, fake) = cockpit(name, 1);
    let thread = core.threads()[0];
    let _ = core.send(thread, prompt.into()).now().unwrap();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1280.), px(800.)));
    tick(cx);
    (view, fake, thread, cx)
}

/// Open `thread` again: what it holds first is its newest page.
fn open_again(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| {
            cockpit.park(thread).now().unwrap();
            cockpit.revive(thread).now().unwrap();
        });
        view.sync_panes(cx);
    });
    until(cx, |cx| {
        view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(thread).is_some_and(|open| open.history_loaded()))
    });
}

/// What Pane 0 draws of its Main.
fn drawn_words(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        let open = view.cockpit.read(cx).thread(view.panes[0].thread().unwrap()).unwrap();
        plain_text(&open.last(&Subject::Main).rows)
    })
}

/// What the newest page holds of it, which the window lives on from.
fn newest_page(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        let open = view.cockpit.read(cx).thread(view.panes[0].thread().unwrap()).unwrap();
        plain_text(open.transcript().blocks())
    })
}

/// A turn longer than all the window holds fails: Retry sends its prompt
/// again, once however often it is pressed, and what copies it finds it too.
#[gpui::test]
fn a_failed_turn_longer_than_the_pane_is_retried(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = asked("older-retry", "say a lot", cx);
    go_on(&fake, cx);
    ends(&fake, ferrite_core::TurnOutcome::Error("no".into()));
    tick(cx);
    assert!(!drawn_words(&view, cx).contains("say a lot"), "the premise: it is not drawn");

    assert!(view.update(cx, |view, cx| view.copy_reading_prompt(0, cx)));
    until(cx, |cx| clipboard(cx).as_deref() == Some("say a lot"));

    let retry = format!("failure-retry-{}", thread.thread().get());
    until(cx, |cx| debug_bounds(cx, retry.clone()).is_some());
    let at = bounds(cx, retry).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    view.update(cx, |view, cx| view.retry_failed_turn(thread, cx));
    let sent = |fake: &Fake| fake.sent.borrow().iter().filter(|it| it.contains("say a lot")).count();
    until(cx, |_| sent(&fake) > 1);
    tick(cx);
    assert_eq!(sent(&fake), 2);
}

/// The Server cannot read the prompt back: the Thread says so.
#[gpui::test]
fn a_prompt_that_cannot_be_read_is_said(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = asked("older-unreadable", "say a lot", cx);
    go_on(&fake, cx);
    ends(&fake, ferrite_core::TurnOutcome::Error("no".into()));
    tick(cx);
    let gone = view.read_with(cx, |view, cx| view.latest_sent(thread, cx)).unwrap();
    view.update(cx, |view, cx| {
        // The row of an answer, which is no prompt.
        let open = view.cockpit.read(cx).thread(thread).unwrap();
        let other = open.last(&Subject::Main).rows[0].id;
        assert_ne!(other, gone);
        view.with_prompt(thread, other, "retry", |_, _, _| panic!("it is no prompt"), cx);
        // One no row has.
        let none: ferrite_core::transcript::BlockId = serde_json::from_str("[999999999, 0]").unwrap();
        view.cut_at_prompt(thread, none, false, cx);
    });
    until(cx, |cx| {
        let words = drawn_words(&view, cx);
        words.contains("retry refused: ") && words.contains("rewind refused: ")
    });
}

/// A `delegate_task` call on an older page than the newest is its Delegate's
/// card all the same, as it is after the Thread is opened again, and names
/// the Thread there for a press.
#[gpui::test]
fn a_delegate_on_an_older_page_keeps_its_card(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = asked("older-delegate", "Hand the tests to pc", cx);
    let mut id: Option<DelegateId> = None;
    view.update(cx, |view, cx| {
        let started = Started {
            server: ServerId::new("s-pc"),
            machine: "pc".into(),
            thread: ThreadId::new(7),
            request: "delegate:here:1:7".into(),
            title: Some("Fix the tests".into()),
            task: "Fix the tests".into(),
            provider: Provider::Codex,
            model: None,
        };
        let start = |delegates: &mut ferrite_core::delegate::Delegates| {
            id = Some(delegates.start(started).id);
            true
        };
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_delegates(thread, start));
    });
    go_on_for_pages(&fake, "before", cx);
    say(&fake, SessionEvent::ToolStarted {
        id: "call-d".into(),
        name: "mcp__ferrite__delegate_task".into(),
        input: serde_json::json!({"title": "Fix the tests", "task": "Fix them", "machine": "pc"}),
    });
    say(&fake, SessionEvent::ToolCompleted {
        id: "call-d".into(),
        output: format!("{{\"taskId\":\"{}\",\"status\":\"running\"}}", id.unwrap()),
        is_error: false,
        result: ferrite_core::ToolResult::Opaque,
    });
    tick(cx);
    let card = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let open = view.cockpit.read(cx).thread(thread).unwrap();
            let drawn = super::super::transcript_glue::drawn_rows(view.panes[0].read(cx), &open);
            let mut faces = view.delegate_faces(thread, &drawn, cx);
            let opens = view.delegate_of_call(0, "call-d", cx);
            faces.pop().map(|(call, face)| (call, face.on, opens))
        })
    };
    let new = card(cx);
    let opens = new.as_ref().and_then(|(_, _, opens)| opens.clone());
    assert_eq!(opens, Some((ServerId::new("s-pc"), ThreadId::new(7))));

    go_on_for_pages(&fake, "after", cx);
    open_again(&view, thread, cx);
    assert!(!newest_page(&view, cx).contains("delegate_task"), "the premise");
    until(cx, |cx| drawn_words(&view, cx).contains("delegate_task"));
    assert_eq!(card(cx), new);
}

/// Background work that finished further back than the window holds stays in
/// the Background tab as it was, and opens on its output.
#[gpui::test]
fn finished_background_work_of_an_older_page_opens_on_its_output(cx: &mut TestAppContext) {
    let (view, fake, thread, cx) = asked("older-background", "build it", cx);
    go_on_for_pages(&fake, "before", cx);
    launch_command_in(&fake, 0, "old", "echo bee; exit 3", "Buzz");
    say(&fake, SessionEvent::ToolCompleted {
        id: "old".into(),
        output: "Exit code 3\nbee\n".into(),
        is_error: true,
        result: ferrite_core::ToolResult::Command {
            stdout: "bee\n".into(),
            stderr: String::new(),
            exit_code: Some(3),
            duration_ms: Some(4000),
        },
    });
    tick(cx);
    open_background_tab(&view, cx);
    let row = "background-finished-0";
    let here = drawn(cx, row);
    assert!(here.contains("Buzz") && here.contains("Failed"), "{here}");

    go_on_for_pages(&fake, "after", cx);
    open_again(&view, thread, cx);
    assert!(!newest_page(&view, cx).contains("echo bee"), "the premise");
    tick(cx);
    assert_eq!(drawn(cx, row), here, "its row is not here");
    let at = bounds(cx, row.to_owned()).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    let output = |cx: &mut gpui::VisualTestContext| cx.update(|window, _| window.debug_text("background-output"));
    until(cx, |cx| output(cx).is_some_and(|lines| lines.len() == 3));
    assert_eq!(output(cx).unwrap(), ["$ echo bee; exit 3", "bee", "[exited with code 3]"]);
    cx.simulate_click(at, gpui::Modifiers::none());
    tick(cx);
    assert_eq!(output(cx), None, "and shuts");
}

//! What acts on a row older than all its Pane draws, or than the page it
//! holds: it is done all the same, or the Thread says why it cannot be.
use super::background_work::{drawn, launch_command_in, open_background_tab};
use super::search_threads::{far_back, go, log, look_for, over, settled, shown};
use super::*;
use ferrite_core::activity::{Subject, DRAWN};
use ferrite_core::delegate::{DelegateId, Started};
use ferrite_core::server::ServerId;

fn say(fake: &Fake, event: SessionEvent) {
    fake.streams.borrow()[0].send(event).unwrap();
}

fn ends(fake: &Fake, outcome: ferrite_core::TurnOutcome) {
    say(fake, SessionEvent::TurnEnded { outcome, cost_usd: None });
}

/// More rows of a turn than any Pane draws, though it had ended.
fn go_on(fake: &Fake, cx: &mut gpui::VisualTestContext) {
    let words = "word ".repeat(2400);
    for at in 0..4 * DRAWN {
        say(fake, SessionEvent::TextDelta { text: format!("line {at} {words}\n\n") });
    }
    tick(cx);
}

/// More rows than a Pane draws above those it shows, of several pages.
fn go_on_for_pages(fake: &Fake, part: &str, cx: &mut gpui::VisualTestContext) {
    for at in 0..DRAWN * 3 / 4 {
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
pub(super) fn open_again(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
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
        drawn_text(&open)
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
        let other = open.drawn(&Subject::Main).unwrap().rows().next().unwrap().id;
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

/// A window at the live end of a Thread of 400 turns; those at `at` say the
/// harbour gate opens.
fn at_the_end_of<'a>(
    name: &str,
    at: &'static [usize],
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, &'a mut gpui::VisualTestContext) {
    let turns = (0..400).map(|turn| {
        let says = if at.contains(&turn) { "The harbour gate opens" } else { "answer" };
        (format!("question {turn}."), format!("{says} {turn}."))
    });
    let (view, fake, _dir, cx) = over(name, &[log("Long ago", turns)], cx);
    *fake.native_controls.borrow_mut() = true;
    look_for("question 399", cx);
    go(&view, cx);
    settled(&view, cx);
    shown(&view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Bottom, cx));
    settled(&view, cx);
    assert!(!drawn_far_back(&view, cx).contains("question 3."), "the premise: it is not drawn");
    (view, fake, cx)
}

/// What the focused Pane draws of its Main.
fn drawn_far_back(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        let thread = view.panes[view.focused(cx)].read(cx).thread().unwrap();
        drawn_text(&view.cockpit.read(cx).thread(thread).unwrap())
    })
}

/// The row of the Thread shown that says `words`, once that is drawn.
fn row_saying(view: &Entity<CockpitView>, words: &str, cx: &mut gpui::VisualTestContext) -> ferrite_core::replies::Source {
    view.read_with(cx, |view, cx| {
        let thread = view.panes[view.focused(cx)].read(cx).thread().unwrap();
        let open = view.cockpit.read(cx).thread(thread).unwrap();
        let drawn = open.drawn(&Subject::Main).unwrap();
        let row = drawn.rows().find(|row| plain_text(&[*row]).contains(words)).expect("it is drawn");
        ferrite_core::replies::Source { thread: thread.thread(), block: row.id }
    })
}

/// `act` again and again until it says it is done: `until` looks only when
/// something came.
fn keep(cx: &mut gpui::VisualTestContext, mut act: impl FnMut(&mut gpui::VisualTestContext) -> bool) {
    let started = std::time::Instant::now();
    while !act(cx) {
        assert!(started.elapsed() < Duration::from_secs(60), "it never came to that");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Scroll the focused Pane up until it draws `words`.
fn scroll_up_to(view: &Entity<CockpitView>, words: &str, cx: &mut gpui::VisualTestContext) {
    keep(cx, |cx| {
        shown(view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Up, cx));
        settled(view, cx);
        drawn_far_back(view, cx).contains(words)
    });
}

/// The find bar counts what the whole Thread says, drawn or not, and steps to
/// each in turn. The numbers stay as rows come and go.
#[gpui::test]
fn find_steps_through_the_whole_thread(cx: &mut TestAppContext) {
    let (view, _fake, cx) = at_the_end_of("older-find", &[3, 150, 397], cx);
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    cx.simulate_input("harbour gate");
    let count = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, _| window.debug_text("find-count")).unwrap_or_default().concat()
    };
    keep(cx, |cx| {
        settled(&view, cx);
        count(cx).ends_with(" of 3")
    });
    let mut steps = Vec::new();
    for _ in 0..4 {
        cx.simulate_keystrokes("enter");
        keep(cx, |cx| {
            settled(&view, cx);
            let turn = count(cx).strip_suffix(" of 3").and_then(|at| at.parse::<usize>().ok());
            let turn = turn.map(|at| [3, 150, 397][at - 1]);
            turn.is_some_and(|turn| {
                let hit = format!("gate opens {turn}.");
                drawn_far_back(&view, cx).contains(&hit) && in_view(&view, |shown| shown.find_state()?.painted, cx)
            })
        });
        steps.push(count(cx).as_bytes()[0] - b'0');
    }
    for step in steps.windows(2) {
        assert_eq!(step[1], step[0] % 3 + 1, "{steps:?}");
    }
}

/// Whether `words` are marked where the reader sees them.
fn in_view(
    view: &Entity<CockpitView>,
    words: impl FnOnce(&ferrite_pane::transcript::TranscriptView) -> Option<gpui::Bounds<gpui::Pixels>>,
    cx: &mut gpui::VisualTestContext,
) -> bool {
    shown(view, cx).read_with(cx, |transcript, _| {
        let area = transcript.scroll().bounds();
        words(transcript).is_some_and(|words| words.top() >= area.top() && words.bottom() <= area.bottom())
    })
}

/// A quote goes back to the message it was cited from, however far back that
/// is, and from there to one near the live end.
#[gpui::test]
fn go_to_source_reads_a_message_far_back(cx: &mut TestAppContext) {
    let (view, _fake, cx) = at_the_end_of("older-source", &[3], cx);
    scroll_up_to(&view, "gate opens 3.", cx);
    let source = row_saying(&view, "gate opens 3.", cx);
    shown(&view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Bottom, cx));
    keep(cx, |cx| {
        settled(&view, cx);
        !far_back(&view, cx)
    });
    view.update(cx, |view, cx| {
        let index = view.focused(cx);
        view.panes[index].composer(cx).update(cx, |composer, cx| {
            composer.reply(ferrite_core::replies::Reply::new("The harbour gate opens 3.", "").cited_from(source), cx)
        })
    });
    tick(cx);
    let chip = cx.debug_bounds("cite-chip-0-source").expect("the quote's chip");
    cx.simulate_click(chip.center(), gpui::Modifiers::none());
    until(cx, |cx| {
        settled(&view, cx);
        in_view(&view, |shown| shown.cited_painted(), cx)
    });
    assert!(far_back(&view, cx));
    assert!(drawn_far_back(&view, cx).contains("gate opens 3."));
}

/// A prompt far back is taken back to: the Thread ends before it, and its
/// words are in the Composer.
#[gpui::test]
fn a_prompt_far_back_is_edited(cx: &mut TestAppContext) {
    let (view, _fake, cx) = at_the_end_of("older-edit", &[], cx);
    scroll_up_to(&view, "question 3.", cx);
    let prompt = row_saying(&view, "question 3.", cx).block;
    let transcript = shown(&view, cx);
    transcript.update(cx, |_, cx| cx.emit(ferrite_pane::transcript::TranscriptEvent::Edit(prompt)));
    keep(cx, |cx| {
        settled(&view, cx);
        !drawn_far_back(&view, cx).contains("answer 3.")
    });
    let left = drawn_far_back(&view, cx);
    assert!(left.contains("answer 2."), "{left}");
    assert!(!far_back(&view, cx));
    let words = view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).composer.read(cx).text().to_string());
    assert_eq!(words, "question 3.");
}

/// What was opened far back stands open there when the reader comes back to
/// it, though its rows were let go of meanwhile.
#[gpui::test]
fn what_was_opened_far_back_stands_open_when_it_is_read_again(cx: &mut TestAppContext) {
    let (view, _fake, cx) = at_the_end_of("older-disclosure", &[], cx);
    scroll_up_to(&view, "question 3.", cx);
    let prompt = pane::DisclosureId::Prompt(row_saying(&view, "question 3.", cx).block);
    let stands_open = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).tool_expanded(&prompt))
    };
    view.update(cx, |view, cx| {
        let index = view.focused(cx);
        view.panes[index].update(cx, |pane, _| pane.open_tool(&prompt))
    });
    settled(&view, cx);
    shown(&view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Bottom, cx));
    keep(cx, |cx| {
        settled(&view, cx);
        !drawn_far_back(&view, cx).contains("question 3.")
    });
    view.update(cx, |view, cx| {
        let thread = view.panes[view.focused(cx)].read(cx).thread().unwrap();
        view.prune_tool_disclosures(thread, cx)
    });
    assert!(stands_open(cx));
    scroll_up_to(&view, "question 3.", cx);
    assert!(stands_open(cx));
}

/// A side chat longer than is drawn opens at its live end and is read up to
/// the first thing it was asked, and no further: what stands above that is
/// the Thread's own.
#[gpui::test]
fn a_side_chat_begins_at_a_row_that_is_not_drawn(cx: &mut TestAppContext) {
    let (view, fake, cx) = super::side_chat::answered("older-side-chat", cx);
    super::side_chat::open_chat(&view, cx);
    let owner = super::side_chat::owner(&view, cx);
    let fork = view.read_with(cx, |view, cx| super::side_chat::shown_fork(view, owner, cx)).unwrap();
    cx.simulate_input("count for me");
    cx.simulate_keystrokes("enter");
    tick(cx);
    for at in 0..4 * DRAWN {
        fake.streams.borrow()[1].send(SessionEvent::TextDelta { text: format!("line {at}.\n\n") }).unwrap();
    }
    tick(cx);
    let first_drawn = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let open = view.cockpit.read(cx).thread(fork).unwrap();
            let first = open.drawn(&Subject::Main).unwrap().rows().next().map(|row| plain_text(&[row]));
            first.unwrap()
        })
    };
    assert!(first_drawn(cx).contains("line "), "the premise: its first row is not drawn");

    let index = super::side_chat::side_pane(&view, cx);
    let transcript = view.read_with(cx, |view, cx| view.panes[index].read(cx).transcript().unwrap());
    let says = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            let shown = view.selection.registered(fork.thread()).into_iter();
            shown.map(|(_, _, _, drawn)| drawn.to_string()).collect::<Vec<_>>().join("\n")
        })
    };
    keep(cx, |cx| {
        transcript.update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Up, cx));
        tick(cx);
        tick(cx);
        says(cx).contains("count for me")
    });
    for _ in 0..4 {
        transcript.update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Up, cx));
        tick(cx);
    }
    let says = says(cx);
    assert!(says.contains("count for me") && !says.contains("alpha"), "{says}");
    assert!(cx.debug_bounds("earlier-boundary").is_none(), "nothing of it is above that");
}

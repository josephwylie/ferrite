//! A search across past Threads in ⌘K, as an operator does it: type a few
//! words, step to a message that says them, press ⏎, and read it where it
//! was said.
use super::*;
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::Input;
use std::path::Path;

/// A log of `turns`, each a prompt and its answer, a minute apart.
fn log(title: &str, turns: impl IntoIterator<Item = (String, String)>) -> String {
    log_every(1, title, turns)
}

fn log_every(minutes: usize, title: &str, turns: impl IntoIterator<Item = (String, String)>) -> String {
    let mut lines = vec![format!(r#"{{"schema":20,"provider":"claude","title":"{title}"}}"#)];
    for (turn, (asked, answered)) in turns.into_iter().enumerate() {
        let at = turn * minutes;
        let sent_at = format!("2026-10-{:02}T{:02}:{:02}:00Z", 1 + at / 1440, at / 60 % 24, at % 60);
        for input in [
            Input::Prompt(asked),
            Input::PromptObservation { sent_at, prompt_id: Some(format!("prompt-{turn}")) },
            Input::Event(SessionEvent::TextDelta { text: answered }),
            Input::Event(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            }),
        ] {
            lines.push(serde_json::to_string(&LogRecord::of(&input, None).unwrap()).unwrap());
        }
    }
    lines.join("\n") + "\n"
}

/// `turns` turns, the answer of turn `at` saying the words looked for.
fn long(turns: usize, at: usize) -> String {
    saying(turns, at, "The harbour gate opens at dawn.")
}

fn saying(turns: usize, at: usize, words: &str) -> String {
    let turn = |turn| {
        let answered = if turn == at { words.into() } else { format!("answer {turn}") };
        (format!("question {turn}"), answered)
    };
    log("Long ago", (0..turns).map(turn))
}

fn plant(store: &Path, thread: u64, log: &str) {
    let dir = store.join(thread.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("log.jsonl"), log).unwrap();
}

/// A window of one open Thread, over a store that holds `logs` as Threads
/// 1, 2, … parked.
fn over<'a>(
    name: &str,
    logs: &[String],
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, std::path::PathBuf, &'a mut gpui::VisualTestContext) {
    let (dir, fake) = (scratch(name), Fake::default());
    for (thread, log) in (1..).zip(logs) {
        plant(&dir, thread, log);
    }
    let mut core = Cockpit::new(Store::open(&dir).unwrap(), Box::new(fake.clone()));
    core.open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: plain_folder(name) }).unwrap();
    let (view, cx) = operated(core, cx);
    tick(cx);
    (view, fake, dir, cx)
}

/// Type `words` in ⌘K, and what it lists once every Thread has been read.
fn look_for(words: &str, cx: &mut gpui::VisualTestContext) {
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    cx.simulate_input(words);
    until(cx, |cx| cx.debug_bounds("palette-section-messages").is_some() || nothing(cx));
}

fn nothing(cx: &mut gpui::VisualTestContext) -> bool {
    let empty = cx.update(|window, _| window.debug_text("palette-empty")).unwrap_or_default();
    empty.iter().any(|line| line.contains("No matches"))
}

/// The act of the row the palette's cursor is on.
fn on(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<crate::palette::Act> {
    view.read_with(cx, |view, cx| view.floats.palette.as_ref()?.read(cx).act())
}

/// ⏎ on the first message, and the Thread it opened drawn.
pub(super) fn go(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    assert!(cx.debug_bounds("palette-section-messages").is_some(), "messages are listed");
    for _ in 0..40 {
        if matches!(on(view, cx), Some(crate::palette::Act::Message { .. })) {
            break;
        }
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(cx.debug_bounds("palette").is_none(), "the palette shuts");
}

pub(super) fn shown(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Entity<ferrite_pane::transcript::TranscriptView> {
    view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).transcript().unwrap())
}

pub(super) fn settled(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    for _ in 0..6 {
        shown(view, cx).update(cx, |_, cx| cx.notify());
        tick(cx);
    }
}

/// The marked words are painted inside the transcript the operator reads.
#[track_caller]
fn assert_landed(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    until(cx, |cx| {
        settled(view, cx);
        shown(view, cx).read_with(cx, |transcript, _| transcript.cited_painted().is_some())
    });
    shown(view, cx).read_with(cx, |transcript, _| {
        let words = transcript.cited_painted().expect("the words are marked");
        let area = transcript.scroll().bounds();
        assert!(words.top() >= area.top() && words.bottom() <= area.bottom(), "{words:?} in {area:?}");
        assert!(words.top() - area.top() > px(100.), "what stands above them is in view too");
        assert!(!transcript.is_following_tail());
    });
}

fn in_passage(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).passage.is_some())
}

fn thread(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> u64 {
    view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).thread().unwrap().thread().get())
}

#[gpui::test]
fn messages_follow_what_the_palette_lists_and_move_no_cursor(cx: &mut TestAppContext) {
    let past = log("Ports", [("why new thread rows".into(), "a new thread row is one line".into())]);
    let (view, _fake, _dir, cx) = over("search-order", &[past], cx);
    cx.simulate_keystrokes("cmd-k n");
    leap(cx, Duration::from_secs(1));
    assert!(cx.debug_bounds("palette-section-messages").is_none(), "one letter looks for nothing");
    cx.simulate_input("ew thread");
    until(cx, |cx| cx.debug_bounds("palette-section-messages").is_some());
    let messages = cx.debug_bounds("palette-section-messages").expect("messages are listed");
    let first = cx.debug_bounds("palette-row-0").expect("the palette's own rows");
    assert!(first.top() < messages.top());
    assert!(!matches!(on(&view, cx), Some(crate::palette::Act::Message { .. })), "the cursor is on the first row");
}

#[gpui::test]
fn a_message_in_a_parked_thread_opens_it_there(cx: &mut TestAppContext) {
    let (view, fake, _dir, cx) = over("search-drawn", &[long(60, 3), long(4, 9)], cx);
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_eq!(thread(&view, cx), 1);
    assert_landed(&view, cx);
    assert!(!in_passage(&view, cx), "its own rows hold it");
    assert!(fake.sent.borrow().is_empty());
}

#[gpui::test]
fn a_message_above_what_is_drawn_is_read_where_it_was_said(cx: &mut TestAppContext) {
    let (view, _fake, _dir, cx) = over("search-undrawn", &[long(400, 150)], cx);
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    assert!(in_passage(&view, cx));

    // End goes back to the conversation as it stands.
    shown(&view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Bottom, cx));
    settled(&view, cx);
    assert!(!in_passage(&view, cx));
    assert!(shown(&view, cx).read_with(cx, |transcript, _| transcript.is_following_tail()));
}

#[gpui::test]
fn a_message_the_transcript_no_longer_holds_is_still_read(cx: &mut TestAppContext) {
    let (view, fake, _dir, cx) = over("search-folded", &[long(1300, 2)], cx);
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    assert!(in_passage(&view, cx));

    // A prompt sent from there is answered at the live end.
    cx.simulate_input("carry on");
    cx.simulate_keystrokes("enter");
    settled(&view, cx);
    assert_eq!(fake.sent.borrow().as_slice(), ["carry on"]);
    assert!(!in_passage(&view, cx));

    // A Decision that comes up over a passage stands under the word that
    // the Thread goes on, not in its place.
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    fake.streams.borrow().last().unwrap().send(decision("over-a-passage")).unwrap();
    until(cx, |cx| {
        shown(&view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Down, cx));
        settled(&view, cx);
        cx.debug_bounds("decision-actions").is_some()
    });
    assert!(in_passage(&view, cx));
    let (end, card) = (cx.debug_bounds("later-boundary").unwrap(), cx.debug_bounds("decision-actions").unwrap());
    assert!(end.bottom() <= card.top(), "{end:?} over {card:?}");
}

/// An answer longer than the window is opened where it says the words, not
/// at its top, in the live rows and in a passage alike. One this long is
/// parsed off the window, so it paints some frames after its row does.
#[gpui::test]
fn a_long_answer_is_opened_where_it_says_the_words(cx: &mut TestAppContext) {
    let padding = "A paragraph that only pads the answer.\n\n".repeat(80);
    let answer = format!("## The gates\n\n{padding}```rust\nfn gate() {{}}\n```\n\nSo `sync` in `src/lib.rs:12` moved; and `notes/plan.md` says the harbour gate opens at dawn.\n\n{padding}");
    let logs = [saying(20, 15, &answer), saying(400, 150, &answer.replace("harbour", "quayside"))];
    let (view, _fake, _dir, cx) = over("search-long", &logs, cx);
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    assert!(!in_passage(&view, cx));
    look_for("quayside gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    assert!(in_passage(&view, cx));
}

/// The answer above it is parsed off the window, and grows once the words
/// were gone to: they stay where they were brought.
#[gpui::test]
fn a_message_under_a_long_answer_is_not_pushed_out_of_view(cx: &mut TestAppContext) {
    let long = "A paragraph that only pads the answer.\n\n".repeat(200);
    let turns = |count: usize, at: usize, words: &'static str| {
        let long = long.clone();
        log("Long ago", (0..count).map(move |turn| {
            let said = if turn + 1 == at { long.clone() } else if turn == at { words.into() } else { format!("answer {turn}") };
            (format!("question {turn}"), said)
        }))
    };
    let logs = [turns(25, 20, "The harbour gate opens at dawn."), turns(400, 150, "The copper kettle boils.")];
    let (view, _fake, _dir, cx) = over("search-under-long", &logs, cx);
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    for (words, thread) in [("harbour gate", 1), ("copper kettle", 2)] {
        look_for(words, cx);
        go(&view, cx);
        assert_landed(&view, cx);
        for _ in 0..10 {
            leap(cx, Duration::from_millis(200));
            settled(&view, cx);
        }
        let drawn = cx.update(|window, _| window.debug_text(&format!("view-thread-{thread}"))).unwrap_or_default();
        assert!(drawn.iter().any(|line| line.contains(words)), "{words} not in {drawn:?}");
        assert_landed(&view, cx);
    }
}

/// The first prompt of a day stands under its date, and what was thought of
/// it after it may say the words closer together than it does.
#[gpui::test]
fn the_first_prompt_of_a_day_is_gone_to_under_its_date(cx: &mut TestAppContext) {
    let turns = (0..20).map(|turn| {
        let asked = if turn == 14 { "when does the harbour open its gate".into() } else { format!("question {turn}") };
        (asked, format!("answer {turn}"))
    });
    let thought = Input::Event(SessionEvent::ThinkingDelta { text: "The harbour gate, they ask.".into() });
    let thought = serde_json::to_string(&LogRecord::of(&thought, None).unwrap()).unwrap();
    let mut lines: Vec<_> = log_every(720, "Days", turns).lines().map(str::to_owned).collect();
    let answer = lines.iter().position(|line| line.contains("answer 14")).unwrap();
    lines.insert(answer, thought);
    let (view, _fake, _dir, cx) = over("search-day", &[lines.join("\n") + "\n"], cx);
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    let row = cx.update(|window, _| window.debug_text("view-thread-1")).unwrap_or_default();
    assert!(row.iter().any(|line| line.contains("open its gate")), "{row:?}");
    assert!(!row.iter().any(|line| line == "Thought"), "what was thought stays shut: {row:?}");
}

/// The words in an answer still being written stay put while it grows, and
/// the reader's own scroll is not taken back.
#[gpui::test]
fn a_landing_holds_while_the_answer_grows_and_lets_go_to_the_reader(cx: &mut TestAppContext) {
    let (view, fake, _dir, cx) = over("search-growing", &[long(40, 5)], cx);
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    look_for("harbour gate", cx);
    go(&view, cx);
    cx.simulate_input("carry on");
    cx.simulate_keystrokes("enter");
    settled(&view, cx);
    let say = |text: String| fake.streams.borrow().last().unwrap().send(SessionEvent::TextDelta { text }).unwrap();
    say(format!("{}The copper kettle boils.\n\n", "An opening line.\n\n".repeat(20)));
    say("More of it.\n\n".repeat(60));
    settled(&view, cx);
    // Gone to as from the palette, before the log on disk holds it.
    let answer: Vec<_> = view.read_with(cx, |view, cx| {
        let open = view.panes[view.focused(cx)].read(cx).thread().unwrap();
        let blocks = view.cockpit.read(cx).thread(open).unwrap().transcript().blocks();
        let prompt = blocks.iter().rposition(|block| matches!(block.body, Body::Prompt(_))).unwrap();
        blocks[prompt + 1..].iter().map(|block| block.id).collect()
    });
    let words = Rc::new(ferrite_core::search::Query::of("copper kettle").unwrap());
    shown(&view, cx).update(cx, |transcript, cx| transcript.land_on(answer, words, cx));
    assert_landed(&view, cx);
    let at = |cx: &mut gpui::VisualTestContext| {
        shown(&view, cx).read_with(cx, |transcript, _| transcript.cited_painted().map(|words| words.top()))
    };
    let landed = at(cx).unwrap();
    for _ in 0..5 {
        say("More of it.\n\n".repeat(20));
        settled(&view, cx);
    }
    assert!((at(cx).unwrap() - landed).abs() < px(2.), "{:?} was {landed:?}", at(cx));

    let offset = |cx: &mut gpui::VisualTestContext| {
        shown(&view, cx).read_with(cx, |transcript, _| transcript.scroll().offset().y)
    };
    let before = offset(cx);
    shown(&view, cx).update(cx, |transcript, cx| transcript.page(ferrite_pane::transcript::Page::Up, cx));
    settled(&view, cx);
    let paged = offset(cx);
    assert!(paged > before, "the page went up: {paged:?} from {before:?}");
    settled(&view, cx);
    assert_eq!(offset(cx), paged);
}

/// Going from one message of a Thread to another: the rows between are not
/// measured, or were measured where the reader stood before.
#[gpui::test]
fn a_second_message_of_the_same_thread_is_gone_to_as_the_first(cx: &mut TestAppContext) {
    let words = [(100, "The lighthouse keeper sleeps."), (150, "The copper kettle boils."), (390, "The paper boat sinks.")];
    let turns = (0..400).map(|turn| {
        let said = words.iter().find(|(at, _)| *at == turn).map(|(_, words)| words.to_string());
        (format!("question {turn}"), said.unwrap_or_else(|| format!("answer {turn}")))
    });
    let (view, _fake, _dir, cx) = over("search-again", &[log("Long ago", turns)], cx);
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    for (words, passage) in [
        ("lighthouse keeper", true),
        ("copper kettle", true),
        ("paper boat", false),
        ("lighthouse keeper", true),
        ("paper boat", false),
        ("copper kettle", true),
        ("lighthouse keeper", true),
    ] {
        look_for(words, cx);
        go(&view, cx);
        until(cx, |cx| {
            settled(&view, cx);
            let drawn = cx.update(|window, _| window.debug_text("view-thread-1")).unwrap_or_default();
            drawn.iter().any(|line| line.contains(words))
        });
        assert_landed(&view, cx);
        assert_eq!(in_passage(&view, cx), passage, "{words}");
        shown(&view, cx).read_with(cx, |transcript, _| {
            let (at, area) = (transcript.cited_painted().unwrap().top(), transcript.scroll().bounds());
            let line = area.top() + area.size.height / 3.;
            assert!((at - line).abs() < px(2.), "{words} at {at:?}, read at {line:?}");
        });
    }
}

/// Two answers with nothing between them are drawn as one text: each is gone
/// to where it says the words itself.
#[gpui::test]
fn the_second_of_two_answers_that_say_the_same_is_gone_to(cx: &mut TestAppContext) {
    let log = [
        r#"{"schema":20,"provider":"claude","title":"Twice"}"#,
        r#"{"type":"prompt","text":"question"}"#,
        r#"{"type":"activity","observation":{"kind":"main_content","id":"one","event":{"kind":"text_delta","text":"First, the harbour gate opens at dawn."}}}"#,
        r#"{"type":"activity","observation":{"kind":"main_content","id":"two","event":{"kind":"text_delta","text":"Second, the harbour gate opens at dawn."}}}"#,
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
    ];
    let (view, _fake, _dir, cx) = over("search-twice", &[log.join("\n") + "\n"], cx);
    let mut marked = Vec::new();
    for down in 0..2 {
        look_for("harbour gate", cx);
        while !matches!(on(&view, cx), Some(crate::palette::Act::Message { .. })) {
            cx.simulate_keystrokes("down");
        }
        for _ in 0..down {
            cx.simulate_keystrokes("down");
        }
        go(&view, cx);
        until(cx, |cx| {
            settled(&view, cx);
            shown(&view, cx).read_with(cx, |transcript, _| transcript.cited_painted().is_some())
        });
        marked.push(shown(&view, cx).read_with(cx, |transcript, _| transcript.cited_painted().unwrap().top()));
    }
    assert!((marked[0] - marked[1]).abs() > px(10.), "each is marked where it stands: {marked:?}");
}

/// From the second of two long answers drawn as one to the first of them, in
/// a passage: the words are far up a row that is still being parsed.
#[gpui::test]
fn the_first_of_two_long_joined_answers_is_gone_to_from_the_second(cx: &mut TestAppContext) {
    let past = long(400, 1000);
    let mut lines: Vec<_> = past.lines().map(str::to_string).collect();
    let padding = "pad words ".repeat(30) + "\n\n";
    let said = |id: &str, text: &str| serde_json::json!({"type": "activity", "observation": {"kind": "main_content", "id": id, "event": {"kind": "text_delta", "text": text}}}).to_string();
    let turn = [
        r#"{"type":"prompt","text":"both"}"#.to_string(),
        said("one", &format!("AAA the harbour gate opens.\n\n{}", padding.repeat(40))),
        said("two", "BBB the harbour gate shuts.\n\n"),
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#.to_string(),
    ];
    lines.splice(601..601, turn);
    let (view, _fake, _dir, cx) = over("search-long-pair", &[lines.join("\n") + "\n"], cx);
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    for down in [0, 1, 0, 1] {
        look_for("harbour gate", cx);
        while !matches!(on(&view, cx), Some(crate::palette::Act::Message { .. })) {
            cx.simulate_keystrokes("down");
        }
        for _ in 0..down {
            cx.simulate_keystrokes("down");
        }
        go(&view, cx);
        assert_landed(&view, cx);
        assert!(in_passage(&view, cx));
        let said = if down == 0 { "BBB" } else { "AAA" };
        let drawn = cx.update(|window, _| window.debug_text("view-thread-1")).unwrap_or_default();
        assert!(drawn.iter().any(|line| line.contains(said)), "{said} not in {drawn:?}");
    }
}

/// A prompt sent from a passage goes to the top of the live rows, with the
/// room under it for its answer, though none of them has been measured.
#[gpui::test]
fn a_prompt_sent_from_a_passage_goes_to_the_top(cx: &mut TestAppContext) {
    let (view, fake, _dir, cx) = over("search-send", &[long(400, 150)], cx);
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    assert!(in_passage(&view, cx));
    ferrite_ui::motion::testing::drive();
    cx.simulate_input("carry on");
    cx.simulate_keystrokes("enter");
    until(cx, |cx| {
        super::send_scroll::at(16, cx);
        !fake.sent.borrow().is_empty() && !in_passage(&view, cx)
    });
    for _ in 0..40 {
        super::send_scroll::at(16, cx);
    }
    let (prompt, area) = (cx.debug_bounds("transcript-prompt").expect("the prompt"), shown(&view, cx).read_with(cx, |transcript, _| transcript.scroll().bounds()));
    assert!(prompt.top() < area.top() + area.size.height / 3., "{prompt:?} in {area:?}");
    assert!(shown(&view, cx).read_with(cx, |transcript, _| transcript.send_anchored()));
}

/// The newest prompt, its long answer still being parsed under it: it comes to
/// the reading line once there is enough below it.
#[gpui::test]
fn a_prompt_over_a_long_answer_is_brought_to_the_reading_line(cx: &mut TestAppContext) {
    let long = "A paragraph that only pads the answer.\n\n".repeat(200);
    let turns = (0..400).map(|turn| match turn {
        150 => ("The lighthouse keeper sleeps.".into(), "answer".into()),
        399 => ("The copper kettle boils.".into(), long.clone()),
        _ => (format!("question {turn}"), format!("answer {turn}")),
    });
    let (view, _fake, _dir, cx) = over("search-newest", &[log("Long ago", turns)], cx);
    cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
    for _ in 0..2 {
        look_for("lighthouse keeper", cx);
        go(&view, cx);
        assert_landed(&view, cx);
        look_for("copper kettle", cx);
        go(&view, cx);
        assert_landed(&view, cx);
        for _ in 0..5 {
            leap(cx, Duration::from_millis(200));
            settled(&view, cx);
        }
        shown(&view, cx).read_with(cx, |transcript, _| {
            let (at, area) = (transcript.cited_painted().unwrap().top(), transcript.scroll().bounds());
            let line = area.top() + area.size.height / 3.;
            assert!((at - line).abs() < px(2.), "at {at:?}, read at {line:?}");
        });
    }
}

#[gpui::test]
fn the_way_back_from_a_passage_is_the_pill(cx: &mut TestAppContext) {
    let (view, _fake, _dir, cx) = over("search-pill", &[long(400, 150)], cx);
    look_for("harbour gate", cx);
    go(&view, cx);
    assert_landed(&view, cx);
    leap(cx, Duration::from_secs(1));
    settled(&view, cx);
    let pill = cx.debug_bounds("scroll-to-end").expect("the pill");
    cx.simulate_click(pill.center(), gpui::Modifiers::none());
    settled(&view, cx);
    assert!(!in_passage(&view, cx));
}

/// The log changed between the answer and ⏎: the Thread opens and says so.
#[gpui::test]
fn a_message_since_gone_says_so(cx: &mut TestAppContext) {
    let (view, _fake, dir, cx) = over("search-gone", &[long(20, 15)], cx);
    look_for("harbour gate", cx);
    plant(&dir, 1, &long(3, 9));
    go(&view, cx);
    assert_eq!(thread(&view, cx), 1);
    let gone = Body::Notice("That message is no longer in this thread".into());
    until(cx, |cx| {
        view.read_with(cx, |view, cx| {
            let open = view.panes[view.focused(cx)].read(cx).thread();
            let open = view.cockpit.read(cx).thread(open.unwrap()).unwrap();
            open.transcript().blocks().last().is_some_and(|block| block.body == gone)
        })
    });
}

#[gpui::test]
fn nothing_found_is_the_palettes_own_words(cx: &mut TestAppContext) {
    let (_view, _fake, _dir, cx) = over("search-none", &[long(4, 1)], cx);
    look_for("zzqx vanished", cx);
    assert!(nothing(cx));
    assert!(cx.debug_bounds("palette-searching").is_none());
}

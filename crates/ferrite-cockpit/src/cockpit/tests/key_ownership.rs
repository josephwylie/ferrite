//! The focused control owns its keys. Every key here goes through the
//! production binding table and a rendered, focused control, so a binding
//! that takes a key from its owner fails the test.
use super::operator::{Operator, COMPOSER};
use super::*;
use ferrite_pane::visual::web::fake::{Call, FakeEngine};
use ferrite_pane::visual::web::Input;

const SENTINEL: &str = "an unsent draft";

fn composer_unchanged(op: &mut Operator) {
    assert_eq!(op.draft(), SENTINEL, "the draft is untouched");
    assert!(op.sent().is_empty(), "nothing was sent to the provider");
}

/// Empty the Composer's line of the `typed` letters, as backspace does.
fn erase(op: &mut Operator, typed: &str) {
    op.press(&vec!["backspace"; typed.chars().count()].join(" "));
}

#[gpui::test]
fn the_launcher_opens_its_highlighted_tool_on_enter(cx: &mut TestAppContext) {
    let (core, fake, _checkout) = bound_cockpit("key-launcher", Provider::Claude);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.click("panel-tab-Overview-close");
    op.click(COMPOSER);
    op.type_text(SENTINEL);
    op.click("panel-empty-head");
    op.press("down enter");
    assert!(op.shows("panel-tab-Terminal-1"), "the Terminal's tab is open");
    assert!(op.shows("terminal-pane"), "and shown");
    composer_unchanged(&mut op);
}

#[gpui::test]
fn approval_words_type_into_the_composer_and_answer_nothing(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("key-approval", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.hear(decision("perm_words"));
    assert!(op.shows("decision-head"), "the approval is up");
    for word in ["also", "no", "yes"] {
        for letter in word.chars() {
            op.press(&letter.to_string());
        }
        assert_eq!(op.draft(), word, "{word:?} is typed text");
        assert!(op.shows("decision-head"), "{word:?} answered nothing");
        erase(&mut op, word);
    }
    assert!(op.sent().is_empty());
    op.type_text("with a note");
    op.press("cmd-enter");
    assert!(!op.shows("decision-head"), "the explicit chord still answers");
}

/// A wrap-up box stands under the answer written after its call, once the
/// turn ends. ⌘⏎ on an empty line presses its first step, once, as a click
/// does; a line with text still sends its text, and a spent box takes
/// nothing.
#[gpui::test]
fn the_send_chord_presses_a_wrap_ups_first_step_from_an_empty_line(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("key-wrap-up", 1);
    let mut op = Operator::open(cx, core, &fake);
    let wrap_up = |call: &str, op: &mut Operator| {
        op.hear(SessionEvent::ToolStarted {
            id: call.into(),
            name: ferrite_core::wrap_up::CLAUDE_NAME.into(),
            input: serde_json::json!({"next": ["Commit it", "Leave it"]}),
        });
        op.hear(SessionEvent::TextDelta {
            text: "Fixed the parser.".into(),
        });
        assert!(!op.shows("wrap-up"), "no box while the turn runs");
        op.hear(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        });
    };
    wrap_up("w1", &mut op);
    assert!(
        op.below("wrap-up", "transcript-answer"),
        "the box stands under the answer written after the call"
    );
    op.type_text("a note");
    op.press("cmd-enter");
    assert_eq!(op.sent(), ["a note"], "text on the line is sent");
    wrap_up("w2", &mut op);
    assert!(op.shows("decision-key-caps"), "the first step shows its keys");
    op.press("cmd-enter cmd-enter");
    assert_eq!(op.sent(), ["a note", "Commit it"]);
    op.press("cmd-enter");
    assert_eq!(op.sent(), ["a note", "Commit it"], "a spent box takes nothing");
}

#[gpui::test]
fn the_deny_chord_denies_an_approval_with_text_on_the_line(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("key-deny-chord", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.hear(decision("perm_deny"));
    op.type_text("a note");
    assert!(op.answered().is_empty());
    op.press("cmd-.");
    assert!(!op.shows("decision-head"), "the chord answered the approval");
    assert_eq!(op.answered().len(), 1);
    assert!(
        matches!(op.answered()[0].1, DecisionAnswer::Deny { .. }),
        "and the answer was a denial"
    );
}

/// An open menu's keys are the menu's, even over an approval whose empty
/// line binds the same arrows and ⎋, and the Composer has the keyboard
/// back once it closes.
#[gpui::test]
fn an_open_menu_keeps_its_keys_from_a_pending_approval(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("key-menu-over-decision", 1);
    let thread = core.threads()[0].thread().get();
    let mut op = Operator::open(cx, core, &fake);
    op.hear(decision("perm_menu"));
    op.click(COMPOSER);
    op.right_click("view-head");
    op.press("down");
    assert!(
        op.inside("context-menu-cursor", "context-menu-row-0"),
        "down moved the menu's cursor"
    );
    op.press("escape");
    op.click(COMPOSER);
    op.right_click(&format!("view-thread-{thread}"));
    op.press("down");
    assert!(
        op.shows("context-menu-cursor"),
        "a menu opened over a focused field keeps its keys too"
    );
    op.press("escape");
    assert!(!op.shows("context-menu"), "escape closed the menu");
    assert!(op.answered().is_empty(), "the approval heard none of it");
    assert_eq!(
        op.focused().as_deref(),
        Some(COMPOSER),
        "the Composer has the keyboard back"
    );
}

/// A menu opened from the nav list gives the list its keys and cursor back.
#[gpui::test]
fn a_menu_from_the_nav_list_gives_the_list_back_its_keys(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("key-menu-from-nav", 2);
    let rows: Vec<String> = core
        .threads()
        .iter()
        .map(|thread| format!("nav-thread-{}", thread.thread().get()))
        .collect();
    let mut op = Operator::open(cx, core, &fake);
    op.press("cmd-shift-e");
    let row = rows
        .into_iter()
        .find(|row| op.inside("nav-cursor", row))
        .expect("the list's cursor is on a Thread");
    let holder = op.focused().expect("something holds the keys");
    assert!(op.inside(&holder, "nav-column"), "the list holds the keys: {holder}");
    let holder = Some(holder);
    op.right_click(&row);
    assert!(op.shows("context-menu"), "the row's menu is open");
    op.press("escape");
    assert!(!op.shows("context-menu"));
    assert_eq!(op.focused(), holder, "the list has its keys back");
    assert!(op.inside("nav-cursor", &row), "and its cursor");
}

#[gpui::test]
fn y_answers_a_composerless_subagent_tab_while_a_composer_types_it(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, Subject};
    let (core, fake) = cockpit("key-subagent", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1000., 800.);
    let agent = AgentKey::new(Provider::Claude, "root", "keys-child");
    let mut info = AgentInfo::new(agent.clone());
    info.parent = Some(Subject::Main);
    op.hear(SessionEvent::Activity(ActivityEvent::Discovered(info)));
    op.hear(decision("main_req"));
    let SessionEvent::DecisionRequested { decision } = decision("child_req") else {
        unreachable!()
    };
    op.hear(SessionEvent::Activity(ActivityEvent::Decision {
        subject: Some(Subject::Subagent(agent)),
        decision,
    }));

    op.press("y e s");
    assert_eq!(op.draft(), "yes", "the composer types it");
    assert!(op.answered().is_empty(), "typing answered nothing");

    // ⌘D: to the next request, the subagent's, on its own tab.
    op.press("cmd-d");
    op.press("y");
    assert!(
        matches!(op.answered().as_slice(), [(id, DecisionAnswer::Allow { .. })] if id == "child_req"),
        "{:?}",
        op.answered()
    );
}

#[gpui::test]
fn files_keeps_the_keys_typed_into_its_editor_and_filter(cx: &mut TestAppContext) {
    let (core, fake, checkout) = bound_cockpit("key-files", Provider::Claude);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.type_text(SENTINEL);

    op.press("cmd-p");
    for key in ["l", "i", "b"] {
        op.press(key);
        op.hear(SessionEvent::TextDelta { text: "…".into() });
    }
    assert_eq!(op.text("files-filter"), ["lib"]);
    composer_unchanged(&mut op);

    op.press("enter");
    op.click("editor");
    for key in ["x", "y", "z"] {
        op.press(key);
        op.hear(SessionEvent::TextDelta { text: "…".into() });
    }
    op.press("cmd-s");
    assert!(
        std::fs::read_to_string(checkout.join("src/lib.rs")).unwrap().contains("xyz"),
        "every key stayed in the file"
    );
    composer_unchanged(&mut op);
}

#[gpui::test]
fn the_browser_page_gets_the_keys_the_host_binds(cx: &mut TestAppContext) {
    let (core, _, _) = super::machines::browser_core("key-browser");
    // A Server's window: the page, not a provider, hears these keys.
    let fake = Fake::default();
    let engine = std::rc::Rc::new(FakeEngine::new());
    cx.update(|cx| ferrite_pane::visual::engine::Visuals::install(engine.clone(), cx));
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1600., 900.);
    op.until(|op| engine.live_views() == 1 && op.shows("browser-preview"));
    op.type_text(SENTINEL);
    op.click("browser-preview");
    let key_downs = || {
        engine
            .journal()
            .iter()
            .filter(|call| matches!(call, Call::Input(Input::Key { down: true, .. })))
            .count()
    };
    for key in ["enter", "tab", "shift-tab", "escape", "cmd-v", "cmd-c"] {
        let before = key_downs();
        op.press(key);
        // The page has it once the Server authorizes the input (ADR 0041).
        op.until(|_| key_downs() > before);
        op.settle();
        assert_eq!(key_downs(), before + 1, "{key} reached the page");
    }
    assert_eq!(op.draft(), SENTINEL, "the draft is untouched");
}

#[gpui::test]
fn a_subagent_questions_own_answer_types_its_letters(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, Subject};
    let (core, fake) = cockpit("key-subagent-answer", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1280., 900.);
    let agent = AgentKey::new(Provider::Claude, "root", "asking-child");
    let mut info = AgentInfo::new(agent.clone());
    info.parent = Some(Subject::Main);
    op.hear(SessionEvent::Activity(ActivityEvent::Discovered(info)));
    let SessionEvent::DecisionRequested { decision } = question("child_q") else {
        unreachable!()
    };
    op.hear(SessionEvent::Activity(ActivityEvent::Decision {
        subject: Some(Subject::Subagent(agent)),
        decision,
    }));
    op.press("cmd-d");

    op.press("3");
    op.press("n a y");
    assert!(op.answered().is_empty(), "typing answered nothing: {:?}", op.answered());
    let [send] = op.all("request-submit-").try_into().expect("one question's Send");
    op.click(&send);
    let answered = op.answered();
    let [(id, DecisionAnswer::Questions { answers })] = answered.as_slice() else {
        panic!("the question was answered once: {answered:?}")
    };
    assert_eq!(id, "child_q");
    assert_eq!(answers[0].other.as_deref(), Some("nay"));
}

#[gpui::test]
fn a_question_mark_typed_on_the_panel_is_text_for_the_composer(cx: &mut TestAppContext) {
    let (core, fake, _checkout) = bound_cockpit("key-question-panel", Provider::Claude);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.press("cmd-p");
    op.press("escape");
    op.press("f6");
    let on = op.focused().expect("the keyboard is somewhere");
    assert!(op.inside(&on, "panel"), "the keyboard is on the panel: {on}");
    op.press("?");
    op.type_text("why");
    assert!(!op.shows("shortcuts-sheet"), "no sheet took the keyboard");
    assert_eq!(op.draft(), "?why");
}

/// A settled turn that ran one tool, so the transcript draws its shut
/// `Worked for` fold, the Composer empty and holding the keyboard.
fn settled_tool_turn(cx: &mut TestAppContext) -> Operator {
    let (mut core, fake) = cockpit("key-tool-fold", 1);
    let thread = core.threads()[0];
    let _ = core.send(thread, "prior prompt".into());
    let mut op = Operator::open(cx, core, &fake);
    op.hear(SessionEvent::ToolStarted {
        id: "toolu_9".into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "echo hi" }),
    });
    op.hear(SessionEvent::ToolCompleted {
        id: "toolu_9".into(),
        output: "hi".into(),
        is_error: false,
        result: ferrite_core::ToolResult::Opaque,
    });
    op.hear(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    assert!(op.shows("turn-fold"), "the turn's fold is drawn");
    assert_eq!(op.draft(), "");
    op
}

fn fold_lit(op: &mut Operator) -> bool {
    op.shows("tool-disclosure-keyboard-target")
}

#[gpui::test]
fn escape_on_a_tabbed_fold_gives_the_composer_back_its_typing(cx: &mut TestAppContext) {
    let mut op = settled_tool_turn(cx);
    op.press("tab");
    assert!(fold_lit(&mut op), "Tab lights the fold");
    op.press("escape");
    assert!(!fold_lit(&mut op), "Escape puts the fold's light out");
    op.type_text("after");
    assert_eq!(op.draft(), "after");
}

#[gpui::test]
fn letters_typed_on_a_tabbed_fold_go_to_the_composer(cx: &mut TestAppContext) {
    let mut op = settled_tool_turn(cx);
    op.press("tab");
    assert!(fold_lit(&mut op), "Tab lights the fold");
    op.press("space");
    assert!(op.shows("turn-fold-open"), "Space opens the fold");
    op.press("enter");
    assert!(op.shows("turn-fold-shut"), "Enter shuts it");
    assert_eq!(op.draft(), "", "neither key typed");
    op.type_text("typed");
    assert_eq!(op.draft(), "typed");
    assert!(!fold_lit(&mut op), "the keyboard left the fold");
}

#[gpui::test]
fn letters_and_escape_on_a_tabbed_copy_go_to_the_composer(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("key-code-copy", 1);
    let mut op = Operator::open(cx, core, &fake);
    op.hear(SessionEvent::TextDelta {
        text: "```rust\n    first();\n```".into(),
    });
    spoken(&fake, 0);
    op.settle();
    let on_copy = |op: &mut Operator| op.focused().as_deref() == Some("copy-code");
    op.press("shift-tab");
    assert!(on_copy(&mut op), "Shift-Tab reaches the code block's Copy");
    op.type_text("a");
    assert!(!on_copy(&mut op), "typing left Copy");
    op.press("shift-tab");
    assert!(on_copy(&mut op), "Shift-Tab reaches Copy again");
    op.press("escape");
    assert!(!on_copy(&mut op), "Escape left Copy");
    op.type_text("b");
    assert_eq!(op.draft(), "ab");
}

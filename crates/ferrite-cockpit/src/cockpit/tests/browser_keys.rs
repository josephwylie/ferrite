//! The Browser's keys are its page's and its own, from the page and from
//! its address, and never Ferrite's.
use super::browser_chrome::{address_text, browser_window, open_second_page, page_shown_at, START};
use super::*;
use ferrite_pane::visual::web::fake::{Call, FakeEngine};
use ferrite_pane::visual::web::{Input, Zoom};

/// The Thread on screen, with its Browser.
fn at_its_browser(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    cx: &mut gpui::VisualTestContext,
) -> bool {
    view.read_with(cx, |view, cx| view.panel_thread(cx)) == Some(thread)
        && cx.debug_bounds("browser-toolbar").is_some()
}

/// ⌘[ went back a Thread, ⌘T began one, ⌘F searched the transcript.
#[gpui::test]
fn ferrite_never_acts_on_the_browsers_own_keys(cx: &mut TestAppContext) {
    let (_engine, view, thread, cx) = browser_window(cx, "bk-never-ferrite");
    open_second_page(&view, thread, "http://localhost:5173/other", cx);
    for held in ["browser-page", "browser-address"] {
        for keys in ["cmd-[", "cmd-]", "cmd-f", "cmd-t"] {
            let place = cx
                .debug_bounds(held)
                .expect("the Browser is drawn")
                .center();
            cx.simulate_click(place, gpui::Modifiers::none());
            tick(cx);
            cx.simulate_keystrokes(keys);
            tick(cx);
            assert!(
                at_its_browser(&view, thread, cx),
                "{keys} at {held} stays with the Browser"
            );
            if let Some(find) = cx.debug_bounds("find-bar") {
                let browser = cx.debug_bounds("browser-preview").unwrap();
                assert!(
                    browser.contains(&find.center()),
                    "{keys} at {held} finds in the page"
                );
            }
        }
    }
}

pub(super) fn focus_page(cx: &mut gpui::VisualTestContext) {
    let page = cx
        .debug_bounds("browser-page")
        .expect("the page is drawn")
        .center();
    cx.simulate_click(page, gpui::Modifiers::none());
    tick(cx);
}

pub(super) fn press(selector: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is drawn"))
        .center();
    cx.simulate_click(at, gpui::Modifiers::none());
    tick(cx);
}

pub(super) fn go(url: &str, cx: &mut gpui::VisualTestContext) {
    press("browser-address", cx);
    cx.simulate_keystrokes("cmd-l");
    cx.simulate_input(url);
    cx.simulate_keystrokes("enter");
}

/// The keys the pages were given, as pressed.
pub(super) fn keys_given(engine: &FakeEngine) -> Vec<String> {
    engine
        .journal()
        .into_iter()
        .filter_map(|call| match call {
            Call::Input(Input::Key {
                key,
                down: true,
                modifiers,
                ..
            }) if modifiers.command => Some(format!("cmd-{key}")),
            Call::Input(Input::Key {
                key, down: true, ..
            }) => Some(key),
            _ => None,
        })
        .collect()
}

fn asked(engine: &FakeEngine, what: Call) -> usize {
    engine
        .journal()
        .iter()
        .filter(|call| **call == what)
        .count()
}

pub(super) fn active(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    cx: &mut gpui::VisualTestContext,
) -> ferrite_core::browser::Tab {
    view.read_with(cx, |view, _| {
        let (state, _) = view.browsers.shown_for_test(thread).unwrap();
        state
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == state.active)
            .unwrap()
            .clone()
    })
}

#[gpui::test]
fn back_forward_and_reload_act_on_the_page_from_keys_and_buttons(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-history");
    press("browser-back", cx);
    assert_eq!(
        asked(&engine, Call::BrowserBack),
        0,
        "no page is behind the first"
    );
    go("http://localhost:5173/next", cx);
    page_shown_at(&view, thread, "http://localhost:5173/next", cx);

    focus_page(cx);
    cx.simulate_keystrokes("cmd-[");
    page_shown_at(&view, thread, START, cx);
    cx.simulate_keystrokes("cmd-]");
    page_shown_at(&view, thread, "http://localhost:5173/next", cx);
    press("browser-back", cx);
    page_shown_at(&view, thread, START, cx);
    press("browser-forward", cx);
    page_shown_at(&view, thread, "http://localhost:5173/next", cx);

    for reload in ["cmd-r", "f5", ""] {
        let before = active(&view, thread, cx).document();
        match reload {
            "" => press("browser-reload", cx),
            keys => cx.simulate_keystrokes(keys),
        }
        until(cx, |cx| active(&view, thread, cx).document() != before);
        page_shown_at(&view, thread, "http://localhost:5173/next", cx);
    }
    assert!(
        keys_given(&engine).is_empty(),
        "the page is given none of them"
    );
}

#[gpui::test]
fn the_page_gets_its_own_keys_and_f6_leaves_it(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-page-keys");
    focus_page(cx);
    let own = [
        "a",
        "tab",
        "escape",
        "pageup",
        "end",
        "cmd-b",
        "cmd-i",
        "cmd-u",
        "cmd-enter",
        "cmd-c",
        "cmd-a",
    ];
    for keys in own {
        cx.simulate_keystrokes(keys);
    }
    until(cx, |_| keys_given(&engine).len() == own.len());
    assert_eq!(keys_given(&engine), own);
    cx.simulate_keystrokes("f6");
    tick(cx);
    cx.simulate_keystrokes("b");
    tick(cx);
    assert_eq!(
        keys_given(&engine).len(),
        own.len(),
        "the keyboard left the page"
    );
    assert!(at_its_browser(&view, thread, cx));
}

/// AppKit never says that a key pressed under ⌘ was let go.
#[gpui::test]
fn a_chord_on_the_page_does_not_hold_the_agent_off(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-chord-held");
    focus_page(cx);
    cx.simulate_keystrokes("cmd-c");
    until(cx, |_| !keys_given(&engine).is_empty());
    until(cx, |cx| !active(&view, thread, cx).protected);
}

#[gpui::test]
fn the_address_hands_the_keyboard_to_its_page(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-address");
    focus_page(cx);
    go("http://localhost:5173/next", cx);
    page_shown_at(&view, thread, "http://localhost:5173/next", cx);
    cx.simulate_keystrokes("x");
    until(cx, |_| keys_given(&engine) == ["x"]);

    cx.simulate_keystrokes("cmd-l");
    cx.simulate_input("half");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(
        address_text(&view, thread, cx),
        "http://localhost:5173/next",
        "escape undoes the typing"
    );
    cx.simulate_keystrokes("escape");
    tick(cx);
    cx.simulate_keystrokes("y");
    until(cx, |_| keys_given(&engine) == ["x", "y"]);
}

#[gpui::test]
fn find_looks_in_the_page_steps_and_ends_with_it(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-find");
    let last = |engine: &FakeEngine| {
        engine
            .journal()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                Call::Input(Input::Find {
                    text,
                    match_case,
                    forward,
                }) => Some((text, match_case, forward)),
                _ => None,
            })
    };
    let looks_for = |text: &str, forward| Some((text.to_owned(), false, forward));
    focus_page(cx);
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    cx.simulate_input("needle");
    until(cx, |_| last(&engine) == looks_for("needle", true));
    until(cx, |cx| cx.debug_bounds("find-count").is_some());
    let steps = |engine: &FakeEngine| {
        engine
            .journal()
            .iter()
            .filter(|call| matches!(call, Call::Input(Input::Find { .. })))
            .count()
    };
    let before = steps(&engine);
    cx.simulate_keystrokes("shift-enter");
    until(cx, |_| last(&engine) == looks_for("needle", false));
    cx.simulate_keystrokes("cmd-g");
    until(cx, |_| {
        last(&engine) == looks_for("needle", true) && steps(&engine) == before + 2
    });
    cx.simulate_keystrokes("escape");
    until(cx, |_| last(&engine) == looks_for("", true));
    assert!(cx.debug_bounds("find-bar").is_none());
    cx.simulate_keystrokes("z");
    until(cx, |_| keys_given(&engine) == ["z"]);

    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    assert!(cx.debug_bounds("find-bar").is_some());
    cx.simulate_keystrokes("cmd-r");
    until(cx, |cx| cx.debug_bounds("find-bar").is_none());
    page_shown_at(&view, thread, START, cx);
    cx.simulate_keystrokes("q");
    until(cx, |_| keys_given(&engine) == ["z", "q"]);
}

/// Its line also tells of keys that land together, a moved caret and ⌘F
/// selecting it again: the page stays on its first match.
#[gpui::test]
fn only_a_changed_find_or_a_step_moves_the_match(cx: &mut TestAppContext) {
    let (engine, _view, _thread, cx) = browser_window(cx, "bk-find-once");
    let asked_for = |engine: &FakeEngine| {
        asked(
            engine,
            Call::Input(Input::Find {
                text: "needle".into(),
                match_case: false,
                forward: true,
            }),
        )
    };
    focus_page(cx);
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    cx.update(|window, cx| {
        for letter in ["n", "e", "e", "d", "l", "e"] {
            window.dispatch_keystroke(gpui::Keystroke::parse(letter).unwrap(), cx);
        }
    });
    until(cx, |cx| cx.debug_bounds("find-count").is_some());
    tick(cx);
    assert_eq!(asked_for(&engine), 1, "the letters");
    for keys in ["left", "cmd-f"] {
        cx.simulate_keystrokes(keys);
        tick(cx);
        assert_eq!(asked_for(&engine), 1, "{keys}");
    }
    cx.simulate_keystrokes("enter");
    until(cx, |_| asked_for(&engine) == 2);
}

#[gpui::test]
fn zoom_shows_while_it_is_not_whole_and_a_press_resets_it(cx: &mut TestAppContext) {
    let (engine, _view, _thread, cx) = browser_window(cx, "bk-zoom");
    let zooms = |engine: &FakeEngine, zoom| asked(engine, Call::Input(Input::Zoom(zoom)));
    assert!(cx.debug_bounds("browser-zoom").is_none());
    focus_page(cx);
    cx.simulate_keystrokes("cmd-= cmd--");
    until(cx, |_| zooms(&engine, Zoom::Out) == 1);
    tick(cx);
    assert!(cx.debug_bounds("browser-zoom").is_none(), "whole again");
    cx.simulate_keystrokes("cmd-=");
    until(cx, |cx| cx.debug_bounds("browser-zoom").is_some());
    press("browser-zoom", cx);
    until(cx, |cx| cx.debug_bounds("browser-zoom").is_none());
    assert_eq!(
        (zooms(&engine, Zoom::In), zooms(&engine, Zoom::Reset)),
        (2, 1)
    );
    cx.simulate_keystrokes("cmd-alt-i");
    until(cx, |_| asked(&engine, Call::Input(Input::DevTools)) == 1);
}

/// ⌘W, however often it is pressed, closes what is in the Browser and then
/// the Browser, and never the Thread.
#[gpui::test]
fn closing_ends_at_the_browser(cx: &mut TestAppContext) {
    let (_engine, view, thread, cx) = browser_window(cx, "bk-close");
    focus_page(cx);
    cx.simulate_keystrokes("cmd-t");
    tick(cx);
    assert!(cx.debug_bounds("browser-start").is_some());
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(
        cx.debug_bounds("browser-start").is_none(),
        "the new tab goes first"
    );
    cx.simulate_keystrokes("cmd-w");
    until(cx, |cx| cx.debug_bounds("browser-start").is_some());
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(
        cx.debug_bounds("browser-toolbar").is_none(),
        "then the Browser"
    );
    assert_eq!(
        view.read_with(cx, |view, cx| view.panel_thread(cx)),
        Some(thread)
    );
}

#[gpui::test]
fn an_empty_browser_opens_with_the_keyboard_in_its_address(cx: &mut TestAppContext) {
    let (_engine, view, thread, cx) = browser_window(cx, "bk-opened");
    focus_page(cx);
    cx.simulate_keystrokes("cmd-w");
    until(cx, |cx| cx.debug_bounds("browser-start").is_some());
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    view.update(cx, |view, cx| {
        view.run_opener(thread, crate::cockpit::panel::Opener::Browser, cx)
    });
    until(cx, |cx| {
        cx.simulate_input("a");
        address_text(&view, thread, cx).ends_with('a')
    });
}

#[gpui::test]
fn an_empty_tab_offers_recent_pages_and_the_threads_servers(cx: &mut TestAppContext) {
    let (_engine, view, thread, cx) = browser_window(cx, "bk-start");
    go("http://localhost:5173/next", cx);
    page_shown_at(&view, thread, "http://localhost:5173/next", cx);
    cx.simulate_keystrokes("cmd-t");
    tick(cx);
    assert!(
        cx.debug_bounds("panel-servers").is_none(),
        "no server runs yet"
    );
    let overview = view.read_with(cx, |view, _| view.panel.overview.clone());
    // The window reads the Thread's machine too, where none runs.
    until(cx, |cx| {
        overview.update(cx, |overview, cx| {
            let server = ferrite_core::local_server::LocalServer {
                port: 5173,
                process: "node".into(),
            };
            overview.set_servers(thread, vec![server], cx)
        });
        cx.run_until_parked();
        cx.debug_bounds("panel-server-5173").is_some()
    });
    assert!(
        cx.debug_bounds("browser-recent-2").is_none(),
        "each page once"
    );

    press("browser-recent-1", cx);
    until(cx, |cx| {
        view.read_with(cx, |view, _| {
            view.browsers.shown_for_test(thread).unwrap().0.tabs.len()
        }) == 2
    });
    page_shown_at(&view, thread, START, cx);
    assert!(
        cx.debug_bounds("browser-start").is_none(),
        "the page took its place"
    );

    cx.simulate_keystrokes("cmd-t");
    tick(cx);
    let first = cx
        .debug_bounds("browser-recent-0")
        .expect("the page just shown")
        .center();
    cx.simulate_mouse_move(first, None, gpui::Modifiers::none());
    tick(cx);
    press("browser-recent-0-forget", cx);
    assert!(
        cx.debug_bounds("browser-recent-1").is_none(),
        "one page is left"
    );
    assert!(
        cx.debug_bounds("browser-start").is_some(),
        "forgetting opens nothing"
    );
}

/// A key that acts on the rest of the window anywhere else acts on nothing
/// from the Browser's own fields: ⌘⏎ sent the draft and ⇧⇥ changed the
/// permission mode.
#[gpui::test]
fn the_browsers_fields_keep_the_windows_keys_from_the_rest_of_it(cx: &mut TestAppContext) {
    let (_engine, view, thread, cx) = browser_window(cx, "bk-fields");
    let draft = "not finished";
    view.update(cx, |view, cx| {
        view.panes[0]
            .composer(cx)
            .update(cx, |line, cx| line.set(draft.into(), cx));
    });
    let folded = view.read_with(cx, |view, _| view.columns.nav_folded());
    for field in ["cmd-l", "cmd-f", "cmd-t"] {
        focus_page(cx);
        cx.simulate_keystrokes(field);
        tick(cx);
        for keys in ["cmd-enter", "cmd-b", "cmd-i"] {
            cx.simulate_keystrokes(keys);
            tick(cx);
            assert_eq!(composer_text(&view, cx), draft, "{keys} after {field}");
            view.read_with(cx, |view, cx| {
                assert_eq!(view.columns.nav_folded(), folded, "{keys} after {field}");
                assert!(!view.nav_view.read(cx).keys_held, "{keys} after {field}");
            });
        }
        assert!(at_its_browser(&view, thread, cx));
    }
    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    assert!(
        view.read_with(cx, |view, _| view.floats.palette.is_some()),
        "the palette opens from the address"
    );
}

#[gpui::test]
fn tab_walks_the_browsers_row_to_its_page(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-tab");
    focus_page(cx);
    cx.simulate_keystrokes("cmd-l tab tab tab");
    tick(cx);
    cx.simulate_keystrokes("x");
    until(cx, |_| keys_given(&engine) == ["x"]);

    let before = active(&view, thread, cx).document();
    cx.simulate_keystrokes("cmd-l shift-tab");
    tick(cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    until(cx, |cx| active(&view, thread, cx).document() != before);
}

#[gpui::test]
fn a_recent_page_or_a_server_opens_with_the_keyboard(cx: &mut TestAppContext) {
    let (engine, view, thread, cx) = browser_window(cx, "bk-opened-page");
    go("http://localhost:5173/next", cx);
    page_shown_at(&view, thread, "http://localhost:5173/next", cx);
    cx.simulate_keystrokes("cmd-t");
    tick(cx);
    press("browser-recent-1", cx);
    page_shown_at(&view, thread, START, cx);
    cx.simulate_keystrokes("q");
    until(cx, |_| keys_given(&engine) == ["q"]);

    // The Overview's row, pressed while a prompt is being written.
    let prompt = view.read_with(cx, |view, cx| view.panes[0].composer(cx));
    cx.update(|window, cx| {
        let prompt = gpui::Focusable::focus_handle(prompt.read(cx), cx);
        window.focus(&prompt, cx);
    });
    tick(cx);
    let overview = view.read_with(cx, |view, _| view.panel.overview.clone());
    let server = "http://localhost:5174/";
    overview.update(cx, |_, cx| {
        cx.emit(crate::cockpit::panel::overview::OverviewEvent::OpenServer(
            thread,
            server.into(),
        ))
    });
    page_shown_at(&view, thread, server, cx);
    cx.simulate_keystrokes("r");
    until(cx, |_| keys_given(&engine) == ["q", "r"]);
}

/// At rest the address reads from its start, with nothing picked in it.
#[gpui::test]
fn the_address_rests_at_its_start(cx: &mut TestAppContext) {
    let (_engine, view, thread, cx) = browser_window(cx, "bk-address-rest");
    let caret = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.browsers.chrome.read(cx).field_for_test(thread).read(cx).cursor()
        })
    };
    assert_eq!(caret(cx), 0, "a page's address");
    focus_page(cx);
    cx.simulate_keystrokes("cmd-l");
    tick(cx);
    assert_eq!(caret(cx), START.len(), "picked whole to be typed over");
    cx.simulate_keystrokes("cmd-f");
    tick(cx);
    assert_eq!(caret(cx), 0, "the find bar has the keyboard");
}

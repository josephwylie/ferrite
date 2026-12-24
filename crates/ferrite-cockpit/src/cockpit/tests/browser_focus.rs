//! Once the keyboard is in the Browser it stays there, whatever had it goes:
//! on the page shown, or on the address where none is. It is the operator's
//! to take out, and nothing pulls it back.
use super::browser_chrome::{
    address_text, alert, answered, browser_window, page_shown_at, press_page_menu, tab_count,
    type_in_composer, START,
};
use super::browser_keys::{active, focus_page, go, keys_given, press};
use super::*;
use ferrite_core::browser::Action;
use ferrite_pane::visual::web::fake::FakeEngine;
use std::sync::atomic::{AtomicUsize, Ordering};

const DRAFT: &str = "not finished";
const OTHER: &str = "http://localhost:5173/other";
const THIRD: &str = "http://localhost:5173/third";

/// The Thread's Browser on `START`, a draft in the Composer behind it, and
/// the keyboard on the page.
struct At<'a> {
    engine: std::rc::Rc<FakeEngine>,
    view: Entity<CockpitView>,
    thread: ThreadKey,
    cx: &'a mut gpui::VisualTestContext,
}

impl<'a> At<'a> {
    fn page(cx: &'a mut TestAppContext, name: &str) -> Self {
        let (engine, view, thread, cx) = browser_window(cx, name);
        view.update(cx, |view, cx| {
            view.panes[0]
                .composer(cx)
                .update(cx, |line, cx| line.set(DRAFT.into(), cx));
        });
        focus_page(cx);
        Self {
            engine,
            view,
            thread,
            cx,
        }
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        tick(self.cx);
    }

    /// A second page in a tab of its own, with the keyboard.
    fn second_page(&mut self) {
        self.keys("cmd-t");
        go(OTHER, self.cx);
        self.shows(OTHER);
    }

    fn shows(&mut self, url: &str) {
        page_shown_at(&self.view, self.thread, url, self.cx);
    }

    fn no_page(&mut self) {
        until(self.cx, |cx| cx.debug_bounds("browser-start").is_some());
        tick(self.cx);
    }

    fn tab(&mut self) -> u64 {
        active(&self.view, self.thread, self.cx).id.0
    }

    /// From the address to the control `named` by `step`, and press it with
    /// Enter.
    fn walk_and_press(&mut self, step: &str, named: &str) {
        self.keys("cmd-l");
        for _ in 0..16 {
            let at = self.cx.update(|window, _| window.focused_debug_selector());
            if at.as_deref() == Some(named) {
                self.cx.simulate_keystrokes("enter");
                self.cx.simulate_event(gpui::KeyUpEvent {
                    keystroke: gpui::Keystroke::parse("enter").unwrap(),
                });
                return tick(self.cx);
            }
            self.keys(step);
        }
        panic!("{named} is not on the way round the row");
    }

    fn act(&mut self, action: Action) {
        let thread = self.thread;
        self.view
            .update(self.cx, |view, cx| view.browser_action(thread, action, cx));
    }

    /// What is typed next goes to the page, once the Server's answer says
    /// which page that is: the tabs are drawn a beat before it.
    fn on_the_page(&mut self) {
        answered(&self.view, self.thread, self.cx);
        let given = keys_given(&self.engine).len();
        self.keys("enter");
        self.keys("x");
        self.draft_kept();
        let engine = self.engine.clone();
        until(self.cx, |_| keys_given(&engine).len() == given + 2);
    }

    /// What is typed next goes to the address.
    fn in_the_address(&mut self) {
        self.cx.simulate_input("x");
        tick(self.cx);
        assert_eq!(address_text(&self.view, self.thread, self.cx), "x");
        self.draft_kept();
    }

    fn draft_kept(&mut self) {
        assert_eq!(composer_text(&self.view, self.cx), DRAFT);
    }
}

/// Numbers the folders of `stays!`: a socket stands in each, and its path may
/// not be as long as a test's name makes it.
static STAYS: AtomicUsize = AtomicUsize::new(0);

/// Every way what has the keyboard can go, each from a page with the
/// keyboard, and where it then is.
macro_rules! stays {
    ($($name:ident: $go:expr => $rests:ident;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            let dir = format!("bf-{}", STAYS.fetch_add(1, Ordering::Relaxed));
            let mut at = At::page(cx, &dir);
            let go: fn(&mut At) = $go;
            go(&mut at);
            at.$rests();
        }
    )*};
}

stays! {
    the_zoom_button_pressed: |at| {
        at.keys("cmd-=");
        until(at.cx, |cx| cx.debug_bounds("browser-zoom").is_some());
        at.walk_and_press("tab", "browser-zoom");
        until(at.cx, |cx| cx.debug_bounds("browser-zoom").is_none());
    } => on_the_page;
    cancel_new_tab_pressed: |at| {
        at.keys("cmd-t");
        at.walk_and_press("shift-tab", "browser-cancel-new-tab");
    } => on_the_page;
    the_shown_tabs_cross_pressed: |at| {
        at.second_page();
        let tab = at.tab();
        at.walk_and_press("shift-tab", &format!("browser-close-tab-{tab}"));
        at.shows(START);
    } => on_the_page;
    another_tabs_cross_pressed: |at| {
        let tab = at.tab();
        at.second_page();
        at.walk_and_press("shift-tab", &format!("browser-close-tab-{tab}"));
        until(at.cx, |cx| cx.debug_bounds("browser-tabs").is_none());
    } => on_the_page;
    the_shown_tabs_cross_clicked: |at| {
        at.second_page();
        let tab = at.tab();
        press(Box::leak(format!("browser-close-tab-{tab}").into()), at.cx);
        at.shows(START);
    } => on_the_page;
    another_pages_tab_clicked: |at| {
        let tab = at.tab();
        at.second_page();
        press(Box::leak(format!("browser-tab-{tab}").into()), at.cx);
        at.shows(START);
    } => on_the_page;
    another_pages_tab_clicked_from_the_address: |at| {
        let tab = at.tab();
        at.second_page();
        at.keys("cmd-l");
        press(Box::leak(format!("browser-tab-{tab}").into()), at.cx);
        at.shows(START);
    } => on_the_page;
    the_shown_page_closed_by_key: |at| {
        at.second_page();
        at.keys("cmd-w");
        at.shows(START);
    } => on_the_page;
    the_last_page_closed_by_key: |at| {
        at.keys("cmd-w");
        at.no_page();
    } => in_the_address;
    the_shown_page_closed_by_its_agent: |at| {
        at.second_page();
        let tab = active(&at.view, at.thread, at.cx).id;
        at.act(Action::Close { tab });
        at.shows(START);
    } => on_the_page;
    the_last_page_closed_by_its_agent: |at| {
        let tab = active(&at.view, at.thread, at.cx).id;
        at.act(Action::Close { tab });
        at.no_page();
    } => in_the_address;
    two_addresses_opened_quickly: |at| {
        at.keys("cmd-t");
        go(OTHER, at.cx);
        at.cx.simulate_keystrokes("cmd-t");
        go(THIRD, at.cx);
        at.shows(THIRD);
    } => on_the_page;
    a_page_opening_a_tab_itself: |at| {
        at.engine.request_window(OTHER);
        at.shows(OTHER);
    } => on_the_page;
    a_page_opening_a_tab_under_the_find_bar: |at| {
        at.keys("cmd-f");
        at.engine.request_window(OTHER);
        at.shows(OTHER);
        assert!(at.cx.debug_bounds("find-bar").is_none());
    } => on_the_page;
    a_page_opening_a_tab_under_its_menu: |at| {
        press("browser-more", at.cx);
        at.engine.request_window(OTHER);
        at.shows(OTHER);
        at.keys("escape");
    } => on_the_page;
    the_find_bars_close_pressed: |at| {
        at.keys("cmd-f tab tab tab");
        at.cx.simulate_keystrokes("enter");
        at.cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        until(at.cx, |cx| cx.debug_bounds("find-bar").is_none());
    } => on_the_page;
    the_find_bar_opened_and_closed_at_once: |at| {
        at.cx.simulate_keystrokes("cmd-f escape");
        tick(at.cx);
        assert!(at.cx.debug_bounds("find-bar").is_none());
    } => on_the_page;
    the_find_bar_closed_by_a_click_from_the_composer: |at| {
        at.keys("cmd-f");
        let composer = at.cx.debug_bounds("composer-block").unwrap().center();
        at.cx.simulate_click(composer, gpui::Modifiers::none());
        tick(at.cx);
        press("find-close", at.cx);
        assert!(at.cx.debug_bounds("find-bar").is_none());
    } => on_the_page;
    escape_on_a_button_of_the_find_bar: |at| {
        at.keys("cmd-f tab");
        at.keys("escape");
        assert!(at.cx.debug_bounds("find-bar").is_none(), "as in its field");
    } => on_the_page;
    the_pages_own_dialog_answered: |at| {
        at.engine.raise_dialog(alert("Saved"));
        until(at.cx, |cx| cx.debug_bounds("browser-dialog").is_some());
        tick(at.cx);
        at.keys("enter");
        until(at.cx, |cx| cx.debug_bounds("browser-dialog").is_none());
        tick(at.cx);
    } => on_the_page;
    the_last_page_closed_from_its_menu: |at| {
        let (view, thread) = (at.view.clone(), at.thread);
        press_page_menu(&view, thread, "Close tab", at.cx);
        at.no_page();
    } => in_the_address;
}

/// The page shown goes for another while the operator types in the Composer.
#[gpui::test]
fn a_page_that_goes_takes_no_keyboard_from_the_composer(cx: &mut TestAppContext) {
    let mut at = At::page(cx, "bf-composer");
    at.second_page();
    let view = at.view.clone();
    view.update(at.cx, |view, cx| {
        let composer = view.panes[0].composer(cx);
        composer.update(cx, |line, cx| line.set(String::new(), cx));
    });
    type_in_composer(&view, "a", at.cx);
    let tab = active(&at.view, at.thread, at.cx).id;
    at.act(Action::Close { tab });
    at.shows(START);
    at.cx.simulate_input("b");
    at.engine.raise_dialog_at(START, alert("Saved"));
    until(at.cx, |cx| cx.debug_bounds("browser-dialog").is_some());
    tick(at.cx);
    at.keys("enter");
    at.cx.simulate_input("c");
    tick(at.cx);
    assert_eq!(composer_text(&at.view, at.cx), "abc");
    assert!(keys_given(&at.engine).is_empty());
}

/// An address is on its way when the operator goes to the Composer.
#[gpui::test]
fn a_page_on_its_way_takes_no_keyboard_from_the_composer(cx: &mut TestAppContext) {
    let mut at = At::page(cx, "bf-on-its-way");
    at.keys("cmd-t");
    go(OTHER, at.cx);
    let composer = at.cx.debug_bounds("composer-block").unwrap().center();
    at.cx.simulate_click(composer, gpui::Modifiers::none());
    at.shows(OTHER);
    at.cx.simulate_input("!");
    tick(at.cx);
    assert!(composer_text(&at.view, at.cx).contains('!'));
    assert!(keys_given(&at.engine).is_empty());
}

#[gpui::test]
fn f6_leaves_the_browser_for_good(cx: &mut TestAppContext) {
    let mut at = At::page(cx, "bf-f6");
    at.second_page();
    at.keys("f6");
    let tab = active(&at.view, at.thread, at.cx).id;
    at.act(Action::Close { tab });
    at.shows(START);
    at.keys("x");
    assert!(keys_given(&at.engine).is_empty());
    assert_eq!(tab_count(&at.view, at.thread, at.cx), 1);
}

/// The Thread gone to shows a Browser of its own.
#[gpui::test]
fn another_thread_gets_the_keyboard_in_its_composer(cx: &mut TestAppContext) {
    let mut at = At::page(cx, "bf-thread");
    let other = super::browser_chrome::open_second_page(&at.view, at.thread, OTHER, at.cx);
    focus_page(at.cx);
    let view = at.view.clone();
    view.update(at.cx, |view, cx| view.focus_thread(other, cx));
    page_shown_at(&view, other, OTHER, at.cx);
    at.keys("x");
    assert!(keys_given(&at.engine).is_empty());
    at.draft_kept();
}

/// `http://localhost:5173` stood alone, its path wrapped out of sight.
#[gpui::test]
fn a_long_address_at_rest_is_one_line(cx: &mut TestAppContext) {
    let mut at = At::page(cx, "bf-long");
    let long = format!("http://localhost:5173/{}", "a-long-path/".repeat(12));
    go(&long, at.cx);
    at.shows(&long);
    let address = at.view.read_with(at.cx, |view, cx| {
        view.browsers.chrome.read(cx).field_for_test(at.thread)
    });
    let last = at.cx.update(|window, cx| {
        address.update(cx, |field, cx| {
            use gpui::EntityInputHandler;
            let at = |field: &mut ferrite_pane::composer::Composer,
                      offset,
                      window: &mut Window,
                      cx: &mut _| {
                let none = gpui::Bounds::default();
                field
                    .bounds_for_range(offset..offset, none, window, cx)
                    .unwrap()
                    .origin
                    .y
            };
            (at(field, 0, window, cx), at(field, long.len(), window, cx))
        })
    });
    assert_eq!(last.0, last.1);
}

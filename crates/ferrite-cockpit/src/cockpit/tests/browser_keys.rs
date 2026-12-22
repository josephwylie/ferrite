//! The Browser's keys are its page's and its own, from the page and from
//! its address, and never Ferrite's.
use super::browser_chrome::{browser_window, open_second_page};
use super::*;

/// The Thread on screen, with its Browser.
fn at_its_browser(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) -> bool {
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
            let place = cx.debug_bounds(held).expect("the Browser is drawn").center();
            cx.simulate_click(place, gpui::Modifiers::none());
            tick(cx);
            cx.simulate_keystrokes(keys);
            tick(cx);
            assert!(at_its_browser(&view, thread, cx), "{keys} at {held} stays with the Browser");
            if let Some(find) = cx.debug_bounds("find-bar") {
                let browser = cx.debug_bounds("browser-preview").unwrap();
                assert!(browser.contains(&find.center()), "{keys} at {held} finds in the page");
            }
        }
    }
}

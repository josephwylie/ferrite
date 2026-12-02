//! Every door to a link opens the one destination it names: a PR link's
//! menu, the row's Thread link, and a link in an answer.
use super::*;

const REPO_A: &str = "https://github.com/o/repo-a/pull/101";
const REPO_B: &str = "https://github.com/o/repo-b/pull/202";

fn pr(number: u64, url: Option<&str>) -> ferrite_core::pull_request::PullRequest {
    ferrite_core::pull_request::PullRequest {
        number,
        url: url.map(str::to_string),
        ..pr_with_checks()
    }
}

/// Two Threads on two forges' PRs, A shown with its panel hidden, B in the
/// nav: the audit's cross-thread fixture.
fn two_prs<'a>(
    name: &str,
    b: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, [ThreadKey; 2], &'a mut gpui::VisualTestContext) {
    let (core, _fake) = cockpit(name, 2);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    let (a, b_thread) = (threads[0], threads[1]);
    view.update(cx, |view, cx| {
        view.pr_landed(a, Some(pr(101, Some(REPO_A))), cx);
        view.pr_landed(b_thread, Some(pr(202, b)), cx);
        let mut snapshot = super::pr::snapshot(ferrite_core::protocol::WirePrState::Open);
        snapshot.number = 202;
        snapshot.url = REPO_B.into();
        view.fixture_pr_snapshot(b_thread, snapshot, cx);
        view.focus_thread(a, cx);
    });
    tick(cx);
    view.update(cx, |view, cx| {
        if view.panel_open(a) {
            view.toggle_panel_now(cx);
        }
    });
    tick(cx);
    (view, [a, b_thread], cx)
}

fn press(selector: String, button: MouseButton, modifiers: gpui::Modifiers, cx: &mut gpui::VisualTestContext) {
    let at = debug_bounds(cx, selector.clone()).unwrap_or_else(|| panic!("{selector}")).center();
    cx.simulate_mouse_down(at, button, modifiers);
    cx.simulate_mouse_up(at, button, modifiers);
    tick(cx);
}

/// The row keeps the Thread's menu, whose link is named for what it is.
#[gpui::test]
fn the_rows_menu_names_the_thread_link(cx: &mut TestAppContext) {
    let (view, [a, _], cx) = two_prs("link-row-menu", Some(REPO_B), cx);
    press(format!("nav-thread-{}", a.thread().get()), MouseButton::Right, gpui::Modifiers::none(), cx);
    let labels: Vec<String> = view.read_with(cx, |view, cx| {
        view.context_rows(MenuTarget::Thread(a), cx)
            .into_iter()
            .flatten()
            .map(|(item, _)| item.label.to_string())
            .collect()
    });
    assert!(cx.debug_bounds("context-menu").is_some(), "the row's own menu opens");
    assert!(labels.contains(&"Copy thread link".to_string()), "{labels:?}");
    assert!(!labels.contains(&"Copy link".to_string()), "the label is not ambiguous");
}

/// A PR the forge has not given an address for opens natively, and says
/// why on every row that needs the address.
#[gpui::test]
fn a_pr_without_an_address_says_why_on_its_rows(cx: &mut TestAppContext) {
    let (view, [_, b], cx) = two_prs("link-pr-badge-no-url", None, cx);
    let rows = view.read_with(cx, |view, cx| view.context_rows(MenuTarget::PrLink(b), cx));
    let disabled: Vec<(String, bool)> = rows
        .into_iter()
        .flatten()
        .map(|(item, _)| (item.label.to_string(), item.disabled))
        .collect();
    assert_eq!(
        disabled,
        [
            ("Open pull request".to_string(), false),
            ("Open in integrated browser".to_string(), true),
            ("Open in system browser".to_string(), true),
            ("Copy link address".to_string(), true),
        ]
    );
}

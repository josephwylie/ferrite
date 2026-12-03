//! A Thread's PR as the operator meets it: when the forge is asked for it,
//! the actions on it, and its tab in the Panel. The forge behind the
//! test's Server says what `gh` would (`forge`); the window reads it as it
//! reads `gh`.
use super::forge::{on_branch, on_pr_tab, open_pr_tab, pr48, pr48_as, says};
use super::operator::Operator;
use super::*;
use ferrite_reviewr::forge::{PrState, PrView};

/// The palette's rows, by their words, with `typed` in its field; shut
/// again.
fn palette(op: &mut Operator, typed: &str) -> Vec<String> {
    op.press("cmd-k");
    op.type_text(typed);
    let rows: Vec<String> = op
        .all("palette-row-")
        .iter()
        .map(|row| op.text(row).join(" "))
        .collect();
    op.press("escape");
    rows
}

/// The shown Thread's right-click menu, by its rows' words; shut again.
fn thread_menu(op: &mut Operator) -> Vec<String> {
    op.right_click("view-head");
    let rows = op.menu();
    op.press("escape");
    rows
}

/// Refresh PR status, from the shown Thread's right-click menu.
fn refresh(op: &mut Operator) {
    op.right_click("view-head");
    op.choose("Refresh PR status");
}

/// The words of Overview's PR row, once a reading names a PR.
fn pr_row(op: &mut Operator) -> Option<String> {
    op.shows("panel-pr").then(|| op.text("panel-pr").join(" "))
}

/// Opening a Thread asks for its PR; the answer is its reading, and it is
/// gone once `gh` has nothing to say. A manual ask waits for nothing.
#[gpui::test]
fn a_thread_keeps_its_prs_reading(cx: &mut TestAppContext) {
    let (mut op, _fake, checkout) = on_branch("pr-label", says(pr48()), cx);
    assert_eq!(op.label_reads(), 1, "opened, asked once");
    op.until(|op| op.shows("panel-pr"));
    assert!(pr_row(&mut op).unwrap().contains("#48"));

    op.forge_says(&checkout, PrView::NoPr);
    refresh(&mut op);
    assert_eq!(op.label_reads(), 1, "a manual ask waits for nothing");
    op.until(|op| !op.shows("panel-pr"));
    assert_eq!(pr_row(&mut op), None, "no gh, no PR: no reading");
}

/// Showing a Thread asks for its PR, at most once per thirty seconds.
#[gpui::test]
fn focusing_a_thread_asks_at_most_every_thirty_seconds(cx: &mut TestAppContext) {
    let folder = plain_folder("pr-focus");
    let (mut core, fake) = cockpit_in("pr-focus", 2, &folder);
    core.fixture_forge(folder, says(pr48()));
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    assert_eq!(op.label_reads(), 2, "both opened, both asked");
    op.until(|op| op.shows("panel-pr"));
    op.press("cmd-2");
    op.until(|op| op.shows("panel-pr"));
    op.press("cmd-1");
    assert_eq!(op.label_reads(), 0, "both were asked just now");

    op.wait(crate::pr::AUTO_EVERY);
    op.press("cmd-2");
    assert_eq!(op.label_reads(), 1, "the one shown, asked again");
}

/// The Thread's right-click menu refreshes its PR and, once one is known,
/// opens it; the palette offers both for the shown Thread.
#[gpui::test]
fn the_menu_and_the_palette_offer_the_pr_actions(cx: &mut TestAppContext) {
    let (mut op, _fake, checkout) = on_branch("pr-actions", PrView::NoPr, cx);
    let refresh_row = "Refresh PR status".to_string();
    let open_row = "Open PR in browser".to_string();
    let menu = thread_menu(&mut op);
    assert!(menu.contains(&refresh_row), "{menu:?}");
    assert!(!menu.contains(&open_row), "no PR to open yet");
    let offered = palette(&mut op, "PR");
    assert!(offered.iter().any(|row| row.starts_with(&refresh_row)), "{offered:?}");
    assert!(!offered.iter().any(|row| row.starts_with(&open_row)));

    op.label_reads();
    op.forge_says(&checkout, says(pr48()));
    refresh(&mut op);
    assert_eq!(op.label_reads(), 1, "the menu's refresh asks");
    op.until(|op| op.shows("panel-pr"));
    assert!(thread_menu(&mut op).contains(&open_row));
    assert!(palette(&mut op, "PR").iter().any(|row| row.starts_with(&open_row)));
}

/// A push, a PR or background work handed back can move the workspace
/// behind the agent's own edits: its PR is read again at once, so Changes
/// follows (HD27). Any other command asks nothing.
#[gpui::test]
fn a_push_reads_the_pr_again(cx: &mut TestAppContext) {
    let (mut op, _fake, _checkout) = on_branch("pr-after-push", says(pr48()), cx);
    op.until(|op| op.shows("panel-pr"));
    op.label_reads();
    for (id, command) in [("ls", "ls -la"), ("push", "git push -u origin feature")] {
        op.hear(SessionEvent::ToolStarted {
            id: id.into(),
            name: "Bash".into(),
            input: serde_json::json!({"command": command}),
        });
        op.hear(SessionEvent::ToolCompleted {
            id: id.into(),
            output: String::new(),
            is_error: false,
            result: ferrite_core::ToolResult::Opaque,
        });
        let expected = usize::from(id == "push");
        assert_eq!(op.label_reads(), expected, "after {command}");
    }
}

/// The PR row in Overview and the `+` menu's Pull request open the
/// branch's PR as one tab, shown, however often they are pressed.
#[gpui::test]
fn the_pr_row_and_the_plus_menu_open_one_pr_surface(cx: &mut TestAppContext) {
    let (mut op, _fake, _checkout) = on_branch("pr-surface-open", says(pr48()), cx);
    let opens_once = |op: &mut Operator, open: &dyn Fn(&mut Operator)| {
        for time in ["first", "second"] {
            open(op);
            let tabs: Vec<String> = op
                .all("panel-tab-PullRequest-")
                .into_iter()
                .filter(|tab| !tab.ends_with("-close"))
                .collect();
            assert_eq!(tabs, ["panel-tab-PullRequest-48"], "{time}: one tab");
            assert!(op.shows("pr-header"), "{time}: shown");
        }
    };
    opens_once(&mut op, &|op| open_pr_tab(op));
    opens_once(&mut op, &|op| {
        op.click("panel-plus");
        op.choose("Pull request");
    });
    op.until(|op| op.shows("pr-title"));
    assert!(op.shows("pr-title"), "on Summary");
}

/// The views are a segmented group; the one chosen is the Surface's, kept
/// when another tab shows and the PR's comes back.
#[gpui::test]
fn the_pr_surface_keeps_its_view(cx: &mut TestAppContext) {
    let (mut op, _fake, _checkout) = on_pr_tab("pr-surface-views", pr48(), cx);
    for tab in ["Summary", "Guide", "Timeline", "Code"] {
        assert!(op.shows(&format!("pr-tab-{tab}")), "{tab}");
    }
    assert_eq!(op.height("pr-tab-Summary"), ferrite_ui::theme::CTL_SM);
    op.click("pr-tab-Timeline");
    assert!(op.shows("pr-timeline"), "the conversation");
    op.click("panel-tab-Overview");
    assert!(!op.shows("pr-timeline"));
    op.click("panel-tab-PullRequest-48");
    assert!(op.shows("pr-timeline"), "kept on the Surface");
    op.click("pr-tab-Guide");
    assert!(op.shows("pr-write-guide"), "no guide yet: the way to ask");
}

/// The nav's reading says the PR merged (the agent ran `gh pr merge`): the
/// open Surface follows, its pill in Merge's place, before its own read
/// is back.
#[gpui::test]
fn an_open_pr_surface_follows_a_merge(cx: &mut TestAppContext) {
    let (mut op, _fake, checkout) = on_pr_tab("pr-follows", pr48(), cx);
    assert!(op.shows("pr-primary"), "open: Merge");
    op.hold_reads(&checkout);
    op.forge_says(&checkout, says(pr48_as(PrState::Merged)));
    op.hear(SessionEvent::ToolStarted {
        id: "merge".into(),
        name: "Bash".into(),
        input: serde_json::json!({"command": "gh pr merge 48"}),
    });
    op.hear(SessionEvent::ToolCompleted {
        id: "merge".into(),
        output: String::new(),
        is_error: false,
        result: ferrite_core::ToolResult::Opaque,
    });
    op.until(|op| op.shows("pr-pill"));
    assert!(!op.waiting_reads().is_empty(), "the tab's own read is still out");
    assert!(op.shows("pr-pill"), "merged: the pill");
    assert!(!op.shows("pr-primary"), "no Merge to press again");
    op.click("pr-more");
    let rows = op.menu();
    assert!(!rows.contains(&"Merge now".to_string()), "{rows:?}");
}

/// Merge arms on its first press; leaving its Surface (another tab, the
/// Panel hidden) disarms it, so one press later does not merge.
#[gpui::test]
fn an_armed_merge_does_not_outlive_its_surface(cx: &mut TestAppContext) {
    let (mut op, _fake, _checkout) = on_pr_tab("pr-armed", pr48(), cx);
    let before = op.sent().len();

    op.click("pr-primary");
    op.click("panel-tab-Overview");
    op.click("panel-tab-PullRequest-48");
    op.click("pr-primary");
    assert_eq!(op.sent().len(), before, "another tab disarmed it");

    op.press("cmd-alt-b");
    op.press("cmd-alt-b");
    op.click("panel-tab-PullRequest-48");
    op.click("pr-primary");
    assert_eq!(op.sent().len(), before, "hiding the Panel disarmed it");
}

/// A restored PR tab keeps its identity when the checkout has another PR.
/// Checkout actions never act on that other number.
#[gpui::test]
fn a_restored_tab_for_another_pr_keeps_its_identity(cx: &mut TestAppContext) {
    let saved = scratch("pr-restored-saved");
    let (mut core, fake, checkout) = bound_cockpit("pr-restored", Provider::Claude);
    core.fixture_forge(checkout, says(ferrite_reviewr::forge::PrSnapshot { number: 47, ..pr48() }));
    let mut op = Operator::open_saved(cx, core, &fake, &saved);
    op.resize(1900., 900.);
    open_pr_tab(&mut op);
    assert!(op.shows("panel-tab-PullRequest-47"));

    let (mut core, fake, checkout) = bound_cockpit("pr-restored-again", Provider::Claude);
    core.fixture_forge(checkout, says(pr48()));
    op.restart(core, &fake);
    op.until(|op| op.shows("panel-tab-PullRequest-47"));
    op.click("panel-tab-PullRequest-47");
    assert!(
        !op.shows("pr-primary"),
        "a different PR cannot merge the checkout branch"
    );
    assert!(
        !op.sent().iter().any(|sent| sent.contains("gh pr merge")),
        "nothing merged"
    );
}

/// A PR tab left on Code comes back after a restart reading its published
/// diff, with no pointer near the Code segment.
#[gpui::test]
fn a_thread_pr_restored_on_code_reads_its_diff(cx: &mut TestAppContext) {
    let saved = scratch("pr-restored-code-saved");
    let (mut core, fake, checkout) = bound_cockpit("pr-restored-code", Provider::Claude);
    core.fixture_forge(checkout, says(pr48()));
    let mut op = Operator::open_saved(cx, core, &fake, &saved);
    op.resize(1900., 900.);
    open_pr_tab(&mut op);
    op.click("pr-tab-Code");

    let (mut core, fake, checkout) = bound_cockpit("pr-restored-code-again", Provider::Claude);
    core.fixture_forge(checkout.clone(), says(pr48()));
    core.fixture_forge_diff(checkout, 48, published_diff());
    op.restart(core, &fake);
    op.until(|op| op.shows("changes-reviewed-0"));
    assert!(op.text("changes-file-0").join(" ").contains("published.rs"));
}

fn published_diff() -> Vec<ferrite_reviewr::ferrite::FileSides> {
    ferrite_core::protocol::sides_of_unified("diff --git a/published.rs b/published.rs\n--- a/published.rs\n+++ b/published.rs\n@@ -1 +1 @@\n-old\n+published\n")
}

/// Published Code keeps its own content and leaves local Changes as it was.
#[gpui::test]
fn a_prs_code_view_reads_the_published_diff(cx: &mut TestAppContext) {
    let (mut core, fake, checkout) = bound_cockpit("pr-code", Provider::Claude);
    core.fixture_forge(checkout.clone(), says(pr48()));
    core.fixture_forge_diff(checkout, 48, published_diff());
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.click("panel-plus");
    op.choose("Changes");
    open_pr_tab(&mut op);
    op.click("pr-tab-Code");
    assert!(!op.shows("changes-scope"), "no scope to pick in Code");
    op.until(|op| op.shows("changes-reviewed-0"));
    assert!(
        !op.shows("changes-stage-0"),
        "published files cannot stage local files"
    );
    assert!(
        !op.shows("changes-open-0"),
        "published files cannot open an unrelated local file"
    );
    op.click("panel-tab-Changes");
    assert!(
        op.text("changes-scope").join(" ").contains("Uncommitted changes"),
        "the Changes Surface keeps its scope"
    );
}

/// The PR's More is a stop on the row: ⏎ opens its menu and esc hands the
/// keyboard back to it.
#[gpui::test]
fn enter_on_the_prs_more_opens_its_menu(cx: &mut TestAppContext) {
    let (mut op, _fake, _checkout) = on_pr_tab("pr-more-keys", pr48(), cx);
    op.press("f6");
    op.press("home");
    for _ in 0..12 {
        if op.focused().as_deref() == Some("pr-more") {
            break;
        }
        op.press("right");
    }
    assert_eq!(op.focused().as_deref(), Some("pr-more"));
    op.activate("enter");
    assert!(op.menu().contains(&"Merge now".to_string()), "⏎ opens the PR's menu: {:?}", op.menu());
    op.press("escape");
    assert!(!op.shows("context-menu"));
    assert_eq!(op.focused().as_deref(), Some("pr-more"), "esc gives the keyboard back");
}

/// What a test cannot yet read off the window.
mod inside {
    use super::*;

    /// The PR's header and views are stops in the Panel's row of controls:
    /// the keyboard reaches each, a segment is chosen by ⏎ and says so, and
    /// the PR's menu hands the keyboard back to the number it opened from.
    /// Inside: a segment's chosen state is read from the stop's own
    /// `Semantics`, which nothing drawn carries without assistive
    /// technology.
    #[gpui::test]
    fn the_pr_surface_is_worked_from_the_keyboard(cx: &mut TestAppContext) {
        use super::super::panel_focus::{activate, focused_control, press};
        use crate::cockpit::panel::{PanelControl, Semantics};
        use ferrite_prs::PrTab;
        let (core, _fake, checkout) = bound_cockpit("pr-keys", Provider::Claude);
        let mut core = core;
        core.fixture_forge(checkout, says(pr48()));
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        cx.simulate_resize(gpui::size(px(1900.), px(900.)));
        tick(cx);
        let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
        until(cx, |cx| cx.debug_bounds("panel-pr").is_some());
        view.update(cx, |view, cx| view.open_pr_surface(thread, cx));
        until(cx, |cx| cx.debug_bounds("pr-title").is_some());

        press("f6", cx);
        press("home", cx);
        let mut seen = Vec::new();
        for _ in 0..12 {
            press("right", cx);
            seen.extend(focused_control(&view, cx));
        }
        for want in [
            PanelControl::PrNumber,
            PanelControl::PrPrimary,
            PanelControl::PrMore,
            PanelControl::PrView(PrTab::Summary),
            PanelControl::PrView(PrTab::Code),
        ] {
            assert!(seen.contains(&want), "the keyboard reaches {want:?}");
        }

        press("home", cx);
        while focused_control(&view, cx) != Some(PanelControl::PrView(PrTab::Timeline)) {
            let before = focused_control(&view, cx);
            press("right", cx);
            assert_ne!(
                focused_control(&view, cx),
                before,
                "the Timeline segment is on the row"
            );
        }
        activate("enter", cx);
        assert!(
            cx.debug_bounds("pr-timeline").is_some(),
            "⏎ chooses the view"
        );
        assert_eq!(
            focused_control(&view, cx),
            Some(PanelControl::PrView(PrTab::Timeline)),
            "and the keyboard stays on its segment"
        );
        let drawn = view.read_with(cx, |view, _| view.panel.focus.drawn());
        let chosen = drawn
            .iter()
            .find(|(control, _)| *control == PanelControl::PrView(PrTab::Timeline));
        assert_eq!(
            chosen.map(|(_, semantics)| semantics),
            Some(&Semantics::tab("Timeline", true))
        );

        for _ in 0..12 {
            if focused_control(&view, cx) == Some(PanelControl::PrNumber) {
                break;
            }
            press("left", cx);
        }
        assert_eq!(
            focused_control(&view, cx),
            Some(PanelControl::PrNumber),
            "←  reaches the number"
        );
        press("shift-f10", cx);
        assert!(
            view.read_with(cx, |view, _| view.context_menu().is_some()),
            "⇧F10 opens the number's menu"
        );
        press("escape", cx);
        assert!(view.read_with(cx, |view, _| view.context_menu().is_none()));
        assert_eq!(
            focused_control(&view, cx),
            Some(PanelControl::PrNumber),
            "esc gives the keyboard back"
        );
    }
}

// The fixture seam: it writes the window's PR state in place of a
// read. Kept only for the files not yet on the forge (`forge`).

fn land(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    reading: Option<ferrite_core::pull_request::PullRequest>,
    cx: &mut gpui::VisualTestContext,
) {
    view.update(cx, |view, cx| view.pr_landed(thread, reading, cx));
}

/// The branch's PR whole, as its Surface reads it.
pub(super) fn snapshot(
    state: ferrite_core::protocol::WirePrState,
) -> ferrite_core::protocol::WirePr {
    use ferrite_core::protocol::*;
    WirePr {
        number: 48,
        title: "Nav rows keep their height".into(),
        url: "https://github.com/o/r/pull/48".into(),
        body: "Live rows reserve their status line.".into(),
        author: None,
        author_avatar_url: None,
        updated_at: None,
        changed_files: None,
        additions: None,
        deletions: None,
        state,
        draft: false,
        head: "fix/nav".into(),
        base: "main".into(),
        merge: WireMerge::Clean,
        sync: WireSync::InSync,
        checks: vec![WireCheck {
            name: "fmt".into(),
            status: WireCheckStatus::Failure,
            url: Some("https://ci.example/run/9".into()),
        }],
        comments: vec![WirePrComment {
            id: None,
            author_is_bot: false,
            place: None,
            kind: WirePrCommentKind::Comment,
            author: "ada".into(),
            anchor: "comment".into(),
            verdict: None,
            body: "Looks right.".into(),
            snippet: None,
            created_at: "2026-11-10".into(),
            resolved: false,
            outdated: false,
            replies: Vec::new(),
        }],
        truncated: false,
        checks_truncated: false,
        comments_truncated: false,
    }
}

/// A window on a checkout whose branch has PR #48, read whole as `state`.
pub(super) fn with_pr<'a>(
    name: &str,
    state: ferrite_core::protocol::WirePrState,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    ThreadKey,
    Fake,
    &'a mut gpui::VisualTestContext,
) {
    let (core, fake, _checkout) = bound_cockpit(name, Provider::Claude);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    land(&view, thread, Some(pr_with_checks()), cx);
    view.update(cx, |view, cx| {
        view.fixture_pr_snapshot(thread, snapshot(state), cx)
    });
    tick(cx);
    (view, thread, fake, cx)
}


//! The PRs destination: it opens from the footer whatever the board holds,
//! lists a Project's pull requests, reads one whole by number, and comes
//! back to its list as it was left. The forge behind the test's Server
//! lists and reads them.
use super::forge::{pr48, says};
use super::operator::Operator;
use super::*;
use ferrite_core::protocol::{
    ReviewPullRequest, ReviewPullRequests, WireCheck, WireCheckStatus, WirePr, WirePrComment,
    WirePrCommentKind, WirePrFilter, WirePrList, WirePrRow, WirePrState, WirePrUnread, WireReply,
    WireReviewState,
};

fn row(number: u64, title: &str, state: WirePrState) -> WirePrRow {
    WirePrRow {
        number,
        title: title.into(),
        url: format!("https://github.com/o/r/pull/{number}"),
        state,
        draft: false,
        author: "ada".into(),
        head: format!("feature/{number}"),
        base: "main".into(),
        updated_at: "2026-11-12".into(),
        checks: None,
    }
}

fn list_of(rows: Vec<WirePrRow>, more: bool) -> ReviewPullRequests {
    ReviewPullRequests {
        list: Ok(WirePrList { rows, more }),
        unread: None,
    }
}

fn comment(kind: WirePrCommentKind, author: &str, body: &str) -> WirePrComment {
    WirePrComment {
        id: None,
        author_is_bot: false,
        place: None,
        kind,
        author: author.into(),
        anchor: "comment".into(),
        verdict: None,
        body: body.into(),
        snippet: None,
        created_at: "2026-11-11".into(),
        resolved: false,
        outdated: false,
        replies: Vec::new(),
    }
}

/// PR #7 whole: a Markdown description, a failed check, a resolved inline
/// thread with a nested reply and its code context, a plain comment, and a
/// conversation the read capped.
fn full_pr() -> WirePr {
    WirePr {
        number: 7,
        title: "Keep rows tall".into(),
        url: "https://github.com/o/r/pull/7".into(),
        body: "## What\n\nRows **keep** their height.".into(),
        author: None,
        author_avatar_url: None,
        updated_at: None,
        changed_files: None,
        additions: None,
        deletions: None,
        state: WirePrState::Open,
        draft: false,
        head: "feature/7".into(),
        base: "main".into(),
        merge: ferrite_core::protocol::WireMerge::Clean,
        sync: ferrite_core::protocol::WireSync::Unknown,
        checks: vec![WireCheck {
            name: "fmt".into(),
            status: WireCheckStatus::Failure,
            url: Some("https://ci.example/run/9".into()),
        }],
        comments: vec![
            WirePrComment {
                kind: WirePrCommentKind::Finding,
                anchor: "src/nav.rs:10-12".into(),
                snippet: Some("@@ -10,2 +10,3 @@\n+let h = ROW_H;".into()),
                resolved: true,
                replies: vec![WireReply {
                    id: None,
                    author_is_bot: false,
                    author: "bob".into(),
                    body: "Fixed in the next push.".into(),
                    created_at: "2026-11-12".into(),
                }],
                ..comment(WirePrCommentKind::Finding, "ada", "Use `ROW_H` here.")
            },
            comment(WirePrCommentKind::Comment, "bob", "Looks right."),
            WirePrComment {
                verdict: Some(WireReviewState::Approved),
                anchor: "review".into(),
                ..comment(WirePrCommentKind::Review, "cy", "")
            },
            WirePrComment {
                verdict: Some(WireReviewState::ChangesRequested),
                anchor: "review".into(),
                ..comment(WirePrCommentKind::Review, "di", "Please split this.")
            },
        ],
        truncated: false,
        checks_truncated: false,
        comments_truncated: true,
    }
}

struct World {
    /// The registered Project's title, as its crumb names it.
    title: String,
    /// Its repository's root, where its forge answers.
    path: std::path::PathBuf,
}

/// The Project in `repo` registered on `core`, whose repository lists
/// `rows` (every filter) and reads PR #7 by number; Code reads `diffs`.
fn forge_of(
    core: &mut Cockpit,
    repo: &std::path::Path,
    rows: Vec<WirePrRow>,
    more: bool,
    diffs: &[(u64, &str)],
) -> World {
    let project = core.register_project(core.first_machine(), repo).now().unwrap();
    let path = core.registry(core.first_machine()).project(project.project()).unwrap().root.clone();
    let title = core.project(project).unwrap().title.clone();
    let roots: Vec<_> = core
        .registry(core.first_machine())
        .projects()
        .iter()
        .map(|project| project.root.clone())
        .collect();
    for root in roots {
        for filter in [WirePrFilter::Open, WirePrFilter::Closed, WirePrFilter::All] {
            core.fixture_pr_list(root.clone(), filter, list_of(rows.clone(), more));
        }
        core.fixture_forge_numbered(root, 7, read_of(full_pr()));
    }
    for (number, diff) in diffs {
        core.fixture_forge_diff(path.clone(), *number, ferrite_core::protocol::sides_of_unified(diff));
    }
    World { title, path }
}

fn read_of(pr: WirePr) -> ReviewPullRequest {
    ReviewPullRequest {
        noun: "PR".into(),
        pr: Ok(pr),
        unread: None,
    }
}

/// A launch at 1900 × 900 with `panes` Threads and a registered Project
/// whose repository lists `rows`, PR #7 readable by number.
fn world(
    name: &str,
    panes: usize,
    rows: Vec<WirePrRow>,
    more: bool,
    diffs: &[(u64, &str)],
    cx: &mut TestAppContext,
) -> (Operator, World) {
    let (mut core, fake) = cockpit(name, panes);
    let repo = repo_in(&scratch(&format!("{name}-repo")));
    let world = forge_of(&mut core, &repo, rows, more, diffs);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    (op, world)
}

const REMOTE_DIFF: &str = "diff --git a/remote.rs b/remote.rs\n--- a/remote.rs\n+++ b/remote.rs\n@@ -1 +1 @@\n-old\n+remote\n";

fn two_rows() -> Vec<WirePrRow> {
    vec![
        row(7, "Keep rows tall", WirePrState::Open),
        row(3, "Older change", WirePrState::Merged),
    ]
}

/// The PRs list, opened from the nav's footer, its row #`number` read.
fn open_list(op: &mut Operator, number: u64) {
    op.click("nav-pull-requests");
    let row = format!("prs-row-{number}");
    op.until(|op| op.shows(&row));
}

/// PR #7 opened from the list, its body read.
fn open_7(op: &mut Operator) {
    open_list(op, 7);
    op.click("prs-row-7");
    op.until(|op| op.shows("pr-body"));
}

/// With nothing open, the footer still reaches the PRs of the Project.
#[gpui::test]
fn the_footer_opens_the_prs_from_an_empty_board(cx: &mut TestAppContext) {
    let (mut op, world) = world("prs-empty-board", 0, two_rows(), false, &[], cx);
    op.press("cmd-w");
    assert!(op.shows("empty-board"));
    op.click("nav-pull-requests");
    assert!(!op.shows("empty-board"));
    assert!(op.shows("prs-board"));
    op.until(|op| op.shows("prs-row-7"));
    assert!(op.shows("prs-row-3"), "its rows");
    let head = op.text("view-head").join(" ");
    assert!(head.contains(&world.title), "on the Project: {head}");
}

/// A focused Thread whose branch has no PR no longer leaves the button
/// dead: it opens the list, on the Thread's Project.
#[gpui::test]
fn the_footer_opens_the_prs_from_a_thread_without_one(cx: &mut TestAppContext) {
    let (mut op, world) = world("prs-no-pr-thread", 1, two_rows(), false, &[], cx);
    assert!(!op.shows("prs-board"));
    op.click("nav-pull-requests");
    assert!(op.shows("prs-board"), "opened without a PR on the branch");
    op.until(|op| op.shows("prs-row-3"));
    let head = op.text("view-head").join(" ");
    assert!(!head.contains(&world.title), "the Thread's Project, not the other: {head}");
}

#[gpui::test]
fn a_project_pr_reads_published_code_without_a_thread(cx: &mut TestAppContext) {
    let diffs = [(7, REMOTE_DIFF), (3, "")];
    let (mut op, _world) = world("prs-published-code", 0, two_rows(), false, &diffs, cx);
    open_7(&mut op);
    op.click("pr-tab-Code");
    op.until(|op| op.shows("changes-reviewed-0"));
    assert!(op.text("changes-file-0").join(" ").contains("remote.rs"));
    assert!(!op.shows("changes-stage-0"));
    assert!(!op.shows("changes-open-0"));
    op.click("pr-tab-Timeline");
    assert!(op.shows("pr-snippet-0"));
    assert!(op.shows("pr-reply-0-0"));
}

/// A PR opened with Code already chosen reads its diff with no hover on
/// the Code segment, and the PR left keeps its own.
#[gpui::test]
fn a_project_pr_opened_on_code_reads_its_diff(cx: &mut TestAppContext) {
    let diffs = [(7, REMOTE_DIFF), (3, "")];
    let (mut core, fake) = cockpit("prs-code-reads", 0);
    let repo = repo_in(&scratch("prs-code-reads-repo"));
    let world = forge_of(&mut core, &repo, two_rows(), false, &diffs);
    let older = WirePr { number: 3, title: "Older change".into(), state: WirePrState::Merged, ..full_pr() };
    core.fixture_forge_numbered(world.path, 3, read_of(older));
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    open_7(&mut op);
    op.click("pr-tab-Code");
    op.until(|op| op.shows("changes-reviewed-0"));
    op.click("view-head-prs");
    op.click("prs-row-3");
    op.until(|op| op.shows("changes") && op.text("changes").join(" ").contains("No changes"));
    op.click("view-head-prs");
    op.click("prs-row-7");
    assert!(op.shows("changes-reviewed-0"), "the PR left keeps what it read");
}

/// Opening the view reads the list again: a PR opened since shows, and a
/// read that fails leaves the rows it had, with Retry.
#[gpui::test]
fn the_list_reads_again_each_time_the_view_opens(cx: &mut TestAppContext) {
    let (mut op, world) = world("prs-list-refresh", 0, two_rows(), false, &[], cx);
    open_list(&mut op, 7);
    op.press("escape");
    assert!(!op.shows("prs-board"), "esc closes the view");

    let mut rows = two_rows();
    rows.push(row(9, "Opened since", WirePrState::Open));
    op.forge_lists(&world.path, WirePrFilter::Open, list_of(rows, false));
    open_list(&mut op, 9);

    op.press("escape");
    op.forge_lists(
        &world.path,
        WirePrFilter::Open,
        ReviewPullRequests {
            list: Err("Rate limit reached".into()),
            unread: Some(WirePrUnread::RateLimited),
        },
    );
    op.click("nav-pull-requests");
    op.until(|op| op.shows("prs-stale"));
    assert!(op.shows("prs-row-9"), "the last rows stay under the failure");
    assert!(op.shows("prs-retry"));
}

/// Opening a PR again reads it again over what it showed: the old content
/// stays with a mark while the read is out, then follows the forge.
#[gpui::test]
fn a_pr_opened_again_is_read_again_and_follows_the_forge(cx: &mut TestAppContext) {
    let (mut op, world) = world("prs-detail-refresh", 0, two_rows(), false, &[], cx);
    let state = |op: &mut Operator| op.text("prs-state").join(" ");
    open_7(&mut op);
    assert!(op.shows("prs-state"), "the head shows the PR lifecycle");
    assert_eq!(state(&mut op), "Open");
    op.click("view-head-prs");

    op.hold_reads(&world.path);
    op.click("prs-row-7");
    assert!(op.shows("pr-body"), "the last read stays");
    assert!(op.shows("pr-refreshing"), "while the new one is out");
    assert_eq!(state(&mut op), "Open", "the last state stays too");
    let mut merged = full_pr();
    merged.state = WirePrState::Merged;
    let reads = op.waiting_reads();
    assert_eq!(reads.len(), 1, "one read for the opening");
    for read in reads {
        read.answer(read_of(merged.clone()));
    }
    op.until(|op| !op.shows("pr-refreshing"));
    assert_eq!(state(&mut op), "Merged", "the new forge state lands");
    assert!(op.shows("pr-body"));
}

/// On a Thread whose branch has a PR the footer keeps opening that PR in
/// the Panel; the palette's command always opens the destination.
#[gpui::test]
fn the_footer_keeps_a_threads_own_pr_and_the_palette_opens_the_list(cx: &mut TestAppContext) {
    let folder = plain_folder("prs-own-pr");
    let (mut core, fake) = cockpit_in("prs-own-pr", 1, &folder);
    core.fixture_forge(folder, says(pr48()));
    let repo = repo_in(&scratch("prs-own-pr-repo"));
    forge_of(&mut core, &repo, two_rows(), false, &[]);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.until(|op| op.shows("panel-pr"));
    op.click("nav-pull-requests");
    assert!(!op.shows("prs-board"), "the Thread's PR, not the list");
    assert!(op.shows("panel-tab-PullRequest-48"));

    op.press("cmd-k");
    op.type_text("pull requests");
    op.press("enter");
    assert!(op.shows("prs-board"), "the palette always opens the list");
}

/// The palette offers each Project's pull requests: one chosen reads its
/// own list from its repository.
#[gpui::test]
fn the_palette_offers_each_projects_list_and_reads_the_one_chosen(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("prs-scope", 1);
    let repo = repo_in(&scratch("prs-scope-repo"));
    let world = forge_of(&mut core, &repo, two_rows(), false, &[]);
    core.fixture_pr_list(world.path.clone(), WirePrFilter::Open, list_of(vec![row(9, "Its own", WirePrState::Open)], false));
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    open_list(&mut op, 3);
    let wanted = format!("Pull requests: {}", world.title);
    op.press("cmd-k");
    op.type_text(&wanted);
    let rows: Vec<String> = op.all("palette-row-").iter().map(|row| op.text(row).join(" ")).collect();
    assert!(rows.first().is_some_and(|row| row.starts_with(&wanted)), "{wanted} first: {rows:?}");
    op.press("enter");
    op.until(|op| op.shows("prs-row-9"));
    assert!(!op.shows("prs-row-3"), "the chosen Project's list, not the last one's");
}


/// A PR opened again shows the view it was left on, under the view's head.
#[gpui::test]
fn a_pr_opened_again_keeps_the_view_it_was_left_on(cx: &mut TestAppContext) {
    let (mut op, _world) = world("prs-tab-kept", 0, two_rows(), false, &[], cx);
    open_list(&mut op, 7);
    assert!(op.shows("view-head-prs"), "the head names the destination");
    op.click("prs-row-7");
    op.until(|op| op.shows("pr-body"));
    op.click("pr-tab-Timeline");
    op.until(|op| op.shows("pr-snippet-0"));
    op.click("view-head-prs");
    op.click("prs-row-7");
    op.until(|op| op.shows("pr-snippet-0"));
}


/// Each filter reads its own list from the forge: Closed's is empty here,
/// so its rows are not Open's.
#[gpui::test]
fn a_filter_reads_its_own_list(cx: &mut TestAppContext) {
    let (mut core, fake) = cockpit("prs-filter-empty", 0);
    let repo = repo_in(&scratch("prs-filter-empty-repo"));
    let world = forge_of(&mut core, &repo, two_rows(), false, &[]);
    core.fixture_pr_list(world.path.clone(), WirePrFilter::Closed, list_of(Vec::new(), false));
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    open_list(&mut op, 7);
    op.click("prs-filter-Closed");
    op.until(|op| op.shows("prs-empty"));
    assert!(!op.shows("prs-row-7"));
    op.click("prs-filter-Open");
    op.until(|op| op.shows("prs-row-7"));
}

/// What a test cannot yet do as the operator. A PR link in the
/// transcript is opened by the view's call: no drawn id names a link's
/// place in the Pane's text.
mod inside {
    use super::*;
    use ferrite_core::project::ProjectId;

    fn shows(cx: &mut gpui::VisualTestContext, selector: &str) -> bool {
        debug_bounds(cx, selector.to_string()).is_some()
    }

    struct World {
        view: Entity<CockpitView>,
    }

    /// A window whose one Thread is in a registered Project's repository,
    /// whose origin is on GitHub and whose branch the forge says is PR #48:
    /// a link to one of its PRs is the Thread's own, and one to another
    /// repository's is not.
    fn world_in_repo<'a>(
        name: &str,
        rows: Vec<WirePrRow>,
        cx: &'a mut TestAppContext,
    ) -> (World, &'a mut gpui::VisualTestContext) {
        let repo = repo_in(&scratch(&format!("{name}-repo")));
        let origin = std::process::Command::new("git")
            .args(["remote", "add", "origin", "https://github.com/operator/repo.git"])
            .current_dir(&repo)
            .output()
            .expect("git");
        assert!(origin.status.success(), "git remote add: {origin:?}");
        let (mut core, _fake) = cockpit_in(name, 1, &repo);
        let world = forge_of(&mut core, &repo, rows, false, &[]);
        core.fixture_forge(world.path, says(pr48()));
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        cx.simulate_resize(gpui::size(px(1900.), px(900.)));
        tick(cx);
        until(cx, |cx| shows(cx, "panel-pr"));
        (World { view }, cx)
    }

    fn lands(cx: &mut gpui::VisualTestContext, selector: &str) {
        until(cx, |cx| shows(cx, selector));
    }

    #[gpui::test]
    fn a_transcript_pr_keeps_the_conversation_and_loads_the_requested_number(cx: &mut TestAppContext) {
        let (world, cx) = world_in_repo("pr-transcript-number", two_rows(), cx);
        let thread = world
            .view
            .read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
        world.view.update(cx, |view, cx| {
            let base =
                ferrite_pane::file_links::origin_base(&view.thread_path(thread, cx).unwrap()).unwrap();
            view.open_named_pr(thread, 7, format!("{base}/pull/7"), cx);
        });
        lands(cx, "pr-body");
        world.view.read_with(cx, |view, cx| {
            assert!(!view.destination_shown(), "the conversation stays visible");
            assert_eq!(
                view.active_surface(thread),
                Some(super::super::surfaces::SurfaceId::PullRequest(7))
            );
            assert_eq!(view.pr_snapshot(thread, cx).map(|pr| pr.number), Some(7));
        });
        assert!(
            !shows(cx, "pr-primary"),
            "another branch's PR has no checkout actions"
        );
        assert!(
            shows(cx, "pr-tab-Code"),
            "Code reads the requested PR independently of the checkout branch"
        );
    }

    #[gpui::test]
    fn a_bare_pr_reference_uses_the_contextual_panel(cx: &mut TestAppContext) {
        let (world, cx) = world_in_repo("pr-bare-number", two_rows(), cx);
        let thread = world
            .view
            .read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
        world.view.update(cx, |view, cx| {
            let base =
                ferrite_pane::file_links::origin_base(&view.thread_path(thread, cx).unwrap()).unwrap();
            view.open_named_pr(thread, 7, format!("{base}/issues/7"), cx);
        });
        lands(cx, "pr-body");
        world.view.read_with(cx, |view, cx| {
            assert!(!view.destination_shown());
            assert_eq!(view.pr_snapshot(thread, cx).map(|pr| pr.number), Some(7));
        });
    }

    #[gpui::test]
    fn a_foreign_pr_with_the_same_number_keeps_its_repository(cx: &mut TestAppContext) {
        let (world, cx) = world_in_repo("pr-foreign-number", two_rows(), cx);
        let thread = world
            .view
            .read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
        world.view.update(cx, |view, cx| {
            let number = 48;
            view.open_named_pr(
                thread,
                number,
                format!("https://github.com/other/repository/pull/{number}"),
                cx,
            );
        });
        tick(cx);
        assert!(shows(cx, "browser-preview"), "another repository's PR opens in the browser");
        world.view.read_with(cx, |view, _| {
            assert_ne!(
                view.active_surface(thread),
                Some(super::super::surfaces::SurfaceId::PullRequest(48)),
                "never as this Thread's own PR"
            );
        });
    }

    fn click(cx: &mut gpui::VisualTestContext, selector: &str) {
        let at = debug_bounds(cx, selector.to_string()).unwrap_or_else(|| panic!("{selector}"));
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        tick(cx);
    }

    struct Held {
        view: Entity<CockpitView>,
    }

    /// A window with `panes` Threads and a registered Project whose
    /// repository lists `rows`, PR #7 readable by number.
    fn window<'a>(
        name: &str,
        panes: usize,
        rows: Vec<WirePrRow>,
        more: bool,
        cx: &'a mut TestAppContext,
    ) -> (Held, &'a mut gpui::VisualTestContext) {
        let (mut core, _fake) = cockpit(name, panes);
        let repo = repo_in(&scratch(&format!("{name}-repo")));
        forge_of(&mut core, &repo, rows, more, &[]);
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        hold_nav_open(&view, cx);
        cx.simulate_resize(gpui::size(px(1900.), px(900.)));
        tick(cx);
        (Held { view }, cx)
    }

    /// The handle of the open PR's `tab` segment.
    fn view_stop(world: &Held, tab: ferrite_prs::PrTab, cx: &mut gpui::VisualTestContext) -> gpui::FocusHandle {
        use crate::cockpit::panel::PanelControl;
        world.view.read_with(cx, |view, _| {
            view.panel.focus.handle(&PanelControl::PrView(tab)).expect("a stop in the window's row")
        })
    }


    /// With no Project, the view says so and offers to add one.
    /// Inside: the Project the window registers at launch is removed by the view's call: only Settings' own window removes one, which the driver does not reach.
    #[gpui::test]
    fn with_no_project_the_view_offers_to_add_one(cx: &mut TestAppContext) {
        let (core, _fake) = cockpit("prs-no-project", 0);
        bind_production_keys(cx);
        let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
        hold_nav_open(&view, cx);
        cx.simulate_resize(gpui::size(px(1900.), px(900.)));
        tick(cx);
        view.update(cx, |view, cx| {
            let projects: Vec<ProjectId> =
                view.cockpit.read(cx).registry(view.cockpit.read(cx).first_machine()).projects().iter().map(|project| project.id).collect();
            for project in projects {
                view.cockpit.update(cx, |cockpit, _| {
                    let project = cockpit.registry(cockpit.first_machine()).project_key(project);
                    cockpit.remove_project(project).now().unwrap()
                });
            }
        });
        click(cx, "nav-pull-requests");
        assert!(shows(cx, "prs-no-project"));
        click(cx, "prs-add-project");
        lands(cx, "project-editor-card");
    }

    /// The open PR's views are one row for the arrows, as a Thread's PR tab's
    /// are: → reaches the next, ⏎ chooses it, ⇱ and ⇲ go to the ends.
    /// Inside: the keyboard is put on the views' row by its stop's handle: in the destination no key or click hands the row the keyboard.
    #[gpui::test]
    fn the_detail_views_are_walked_by_arrows(cx: &mut TestAppContext) {
        use super::panel_focus::{activate, press};
        use ferrite_prs::PrTab;
        let (world, cx) = window("prs-detail-arrows", 0, two_rows(), false, cx);
        click(cx, "nav-pull-requests");
        lands(cx, "prs-row-7");
        click(cx, "prs-row-7");
        lands(cx, "pr-body");
        let on = |tab, cx: &mut gpui::VisualTestContext| {
            let handle = view_stop(&world, tab, cx);
            cx.update(|window, _| handle.is_focused(window))
        };
        let summary = view_stop(&world, PrTab::Summary, cx);
        cx.update(|window, cx| window.focus(&summary, cx));
        tick(cx);
        assert!(on(PrTab::Summary, cx));
        press("right", cx);
        assert!(on(PrTab::Guide, cx), "→ reaches Guide");
        activate("enter", cx);
        let chosen = world.view.read_with(cx, |view, cx| view.prs.read(cx).open().map(|(_, tab)| tab));
        assert_eq!(chosen, Some(PrTab::Guide), "⏎ chooses it");
        assert!(on(PrTab::Guide, cx), "and the keyboard stays on it");
        press("end", cx);
        assert!(on(PrTab::Code, cx), "⇲ reaches the last view");
        press("home", cx);
        assert!(on(PrTab::Summary, cx), "⇱ the first");
    }
}

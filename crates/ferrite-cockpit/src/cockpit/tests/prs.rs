//! The PRs destination: it opens from the footer whatever the board holds,
//! lists a Project's pull requests, reads one whole by number, and comes
//! back to its list as it was left.
use super::*;
use ferrite_core::project::ProjectId;
use ferrite_core::protocol::{
    ReviewPullRequest, ReviewPullRequests, WireCheck, WireCheckStatus, WirePr, WirePrComment,
    WirePrCommentKind, WirePrFilter, WirePrList, WirePrRow, WirePrState, WirePrUnread, WireReply,
    WireReviewState,
};

fn shows(cx: &mut gpui::VisualTestContext, selector: &str) -> bool {
    debug_bounds(cx, selector.to_string()).is_some()
}

/// Wait for `selector` to be drawn: answers come from a reader's own
/// thread, so no fixed number of ticks is enough.
fn lands(cx: &mut gpui::VisualTestContext, selector: &str) {
    until(cx, |cx| shows(cx, selector));
}

fn click(cx: &mut gpui::VisualTestContext, selector: &str) {
    let at = debug_bounds(cx, selector.to_string()).unwrap_or_else(|| panic!("{selector}"));
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    tick(cx);
}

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
        thread: None,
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
        head_oid: None,
        viewer_is_author: false,
        head: "feature/7".into(),
        base: "main".into(),
        merge: ferrite_core::protocol::WireMerge::Clean,
        merging: Default::default(),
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
    view: Entity<CockpitView>,
    project: ProjectKey,
    path: std::path::PathBuf,
}

/// A window with `panes` Threads and a registered Project whose repository
/// lists `rows`, PR #7 readable by number.
fn world<'a>(
    name: &str,
    panes: usize,
    rows: Vec<WirePrRow>,
    more: bool,
    cx: &'a mut TestAppContext,
) -> (World, &'a mut gpui::VisualTestContext) {
    let (core, _fake) = cockpit(name, panes);
    let repo = repo_in(&scratch(&format!("{name}-repo")));
    world_of(core, repo, rows, more, cx)
}

/// `world`, its one Thread in the Project's repository, whose origin is on
/// GitHub: a link to one of its PRs is the Thread's own, and one to another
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
    let (core, _fake) = cockpit_in(name, 1, &repo);
    world_of(core, repo, rows, false, cx)
}

fn world_of<'a>(
    mut core: Cockpit,
    repo: std::path::PathBuf,
    rows: Vec<WirePrRow>,
    more: bool,
    cx: &'a mut TestAppContext,
) -> (World, &'a mut gpui::VisualTestContext) {
    let project = core.register_project(core.first_machine(), &repo).now().unwrap();
    let path = core.registry(core.first_machine()).project(project.project()).unwrap().root.clone();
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
        core.fixture_forge_numbered(
            root,
            7,
            ReviewPullRequest {
                noun: "PR".into(),
                pr: Ok(full_pr()),
                unread: None,
            },
        );
    }
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    (
        World {
            view,
            project,
            path,
        },
        cx,
    )
}

fn two_rows() -> Vec<WirePrRow> {
    vec![
        row(7, "Keep rows tall", WirePrState::Open),
        row(3, "Older change", WirePrState::Merged),
    ]
}

/// With nothing open, the footer still reaches the PRs of the Project.
#[gpui::test]
fn the_footer_opens_the_prs_from_an_empty_board(cx: &mut TestAppContext) {
    let (world, cx) = world("prs-empty-board", 0, two_rows(), false, cx);
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(shows(cx, "empty-board"));
    click(cx, "nav-pull-requests");
    assert!(!shows(cx, "empty-board"));
    assert!(shows(cx, "prs-board"));
    lands(cx, "prs-row-7");
    assert!(shows(cx, "prs-row-3"), "its rows");
    world.view.read_with(cx, |view, cx| {
        assert_eq!(view.prs.read(cx).project(), Some(world.project))
    });
}

/// Usage opened over the PRs gives them back on Escape, and then the PRs
/// give back the board.
#[gpui::test]
fn escape_on_usage_goes_back_to_the_prs_it_opened_over(cx: &mut TestAppContext) {
    let (_world, cx) = world("prs-under-usage", 0, two_rows(), false, cx);
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    click(cx, "nav-usage");
    assert!(shows(cx, "usage-page") && !shows(cx, "prs-board"));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(shows(cx, "prs-row-7") && !shows(cx, "usage-page"));
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!shows(cx, "prs-board"));
}

/// Tab on Usage reaches "Sign in again", and Enter there shows the account
/// in Settings.
#[gpui::test]
fn the_keyboard_reaches_sign_in_again(cx: &mut TestAppContext) {
    use ferrite_core::protocol::{ProviderState, ServerMessage, WireAccount, WireAccountState};
    let (world, cx) = world("usage-keys", 1, two_rows(), false, cx);
    let view = &world.view;
    let expired = ServerMessage::Providers {
        revision: 0,
        providers: vec![ProviderState {
            provider: Provider::Codex,
            live_sessions: 0,
            models: Vec::new(),
            limits: None,
            accounts: vec![WireAccountState {
                account: WireAccount::Cli,
                label: Default::default(),
                limits: Default::default(),
                reading: false,
                sign_in_expired: true,
            }],
        }],
    };
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.fixture_task_alert(expired)));
    click(cx, "nav-usage");
    lands(cx, "usage-codex-0-sign-in");
    let enter = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        tick(cx);
        view.read_with(cx, |view, cx| view.settings_open(cx))
    };
    assert!(!enter(cx));
    cx.simulate_keystrokes("tab");
    tick(cx);
    assert!(enter(cx), "Enter opens Settings");
}

/// A focused Thread whose branch has no PR no longer leaves the button
/// dead: it opens the list, on the Thread's Project.
#[gpui::test]
fn the_footer_opens_the_prs_from_a_thread_without_one(cx: &mut TestAppContext) {
    let (world, cx) = world("prs-no-pr-thread", 1, two_rows(), false, cx);
    assert!(!shows(cx, "prs-board"));
    click(cx, "nav-pull-requests");
    assert!(shows(cx, "prs-board"), "opened without a PR on the branch");
    lands(cx, "prs-row-3");
    world.view.read_with(cx, |view, cx| {
        assert_ne!(view.prs.read(cx).project(), Some(world.project))
    });
}

#[gpui::test]
fn a_project_pr_reads_published_code_without_a_thread(cx: &mut TestAppContext) {
    use ferrite_core::pull_request::PrTarget;
    use ferrite_tools::changes::Diff;
    let (world, cx) = world("prs-published-code", 0, two_rows(), false, cx);
    world.view.update(cx, |view, cx| {
        let files = ferrite_core::protocol::sides_of_unified("diff --git a/remote.rs b/remote.rs\n--- a/remote.rs\n+++ b/remote.rs\n@@ -1 +1 @@\n-old\n+remote\n");
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge_diff(world.path.clone(), 7, files));
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge_diff(world.path.clone(), 3, Vec::new()));
    });
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    click(cx, "prs-row-7");
    lands(cx, "pr-body");
    click(cx, "pr-tab-Code");
    let target = PrTarget::project(world.project, 7);
    until(cx, |cx| {
        world
            .view
            .read_with(cx, |view, cx| view.tools.changes.read(cx).files_read(Diff::PullRequest(target)))
            == Some(1)
    });
    let row = cx.debug_bounds("diff-file-0").expect("the file's row");
    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!shows(cx, "diff-stage-0"));
    assert!(!shows(cx, "diff-open-0"));
    assert!(shows(cx, "diff-reviewed-0"), "its review mark under the pointer");
    click(cx, "pr-tab-Timeline");
    assert!(shows(cx, "pr-snippet-0"));
    assert!(shows(cx, "pr-reply-0-0"));
}

/// A PR opened with Code already chosen reads its diff with no hover on
/// the Code segment, and the PR left keeps its own.
#[gpui::test]
fn a_project_pr_opened_on_code_reads_its_diff(cx: &mut TestAppContext) {
    use ferrite_core::pull_request::PrTarget;
    use ferrite_tools::changes::Diff;
    let (world, cx) = world("prs-code-reads", 0, two_rows(), false, cx);
    world.view.update(cx, |view, cx| {
        let files = ferrite_core::protocol::sides_of_unified("diff --git a/remote.rs b/remote.rs\n--- a/remote.rs\n+++ b/remote.rs\n@@ -1 +1 @@\n-old\n+remote\n");
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge_diff(world.path.clone(), 7, files));
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge_diff(world.path.clone(), 3, Vec::new()));
        let pr = ReviewPullRequest {
            noun: "PR".into(),
            pr: Ok(WirePr { number: 3, ..full_pr() }),
            unread: None,
        };
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge_numbered(world.path.clone(), 3, pr));
    });
    let read = |number: u64, cx: &mut gpui::VisualTestContext| {
        let diff = Diff::PullRequest(PrTarget::project(world.project, number));
        world.view.read_with(cx, |view, cx| view.tools.changes.read(cx).files_read(diff))
    };
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    click(cx, "prs-row-7");
    lands(cx, "pr-body");
    click(cx, "pr-tab-Code");
    until(cx, |cx| read(7, cx) == Some(1));
    click(cx, "view-head-prs");
    click(cx, "prs-row-3");
    until(cx, |cx| read(3, cx) == Some(0));
    assert_eq!(read(7, cx), Some(1), "the PR left keeps what it read");
}

fn set_list(world: &World, list: ReviewPullRequests, cx: &mut gpui::VisualTestContext) {
    world.view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.fixture_pr_list(world.path.clone(), WirePrFilter::Open, list))
    });
}

/// Opening the view reads the list again: a PR opened since shows, and a
/// read that fails leaves the rows it had, with Retry.
#[gpui::test]
fn the_list_reads_again_each_time_the_view_opens(cx: &mut TestAppContext) {
    let (world, cx) = world("prs-list-refresh", 0, two_rows(), false, cx);
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!shows(cx, "prs-board"), "esc closes the view");

    let mut rows = two_rows();
    rows.push(row(9, "Opened since", WirePrState::Open));
    set_list(&world, list_of(rows, false), cx);
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-9");

    cx.simulate_keystrokes("escape");
    tick(cx);
    set_list(
        &world,
        ReviewPullRequests {
            list: Err("Rate limit reached".into()),
            unread: Some(WirePrUnread::RateLimited),
        },
        cx,
    );
    click(cx, "nav-pull-requests");
    lands(cx, "prs-stale");
    assert!(
        shows(cx, "prs-row-9"),
        "the last rows stay under the failure"
    );
    assert!(shows(cx, "prs-retry"));
}

/// Opening a PR again reads it again over what it showed: the old content
/// stays with a mark while the read is out, then follows the forge.
#[gpui::test]
fn a_pr_opened_again_is_read_again_and_follows_the_forge(cx: &mut TestAppContext) {
    use ferrite_core::pull_request::PrTarget;

    let (world, cx) = world("prs-detail-refresh", 0, two_rows(), false, cx);
    let target = PrTarget::project(world.project, 7);
    let state = |cx: &mut gpui::VisualTestContext| {
        world.view.read_with(cx, |view, cx| {
            view.pull_request.read(cx).snapshot(target).map(|pr| pr.state)
        })
    };
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    click(cx, "prs-row-7");
    lands(cx, "pr-body");
    assert!(shows(cx, "prs-state"), "the head shows the PR lifecycle");
    assert_eq!(state(cx), Some(WirePrState::Open));
    click(cx, "view-head-prs");

    world.view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_hold_pr_reads(world.path.clone()))
    });
    click(cx, "prs-row-7");
    assert!(shows(cx, "pr-body"), "the last read stays");
    assert!(shows(cx, "pr-refreshing"), "while the new one is out");
    assert_eq!(
        state(cx),
        Some(WirePrState::Open),
        "the last state stays too"
    );
    let mut merged = full_pr();
    merged.state = WirePrState::Merged;
    let reads = world
        .view
        .update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.take_held_reads()));
    assert_eq!(reads.len(), 1, "one read for the opening");
    for read in reads {
        read.answer(ReviewPullRequest {
            noun: "PR".into(),
            pr: Ok(merged.clone()),
            unread: None,
        });
    }
    until(cx, |cx| !shows(cx, "pr-refreshing"));
    assert_eq!(
        state(cx),
        Some(WirePrState::Merged),
        "the new forge state lands"
    );
    assert!(shows(cx, "pr-body"));
    assert!(shows(cx, "prs-state"));
}

/// On a Thread whose branch has a PR the footer keeps opening that PR in
/// the Panel; the palette's command always opens the destination.
#[gpui::test]
fn the_footer_keeps_a_threads_own_pr_and_the_palette_opens_the_list(cx: &mut TestAppContext) {
    use crate::cockpit::surfaces::SurfaceId;
    let (world, cx) = world("prs-own-pr", 1, two_rows(), false, cx);
    let thread = world
        .view
        .read_with(cx, |view, _| view.panes[0].thread().unwrap());
    world.view.update(cx, |view, cx| {
        view.pr_landed(thread, Some(pr_with_checks()), cx)
    });
    world.view.update(cx, |view, cx| {
        view.fixture_pr_snapshot(thread, super::pr::snapshot(WirePrState::Open), cx)
    });
    tick(cx);
    click(cx, "nav-pull-requests");
    assert!(!shows(cx, "prs-board"), "the Thread's PR, not the list");
    let tabs = world.view.read_with(cx, |view, _| {
        view.panel.surfaces.get(thread).unwrap().tabs.clone()
    });
    assert!(tabs.contains(&SurfaceId::PullRequest(48)), "{tabs:?}");

    cx.simulate_keystrokes("cmd-k");
    tick(cx);
    cx.simulate_input("pull requests");
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(shows(cx, "prs-board"), "the palette always opens the list");
}

#[gpui::test]
fn a_transcript_pr_keeps_the_conversation_and_loads_the_requested_number(cx: &mut TestAppContext) {
    let (world, cx) = world_in_repo("pr-transcript-number", two_rows(), cx);
    let thread = world
        .view
        .read_with(cx, |view, cx| view.cockpit.read(cx).threads()[0]);
    world.view.update(cx, |view, cx| {
        view.pr_landed(thread, Some(pr_with_checks()), cx);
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
        view.pr_landed(thread, Some(pr_with_checks()), cx);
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
        let pr = pr_with_checks();
        let number = pr.number;
        view.pr_landed(thread, Some(pr), cx);
        view.open_named_pr(
            thread,
            number,
            format!("https://github.com/other/repository/pull/{number}"),
            cx,
        );
        assert_ne!(
            view.active_surface(thread),
            Some(super::super::surfaces::SurfaceId::PullRequest(number))
        );
    });
}

/// The palette offers each Project's pull requests: one chosen reads its
/// own list from its repository.
#[gpui::test]
fn the_palette_offers_each_projects_list_and_reads_the_one_chosen(cx: &mut TestAppContext) {
    let (world, cx) = world("prs-scope", 1, two_rows(), false, cx);
    world.view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.fixture_pr_list(world.path.clone(), WirePrFilter::Open, list_of(vec![row(9, "Its own", WirePrState::Open)], false)))
    });
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-3");
    let title = world.view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).project(world.project).unwrap().title.clone()
    });
    let wanted = format!("Pull requests: {title}");
    world.view.update_in(cx, |view, window, cx| {
        view.open_palette(crate::palette::PaletteScope::All, &wanted, window, cx)
    });
    tick(cx);
    world.view.update(cx, |view, cx| {
        let palette = view.floats.palette.clone().expect("the palette");
        palette.update(cx, |palette, cx| {
            let at = palette
                .survivors()
                .iter()
                .position(|row| row.name.as_ref() == wanted)
                .unwrap_or_else(|| panic!("{wanted} among the rows"));
            palette.set_cursor(at, cx);
        });
    });
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    lands(cx, "prs-row-9");
    assert!(!shows(cx, "prs-row-3"), "the chosen Project's list, not the last one's");
}

/// With no Project, the view says so and offers to add one.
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

/// A PR opened again shows the view it was left on, under the view's head.
#[gpui::test]
fn a_pr_opened_again_keeps_the_view_it_was_left_on(cx: &mut TestAppContext) {
    let (_world, cx) = world("prs-tab-kept", 0, two_rows(), false, cx);
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    assert!(shows(cx, "view-head-prs"), "the head names the destination");
    click(cx, "prs-row-7");
    lands(cx, "pr-body");
    click(cx, "pr-tab-Timeline");
    lands(cx, "pr-snippet-0");
    click(cx, "view-head-prs");
    click(cx, "prs-row-7");
    lands(cx, "pr-snippet-0");
}

/// The handle of the open PR's `tab` segment.
fn view_stop(world: &World, tab: ferrite_prs::PrTab, cx: &mut gpui::VisualTestContext) -> gpui::FocusHandle {
    use crate::cockpit::panel::PanelControl;
    world.view.read_with(cx, |view, _| {
        view.panel.focus.handle(&PanelControl::PrView(tab)).expect("a stop in the window's row")
    })
}

/// The open PR's views are one row for the arrows, as a Thread's PR tab's
/// are: → reaches the next, ⏎ chooses it, ⇱ and ⇲ go to the ends.
#[gpui::test]
fn the_detail_views_are_walked_by_arrows(cx: &mut TestAppContext) {
    use super::panel_focus::{activate, press};
    use ferrite_prs::PrTab;
    let (world, cx) = world("prs-detail-arrows", 0, two_rows(), false, cx);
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

/// Each filter reads its own list from the forge: Closed's is empty here,
/// so its rows are not Open's.
#[gpui::test]
fn a_filter_reads_its_own_list(cx: &mut TestAppContext) {
    let (world, cx) = world("prs-filter-empty", 0, two_rows(), false, cx);
    world.view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| {
            cockpit.fixture_pr_list(world.path.clone(), WirePrFilter::Closed, list_of(Vec::new(), false))
        })
    });
    click(cx, "nav-pull-requests");
    lands(cx, "prs-row-7");
    click(cx, "prs-filter-Closed");
    lands(cx, "prs-empty");
    assert!(!shows(cx, "prs-row-7"));
    click(cx, "prs-filter-Open");
    lands(cx, "prs-row-7");
}

/// The PR whose detail shows.
fn shown_pr(world: &World, cx: &mut gpui::VisualTestContext) -> Option<u64> {
    world.view.read_with(cx, |view, cx| view.prs.read(cx).detail_shown())
}

/// The row the keyboard is on is the one ⏎ opens, whether ⇥ or an arrow
/// reached it, and each goes on from where the other left it.
#[gpui::test]
fn enter_opens_the_row_the_keyboard_is_on(cx: &mut TestAppContext) {
    use super::panel_focus::activate;
    let (world, cx) = world("prs-enter-row", 1, two_rows(), false, cx);
    world.view.update(cx, |view, cx| view.open_prs(Some(world.project), cx));
    lands(cx, "prs-row-7");
    tick(cx);

    cx.simulate_keystrokes("tab");
    activate("enter", cx);
    assert_eq!(shown_pr(&world, cx), Some(7), "the first row, by ⇥");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(shows(cx, "prs-rows"), "back on the list");

    cx.simulate_keystrokes("tab");
    activate("enter", cx);
    assert_eq!(shown_pr(&world, cx), Some(3), "⇥ goes on from the row left, to the second");
    cx.simulate_keystrokes("escape");
    tick(cx);
    cx.simulate_keystrokes("shift-tab");
    activate("enter", cx);
    assert_eq!(shown_pr(&world, cx), Some(7), "and ⇧⇥ back to the first");
    cx.simulate_keystrokes("escape");
    tick(cx);
    cx.simulate_keystrokes("down");
    activate("enter", cx);
    assert_eq!(shown_pr(&world, cx), Some(3));
    cx.simulate_keystrokes("escape");
    tick(cx);

    cx.simulate_keystrokes("up");
    activate("enter", cx);
    assert_eq!(shown_pr(&world, cx), Some(7), "↑ from the row ⇥ reached");
    cx.simulate_keystrokes("escape");
    tick(cx);
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("shift-tab");
    activate("enter", cx);
    assert_eq!(shown_pr(&world, cx), Some(7), "⇧⇥ from the row ↓ reached");
}

/// ⇥ goes round what is over the Thread and ⇧⇥ goes round it the other
/// way, from its first control to its last too.
#[gpui::test]
fn shift_tab_goes_round_what_is_open_as_tab_does(cx: &mut TestAppContext) {
    let (world, cx) = world("prs-shift-tab-round", 1, two_rows(), false, cx);
    let step = |key: &str, cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes(key);
        tick(cx);
        cx.update(|window, cx| window.focused(cx)).expect("something has the keyboard")
    };
    for page in ["Settings", "the project card", "Pull requests"] {
        let open = |cx: &mut gpui::VisualTestContext| {
            match page {
                "Settings" => cx.simulate_keystrokes("cmd-,"),
                "the project card" => world.view.update(cx, |view, cx| view.open_project_creator(cx)),
                _ => world.view.update(cx, |view, cx| view.open_prs(Some(world.project), cx)),
            }
            tick(cx);
            if page == "Pull requests" {
                lands(cx, "prs-row-7");
                tick(cx);
            }
        };
        open(cx);
        let mut round = vec![step("tab", cx)];
        loop {
            let next = step("tab", cx);
            if next == round[0] {
                break;
            }
            assert!(!round.contains(&next) && round.len() < 99, "{page}: ⇥ comes round");
            round.push(next);
        }
        match page {
            // Its two rows, and Open, Closed and All.
            "Pull requests" => assert_eq!(round.len(), 5, "{page}"),
            "the project card" => {
                let name = world.view.read_with(cx, |view, cx| {
                    view.project_card(cx).unwrap().read(cx).name.read(cx).focus_handle(cx)
                });
                assert!(round.contains(&name), "{page}: its Name field");
            }
            _ => assert!(round.len() > 2, "{page}"),
        }
        let mut back: Vec<_> = round.iter().map(|_| step("shift-tab", cx)).collect();
        back.reverse();
        assert!(back == round, "{page}: ⇧⇥ from the first control goes to the last, and on");

        cx.simulate_keystrokes("escape");
        tick(cx);
        open(cx);
        let last = step("shift-tab", cx);
        step("tab", cx);
        assert!(step("shift-tab", cx) == last, "{page}: ⇧⇥ first reaches the last control");
        cx.simulate_keystrokes("escape");
        tick(cx);
        assert!(!world.view.read_with(cx, |view, cx| view.thread_covered(cx)), "{page} closed");
    }
}

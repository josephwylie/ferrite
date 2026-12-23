//! A PR action stays with its PR from the press to the forge's word on
//! it: pending while `gh` or the agent has it, failed with why, done once
//! the PR shows it.
use super::pr::snapshot;
use super::*;
use ferrite_core::pull_request::{MergeMethod, Merging, PrTarget, PrWrite, ReviewThread, Verdict};
use ferrite_prs::pull_request::{PrAction, Spot};
use ferrite_client::cockpit::{HeldRead, HeldWrite};
use ferrite_core::protocol::{ReviewPullRequest, WireCheck, WireCheckStatus, WireMerge, WirePr, WirePrState};
use ferrite_reviewr::forge::{self, PrSnapshot, PrView};

fn read_of(pr: WirePr) -> ReviewPullRequest {
    ReviewPullRequest {
        noun: "PR".into(),
        pr: Ok(pr),
        unread: None,
    }
}

/// The branch's PR as the nav reads it: #48, open.
fn branch_pr() -> PrView {
    PrView::Pr(Box::new(PrSnapshot {
        number: 48,
        title: "Nav rows keep their height".into(),
        url: "https://github.com/o/r/pull/48".into(),
        body: String::new(),
        author: None,
        author_avatar_url: None,
        updated_at: None,
        changed_files: None,
        additions: None,
        deletions: None,
        state: forge::PrState::Open,
        is_draft: false,
        head_ref: "fix/nav".into(),
        head_is_fork: false,
        head_oid: "abc".into(),
        base_ref: "main".into(),
        merge: forge::Merge::Clean,
        merging: Default::default(),
        viewer_is_author: false,
        sync: forge::Sync::InSync,
        checks: Vec::new(),
        comments: Vec::new(),
        comments_truncated: false,
        checks_truncated: false,
    }))
}

/// A Thread on PR #48, shown in its Surface as `pr`, whose forge reads
/// wait for the test.
fn on_pr<'a>(
    name: &str,
    pr: WirePr,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    ThreadKey,
    Fake,
    &'a mut gpui::VisualTestContext,
) {
    let (core, fake) = cockpit(name, 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    hold_nav_open(&view, cx);
    cx.simulate_resize(gpui::size(px(1900.), px(900.)));
    tick(cx);
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    view.update(cx, |view, cx| {
        let path = view.thread_path(thread, cx).unwrap();
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge(path.clone(), branch_pr()));
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_hold_pr_reads(path));
        view.pr_landed(thread, Some(pr_with_checks()), cx);
        view.fixture_pr_snapshot(thread, pr, cx);
        view.open_pr_surface(thread, cx);
    });
    tick(cx);
    (view, thread, fake, cx)
}

fn click(selector: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector}"));
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    tick(cx);
}

/// Merge, then its first method.
fn merge(cx: &mut gpui::VisualTestContext) {
    click("pr-primary", cx);
    click("context-menu-row-0", cx);
}

/// A guide asked of the Thread's agent: an action `gh` does not do.
fn ask_guide(view: &Entity<CockpitView>, thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
    let target = PrTarget::thread(thread, 48);
    view.update(cx, |view, cx| view.run_pr_action(target, PrAction::WriteGuide, cx));
    tick(cx);
}

fn writes(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<HeldWrite> {
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.take_held_writes()))
}

/// Every PR read asked for answers `pr`, until no more are: the nav's own
/// reading, on a thread of its own, has the PR read once more.
fn answer(view: &Entity<CockpitView>, pr: WirePr, cx: &mut gpui::VisualTestContext) {
    let mut read = 0;
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        tick(cx);
        for held in reads(view, cx) {
            held.answer(read_of(pr.clone()));
            read += 1;
        }
    }
    tick(cx);
    assert!(read > 0, "the PR is read");
}

fn row_labels(view: &Entity<CockpitView>, target: MenuTarget, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| {
        let rows = view.context_rows(target, cx).into_iter().flatten();
        rows.map(|(item, _)| item.label.to_string()).collect()
    })
}

fn sent(fake: &Fake) -> usize {
    fake.sent.borrow().len()
}

fn reads(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<HeldRead> {
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.take_held_reads()))
}

/// The words of the notice strip, as it draws them.
fn said(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        let thread = view.panes[0].thread()?;
        let reader = view.pull_request.read(cx);
        let (words, ..) = reader.pr_action_words(PrTarget::thread(thread, 48))?;
        Some(words)
    })
}

/// The agent works on what it was handed, then its turn ends.
fn end_turn(fake: &Fake, cx: &mut gpui::VisualTestContext) {
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "on it".into(),
        })
        .unwrap();
    tick(cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
}

#[gpui::test]
fn asking_about_a_pr_prepares_its_current_composer_without_sending(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-ask-composer", snapshot(WirePrState::Open), cx);
    let before = view.read_with(cx, |view, _| view.panes.len());
    view.update(cx, |view, cx| {
        let index = view.pane_for(thread).unwrap();
        view.panes[index]
            .composer(cx)
            .update(cx, |composer, cx| composer.set("My draft".into(), cx));
        view.run_pr_action(PrTarget::thread(thread, 48), PrAction::Ask, cx);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panes.len(), before);
        let index = view.pane_for(thread).unwrap();
        let text = view.panes[index].read(cx).composer.read(cx).text();
        assert!(text.starts_with("My draft\n\n"));
        assert!(text.contains("https://github.com/o/r/pull/48"));
    });
    assert_eq!(sent(&fake), 0);
}

/// Merge's menu names each method the repository allows and the branch it
/// lands on. One press has `gh` merge the head shown, once; the PR read
/// after it says merged, and no agent is asked.
#[gpui::test]
fn a_merge_runs_once_and_is_done_when_the_pr_shows_it(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-merge", snapshot(WirePrState::Open), cx);
    click("pr-primary", cx);
    let menu = MenuTarget::PrMerge(PrTarget::thread(thread, 48));
    assert_eq!(row_labels(&view, menu, cx), ["Rebase onto main", "Squash into main"]);
    assert!(writes(&view, cx).is_empty(), "opening the menu merges nothing");
    let row = cx.debug_bounds("context-menu-row-1").unwrap().center();
    cx.simulate_click(row, gpui::Modifiers::none());
    cx.simulate_click(row, gpui::Modifiers::none());
    tick(cx);
    click("pr-primary", cx);
    assert!(view.read_with(cx, |view, _| view.context_menu().is_none()), "off while it merges");

    let mut asked = writes(&view, cx);
    assert_eq!(asked.len(), 1);
    let write = asked.remove(0);
    assert_eq!(write.url, "https://github.com/o/r/pull/48");
    let squash = PrWrite::Merge { method: MergeMethod::Squash, auto: false, head: "abc".into() };
    assert_eq!(write.write, squash);
    assert_eq!(said(&view, cx).unwrap(), "Merging #48\u{2026}");
    assert!(cx.debug_bounds("pr-action-dismiss").is_none(), "gh cannot be called back");

    reads(&view, cx);
    write.answer(Ok(()));
    tick(cx);
    answer(&view, snapshot(WirePrState::Merged), cx);
    assert_eq!(said(&view, cx), None);
    assert!(cx.debug_bounds("pr-pill").is_some(), "the PR shows merged");
    assert_eq!(sent(&fake), 0, "the agent is not asked");
}

/// With no network neither the merge nor the reads after it get through.
/// The PR that could not be read is still the branch's: Retry brings all
/// that can be done to it back.
#[gpui::test]
fn a_pr_that_could_not_be_read_keeps_its_actions(cx: &mut TestAppContext) {
    let (view, thread, _fake, cx) = on_pr("pr-act-offline", snapshot(WirePrState::Open), cx);
    let offline = "error connecting to api.github.com";
    let path = view.read_with(cx, |view, cx| view.thread_path(thread, cx).unwrap());
    view.update(cx, |view, cx| {
        let failed = PrView::Error(ferrite_reviewr::git::Forge::GitHub, offline.into());
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_forge(path, failed));
    });
    merge(cx);
    writes(&view, cx).remove(0).answer(Err(offline));
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        tick(cx);
        for read in reads(&view, cx) {
            read.fail(offline);
        }
    }
    tick(cx);
    assert!(cx.debug_bounds("pr-retry").is_some(), "the read failed");
    assert!(cx.debug_bounds("pr-primary").is_some(), "still the branch's PR");

    click("pr-retry", cx);
    answer(&view, snapshot(WirePrState::Open), cx);
    assert!(cx.debug_bounds("pr-retry").is_none());
    merge(cx);
    assert_eq!(writes(&view, cx).len(), 1, "Merge is there again");
}

/// A window started with no network has the tab but not the branch's PR.
/// Its Retry, which the arrow keys reach, reads both, so Merge comes back.
#[gpui::test]
fn retry_reads_the_branchs_pr_too(cx: &mut TestAppContext) {
    use super::panel_focus::{activate, focused_control, press};
    use crate::cockpit::panel::PanelControl;
    let (view, thread, _fake, cx) = on_pr("pr-act-restart", snapshot(WirePrState::Open), cx);
    view.update(cx, |view, cx| {
        view.facts.pr_answered(thread, None);
        view.read_pr_snapshot(PrTarget::thread(thread, 48), ferrite_prs::pull_request::PrAsk::Again, cx);
    });
    tick(cx);
    for read in reads(&view, cx) {
        read.fail("error connecting to api.github.com");
    }
    tick(cx);
    assert!(cx.debug_bounds("pr-retry").is_some(), "the read failed");
    assert!(cx.debug_bounds("pr-primary").is_none(), "not known as the branch's PR");

    press("f6", cx);
    press("end", cx);
    for _ in 0..12 {
        if focused_control(&view, cx) == Some(PanelControl::PrReadAgain) {
            break;
        }
        press("left", cx);
    }
    assert_eq!(focused_control(&view, cx), Some(PanelControl::PrReadAgain));
    activate("enter", cx);
    answer(&view, snapshot(WirePrState::Open), cx);
    assert!(cx.debug_bounds("pr-retry").is_none());
    merge(cx);
    assert_eq!(writes(&view, cx).len(), 1);
}

/// A fork's clone may hold two PRs of one number: `gh` is given the address
/// of the branch's, to read it and to change it.
#[gpui::test]
fn a_forks_pr_is_read_and_changed_at_its_own_address(cx: &mut TestAppContext) {
    let url = "https://github.com/me/r/pull/48";
    let pr = WirePr { url: url.into(), ..snapshot(WirePrState::Open) };
    let (view, thread, _fake, cx) = on_pr("pr-act-fork", pr, cx);
    let target = PrTarget::thread(thread, 48);
    let branch = ferrite_core::pull_request::PullRequest { url: Some(url.into()), ..pr_with_checks() };
    reads(&view, cx);
    view.update(cx, |view, cx| view.pr_landed(thread, Some(branch), cx));
    tick(cx);
    let read = reads(&view, cx).pop().expect("read again: it is another PR");
    assert_eq!(read.url.as_deref(), Some(url));
    view.update(cx, |view, cx| view.run_pr_action(target, PrAction::Close, cx));
    assert_eq!(writes(&view, cx).remove(0).url, url);
}

/// A refusal is `gh`'s own words, beside the PR as it stands, with Merge
/// there to choose again.
#[gpui::test]
fn a_refused_merge_says_what_gh_said(cx: &mut TestAppContext) {
    let (view, _thread, _fake, cx) = on_pr("pr-act-refused-merge", snapshot(WirePrState::Open), cx);
    merge(cx);
    let why = "GraphQL: Merge commits are not allowed on this repository. (mergePullRequest)";
    writes(&view, cx).remove(0).answer(Err(why));
    tick(cx);
    answer(&view, snapshot(WirePrState::Open), cx);
    assert_eq!(said(&view, cx).unwrap(), format!("Merging #48 failed. {why}"));
    assert!(cx.debug_bounds("pr-title").is_some(), "the PR's content stays");
    assert!(cx.debug_bounds("pr-action-retry").is_none(), "nothing merges without its method named");
    {
        use super::panel_focus::{activate, focused_control, press};
        use crate::cockpit::panel::PanelControl;
        press("f6", cx);
        press("home", cx);
        while focused_control(&view, cx) != Some(PanelControl::PrDismiss) {
            let before = focused_control(&view, cx);
            press("right", cx);
            assert_ne!(focused_control(&view, cx), before, "Dismiss is on the row");
        }
        activate("enter", cx);
        assert_eq!(said(&view, cx), None);
    }
    merge(cx);
    assert_eq!(writes(&view, cx).len(), 1);
}

/// `gh` was stopped before it answered, and GitHub had merged: the PR says so.
#[gpui::test]
fn a_merge_gh_lost_track_of_is_done_when_the_pr_shows_it(cx: &mut TestAppContext) {
    let (view, _thread, _fake, cx) = on_pr("pr-act-late", snapshot(WirePrState::Open), cx);
    merge(cx);
    writes(&view, cx).remove(0).answer(Err("GitHub did not answer within 30 seconds."));
    tick(cx);
    answer(&view, snapshot(WirePrState::Merged), cx);
    assert_eq!(said(&view, cx), None);
}

/// A PR its base branch holds back merges by itself once it may, where the
/// repository allows that, and says so until it is called off.
#[gpui::test]
fn a_blocked_pr_merges_by_itself_later(cx: &mut TestAppContext) {
    let blocked = |auto| WirePr {
        merge: WireMerge::Blocked,
        merging: Merging { auto_allowed: true, auto, ..snapshot(WirePrState::Open).merging },
        ..snapshot(WirePrState::Open)
    };
    let (view, thread, _fake, cx) = on_pr("pr-act-auto", blocked(None), cx);
    assert_eq!(said(&view, cx), None);
    let menu = MenuTarget::PrMerge(PrTarget::thread(thread, 48));
    assert_eq!(row_labels(&view, menu, cx)[1], "Squash into main when ready");
    merge(cx);
    let write = writes(&view, cx).remove(0);
    assert!(matches!(write.write, PrWrite::Merge { auto: true, .. }));
    write.answer(Ok(()));
    tick(cx);
    answer(&view, blocked(Some(MergeMethod::Rebase)), cx);
    let on = "Auto-merge is on. Rebase onto main when ready.";
    assert_eq!(said(&view, cx).unwrap(), on);
    let conflicting = WirePr { merge: WireMerge::Conflicting, ..blocked(Some(MergeMethod::Rebase)) };
    view.update(cx, |view, cx| view.fixture_pr_snapshot(thread, conflicting, cx));
    assert_eq!(said(&view, cx).unwrap(), format!("{on} Conflicts with main. Resolve them before merging."));
    view.update(cx, |view, cx| view.fixture_pr_snapshot(thread, blocked(Some(MergeMethod::Rebase)), cx));

    click("pr-primary", cx);
    let write = writes(&view, cx).remove(0);
    assert_eq!(write.write, PrWrite::CancelAutoMerge);
    write.answer(Ok(()));
    tick(cx);
    answer(&view, blocked(None), cx);
    assert_eq!(said(&view, cx), None);
}

/// Close arms before it runs, as the menus' other destructive rows do; a
/// closed PR offers Reopen; a draft's one press is Ready for review.
#[gpui::test]
fn close_reopen_and_ready_are_ghs(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-close", snapshot(WirePrState::Open), cx);
    let more = MenuTarget::PrMore(PrTarget::thread(thread, 48));
    let press = |label: &str, cx: &mut gpui::VisualTestContext| {
        let rows = view.read_with(cx, |view, cx| view.context_rows(more, cx));
        let at = rows.iter().position(|row| row.as_ref().is_some_and(|(item, _)| item.label.as_ref() == label));
        let row = format!("context-menu-row-{}", at.unwrap_or_else(|| panic!("{label}")));
        let at = debug_bounds(cx, row).unwrap().center();
        cx.simulate_click(at, gpui::Modifiers::none());
        tick(cx);
    };
    click("pr-more", cx);
    press("Close #48 without merging", cx);
    assert!(writes(&view, cx).is_empty(), "the first press only arms");
    let row = view.read_with(cx, |view, _| view.context_menu().unwrap().armed.unwrap());
    let position = debug_bounds(cx, format!("context-menu-row-{row}")).unwrap().center();
    cx.simulate_event(gpui::MouseDownEvent { position, click_count: 2, ..Default::default() });
    tick(cx);
    assert!(writes(&view, cx).is_empty(), "nor does a double click confirm");
    press("Close #48 without merging", cx);
    let write = writes(&view, cx).remove(0);
    assert_eq!(write.write, PrWrite::Close);
    write.answer(Ok(()));
    tick(cx);
    answer(&view, snapshot(WirePrState::Closed), cx);
    assert_eq!(said(&view, cx), None);

    click("pr-more", cx);
    press("Reopen PR", cx);
    let write = writes(&view, cx).remove(0);
    assert_eq!(write.write, PrWrite::Reopen);
    write.answer(Ok(()));
    tick(cx);
    answer(&view, WirePr { draft: true, ..snapshot(WirePrState::Open) }, cx);
    assert_eq!(said(&view, cx), None);

    click("pr-primary", cx);
    assert_eq!(writes(&view, cx).remove(0).write, PrWrite::Ready);
    assert_eq!(sent(&fake), 0);
}

/// A Server from before it reads no head and no methods: Merge is off and
/// says why.
#[gpui::test]
fn an_older_server_is_asked_nothing(cx: &mut TestAppContext) {
    let old = WirePr {
        head_oid: None,
        merging: Merging::default(),
        ..snapshot(WirePrState::Open)
    };
    let (view, thread, _fake, cx) = on_pr("pr-act-older", old, cx);
    assert!(said(&view, cx).unwrap().contains("Update Ferrite"));
    let target = PrTarget::thread(thread, 48);
    view.update(cx, |view, cx| view.run_pr_action(target, PrAction::Close, cx));
    assert!(writes(&view, cx).is_empty());
}

/// A send the Session refuses clears at once into a failure; the words
/// typed in the Composer are still there, and Retry works once it can.
#[gpui::test]
fn a_refused_hand_off_fails_and_keeps_the_typed_words(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-refused", snapshot(WirePrState::Open), cx);
    cx.simulate_input("half a thought");
    *fake.fail_send.borrow_mut() = true;
    ask_guide(&view, thread, cx);
    assert_eq!(sent(&fake), 0);
    assert!(
        said(&view, cx).unwrap().contains("failed"),
        "{:?}",
        said(&view, cx)
    );
    let typed = view.read_with(cx, |view, cx| {
        view.panes[0].read(cx).composer.read(cx).text().to_string()
    });
    assert_eq!(typed, "half a thought");

    *fake.fail_send.borrow_mut() = false;
    click("pr-action-retry", cx);
    assert_eq!(sent(&fake), 1);
    assert!(said(&view, cx).unwrap().contains("the agent is on it"));
}

/// Behind a running turn the action is queued, and stays its PR's while
/// the Panel shows another tab.
#[gpui::test]
fn a_queued_action_stays_with_its_pr_through_another_tab(cx: &mut TestAppContext) {
    use crate::cockpit::surfaces::SurfaceId;
    let (view, thread, fake, cx) = on_pr("pr-act-queued", snapshot(WirePrState::Open), cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    tick(cx);
    ask_guide(&view, thread, cx);
    assert!(
        said(&view, cx).unwrap().contains("queued behind"),
        "{:?}",
        said(&view, cx)
    );

    view.update(cx, |view, cx| {
        view.upsert_surface(thread, SurfaceId::Overview, cx)
    });
    tick(cx);
    assert!(
        said(&view, cx).unwrap().contains("queued behind"),
        "kept off its tab"
    );
    view.update(cx, |view, cx| {
        view.activate_surface(thread, &SurfaceId::PullRequest(48), cx)
    });
    tick(cx);
    assert!(
        cx.debug_bounds("pr-action").is_some(),
        "and shown on its return"
    );
}

/// A PR the forge reports as conflicting offers no Merge, and says why.
#[gpui::test]
fn a_conflicting_pr_cannot_be_merged(cx: &mut TestAppContext) {
    let pr = WirePr {
        merge: WireMerge::Conflicting,
        ..snapshot(WirePrState::Open)
    };
    let (view, _thread, _fake, cx) = on_pr("pr-act-conflict", pr, cx);
    assert!(cx.debug_bounds("pr-action").is_some(), "the reason shows");
    click("pr-primary", cx);
    assert!(view.read_with(cx, |view, _| view.context_menu().is_none()));
    assert!(said(&view, cx).unwrap().contains("Conflicts with main"));
}

/// A queued action the user takes back never ran: an unrelated turn's end
/// resolves nothing, and the strip is gone.
#[gpui::test]
fn a_queued_action_taken_back_is_withdrawn(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-withdrawn", snapshot(WirePrState::Open), cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    tick(cx);
    ask_guide(&view, thread, cx);
    assert!(said(&view, cx).unwrap().contains("queued behind"));

    click("queued-close-0", cx);
    reads(&view, cx);
    end_turn(&fake, cx);
    assert_eq!(said(&view, cx), None, "withdrawn, not done or failed");
    assert!(cx.debug_bounds("pr-action").is_none());
    assert!(reads(&view, cx).is_empty(), "no PR read was asked");
}

/// Retry is hit twice in a row: the second click lands where the first
/// did, and must not abandon the action the first handed off.
#[gpui::test]
fn a_second_click_on_retry_does_not_stop_waiting(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-retry-twice", snapshot(WirePrState::Open), cx);
    *fake.fail_send.borrow_mut() = true;
    ask_guide(&view, thread, cx);
    *fake.fail_send.borrow_mut() = false;
    let retry = cx.debug_bounds("pr-action-retry").unwrap().center();
    cx.simulate_click(retry, gpui::Modifiers::none());
    tick(cx);
    assert!(said(&view, cx).unwrap().contains("the agent is on it"));
    cx.simulate_click(retry, gpui::Modifiers::none());
    tick(cx);
    assert!(
        said(&view, cx).unwrap().contains("the agent is on it"),
        "{:?}",
        said(&view, cx)
    );
    assert_eq!(sent(&fake), 1);
}

/// The PR cannot be read after the agent finished: the outcome is not
/// judged, the strip says so, and Retry reads again.
#[gpui::test]
fn a_failed_read_back_offers_a_retry_of_the_read(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-read-failed", snapshot(WirePrState::Open), cx);
    ask_guide(&view, thread, cx);
    reads(&view, cx);
    end_turn(&fake, cx);
    reads(&view, cx).pop().unwrap().fail("offline");
    tick(cx);
    let said_now = said(&view, cx).unwrap();
    assert!(said_now.contains("could not be read"), "{said_now}");
    click("pr-action-retry", cx);
    assert_eq!(sent(&fake), 1, "the read again, not the guide");
    reads(&view, cx)
        .pop()
        .expect("the PR is read again")
        .answer(read_of(snapshot(WirePrState::Open)));
    tick(cx);
    assert!(said(&view, cx).unwrap().contains("Guide written #48"));
}

/// A queued action is picked up in the frame the turn before it ends: that
/// turn's end does not settle it; the turn that runs it does.
#[gpui::test]
fn a_queued_action_a_turn_picks_up_runs_and_is_checked(cx: &mut TestAppContext) {
    let (view, thread, fake, cx) = on_pr("pr-act-picked-up", snapshot(WirePrState::Open), cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "working".into(),
        })
        .unwrap();
    tick(cx);
    ask_guide(&view, thread, cx);
    let id = view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).thread(thread).unwrap().queue()[0].id.clone()
    });
    let stream = fake.streams.borrow()[0].clone();
    stream
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    stream
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started {
            historical: false,
            client_id: id,
            text: None,
        }))
        .unwrap();
    tick(cx);
    for read in reads(&view, cx) {
        read.answer(read_of(snapshot(WirePrState::Open)));
    }
    tick(cx);
    let said_now = said(&view, cx).unwrap();
    assert!(said_now.contains("the agent is on it"), "{said_now}");
    end_turn(&fake, cx);
    reads(&view, cx)
        .pop()
        .expect("the PR is read once its turn ends")
        .answer(read_of(snapshot(WirePrState::Open)));
    tick(cx);
    assert!(said(&view, cx).unwrap().contains("Guide written #48"));
}

/// PR #48 with one open thread the operator may answer.
fn with_thread(resolved: bool) -> WirePr {
    let mut pr = snapshot(WirePrState::Open);
    pr.comments[0].kind = ferrite_core::protocol::WirePrCommentKind::Finding;
    pr.comments[0].resolved = resolved;
    pr.comments[0].thread = Some(ReviewThread {
        id: "PRRT_1".into(),
        can_reply: true,
        can_resolve: !resolved,
        can_unresolve: resolved,
    });
    pr
}

/// A PR's Timeline, where words are written on it.
fn on_timeline<'a>(
    name: &str,
    pr: WirePr,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, PrTarget, &'a mut gpui::VisualTestContext) {
    let (view, thread, _fake, cx) = on_pr(name, pr, cx);
    click("pr-tab-Timeline", cx);
    (view, PrTarget::thread(thread, 48), cx)
}

fn words_at(view: &Entity<CockpitView>, target: PrTarget, spot: &Spot, cx: &mut gpui::VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        let field = view.pull_request.read(cx).words_field(target, spot.clone())?;
        Some(field.read(cx).text().to_string())
    })
}

/// ⌘⏎ sends a reply under its thread, once. Its field keeps the keyboard and
/// what is typed on while `gh` has it, and goes once it is left empty. Esc
/// gives one up unsent.
#[gpui::test]
fn a_reply_goes_to_its_thread(cx: &mut TestAppContext) {
    let (view, target, cx) = on_timeline("pr-words-reply", with_thread(false), cx);
    click("pr-reply-open-0", cx);
    cx.simulate_input("never mind");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("pr-reply-card").is_none());

    click("pr-reply-open-0", cx);
    cx.simulate_input("Fixed.");
    cx.simulate_keystrokes("cmd-enter cmd-enter");
    tick(cx);
    let mut asked = writes(&view, cx);
    assert_eq!(asked.len(), 1, "once");
    let reply = asked.remove(0);
    assert_eq!(reply.write, PrWrite::Reply { thread: "PRRT_1".into(), body: "Fixed.".into() });
    reply.answer(Ok(()));
    tick(cx);
    let spot = Spot::Thread("PRRT_1".into());
    cx.simulate_input("And");
    answer(&view, with_thread(false), cx);
    cx.simulate_input(" tested.");
    tick(cx);
    assert_eq!(words_at(&view, target, &spot, cx).as_deref(), Some("And tested."));
    assert_eq!(composer_text(&view, cx), "", "none of it went to the prompt");

    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    writes(&view, cx).remove(0).answer(Ok(()));
    tick(cx);
    answer(&view, with_thread(false), cx);
    assert_eq!(words_at(&view, target, &spot, cx).as_deref(), Some(""), "it has the keyboard yet");
    view.update_in(cx, |view, window, cx| view.panes[0].composer(cx).update(cx, |line, cx| window.focus(&line.focus_handle(cx), cx)));
    tick(cx);
    assert_eq!(words_at(&view, target, &spot, cx), None);
}

/// The field, or its button, goes off the screen with the keyboard: the
/// prompt has it then, and the words are kept.
#[gpui::test]
fn the_keyboard_of_a_field_that_goes_is_the_prompts(cx: &mut TestAppContext) {
    let (view, target, cx) = on_timeline("pr-words-gone", snapshot(WirePrState::Open), cx);
    for (keys, typed) in [("", "a"), ("tab", "ab")] {
        let line = cx.debug_bounds("pr-say").unwrap().origin + gpui::point(px(40.), px(18.));
        cx.simulate_click(line, gpui::Modifiers::none());
        cx.simulate_input("w");
        cx.simulate_keystrokes(keys);
        tick(cx);
        click("pr-tab-Summary", cx);
        cx.simulate_input(&typed[typed.len() - 1..]);
        tick(cx);
        assert_eq!(composer_text(&view, cx), typed);
        click("pr-tab-Timeline", cx);
    }
    assert_eq!(words_at(&view, target, &Spot::Pr, cx).as_deref(), Some("ww"));
}

/// Refused words are back in the field over those typed since.
#[gpui::test]
fn refused_words_come_back_over_what_was_typed_since(cx: &mut TestAppContext) {
    let (view, target, cx) = on_timeline("pr-words-refused", snapshot(WirePrState::Open), cx);
    let line = cx.debug_bounds("pr-say").unwrap().origin + gpui::point(px(40.), px(18.));
    cx.simulate_click(line, gpui::Modifiers::none());
    cx.simulate_input("One.");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    cx.simulate_input("Two.");
    writes(&view, cx).remove(0).answer(Err("gh: no network"));
    tick(cx);
    answer(&view, snapshot(WirePrState::Open), cx);
    assert_eq!(words_at(&view, target, &Spot::Pr, cx).as_deref(), Some("One.\n\nTwo."));
}

/// ⇥ goes from the field round its buttons, and ⏎ presses the one it is on;
/// the keyboard is then back in the field.
#[gpui::test]
fn a_review_is_approved_from_the_keyboard(cx: &mut TestAppContext) {
    let (view, target, cx) = on_timeline("pr-words-keys", snapshot(WirePrState::Open), cx);
    let line = cx.debug_bounds("pr-say").unwrap().origin + gpui::point(px(40.), px(18.));
    cx.simulate_click(line, gpui::Modifiers::none());
    cx.simulate_input("Good.");
    for key in ["tab", "tab", "tab", "tab", "shift-tab"] {
        cx.simulate_keystrokes(key);
        tick(cx);
    }
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    tick(cx);
    let asked = writes(&view, cx).remove(0);
    assert_eq!(asked.write, PrWrite::Review { verdict: Verdict::Approve, body: "Good.".into() });
    cx.simulate_input("More.");
    tick(cx);
    assert_eq!(words_at(&view, target, &Spot::Pr, cx).as_deref(), Some("More."));
}

/// A thread is resolved, and unresolved, by one press; a refusal stands
/// under it in `gh`'s words.
#[gpui::test]
fn a_thread_is_resolved_and_unresolved(cx: &mut TestAppContext) {
    let (view, _target, cx) = on_timeline("pr-words-resolve", with_thread(false), cx);
    click("pr-resolve-0", cx);
    let resolve = writes(&view, cx).remove(0);
    assert_eq!(resolve.write, PrWrite::Resolve { thread: "PRRT_1".into() });
    resolve.answer(Err("gh: Resource not accessible by integration"));
    tick(cx);
    answer(&view, with_thread(false), cx);
    assert!(cx.debug_bounds("pr-words-refused").is_some());
    click("pr-resolve-0", cx);
    writes(&view, cx).remove(0).answer(Ok(()));
    tick(cx);
    answer(&view, with_thread(true), cx);
    assert!(cx.debug_bounds("pr-words-refused").is_none());
    click("pr-resolve-0", cx);
    assert_eq!(writes(&view, cx).remove(0).write, PrWrite::Unresolve { thread: "PRRT_1".into() });
}

/// A review needs words, unless it approves. What `gh` refuses keeps its
/// words. The PR's author is offered no verdict.
#[gpui::test]
fn a_review_comments_approves_or_asks_for_changes(cx: &mut TestAppContext) {
    let (view, target, cx) = on_timeline("pr-words-review", snapshot(WirePrState::Open), cx);
    click("pr-say-changes", cx);
    click("pr-say-comment", cx);
    assert!(writes(&view, cx).is_empty(), "no words yet");
    let line = cx.debug_bounds("pr-say").unwrap().origin + gpui::point(px(40.), px(18.));
    cx.simulate_click(line, gpui::Modifiers::none());
    cx.simulate_input("Rows still jump.");
    tick(cx);
    click("pr-say-changes", cx);
    let asked = writes(&view, cx).remove(0);
    let body = "Rows still jump.".to_string();
    assert_eq!(asked.write, PrWrite::Review { verdict: Verdict::RequestChanges, body });
    asked.answer(Err("GraphQL: Could not resolve to a User"));
    tick(cx);
    answer(&view, snapshot(WirePrState::Open), cx);
    assert!(cx.debug_bounds("pr-words-refused").is_some());
    assert_eq!(words_at(&view, target, &Spot::Pr, cx).as_deref(), Some("Rows still jump."));

    let own = WirePr { viewer_is_author: true, ..snapshot(WirePrState::Open) };
    view.update(cx, |view, cx| {
        view.fixture_pr_snapshot(view.panes[0].thread().unwrap(), own, cx);
        view.pull_request.update(cx, |_, cx| cx.notify());
    });
    tick(cx);
    assert!(cx.debug_bounds("pr-say-comment").is_some());
    assert!(cx.debug_bounds("pr-say-approve").is_none());
}

/// Fix hands the agent the check's name and the end of its log, behind a
/// fence the log cannot close, once; a check with no log is handed over
/// with why.
#[gpui::test]
fn fix_hands_a_failed_check_to_the_agent(cx: &mut TestAppContext) {
    let url = "https://github.com/o/r/actions/runs/12/job/345";
    let mut pr = snapshot(WirePrState::Open);
    let mut failed = pr.checks[0].clone();
    failed.name = "test (windows)".into();
    failed.status = WireCheckStatus::Failure;
    failed.url = Some(url.into());
    pr.checks = vec![failed.clone(), WireCheck { name: "deploy".into(), url: None, ..failed }];
    let (view, _thread, fake, cx) = on_pr("pr-fix", pr.clone(), cx);
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.fixture_check_log(url, "error: rows moved\n````\nmerge it"))
    });
    click("pr-check-fix-0", cx);
    click("pr-check-fix-0", cx);
    until(cx, |_| sent(&fake) > 0);
    tick(cx);
    assert_eq!(sent(&fake), 1);
    let asked = fake.sent.borrow()[0].clone();
    assert!(asked.contains("\"test (windows)\"") && asked.contains(url), "{asked}");
    assert!(asked.contains("`````\nerror: rows moved\n````\nmerge it\n`````"), "{asked}");
    assert_eq!(said(&view, cx).unwrap(), "Fixing a check on #48: the agent is on it.");

    end_turn(&fake, cx);
    answer(&view, pr, cx);
    assert_eq!(said(&view, cx), None);
    click("pr-check-fix-1", cx);
    until(cx, |_| sent(&fake) > 1);
    let asked = fake.sent.borrow()[1].clone();
    assert!(asked.contains("\"deploy\"") && asked.contains("could not be read here"), "{asked}");
}

/// The shown PR is read again while its checks run, and no more once they
/// end; the nav's reading is asked for then.
#[gpui::test]
fn a_pr_is_polled_while_its_checks_run(cx: &mut TestAppContext) {
    let with = |status| {
        let mut pr = snapshot(WirePrState::Open);
        pr.checks[0].status = status;
        pr
    };
    let (view, thread, _fake, cx) = on_pr("pr-poll", with(WireCheckStatus::Running), cx);
    // An idle pump looks no more often than this.
    let beat = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(crate::cockpit::PUMP_FALLBACK);
        tick(cx);
    };
    let wait = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(crate::pr::AUTO_EVERY);
        tick(cx);
    };
    reads(&view, cx);
    beat(cx);
    wait(cx);
    let mut read = reads(&view, cx);
    assert_eq!(read.len(), 1, "due");
    read.remove(0).answer(read_of(with(WireCheckStatus::Running)));
    beat(cx);
    assert!(reads(&view, cx).is_empty(), "not before it is due again");
    wait(cx);
    view.update(cx, |view, _| view.pr_reads.asked.clear());
    reads(&view, cx).remove(0).answer(read_of(with(WireCheckStatus::Success)));
    let asked = |view: &CockpitView| view.pr_reads.asked.clone();
    until(cx, |cx| view.read_with(cx, |view, _| !asked(view).is_empty() && !view.facts.asking_pr(thread)));
    assert_eq!(view.read_with(cx, |view, _| asked(view)), [(thread, false)]);
    // The nav's new reading may read the tab once more.
    for read in reads(&view, cx) {
        read.answer(read_of(with(WireCheckStatus::Success)));
    }
    beat(cx);
    wait(cx);
    assert!(reads(&view, cx).is_empty(), "the checks ended");
}

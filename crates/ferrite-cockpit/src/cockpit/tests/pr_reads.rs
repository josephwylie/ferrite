//! A PR tab shows its own PR's last good content, however the forge's
//! answers come: late, out of order, failed, or for a tab closed since.
//! The forge holds each tab's read until the test answers it.
use super::forge::{open_pr_tab, pr48, read, says};
use super::operator::Operator;
use super::*;
use ferrite_client::cockpit::HeldRead;
use ferrite_core::protocol::{ReviewPullRequest, WirePrUnread};
use ferrite_reviewr::forge::{CheckStatus, PrSnapshot};

fn pr_at(number: u64, repo: &str, title: &str) -> PrSnapshot {
    PrSnapshot {
        number,
        title: title.into(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        ..pr48()
    }
}

fn unread(note: &str, why: Option<WirePrUnread>) -> ReviewPullRequest {
    ReviewPullRequest {
        noun: "PR".into(),
        pr: Err(note.into()),
        unread: why,
    }
}

/// `count` Threads in one checkout, whose branch the forge says is PR #48
/// and whose PR tabs' reads wait for the test; the first shown, its
/// reading landed.
fn held(name: &str, count: usize, cx: &mut TestAppContext) -> (Operator, std::path::PathBuf) {
    let folder = plain_folder(name);
    let (mut core, fake) = cockpit_in(name, count, &folder);
    core.fixture_forge(folder.clone(), says(pr48()));
    core.fixture_hold_pr_reads(folder.clone());
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    op.until(|op| op.shows("panel-pr"));
    (op, folder)
}

/// The reads waiting at the forge, once there are `count` since the last
/// look: a refresh's own and the one its new reading asks follow apart.
fn waiting(op: &mut Operator, count: usize) -> Vec<HeldRead> {
    let mut reads = Vec::new();
    op.until(|op| {
        reads.extend(op.waiting_reads());
        reads.len() >= count
    });
    reads
}

/// The shown PR tab's title, as drawn; `None` before anything is read.
fn title(op: &mut Operator) -> Option<String> {
    op.shows("pr-title").then(|| op.text("pr-title").join(" "))
}

/// Refresh PR status, from the shown Thread's right-click menu.
fn refresh(op: &mut Operator) {
    op.right_click("view-head");
    op.choose("Refresh PR status");
}

/// Two repositories' PR #48 each show their own content, though the
/// forge answers the second Thread's read first.
#[gpui::test]
fn two_repositories_with_one_pr_number_each_show_their_own(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-two-repos", 2, cx);
    open_pr_tab(&mut op);
    op.press("cmd-2");
    open_pr_tab(&mut op);
    let mut reads = waiting(&mut op, 2);
    assert_eq!(reads.len(), 2, "one read per tab");
    let (b_read, a_read) = (reads.pop().unwrap(), reads.pop().unwrap());

    b_read.answer(read(pr_at(48, "o/repo-b", "B's change")));
    a_read.answer(read(pr_at(48, "o/repo-a", "A's change")));
    op.until(|op| title(op).is_some());

    assert_eq!(title(&mut op).as_deref(), Some("B's change"));
    op.press("cmd-1");
    assert_eq!(title(&mut op).as_deref(), Some("A's change"));
}

/// Opening the tab again asks afresh, and only that newest ask's answer
/// lands: the earlier one, answering last, is dropped.
#[gpui::test]
fn opening_the_tab_again_supersedes_the_read_in_flight(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-reopen", 1, cx);
    open_pr_tab(&mut op);
    open_pr_tab(&mut op);
    let mut asks = waiting(&mut op, 2);
    assert_eq!(asks.len(), 2);
    let (newest, earlier) = (asks.pop().unwrap(), asks.pop().unwrap());
    newest.answer(read(pr_at(48, "o/r", "Newest")));
    earlier.answer(read(pr_at(48, "o/r", "Earlier")));
    op.until(|op| title(op).is_some());
    op.settle();
    assert_eq!(title(&mut op).as_deref(), Some("Newest"));
}

/// The PR moves under a read in flight (the agent merged it, the read is
/// asked again), and the old read answers last: the newer answer stays.
#[gpui::test]
fn an_older_answer_never_replaces_a_newer_one(cx: &mut TestAppContext) {
    let (mut op, folder) = held("pr-reads-out-of-order", 1, cx);
    open_pr_tab(&mut op);
    let old = waiting(&mut op, 1).pop().unwrap();

    op.forge_says(
        &folder,
        says(PrSnapshot {
            state: ferrite_reviewr::forge::PrState::Merged,
            ..pr48()
        }),
    );
    refresh(&mut op);
    let new = waiting(&mut op, 2)
        .pop()
        .expect("asked again for the merged PR");

    new.answer(read(pr_at(48, "o/r", "After the merge")));
    old.answer(read(pr_at(48, "o/r", "Before the merge")));
    op.until(|op| title(op).is_some());
    op.settle();

    assert_eq!(title(&mut op).as_deref(), Some("After the merge"));
}

/// A branch change preserves explicit PR tabs and a late answer leaves the
/// selected tab alone.
#[gpui::test]
fn a_pr_that_moved_on_mid_read_does_not_come_back(cx: &mut TestAppContext) {
    let (mut op, folder) = held("pr-reads-moved", 1, cx);
    open_pr_tab(&mut op);
    let late = waiting(&mut op, 1).pop().unwrap();

    op.forge_says(&folder, says(pr_at(49, "o/r", "The new PR")));
    refresh(&mut op);
    op.click("panel-tab-Overview");
    op.until(|op| op.text("panel-pr").join(" ").contains("#49"));
    op.click("panel-pr");
    assert!(
        op.shows("panel-tab-PullRequest-48"),
        "an explicitly opened PR remains available"
    );
    assert!(op.shows("panel-tab-PullRequest-49"));
    assert_eq!(title(&mut op), None, "#49 is shown, not yet read");

    late.answer(read(pr_at(48, "o/r", "The old PR")));
    op.pause();

    assert!(
        op.shows("panel-tab-PullRequest-48"),
        "the prior PR remains available"
    );
    assert_eq!(title(&mut op), None, "#49 is still the one shown, and has not been read");
}

/// A closed tab's read answers into nothing: the tab stays closed, and
/// opening it again reads afresh.
#[gpui::test]
fn closing_the_tab_drops_a_late_answer(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-closed", 1, cx);
    open_pr_tab(&mut op);
    let late = waiting(&mut op, 1).pop().unwrap();
    op.click("panel-tab-PullRequest-48-close");
    assert!(!op.shows("panel-tab-PullRequest-48"));

    late.answer(read(pr_at(48, "o/r", "Late")));
    op.pause();
    assert!(!op.shows("panel-tab-PullRequest-48"));

    open_pr_tab(&mut op);
    assert_eq!(title(&mut op), None, "the late answer was not kept");
    assert_eq!(waiting(&mut op, 1).len(), 1, "reading afresh");
}

/// A refresh that fails leaves the last good content in view, says why and
/// how to recover, and Retry asks the forge again; the answer replaces
/// the content and the notice goes.
#[gpui::test]
fn a_failed_refresh_keeps_the_content_and_retry_asks_again(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-retry", 1, cx);
    open_pr_tab(&mut op);
    waiting(&mut op, 1)
        .pop()
        .unwrap()
        .answer(read(pr_at(48, "o/r", "First read")));
    op.until(|op| title(op).is_some());
    assert!(!op.shows("pr-failed"));

    refresh(&mut op);
    let refresh_read = waiting(&mut op, 2).pop().unwrap();
    assert!(op.shows("pr-refreshing"), "the refresh shows it is out");
    assert_eq!(title(&mut op).as_deref(), Some("First read"), "content stays");
    refresh_read.answer(unread(
        "GitHub rate limit reached: API rate limit exceeded. Wait a few minutes, then retry.",
        Some(WirePrUnread::RateLimited),
    ));
    op.until(|op| op.shows("pr-failed"));
    assert!(!op.shows("pr-refreshing"));
    assert!(op.shows("pr-failed"), "says what went wrong");
    assert_eq!(title(&mut op).as_deref(), Some("First read"), "content stays");
    assert!(op.shows("pr-summary"), "and is drawn");

    op.click("pr-retry");
    assert!(!op.shows("pr-failed"), "the retry clears the notice");
    assert!(op.shows("pr-refreshing"));
    let retry = waiting(&mut op, 1);
    assert_eq!(retry.len(), 1, "a fresh request");
    retry
        .into_iter()
        .next()
        .unwrap()
        .answer(read(pr_at(48, "o/r", "Second read")));
    op.until(|op| !op.shows("pr-refreshing"));
    assert_eq!(title(&mut op).as_deref(), Some("Second read"));
    assert!(!op.shows("pr-failed"));
    assert!(!op.shows("pr-refreshing"));
}

/// With nothing read yet, the failure and Retry take the body's place.
#[gpui::test]
fn a_first_read_that_fails_offers_retry(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-first-fail", 1, cx);
    open_pr_tab(&mut op);
    waiting(&mut op, 1).pop().unwrap().fail("the read ended");
    op.until(|op| op.shows("pr-failed"));
    op.click("pr-retry");
    assert_eq!(waiting(&mut op, 1).len(), 1);
}

/// Refresh PR status reads an open PR tab again, so a check or comment
/// that changed shows with no change to the PR's number or state.
#[gpui::test]
fn refresh_pr_status_rereads_the_open_tab(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-refresh", 1, cx);
    open_pr_tab(&mut op);
    waiting(&mut op, 1)
        .pop()
        .unwrap()
        .answer(read(pr_at(48, "o/r", "Before")));
    op.until(|op| title(op).is_some());
    assert_eq!(op.text("pr-checks"), ["1 failing"]);

    op.press("cmd-k");
    op.type_text("Refresh PR status");
    op.press("enter");
    let mut changed = pr_at(48, "o/r", "Before");
    changed.checks[0].status = CheckStatus::Success;
    changed.comments.clear();
    waiting(&mut op, 2)
        .pop()
        .expect("the tab was read again")
        .answer(read(changed));
    op.until(|op| op.text("pr-checks") == ["Checks passing"]);
    op.click("pr-tab-Timeline");
    assert_eq!(op.count("pr-comment-"), 0);
}

#[gpui::test]
fn a_wrong_number_never_replaces_the_requested_pr(cx: &mut TestAppContext) {
    let (mut op, _) = held("pr-reads-wrong-number", 1, cx);
    open_pr_tab(&mut op);
    let asked = waiting(&mut op, 1).pop().unwrap();
    asked.answer(read(pr_at(99, "o/r", "Another pull request")));
    op.until(|op| op.shows("pr-failed"));
    assert!(op.shows("panel-tab-PullRequest-48"));
    assert!(!op.shows("pr-body"));
    assert_eq!(title(&mut op), None);
}

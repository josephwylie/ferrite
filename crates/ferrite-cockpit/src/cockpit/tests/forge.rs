//! The forge behind a test's Server: what `gh` says of a checkout's pull
//! request. The window reads a PR only from its Server (`pull_request` for
//! the nav's label, `review_pull_request` for a PR tab); a fixture world's
//! Server answers both from one word of its forge
//! (`Cockpit::fixture_forge`), so a test says what the forge says and the
//! window reads it as it reads `gh`.
//!
//! The shape is the forge's own: `PrView::Pr` of a `PrSnapshot`, or
//! `PrView::NoPr` when the branch has none.

use super::operator::Operator;
use super::*;
use ferrite_reviewr::forge::{
    Check, CheckStatus, Comment, CommentKind, Merge, PrSnapshot, PrState, PrView, Sync,
};

/// PR #48 of `o/r` as the forge says it: open, one failing check, one
/// comment.
pub(super) fn pr48() -> PrSnapshot {
    PrSnapshot {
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
        state: PrState::Open,
        is_draft: false,
        head_ref: "fix/nav".into(),
        head_is_fork: false,
        head_oid: "0123456789abcdef".into(),
        base_ref: "main".into(),
        merge: Merge::Clean,
        sync: Sync::InSync,
        checks: vec![Check {
            name: "fmt".into(),
            status: CheckStatus::Failure,
            url: Some("https://ci.example/run/9".into()),
        }],
        comments: vec![Comment {
            id: None,
            kind: CommentKind::Comment,
            author: "ada".into(),
            author_is_bot: false,
            anchor: "comment".into(),
            verdict: None,
            place: None,
            body: "Looks right.".into(),
            snippet: None,
            created_at: "2026-11-10".into(),
            is_resolved: false,
            is_outdated: false,
            replies: Vec::new(),
        }],
        comments_truncated: false,
        checks_truncated: false,
    }
}

/// `pr48`, now `state`.
pub(super) fn pr48_as(state: PrState) -> PrSnapshot {
    PrSnapshot { state, ..pr48() }
}

/// The forge's word on a branch whose PR is `pr`.
pub(super) fn says(pr: PrSnapshot) -> PrView {
    PrView::Pr(Box::new(pr))
}

/// A whole-PR read answered with `pr`, as the Server sends it.
pub(super) fn read(pr: PrSnapshot) -> ferrite_core::protocol::ReviewPullRequest {
    ferrite_core::protocol::ReviewPullRequest::of(says(pr), "PR")
}

/// A launch at 1900 × 900 on one Thread whose checkout's branch the forge
/// says `pr` of; and that checkout.
pub(super) fn on_branch(
    name: &str,
    pr: PrView,
    cx: &mut TestAppContext,
) -> (Operator, Fake, std::path::PathBuf) {
    let (mut core, fake, checkout) = bound_cockpit(name, Provider::Claude);
    core.fixture_forge(checkout.clone(), pr);
    let mut op = Operator::open(cx, core, &fake);
    op.resize(1900., 900.);
    (op, fake, checkout)
}

/// Open the shown Thread's PR as the operator does: Overview's PR row,
/// once the branch's PR is read.
pub(super) fn open_pr_tab(op: &mut Operator) {
    if !op.shows("panel-pr") {
        op.click("panel-tab-Overview");
    }
    op.until(|op| op.shows("panel-pr"));
    op.click("panel-pr");
}

/// `on_branch` of `pr`, its PR tab open and read.
pub(super) fn on_pr_tab(
    name: &str,
    pr: PrSnapshot,
    cx: &mut TestAppContext,
) -> (Operator, Fake, std::path::PathBuf) {
    let (mut op, fake, checkout) = on_branch(name, says(pr), cx);
    open_pr_tab(&mut op);
    op.until(|op| op.shows("pr-title"));
    (op, fake, checkout)
}

//! The pull request Surface (ADR 0039; T3's `PullRequestDetailPanel`):
//! the PR of the Thread's branch as a tab of its own, opened from the PR
//! row in Overview's Changes and the `+` menu's Pull request (P).
//!
//! - **Header:** the repo and `#N` on the left, `#N` in its state's ink
//!   and opening the PR on the forge; on the right the primary action
//!   (Merge, armed on the first press: "Confirm merge?") or, once the PR is
//!   merged or closed, its state pill, then `⋯`.
//! - **`⋯`:** hand-offs (Ask a question prepares the current composer; Explain, Fix
//!   findings and Write guide ask the Thread's agent), the PR's state
//!   (Ready for review or Convert to draft, Merge now, Enable auto-merge,
//!   Allow edits from maintainers), the destructive rows (Close, Revert,
//!   Delete branch), armed as every destructive row is, and copies. Ferrite
//!   runs no forge writes of its own: the PR's state changes are asked of
//!   the agent, which has `gh`, as `Create PR` is.
//! - **Views:** Summary, Guide, Timeline and Code as a segmented group,
//!   the checks and comment counts after it; the one chosen is kept on the
//!   Surface (`ThreadSurfaces::pr_tabs`). Code reads the requested PR's published
//!   files when its tab is hovered or shown.
//!
//! The PR's facts (its number, state, checks) are the nav's reading
//! (`facts.pr`); its whole snapshot (body, checks, conversation) is read
//! when the Surface opens (`Cockpit::review_pull_request`).
//!
//! The reader is a view of its own (ADR 0041), `PullRequestView`: it owns
//! every read, every action's course and the Merge armed. What it draws
//! of the window it reads through a `Source` the root makes over itself
//! (`pr_inputs`); what it asks of the window (a read, a view kept, Code's
//! diff, a hand-off, the `⋯`) it says as a `PrEvent`. The forge and the
//! Thread's agent are the window's, so the window asks them and hands the
//! answers to the view. Its controls are stops of the Panel's row: the
//! view declares them (`tab_stops`), the root enters them as it draws the
//! Surface and hands each one's handle back through the inputs. Code's
//! body is Changes', a view the root hands it (`ChangesPane`).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use ferrite_core::protocol::{
    WireCheckStatus, WirePr, WirePrCommentKind, WirePrState, WirePrUnread,
};
use ferrite_core::pull_request::{PrSource, PrState, PrTarget};
use ferrite_core::ThreadKey;
use ferrite_ui::components::{tabular, text_button, ButtonKind, IconSize, MenuDoor};
use ferrite_ui::icons::{self, icon};
use ferrite_ui::list_row::{group_head, group_row};
use ferrite_ui::menu;
use ferrite_ui::pointer::{Pointer as _, PointerPressed as _};
use ferrite_ui::source::Source;
use ferrite_ui::status_mark::Mark;
use ferrite_ui::stop::{self, Semantics};
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, AnyView, App, Bounds, ClickEvent, Context, Div, EventEmitter,
    FocusHandle, Pixels, SharedString, WeakEntity, Window,
};

use crate::PrTab;
use action::{ActionState, PrActions, Stage};
use read::{stamp_age, Answer, PrFailure, PrRead, PrReads};

pub mod action;
pub(crate) mod read;

/// A pull request's state, as its pill and its tab's icon show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrTone {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PrTone {
    pub fn of_reading(state: PrState, draft: bool) -> Self {
        match (state, draft) {
            (PrState::Merged, _) => Self::Merged,
            (PrState::Closed, _) => Self::Closed,
            (PrState::Open, true) => Self::Draft,
            (PrState::Open, false) => Self::Open,
        }
    }

    pub fn of_snapshot(pr: &WirePr) -> Self {
        Self::of_wire(pr.state, pr.draft)
    }

    pub fn of_wire(state: WirePrState, draft: bool) -> Self {
        match (state, draft) {
            (WirePrState::Merged, _) => Self::Merged,
            (WirePrState::Closed, _) => Self::Closed,
            (_, true) => Self::Draft,
            _ => Self::Open,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Draft => "Draft",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Self::Merged => icons::GIT_MERGE,
            Self::Draft => icons::GIT_PULL_REQUEST_DRAFT,
            Self::Open | Self::Closed => icons::GIT_PULL_REQUEST,
        }
    }

    /// T3's state tones on Ferrite's hues (`pullRequestIcons`).
    pub fn ink(self) -> u32 {
        use ferrite_ui::theme::*;
        match self {
            Self::Open => OK,
            Self::Draft => TEXT_2,
            Self::Merged => MERGED,
            Self::Closed => DANGER,
        }
    }

    pub fn settled(self) -> bool {
        matches!(self, Self::Merged | Self::Closed)
    }

    /// The state as the one chip: its glyph and word in its ink.
    pub fn chip(self) -> Div {
        use ferrite_ui::theme::*;
        ferrite_ui::components::chip()
            .font_weight(W_LABEL)
            .text_color(rgb(self.ink()))
            .child(icon(self.glyph(), ICON_SM, self.ink()))
            .child(self.label())
    }
}

/// One thing the PR Surface's `⋯` or its primary action does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrAction {
    Ask,
    Explain,
    FixFindings,
    WriteGuide,
    ReadyForReview,
    ConvertToDraft,
    MergeNow,
    AutoMerge,
    AllowEdits,
    Close,
    Revert,
    DeleteBranch,
    CopyLink,
    CopyBranch,
}

impl PrAction {
    fn label(self, guide: bool) -> &'static str {
        match self {
            Self::Ask => "Ask a question",
            Self::Explain => "Explain this PR",
            Self::FixFindings => "Fix findings",
            Self::WriteGuide if guide => "Rewrite guide",
            Self::WriteGuide => "Write guide",
            Self::ReadyForReview => "Ready for review",
            Self::ConvertToDraft => "Convert to draft",
            Self::MergeNow => "Merge now",
            Self::AutoMerge => "Enable auto-merge",
            Self::AllowEdits => "Allow edits from maintainers",
            Self::Close => "Close PR",
            Self::Revert => "Revert changes",
            Self::DeleteBranch => "Delete branch",
            Self::CopyLink => "Copy link",
            Self::CopyBranch => "Copy branch name",
        }
    }

    /// Whether the row asks the Thread's agent (and so is one action in
    /// flight at a time), rather than copying or opening a side chat.
    pub fn hands_off(self) -> bool {
        !matches!(self, Self::Ask | Self::CopyLink | Self::CopyBranch)
    }

    /// Whether the row arms before it runs.
    fn destructive(self) -> bool {
        matches!(
            self,
            Self::MergeNow | Self::AutoMerge | Self::Close | Self::Revert | Self::DeleteBranch
        )
    }

    /// Whether the row applies to a PR in `tone`.
    fn applies(self, tone: PrTone) -> bool {
        match self {
            Self::ReadyForReview => tone == PrTone::Draft,
            Self::ConvertToDraft | Self::MergeNow => tone == PrTone::Open,
            Self::AutoMerge | Self::AllowEdits | Self::Close | Self::FixFindings => !tone.settled(),
            Self::Revert => tone == PrTone::Merged,
            Self::DeleteBranch => tone.settled(),
            Self::Ask | Self::Explain | Self::WriteGuide | Self::CopyLink | Self::CopyBranch => {
                true
            }
        }
    }

    /// What the Thread's agent is asked, for a row that hands off.
    pub fn prompt(self, pr: &WirePr) -> Option<String> {
        let n = pr.number;
        let head = &pr.head;
        Some(match self {
            Self::Ask | Self::CopyLink | Self::CopyBranch => return None,
            Self::Explain => format!(
                "Explain pull request #{n} ({url}): what it changes and why, in the order a \
                 reviewer should read it, and anything that deserves a close look. Read it \
                 with `gh pr view {n}` and `gh pr diff {n}`.",
                url = pr.url
            ),
            Self::FixFindings => format!(
                "Address the open review findings on pull request #{n}. Read the unresolved \
                 review comments with `gh pr view {n} --comments`, fix each one on this \
                 branch, commit and push, and say what changed for each."
            ),
            Self::WriteGuide => format!(
                "Write a review guide for pull request #{n}: walk a reviewer through the \
                 change in the order to read it, file by file, with what to check in each. \
                 Post it with `gh pr comment {n}`, its first line `{GUIDE_HEAD}`."
            ),
            Self::ReadyForReview => {
                format!("Mark pull request #{n} ready for review with `gh pr ready {n}`.")
            }
            Self::ConvertToDraft => {
                format!("Convert pull request #{n} to a draft with `gh pr ready {n} --undo`.")
            }
            Self::MergeNow => format!(
                "Merge pull request #{n} now with `gh pr merge {n}`, using the repository's \
                 default merge method, and report the result."
            ),
            Self::AutoMerge => format!(
                "Enable auto-merge on pull request #{n} with `gh pr merge {n} --auto`, using \
                 the repository's default merge method."
            ),
            Self::AllowEdits => format!(
                "Turn on \"Allow edits from maintainers\" for pull request #{n} \
                 (`gh api -X PATCH repos/{{owner}}/{{repo}}/pulls/{n} -F maintainer_can_modify=true`)."
            ),
            Self::Close => format!("Close pull request #{n} with `gh pr close {n}`."),
            Self::Revert => format!(
                "Revert pull request #{n}: open a pull request that reverts its changes \
                 (`gh pr revert {n}`), and report its URL."
            ),
            Self::DeleteBranch => format!(
                "Delete the branch `{head}` of pull request #{n} on the remote with \
                 `git push origin --delete {head}`."
            ),
        })
    }
}

/// The `⋯`'s rows, in T3's groups.
const MENU: [&[PrAction]; 4] = [
    &[
        PrAction::Ask,
        PrAction::Explain,
        PrAction::FixFindings,
        PrAction::WriteGuide,
    ],
    &[
        PrAction::ReadyForReview,
        PrAction::ConvertToDraft,
        PrAction::MergeNow,
        PrAction::AutoMerge,
        PrAction::AllowEdits,
    ],
    &[PrAction::Close, PrAction::Revert, PrAction::DeleteBranch],
    &[PrAction::CopyLink, PrAction::CopyBranch],
];

/// How a review guide's comment begins (`PrAction::WriteGuide`): the Guide
/// view shows the latest comment that does.
const GUIDE_HEAD: &str = "## Review guide";

/// The latest review guide among the PR's comments, which the forge's read
/// lists newest first.
fn guide(pr: &WirePr) -> Option<&str> {
    pr.comments
        .iter()
        .map(|comment| comment.body.as_str())
        .find(|body| body.trim_start().starts_with(GUIDE_HEAD))
}

/// `owner/repo`, out of the PR's address on the forge.
fn repo_of(url: &str) -> Option<String> {
    let path = url
        .split("://")
        .nth(1)?
        .split('/')
        .skip(1)
        .collect::<Vec<_>>();
    match path.as_slice() {
        [owner, repo, ..] if !owner.is_empty() && !repo.is_empty() => {
            Some(format!("{owner}/{repo}"))
        }
        _ => None,
    }
}

/// The checks as the views' trailing slot says them: failures first.
fn checks_line(pr: &WirePr) -> Option<(String, u32)> {
    use ferrite_ui::theme::*;
    if pr.checks.is_empty() {
        return None;
    }
    let count = |status: &[WireCheckStatus]| {
        pr.checks
            .iter()
            .filter(|check| status.contains(&check.status))
            .count()
    };
    let failing = count(&[WireCheckStatus::Failure]);
    let running = count(&[WireCheckStatus::Running, WireCheckStatus::Pending]);
    Some(if failing > 0 {
        (format!("{failing} failing"), DANGER)
    } else if running > 0 {
        (format!("{running} running"), TEXT_2)
    } else {
        ("Checks passing".into(), TEXT_2)
    })
}

/// The pull request reader (ADR 0041): what each PR it shows knows of its
/// pull request, what each action on one became, the Merge waiting for
/// its second press, and the prose it renders. One view for the window:
/// the Panel's PR Surface is its render, and the PRs destination, which
/// holds it as its child, draws its detail with it (`pr_content`), so the
/// two may stand in one frame while the Panel slides shut.
pub struct PullRequestView {
    /// The PR the Panel shows, as the window has it.
    inputs: Source<PrInputs>,
    /// Whether an answer for a PR is still wanted: a Thread's tab closed
    /// meanwhile wants none.
    wanted: Source<bool, PrTarget>,
    /// Code's body in the Panel: Changes' pane of the PR, the root's view.
    code: AnyView,
    /// Where the PR's number was last drawn, for the menu ⇧F10 opens from
    /// it to hang from.
    number_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Each PR read whole, a Thread's tab's or a Project's.
    reads: PrReads,
    /// What a PR's prose (its body, guide and comments) renders through.
    rich: ferrite_pane::rich::TextCache,
    /// What each PR's action in flight has become.
    actions: PrActions,
    /// The PR whose Merge waits for its second press.
    armed: Option<PrTarget>,
    /// When the operator last chose another view of a pull request
    /// (Summary, Guide, Timeline, Code): its body fades in from then.
    picked: Option<std::time::Instant>,
}

/// A PR as the window shows it this frame, in the Panel or the PRs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrShown {
    pub target: PrTarget,
    /// The view chosen, as its Surface or the PRs keep it.
    pub tab: PrTab,
    /// Whether it is the PR of its Thread's branch: only that one can be
    /// asked to change (Merge, Write guide).
    pub branch: bool,
}

/// One of the PR's controls that is a stop of the Panel's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrStop {
    Number,
    Primary,
    More,
    View(PrTab),
}

/// What the Panel's PR Surface draws from, as the Cockpit has it.
pub struct PrInputs {
    pub shown: PrShown,
    /// The nav's reading of the Thread's PR, its state and address: the
    /// header's until the PR is read.
    pub reading: Option<(PrTone, Option<String>)>,
    /// The `⋯` button's door.
    pub more: MenuDoor,
    /// The handle of each stop `tab_stops` declared, as the window entered
    /// them in the Panel's row.
    pub stops: HashMap<PrStop, FocusHandle>,
}

/// What the reader asks of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PrEvent {
    /// Ask the forge for the PR again: a failed read's Retry, or the read
    /// a failed action's Retry waits on.
    Read(PrTarget),
    /// A view chosen: shown, and kept where the PR is shown.
    SelectTab(PrTarget, PrTab),
    /// Code came near: read the PR's published files.
    EnsureCode(PrTarget),
    /// Merge confirmed, Ready for review, Write guide, or a failed
    /// hand-off's Retry: ask the Thread's agent.
    Run(PrTarget, PrAction),
    /// The `⋯` pressed: its menu, or to shut it.
    More(PrTarget),
}

impl EventEmitter<PrEvent> for PullRequestView {}

impl PullRequestView {
    pub fn new(
        inputs: Source<PrInputs>,
        wanted: Source<bool, PrTarget>,
        code: AnyView,
    ) -> Self {
        Self {
            inputs,
            wanted,
            code,
            number_at: Rc::default(),
            reads: PrReads::default(),
            rich: Default::default(),
            actions: PrActions::default(),
            armed: None,
            picked: None,
        }
    }

    /// When the operator last chose another view, which the body fades from.
    #[cfg(test)]
    fn picked(&self) -> Option<std::time::Instant> {
        self.picked
    }

    /// The snapshot of `target`, once read.
    pub fn snapshot(&self, target: PrTarget) -> Option<&WirePr> {
        self.reads.snapshot(target)
    }

    /// A read of `target` asked for, unless one is out or (without
    /// `again`) it has been read: the request to wait on.
    pub fn begin_read(&mut self, target: PrTarget, again: bool) -> Option<u64> {
        self.reads.begin(target, again)
    }

    /// `target` read as `pr`, as a fixture world has it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn install(&mut self, target: PrTarget, pr: WirePr) {
        self.reads.install(target, pr);
    }

    /// Wait on the forge's `answer` to `request` for `target`.
    pub fn wait(
        &mut self,
        target: PrTarget,
        request: u64,
        answer: std::io::Result<
            std::sync::mpsc::Receiver<std::io::Result<ferrite_core::protocol::ReviewPullRequest>>,
        >,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let read = ferrite_ui::answer::answered(answer, cx).await;
            this.update(cx, |view, cx| view.landed(target, request, read, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// The forge answered `request` for `target`. Only the request the
    /// target still waits on, for a tab still open, changes anything: a
    /// tab closed or a read asked again meanwhile leaves the answer unheard.
    fn landed(
        &mut self,
        target: PrTarget,
        request: u64,
        read: std::io::Result<ferrite_core::protocol::ReviewPullRequest>,
        cx: &mut Context<Self>,
    ) {
        if !self.wanted.read(&target, cx).unwrap_or(false) {
            self.reads.forget(target);
            return;
        }
        let answer = match read {
            Ok(read) => match read.pr {
                Ok(pr) if pr.number == target.number => Answer::Read(Box::new(pr)),
                Ok(pr) => Answer::Failed(PrFailure {
                    kind: WirePrUnread::Failed,
                    note: format!(
                        "Requested pull request #{}, but received #{}",
                        target.number, pr.number
                    ),
                }),
                Err(note) => match read.unread {
                    Some(kind) => Answer::Failed(PrFailure { kind, note }),
                    None => Answer::Gone(PrFailure {
                        kind: WirePrUnread::Failed,
                        note,
                    }),
                },
            },
            Err(error) => Answer::Failed(PrFailure {
                kind: WirePrUnread::Failed,
                note: error.to_string(),
            }),
        };
        if self.reads.finish(target, request, answer) {
            self.action_checked(target, cx);
            cx.notify();
        }
    }

    /// The nav reads `target` as `tone`: a snapshot it has overtaken goes.
    pub fn overtaken(&mut self, target: PrTarget, tone: PrTone, cx: &mut Context<Self>) {
        if self
            .reads
            .snapshot(target)
            .is_some_and(|pr| PrTone::of_snapshot(pr) != tone)
        {
            self.reads.forget(target);
            cx.notify();
        }
    }

    /// Merge armed on a PR Surface no longer `shown` (another tab, the
    /// Panel hidden, another Thread or PR) is disarmed: one press, much
    /// later, must not merge. The root asks every frame, the Surface
    /// drawn or not.
    pub fn disarm_unless(&mut self, shown: Option<PrTarget>) {
        if self.armed.is_some() && self.armed != shown {
            self.armed = None;
        }
    }

    /// Forget what was read of, and done to, the PRs of Threads that are gone.
    pub fn retain_threads(&mut self, keep: impl Fn(ThreadKey) -> bool) {
        let kept = |target: &PrTarget| match target.source {
            PrSource::Thread(thread) => keep(thread),
            PrSource::Project(_) => true,
        };
        self.reads.retain(kept);
        self.actions.retain(kept);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn held_for_test(&self, thread: ThreadKey) -> usize {
        self.reads.held_for_test(thread)
    }

    /// A view of `target`'s PR chosen; `pressed` when it is the one shown.
    fn select(&mut self, target: PrTarget, tab: PrTab, pressed: bool, cx: &mut Context<Self>) {
        if !pressed {
            self.picked = Some(cx.background_executor().now());
        }
        if let PrSource::Thread(_) = target.source {
            self.armed = None;
            self.actions.clear_done(target);
        }
        cx.emit(PrEvent::SelectTab(target, tab));
        cx.notify();
    }

    /// The `⋯`'s rows for `target`'s PR as it stands: a row the forge's
    /// reading rules out, or one an action in flight holds, says why.
    /// `branch_pr`: whether it is its Thread's branch's.
    pub fn menu_rows(
        &self,
        target: PrTarget,
        branch_pr: bool,
    ) -> Vec<Option<(menu::Item, PrAction)>> {
        let PrSource::Thread(_) = target.source else {
            return Vec::new();
        };
        let snapshot = self.reads.snapshot(target);
        let Some(tone) = snapshot.map(PrTone::of_snapshot) else {
            return Vec::new();
        };
        let guide = snapshot.and_then(guide).is_some();
        let busy = self.actions.pending(target);
        let mut rows = Vec::new();
        for group in MENU {
            let group: Vec<_> = group
                .iter()
                .filter(|action| {
                    action.applies(tone)
                        && (branch_pr
                            || matches!(
                                action,
                                PrAction::Ask | PrAction::CopyLink | PrAction::CopyBranch
                            ))
                })
                .collect();
            if group.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(None);
            }
            for action in group {
                let mut item = menu::Item::new(action.label(guide));
                if action.destructive() {
                    item = item.destructive();
                }
                if action.hands_off() {
                    if let Some(why) = snapshot.and_then(|pr| action.blocked_by(pr)) {
                        item = item.disabled_because(why);
                    } else if busy {
                        item = item.disabled_because("Another action on this PR is in flight");
                    }
                }
                rows.push(Some((item, *action)));
            }
        }
        rows
    }

    /// The PR's state as its header shows it: its snapshot's, else the
    /// nav's `reading`, else open.
    fn tone(&self, target: PrTarget, reading: Option<PrTone>) -> PrTone {
        self.reads
            .snapshot(target)
            .map(PrTone::of_snapshot)
            .or(reading)
            .unwrap_or(PrTone::Open)
    }

    /// An open PR's primary action and what it says: Merge, armed on the
    /// first press; a draft's, Ready for review.
    fn primary(&self, target: PrTarget, tone: PrTone) -> (PrAction, &'static str) {
        match tone {
            PrTone::Draft => (PrAction::ReadyForReview, "Ready for review"),
            _ if self.armed == Some(target) => (PrAction::MergeNow, "Confirm merge?"),
            _ => (PrAction::MergeNow, "Merge"),
        }
    }

    /// The PR Surface's controls as stops of the Panel's row, in the order
    /// it draws them: the number, the primary action while it shows, the
    /// `⋯`, then the views. `reading` is the nav's reading of its state.
    pub fn tab_stops(
        &self,
        shown: PrShown,
        reading: Option<PrTone>,
    ) -> Vec<(PrStop, Semantics)> {
        let target = shown.target;
        let tone = self.tone(target, reading);
        let mut stops = vec![(
            PrStop::Number,
            Semantics::button(format!("Pull request #{}, open on GitHub", target.number)),
        )];
        if !tone.settled() && shown.branch {
            stops.push((PrStop::Primary, Semantics::button(self.primary(target, tone).1)));
        }
        stops.push((PrStop::More, Semantics::button("More pull request actions")));
        stops.extend(
            PrTab::ALL.map(|tab| (PrStop::View(tab), Semantics::tab(tab.label(), tab == shown.tab))),
        );
        stops
    }

    /// Where the PR's number was last drawn: the menu ⇧F10 opens from it
    /// hangs from there.
    pub fn number_bounds(&self) -> Option<Bounds<Pixels>> {
        self.number_at.get()
    }

    /// The PR Surface: header, then its content.
    fn surface(&self, inputs: PrInputs, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_ui::theme::*;
        let PrInputs {
            shown,
            reading,
            more,
            stops,
        } = inputs;
        let target = shown.target;
        let code = (shown.tab == PrTab::Code).then(|| self.code.clone());
        let this = cx.weak_entity();
        div()
            .debug_selector(|| "pr".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .text_size(px(T_SM))
            .child(self.pr_header(target, shown.branch, reading, more, &stops, cx))
            .children(self.pr_action_notice(target, cx))
            .child(self.pr_content(shown, code, &stops, &this, cx))
            .into_any_element()
    }

    /// A PR's views, the notice of its newest read, and the view shown,
    /// whichever surface asks: the Panel's, or the PRs' detail, which
    /// holds this reader as its child and draws it with a read. `code` is
    /// Code's body, `stops` the views' handles, `this` the reader their
    /// presses go to.
    pub(crate) fn pr_content(
        &self,
        shown: PrShown,
        code: Option<AnyView>,
        stops: &HashMap<PrStop, FocusHandle>,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> Div {
        let PrShown { target, tab, branch } = shown;
        let read = self.reads.get(target);
        let snapshot = read.and_then(|read| read.snapshot.as_ref());
        let body = match (snapshot, read.and_then(PrRead::failure)) {
            (Some(pr), _) => match tab {
                PrTab::Summary => self.pr_summary(target, pr, this, cx),
                PrTab::Guide => self.pr_guide(target, branch, pr, this),
                PrTab::Timeline => self.pr_timeline(target, pr),
                PrTab::Code => code.map_or_else(|| div().into_any_element(), AnyView::into_any_element),
            },
            (None, Some(failure)) => pr_note(failure.note.clone().into()),
            (None, None) => pr_note("Reading\u{2026}".into()),
        };
        let notice = read.and_then(|read| match (read.reading(), read.failure()) {
            (true, _) if snapshot.is_some() => Some(pr_refreshing()),
            (_, Some(failure)) => Some(pr_failed(target, failure, snapshot.is_some(), this, cx)),
            _ => None,
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(ferrite_ui::theme::TRANSPARENT)
            .children(snapshot.map(pr_identity))
            .child(self.pr_views(target, tab, stops, this))
            .children(notice)
            .child(ferrite_ui::motion::swap_since(
                self.picked,
                div().flex().flex_col().flex_1().min_h_0().child(body),
            ))
    }

    /// T3's header grid: the crumbs, then the actions.
    fn pr_header(
        &self,
        target: PrTarget,
        branch_pr: bool,
        reading: Option<(PrTone, Option<String>)>,
        more: MenuDoor,
        stops: &HashMap<PrStop, FocusHandle>,
        cx: &mut Context<Self>,
    ) -> Div {
        use ferrite_ui::theme::*;
        let number = target.number;
        let (reading_tone, reading_url) = reading.unzip();
        let tone = self.tone(target, reading_tone);
        let repo = self
            .reads
            .snapshot(target)
            .map(|pr| pr.url.clone())
            .or(reading_url.flatten())
            .and_then(|url| repo_of(&url));
        let number_semantics = Semantics::button(format!("Pull request #{number}, open on GitHub"));
        let url = self.reads.snapshot(target).map(|pr| pr.url.clone());
        let number_at = self.number_at.clone();
        let crumbs = div()
            .debug_selector(|| "pr-crumbs".into())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(S2))
            .h(px(ROW))
            .pl(px(S6))
            .children(repo.map(|repo| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT_2))
                    .child(SharedString::from(format!("{repo} /")))
            }))
            .child(
                div()
                    .id("pr-number")
                    .debug_selector(|| "pr-number".into())
                    .relative()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(S2))
                    .font_weight(W_LABEL)
                    .text_color(rgb(tone.ink()))
                    .cursor_pointer()
                    .hover(|link| link.underline())
                    .tooltip(ferrite_ui::menu::tooltip("Open on GitHub"))
                    .map(|link| match stops.get(&PrStop::Number) {
                        Some(handle) => stop::focusable(link, handle, &number_semantics),
                        None => link,
                    })
                    .child(
                        gpui::canvas(move |at, _, _| number_at.set(Some(at)), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .child(SharedString::from(format!("#{number}")))
                    .child(icon(icons::EXTERNAL, ICON_SM, TEXT_2))
                    .on_click(move |_: &ClickEvent, _, cx| {
                        if let Some(url) = &url {
                            cx.open_url(url);
                        }
                    }),
            );
        let primary = if tone.settled() || !branch_pr {
            tone.chip().debug_selector(|| "pr-pill".into()).into_any_element()
        } else {
            self.pr_primary(target, tone, stops, cx)
        };
        let more_semantics = Semantics::button("More pull request actions");
        let face = match stops.get(&PrStop::More) {
            Some(handle) => stop::icon_stop(
                "pr-more",
                icons::ELLIPSIS,
                IconSize::Standard,
                handle,
                &more_semantics,
                cx,
            ),
            None => ferrite_ui::components::icon_button(
                "pr-more",
                icons::ELLIPSIS,
                IconSize::Standard,
                more_semantics.name.clone(),
                cx,
            ),
        };
        let press_more = cx.listener(move |_, _: &(), _, cx| cx.emit(PrEvent::More(target)));
        let more = more.button(face, "More", move |window, cx| press_more(&(), window, cx));
        div()
            .debug_selector(|| "pr-header".into())
            .bg(ferrite_ui::theme::TRANSPARENT)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S4))
            .border_b(px(HAIRLINE_W))
            .border_color(LINE)
            .child(crumbs)
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(S2))
                    .h(px(ROW))
                    .mr(px(S6))
                    .child(primary)
                    .child(more),
            )
    }

    /// An open PR's primary action: Merge, which asks once more before it
    /// hands off; a draft's, Ready for review. While an action is in
    /// flight on the PR, or the forge's reading rules Merge out, it is
    /// there but cannot be pressed (`pr_action_notice` says why).
    fn pr_primary(
        &self,
        target: PrTarget,
        tone: PrTone,
        stops: &HashMap<PrStop, FocusHandle>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        let (action, label) = self.primary(target, tone);
        let held = self.actions.pending(target)
            || self
                .reads
                .snapshot(target)
                .is_some_and(|pr| action.blocked_by(pr).is_some());
        let key = ferrite_ui::pointer::hover_key(&gpui::ElementId::from("pr-primary"));
        let semantics = Semantics::button(label);
        div()
            .id("pr-primary")
            .debug_selector(|| "pr-primary".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(CTL_SM))
            .px(px(S4))
            .rounded(px(R_CTL))
            .bg(SEL)
            .font_weight(W_LABEL)
            .text_color(rgb(if held { TEXT_2 } else { TEXT }))
            .when(!held, |button| button.hover_control(key).press_control())
            .map(|primary| match stops.get(&PrStop::Primary) {
                Some(handle) => stop::focusable(primary, handle, &semantics),
                None => primary,
            })
            .child(label)
            .when(!held, |button| {
                button.on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if action == PrAction::MergeNow && view.armed != Some(target) {
                        view.armed = Some(target);
                        cx.notify();
                        return;
                    }
                    view.armed = None;
                    cx.emit(PrEvent::Run(target, action));
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    /// What an action on `target`'s PR stands at, or what keeps Merge from
    /// it, in a line under the header: queued, running, failed with its
    /// retry, done. Merge armed says what it will merge with and what the
    /// panel does not know of it.
    pub fn pr_action_words(&self, target: PrTarget) -> Option<PrNotice> {
        use ferrite_ui::theme::*;
        let number = target.number;
        let notice = match self.actions.get(target) {
            Some(ActionState::Pending { action, stage, .. }) => {
                let what = match stage {
                    Stage::Handing => "handing it to the agent",
                    Stage::Queued(_) => "queued behind the agent's running turn",
                    Stage::Running => "the agent is on it",
                    Stage::Checking => "checking the PR",
                };
                (
                    format!("{} #{number}: {what}.", action.working()),
                    TEXT_2,
                    vec![("pr-action-dismiss", "Stop waiting", false)],
                )
            }
            Some(ActionState::Failed { action, error, .. }) => (
                format!("{} #{number} failed. {error}", action.working()),
                DANGER,
                vec![
                    ("pr-action-retry", "Retry", true),
                    ("pr-action-dismiss", "Dismiss", false),
                ],
            ),
            Some(ActionState::Done { action }) => (
                format!("{} #{number}.", action.done()),
                TEXT_2,
                vec![("pr-action-dismiss", "Dismiss", false)],
            ),
            None => {
                let pr = self.reads.snapshot(target)?;
                let (said, ink) = match (PrTone::of_snapshot(pr), pr.merge) {
                    (PrTone::Open, _) if self.armed == Some(target) => (
                        "Merges with the repository's default method. Your permission and the methods it allows are not read here.".to_string(),
                        TEXT_2,
                    ),
                    (PrTone::Open, _) => (PrAction::MergeNow.blocked_by(pr).map(|why| format!("Merge unavailable. {why}"))?, DANGER),
                    _ => return None,
                };
                (said, ink, Vec::new())
            }
        };
        Some(notice)
    }

    /// `pr_action_words`, drawn.
    fn pr_action_notice(&self, target: PrTarget, cx: &mut Context<Self>) -> Option<AnyElement> {
        use ferrite_ui::theme::*;
        let (said, ink, buttons) = self.pr_action_words(target)?;
        let buttons = buttons.into_iter().map(|(id, label, retry)| {
            let chip = text_button(id, ButtonKind::Plain, label, false, cx)
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if retry {
                        view.retry(target, cx);
                    } else {
                        view.dismiss(target, cx);
                    }
                }));
            // The leaving chip holds one width and the right edge, in
            // every state, so a second click on Retry never lands on the
            // Stop waiting that replaces it.
            if retry {
                chip
            } else {
                chip.w(px(PR_LEAVE_CHIP_W))
            }
        });
        Some(
            div()
                .debug_selector(|| "pr-action".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(S4))
                .px(px(S6))
                .py(px(S4))
                .border_b(px(HAIRLINE_W))
                .border_color(LINE)
                .text_color(rgb(ink))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(SharedString::from(said)),
                )
                .children(buttons)
                .into_any_element(),
        )
    }

    /// The views as a segmented group, the checks and comments after it.
    fn pr_views(
        &self,
        target: PrTarget,
        shown: PrTab,
        stops: &HashMap<PrStop, FocusHandle>,
        this: &WeakEntity<Self>,
    ) -> Div {
        use ferrite_ui::theme::*;
        let tabs = PrTab::ALL.into_iter();
        let segments = tabs.map(|tab| {
            let id = SharedString::from(format!("pr-tab-{}", tab.label()));
            let selector = id.to_string();
            let key = ferrite_ui::pointer::hover_key(&gpui::ElementId::from(id.clone()));
            let pressed = tab == shown;
            let semantics = Semantics::tab(tab.label(), pressed);
            let segment = div()
                .id(id)
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .h(px(CTL_SM))
                .px(px(S4))
                .rounded(px(R_CTL))
                .text_color(rgb(if pressed { TEXT } else { TEXT_2 }))
                .map(|segment| {
                    if pressed {
                        segment.bg(SEL)
                    } else {
                        segment.hover_raised(key)
                    }
                })
                .map(|segment| match stops.get(&PrStop::View(tab)) {
                    Some(handle) => stop::focusable(segment, handle, &semantics),
                    None => segment,
                })
                .child(tab.label())
                .on_click(on(this, move |view, _: &ClickEvent, _, cx| {
                    view.select(target, tab, pressed, cx);
                }));
            if tab != PrTab::Code {
                return segment.into_any_element();
            };
            // Code's diff is read as it comes near, not after the press:
            // the segment's own hover is its wash's, so a wrapper listens.
            div()
                .id("pr-tab-Code-near")
                .on_hover(on(this, move |_, hovered: &bool, _, cx| {
                    if *hovered {
                        cx.emit(PrEvent::EnsureCode(target));
                    }
                }))
                .child(segment)
                .into_any_element()
        });
        let snapshot = self.reads.snapshot(target);
        let checks = snapshot.and_then(checks_line).map(|(line, ink)| {
            div()
                .debug_selector(|| "pr-checks".into())
                .text_color(rgb(ink))
                .child(SharedString::from(line))
        });
        let comments = snapshot.filter(|pr| !pr.comments.is_empty()).map(|pr| {
            let count = pr.comments.len();
            div()
                .text_color(rgb(TEXT_2))
                .child(SharedString::from(format!(
                    "{count} comment{}",
                    if count == 1 { "" } else { "s" }
                )))
        });
        div()
            .debug_selector(|| "pr-views".into())
            .border_t(px(HAIRLINE_W))
            .border_color(LINE)
            .flex()
            // In the Panel's width the checks and the comments drop under
            // the views.
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(S4))
            .px(px(S6))
            .py(px(S4))
            .child(
                div()
                    .debug_selector(|| "pr-segments".into())
                    .flex()
                    .flex_shrink_0()
                    .gap(px(S1))
                    .p(px(S1))
                    .rounded(px(R_CARD))
                    .bg(HOVER)
                    .children(segments),
            )
            .child(div().flex_1())
            .children(checks)
            .children(comments)
    }

    /// `text` as the Markdown it is, in the reading size of a document.
    fn pr_prose(&self, id: String, text: &str) -> AnyElement {
        use ferrite_ui::theme::*;
        div()
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_TX))
            .child(ferrite_pane::rich::Markdown::new(
                id,
                text.to_string(),
                self.rich.clone(),
            ))
            .into_any_element()
    }

    /// Summary, as the prototype's PR tab reads a pull request: the
    /// description, then its checks and its comments as groups
    /// (`list_row::group_head`), their rows' words `S6` in as the
    /// description's are.
    fn pr_summary(
        &self,
        target: PrTarget,
        pr: &WirePr,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        let checks = (!pr.checks.is_empty()).then(|| {
            let passed = pr.checks.iter().filter(|check| check.status == WireCheckStatus::Success);
            let count = format!("{} of {}", passed.count(), pr.checks.len());
            pr_group("pr-checks-group", "Checks", count, check_rows(pr, cx))
        });
        let comments = (!pr.comments.is_empty()).then(|| {
            let rows = comment_rows(target, pr, this, cx);
            pr_group("pr-comments-group", "Comments", pr.comments.len().to_string(), rows)
        });
        pr_scroll("pr-summary")
            .px(px(S6 - S4))
            .when(!pr.body.is_empty(), |summary| {
                summary.child(
                    div()
                        .debug_selector(|| "pr-body".into())
                        .px(px(S4))
                        .child(self.pr_prose(format!("pr-body-{target:?}"), &pr.body)),
                )
            })
            .children(checks)
            .when(pr.more_checks(), |summary| {
                summary.child(div().px(px(S4)).child(pr_more(
                    "pr-more-checks",
                    "More checks than are shown. See all on the forge",
                    &pr.url,
                )))
            })
            .children(comments)
            .into_any_element()
    }

    /// Guide: the PR's latest review guide, or the way to ask for one (a
    /// Thread's own PR only: the PRs destination reads and does not ask).
    fn pr_guide(
        &self,
        target: PrTarget,
        branch: bool,
        pr: &WirePr,
        this: &WeakEntity<Self>,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        if let Some(text) = guide(pr) {
            return pr_scroll("pr-guide")
                .child(self.pr_prose(format!("pr-guide-{target:?}"), text))
                .into_any_element();
        }
        div()
            .debug_selector(|| "pr-guide-empty".into())
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(S4))
            .text_color(rgb(TEXT_2))
            .child("No review guide yet")
            .when(branch, |empty| {
                let working = matches!(
                    self.actions.get(target),
                    Some(ActionState::Pending {
                        action: PrAction::WriteGuide,
                        ..
                    })
                );
                empty.child(
                    div()
                        .id("pr-write-guide")
                        .debug_selector(|| "pr-write-guide".into())
                        .flex()
                        .items_center()
                        .h(px(CTL_SM))
                        .px(px(S4))
                        .rounded(px(R_CTL))
                        .bg(SEL)
                        .text_color(rgb(if working { TEXT_2 } else { TEXT }))
                        .when(!working, |button| {
                            button
                                .hover_control("pr-write-guide")
                                .press_control()
                                .on_click(on(this, move |_, _: &ClickEvent, _, cx| {
                                    cx.emit(PrEvent::Run(target, PrAction::WriteGuide));
                                }))
                        })
                        .child(if working {
                            "Writing guide\u{2026}"
                        } else {
                            "Write guide"
                        }),
                )
            })
            .into_any_element()
    }

    /// Timeline: the conversation as the forge's read lists it, newest
    /// first (T3's default order): each entry's code context, its
    /// resolved or outdated mark, and its replies beneath.
    fn pr_timeline(&self, target: PrTarget, pr: &WirePr) -> AnyElement {
        use ferrite_ui::theme::*;
        if pr.comments.is_empty() {
            return pr_note("No comments yet".into());
        }
        let entries = pr.comments.iter().enumerate().map(|(index, comment)| {
            let kind = match comment.kind {
                WirePrCommentKind::Review => "reviewed",
                WirePrCommentKind::Finding => "commented on",
                WirePrCommentKind::Comment | WirePrCommentKind::Unknown => "commented",
            };
            let what = match comment.kind {
                WirePrCommentKind::Finding => {
                    format!("{} {kind} {}", comment.author, comment.anchor)
                }
                _ => format!("{} {kind}", comment.author),
            };
            let verdict = comment.verdict.and_then(ferrite_ui::pull_request::review_verdict);
            let mark = |text: &'static str, ink: u32| {
                div()
                    .debug_selector(move || format!("pr-{}-{index}", text.to_lowercase()))
                    .flex_shrink_0()
                    .text_color(rgb(ink))
                    .child(text)
            };
            div()
                .id(SharedString::from(format!(
                    "pr-activity-{target:?}-{}",
                    comment
                        .id
                        .as_deref()
                        .map(str::to_string)
                        .unwrap_or_else(|| index.to_string())
                )))
                .debug_selector(move || format!("pr-comment-{index}"))
                .flex()
                .flex_col()
                .gap(px(S2))
                .py(px(S4))
                .border_b(px(HAIRLINE_W))
                .border_color(LINE)
                .child(
                    div()
                        .flex()
                        .gap(px(S4))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(W_LABEL)
                                .text_color(rgb(TEXT))
                                .child(SharedString::from(what)),
                        )
                        .when(comment.author_is_bot, |row| {
                            row.child(
                                div()
                                    .debug_selector(move || format!("pr-bot-{index}"))
                                    .text_size(px(T_SM))
                                    .text_color(rgb(TEXT_2))
                                    .child("bot"),
                            )
                        })
                        .children(verdict.map(|(text, ink)| {
                            div()
                                .debug_selector(move || format!("pr-verdict-{index}"))
                                .flex_shrink_0()
                                .text_color(rgb(ink))
                                .child(text)
                        }))
                        .when(comment.resolved, |head| head.child(mark("Resolved", OK)))
                        .when(comment.outdated, |head| {
                            head.child(mark("Outdated", TEXT_2))
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(rgb(TEXT_2))
                                .child(stamp_age(&comment.created_at)),
                        ),
                )
                .children(comment.snippet.as_ref().map(|snippet| {
                    div()
                        .debug_selector(move || format!("pr-snippet-{index}"))
                        .px(px(S4))
                        .py(px(S2))
                        .rounded(px(R_CTL))
                        .bg(SEL)
                        .font_family(FONT_CODE)
                        .font_weight(W_CODE)
                        .text_size(px(T_SM))
                        .text_color(rgb(TEXT_2))
                        .overflow_x_hidden()
                        .child(SharedString::from(snippet.clone()))
                }))
                .when(!comment.body.is_empty(), |entry| {
                    entry.child(
                        self.pr_prose(format!("pr-comment-{target:?}-{index}"), &comment.body),
                    )
                })
                .children(comment.replies.iter().enumerate().map(|(reply, said)| {
                    div()
                        .id(SharedString::from(format!(
                            "pr-reply-{target:?}-{}-{}",
                            comment.id.as_deref().unwrap_or("legacy"),
                            said.id
                                .as_deref()
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("{index}-{reply}"))
                        )))
                        .debug_selector(move || format!("pr-reply-{index}-{reply}"))
                        .flex()
                        .flex_col()
                        .ml(px(S5))
                        .pl(px(S5))
                        .border_l(px(HAIRLINE_W))
                        .border_color(LINE)
                        .child(
                            div()
                                .flex()
                                .gap(px(S4))
                                .text_color(rgb(TEXT_2))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(W_LABEL)
                                        .child(SharedString::from(format!(
                                            "{} replied",
                                            said.author
                                        ))),
                                )
                                .child(div().flex_shrink_0().child(stamp_age(&said.created_at))),
                        )
                        .child(
                            self.pr_prose(
                                format!("pr-reply-{target:?}-{index}-{reply}"),
                                &said.body,
                            ),
                        )
                }))
        });
        pr_scroll("pr-timeline")
            .children(entries)
            .when(pr.more_comments(), |timeline| {
                timeline.child(pr_more(
                    "pr-more-comments",
                    "Older comments are not shown. See all on the forge",
                    &pr.url,
                ))
            })
            .into_any_element()
    }
}

impl Render for PullRequestView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.inputs.read(&(), cx) {
            Some(inputs) => self.surface(inputs, cx),
            None => div().into_any_element(),
        }
    }
}

/// A read that failed: what went wrong and its way back, over the last
/// good content when there is any.
fn pr_failed(
    target: PrTarget,
    failure: &PrFailure,
    stale: bool,
    this: &WeakEntity<PullRequestView>,
    cx: &gpui::App,
) -> AnyElement {
    use ferrite_ui::theme::*;
    let said = if stale {
        format!(
            "{}. Showing the last read. {}",
            failure.headline(),
            failure.note
        )
    } else {
        failure.note.clone()
    };
    let retry = text_button("pr-retry", ButtonKind::Plain, "Retry", false, cx)
        .debug_selector(|| "pr-retry".into())
        .on_click(on(this, move |_, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(PrEvent::Read(target));
        }));
    div()
        .debug_selector(|| "pr-failed".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .px(px(S6))
        .py(px(S4))
        .border_b(px(HAIRLINE_W))
        .border_color(LINE)
        .text_color(rgb(DANGER))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(SharedString::from(said)),
        )
        .child(retry)
        .into_any_element()
}

/// A press or hover on the reader, made outside its own update, as
/// `cx.listener` makes one inside it: the PRs draw their detail with the
/// reader, and its presses still go to it.
fn on<E: ?Sized + 'static>(
    this: &WeakEntity<PullRequestView>,
    act: impl Fn(&mut PullRequestView, &E, &mut Window, &mut Context<PullRequestView>) + 'static,
) -> impl Fn(&E, &mut Window, &mut gpui::App) + 'static {
    let this = this.clone();
    move |event, window, cx| {
        this.update(cx, |view, cx| act(view, event, window, cx)).ok();
    }
}

/// One of Summary's groups, the prototype's: its head, then its rows `S1`
/// apart, `S4` under what stands before it.
fn pr_group(
    selector: &'static str,
    name: &'static str,
    count: String,
    rows: Vec<AnyElement>,
) -> Div {
    use ferrite_ui::theme::*;
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .gap(px(S1))
        .mt(px(S4))
        .child(group_head(name, count))
        .children(rows)
}

/// The checks as the prototype's PR tab rolls them up: each that has not
/// passed a row of its own over its state, first; then those that passed
/// as one row naming them over "All pass", or over how many when others
/// did not. A row opens its run on the forge, the passed row the PR's
/// checks there.
fn check_rows(pr: &WirePr, cx: &App) -> Vec<AnyElement> {
    use ferrite_ui::theme::*;
    let checks_page = format!("{}/checks", pr.url);
    let open = |url: String| move |_: &ClickEvent, _: &mut Window, cx: &mut App| cx.open_url(&url);
    let mut rows: Vec<AnyElement> = pr
        .checks
        .iter()
        .enumerate()
        .filter(|(_, check)| check.status != WireCheckStatus::Success)
        .map(|(index, check)| {
            let (mark, state) = match check.status {
                WireCheckStatus::Failure => (Some(Mark::Dot(DANGER)), "Failed"),
                WireCheckStatus::Running => (Some(Mark::Working), "Running"),
                WireCheckStatus::Pending => (Some(Mark::Working), "Waiting"),
                WireCheckStatus::Skipped => (None, "Skipped"),
                WireCheckStatus::Success | WireCheckStatus::Unknown => (None, "Unknown"),
            };
            let url = check.url.clone().unwrap_or_else(|| checks_page.clone());
            group_row(("pr-check", index), mark, check.name.clone(), state, cx)
                .debug_selector(move || format!("pr-check-{index}"))
                .on_click(open(url))
                .into_any_element()
        })
        .collect();
    let passed: Vec<&str> = pr
        .checks
        .iter()
        .filter(|check| check.status == WireCheckStatus::Success)
        .map(|check| check.name.as_str())
        .collect();
    if !passed.is_empty() {
        let meta = if rows.is_empty() {
            "All pass".to_string()
        } else {
            format!("{} pass", passed.len())
        };
        rows.push(
            group_row("pr-checks-passed", Some(Mark::Dot(OK)), passed.join(", "), meta, cx)
                .debug_selector(|| "pr-checks-passed".into())
                .on_click(open(checks_page))
                .into_any_element(),
        );
    }
    rows
}

/// The comments as the prototype's PR tab lists them: each its bubble,
/// its first line (a review with no words, its verdict) over who wrote
/// it and how long ago. A row opens Timeline, where it reads whole.
fn comment_rows(
    target: PrTarget,
    pr: &WirePr,
    this: &WeakEntity<PullRequestView>,
    cx: &App,
) -> Vec<AnyElement> {
    use ferrite_ui::theme::*;
    pr.comments
        .iter()
        .enumerate()
        .map(|(index, comment)| {
            let line = comment
                .body
                .lines()
                .find(|line| !line.trim().is_empty())
                .map(str::to_string)
                .or_else(|| {
                    let verdict = comment.verdict.and_then(ferrite_ui::pull_request::review_verdict);
                    verdict.map(|(text, _)| text.to_string())
                })
                .unwrap_or_else(|| comment.anchor.clone());
            let age = stamp_age(&comment.created_at);
            let meta = if age.is_empty() {
                comment.author.clone()
            } else {
                format!("{} \u{b7} {age}", comment.author)
            };
            group_row(
                ("pr-comment-row", index),
                Some(Mark::Icon(icons::MESSAGE_CIRCLE, TEXT_3)),
                line,
                meta,
                cx,
            )
            .debug_selector(move || format!("pr-comment-row-{index}"))
            .on_click(on(this, move |view, _: &ClickEvent, _, cx| {
                view.select(target, PrTab::Timeline, false, cx);
            }))
            .into_any_element()
        })
        .collect()
}

/// The way past a read's cap: `url`, the PR where the forge holds the rest.
fn pr_more(id: &'static str, said: &'static str, url: &str) -> AnyElement {
    use ferrite_ui::theme::*;
    let url = url.to_string();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .items_center()
        .gap(px(S2))
        .mt(px(S4))
        .cursor_pointer()
        .text_color(rgb(TEXT_2))
        .hover(|link| link.underline())
        .child(said)
        .child(icon(icons::EXTERNAL, ICON_SM, TEXT_2))
        .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
        .into_any_element()
}

/// A refresh over the last good content: it stays, a mark turns above it.
fn pr_refreshing() -> AnyElement {
    use ferrite_ui::theme::*;
    div()
        .debug_selector(|| "pr-refreshing".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .px(px(S6))
        .py(px(S4))
        .border_b(px(HAIRLINE_W))
        .border_color(LINE)
        .text_color(rgb(TEXT_2))
        .child(ferrite_ui::components::working_mark(
            ICON_SM,
            TEXT_2,
        ))
        .child("Refreshing\u{2026}")
        .into_any_element()
}

/// What a PR's notice strip says: its words, their ink, and its chips as
/// (selector, label, whether it retries).
type PrNotice = (String, u32, Vec<(&'static str, &'static str, bool)>);

/// The width of the chip that dismisses a notice, whatever it is called.
const PR_LEAVE_CHIP_W: f32 = 112.;

/// The PR over every view, headed as the prototype's PR tab heads it: its
/// title 13/500, its branches `INSET_XS` under it in code at `T_SM` in
/// `TEXT_3` with its files and lines changed at their end, then who opened
/// it, when it last changed, and the command that checks it out.
fn pr_identity(pr: &WirePr) -> Div {
    use ferrite_ui::theme::*;
    let author = pr.author.as_ref().map(|author| {
        div()
            .debug_selector(|| "pr-author".into())
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .size(px(ICON_LG))
                    .rounded_full()
                    .bg(SEL)
                    .children(pr.author_avatar_url.as_ref().map(|url| {
                        gpui::img(SharedString::from(url.clone()))
                            .size(px(ICON_LG))
                            .rounded_full()
                    })),
            )
            .child(SharedString::from(author.clone()))
    });
    let updated = pr.updated_at.as_ref().map(|stamp| {
        let age = stamp_age(stamp);
        let label = if !age.is_empty() {
            format!("{age} ago")
        } else if ferrite_core::clock::parse_stamp(stamp).is_some() {
            "just now".into()
        } else {
            stamp.clone()
        };
        div()
            .debug_selector(|| "pr-updated".into())
            .child(SharedString::from(format!("updated {label}")))
    });
    let files = pr.changed_files.map(|count| {
        div()
            .debug_selector(|| "pr-files".into())
            .flex()
            .items_center()
            .gap(px(S3))
            .child(icon(icons::DIFF, ICON, TEXT_3))
            .child(SharedString::from(format!(
                "{count} {}",
                if count == 1 { "file" } else { "files" }
            )))
    });
    div()
        .debug_selector(|| "pr-identity".into())
        .flex_shrink_0()
        .min_w_0()
        .px(px(S6))
        .pt(px(S2))
        .pb(px(S6))
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .text_color(rgb(TEXT_3))
        .child(
            div()
                .debug_selector(|| "pr-title".into())
                .truncate()
                .text_size(px(T_MD))
                .line_height(px(LH_MD))
                .font_weight(W_LABEL)
                .text_color(rgb(TEXT))
                .child(SharedString::from(pr.title.clone())),
        )
        // Both rows wrap: in the Panel's width the counts and the checkout
        // command drop under the branch and the author, nothing is cut.
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(S4))
                .mt(px(INSET_XS))
                .child(
                    div()
                        .flex()
                        .flex_grow_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(S3))
                        .font_family(FONT_CODE)
                        .child(div().truncate().child(SharedString::from(pr.base.clone())))
                        .child("←")
                        .child(pr_copyable(
                            "pr-copy-head",
                            pr.head.clone(),
                            "Copy branch name",
                        )),
                )
                // The counts wrap as one.
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(S4))
                        .children(files)
                        .children(pr.additions.map(|count| {
                            tabular(div())
                                .debug_selector(|| "pr-additions".into())
                                .text_color(rgb(OK))
                                .child(SharedString::from(format!("+{count}")))
                        }))
                        .children(pr.deletions.map(|count| {
                            tabular(div())
                                .debug_selector(|| "pr-deletions".into())
                                .text_color(rgb(DANGER))
                                .child(SharedString::from(format!("−{count}")))
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(S4))
                .min_h(px(CTL_XS))
                .mt(px(S4))
                .children(author)
                .when(pr.author.is_some() && pr.updated_at.is_some(), |row| {
                    row.child("·")
                })
                .children(updated)
                .child(div().flex_1())
                .children(pr.url.contains("/pull/").then(|| {
                    pr_copyable(
                        "pr-copy-checkout",
                        format!("gh pr checkout {}", pr.number),
                        "Copy checkout command",
                    )
                })),
        )
}

fn pr_copyable(id: &'static str, text: String, tooltip: &'static str) -> gpui::Stateful<Div> {
    let value = text.clone();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .min_w_0()
        .truncate()
        .font_family(ferrite_ui::theme::FONT_CODE)
        .cursor_pointer()
        .tooltip(ferrite_ui::menu::tooltip(tooltip))
        .hover(|copy| copy.text_color(rgb(ferrite_ui::theme::TEXT)))
        .child(SharedString::from(text))
        .on_click(move |_: &ClickEvent, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(value.clone()))
        })
}

fn pr_note(note: SharedString) -> AnyElement {
    use ferrite_ui::theme::*;
    div()
        .debug_selector(|| "pr-note".into())
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .text_size(px(T_MD))
        .text_color(rgb(TEXT_2))
        .child(note)
        .into_any_element()
}

/// A view's own scroll, wrapping its prose.
fn pr_scroll(selector: &'static str) -> gpui::Stateful<Div> {
    use ferrite_ui::theme::*;
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(S6))
        .py(px(S5))
        .whitespace_normal()
        .text_color(rgb(TEXT))
}

#[cfg(test)]
mod tests;

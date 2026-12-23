//! The window's half of a PR action: the copy, the composer, `gh` on the
//! Thread's machine and the hand-off to its agent are the window's, and the
//! reader (`ferrite_prs::pull_request::action`) follows what each became.

use ferrite_core::protocol::WireCheck;
use ferrite_core::pull_request::{PrSource, PrTarget, PrWrite};
#[cfg(feature = "visual-reference")]
use ferrite_core::pull_request::MergeMethod;
use ferrite_prs::pull_request::action::Stage;
#[cfg(feature = "visual-reference")]
use ferrite_prs::pull_request::action::{ActionState, Retry};
use ferrite_prs::pull_request::{check_prompt, PrAction, PrAsk, Spot};
use gpui::ClipboardItem;
use std::sync::mpsc::Receiver;

use crate::cockpit::{CockpitView, Handoff};
use gpui::Context;

#[cfg(feature = "visual-reference")]
const SQUASH: PrAction = PrAction::Merge {
    method: MergeMethod::Squash,
    auto: false,
};

impl CockpitView {
    /// A row of the `⋯`, the primary action or a view's button, on
    /// `target`'s PR: copy, add it to the current composer, have `gh` do it,
    /// or ask the Thread's agent, queued behind a running turn, and follow
    /// what comes of it.
    pub(in crate::cockpit) fn run_pr_action(
        &mut self,
        target: PrTarget,
        action: PrAction,
        cx: &mut Context<Self>,
    ) {
        let PrSource::Thread(thread) = target.source else {
            return;
        };
        let Some(pr) = self.pull_request.read(cx).snapshot(target).cloned() else {
            return;
        };
        match action {
            PrAction::CopyLink => cx.write_to_clipboard(ClipboardItem::new_string(pr.url)),
            PrAction::CopyBranch => cx.write_to_clipboard(ClipboardItem::new_string(pr.head)),
            PrAction::Ask => {
                let Some(index) = self.pane_for(thread) else {
                    return;
                };
                self.panes[index].composer(cx).update(cx, |composer, cx| {
                    let context = format!(
                        "About pull request #{}: {}\n{}\n\n",
                        pr.number, pr.title, pr.url
                    );
                    let draft = composer.text();
                    let text = if draft.is_empty() {
                        context
                    } else {
                        format!("{draft}\n\n{context}")
                    };
                    composer.set(text, cx);
                });
                cx.notify();
            }
            _ => {
                if !self
                    .pull_request
                    .update(cx, |reader, cx| reader.may_act(target, action, &pr, cx))
                {
                    return;
                }
                if let Some(write) = action.write(&pr) {
                    let answer = self.write_pr(target, &pr.url, write, cx);
                    self.pull_request
                        .update(cx, |reader, cx| reader.writing(target, action, answer, cx));
                    return;
                }
                let Some(prompt) = action.prompt(&pr) else {
                    return;
                };
                self.pull_request
                    .update(cx, |reader, cx| reader.handing(target, action, prompt.clone(), cx));
                self.hand_off(target, thread, action, prompt, cx);
            }
        }
        cx.notify();
    }

    /// Ask `thread`'s agent for `action`, begun already, as `prompt`.
    fn hand_off(
        &mut self,
        target: PrTarget,
        thread: ferrite_core::ThreadKey,
        action: PrAction,
        prompt: String,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.pane_for(thread) else {
            let closed = Err("Its Thread is not open.".into());
            self.pull_request
                .update(cx, |reader, cx| reader.handed(target, action, closed, cx));
            return;
        };
        self.send_again_then(
            index,
            thread,
            prompt.clone(),
            move |view, handoff, cx| {
                let handed = handoff.map(|handoff| match handoff {
                    Handoff::Sent => Stage::Running,
                    Handoff::Queued => {
                        let open = view.cockpit.read(cx).thread(thread);
                        Stage::queued_in(open.as_ref(), &prompt)
                    }
                });
                view.pull_request
                    .update(cx, |reader, cx| reader.handed(target, action, handed, cx));
            },
            cx,
        );
    }

    /// Fix on a failed `check`: its log read where the Thread runs, then the
    /// agent asked with it, or with why there is none.
    pub(super) fn fix_check(&mut self, target: PrTarget, check: WireCheck, cx: &mut Context<Self>) {
        let PrSource::Thread(thread) = target.source else {
            return;
        };
        let action = PrAction::FixCheck;
        let Some(pr) = self.pull_request.read(cx).snapshot(target).cloned() else {
            return;
        };
        let may = self
            .pull_request
            .update(cx, |reader, cx| reader.may_act(target, action, &pr, cx));
        let Some(path) = self.pr_source_path(target.source, cx).filter(|_| may) else {
            return;
        };
        self.pull_request
            .update(cx, |reader, cx| reader.handing(target, action, String::new(), cx));
        let log = self.cockpit.update(cx, |cockpit, _| {
            // Another service names its own page: `gh` is sent nowhere but
            // to the PR's repository.
            let home = pr.url.split_once("/pull/").map(|(repository, _)| format!("{repository}/"));
            let url = check.url.as_deref().filter(|url| home.is_some_and(|home| url.starts_with(&home)));
            let url = url.unwrap_or_default();
            cockpit.check_log(thread.machine(), &path, url)
        });
        cx.spawn(async move |this, cx| {
            let log = ferrite_ui::answer::answered(log, cx).await.map_err(|error| error.to_string());
            let log = log.as_deref().map_err(String::as_str);
            let prompt = check_prompt(&pr, &check, log);
            this.update(cx, |view, cx| {
                // Given up on while the log was read.
                if !view.pull_request.read(cx).awaits(target, action) {
                    return;
                }
                view.pull_request.update(cx, |reader, _| reader.worded(target, &prompt));
                view.hand_off(target, thread, action, prompt, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Have `gh` do `write` to `target`'s PR, the one at `url`, on the
    /// machine its Thread runs on.
    fn write_pr(
        &mut self,
        target: PrTarget,
        url: &str,
        write: PrWrite,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Receiver<std::io::Result<()>>> {
        let Some(path) = self.pr_source_path(target.source, cx) else {
            return Err(std::io::Error::other("Its Thread has no checkout."));
        };
        self.cockpit.update(cx, |cockpit, _| {
            cockpit.write_pull_request(target.source.machine(), &path, url, write)
        })
    }

    /// Words for `target`'s PR, or a thread of it resolved.
    pub(super) fn send_pr_words(&mut self, target: PrTarget, spot: Spot, write: PrWrite, cx: &mut Context<Self>) {
        let url = self.pull_request.read(cx).snapshot(target).map(|pr| pr.url.clone()).unwrap_or_default();
        let answer = self.write_pr(target, &url, write, cx);
        self.pull_request
            .update(cx, |reader, cx| reader.sending(target, spot, answer, cx));
    }

    /// `gh` answered: the PR is read again, whole and for the nav.
    pub(super) fn pr_written(&mut self, target: PrTarget, cx: &mut Context<Self>) {
        if let PrSource::Thread(thread) = target.source {
            self.check_pr(thread, true, cx);
        }
        if !self.pull_request.read(cx).reading(target) {
            self.read_pr_snapshot(target, PrAsk::Again, cx);
        }
    }

    /// `thread` streamed: its pending actions move on, and a turn that
    /// `settled` has its PR read back.
    pub(in crate::cockpit) fn advance_pr_actions(
        &mut self,
        thread: ferrite_core::ThreadKey,
        settled: bool,
        cx: &mut Context<Self>,
    ) {
        // The model is lent, not written: the reader reads the Thread under
        // its own update.
        let checking = self.cockpit.update(cx, |model, cx| {
            let open = model.thread(thread);
            self.pull_request
                .update(cx, |reader, cx| reader.advance(thread, open.as_ref(), settled, cx))
        });
        if checking.is_empty() {
            return;
        }
        for (target, _) in &checking {
            self.read_pr_snapshot(*target, PrAsk::Again, cx);
        }
        self.pull_request
            .update(cx, |reader, cx| reader.unread_are_done(&checking, cx));
    }

    /// A fixture world's merge of `thread`'s PR #`number`, caught mid-flight.
    #[cfg(feature = "visual-reference")]
    pub(crate) fn fixture_pr_merge_running(
        &mut self,
        thread: ferrite_core::ThreadKey,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        let target = PrTarget::thread(thread, number);
        let running = ActionState::Pending {
            action: SQUASH,
            stage: Stage::Writing,
            prompt: String::new(),
        };
        self.pull_request
            .update(cx, |reader, _| reader.hold_action(target, running));
    }

    /// As [`Self::fixture_pr_merge_running`], after `gh` refused it.
    #[cfg(feature = "visual-reference")]
    pub(crate) fn fixture_pr_merge_failed(
        &mut self,
        thread: ferrite_core::ThreadKey,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        let target = PrTarget::thread(thread, number);
        let error = "GraphQL: At least 1 approving review is required by reviewers with write access. (mergePullRequest)".into();
        let failed = ActionState::Failed {
            action: SQUASH,
            error,
            retry: Retry::Action,
        };
        self.pull_request
            .update(cx, |reader, _| reader.hold_action(target, failed));
    }
}

//! When the window asks `gh` for a Thread's PR on its own: as the Thread
//! is focused, each time its work may have moved its git or forge state
//! (`Transcript::published`, HD27), and while the PR in view moves with
//! nothing done here: its checks run, or its Code shows, whose head a push
//! from anywhere moves.
//!
//! Only the root's pump writes what it remembers, and only the root asks,
//! so it is a plain struct on the root (ADR 0041). The reading itself is
//! the Facts' (`ask_pr`, `pr_answered`).

use std::time::Instant;

use ferrite_core::pull_request::{PrSource, PrTarget};
use ferrite_prs::pull_request::PrAsk;
use ferrite_tools::changes::Diff;

use super::*;
use crate::pr::AUTO_EVERY;

#[derive(Default)]
pub(super) struct PrReads {
    /// The Thread the pump last saw focused: focusing another asks for its
    /// PR.
    focus: Option<ThreadKey>,
    /// Each Thread's `Transcript::published` as last seen: when it moves,
    /// its PR is read again at once.
    published: std::collections::HashMap<ThreadKey, u64>,
    /// The PR in view that is read again now and then, and when it came to
    /// be or was last read for it.
    polled: Option<(PrTarget, Instant)>,
    /// The shown PR, when last seen with its checks running.
    running: Option<PrTarget>,
    /// The PR reads `check_pr` would have sent `gh`: (Thread, manual).
    #[cfg(test)]
    pub(crate) asked: Vec<(ThreadKey, bool)>,
}

impl PrReads {
    /// `focused` is the Thread focused now: it, when it is not the one last
    /// seen.
    fn focus_moved(&mut self, focused: Option<ThreadKey>) -> Option<ThreadKey> {
        if focused == self.focus {
            return None;
        }
        self.focus = focused;
        focused
    }

    /// `thread`'s work has published `count` times: whether that moved
    /// since it was last seen. First sight only notes the count.
    fn published_moved(&mut self, thread: ThreadKey, count: u64) -> bool {
        self.published
            .insert(thread, count)
            .is_some_and(|seen| seen != count)
    }

    /// `polled` is the PR in view to be read now and then, at `now`: whether
    /// it is due, `AUTO_EVERY` since it came to be or was last due.
    fn poll_due(&mut self, polled: Option<PrTarget>, now: Instant) -> bool {
        let since = self.polled.filter(|(target, _)| Some(*target) == polled).map(|(_, at)| at);
        let due = since.is_some_and(|at| now.saturating_duration_since(at) >= AUTO_EVERY);
        if due || since.is_none() {
            self.polled = polled.map(|target| (target, now));
        }
        due
    }

    /// Forget every Thread `keep` lets go.
    pub(super) fn retain_threads(&mut self, keep: impl Fn(ThreadKey) -> bool) {
        self.published.retain(|thread, _| keep(*thread));
    }

    /// Whether it holds anything of `thread`'s.
    #[cfg(test)]
    pub(super) fn holds(&self, thread: ThreadKey) -> bool {
        self.published.contains_key(&thread)
    }
}

impl CockpitView {
    /// The pump's pacing: the Thread focused since the last frame, and each
    /// whose work published since, have their PR read, and the PR in view
    /// now and then.
    pub(super) fn pace_pr_reads(&mut self, cx: &mut Context<Self>) {
        self.refresh_published(cx);
        if let Some(thread) = self.pr_reads.focus_moved(self.board_thread(cx)) {
            self.check_pr(thread, false, cx);
        }
        self.poll_shown_pr(cx);
    }

    /// The PR in view is read again now and then while its Code shows, so
    /// that its diff follows its head (`ensure_diff`), and while its checks
    /// run. A diff that could not be read is tried again with it. As the
    /// checks end, the nav's reading of the PR is asked for too.
    fn poll_shown_pr(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown_pr(cx);
        let running = shown.filter(|target| self.pull_request.read(cx).checks_run(*target));
        let ran = std::mem::replace(&mut self.pr_reads.running, running);
        if let Some(target) = ran.filter(|_| running.is_none() && ran == shown) {
            if let PrSource::Thread(thread) = target.source {
                self.check_pr(thread, false, cx);
            }
        }
        let code = self.shown_code(cx);
        let polled = code.or(running);
        let now = cx.background_executor().now();
        let Some(target) = polled.filter(|_| self.pr_reads.poll_due(polled, now)) else {
            return;
        };
        self.read_pr_snapshot(target, PrAsk::Quietly, cx);
        let diff = Diff::PullRequest(target);
        if code.is_some() && self.tools.changes.read(cx).failed(diff) {
            self.read_diff(diff, true, cx);
        }
    }

    /// Ask `gh` for the Thread's PR where its checkout is
    /// (`Cockpit::pull_request`, on a machine its Server): at once when
    /// `manual`, else at most once per `pr::AUTO_EVERY`. The row's symbol
    /// turns until the answer lands. A manual ask reads the open PR tab
    /// again too: its checks and conversation move without the reading.
    pub(crate) fn check_pr(&mut self, thread: ThreadKey, manual: bool, cx: &mut Context<Self>) {
        if manual {
            self.refresh_pr_tab(thread, cx);
        }
        self.ask_branch_pr(thread, manual, cx);
    }

    /// `check_pr` without the tab.
    pub(super) fn ask_branch_pr(&mut self, thread: ThreadKey, manual: bool, cx: &mut Context<Self>) {
        let Some(path) = self.thread_path(thread, cx) else {
            return;
        };
        if !self
            .facts
            .ask_pr(thread, cx.background_executor().now(), manual)
        {
            return;
        }
        self.notify_part(parts::Part::Nav, cx);
        #[cfg(test)]
        self.pr_reads.asked.push((thread, manual));
        // Tests and captures never run `gh`: only a fixture world's forge
        // answers them (`Cockpit::fixture_forge`); a test reads what was
        // asked.
        if !super::reads_forge(self.cockpit.read(cx), &path) {
            return;
        }
        let answer = self
            .cockpit
            .update(cx, |cockpit, _| cockpit.pull_request(thread.machine(), &path));
        cx.spawn(async move |this, cx| {
            let read = ferrite_ui::answer::answered(answer, cx).await;
            this.update(cx, |view, cx| match read {
                Ok(reading) => view.pr_landed(thread, reading, cx),
                Err(_) => {
                    view.facts.pr_unanswered(thread);
                    view.notify_part(parts::Part::Nav, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// A Thread whose work may have moved its git or forge state since the
    /// last frame — a commit, a push, a PR, background work handed back
    /// (`Transcript::published`): its PR is read again at once, so Changes
    /// follows (HD27). First sight only notes the count: opening a Thread
    /// asks already.
    fn refresh_published(&mut self, cx: &mut Context<Self>) {
        let moved: Vec<ThreadKey> = self
            .cockpit
            .read(cx)
            .threads()
            .into_iter()
            .filter(|thread| {
                let Some(count) = self
                    .cockpit
                    .read(cx)
                    .thread(*thread)
                    .map(|open| open.transcript().published())
                else {
                    return false;
                };
                self.pr_reads.published_moved(*thread, count)
            })
            .collect();
        for thread in moved {
            self.check_pr(thread, true, cx);
        }
    }

    /// Adopt what `gh` said about the Thread's PR.
    pub(super) fn pr_landed(
        &mut self,
        thread: ThreadKey,
        reading: Option<ferrite_core::pull_request::PullRequest>,
        cx: &mut Context<Self>,
    ) {
        if self.facts.pr_answered(thread, reading) {
            self.notify_part(parts::Part::Nav, cx);
            self.pr_reading_changed(thread, cx);
        }
    }
}

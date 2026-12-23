//! A Thread's pull request: the PR of the branch its checkout is on, read
//! by `gh` where the checkout is (`Cockpit::pull_request`), which the
//! palette's PR actions open. The behaviour matches herdr-plugin-gh-pr's
//! README; none of its code is used (it carries no license).
//!
//! A reading is asked for when the operator focuses a Thread and when a
//! Thread's worktree opens, at most once per `AUTO_EVERY`; the `refresh PR
//! status` action asks at once. With no PR there is no reading. A read that
//! failed (no `gh`, no network, no login) is never an error, and keeps what
//! was known.

use std::time::{Duration, Instant};

use ferrite_core::pull_request::PullRequest;
use gpui::SharedString;

/// The least time between two automatic readings of one Thread's PR.
pub const AUTO_EVERY: Duration = Duration::from_secs(30);

/// One Thread's PR: the last reading, and whether another is on its way.
#[derive(Debug, Default)]
pub struct PrReading {
    /// What `gh` last said; `None` for no PR (or when it was never asked).
    pub reading: Option<PullRequest>,
    /// The branch the checkout was on when it said so.
    branch: Option<SharedString>,
    pub(crate) checking: bool,
    asked: Option<Instant>,
}

impl PrReading {
    /// Whether to ask `gh` now, marking the ask when so. A manual refresh
    /// always asks; an automatic one waits out `AUTO_EVERY` since the last
    /// ask. Never while an answer is still on its way.
    pub fn ask(&mut self, now: Instant, manual: bool) -> bool {
        let recent = self
            .asked
            .is_some_and(|asked| now.saturating_duration_since(asked) < AUTO_EVERY);
        if self.checking || (recent && !manual) {
            return false;
        }
        self.checking = true;
        self.asked = Some(now);
        true
    }

    /// Adopt an answer, for a checkout on `branch`. Whether the reading
    /// moved.
    pub fn answered(&mut self, reading: Option<PullRequest>, branch: Option<SharedString>) -> bool {
        let moved = self.checking || self.reading != reading;
        self.checking = false;
        self.reading = reading;
        self.branch = branch;
        moved
    }

    /// The ask failed: a PR that could not be read is not a PR that is
    /// gone, so what was known stays while the checkout is on its `branch`.
    pub fn unanswered(&mut self, branch: Option<&SharedString>) {
        self.checking = false;
        if self.branch.is_some() && self.branch.as_ref() != branch {
            self.reading = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::pull_request::{CheckState, PrState};

    fn pr(state: PrState, checks: Option<CheckState>) -> PullRequest {
        PullRequest {
            number: 123,
            state,
            draft: false,
            url: None,
            title: None,
            checks,
            runs: Vec::new(),
            conflicting: false,
        }
    }

    /// A reading lands and moves it; one on its way still counts
    /// as moved when `gh` then says nothing.
    #[test]
    fn an_answer_moves_the_reading() {
        let now = Instant::now();
        let mut paced = PrReading::default();
        assert!(paced.ask(now, false));
        assert!(paced.answered(Some(pr(PrState::Open, Some(CheckState::Passing))), None));
        assert_eq!(paced.reading.as_ref().map(|pr| pr.number), Some(123));
        assert!(paced.ask(now + AUTO_EVERY, false));
        assert!(paced.answered(None, None), "gh had nothing to say");
        assert!(paced.reading.is_none());
    }

    /// A read that failed keeps the PR that was known, until the checkout
    /// is on another branch.
    #[test]
    fn a_failed_read_keeps_the_reading_on_its_branch() {
        let now = Instant::now();
        let mut paced = PrReading::default();
        let fix = SharedString::from("fix");
        assert!(paced.ask(now, false));
        paced.answered(Some(pr(PrState::Open, None)), Some(fix.clone()));
        assert!(paced.ask(now, true));
        paced.unanswered(Some(&fix));
        assert!(paced.reading.is_some());
        assert!(paced.ask(now, true), "the failed ask is over");
        paced.unanswered(Some(&"other".into()));
        assert!(paced.reading.is_none(), "another branch's PR");
    }

    /// Automatic readings wait out thirty seconds per Thread; a manual one
    /// never waits, and nothing asks twice at once.
    #[test]
    fn automatic_readings_are_paced_and_manual_ones_are_not() {
        let now = Instant::now();
        let mut paced = PrReading::default();
        assert!(paced.ask(now, false));
        assert!(!paced.ask(now, true), "one answer out at a time");
        paced.answered(None, None);
        assert!(!paced.ask(now + AUTO_EVERY / 2, false));
        assert!(paced.ask(now + AUTO_EVERY / 2, true));
        paced.answered(None, None);
        assert!(!paced.ask(now + AUTO_EVERY, false), "the manual ask counts");
        assert!(paced.ask(now + AUTO_EVERY / 2 + AUTO_EVERY, false));
    }
}

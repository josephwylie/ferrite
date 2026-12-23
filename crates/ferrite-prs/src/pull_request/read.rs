//! What each PR tab knows of its pull request, and which forge answer may
//! change it.
//!
//! A read belongs to one target: a PR number in a repository, which a
//! Thread's checkout names (`LinkTarget::PullRequest`) or a Project does (the
//! PRs destination, whatever is checked out). Each target keeps its
//! last good snapshot beside the state of its newest read, so a refresh or a
//! failure never takes the snapshot away, and an answer lands only if it
//! carries the request that is still out for its target (the pattern of
//! Changes' `generation`, held per target, not app-wide).

use std::collections::HashMap;

use gpui::SharedString;

use ferrite_core::protocol::{WirePr, WirePrState, WirePrUnread};
use ferrite_core::pull_request::PrTarget;

/// Why the newest read brought no snapshot, and how to say it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrFailure {
    pub kind: WirePrUnread,
    pub note: String,
}

/// How long ago a forge's ISO stamp was, in the nav's shorthand (`2h`, `3d`).
/// Empty under a minute and for a stamp that does not parse: no age is invented.
pub(crate) fn stamp_age(stamp: &str) -> SharedString {
    ferrite_core::clock::parse_stamp(stamp).map_or_else(SharedString::default, |at| {
        ferrite_ui::age::since_label(at, ferrite_core::clock::system_time())
    })
}

/// What a failed read says over the last good one. Its note says it again in
/// the CLI's words, so that is for a tooltip.
pub(crate) fn over_last_read(headline: &str) -> SharedString {
    format!("{headline}. Showing the last read.").into()
}

impl PrFailure {
    /// The headline for a failed read of the PR list, not of one PR.
    pub(crate) fn list_headline(&self) -> &'static str {
        match self.kind {
            WirePrUnread::Failed => "Could not list pull requests",
            _ => self.headline(),
        }
    }

    pub(crate) fn headline(&self) -> &'static str {
        match self.kind {
            WirePrUnread::NoCli => "Needs the forge CLI",
            WirePrUnread::TimedOut => "The forge did not answer",
            WirePrUnread::RateLimited => "Rate limit reached",
            WirePrUnread::Offline => "Cannot reach the forge",
            WirePrUnread::Failed => "Could not read this PR",
        }
    }
}

/// Why a PR is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrAsk {
    /// It is shown: read unless it has been, or a read is out.
    Once,
    /// The operator asked, or it is known to have moved.
    Again,
    /// It may have moved, or a failed read may now be answered: an open or
    /// unread PR is read with nothing said of it, and a failure leaves what
    /// is shown standing.
    Quietly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// A read is out; `request` is the one answer that may land.
    Reading {
        request: u64,
    },
    /// As `Reading`, for a `PrAsk::Quietly`: the failure of the read before
    /// it, still shown.
    Looking {
        request: u64,
        failed: Option<PrFailure>,
    },
    Settled,
    Failed(PrFailure),
}

/// What a forge answer says of the target.
pub(crate) enum Answer {
    Read(Box<WirePr>),
    /// The read failed; whatever was known still stands.
    Failed(PrFailure),
    /// The forge says there is no such PR (not a failure to ask): nothing
    /// known of it stands.
    Gone(PrFailure),
}

#[derive(Debug)]
pub(crate) struct PrRead {
    /// The last good snapshot, kept through a refresh and a failed one.
    pub snapshot: Option<WirePr>,
    pub status: Status,
}

impl PrRead {
    pub(crate) fn reading(&self) -> bool {
        matches!(self.status, Status::Reading { .. })
    }

    pub(crate) fn failure(&self) -> Option<&PrFailure> {
        match &self.status {
            Status::Failed(failure) | Status::Looking { failed: Some(failure), .. } => Some(failure),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct PrReads {
    reads: HashMap<PrTarget, PrRead>,
    issued: u64,
}

impl PrReads {
    pub(crate) fn get(&self, target: PrTarget) -> Option<&PrRead> {
        self.reads.get(&target)
    }

    /// The snapshot of `target`, once read.
    pub(crate) fn snapshot(&self, target: PrTarget) -> Option<&WirePr> {
        self.get(target)?.snapshot.as_ref()
    }

    /// The request to make for `target`, or `None` when `ask` leaves it as it
    /// is. `Again` asks even with a read out, which that read's answer then
    /// no longer matches. A new request clears the failure the last one left:
    /// the retry shows at once.
    pub(crate) fn begin(&mut self, target: PrTarget, ask: PrAsk) -> Option<u64> {
        let read = self.reads.get_mut(&target);
        let request = self.issued + 1;
        match (ask, read) {
            (PrAsk::Once, Some(_)) => return None,
            (PrAsk::Quietly, read) => {
                let over = |pr: &WirePr| pr.state != WirePrState::Open;
                let read = read.filter(|read| !read.snapshot.as_ref().is_some_and(over))?;
                let failed = match &read.status {
                    Status::Settled => None,
                    Status::Failed(failure) => Some(failure.clone()),
                    Status::Reading { .. } | Status::Looking { .. } => return None,
                };
                read.status = Status::Looking { request, failed };
                self.issued = request;
                return Some(request);
            }
            _ => {}
        }
        self.issued = request;
        self.reads
            .entry(target)
            .and_modify(|read| read.status = Status::Reading { request })
            .or_insert(PrRead {
                snapshot: None,
                status: Status::Reading { request },
            });
        Some(request)
    }

    /// Adopt an answer, if `request` is still the one `target` waits on: a
    /// target forgotten meanwhile, or asked again, has none to adopt.
    pub(crate) fn finish(&mut self, target: PrTarget, request: u64, answer: Answer) -> bool {
        let Some(read) = self.reads.get_mut(&target) else {
            return false;
        };
        let shown = match &read.status {
            Status::Looking { request: out, failed } if *out == request => Some(failed.clone()),
            Status::Reading { request: out } if *out == request => None,
            _ => return false,
        };
        match (answer, shown) {
            (Answer::Failed(_), Some(failed)) => read.status = failed.map_or(Status::Settled, Status::Failed),
            (Answer::Read(pr), _) => {
                read.snapshot = Some(*pr);
                read.status = Status::Settled;
            }
            (Answer::Failed(failure), None) => read.status = Status::Failed(failure),
            (Answer::Gone(failure), _) => {
                read.snapshot = None;
                read.status = Status::Failed(failure);
            }
        }
        true
    }

    /// `target` read as `pr`, as a fixture world has it.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn install(&mut self, target: PrTarget, pr: WirePr) {
        self.reads.insert(
            target,
            PrRead {
                snapshot: Some(pr),
                status: Status::Settled,
            },
        );
    }

    pub(crate) fn forget(&mut self, target: PrTarget) {
        self.reads.remove(&target);
    }

    /// Keep only the targets `keep` holds to.
    pub(crate) fn retain(&mut self, keep: impl Fn(&PrTarget) -> bool) {
        self.reads.retain(|target, _| keep(target));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn held_for_test(&self, thread: ferrite_core::ThreadKey) -> usize {
        use ferrite_core::pull_request::PrSource;
        self.reads.keys().filter(|target| target.source == PrSource::Thread(thread)).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::ThreadKey;

    fn target(number: u64) -> PrTarget {
        PrTarget::thread(ThreadKey::fixture(0, 1), number)
    }

    fn failure(kind: WirePrUnread) -> PrFailure {
        PrFailure {
            kind,
            note: "why".into(),
        }
    }

    #[test]
    fn a_passive_read_asks_once_and_an_explicit_one_supersedes() {
        let mut reads = PrReads::default();
        let first = reads.begin(target(1), PrAsk::Once).unwrap();
        assert_eq!(reads.begin(target(1), PrAsk::Once), None);
        assert_eq!(reads.begin(target(1), PrAsk::Quietly), None, "one is out");
        let second = reads.begin(target(1), PrAsk::Again).unwrap();
        assert!(!reads.finish(
            target(1),
            first,
            Answer::Failed(failure(WirePrUnread::Failed))
        ));
        assert!(reads.finish(
            target(1),
            second,
            Answer::Failed(failure(WirePrUnread::Failed))
        ));
    }

    /// A quiet read gets past a failure once the forge answers, and until
    /// then leaves it on screen.
    #[test]
    fn a_quiet_read_recovers_from_a_failure() {
        let mut reads = PrReads::default();
        let first = reads.begin(target(1), PrAsk::Once).unwrap();
        reads.finish(target(1), first, Answer::Failed(failure(WirePrUnread::Offline)));
        let shown = |reads: &PrReads| reads.get(target(1)).unwrap().failure().cloned();
        let quiet = reads.begin(target(1), PrAsk::Quietly).expect("a failed read is tried again");
        assert_eq!(shown(&reads), Some(failure(WirePrUnread::Offline)));
        reads.finish(target(1), quiet, Answer::Failed(failure(WirePrUnread::TimedOut)));
        assert_eq!(shown(&reads), Some(failure(WirePrUnread::Offline)));
        assert!(reads.begin(target(1), PrAsk::Quietly).is_some());
    }

    #[test]
    fn a_forgotten_target_takes_no_answer() {
        let mut reads = PrReads::default();
        let request = reads.begin(target(1), PrAsk::Once).unwrap();
        reads.forget(target(1));
        assert!(!reads.finish(
            target(1),
            request,
            Answer::Failed(failure(WirePrUnread::Failed))
        ));
        assert!(reads.get(target(1)).is_none());
    }

    #[test]
    fn every_failure_kind_has_its_own_headline() {
        use WirePrUnread::*;
        let kinds = [NoCli, TimedOut, RateLimited, Offline, Failed];
        let heads: std::collections::HashSet<_> = kinds
            .map(|kind| failure(kind).headline())
            .into_iter()
            .collect();
        assert_eq!(heads.len(), kinds.len());
    }

    #[test]
    fn a_failed_list_does_not_say_it_could_not_read_a_pr() {
        let failure = |kind| PrFailure { kind, note: String::new() };
        assert_eq!(
            failure(WirePrUnread::Failed).list_headline(),
            "Could not list pull requests"
        );
        assert_eq!(
            failure(WirePrUnread::Offline).list_headline(),
            failure(WirePrUnread::Offline).headline()
        );
    }

    #[test]
    fn a_forge_stamp_reads_as_the_navs_age() {
        assert!(stamp_age("2020-01-01T00:00:00Z").ends_with('y'));
        assert_eq!(stamp_age(&ferrite_core::clock::now_stamp()), "", "just now says nothing");
        assert_eq!(stamp_age("2026-11-11"), "", "no age is invented");
    }
}

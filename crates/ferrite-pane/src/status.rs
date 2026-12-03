//! Where a Thread stands, as every surface draws it (the prototype's
//! `MK`): working, done, waiting on an approval or an answer, failed, or
//! at rest; parked once it is off the list. The sidebar row's mark, the
//! palette's word and filter and a group's roll-up all read it, so no two
//! can disagree.

use ferrite_client::cockpit::ThreadView;
use ferrite_core::digest::Turn;
use ferrite_core::transcript::Status;
use ferrite_core::{Attention, Decision, TurnOutcome};
use ferrite_ui::status_mark::Mark;
use ferrite_ui::theme::{words, DANGER, OK, WARN};

/// What a waiting Thread waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ask {
    Approval,
    /// A plan to approve (Claude's `ExitPlanMode`).
    Plan,
    Question,
}

impl Ask {
    pub fn of(decision: &Decision) -> Self {
        if crate::pane::questions_of(decision).is_some() {
            Ask::Question
        } else if decision.tool_name == "ExitPlanMode" {
            Ask::Plan
        } else {
            Ask::Approval
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Ask::Approval => words::APPROVAL,
            Ask::Plan => words::PLAN,
            Ask::Question => words::QUESTION,
        }
    }
}

/// A Thread's state, least urgent first: a group rolls up to its `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ThreadState {
    /// Off the list: no transcript in memory.
    Parked,
    /// Nothing to say: its last finish seen.
    #[default]
    Rest,
    /// Its Session closed under it, or its turn ended in an error not yet
    /// seen.
    Failed,
    /// A turn runs, or work runs behind its idle Main.
    Working,
    /// A turn finished that the operator has not seen.
    Done,
    /// A request blocks it until the operator answers.
    Waiting(Ask),
}

impl ThreadState {
    /// An open Thread's state; `unread` holds while a finish waits to be
    /// seen.
    pub fn of(open: ThreadView<'_>, unread: bool) -> Self {
        let waiting = open
            .pending_decisions()
            .iter()
            .find(|request| request.decision.blocks_execution())
            .map(|request| Ask::of(&request.decision));
        Self::read(&open.turn(), waiting, open.background_work(), unread)
    }

    /// The state of a Thread whose turn is `turn`, a request blocking it
    /// (`waiting`, anywhere in the Thread, a subagent's too), work behind
    /// its idle Main (`background`) and a finish not yet seen (`unread`).
    /// A request is what needs the operator, whatever Main is doing; a
    /// closed Session stays failed; a turn that ended in an error is
    /// failed until seen.
    pub fn read(turn: &Turn, waiting: Option<Ask>, background: bool, unread: bool) -> Self {
        if let Some(ask) = waiting {
            return ThreadState::Waiting(ask);
        }
        match turn.status {
            Status::Blocked => ThreadState::Waiting(Ask::Approval),
            Status::Closed => ThreadState::Failed,
            Status::Streaming => ThreadState::Working,
            _ if unread && matches!(turn.outcome, Some(TurnOutcome::Error(_))) => ThreadState::Failed,
            _ if background => ThreadState::Working,
            _ if unread => ThreadState::Done,
            _ => ThreadState::Rest,
        }
    }

    /// Its mark: the working ring, the `OK` dot for done, `WARN` for a
    /// waiting request, `DANGER` for a failure, none at rest.
    pub fn mark(self) -> Option<Mark> {
        match self {
            ThreadState::Working => Some(Mark::Working),
            ThreadState::Done => Some(Mark::Dot(OK)),
            ThreadState::Waiting(_) => Some(Mark::Dot(WARN)),
            ThreadState::Failed => Some(Mark::Dot(DANGER)),
            ThreadState::Rest | ThreadState::Parked => None,
        }
    }

    /// Its word, from the lexicon: what a waiting Thread waits for; none
    /// at rest or parked.
    pub fn word(self) -> Option<&'static str> {
        match self {
            ThreadState::Working => Some(words::WORKING),
            ThreadState::Done => Some(words::DONE),
            ThreadState::Waiting(ask) => Some(ask.word()),
            ThreadState::Failed => Some(words::FAILED),
            ThreadState::Rest | ThreadState::Parked => None,
        }
    }

    /// Which of core's four states it is, for the palette's filters.
    pub fn attention(self) -> Attention {
        match self {
            ThreadState::Waiting(_) => Attention::Blocked,
            ThreadState::Done => Attention::Done,
            ThreadState::Working => Attention::Working,
            ThreadState::Rest | ThreadState::Parked | ThreadState::Failed => Attention::Idle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(status: Status, outcome: Option<TurnOutcome>) -> Turn {
        Turn {
            status,
            outcome,
            started: None,
        }
    }

    /// What a Thread's row shows, for each turn and whether its finish was
    /// seen: the ring while it works (or work runs behind it), the amber dot
    /// while a request waits, green for a finish not yet seen, red for a
    /// failure, nothing at rest.
    #[test]
    fn each_thread_shows_one_mark() {
        let at_rest = turn(Status::Idle, Some(TurnOutcome::Completed));
        let errored = turn(Status::Idle, Some(TurnOutcome::Error("boom".into())));
        let streaming = turn(Status::Streaming, None);
        let blocked = turn(Status::Blocked, None);
        let closed = turn(Status::Closed, None);
        let read = |turn: &Turn, waiting, background, unread| {
            ThreadState::read(turn, waiting, background, unread)
        };
        for (state, mark) in [
            (read(&streaming, None, false, false), Some(Mark::Working)),
            (read(&at_rest, None, true, true), Some(Mark::Working)),
            (read(&streaming, Some(Ask::Question), false, false), Some(Mark::Dot(WARN))),
            (read(&blocked, None, false, false), Some(Mark::Dot(WARN))),
            (read(&closed, None, false, false), Some(Mark::Dot(DANGER))),
            (read(&errored, None, false, true), Some(Mark::Dot(DANGER))),
            (read(&errored, None, false, false), None),
            (read(&at_rest, None, false, true), Some(Mark::Dot(OK))),
            (read(&at_rest, None, false, false), None),
            (ThreadState::Parked, None),
        ] {
            assert_eq!(state.mark(), mark, "{state:?}");
        }
    }

    /// The word a Thread's state says: what a waiting Thread waits for, and
    /// nothing at rest.
    #[test]
    fn each_state_says_its_word() {
        assert_eq!(ThreadState::Waiting(Ask::Plan).word(), Some(words::PLAN));
        assert_eq!(ThreadState::Waiting(Ask::Question).word(), Some(words::QUESTION));
        assert_eq!(ThreadState::Working.word(), Some(words::WORKING));
        assert_eq!(ThreadState::Done.word(), Some(words::DONE));
        assert_eq!(ThreadState::Failed.word(), Some(words::FAILED));
        assert_eq!(ThreadState::Rest.word(), None);
        assert_eq!(ThreadState::Parked.word(), None);
    }

    /// A group rolls up to its most urgent Thread, in step with core's four
    /// states.
    #[test]
    fn states_order_least_urgent_first() {
        let all = [
            ThreadState::Parked,
            ThreadState::Rest,
            ThreadState::Failed,
            ThreadState::Working,
            ThreadState::Done,
            ThreadState::Waiting(Ask::Approval),
        ];
        for pair in all.windows(2) {
            assert!(pair[0] < pair[1]);
            assert!(pair[0].attention() <= pair[1].attention(), "{pair:?}");
        }
    }
}

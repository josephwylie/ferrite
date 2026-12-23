//! ⌘⏎ (Ctrl+⏎ on Windows and Linux): one key, and one table of what it does
//! where the Composer stands.

/// Where the Composer stands when ⌘⏎ is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stands {
    /// Under a request that waits for an answer, whatever its line holds.
    Decision,
    /// On an empty line, with a next step offered.
    NextStep,
    /// On a Thread whose turn runs, or whose messages wait for one.
    Running,
    /// On a Thread at rest.
    Idle,
    /// On a new Thread's draft.
    Draft,
    /// Anywhere else ⏎ acts.
    Elsewhere,
}

/// What ⌘⏎ does there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Does {
    AllowOnce,
    SendNextStep,
    /// ⏎'s act, but queues where ⏎ steers and steers where it queues.
    SendTheOtherWay,
    /// ⏎'s act, then on to the next Thread.
    SendAndOpenNext,
    /// ⏎'s act, its Thread starting behind a fresh draft.
    StartAndDraftAnother,
    /// ⏎'s act.
    Send,
}

impl Stands {
    pub(super) fn does(self) -> Does {
        match self {
            Self::Decision => Does::AllowOnce,
            Self::NextStep => Does::SendNextStep,
            Self::Running => Does::SendTheOtherWay,
            Self::Idle => Does::SendAndOpenNext,
            Self::Draft => Does::StartAndDraftAnother,
            Self::Elsewhere => Does::Send,
        }
    }
}

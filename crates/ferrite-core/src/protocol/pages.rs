//! A Thread's history as a window reads it (ADR 0061): what opens it, each
//! input by the place of its line, and the pages it asks for. The two ends read
//! one shape of it (`HistoryShape`) or do not meet at all, so an `Opening`, a
//! `Question` and an `Answer` cross as they are, with no words of their own.
//!
//! What a window holds of a Thread is one `Opening` and every input after it,
//! none missing: each has the `seq` after the one before. A window that finds
//! one missing, or is told the Thread started over (`reset`), watches it anew
//! and is sent another `Opening`.

use std::time::Instant;

use super::*;
use crate::thread_log::heard::Heard;
use crate::thread_log::page::{Opening, Place};
use crate::thread_log::SCHEMA_VERSION;

/// How a window and its Server write a Thread's history to each other. It
/// carries the log's own lines, so it is another with each schema of the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryShape {
    /// That of the messages in this file and all they carry but the lines.
    pages: u32,
    /// `SCHEMA_VERSION`.
    log: u32,
}

impl HistoryShape {
    /// The only one this build speaks. Raise `pages` with any change to what
    /// an `Opening`, a `Question`, an `Answer` or a `WireHeard` is, or to what
    /// a `Place` in one counts from. `scripts/check_versioned_shapes.py` fails
    /// until it is.
    pub const OURS: Self = Self { pages: 3, log: SCHEMA_VERSION };

    /// Why a client that says `capabilities` and speaks `theirs` is not let
    /// in. Any but a window reads no history and is.
    pub fn refusal(theirs: Option<Self>, capabilities: &[Capability]) -> Option<WireError> {
        let reads = capabilities.contains(&Capability::ParkedThreads);
        (reads && theirs != Some(Self::OURS)).then(|| WireError {
            code: ErrorCode::UnsupportedGeneration,
            message: "this window and its server are different versions of Ferrite: update Ferrite \
                      on this computer and restart it"
                .into(),
        })
    }
}

/// What opens a Thread, and each time in it (`Moment`), in milliseconds since
/// the Server's boot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireOpening {
    opening: Opening,
    times: Vec<i64>,
}

impl WireOpening {
    pub fn of(mut opening: Opening, boot: Instant) -> Self {
        let mut times = Vec::new();
        opening.times(&mut |moment| times.push(moment.since(boot)));
        Self { opening, times }
    }

    /// `boot` is the Server's, on this side's clock.
    pub fn open(self, boot: Instant) -> Opening {
        let Self { mut opening, times } = self;
        let mut times = times.into_iter();
        opening.times(&mut |moment| {
            if let Some(ms) = times.next() {
                moment.set(ms, boot);
            }
        });
        opening
    }
}

/// A delta that goes on from an `input`'s, by what is not the same: how many
/// bytes after that one's line its own stands, how many milliseconds after it
/// was heard, and its words. Its `seq` is the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct More(u64, u64, String);

/// What a Thread heard, as one or more of its inputs in turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireHeard {
    /// That of the first.
    pub seq: u64,
    /// When the first was heard, on the Server's monotonic clock since its
    /// boot.
    pub at_ms: u64,
    /// Where its line stands. `None`: the log keeps none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    pub input: WireInput,
    /// The deltas that go on from it, each with a place of its own: the rows
    /// they begin are named by it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub then: Vec<More>,
}

impl WireHeard {
    pub fn new(seq: u64, at_ms: u64, place: Option<Place>, input: WireInput) -> Self {
        Self { seq, at_ms, place, input, then: Vec::new() }
    }

    /// The `seq` of the last of them.
    pub fn last(&self) -> u64 {
        self.seq + self.then.len() as u64
    }

    /// Say `next` too, when it goes on from this: what that adds.
    pub fn join(&mut self, next: &Self) -> Option<&More> {
        let (place, at) = (self.place?, next.place?);
        let (WireInput::Record(WireRecord::Known(line)), WireInput::Record(WireRecord::Known(more))) =
            (&self.input, &next.input)
        else {
            return None;
        };
        if next.seq != self.last() + 1 || !next.then.is_empty() {
            return None;
        }
        let words = line.goes_on(more)?;
        let after = at.offset().saturating_sub(place.offset());
        self.then.push(More(after, next.at_ms.saturating_sub(self.at_ms), words));
        self.then.last()
    }

    /// Each of them, in turn, by a mirror (`incoming`). `None` for one this
    /// build cannot read.
    pub fn heard(self, generation: u64, boot: Instant) -> impl Iterator<Item = Option<Heard>> {
        let Self { at_ms, place, input, then, .. } = self;
        let line = match &input {
            WireInput::Record(WireRecord::Known(line)) if !then.is_empty() => Some(line.clone()),
            _ => None,
        };
        let more = then.into_iter().map(move |More(after, ms, words)| {
            let line = line.as_ref()?.saying(words)?;
            let place = Place::at(place?.offset() + after);
            Some((Some(place), at_ms + ms, WireInput::Record(WireRecord::Known(Box::new(line)))))
        });
        std::iter::once(Some((place, at_ms, input))).chain(more).map(move |heard| {
            let (place, at_ms, input) = heard?;
            let input = incoming(&input, generation, instant_at(at_ms, boot))?;
            Some(Heard::new(place, input))
        })
    }
}

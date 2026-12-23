//! What a Thread heard, as its log and every `Reader` of it know it.

use super::page::Place;
use super::{LogRecord, Record};
use crate::activity::{ActivityInput, ActivityUpdate};
use crate::transcript::Input;
use crate::SessionEvent;

/// One thing a Thread heard, by the place of the line that says it. The
/// place names the rows it begins, so nothing joins two of these on a link.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    place: Option<Place>,
    input: ActivityInput,
}

impl Heard {
    /// `place`: `None` where the log keeps nothing of `input`.
    pub fn new(place: Option<Place>, input: ActivityInput) -> Self {
        Self { place, input }
    }

    pub fn unlogged(input: ActivityInput) -> Self {
        Self::new(None, input)
    }

    pub fn place(&self) -> Option<Place> {
        self.place
    }

    pub fn input(&self) -> &ActivityInput {
        &self.input
    }

    pub fn into_input(self) -> ActivityInput {
        self.input
    }
}

impl From<Record> for LogRecord {
    fn from(line: Record) -> Self {
        Self(line)
    }
}

/// The lines a log keeps of `input` and of what an Activity made of it
/// (`applied`), which is all a reload needs to come to the same. The last is
/// the one whose place it is heard by.
pub fn lines(input: &ActivityInput, applied: &ActivityUpdate) -> Vec<LogRecord> {
    let heard = match input {
        ActivityInput::Main { input, .. } | ActivityInput::Replay(input) => Some(input),
        _ => None,
    };
    // These are logged as what they came to.
    let heard = heard.filter(|input| {
        !matches!(
            input,
            Input::Retired | Input::Revived | Input::Event(SessionEvent::Activity(_))
        )
    });
    let accepted = applied.accepted.iter().cloned();
    let accepted = accepted.map(|event| Input::Event(SessionEvent::Activity(event)));
    let inputs = applied.over.iter().chain(heard).cloned().chain(accepted);
    let mut lines: Vec<Record> = inputs
        .filter_map(|input| LogRecord::of(&input, applied.completed_tool_duration))
        .map(Record::from)
        .collect();
    if !applied.stopped.is_empty() {
        let said = lines.iter_mut().any(|line| line.stop(&applied.stopped));
        debug_assert!(said, "the line that ended them: {input:?}");
    }
    lines.into_iter().map(LogRecord::from).collect()
}

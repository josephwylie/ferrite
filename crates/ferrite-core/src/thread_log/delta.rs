//! The lines that only add words to the one before: a stream's.

use super::activity::{Execution, PersistedActivity};
use super::{LogRecord, Record};

impl LogRecord {
    /// The words `next` adds, when it says what this does but for them: a
    /// link that says this line need say no more of the next.
    pub fn goes_on(&self, next: &Self) -> Option<String> {
        let words = next.clone().words()?.clone();
        (self.saying(String::new())? == next.saying(String::new())?).then_some(words)
    }

    /// This line with `words` in place of its own. `None` when it adds none.
    pub fn saying(&self, words: String) -> Option<Self> {
        let mut line = self.clone();
        *line.words()? = words;
        Some(line)
    }

    fn words(&mut self) -> Option<&mut String> {
        match &mut self.0 {
            Record::Text { text }
            | Record::Thinking { text }
            | Record::ReasoningSummary { text, .. }
            | Record::SummaryPart { text, snapshot: false, .. }
            | Record::ToolOutput { text, .. } => Some(text),
            Record::Activity {
                observation:
                    PersistedActivity::MainContent { event, .. }
                    | PersistedActivity::Content { event, .. },
                ..
            } => match event {
                Execution::TextDelta { text }
                | Execution::ThinkingDelta { text }
                | Execution::ReasoningSummaryDelta { text, .. }
                | Execution::ToolOutputDelta { text, .. } => Some(text),
                _ => None,
            },
            _ => None,
        }
    }
}

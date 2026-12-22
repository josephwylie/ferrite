//! A Thread's history in pieces a reader can take one at a time: the outline
//! of its log, and pages of one Subject, newest first. The log's reader (the
//! Store) makes them; an Activity folds them (`Activity::open`,
//! `Activity::prepend`), and nothing between the two looks inside one.

use serde::{Deserialize, Serialize};

use crate::activity::Subject;

use super::activity::{Execution, PersistedActivity};
use super::{LogRecord, PersistedProgress, Record, StoredPhase};

/// Where a line stands in its Thread's log. It orders lines, and names a
/// Subject's history before it to the log's reader; it says nothing else.
/// Lines never move, but later ones can join the words on both sides of a
/// place (a retraction, a snapshot) or drop them (a rewind). No page starts
/// or ends there any more, and the reader says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Place(u64);

impl Place {
    pub fn at(offset: u64) -> Self {
        Self(offset)
    }
    pub fn offset(self) -> u64 {
        self.0
    }
}

/// One line of a log, and where it stands there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub place: Place,
    pub record: LogRecord,
}

/// Which page of a Subject to read: what an Activity asks for
/// (`Activity::next_page`), and the only page it then takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageAt {
    Newest,
    /// The one that ends where a page already loaded starts.
    Before(Place),
}

/// One stretch of a Subject's history that folds complete on its own: its
/// Blocks are the ones a replay of the whole log draws for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// By the name it had when the log was read.
    pub(crate) subject: Subject,
    pub(crate) at: PageAt,
    pub(crate) start: Place,
    pub(crate) stretch: Stretch,
    /// Whether the conversation goes on before this page.
    goes_on: bool,
}

/// The lines a page folds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    /// Earlier lines these ones need: the call a result here settles, the
    /// turn they run in. The newest page's hold the Subject's whole state.
    pub before: Vec<Line>,
    pub lines: Vec<Line>,
    /// Later lines that land in these ones' Blocks: a late result, the end
    /// of the turn that stopped a call, a retraction.
    pub owed: Vec<Line>,
}

/// What opens a Thread (`Activity::open`): its outline and Main's newest
/// page, from one read of its log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Opening {
    pub(crate) outline: Outline,
    pub(crate) newest: Page,
}

impl Opening {
    /// Both must come from one read.
    pub fn new(outline: Outline, newest: Page) -> Self {
        debug_assert_eq!(
            (&newest.subject, newest.at),
            (&Subject::Main, PageAt::Newest)
        );
        Self { outline, newest }
    }

    pub fn outline(&self) -> &Outline {
        &self.outline
    }
}

/// What opening a Thread needs that no page of Main holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    /// Where the log read ends.
    pub end: Place,
    /// The lines that say who the Subagents are and how each stands.
    pub agents: Vec<Line>,
    /// Main's turns since the last conversation reset, oldest first.
    pub turns: Vec<Turn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    /// The id its prompt was sent under, which a rewind names it by.
    pub prompt_id: Option<String>,
    /// The Server prompted it, not the operator.
    pub wake: bool,
}

impl Page {
    /// `start` is where `stretch.lines` begin; `goes_on`, whether anything
    /// of the conversation comes before them.
    pub fn new(
        subject: Subject,
        at: PageAt,
        start: Place,
        mut stretch: Stretch,
        goes_on: bool,
    ) -> Self {
        stretch.compact();
        Self {
            subject,
            at,
            start,
            stretch,
            goes_on,
        }
    }

    /// Where the page before this one ends; `None` where the conversation
    /// begins.
    pub(crate) fn older(&self) -> Option<Place> {
        self.goes_on.then_some(self.start)
    }
}

impl Stretch {
    /// Drop the reports that draw nothing and join each run of deltas into
    /// one line. The page folds to the same Blocks and the same state.
    fn compact(&mut self) {
        let newest_report = self
            .lines
            .iter()
            .rposition(|line| line.record.0.quiet_phase());
        let mut kept: Vec<Line> = Vec::with_capacity(self.lines.len());
        let mut dropped: Option<Line> = None;
        let mut reports = Reports::Matter;
        for (at, line) in std::mem::take(&mut self.lines).into_iter().enumerate() {
            let record = &line.record.0;
            if record.quiet_phase() {
                if reports == Reports::Repeat && newest_report != Some(at) {
                    dropped = Some(line);
                    continue;
                }
                if reports == Reports::Matter {
                    reports = Reports::Repeat;
                }
            } else {
                reports = reports.after(record);
            }
            if kept
                .last_mut()
                .is_some_and(|last| last.record.0.join(record))
            {
                continue;
            }
            // The fold runs one item into the next where a report came
            // anywhere after the first of the item's deltas.
            let told =
                record.quiet_phase() || kept.last().is_some_and(|last| last.record.0.quiet_phase());
            let dropped = dropped.take().filter(|_| !told);
            kept.extend(dropped);
            kept.push(line);
        }
        self.lines = kept;
    }
}

/// What a quiet report (working, thinking, answering) would do next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reports {
    /// It starts the turn or ends a wait.
    Matter,
    /// It says again what the one before it said.
    Repeat,
    /// Any of them may settle the compaction that runs.
    Compacting,
}

impl Reports {
    fn after(self, record: &Record) -> Self {
        let progress = match record {
            Record::Progress { event } => Some(event),
            Record::Activity {
                observation:
                    PersistedActivity::MainContent {
                        event: Execution::Progress { event },
                        ..
                    }
                    | PersistedActivity::Content {
                        event: Execution::Progress { event },
                        ..
                    },
            } => Some(event),
            _ => None,
        };
        match progress {
            Some(PersistedProgress::Phase {
                phase: StoredPhase::Compacting,
                ..
            }) => return Self::Compacting,
            Some(PersistedProgress::Phase { .. } | PersistedProgress::Compacted { .. }) => {
                return Self::Matter
            }
            _ => {}
        }
        match record {
            Record::TurnEnded { .. }
            | Record::Closed { .. }
            | Record::RunState { .. }
            | Record::Rewind { .. }
            | Record::ConversationReset { .. } => Self::Matter,
            Record::Activity { observation } => match observation {
                PersistedActivity::BackgroundTurnEnded { .. }
                | PersistedActivity::Status { .. }
                | PersistedActivity::Detached { .. }
                | PersistedActivity::Alias { .. }
                | PersistedActivity::HistoryContent { .. }
                | PersistedActivity::MainContent {
                    event: Execution::TurnEnded { .. } | Execution::Retract { .. },
                    ..
                }
                | PersistedActivity::Content {
                    event: Execution::TurnEnded { .. } | Execution::Retract { .. },
                    ..
                } => Self::Matter,
                _ => self,
            },
            _ => self,
        }
    }
}

impl Record {
    fn quiet_phase(&self) -> bool {
        let event = match self {
            Record::Progress { event } => event,
            Record::Activity {
                observation:
                    PersistedActivity::MainContent {
                        event: Execution::Progress { event },
                        ..
                    }
                    | PersistedActivity::Content {
                        event: Execution::Progress { event },
                        ..
                    },
            } => event,
            _ => return false,
        };
        matches!(
            event,
            PersistedProgress::Phase {
                phase: StoredPhase::Working | StoredPhase::Thinking | StoredPhase::Answering,
                detail,
            } if detail.is_empty()
        )
    }

    fn join(&mut self, next: &Record) -> bool {
        match (self, next) {
            (Record::Activity { observation }, Record::Activity { observation: next }) => {
                observation.coalesce(next)
            }
            (record, next) => record.coalesce(next),
        }
    }
}

impl LogRecord {
    /// A Subagent the log first names in a line that says nothing of who it
    /// is.
    pub fn first_seen(key: &str) -> Self {
        Self(Record::Activity {
            observation: PersistedActivity::Discovered {
                key: key.to_owned(),
                parent: None,
                name: None,
                description: None,
                agent_kind: None,
                coverage: super::activity::Coverage::Unavailable,
            },
        })
    }

    /// What follows in `subject`'s content joins nothing before it.
    pub fn content_break(subject: Option<&str>) -> Self {
        match subject {
            Some(key) => Self::content_began(Some(key)),
            None => Self(Record::ContentBoundary),
        }
    }

    /// `subject`'s content began: that its history is covered from there,
    /// with none of the content.
    pub fn content_began(subject: Option<&str>) -> Self {
        let event = Execution::ContentBoundary;
        Self(Record::Activity {
            observation: match subject {
                Some(key) => PersistedActivity::Content {
                    key: key.to_owned(),
                    id: None,
                    event,
                    duration_ms: None,
                },
                None => PersistedActivity::MainContent {
                    id: None,
                    event,
                    duration_ms: None,
                },
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compacted(lines: &[&str]) -> Vec<String> {
        let lines = lines
            .iter()
            .zip(1..)
            .map(|(line, at)| Line {
                place: Place(at),
                record: serde_json::from_str(line).unwrap(),
            })
            .collect();
        let mut stretch = Stretch {
            before: vec![],
            lines,
            owed: vec![],
        };
        stretch.compact();
        stretch
            .lines
            .iter()
            .map(|line| serde_json::to_string(&line.record).unwrap())
            .collect()
    }

    const THINKING: &str =
        r#"{"type":"progress","event":{"kind":"phase","phase":"thinking","detail":""}}"#;
    const WAITING: &str =
        r#"{"type":"progress","event":{"kind":"phase","phase":"waiting","detail":"x"}}"#;

    #[test]
    fn a_thought_with_a_report_before_every_delta_becomes_one_line() {
        let delta = |text| {
            format!(
                r#"{{"type":"activity","observation":{{"kind":"main_content","id":"t","event":{{"kind":"thinking_delta","text":"{text}"}}}}}}"#
            )
        };
        let (a, b, c) = (delta("a"), delta("b"), delta("c"));
        assert_eq!(
            compacted(&[THINKING, &a, THINKING, &b, THINKING, &c]),
            [THINKING, &delta("ab"), THINKING, &c]
        );
    }

    #[test]
    fn the_report_that_ends_a_wait_stays() {
        assert_eq!(
            compacted(&[THINKING, THINKING, WAITING, THINKING, WAITING, THINKING]),
            [THINKING, WAITING, THINKING, WAITING, THINKING]
        );
    }
}

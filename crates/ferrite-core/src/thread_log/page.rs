//! A Thread's history in pieces a reader can take one at a time: the outline
//! of its log, and pages of one Subject, newest first. The log's reader (the
//! Store) makes them; an Activity folds them (`Activity::open`,
//! `Activity::prepend`).

use serde::{Deserialize, Serialize};

use super::activity::{Execution, PersistedActivity};
use super::{LogRecord, PersistedProgress, Record, StoredPhase};

/// Where a line stands in its Thread's log. It orders lines, and names a
/// Subject's history before it to the log's reader; it says nothing else.
/// A log only grows, so a place stays good.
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

/// One stretch of a Subject's history that folds complete on its own: its
/// Blocks are the ones a replay of the whole log draws for `lines`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub start: Place,
    /// Where the next newer page starts, or the end of the log read.
    pub end: Place,
    /// Earlier lines these ones need: the call a result here settles, the
    /// turn they run in. The newest page's hold the Subject's whole state.
    pub before: Vec<Line>,
    pub lines: Vec<Line>,
    /// Later lines that land in these ones' Blocks: a late result, the end
    /// of the turn that stopped a call, a retraction.
    pub owed: Vec<Line>,
    /// What to ask for the page before this one; `None` where the
    /// conversation begins.
    pub older: Option<Place>,
}

/// What opening a Thread needs that no page of Main holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outline {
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
    /// Drop the reports that draw nothing and join each run of deltas into
    /// one line. The page folds to the same Blocks and the same state.
    pub fn compact(&mut self) {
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

    fn page(lines: &[&str]) -> Page {
        let lines: Vec<Line> = lines
            .iter()
            .zip(1..)
            .map(|(line, at)| Line {
                place: Place(at),
                record: serde_json::from_str(line).unwrap(),
            })
            .collect();
        Page {
            start: Place(1),
            end: Place(99),
            before: vec![],
            lines,
            owed: vec![],
            older: None,
        }
    }

    fn lines(page: &Page) -> Vec<String> {
        page.lines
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
        let mut page = page(&[THINKING, &a, THINKING, &b, THINKING, &c]);
        page.compact();
        assert_eq!(lines(&page), [THINKING, &delta("ab"), THINKING, &c]);
    }

    #[test]
    fn the_report_that_ends_a_wait_stays() {
        let mut page = page(&[THINKING, THINKING, WAITING, THINKING, WAITING, THINKING]);
        page.compact();
        assert_eq!(
            lines(&page),
            [THINKING, WAITING, THINKING, WAITING, THINKING]
        );
    }
}

//! A Thread's history in pieces a reader can take one at a time: the outline
//! of its log, and pages of one Subject, newest first. The log's reader (the
//! Store) makes them; an Activity folds them (`Activity::open`,
//! `Activity::prepend`), and nothing between the two looks inside one.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::activity::{Roster, Standing, Subject};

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

/// Each thing a Subject's log names that a later line can name again, and
/// where it began.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Names(HashMap<String, u64>);

impl Names {
    pub fn new(began: HashMap<String, u64>) -> Self {
        Self(began)
    }

    /// How item `id` of kind `kind` is written here.
    pub fn item(kind: &str, id: &str) -> String {
        format!("{kind}:{id}")
    }

    /// How part `index` of reasoning summary `item` is.
    pub fn part(item: &str, index: u64) -> String {
        format!("part {index}:{item}")
    }

    pub(crate) fn place(&self, name: &str) -> Option<u64> {
        self.0.get(name).copied()
    }
}

/// `Names`, which every page of a Subject shares, written out.
pub(crate) mod shared {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(names: &Arc<Names>, to: S) -> Result<S::Ok, S::Error> {
        names.as_ref().serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Arc<Names>, D::Error> {
        Names::deserialize(from).map(Arc::new)
    }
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
    /// By the name it had where the page starts, which `stretch` may use.
    pub(crate) known_as: Subject,
    pub(crate) at: PageAt,
    pub(crate) start: Place,
    pub(crate) stretch: Stretch,
    /// Whether the conversation goes on before this page.
    goes_on: bool,
    /// What the whole log names of the Subject.
    #[serde(with = "shared")]
    pub(crate) names: Arc<Names>,
}

/// The lines a page folds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    /// How the Subject stood before `lines`.
    pub standing: Standing,
    /// Earlier lines that made the rows `lines` still land on: the call a
    /// result here settles.
    pub before: Vec<Line>,
    pub lines: Vec<Line>,
    /// Later lines that land in these ones' Blocks: a late result, the end
    /// of the turn that stopped a call, a retraction.
    pub owed: Vec<Line>,
}

/// What opens a Thread (`Activity::open`): its outline and Main's newest
/// page, from one read of its log.
#[derive(Clone, Serialize, Deserialize)]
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
#[derive(Clone, Serialize, Deserialize)]
pub struct Outline {
    /// Where the log read ends.
    pub end: Place,
    pub roster: Roster,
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
        known_as: Subject,
        at: PageAt,
        start: Place,
        stretch: Stretch,
        goes_on: bool,
        names: Arc<Names>,
    ) -> Self {
        Self {
            subject,
            known_as,
            at,
            start,
            stretch,
            goes_on,
            names,
        }
    }

    /// The same page in fewer lines, some of them several of the log's.
    pub fn compact(mut self) -> Self {
        self.stretch.compact();
        self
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
            standing: Standing::default(),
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

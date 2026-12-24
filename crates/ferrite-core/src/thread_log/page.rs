//! A Thread's history in pieces a window can take one at a time: what opens
//! it, and pages of one Subject, newest first. The Store makes them from the
//! log and a `Reader` folds them, on either side of a link; nothing between
//! the two looks inside one.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::clock::Moment;
use crate::activity::{Gone, Live, Roster, Standing, Subject};

use super::activity::{Execution, PersistedActivity};
use super::{LogRecord, PersistedProgress, Record, StoredPhase};

/// Where a line stands in its Thread's log, counted from the end of the
/// header: an upgrade writes that line anew and keeps the bytes after it, so
/// a place that was saved is good for as long as the log is. It orders lines,
/// and names a Subject's history before it to the log's reader; it says
/// nothing else. Lines never move, but later ones can join the words on both sides of a
/// place (a retraction, a snapshot) or drop them (a rewind). No page starts
/// or ends there any more, and the reader says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Place(u64);

impl Place {
    /// The first line there can be. Nothing stands at 0, where a history
    /// starts.
    pub const FIRST: Self = Self(1);
    /// After every line a log can have.
    pub const LAST: Self = Self(u64::MAX);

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

/// A page a `Reader` holds, by where it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: Place,
    /// Where the page after it starts; `None` for the newest, which grows.
    pub end: Option<Place>,
    /// The last line the log had when it was read.
    pub read: Place,
}

impl Span {
    /// Whether the line at `line` is of this page or lies among its lines.
    pub fn has(self, line: Place) -> bool {
        self.start <= line && self.end.is_none_or(|end| line < end)
    }
}

/// What a `Reader` asks the log's side (`Reader::ask`, `LogPages::answer`): it
/// says what it holds, and so what it lacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Tells its answer from that of any other.
    pub(crate) number: u64,
    pub held: Vec<Held>,
}

/// What a `Reader` holds of one Subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub subject: Subject,
    /// `None` until its newest page comes.
    pub newest: Option<Span>,
    /// The newest page has grown long: let it start later, where it can.
    pub long: bool,
    /// Those before it, newest first, each ending where the one before
    /// starts.
    pub older: Vec<Span>,
    pub reach: Reach,
    /// Nobody reads it: it lacks what its rows say, and none of them.
    pub unread: bool,
}

/// Which older pages a `Reader` is to have, however the log's pages part now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reach {
    /// Those it has.
    Around {
        /// They go back to this line; `None` where it has no page yet.
        from: Option<Place>,
        /// They end where the first of them did, and not where the newest page
        /// starts.
        apart: bool,
        /// And the page before them.
        before: bool,
        /// And the page after them.
        after: bool,
    },
    /// In place of those, the page that has this line, unless the newest has.
    To(Place),
}

impl Default for Reach {
    /// No older page.
    fn default() -> Self {
        Self::Around { from: None, apart: false, before: false, after: false }
    }
}

/// What a `Reader` lacked when the last line of the log was the one at
/// `read`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    /// That of its question.
    pub(crate) number: u64,
    pub(crate) read: Place,
    /// Nothing of a Subject that lacks nothing.
    pub lacked: Vec<Lacked>,
}

impl Answer {
    /// That of the question it is to.
    pub fn number(&self) -> u64 {
        self.number
    }
}

/// What a `Reader` lacked of one Subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lacked {
    pub subject: Subject,
    /// `None`: the one held still goes on from where it starts.
    pub newest: Option<Page>,
    /// All the older pages it now has, newest first.
    pub older: Vec<Older>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Older {
    /// The one held that is this stretch still stands.
    Held(Span),
    Read(Page),
}

impl Question {
    /// Tells it from every other its asker asks, for a reply that is no
    /// `Answer`.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// Its answer, once the log was read up to the line at `read`.
    pub fn answered(&self, read: Place, lacked: Vec<Lacked>) -> Answer {
        Answer {
            number: self.number,
            read,
            lacked,
        }
    }
}

impl Older {
    pub fn span(&self) -> Span {
        match self {
            Self::Held(span) => *span,
            Self::Read(page) => page.span,
        }
    }
}

/// One stretch of a Subject's history that folds complete on its own: its
/// Blocks are the ones a replay of the whole log draws for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// By the name it had when the log was read.
    pub(crate) subject: Subject,
    /// By the name it had where the page starts, which `stretch` may use.
    pub(crate) known_as: Subject,
    pub(crate) span: Span,
    /// What the rows before it say, when this is its Subject's newest page.
    pub(crate) gone: Option<Gone>,
    pub(crate) stretch: Stretch,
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

/// What opens a Thread (`Reader::open`): who its Subagents are and Main's
/// newest page, from one read of its log, and what the Thread was beside
/// that log where it was read to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Opening {
    pub(crate) roster: Roster,
    pub(crate) newest: Page,
    pub(crate) live: Option<Live>,
}

impl Opening {
    /// The two must come from one read, to where `live` is of.
    pub fn new(roster: Roster, newest: Page, live: Option<Live>) -> Self {
        debug_assert_eq!((&newest.subject, newest.span.end), (&Subject::Main, None));
        Self {
            roster,
            newest,
            live,
        }
    }

    /// `Live::times`, where it is of a Thread that lives.
    pub(crate) fn times(&mut self, each: &mut dyn FnMut(Moment)) {
        if let Some(live) = &mut self.live {
            live.times(each);
        }
    }
}

impl Page {
    pub fn span(&self) -> Span {
        self.span
    }

    pub fn new(
        subject: Subject,
        known_as: Subject,
        span: Span,
        gone: Option<Gone>,
        stretch: Stretch,
    ) -> Self {
        Self {
            subject,
            known_as,
            span,
            gone,
            stretch,
        }
    }

    /// The same page in fewer lines, some of them several of the log's.
    pub fn compact(mut self) -> Self {
        self.stretch.compact();
        self
    }

    /// Whether the conversation goes on before this page.
    pub(crate) fn goes_on(&self) -> bool {
        self.span.start.offset() > 0
    }
}

impl Stretch {
    /// Drop the reports that draw nothing and join each run of deltas into
    /// one line. The page folds to the same Blocks and the same state.
    fn compact(&mut self) {
        let repeats = self.repeats();
        let mut kept: Vec<Line> = Vec::with_capacity(self.lines.len());
        for (at, line) in std::mem::take(&mut self.lines).into_iter().enumerate() {
            if repeats.contains(&at) {
                continue;
            }
            let last = kept.last_mut();
            if !last.is_some_and(|last| last.record.0.join(&line.record.0)) {
                kept.push(line);
            }
        }
        self.lines = kept;
    }

    /// Which lines are reports that draw nothing. Before two Subagents turned
    /// out to be one, each has its own.
    fn repeats(&self) -> BTreeSet<usize> {
        let mut repeats = BTreeSet::new();
        let mut reports = Reports::default();
        for (at, line) in self.lines.iter().enumerate() {
            let record = &line.record.0;
            if !record.quiet_phase() {
                reports = reports.after(record);
            } else if let Reports::Said(said) = &mut reports {
                if !said.insert(record.speaker()) {
                    repeats.insert(at);
                }
            }
        }
        // The last each says is how it goes on, and which of two names spoke
        // last tells how they join.
        let mut later = BTreeSet::new();
        for (at, line) in self.lines.iter().enumerate().rev() {
            let record = &line.record.0;
            if record.joins_names() {
                later.clear();
            } else if record.quiet_phase() && later.insert(record.speaker()) {
                repeats.remove(&at);
            }
        }
        repeats
    }
}

/// What a quiet report (working, thinking, answering) would do next.
enum Reports<'a> {
    /// It says again what the one before it said, of those that said it. Of
    /// another it starts the turn or ends a wait.
    Said(BTreeSet<Option<&'a str>>),
    /// Any of them may settle the compaction that runs.
    Compacting,
}

impl Default for Reports<'_> {
    fn default() -> Self {
        Self::Said(BTreeSet::new())
    }
}

impl Reports<'_> {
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
                ..
            } => Some(event),
            _ => None,
        };
        match progress {
            Some(PersistedProgress::Phase {
                phase: StoredPhase::Compacting,
                ..
            }) => return Self::Compacting,
            Some(PersistedProgress::Phase { .. } | PersistedProgress::Compacted { .. }) => {
                return Self::default()
            }
            _ => {}
        }
        // The end of a turn leaves it running.
        if matches!(self, Self::Compacting) {
            return self;
        }
        match record {
            Record::TurnEnded { .. }
            | Record::Closed { .. }
            | Record::RunState { .. }
            | Record::Rewind { .. }
            | Record::ContentBoundary { over: Some(_), .. }
            | Record::ConversationReset { .. } => Self::default(),
            Record::Activity { observation, .. } => match observation {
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
                } => Self::default(),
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
                ..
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

    /// The Subagent it is of, by the name it uses. `None` for Main.
    fn speaker(&self) -> Option<&str> {
        match self {
            Record::Activity { observation, .. } => observation.children().next(),
            _ => None,
        }
    }

    fn joins_names(&self) -> bool {
        let Record::Activity { observation, .. } = self else {
            return false;
        };
        matches!(observation, PersistedActivity::Alias { .. })
    }

    fn join(&mut self, next: &Record) -> bool {
        match (self, next) {
            (
                Record::Activity { observation, .. },
                Record::Activity {
                    observation: next, ..
                },
            ) => observation.coalesce(next),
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
    fn the_report_that_settles_a_compaction_no_turn_runs_stays() {
        let delta = |kind| {
            format!(
                r#"{{"type":"activity","observation":{{"kind":"main_content","id":"{kind}","event":{{"kind":"{kind}","text":"a"}}}}}}"#
            )
        };
        let (thought, text) = (delta("thinking_delta"), delta("text_delta"));
        let lines = [
            r#"{"type":"progress","event":{"kind":"phase","phase":"compacting","detail":""}}"#,
            r#"{"type":"closed","reason":"exited"}"#,
            &thought,
            THINKING,
            &text,
            THINKING,
            &text,
            THINKING,
        ];
        assert_eq!(compacted(&lines).len(), lines.len());
    }

    #[test]
    fn each_name_has_its_own_reports_until_they_are_one() {
        let of = |key: &str, event: &str| {
            format!(
                r#"{{"type":"activity","observation":{{"kind":"content","key":"{key}","id":null,"event":{event}}}}}"#
            )
        };
        let thinks = r#"{"kind":"progress","event":{"kind":"phase","phase":"thinking","detail":""}}"#;
        let (a, b) = (of("a", thinks), of("b", thinks));
        let said = of("b", r#"{"kind":"notice","text":"b spoke"}"#);
        let alias = r#"{"type":"activity","observation":{"kind":"alias","from":"a","to":"b"}}"#;
        assert_eq!(
            compacted(&[&a, &b, &a, &b, &said, &a, alias, &b, &b, &a, &b]),
            [&a, &b, &b, &said, &a, alias, &b, &a, &b]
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

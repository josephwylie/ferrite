//! One pass over a log that holds no more of it than what later lines still
//! touch. From it the log's reader learns where a page can start, what that
//! page needs from before it, and which later lines land in it.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use super::paged::{Folded, Rest, Roster};
use super::{
    call_of, Activity, ActivityEvent, ActivityLimits, AgentKey, AgentStatus, ExecutionEvent, Start,
    Subject, SubjectState,
};
use crate::progress::ProgressEvent;
use crate::thread_log::page::{Line, Names, Page, Place};
use crate::transcript::{self, Input};
use crate::SessionEvent;

pub struct Pass(Activity);

/// What a line says of one Subject's content.
#[derive(Debug)]
pub struct Told {
    pub subject: Subject,
    /// The items it is part of.
    pub adds: Vec<String>,
    /// The items it rewrites or takes back wherever they stand.
    pub changes: Vec<String>,
    /// Whether it says how the Subject stands.
    pub stands: bool,
    /// What its Transcript takes, unless it is of the Subject alone.
    pub input: Option<Input>,
}

impl Told {
    fn alone(subject: Subject, stands: bool) -> Self {
        Self {
            subject,
            adds: Vec::new(),
            changes: Vec::new(),
            stands,
            input: None,
        }
    }

    fn of(subject: Subject, input: Input) -> Self {
        let part = match &input {
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                ..
            }) => vec![Names::part(item_id, *summary_index)],
            _ => Vec::new(),
        };
        Self {
            subject,
            adds: part.clone(),
            changes: part,
            stands: matches!(
                input,
                Input::Event(
                    SessionEvent::TurnEnded { .. }
                        | SessionEvent::RunState { .. }
                        | SessionEvent::Closed { .. }
                )
            ),
            input: Some(input),
        }
    }
}

/// What a line did.
#[derive(Debug, Default)]
pub struct Heard {
    /// The conversation took it: it was not a repeat, nor of something
    /// retracted.
    pub taken: bool,
    /// For each row before the last cut that it changed, the line that row
    /// began with.
    pub landed: Vec<Place>,
}

/// How a Subject stood where its history was cut.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Standing {
    pub(super) status: AgentStatus,
    pub(super) went_on: bool,
    pub(super) transcript: transcript::Standing,
}

/// What a Subject carries over a cut.
#[derive(Debug)]
pub struct Carried {
    pub standing: Standing,
    /// Where the lines stand that made the rows still open.
    pub lines: Vec<RangeInclusive<Place>>,
}

impl Default for Pass {
    fn default() -> Self {
        // What a replay forgets it was told, this forgets too.
        Self(Activity::new(ActivityLimits {
            dedup_ids_per_subject: ActivityLimits::default().dedup_ids_per_subject,
            ..ActivityLimits::NONE
        }))
    }
}

impl Pass {
    /// What `input` says of a Subject's content. `None` for what says only
    /// who a Subagent is.
    pub fn told(&self, input: Input) -> Option<Told> {
        let Input::Event(SessionEvent::Activity(event)) = input else {
            return Some(Told::of(Subject::Main, input));
        };
        let (subject, id, event) = match event {
            ActivityEvent::MainContent { id, event } => (Subject::Main, id, event),
            ActivityEvent::Content { key, id, event }
            | ActivityEvent::HistoryContent { key, id, event } => {
                (Subject::Subagent(self.0.resolve(&key)), id, event)
            }
            ActivityEvent::BackgroundTurnEnded { .. } => {
                return Some(Told::alone(Subject::Main, true));
            }
            ActivityEvent::CompletionObservation { subject, .. } => {
                return Some(Told::alone(self.0.resolve_subject(&subject), false));
            }
            ActivityEvent::Status { key, .. } => {
                let key = self.0.resolve(&key);
                return Some(Told::alone(Subject::Subagent(key), true));
            }
            ActivityEvent::Detached { key } => {
                let key = self.0.resolve(&key);
                return Some(Told::alone(Subject::Subagent(key), false));
            }
            ActivityEvent::Discovered(_)
            | ActivityEvent::Coverage { .. }
            | ActivityEvent::Decision { .. }
            | ActivityEvent::DecisionReply { .. }
            | ActivityEvent::DecisionCancelled { .. }
            | ActivityEvent::Alias { .. } => return None,
        };
        let item = |kind: &str| id.iter().map(|id| Names::item(kind, id)).collect();
        let (adds, changes): (Vec<String>, Vec<String>) = match &event {
            ExecutionEvent::Retract { ids } => {
                let kinds = ["text", "thinking", "other"];
                let of = |id: &String| kinds.map(|kind| Names::item(kind, id));
                return Some(Told {
                    changes: ids.iter().flat_map(of).collect(),
                    ..Told::alone(subject, false)
                });
            }
            ExecutionEvent::TextDelta { .. } => (item("text"), vec![]),
            ExecutionEvent::TextSnapshot { .. } => (item("text"), item("text")),
            ExecutionEvent::ThinkingDelta { .. } | ExecutionEvent::ReasoningSummaryDelta { .. } => {
                (item("thinking"), vec![])
            }
            ExecutionEvent::ThinkingSnapshot { .. } => (item("thinking"), item("thinking")),
            _ => (item("other"), vec![]),
        };
        let mut told = Told::of(subject, event.into_input());
        told.adds.extend(adds);
        told.changes.extend(changes);
        Some(told)
    }

    pub fn resolve(&self, key: &AgentKey) -> AgentKey {
        self.0.resolve(key)
    }

    pub fn knows(&self, subject: &Subject) -> bool {
        self.state(subject).is_some()
    }

    /// The Subagent that `input`, of no Subject's content, is the first to
    /// name.
    pub fn introduces(&self, input: &Input) -> Option<AgentKey> {
        let Input::Event(SessionEvent::Activity(event)) = input else {
            return None;
        };
        let key = match event {
            ActivityEvent::Discovered(info) => &info.key,
            ActivityEvent::Coverage { key, .. } => key,
            _ => return None,
        };
        let key = self.0.resolve(key);
        (!self.0.agents.contains_key(&key)).then_some(key)
    }

    fn state(&self, subject: &Subject) -> Option<&SubjectState> {
        match subject {
            Subject::Main => Some(&self.0.main),
            Subject::Subagent(key) => self.0.agents.get(key).map(|agent| &agent.state),
        }
    }

    /// Whether what call `call` left is still here for a line to land on.
    pub fn holds(&self, subject: &Subject, call: &str) -> bool {
        self.state(subject)
            .is_some_and(|state| state.transcript.holds(call))
    }

    /// Whether a page can start with the line that says `told`.
    pub fn begins(&self, told: &Told) -> bool {
        let state = self.state(&told.subject).zip(told.input.as_ref());
        state.is_some_and(|(state, input)| state.transcript.begins(input))
    }

    /// Fold `line`, of `subject`'s content when it is of any.
    pub fn hear(&mut self, line: Line, subject: Option<&Subject>) -> Heard {
        let taken = !self.0.line(line).rejected;
        let state = subject.and_then(|subject| self.0.state_mut(subject));
        Heard {
            taken,
            landed: state.map(SubjectState::landed).unwrap_or_default(),
        }
    }

    /// Let go of all of `subject` that nothing after `at` touches.
    pub fn cut(&mut self, subject: &Subject, at: Place) -> Option<Carried> {
        let limits = self.0.limits;
        Some(self.0.state_mut(subject)?.cut(at, limits, false))
    }

    /// Hold `page`, its Subject's newest, in place of what was held of it.
    pub fn resume(&mut self, page: Page) {
        let limits = self.0.limits;
        let subject = self.0.resolve_subject(&page.subject);
        let page = Folded::alone(&page.known_as, page.older(), page.stretch, &BTreeMap::new());
        if let (Some(page), Some(held)) = (page, self.0.state_mut(&subject)) {
            held.adopt(page.state, limits);
            // The lines of the page landed when they were first heard.
            held.transcript.landed();
        }
    }

    /// Where every Subject stands at `end`, where the log does. `rest` reads
    /// what the log's reader knows of each, given what it carries over.
    pub fn roster<E>(
        mut self,
        end: Place,
        mut rest: impl FnMut(&Self, &Subject, &Carried) -> Result<Rest, E>,
    ) -> Result<Roster, E> {
        let limits = self.0.limits;
        let mut stands = |pass: &mut Self, subject| {
            let state = pass.0.state_mut(&subject).expect("a Subject it knows");
            let carried = state.cut(end, limits, true);
            let rest = rest(pass, &subject, &carried)?;
            Ok((carried.standing, rest))
        };
        let main = stands(&mut self, Subject::Main)?;
        let agents: Vec<_> = self.0.agents.keys().cloned().collect();
        let agents = agents.into_iter().map(Subject::Subagent);
        let agents = agents
            .map(|subject| stands(&mut self, subject))
            .collect::<Result<_, _>>()?;
        Ok(Roster::of(&self.0, main, agents))
    }
}

impl SubjectState {
    fn landed(&mut self) -> Vec<Place> {
        let rows = self.transcript.landed();
        rows.iter()
            .filter_map(|row| {
                let serial = self.authors.get(row)?;
                let at = self
                    .records
                    .binary_search_by_key(serial, |record| record.serial);
                Some(Place::at(self.records[at.ok()?].sequence))
            })
            .collect()
    }

    /// `thinking`: its thought may go on from here.
    fn cut(&mut self, at: Place, limits: ActivityLimits, thinking: bool) -> Carried {
        let mut open = self.transcript.open();
        let thought = self.transcript.thinking().filter(|_| thinking);
        open.rows.extend(thought);
        let standing = Standing {
            status: self.status,
            went_on: self.went_on,
            transcript: self.transcript.standing(&open),
        };
        for record in &self.records {
            if let Input::Event(SessionEvent::ToolStarted { id, .. }) = &record.input {
                open.early.remove(id);
            }
        }
        open.calls.append(&mut open.early);
        let (rows, authors) = (&open.rows, &self.authors);
        self.records.retain(|record| match &record.input {
            Input::Event(SessionEvent::ToolSummary { ids, .. }) => {
                let row = self.transcript.captioned(ids);
                row.is_some_and(|row| rows.contains(&row))
            }
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                ..
            }) => {
                let row = self.transcript.reasoning_part(item_id, *summary_index);
                row.is_some_and(|row| rows.contains(&row))
            }
            Input::Event(
                SessionEvent::ThinkingDelta { .. } | SessionEvent::ReasoningSummaryDelta { .. },
            ) => record.reach.is_some_and(|row| rows.contains(&row)),
            // A compaction's row.
            Input::Event(SessionEvent::Progress {
                event: ProgressEvent::Phase { .. } | ProgressEvent::Compacted(_),
            }) => rows
                .iter()
                .any(|row| authors.get(row) == Some(&record.serial)),
            input => call_of(input).is_some_and(|call| open.calls.contains(call)),
        });
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.timings.retain(|call, _| open.calls.contains(call));
        self.start = Some(Start {
            at: at.offset(),
            standing: standing.clone(),
        });
        let runtime = self.transcript.runtime();
        self.transcript.shed();
        self.rebuild(limits);
        self.transcript.restore_runtime(runtime);
        Carried {
            standing,
            lines: self
                .records
                .iter()
                .map(|record| Place::at(record.sequence)..=Place::at(record.last))
                .collect(),
        }
    }
}

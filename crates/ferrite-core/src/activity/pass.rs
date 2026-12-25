//! One pass over a log that holds no more of it than what later lines still
//! touch. From it the log's reader learns where a page can start, what that
//! page needs from before it, and which later lines land in it.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use super::gone::Gone;
use super::paged::Roster;
use super::{
    Activity, ActivityEvent, ActivityLimits, ActivityView, AgentKey, AgentStatus,
    ExecutionEvent, Record, Start, Subject, SubjectState,
};
use crate::thread_log::page::{Line, Page, Place};
use crate::transcript::{self, Input, Open};
use crate::SessionEvent;

pub struct Pass(Activity);

/// What a line says of one Subject's content.
#[derive(Debug, Clone)]
pub struct Effect {
    pub subject: Subject,
    /// The items it is part of.
    pub adds: Vec<String>,
    /// The items it rewrites or takes back wherever they stand.
    pub changes: Vec<String>,
    /// Whether it says what of the Subject's turn runs.
    pub sets_status: bool,
    /// Whether a turn that has its prompt runs after it, if it says.
    pub prompts: Option<bool>,
    /// Where the prompt it goes back to before stands, for a rewind. One not
    /// known came before all that is.
    pub rewinds: Option<Place>,
    /// What its Transcript takes, unless it is of the Subject alone.
    pub input: Option<Input>,
}

impl Effect {
    fn alone(subject: Subject, sets_status: bool) -> Self {
        Self {
            subject,
            adds: Vec::new(),
            changes: Vec::new(),
            sets_status,
            prompts: None,
            rewinds: None,
            input: None,
        }
    }

    fn of(subject: Subject, input: Input) -> Self {
        let part = match &input {
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                ..
            }) => vec![format!("part {summary_index}:{item_id}")],
            _ => Vec::new(),
        };
        Self {
            subject,
            adds: part.clone(),
            changes: part,
            sets_status: matches!(
                input,
                Input::Retired
                    | Input::Revived
                    | Input::Event(
                        SessionEvent::TurnEnded { .. }
                            | SessionEvent::RunState { .. }
                            | SessionEvent::Closed { .. }
                    )
            ),
            prompts: transcript::prompts(&input, None),
            rewinds: None,
            input: Some(input),
        }
    }
}

/// What a line did.
#[derive(Debug, Default)]
pub struct Took {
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
    pub(super) last_status: Option<AgentStatus>,
    /// What it said last, which it may go on with (`SubjectState::last_item`).
    pub(super) last_item: Option<(String, bool)>,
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
        Self(Activity::placed(ActivityLimits {
            dedup_ids_per_subject: ActivityLimits::default().dedup_ids_per_subject,
            ..ActivityLimits::NONE
        }))
    }
}

impl Pass {
    /// One that heard the log to where `roster` was taken of it. Each Subject
    /// rests (`rests`), Main on `main`.
    pub fn at_rest(roster: Roster, main: Page) -> Self {
        let mut pass = Self::default();
        roster.seat(&mut pass.0);
        pass.0.refresh(main, Vec::new());
        pass
    }

    /// Whether `subject` goes on from a page of no lines: `resume` holds its
    /// last piece again, before a line of its content is heard.
    pub fn rests(&self, subject: &Subject) -> bool {
        self.state(subject).is_some_and(|state| state.hidden)
    }

    /// What `input` says of a Subject's content. `None` for what says only
    /// who a Subagent is.
    pub fn effect(&self, input: Input) -> Option<Effect> {
        self.0.effect(input)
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

    /// The Subjects that rest with rows a later line may land on.
    pub fn open(&self) -> Vec<Subject> {
        let open = |state: &SubjectState| state.hidden && !state.records.is_empty();
        let agents = self.0.agents.iter().filter(|(_, agent)| open(&agent.state));
        let agents = agents.map(|(key, _)| Subject::Subagent(key.clone()));
        let main = open(&self.0.main).then_some(Subject::Main);
        agents.chain(main).collect()
    }

    /// Whether what call `call` left is still here for a line to land on.
    pub fn has_call(&self, subject: &Subject, call: &str) -> bool {
        self.state(subject)
            .is_some_and(|state| state.transcript.has_call(call))
    }

    /// Whether a page can start with the line that has `effect`.
    pub fn begins(&self, effect: &Effect) -> bool {
        let state = self.state(&effect.subject).zip(effect.input.as_ref());
        state.is_some_and(|(state, input)| state.transcript.begins(input))
    }

    /// Fold `line`, of `subject`'s content when it is of any.
    pub fn hear(&mut self, line: Line, subject: Option<&Subject>) -> Took {
        let taken = !self.0.line(line).rejected;
        let state = subject.and_then(|subject| self.0.state_mut(subject));
        Took {
            taken,
            landed: state.map(SubjectState::landed).unwrap_or_default(),
        }
    }

    /// Let go of all of `subject` that nothing after `at` touches.
    pub fn cut(&mut self, subject: &Subject, at: Place) -> Option<Carried> {
        let limits = self.0.limits;
        let state = self.0.state_mut(subject)?;
        let carried = state.cut(at, state.open(), limits);
        let runs = |call: &String| state.transcript.has_call(call);
        state.timings.retain(|call, _| runs(call));
        Some(carried)
    }

    /// What a page of `subject` would carry over a cut where the log ends now.
    pub fn carried(&self, subject: &Subject) -> Option<Carried> {
        let state = self.state(subject)?;
        Some(state.carried(&state.unread()))
    }

    /// What the rows of `subject` before `start` say, for its newest page,
    /// which starts there.
    pub fn gone_before(&self, subject: &Subject, start: Place) -> Option<Gone> {
        self.state(subject).map(|state| state.gone_before(start))
    }

    /// Whether the next line may go on with the last row of `subject`, which
    /// only its page does.
    pub fn unfinished(&self, subject: &Subject) -> bool {
        let state = self.state(subject);
        state.is_some_and(|state| state.transcript.unfinished())
    }

    /// Who the Thread's Subjects are and how they stand. Of their rows it has
    /// what `SubjectView::rows` says.
    pub fn view(&self) -> ActivityView<'_> {
        self.0.view()
    }

    /// Which rows before the last cut of each Subject the line just heard
    /// changed, for a line that is of none in particular.
    pub fn landed(&mut self) -> Vec<(Subject, Vec<Place>)> {
        let agents = self.0.agents.iter_mut();
        let agents =
            agents.map(|(key, agent)| (Subject::Subagent(key.clone()), agent.state.landed()));
        let mut landed: Vec<_> = agents.collect();
        landed.push((Subject::Main, self.0.main.landed()));
        landed
    }

    /// Hold `page`, its Subject's newest, in place of what was here of it.
    pub fn resume(&mut self, page: Page) {
        let limits = self.0.limits;
        let subject = self.0.resolve_subject(&page.subject);
        let page = Activity::alone(page, Vec::new());
        if let Some(state) = self.0.state_mut(&subject) {
            state.adopt(page.state, limits);
            // The lines of the page landed when they were first heard.
            state.transcript.landed();
        }
    }

    /// Who the Subagents are. `rest` answers the page of one that holds
    /// nothing and goes on where the log ends.
    pub fn roster<E>(&self, rest: impl Fn(Subject) -> Result<Page, E>) -> Result<Roster, E> {
        Roster::of(&self.0, rest)
    }
}

impl Activity {
    /// What `input` says of a Subject's content. `None` for what says only
    /// who a Subagent is.
    pub(super) fn effect(&self, input: Input) -> Option<Effect> {
        let Input::Event(SessionEvent::Activity(event)) = input else {
            let rewinds = match &input {
                Input::Rewind { prompt, .. } => {
                    let target = self.view().main().rewind_target(prompt);
                    Some(target.map_or(Place::at(0), |target| target.prompt.line()))
                }
                _ => None,
            };
            return Some(Effect {
                rewinds,
                ..Effect::of(Subject::Main, input)
            });
        };
        let (subject, id, event) = match event {
            ActivityEvent::MainContent { id, event } => (Subject::Main, id, event),
            ActivityEvent::Content { key, id, event }
            | ActivityEvent::HistoryContent { key, id, event } => {
                (Subject::Subagent(self.resolve(&key)), id, event)
            }
            ActivityEvent::BackgroundTurnEnded { .. } => {
                return Some(Effect::alone(Subject::Main, true));
            }
            ActivityEvent::CompletionObservation { subject, .. } => {
                return Some(Effect::alone(self.resolve_subject(&subject), false));
            }
            ActivityEvent::Status { key, .. } => {
                let key = self.resolve(&key);
                return Some(Effect::alone(Subject::Subagent(key), true));
            }
            ActivityEvent::Detached { key } => {
                let key = self.resolve(&key);
                return Some(Effect::alone(Subject::Subagent(key), false));
            }
            ActivityEvent::Discovered(_)
            | ActivityEvent::Coverage { .. }
            | ActivityEvent::Decision { .. }
            | ActivityEvent::DecisionReply { .. }
            | ActivityEvent::DecisionCancelled { .. }
            | ActivityEvent::Alias { .. } => return None,
        };
        let item = |kind: &str| id.iter().map(|id| format!("{kind}:{id}")).collect();
        let (adds, changes): (Vec<String>, Vec<String>) = match &event {
            ExecutionEvent::Retract { ids } => {
                let kinds = ["text", "thinking", "other"];
                let of = |id: &String| kinds.map(|kind| format!("{kind}:{id}"));
                return Some(Effect {
                    changes: ids.iter().flat_map(of).collect(),
                    ..Effect::alone(subject, false)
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
        let mut effect = Effect::of(subject, event.into_input());
        effect.adds.extend(adds);
        effect.changes.extend(changes);
        Some(effect)
    }
}

impl SubjectState {
    fn landed(&mut self) -> Vec<Place> {
        let rows = self.transcript.landed();
        rows.iter().map(|row| row.line()).collect()
    }

    /// What later lines still land on.
    fn open(&self) -> Open {
        let mut open = self.transcript.open();
        for record in &self.records {
            if let Input::Event(SessionEvent::ToolStarted { id, .. }) = &record.input {
                open.early.remove(id);
            }
        }
        open.calls.append(&mut open.early);
        open
    }

    /// What is open where nobody reads on, in the middle of whatever it says.
    pub(super) fn unread(&self) -> Open {
        let mut open = self.open();
        open.rows.extend(self.transcript.thinks());
        open.rows.extend(self.transcript.untimed_end());
        open
    }

    fn carried(&self, open: &Open) -> Carried {
        Carried {
            standing: Standing {
                status: self.status,
                last_status: self.last_status,
                last_item: self.last_item.clone(),
                transcript: self.transcript.standing(open),
            },
            lines: self
                .kept(open)
                .into_iter()
                .map(|at| &self.records[at])
                .map(|record| Place::at(record.sequence)..=Place::at(record.last))
                .collect(),
        }
    }

    /// Which records draw what is `open`: those that made it, each after the
    /// clock that stamped it. The clock itself is always kept, for a row
    /// that comes next.
    fn kept(&self, open: &Open) -> BTreeSet<usize> {
        let mut kept = BTreeSet::new();
        let mut clock = None;
        for (at, record) in self.records.iter().enumerate() {
            if matches!(record.input, Input::ClockObservation { .. }) {
                clock = Some(at);
            } else if self.made(record, open) {
                kept.extend(clock);
                kept.insert(at);
            }
        }
        kept.extend(clock);
        // A Session that ended within a thought, or after it, says whether
        // the next one goes on with it.
        let over = |record: &Record| {
            record.reach.is_none() && matches!(record.input, Input::Retired | Input::Revived)
        };
        let thought = self.transcript.thinks().filter(|row| open.rows.contains(row));
        if let Some(thought) = thought {
            let since = thought.line().offset();
            let records = self.records.iter().enumerate();
            let ends = records.filter(|(_, record)| record.sequence > since && over(record));
            kept.extend(ends.map(|(at, _)| at));
        }
        kept
    }

    /// Whether `record` made any of what is `open`.
    fn made(&self, record: &Record, open: &Open) -> bool {
        let authors = || {
            let author = |row| Some((row, *self.authors.get(row)?));
            open.rows.iter().filter_map(author)
        };
        match &record.input {
            Input::Event(
                SessionEvent::ToolStarted { id, .. }
                | SessionEvent::ToolDraft { id, .. }
                | SessionEvent::ToolOutputDelta { id, .. }
                | SessionEvent::FileChanges { id, .. }
                | SessionEvent::ToolCompleted { id, .. }
                | SessionEvent::ToolDenied { id },
            ) => open.calls.contains(id),
            Input::Event(SessionEvent::ToolSummary { ids, .. }) => {
                let row = self.transcript.captioned(ids);
                row.is_some_and(|row| open.rows.contains(&row))
            }
            // A compaction's row, and that of a turn cut short.
            Input::Event(SessionEvent::Progress { .. } | SessionEvent::TurnEnded { .. }) => {
                authors().any(|(_, last)| last == record.serial)
            }
            // A thought, which more than one may have written.
            Input::Event(
                SessionEvent::ThinkingDelta { .. }
                | SessionEvent::ReasoningSummaryDelta { .. }
                | SessionEvent::ReasoningSummaryPart { .. },
            ) => authors()
                .any(|(row, last)| row.line().offset() <= record.sequence && record.serial <= last),
            _ => false,
        }
    }

    /// Hold nothing from before `at` but what is `open`, unseen.
    pub(super) fn cut(&mut self, at: Place, open: Open, limits: ActivityLimits) -> Carried {
        let carried = self.carried(&open);
        let kept = self.kept(&open);
        self.let_go();
        let records = std::mem::take(&mut self.records).into_iter().enumerate();
        let records = records.filter(|(at, _)| kept.contains(at));
        self.records = records.map(|(_, record)| record).collect();
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.start = Some(Start {
            at: at.offset(),
            standing: carried.standing.clone(),
        });
        let runtime = self.transcript.runtime();
        self.transcript.shed();
        self.rebuild(limits);
        self.gone.has_back(self.transcript.unseen(), &mut self.timings);
        self.transcript.restore_runtime(runtime);
        carried
    }
}

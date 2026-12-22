//! An Activity over a history it holds only part of: opened from a log's
//! outline and newest page, given older pages one at a time, and live all the
//! while. Of what is not here it knows what later lines can still touch: the
//! rows still open are held unseen, and all else the log names has its place
//! in `Before`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{
    call_of, Activity, ActivityLimits, ActivityUpdate, AgentInfo, AgentKey, AgentRan, AgentState,
    Record, RuntimeState, Standing, Start, Subject, SubjectState, ToolTiming, TranscriptCoverage,
};
use crate::thread_log::page::{shared, Line, Names, Opening, Page, PageAt, Place, Stretch};
use crate::transcript::{self, Input};
use crate::{SessionEvent, ToolResult};

/// How much of its history a Subject shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shows {
    /// None: what it hears is folded unseen, until its newest page brings
    /// that too.
    Nothing,
    /// Its live end. The oldest rows fall away to the limits.
    LiveEnd,
    /// Older pages too. Nothing falls away: what did would leave a gap, or
    /// take a row the reader is at.
    ScrolledBack,
}

/// What a Subject's log says before what is held of it.
#[derive(Default)]
pub(super) struct Before {
    names: Arc<Names>,
    /// Where that ends. What began later is here, or gone.
    end: u64,
}

/// Who a Thread's Subagents are, and how each Subject stands where its log
/// ends: all an Activity holds of it but the content.
#[derive(Clone, Serialize, Deserialize)]
pub struct Roster {
    main: Stands,
    agents: Vec<Known>,
    /// The names each Subagent gave up, by the one it goes by now.
    names: BTreeMap<AgentKey, Vec<AgentKey>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Known {
    info: AgentInfo,
    discovered: u64,
    ran: Option<AgentRan>,
    stands: Stands,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stands {
    coverage: TranscriptCoverage,
    runtime: RuntimeState,
    /// What it was told by id, and what was taken back, oldest first.
    seen: VecDeque<String>,
    retracted: VecDeque<String>,
    standing: Standing,
    rest: Rest,
}

/// What a log's reader knows of a Subject beside its pages.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Rest {
    /// The lines that made the rows still open where the log ends.
    pub open: Vec<Line>,
    #[serde(with = "shared")]
    pub names: Arc<Names>,
}

impl Stands {
    fn of(state: &SubjectState, standing: Standing, rest: Rest) -> Self {
        let mut runtime = RuntimeState::capture(state);
        // They show on rows, and come with the page that draws those.
        runtime.timings.clear();
        Self {
            coverage: state.coverage,
            runtime,
            seen: state.seen_order.clone(),
            retracted: state.retracted_order.clone(),
            standing,
            rest,
        }
    }

    /// `subject` as its log leaves it at `end`, showing nothing.
    fn seat(self, subject: &Subject, end: Place) -> Option<SubjectState> {
        let stretch = Stretch {
            standing: self.standing,
            before: self.rest.open,
            lines: Vec::new(),
            owed: Vec::new(),
        };
        let mut state = Folded::alone(subject, Some(end), stretch, &BTreeMap::new())?.state;
        self.runtime.restore(&mut state);
        state.coverage = self.coverage;
        state.seen = self.seen.iter().cloned().collect();
        state.seen_order = self.seen;
        state.retracted = self.retracted.iter().cloned().collect();
        state.retracted_order = self.retracted;
        state.before.push(Before {
            names: self.rest.names,
            end: end.offset(),
        });
        state.let_go();
        Some(state)
    }
}

impl Roster {
    /// `main` and `agents`, in the order of their keys, say how each Subject
    /// stood where the log ends.
    pub(super) fn of(
        activity: &Activity,
        main: (Standing, Rest),
        agents: Vec<(Standing, Rest)>,
    ) -> Self {
        let known = |(agent, (standing, rest)): (&AgentState, _)| Known {
            info: agent.info.clone(),
            discovered: agent.discovered,
            ran: agent.ran,
            stands: Stands::of(&agent.state, standing, rest),
        };
        Self {
            main: Stands::of(&activity.main, main.0, main.1),
            agents: activity.agents.values().zip(agents).map(known).collect(),
            names: activity.aliased_by.clone(),
        }
    }

    /// Every Subagent, by the name it goes by now.
    pub fn agents(&self) -> impl Iterator<Item = &AgentKey> {
        self.agents.iter().map(|agent| &agent.info.key)
    }

    /// The name the Subagent once called `key` goes by now.
    pub fn resolve(&self, key: &AgentKey) -> AgentKey {
        let mut names = self.names.iter();
        let now = names.find(|(_, given_up)| given_up.contains(key));
        now.map_or(key, |(now, _)| now).clone()
    }

    /// Know what this says of the log that ends at `end`, in an Activity
    /// that knows nothing yet.
    fn seat(self, activity: &mut Activity, end: Place) {
        activity.main = self.main.seat(&Subject::Main, end).expect("Main is there");
        for Known {
            info,
            discovered,
            ran,
            stands,
        } in self.agents
        {
            let subject = Subject::Subagent(info.key.clone());
            let agent = AgentState {
                info,
                state: stands.seat(&subject, end).expect("folded by this name"),
                discovered,
                last_live: 0,
                sorted_working: false,
                ran,
            };
            activity.agents.insert(agent.info.key.clone(), agent);
        }
        for (now, given_up) in &self.names {
            let aliases = given_up.iter().map(|name| (name.clone(), now.clone()));
            activity.aliases.extend(aliases);
        }
        activity.aliased_by = self.names;
        activity.tree_changed = true;
    }
}

impl Activity {
    /// The Thread as its log leaves it, showing Main's newest page. Every
    /// Subagent is known, and shows nothing until `prepend` brings some.
    pub fn open(limits: ActivityLimits, opening: Opening) -> Self {
        let Opening { outline, newest } = opening;
        let mut activity = Self::new(limits);
        activity.opened = true;
        activity.sequence = outline.end.offset();
        outline.roster.seat(&mut activity, outline.end);
        activity.prepend(newest);
        activity.settle_order();
        activity
    }

    /// The page to load next to show more of `subject`: its newest while it
    /// shows nothing, then the one before what it shows. `None` when what
    /// shows begins the conversation, or while Blocks have fallen away from
    /// before it to the limits: `let_go` starts over. Read it from the log as
    /// it stands once this Activity's last line is in it.
    pub fn next_page(&self, subject: &Subject) -> Option<PageAt> {
        let state = match subject {
            Subject::Main => &self.main,
            Subject::Subagent(key) => &self.agents.get(&self.resolve(key))?.state,
        };
        match state.shows {
            Shows::Nothing => Some(PageAt::Newest),
            _ if state.truncated => None,
            _ => state.older.map(PageAt::Before),
        }
    }

    /// Put `page` before everything its Subject shows. Rejected unless it is
    /// the page `next_page` asks for, so none lands twice or leaves a gap.
    pub fn prepend(&mut self, page: Page) -> ActivityUpdate {
        let rejected = ActivityUpdate {
            rejected: true,
            ..ActivityUpdate::default()
        };
        let subject = self.resolve_subject(&page.subject);
        if self.next_page(&subject) != Some(page.at) {
            return rejected;
        }
        let limits = self.limits;
        let start = page.older();
        let before = Before {
            names: page.names,
            end: start.map_or(0, Place::offset),
        };
        let held = self.state_mut(&subject);
        let ended = held.map(|held| held.ended.clone()).unwrap_or_default();
        let page = Folded::alone(&page.known_as, start, page.stretch, &ended);
        let (Some(page), Some(held)) = (page, self.state_mut(&subject)) else {
            return rejected;
        };
        // What is heard from now on comes after it.
        let read = page.read;
        let blocks = match held.shows {
            Shows::Nothing => held.adopt(page.state, limits),
            _ => held.prepend(page),
        };
        held.before = vec![before];
        self.sequence = self.sequence.max(read);
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Show nothing of `subject` until its newest page is loaded again: what
    /// its log says since has joined the pages on both sides of the place
    /// `next_page` names, or the reader is done with the older ones.
    pub fn let_go(&mut self, subject: &Subject) -> ActivityUpdate {
        let subject = self.resolve_subject(subject);
        let state = match self.opened {
            true => self.state_mut(&subject),
            false => None,
        };
        let Some(state) = state else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        let evicted = state.let_go();
        let blocks = transcript::Update {
            evicted,
            ..Default::default()
        };
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    pub(super) fn line(&mut self, line: Line) -> ActivityUpdate {
        self.sequence = line.place.offset();
        let Some(input) = line.record.input() else {
            return ActivityUpdate::default();
        };
        let update = self.replay(input);
        if let Some((subject, call, took)) = line.record.tool_duration() {
            if let Some(state) = self.state_mut(&subject) {
                state.timings.insert(call, ToolTiming::Done(took));
            }
        }
        update
    }
}

/// One stretch of a Subject's history, folded by itself.
pub(super) struct Folded {
    pub state: SubjectState,
    /// How many Blocks its own lines draw.
    shown: usize,
    /// What a rebuild of those takes, where later lines landed on them too.
    records: Option<VecDeque<Record>>,
    /// The last line folded.
    read: u64,
}

impl Folded {
    /// Fold `stretch`, which starts at `start` unless the conversation does.
    /// It is only as long as its reader made it, so nothing limits it here.
    /// `ended`: the calls a Connect ended since.
    pub fn alone(
        known_as: &Subject,
        start: Option<Place>,
        stretch: Stretch,
        ended: &BTreeMap<String, bool>,
    ) -> Option<Self> {
        let mut alone = Activity::new(ActivityLimits::NONE);
        let Stretch {
            standing,
            before,
            lines,
            owed,
        } = stretch;
        for line in before {
            alone.line(line);
        }
        // The line that first showed it to be a Subagent may not be here.
        if let Subject::Subagent(key) = known_as {
            alone.ensure_agent(alone.resolve(key));
        }
        if let Some(start) = start {
            let state = alone.state_mut(known_as)?;
            state.status = standing.status;
            state.went_on = standing.went_on;
            state.older = Some(start);
            state.transcript.hide();
            state.transcript.stand(standing.transcript.clone());
            state.start = Some(Start {
                at: start.offset(),
                standing,
            });
        }
        for line in lines {
            alone.line(line);
        }
        let state = alone.state_mut(known_as)?;
        let shown = state.transcript.blocks().len();
        state.transcript.forget_phase();
        let records = (!owed.is_empty()).then(|| state.records.clone());
        for line in owed {
            alone.line(line);
        }
        let read = alone.sequence;
        let mut state = match alone.resolve_subject(known_as) {
            Subject::Main => alone.main,
            Subject::Subagent(key) => alone.agents.remove(&key)?.state,
        };
        if state.end(ended) {
            state.rebuild(ActivityLimits::NONE);
        }
        Some(Self {
            state,
            shown,
            records,
            read,
        })
    }
}

impl SubjectState {
    /// Whether its log has what is not here.
    pub(super) fn opened(&self) -> bool {
        !self.before.is_empty()
    }

    /// Where the thing `name` names began, if before all that is here.
    fn placed(&self, name: &str) -> Option<u64> {
        self.before
            .iter()
            .find_map(|before| before.names.place(name).filter(|at| *at < before.end))
    }

    /// Whether item `id` of kind `kind` began before all that is here.
    pub(super) fn began_before(&self, kind: &str, id: &str) -> bool {
        self.opened() && self.placed(&Names::item(kind, id)).is_some()
    }

    /// A rewind to prompt `prompt` drops what began after it, here or not.
    pub(super) fn forget_after(&mut self, prompt: &str) {
        let prompt = Names::item("prompt", prompt);
        for before in &mut self.before {
            let at = before.names.place(&prompt).unwrap_or(before.end);
            before.end = before.end.min(at);
        }
    }

    /// Whether `input` speaks only of a row that is not here.
    pub(super) fn reaches_back(&self, input: &Input) -> bool {
        if !self.opened() {
            return false;
        }
        if let Input::Event(SessionEvent::ReasoningSummaryPart {
            item_id,
            summary_index,
            ..
        }) = input
        {
            let part = Names::part(item_id, *summary_index);
            let row = self.transcript.reasoning_part(item_id, *summary_index);
            return row.is_none() && self.placed(&part).is_some();
        }
        let Some(call) = call_of(input) else {
            return false;
        };
        // Of a call with no row of its own a report still says something.
        let reports = matches!(input, Input::Event(SessionEvent::Progress { .. }));
        let began = self.began_before("tool", call) || !reports && self.began_before("call", call);
        began && !self.transcript.holds(call)
    }

    /// What the limits are while all this shows.
    pub(super) fn limited(&self, limits: ActivityLimits) -> ActivityLimits {
        match self.shows {
            Shows::ScrolledBack => ActivityLimits {
                dedup_ids_per_subject: limits.dedup_ids_per_subject,
                ..ActivityLimits::NONE
            },
            _ => limits,
        }
    }

    /// Whether some of its history is not here, and its log has it.
    pub(super) fn parted(&self) -> bool {
        self.shows == Shows::Nothing || self.older.is_some()
    }

    /// Show nothing from here on, answering what did.
    pub(super) fn let_go(&mut self) -> Vec<transcript::BlockId> {
        self.shows = Shows::Nothing;
        let evicted = self
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        self.transcript.hide_all();
        self.transcript.set_earlier_dropped(true);
        evicted
    }

    /// Show `page`, this Subject's newest, in place of what was held. How the
    /// Subject stands is held already: `page` says it only of its own lines.
    pub(super) fn adopt(&mut self, page: Self, limits: ActivityLimits) -> transcript::Update {
        let mut held = std::mem::replace(self, page);
        let mut runtime = RuntimeState::capture(&held);
        // The page has the time of each call that is over.
        runtime.timings.extend(std::mem::take(&mut self.timings));
        runtime.restore(self);
        self.coverage = held.coverage;
        self.seen = held.seen;
        self.seen_order = held.seen_order;
        self.retracted = held.retracted;
        self.retracted_order = held.retracted_order;
        self.before = std::mem::take(&mut held.before);
        self.ended = std::mem::take(&mut held.ended);
        self.revision = held.revision.wrapping_add(1);
        let evicted = self.transcript.keep_at_most(limits.blocks_per_subject);
        if !evicted.is_empty() {
            self.truncated = true;
        }
        self.keep_to(limits, Default::default());
        self.transcript
            .set_earlier_dropped(self.truncated || self.older.is_some());
        transcript::Update {
            dirty: self
                .transcript
                .blocks()
                .iter()
                .map(|block| block.id)
                .collect(),
            ..Default::default()
        }
    }

    /// A Connect ends every call that runs here.
    pub(super) fn note_ended(&mut self) {
        if !self.opened() {
            return;
        }
        for call in self.transcript.running() {
            let mut records = self.records.iter();
            let told = records.any(|record| settles(&record.input, &call));
            self.ended.insert(call, told);
        }
    }

    /// End `ended` where a Connect did: each after the last it said before.
    /// Answers whether a rebuild now draws any otherwise.
    fn end(&mut self, ended: &BTreeMap<String, bool>) -> bool {
        let calls = self
            .records
            .iter()
            .filter_map(|record| call_of(&record.input));
        let calls: BTreeSet<_> = calls.map(str::to_owned).collect();
        let mut ends = false;
        for (call, told) in ended.iter().filter(|(call, _)| calls.contains(*call)) {
            let mut records = self.records.iter();
            let settled = records.position(|record| !told && settles(&record.input, call));
            let until = settled.unwrap_or(self.records.len());
            let mut before = self.records.range(..until);
            let last = before.rposition(|record| call_of(&record.input) == Some(call));
            let Some(last) = last else {
                continue;
            };
            let spares: BTreeSet<_> = calls
                .iter()
                .filter(|other| *other != call)
                .cloned()
                .collect();
            let ended = |next: &Record| {
                next.input == Input::Retired && next.spares.as_ref() == Some(&spares)
            };
            if self.records.get(last + 1).is_some_and(ended) {
                continue;
            }
            self.transcript.apply_sparing(Input::Retired, &spares);
            let end = Record {
                input: Input::Retired,
                bytes: 0,
                stream: None,
                content_id: None,
                spares: Some(spares),
                ..self.records[last].clone()
            };
            self.records.insert(last + 1, end);
            ends = true;
        }
        ends
    }

    fn prepend(&mut self, page: Folded) -> transcript::Update {
        // A row still held has heard more; any other timing came with a page
        // that only carried part of the call.
        for (call, timing) in page.state.timings {
            let held = self.timings.entry(call);
            if self.transcript.draws(held.key()) {
                held.or_insert(timing);
            } else {
                held.insert_entry(timing);
            }
        }
        self.timings_revision = self.timings_revision.saturating_add(1);
        let (update, ids) = self.transcript.prepend(page.state.transcript, page.shown);
        // The page has the lines of the rows held until now.
        let start = self.start.as_ref().map_or(0, |start| start.at);
        self.records.retain(|record| record.sequence >= start);
        let mut records = page.records.unwrap_or(page.state.records);
        for record in &mut records {
            record.reach = record.reach.and_then(|row| ids.get(&row).copied());
        }
        records.append(&mut self.records);
        self.records = records;
        let ended = std::mem::take(&mut self.ended);
        self.end(&ended);
        self.ended = ended;
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.start = page.state.start;
        self.older = page.state.older;
        self.shows = Shows::ScrolledBack;
        self.transcript.set_earlier_dropped(self.older.is_some());
        update
    }
}

/// Whether `input` is the result of `call`, and not only that it runs on in
/// the background.
fn settles(input: &Input, call: &str) -> bool {
    matches!(
        input,
        Input::Event(SessionEvent::ToolCompleted { id, result, .. })
            if id == call && !matches!(result, ToolResult::Background { .. })
    )
}

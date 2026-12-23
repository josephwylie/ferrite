//! An Activity that lives on from the newest page of its log, and the older
//! pages, which are rows to read and nothing it holds.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use super::{
    Activity, ActivityInput, ActivityLimits, ActivityUpdate, AgentInfo, AgentKey, AgentRan,
    AgentState, Record, RowKey, RuntimeState, Start, Subject, SubjectState, ToolTiming, TranscriptCoverage,
};
use crate::thread_log::page::{Line, Opening, Page, Place, Span, Stretch};
use crate::transcript::{Block, BlockId};

/// Who a Thread's Subagents are, and how each stands where its log ends.
#[derive(Clone, Serialize, Deserialize)]
pub struct Roster {
    agents: Vec<Known>,
    /// The names each Subagent gave up, by the one it goes by now.
    names: BTreeMap<AgentKey, Vec<AgentKey>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Known {
    info: AgentInfo,
    discovered: u64,
    last_heard: u64,
    ran: Option<AgentRan>,
    /// A page of no lines, where the log ends: what it goes on from while
    /// nobody reads it.
    rest: Page,
}

/// How a Subject stands where its log ends, and what it was told by id and
/// what was taken back, oldest first: what its newest page goes on from
/// beside its rows.
#[derive(Clone, Serialize, Deserialize)]
pub struct ToldIds {
    coverage: TranscriptCoverage,
    runtime: RuntimeState,
    seen: VecDeque<String>,
    retracted: VecDeque<String>,
}

/// One page's rows as the log told them up to `span.read`. Nothing changes
/// them: when a later line lands here the page is read again.
pub struct Rows {
    pub span: Span,
    pub blocks: Vec<Block>,
    /// The name of each of `blocks`.
    pub keys: Vec<RowKey>,
    pub timings: HashMap<String, ToolTiming>,
}

impl Rows {
    pub(super) fn keyed(&self) -> impl Iterator<Item = (RowKey, &Block)> {
        self.keys.iter().copied().zip(&self.blocks)
    }
}

impl Roster {
    pub(super) fn of<E>(
        activity: &Activity,
        rest: impl Fn(Subject) -> Result<Page, E>,
    ) -> Result<Self, E> {
        let known = |(key, agent): (&AgentKey, &AgentState)| {
            Ok(Known {
                info: agent.info.clone(),
                discovered: agent.discovered,
                last_heard: agent.last_heard,
                ran: agent.ran,
                rest: rest(Subject::Subagent(key.clone()))?,
            })
        };
        Ok(Self {
            agents: activity
                .agents
                .iter()
                .map(known)
                .collect::<Result<_, E>>()?,
            names: activity.aliased_by.clone(),
        })
    }

    /// Know what this says, in an Activity that knows nothing yet.
    fn seat(self, activity: &mut Activity) {
        for (now, given_up) in &self.names {
            let aliases = given_up.iter().map(|name| (name.clone(), now.clone()));
            activity.aliases.extend(aliases);
        }
        activity.aliased_by = self.names;
        activity.tree_changed = true;
        for known in self.agents {
            let key = known.info.key.clone();
            let agent = AgentState {
                info: known.info,
                state: known.rest.leaves(activity.limits),
                discovered: known.discovered,
                last_heard: known.last_heard,
                sorted_working: false,
                ran: known.ran,
            };
            activity.agents.insert(key.clone(), agent);
            activity.show(known.rest);
            let agent = activity.agents.get_mut(&key).expect("just met");
            agent.state.hidden = true;
        }
    }
}

impl Page {
    /// Its Subject as its log leaves it, with no rows.
    fn leaves(&self, limits: ActivityLimits) -> SubjectState {
        let mut state = SubjectState::new(limits);
        if let Some(told) = &self.told {
            told.runtime.clone().restore(&mut state);
        }
        state
    }

    /// The rows this page draws: a function of the lines in it alone.
    pub fn rows(self) -> Option<Rows> {
        let span = self.span;
        let (mut state, shown) = Activity::alone(self)?;
        while let Ok(answer) = state.highlights.try_recv() {
            state.transcript.apply(answer);
        }
        let rows = state.keyed().take(shown);
        let (keys, blocks) = rows.map(|(key, row)| (key, row.clone())).unzip();
        Some(Rows {
            span,
            blocks,
            keys,
            timings: std::mem::take(&mut state.timings),
        })
    }
}

/// How many rows a Subagent nobody reads may draw before they are cut away.
const UNREAD_ROWS: usize = 64;

impl Activity {
    /// The Thread as its log leaves it, living on from Main's newest page.
    /// Every Subagent is known, and goes on hidden until `show`. It lets
    /// nothing fall away: what goes would take with it what later lines need,
    /// and a page begins where nothing does. Each line is heard by its place
    /// (`hear`).
    pub fn open(opening: Opening) -> Self {
        let Opening { outline, newest } = opening;
        let mut activity = Self::new(ActivityLimits::NONE);
        activity.paged = true;
        activity.main = newest.leaves(activity.limits);
        outline.roster.seat(&mut activity);
        activity.show(newest);
        activity.settle_order();
        activity
    }

    /// Hear `input`: the line at `place`, or what no line of the log says.
    /// Places are how `show` knows a page to be older than what was heard,
    /// and what names a row (`RowKey`).
    pub fn hear(&mut self, place: Option<Place>, input: ActivityInput) -> ActivityUpdate {
        self.said = place.map_or(self.said, Place::offset);
        self.sequence = place.map_or(self.unsaid(), Place::offset);
        let mut update = self.take(input);
        if place.is_some() && !update.rejected {
            for subject in &update.changed {
                if let Some(state) = self.state_mut(subject) {
                    state.heard = place.map_or(state.heard, Place::offset);
                }
            }
        }
        if self.paged {
            update = self.cut_hidden(update);
        }
        update
    }

    /// After the last line, and before any that is still to come.
    fn unsaid(&self) -> u64 {
        self.said + 1
    }

    /// Live on from `page`, the newest of its Subject. Whatever rows it had
    /// go. Refused when the Subject has heard a line after the last that
    /// `page` was read from, which it would lose.
    pub fn show(&mut self, page: Page) -> ActivityUpdate {
        let subject = self.resolve_subject(&page.subject);
        let (limits, read) = (self.limits, page.span.read.offset());
        let told = page.told.clone();
        let late = |held: &&mut SubjectState| held.heard <= read;
        let page = Self::alone(page);
        let (Some(told), Some((page, _)), Some(held)) =
            (told, page, self.state_mut(&subject).filter(late))
        else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        let blocks = held.adopt(page, told, limits);
        held.heard = read;
        self.said = self.said.max(read);
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Nobody reads `subject`, a Subagent, any more: hold none of its rows but
    /// those that are still open, and go on from there.
    pub fn hide(&mut self, subject: &Subject) {
        let at = Place::at(self.unsaid());
        let limits = self.limits;
        if let Some(state) = self.state_mut(subject) {
            state.hidden = true;
            state.cut(at, state.unread(), limits);
        }
    }

    /// Cut away what the Subagents nobody reads drew, and say nothing of it.
    fn cut_hidden(&mut self, mut update: ActivityUpdate) -> ActivityUpdate {
        for subject in &update.changed {
            let long = self.state_mut(subject).is_some_and(|state| {
                state.hidden && state.transcript.blocks().len() > UNREAD_ROWS
            });
            if long {
                self.hide(subject);
            }
        }
        update.blocks.retain(|(subject, _)| {
            let state = self.state(subject);
            state.is_some_and(|state| !state.hidden)
        });
        update
    }

    /// Where the page `subject` lives on from starts in the log. The rows
    /// before it are pages to read. `None` while it is hidden.
    pub(super) fn starts_at(&self, subject: &Subject) -> Option<Place> {
        let state = self.state(subject)?;
        let start = state.start.as_ref().map_or(0, |start| start.at);
        (!state.hidden).then_some(Place::at(start))
    }

    /// The rows of the page `subject` lives on from.
    pub(super) fn keyed(&self, subject: &Subject) -> impl Iterator<Item = (RowKey, &Block)> {
        let state = self.state(subject).filter(|state| !state.hidden);
        state.into_iter().flat_map(SubjectState::keyed)
    }

    /// The rows of older pages that lines may still land on, as they are now.
    pub(super) fn unseen(&self, subject: &Subject) -> impl Iterator<Item = (RowKey, &Block)> {
        let state = self.state(subject);
        state.into_iter().flat_map(|state| {
            let rows = state.transcript.unseen().iter();
            rows.filter_map(|row| Some((state.authors.get(&row.id)?.key, row)))
        })
    }

    /// Those of them that changed since last asked.
    pub(super) fn landed(&mut self, subject: &Subject) -> Vec<(RowKey, BlockId)> {
        let Some(state) = self.state_mut(subject) else {
            return Vec::new();
        };
        let rows = state.transcript.landed().into_iter();
        rows.filter_map(|row| Some((state.authors.get(&row)?.key, row)))
            .collect()
    }

    fn state(&self, subject: &Subject) -> Option<&SubjectState> {
        match subject {
            Subject::Main => Some(&self.main),
            Subject::Subagent(key) => Some(&self.agents.get(&self.resolve(key))?.state),
        }
    }

    /// Fold `page` by itself, answering how many Blocks its own lines draw.
    /// It is only as long as its reader made it, so nothing limits it here.
    pub(super) fn alone(page: Page) -> Option<(SubjectState, usize)> {
        let goes_on = page.goes_on();
        let mut alone = Self::new(ActivityLimits::NONE);
        let Stretch {
            standing,
            before,
            lines,
            owed,
        } = page.stretch;
        for line in before {
            alone.line(line);
        }
        // The line that first showed it to be a Subagent may not be here.
        if let Subject::Subagent(key) = &page.known_as {
            alone.ensure_agent(alone.resolve(key));
        }
        let state = alone.state_mut(&page.known_as)?;
        if goes_on {
            state.status = standing.status;
            state.went_on = standing.went_on;
            state.transcript.hide();
            state.transcript.stand(standing.transcript.clone());
            state.start = Some(Start {
                at: page.span.start.offset(),
                standing,
            });
        }
        for line in lines {
            alone.line(line);
        }
        let transcript = &mut alone.state_mut(&page.known_as)?.transcript;
        let shown = transcript.blocks().len();
        transcript.forget_phase();
        for line in owed {
            alone.line(line);
        }
        let mut state = match alone.resolve_subject(&page.known_as) {
            Subject::Main => alone.main,
            Subject::Subagent(key) => alone.agents.remove(&key)?.state,
        };
        if let Some(told) = page.told {
            state.seen = told.seen.iter().cloned().collect();
            state.seen_order = told.seen;
            state.retracted = told.retracted.iter().cloned().collect();
            state.retracted_order = told.retracted;
        }
        Some((state, shown))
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

impl SubjectState {
    pub(super) fn told(&self) -> ToldIds {
        let mut runtime = RuntimeState::capture(self);
        // They show on rows, and come with the page that draws those.
        runtime.timings.clear();
        ToldIds {
            coverage: self.coverage,
            runtime,
            seen: self.seen_order.clone(),
            retracted: self.retracted_order.clone(),
        }
    }

    fn keyed(&self) -> impl Iterator<Item = (RowKey, &Block)> {
        let rows = self.transcript.blocks().iter();
        rows.map(|row| (self.authors[&row.id].key, row))
    }

    /// Hold `page`, this Subject's newest, and nothing else. `told` says how
    /// the log leaves it, and what is held, what only a live Subject knows.
    pub(super) fn adopt(
        &mut self,
        page: SubjectState,
        told: ToldIds,
        limits: ActivityLimits,
    ) -> crate::transcript::Update {
        let held = std::mem::replace(self, page);
        let mut runtime = RuntimeState::capture(&held);
        runtime.transcript = told.runtime.transcript.live_as(runtime.transcript);
        runtime.transcript.run_calls_of(&self.transcript);
        runtime.timings.extend(std::mem::take(&mut self.timings));
        runtime.restore(self);
        self.coverage = told.coverage;
        self.revision = held.revision.wrapping_add(1);
        let evicted: Vec<_> = held
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        self.redraw(held.records, held.transcript.drafts(), limits);
        self.transcript
            .set_earlier_dropped(self.truncated || self.start.is_some());
        crate::transcript::Update {
            dirty: self
                .transcript
                .blocks()
                .iter()
                .map(|block| block.id)
                .collect(),
            evicted,
            ..Default::default()
        }
    }
}

impl SubjectState {
    /// Draw again the calls still being written, `drafts` among `records`,
    /// where they stood: no page has them.
    fn redraw(
        &mut self,
        records: VecDeque<Record>,
        drafts: &BTreeSet<String>,
        limits: ActivityLimits,
    ) {
        if drafts.is_empty() {
            return;
        }
        let of_a_draft = |record: &Record| {
            let call = super::drafted(&record.input);
            call.is_some_and(|call| drafts.contains(call))
        };
        for draft in records.into_iter().filter(of_a_draft) {
            let at = self.records.partition_point(|it| it.sequence < draft.sequence);
            self.bytes += draft.bytes;
            self.records.insert(at, draft);
        }
        self.rebuild(limits);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl RowKey {
    /// The line that began the row.
    pub fn line(self) -> Place {
        self.line
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Activity {
    /// The name of each row of `subject`.
    pub fn keys(&self, subject: &Subject) -> Vec<RowKey> {
        self.keyed(subject).map(|(key, _)| key).collect()
    }

    /// Everything of `subject` that a later event reads and no row shows,
    /// for a check that two Activities go on alike.
    /// `than`: the one of the two that holds fewer calls.
    pub fn carried(
        &self,
        subject: &Subject,
        than: &Activity,
        started: &std::collections::BTreeSet<String>,
    ) -> Vec<(&'static str, String)> {
        let calls = match subject {
            Subject::Main => than.main.transcript.calls(),
            Subject::Subagent(key) => than.agents[&than.resolve(key)].state.transcript.calls(),
        };
        let state = match subject {
            Subject::Main => &self.main,
            Subject::Subagent(key) => &self.agents[&self.resolve(key)].state,
        };
        let running: std::collections::BTreeSet<_> = state
            .timings
            .iter()
            .filter(|(_, timing)| matches!(timing, ToolTiming::Running(_)))
            .map(|(call, _)| call)
            .collect();
        let mut carried = vec![
            ("went_on", format!("{:?}", state.went_on)),
            ("seen", format!("{:?}", state.seen_order)),
            ("retracted", format!("{:?}", state.retracted_order)),
            ("running clocks", format!("{running:?}")),
        ];
        carried.extend(state.transcript.carried(&calls, started));
        carried
    }
}

//! An Activity that lives on from the newest page of its log, and the older
//! pages, which are rows to read and nothing it holds.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use super::gone::Gone;
use super::ids::Ids;
use super::{
    Activity, ActivityInput, ActivityLimits, ActivityUpdate, AgentInfo, AgentKey, AgentRan,
    AgentState, Record, RuntimeState, Start, Subject, SubjectState, ToolTiming, TranscriptCoverage,
};
use crate::thread_log::page::{Line, Opening, Page, Place, Stretch};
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
    /// What it goes on from while nobody reads it: a page of no lines, where
    /// the log ends, or the last piece while its last row is unfinished.
    rest: Page,
}

/// How a Subject stands where its log ends, and what it was told by id and
/// what was taken back, oldest first: what its newest page goes on from
/// beside its rows.
#[derive(Clone, Serialize, Deserialize)]
pub struct ToldIds {
    coverage: TranscriptCoverage,
    runtime: RuntimeState,
    seen: Ids,
    retracted: Ids,
    /// What its rows before the page say.
    gone: Gone,
}

impl ToldIds {
    /// `start`: where the page does.
    pub(super) fn of(state: &SubjectState, start: Place) -> Self {
        let mut runtime = RuntimeState::capture(state);
        // They show on rows, and come with the page that draws those.
        runtime.timings.clear();
        Self {
            coverage: state.coverage,
            runtime,
            seen: state.seen.clone(),
            retracted: state.retracted.clone(),
            gone: state.gone_before(start),
        }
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
        let mut state = SubjectState::new(limits, true);
        if let Some(told) = &self.told {
            told.runtime.clone().restore(&mut state);
        }
        state
    }

    /// The rows this page draws and how long their calls took: a function of
    /// the lines in it alone.
    pub(super) fn rows(self) -> (Vec<Block>, HashMap<String, ToolTiming>) {
        let (mut state, shown) = Activity::alone(self);
        while let Ok(answer) = state.highlights.try_recv() {
            state.transcript.apply(answer);
        }
        let blocks = state.transcript.blocks()[..shown].to_vec();
        // Those of a call that only runs on through here are another page's.
        let mut timings = std::mem::take(&mut state.timings);
        let calls: BTreeSet<_> = blocks.iter().filter_map(|row| row.body.call()).collect();
        timings.retain(|call, _| calls.contains(call));
        (blocks, timings)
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
    pub(super) fn open(opening: Opening) -> Self {
        let Opening { roster, newest } = opening;
        let mut activity = Self::placed(ActivityLimits::NONE);
        activity.paged = true;
        activity.main = newest.leaves(activity.limits);
        roster.seat(&mut activity);
        activity.show(newest);
        activity.settle_order();
        activity
    }

    /// One that hears each line by its place, which names the rows it begins.
    pub fn placed(limits: ActivityLimits) -> Self {
        let mut activity = Self::new(limits);
        activity.main.placed = true;
        activity
    }

    /// Hear `input`: the line at `place`, or what no line of the log says.
    /// Places are how `show` knows a page to be older than what was heard,
    /// and what names a row (`BlockId`).
    pub fn hear(&mut self, place: Option<Place>, input: ActivityInput) -> ActivityUpdate {
        self.said = place.map_or(self.said, Place::offset);
        self.sequence = place.map_or(self.unsaid(), Place::offset);
        let mut update = self.take(input);
        if let Some(place) = place.filter(|_| !update.rejected) {
            for subject in &update.changed {
                if let Some(state) = self.state_mut(subject) {
                    state.heard = place.offset();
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
    pub(super) fn show(&mut self, mut page: Page) -> ActivityUpdate {
        let subject = self.resolve_subject(&page.subject);
        let (limits, read) = (self.limits, page.span.read.offset());
        let told = page.told.take();
        let late = |state: &&mut SubjectState| state.heard <= read;
        let (page, _) = Self::alone(page);
        let (Some(told), Some(state)) = (told, self.state_mut(&subject).filter(late)) else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        let blocks = state.adopt(page, told, limits);
        state.heard = read;
        self.said = self.said.max(read);
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Nobody reads `subject`, a Subagent, any more: hold none of its rows but
    /// those that are still open, and go on from there. A last row
    /// that is unfinished goes with the next cut.
    pub(super) fn hide(&mut self, subject: &Subject) {
        let at = Place::at(self.unsaid());
        let limits = self.limits;
        if let Some(state) = self.state_mut(subject) {
            state.hidden = true;
            if !state.transcript.unfinished() {
                state.cut(at, state.unread(), limits);
            }
        }
    }

    /// Cut away what the Subagents nobody reads drew, and say nothing of it.
    fn cut_hidden(&mut self, mut update: ActivityUpdate) -> ActivityUpdate {
        for subject in &update.changed {
            let long = self
                .state_mut(subject)
                .is_some_and(|state| state.hidden && state.transcript.blocks().len() > UNREAD_ROWS);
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

    /// The last line `subject` heard, or was read with its page.
    pub(super) fn heard(&self, subject: &Subject) -> Option<Place> {
        Some(Place::at(self.state(subject)?.heard))
    }

    /// The rows of the page `subject` lives on from.
    pub(super) fn here(&self, subject: &Subject) -> &[Block] {
        let state = self.state(subject).filter(|state| !state.hidden);
        state.map_or(&[], |state| state.transcript.blocks())
    }

    /// The rows of older pages that lines may still land on, as they are now.
    pub(super) fn unseen(&self, subject: &Subject) -> &[Block] {
        let state = self.state(subject);
        state.map_or(&[], |state| state.transcript.unseen())
    }

    /// Those of them that changed since last asked.
    pub(super) fn landed(&mut self, subject: &Subject) -> BTreeSet<BlockId> {
        let state = self.state_mut(subject);
        state.map_or(BTreeSet::new(), |state| state.transcript.landed())
    }

    fn state(&self, subject: &Subject) -> Option<&SubjectState> {
        match subject {
            Subject::Main => Some(&self.main),
            Subject::Subagent(key) => Some(&self.agents.get(&self.resolve(key))?.state),
        }
    }

    /// Fold `page` by itself, answering how many Blocks its own lines draw.
    /// It is only as long as its reader made it, so nothing limits it here.
    pub(super) fn alone(page: Page) -> (SubjectState, usize) {
        let goes_on = page.goes_on();
        let mut alone = Self::placed(ActivityLimits::NONE);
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
        let known = "met above";
        let state = alone.state_mut(&page.known_as).expect(known);
        if goes_on {
            state.status = standing.status;
            state.last_status = standing.last_status;
            state.transcript.set_unseen();
            state.transcript.go_on_from(standing.transcript.clone());
            state.start = Some(Start {
                at: page.span.start.offset(),
                standing,
            });
        }
        for line in lines {
            alone.line(line);
        }
        let transcript = &mut alone.state_mut(&page.known_as).expect(known).transcript;
        let shown = transcript.blocks().len();
        transcript.forget_phase();
        for line in owed {
            alone.line(line);
        }
        let state = match alone.resolve_subject(&page.known_as) {
            Subject::Main => alone.main,
            Subject::Subagent(key) => alone.agents.remove(&key).expect(known).state,
        };
        (state, shown)
    }

    pub(super) fn line(&mut self, line: Line) -> ActivityUpdate {
        self.sequence = line.place.offset();
        let Some(input) = line.record.input() else {
            return ActivityUpdate::default();
        };
        let update = self.replay(input);
        for (subject, call, took) in line.record.durations() {
            if let Some(state) = self.state_mut(&subject) {
                state.transcript.timed(&call);
                state.timings.insert(call, ToolTiming::Done(took));
            }
        }
        update
    }
}

impl SubjectState {
    /// Hold `page`, this Subject's newest, and nothing else. `told` says how
    /// the log leaves it, and what it was, what only a live Subject knows.
    pub(super) fn adopt(
        &mut self,
        page: SubjectState,
        told: ToldIds,
        limits: ActivityLimits,
    ) -> crate::transcript::Update {
        let was = std::mem::replace(self, page);
        let mut runtime = RuntimeState::capture(&was);
        runtime.transcript = told.runtime.transcript.live_as(runtime.transcript);
        runtime.transcript.run_calls_of(&self.transcript);
        runtime.timings.extend(std::mem::take(&mut self.timings));
        runtime.restore(self);
        self.coverage = told.coverage;
        self.seen = told.seen;
        self.retracted = told.retracted;
        self.gone = told.gone;
        self.revision = was.revision.wrapping_add(1);
        let evicted: Vec<_> = was
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        self.redraw(was.records, was.transcript.drafts(), limits);
        self.gone.has_back(self.transcript.unseen());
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
            let at = self
                .records
                .partition_point(|it| it.sequence < draft.sequence);
            self.bytes += draft.bytes;
            self.records.insert(at, draft);
        }
        self.rebuild(limits);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Activity {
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
            ("last status", format!("{:?}", state.last_status)),
            (
                "seen",
                format!("{:?}", state.seen.iter().collect::<Vec<_>>()),
            ),
            (
                "retracted",
                format!("{:?}", state.retracted.iter().collect::<Vec<_>>()),
            ),
            ("running clocks", format!("{running:?}")),
        ];
        carried.extend(state.transcript.carried(&calls, started));
        carried
    }
}

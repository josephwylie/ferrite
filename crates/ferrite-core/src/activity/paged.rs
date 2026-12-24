//! An Activity that lives on from the newest page of its log, and the older
//! pages, which are rows to read and nothing it holds.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use super::ids::Ids;
use super::{
    Activity, ActivityInput, ActivityLimits, ActivityRuntime, ActivityUpdate, AgentInfo, AgentKey,
    AgentRan, AgentState, Effect, Record, RuntimeState, Start, Subject, SubjectState, ToolTiming,
    TranscriptCoverage,
};
use crate::clock::Moment;
use crate::thread_log::heard::Heard;
use crate::thread_log::page::{Line, Opening, Page, Place, Stretch};
use crate::transcript::{Block, BlockId, Input};
use crate::SessionEvent;

/// What a Thread is beside its log at one moment: what runs, since when,
/// and what it waits on. The log up to then and this are the whole of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Live {
    runtime: ActivityRuntime,
    end: Place,
}

impl Live {
    /// `activity`, which heard every line before `end` and none after.
    pub fn of(activity: &Activity, end: Place) -> Self {
        Self::new(activity.runtime(), end)
    }

    /// One whose Activity held `runtime` where the log ended at `end`.
    pub fn new(mut runtime: ActivityRuntime, end: Place) -> Self {
        // How long the others took is on their lines.
        let agents = runtime.agents.iter_mut().map(|(_, agent)| agent);
        for state in agents.chain([&mut runtime.main]) {
            let runs = |timing: &ToolTiming| matches!(timing, ToolTiming::Running(_));
            state.timings.retain(|_, timing| runs(timing));
        }
        Self { runtime, end }
    }

    /// Each time it holds, in one order: to be told as another computer
    /// reads it.
    pub(crate) fn times(&mut self, each: &mut dyn FnMut(Moment)) {
        let Self { runtime, end: _ } = self;
        let agents = runtime.agents.iter_mut().map(|(_, agent)| agent);
        for state in agents.chain([&mut runtime.main]) {
            state.transcript.times(each);
            let mut timings: Vec<_> = state.timings.iter_mut().collect();
            timings.sort_unstable_by_key(|(call, _)| *call);
            for (_, timing) in timings {
                if let ToolTiming::Running(since) = timing {
                    each(Moment::Instant(since));
                }
            }
        }
    }

    /// Where the log ended then: the place its next line takes.
    pub fn end(&self) -> Place {
        self.end
    }
}

/// Who a Thread's Subagents are, and how each Subject stands where its log
/// ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Roster {
    main: ToldIds,
    agents: Vec<Known>,
    /// The names each Subagent gave up, by the one it goes by now.
    names: BTreeMap<AgentKey, Vec<AgentKey>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    info: AgentInfo,
    discovered: u64,
    last_heard: u64,
    ran: Option<AgentRan>,
    told: ToldIds,
    /// What it goes on from while nobody reads it: a page of no lines, where
    /// the log ends, or the last piece while its last row is unfinished.
    rest: Page,
}

/// How a Subject stands where its log ends, and what it was told by id and
/// what was taken back, oldest first: all of it but its rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ToldIds {
    coverage: TranscriptCoverage,
    runtime: RuntimeState,
    seen: Ids,
    retracted: Ids,
}

impl ToldIds {
    fn of(state: &SubjectState) -> Self {
        let mut runtime = RuntimeState::capture(state);
        // They show on rows, and come with the page that draws those.
        runtime.timings.clear();
        Self {
            coverage: state.coverage,
            runtime,
            seen: state.seen.clone(),
            retracted: state.retracted.clone(),
        }
    }

    /// Its Subject with no rows.
    fn leaves(self, limits: ActivityLimits) -> SubjectState {
        let mut state = SubjectState::new(limits, true);
        self.runtime.restore(&mut state);
        state.coverage = self.coverage;
        state.seen = self.seen;
        state.retracted = self.retracted;
        state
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
                told: ToldIds::of(&agent.state),
                rest: rest(Subject::Subagent(key.clone()))?,
            })
        };
        Ok(Self {
            main: ToldIds::of(&activity.main),
            agents: activity
                .agents
                .iter()
                .map(known)
                .collect::<Result<_, E>>()?,
            names: activity.aliased_by.clone(),
        })
    }

    /// Know what this says, in an Activity that knows nothing yet.
    pub(super) fn seat(self, activity: &mut Activity) {
        for (now, given_up) in &self.names {
            let aliases = given_up.iter().map(|name| (name.clone(), now.clone()));
            activity.aliases.extend(aliases);
        }
        activity.main = self.main.leaves(activity.limits);
        activity.aliased_by = self.names;
        activity.tree_changed = true;
        for known in self.agents {
            let key = known.info.key.clone();
            let agent = AgentState {
                info: known.info,
                state: known.told.leaves(activity.limits),
                discovered: known.discovered,
                last_heard: known.last_heard,
                sorted_working: false,
                ran: known.ran,
            };
            activity.agents.insert(key.clone(), agent);
            activity.show(known.rest, Vec::new());
            let agent = activity.agents.get_mut(&key).expect("just met");
            agent.state.hidden = true;
        }
    }
}

impl Page {
    /// The rows this page draws and how long their calls took: a function of
    /// the lines in it alone.
    pub fn rows(self) -> (Vec<Block>, HashMap<String, ToolTiming>) {
        let Alone { mut state, shown, .. } = Activity::alone(self, Vec::new());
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

    /// Those of its rows that `names` spans.
    pub fn rows_of(self, names: &RangeInclusive<BlockId>) -> Vec<Block> {
        let (mut rows, _) = self.rows();
        rows.retain(|row| names.contains(&row.id));
        rows
    }
}

/// A page folded by itself.
pub(super) struct Alone {
    pub state: SubjectState,
    /// How many Blocks its own lines draw.
    shown: usize,
    /// Whether a line after it reaches back to before it.
    back: bool,
}

/// How many rows a Subagent nobody reads may draw before they are cut away.
const UNREAD_ROWS: usize = 64;

impl Activity {
    /// The Thread as it is, or as its log leaves it when nothing says more
    /// (`Opening::live`), living on from Main's newest page.
    /// Every Subagent is known, and goes on hidden until `show`. It lets
    /// nothing fall away: what goes would take with it what later lines need,
    /// and a page begins where nothing does. Each line is heard by its place
    /// (`hear`).
    pub(super) fn open(opening: Opening) -> Self {
        let Opening {
            roster,
            newest,
            live,
        } = opening;
        let mut activity = Self::unheard();
        activity.said = newest.span.read.offset();
        roster.seat(&mut activity);
        activity.show(newest, Vec::new());
        activity.sequence = activity.unsaid();
        if let Some(live) = live {
            activity.take_up(live);
        }
        activity.settle_order();
        activity
    }

    /// One that lives on by its log's pages, and heard nothing yet.
    pub(super) fn unheard() -> Self {
        let mut activity = Self::placed(ActivityLimits::NONE);
        activity.paged = true;
        activity
    }

    /// One that hears each line by its place, which names the rows it begins.
    pub fn placed(limits: ActivityLimits) -> Self {
        let mut activity = Self::new(limits);
        activity.main.placed = true;
        activity
    }

    /// Be what `live` says, over what the log says of how long calls took.
    fn take_up(&mut self, live: Live) {
        let mut runtime = live.runtime;
        let agents = runtime.agents.iter_mut();
        let agents = agents.map(|(key, state)| (Subject::Subagent(key.clone()), state));
        for (subject, state) in agents.chain([(Subject::Main, &mut runtime.main)]) {
            if let Some(logged) = self.state(&subject) {
                // It names no call whose row it had let go of.
                state.transcript.run_calls_of_too(&logged.transcript);
                for (call, took) in &logged.timings {
                    state.timings.entry(call.clone()).or_insert(*took);
                }
            }
        }
        self.restore_runtime(runtime);
    }

    /// Hear what the Thread did, by its place, which names the rows it begins
    /// (`BlockId`).
    pub fn hear(&mut self, heard: Heard) -> ActivityUpdate {
        let place = heard.place();
        self.said = place.map_or(self.said, Place::offset);
        self.sequence = place.map_or(self.unsaid(), Place::offset);
        let mut update = self.take(heard.into_input());
        if self.paged {
            update = self.cut_hidden(update);
        }
        update
    }

    /// Hear `input` as it happens. The log ends at `end`, and `log` has it say
    /// what came of this, if that is anything it keeps.
    pub(super) fn happen(
        &mut self,
        input: ActivityInput,
        end: Place,
        log: impl FnOnce(ActivityInput, &ActivityUpdate) -> Heard,
    ) -> (Heard, ActivityUpdate) {
        let unsaid = self.unsaid();
        // A call still being written is all that is drawn of no line.
        let drafts = matches!(&input, ActivityInput::Main { input, .. } if super::drafted(input).is_some());
        self.sequence = if drafts { unsaid } else { end.offset() };
        let update = self.take(input.clone());
        let heard = log(input, &update);
        match heard.place() {
            Some(place) => self.said = place.offset(),
            None if !drafts => self.unsay(end, &update),
            None => {}
        }
        let update = self.cut_hidden(update);
        (heard, update)
    }

    /// No line at `end` says what was just heard, so another will stand there.
    fn unsay(&mut self, end: Place, update: &ActivityUpdate) {
        let mut rows = update.blocks.iter().flat_map(|(_, blocks)| &blocks.dirty);
        debug_assert!(rows.all(|row| row.line() != end), "a row of no line");
        let unsaid = self.unsaid();
        for subject in &update.changed {
            let state = self.state_mut(subject);
            let records = state.into_iter().flat_map(|state| state.records.iter_mut().rev());
            for record in records.take_while(|record| record.sequence == end.offset()) {
                (record.sequence, record.last) = (unsaid, unsaid);
            }
        }
    }

    /// After the last line, and before any that is still to come.
    fn unsaid(&self) -> u64 {
        self.said + 1
    }

    /// Live on from `page`, the newest of its Subject, and from `since`, the
    /// lines of it that this heard after that page was read. Whatever rows it
    /// had go. How it stands it knows: it heard all of them. Answers whether
    /// one of `since` reaches back to a page before (`reaches_back`), and
    /// `None` where it does not know the Subject.
    pub(super) fn show(&mut self, page: Page, since: Vec<Line>) -> Option<bool> {
        let subject = self.resolve_subject(&page.subject);
        let limits = self.limits;
        let Alone { state, back, .. } = Self::alone(page, since);
        self.state_mut(&subject)?.adopt(state, limits);
        Some(back)
    }

    /// Have `subject`, a Subagent nobody reads, go on from `page`, as `show`
    /// does.
    pub(super) fn refresh(&mut self, page: Page, since: Vec<Line>) -> Option<bool> {
        let subject = self.resolve_subject(&page.subject);
        let back = self.show(page, since)?;
        let state = self.state_mut(&subject)?;
        (state.hidden, state.stale) = (true, back);
        Some(back)
    }

    /// Whether what `subject`, a Subagent nobody reads, has of its rows may
    /// not be what its log says.
    pub(super) fn is_stale(&self, subject: &Subject) -> bool {
        let state = self.state(subject);
        state.is_some_and(|state| state.hidden && state.stale)
    }

    pub(super) fn set_stale(&mut self, subject: &Subject) {
        if let Some(state) = self.state_mut(subject) {
            state.stale = true;
        }
    }

    /// Every Subagent that `is_stale`.
    pub(super) fn stale(&self) -> impl Iterator<Item = Subject> + '_ {
        let subjects = self.agents.keys().cloned().map(Subject::Subagent);
        subjects.filter(|subject| self.is_stale(subject))
    }

    /// Whether the rows here of `effect`'s Subject may not be what it leaves:
    /// it rewrites or takes back words, or says more of a call, that is not
    /// on the page held, or it goes back to before that page. What lands on a
    /// call that ran as the page began is none of these: its row is here,
    /// unseen (`unseen`).
    pub(super) fn reaches_back(&self, effect: &Effect) -> bool {
        let state = self.state(&effect.subject);
        let Some((state, page)) = state.and_then(|state| Some((state, state.start.as_ref()?))) else {
            return false;
        };
        let start = page.at;
        // What the page begins with parts it from the one before.
        let within = |record: Option<&Record>| record.is_some_and(|it| it.sequence > start);
        let item = |change: &String| {
            let (kind, id) = change.split_once(':').unwrap_or_default();
            // A thought that is gone says nothing (`Gist`).
            if state.hidden && (kind == "thinking" || kind.starts_with("part")) {
                return true;
            }
            if let Some(Input::Event(SessionEvent::ReasoningSummaryPart {
                summary_index, ..
            })) = &effect.input
            {
                let row = state.transcript.reasoning_part(id, *summary_index);
                return row.is_some_and(|row| row.line().offset() > start);
            }
            // One that goes on from before the page has rows on both.
            let said = page.standing.last_item.as_ref();
            if said.is_some_and(|(item, _)| item == id) {
                return false;
            }
            let mut records = state.records.iter();
            within(records.find(|record| record.content_id.as_deref() == Some(id)))
        };
        if !effect.changes.iter().all(item) {
            return true;
        }
        let call = |id: &String| state.transcript.has_call(id);
        if let Some(cut) = effect.rewinds {
            return cut.offset() <= start;
        }
        match &effect.input {
            Some(Input::Event(
                SessionEvent::FileChanges { id, .. } | SessionEvent::ToolCompleted { id, .. },
            )) => !call(id),
            Some(Input::Event(SessionEvent::ToolSummary { ids, .. })) => !ids.iter().all(call),
            _ => false,
        }
    }

    /// Nobody reads `subject`, a Subagent, any more: hold none of its rows but
    /// those that are still open, and go on from there. A last row that is
    /// unfinished goes with the next cut.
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

    /// The rows of the page `subject` lives on from.
    pub(super) fn here(&self, subject: &Subject) -> &[Block] {
        let state = self.state(subject).filter(|state| !state.hidden);
        state.map_or(&[], |state| state.transcript.blocks())
    }

    /// How many bytes the page `subject` lives on from was drawn from.
    pub(super) fn weighs(&self, subject: &Subject) -> usize {
        let state = self.state(subject).filter(|state| !state.hidden);
        state.map_or(0, |state| state.bytes)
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

    /// Fold `page` by itself, then `since`, which came after it was read. It
    /// is only as long as its reader made it, so nothing limits it here.
    pub(super) fn alone(page: Page, since: Vec<Line>) -> Alone {
        let goes_on = page.goes_on();
        let mut alone = Self::placed(ActivityLimits::NONE);
        alone.alone = true;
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
            state.last_item.clone_from(&standing.last_item);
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
        // Nothing is owed to the newest page: the phase it ends in still runs.
        if !owed.is_empty() {
            transcript.forget_phase();
        }
        for line in owed {
            alone.line(line);
        }
        alone.state_mut(&page.known_as).expect(known).gone = page.gone.unwrap_or_default();
        let mut back = false;
        for line in since {
            let effect = line.record.input().and_then(|input| alone.effect(input));
            back |= effect.is_some_and(|effect| alone.reaches_back(&effect));
            alone.line(line);
        }
        let state = match alone.resolve_subject(&page.known_as) {
            Subject::Main => alone.main,
            Subject::Subagent(key) => alone.agents.remove(&key).expect(known).state,
        };
        Alone { state, shown, back }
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
    /// Have the rows of `page`, this Subject's newest, and no others.
    pub(super) fn adopt(&mut self, page: SubjectState, limits: ActivityLimits) {
        let was = std::mem::replace(self, page);
        let mut runtime = RuntimeState::capture(&was);
        runtime.transcript.run_calls_of(&self.transcript);
        runtime.timings.extend(std::mem::take(&mut self.timings));
        runtime.restore(self);
        self.coverage = was.coverage;
        self.seen = was.seen;
        self.retracted = was.retracted;
        // A row of a page is named as it was before: nothing starts over.
        self.revision = was.revision;
        self.redraw(was.records, was.transcript.drafts(), limits);
        self.gone.has_back(self.transcript.unseen(), &mut self.timings);
        self.transcript
            .set_earlier_dropped(self.truncated || self.start.is_some());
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

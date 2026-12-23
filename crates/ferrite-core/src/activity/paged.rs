//! An Activity that lives on from the newest page of its log, and the older
//! pages, which are rows to read and nothing it holds.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use super::{
    Activity, ActivityLimits, ActivityUpdate, AgentInfo, AgentKey, AgentRan, AgentState,
    RuntimeState, Start, Subject, SubjectState, ToolTiming, TranscriptCoverage,
};
use crate::thread_log::page::{Line, Opening, Page, Place, Stretch};
use crate::transcript::Block;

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
    last_heard: u64,
    ran: Option<AgentRan>,
    stands: Stands,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Stands {
    coverage: TranscriptCoverage,
    runtime: RuntimeState,
}

impl Stands {
    fn of(state: &SubjectState) -> Self {
        let mut runtime = RuntimeState::capture(state);
        // They show on rows, and come with the page that draws those.
        runtime.timings.clear();
        Self {
            coverage: state.coverage,
            runtime,
        }
    }

    fn seat(self, state: &mut SubjectState) {
        state.coverage = self.coverage;
        self.runtime.restore(state);
    }
}

impl Roster {
    pub(super) fn of(activity: &Activity) -> Self {
        let known = |agent: &AgentState| Known {
            info: agent.info.clone(),
            discovered: agent.discovered,
            last_heard: agent.last_heard,
            ran: agent.ran,
            stands: Stands::of(&agent.state),
        };
        Self {
            main: Stands::of(&activity.main),
            agents: activity.agents.values().map(known).collect(),
            names: activity.aliased_by.clone(),
        }
    }

    /// Know what this says, in an Activity that knows nothing yet.
    fn seat(self, activity: &mut Activity) {
        self.main.seat(&mut activity.main);
        for Known {
            info,
            discovered,
            last_heard,
            ran,
            stands,
        } in self.agents
        {
            let mut state = SubjectState::new(activity.limits);
            state.retained = false;
            state.truncated = true;
            stands.seat(&mut state);
            let agent = AgentState {
                info,
                state,
                discovered,
                last_heard,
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

/// How a Subject stands where its log ends, and what it was told by id and
/// what was taken back, oldest first: what its newest page goes on from
/// beside its rows.
#[derive(Clone, Serialize, Deserialize)]
pub struct ToldIds {
    stands: Stands,
    pub(super) seen: VecDeque<String>,
    pub(super) retracted: VecDeque<String>,
}

/// One page's rows as the log told them when it was `read` long. Nothing
/// changes them: when a later line lands here the page is read again.
pub struct Rows {
    pub subject: Subject,
    pub start: Place,
    /// Where the page after it starts; `None` for the newest.
    pub end: Option<Place>,
    pub read: Place,
    pub blocks: Vec<Block>,
    pub timings: HashMap<String, ToolTiming>,
}

impl Page {
    /// The rows this page draws: a function of the lines in it alone.
    pub fn rows(self) -> Option<Rows> {
        let (subject, start) = (self.subject.clone(), self.start);
        let (end, read) = (self.end, self.read);
        let (mut state, shown) = Activity::alone(self)?;
        while let Ok(answer) = state.highlights.try_recv() {
            state.transcript.apply(answer);
        }
        let blocks = state.transcript.blocks()[..shown].to_vec();
        let timings = std::mem::take(&mut state.timings);
        Some(Rows {
            subject,
            start,
            end,
            read,
            blocks,
            timings,
        })
    }
}

impl Activity {
    /// The Thread as its log leaves it, living on from Main's newest page.
    /// Every Subagent is known, and holds no content until `show`.
    pub fn open(limits: ActivityLimits, opening: Opening) -> Self {
        let Opening { outline, newest } = opening;
        let mut activity = Self::new(limits);
        activity.sequence = outline.end.offset();
        outline.roster.seat(&mut activity);
        activity.show(newest);
        activity.settle_order();
        activity
    }

    /// Live on from `page`, the newest of its Subject, read once every line
    /// this Activity heard was in the log. Whatever rows it had go.
    pub fn show(&mut self, page: Page) -> ActivityUpdate {
        let subject = self.resolve_subject(&page.subject);
        let (limits, read) = (self.limits, page.read.offset());
        let stands = page.told.as_ref().map(|told| told.stands.clone());
        let page = Self::alone(page);
        let (Some(stands), Some((page, _)), Some(held)) = (stands, page, self.state_mut(&subject))
        else {
            return ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            };
        };
        let blocks = held.adopt(page, stands, limits);
        // What is heard from now on comes after it.
        self.sequence = self.sequence.max(read);
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Hold no rows of `subject`, a Subagent, until `show`. How long its
    /// calls took stays: of one that a turn's end cut short no line says it.
    pub fn hide(&mut self, subject: &Subject) -> ActivityUpdate {
        let held = self.state_mut(subject);
        let timings = held.map(|held| held.timings.clone()).unwrap_or_default();
        let update = self.apply(super::ActivityInput::Evict(subject.clone()));
        if let (false, Some(state)) = (update.rejected, self.state_mut(subject)) {
            state.timings = timings;
        }
        update
    }

    /// Where the page `subject` lives on from starts in the log. The rows
    /// before it are pages to read. `None` while it shows nothing.
    pub fn starts_at(&self, subject: &Subject) -> Option<Place> {
        let state = match subject {
            Subject::Main => &self.main,
            Subject::Subagent(key) => &self.agents.get(&self.resolve(key))?.state,
        };
        let start = state.start.as_ref().map_or(0, |start| start.at);
        state.retained.then_some(Place::at(start))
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
                at: page.start.offset(),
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

impl ToldIds {
    pub(super) fn stands(&self) -> Stands {
        self.stands.clone()
    }
}

impl SubjectState {
    pub(super) fn told(&self) -> ToldIds {
        ToldIds {
            stands: Stands::of(self),
            seen: self.seen_order.clone(),
            retracted: self.retracted_order.clone(),
        }
    }

    /// Hold `page`, this Subject's newest, and nothing else. `stands` says how
    /// the log leaves it, and what is held, what only a live Subject knows.
    pub(super) fn adopt(
        &mut self,
        page: SubjectState,
        stands: Stands,
        limits: ActivityLimits,
    ) -> crate::transcript::Update {
        let held = std::mem::replace(self, page);
        let mut runtime = RuntimeState::capture(&held);
        runtime.transcript = stands.runtime.transcript.live_as(runtime.transcript);
        runtime.transcript.run_calls_of(&self.transcript);
        runtime.timings.extend(std::mem::take(&mut self.timings));
        runtime.restore(self);
        self.coverage = stands.coverage;
        self.revision = held.revision.wrapping_add(1);
        let mut evicted: Vec<_> = held
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        let over = self.transcript.keep_at_most(limits.blocks_per_subject);
        self.truncated |= !over.is_empty();
        evicted.extend(over);
        self.keep_to(limits, Default::default());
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
            ("went_on", format!("{:?}", state.went_on)),
            ("seen", format!("{:?}", state.seen_order)),
            ("retracted", format!("{:?}", state.retracted_order)),
            ("running clocks", format!("{running:?}")),
        ];
        carried.extend(state.transcript.carried(&calls, started));
        carried
    }
}

//! An Activity over a history it holds only the newest pages of: opened from
//! a log's outline and newest page, then given older pages one at a time.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    Activity, ActivityLimits, ActivityUpdate, AgentInfo, AgentKey, AgentRan, AgentState,
    RuntimeState, Start, Subject, SubjectState, ToolTiming, TranscriptCoverage,
};
use crate::thread_log::page::{Line, Opening, Page, PageAt, Stretch};

/// Who a Thread's Subagents are, and how each Subject stands where its log
/// ends: all an Activity holds of it but the content.
#[derive(Clone, Serialize, Deserialize)]
pub struct Roster {
    main: Stands,
    agents: Vec<Known>,
    /// Each name a Subagent gave up, with the one it took.
    names: Vec<(AgentKey, AgentKey)>,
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
            ran: agent.ran,
            stands: Stands::of(&agent.state),
        };
        let names = activity.aliases.iter();
        Self {
            main: Stands::of(&activity.main),
            agents: activity.agents.values().map(known).collect(),
            names: names.map(|(from, to)| (from.clone(), to.clone())).collect(),
        }
    }

    /// Every Subagent, by the name it goes by now.
    pub fn agents(&self) -> impl Iterator<Item = &AgentKey> {
        self.agents.iter().map(|agent| &agent.info.key)
    }

    /// The name the Subagent once called `key` goes by now.
    pub fn resolve(&self, key: &AgentKey) -> AgentKey {
        let mut key = key;
        while let Ok(at) = self.names.binary_search_by(|(from, _)| from.cmp(key)) {
            key = &self.names[at].1;
        }
        key.clone()
    }

    /// Know what this says, in an Activity that knows nothing yet.
    fn seat(self, activity: &mut Activity) {
        self.main.seat(&mut activity.main);
        for Known {
            info,
            discovered,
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
                last_live: 0,
                sorted_working: false,
                ran,
            };
            activity.agents.insert(agent.info.key.clone(), agent);
        }
        activity.aliases = self.names.into_iter().collect();
        let mut aliased_by: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for from in activity.aliases.keys() {
            let to = activity.resolve(from);
            aliased_by.entry(to).or_default().push(from.clone());
        }
        activity.aliased_by = aliased_by;
        activity.tree_changed = true;
    }
}

impl Activity {
    /// The Thread as its log leaves it, showing Main's newest page. Every
    /// Subagent is known, and holds no content until `prepend` brings some.
    pub fn open(limits: ActivityLimits, opening: Opening) -> Self {
        let Opening { outline, newest } = opening;
        let mut activity = Self::new(limits);
        activity.sequence = outline.end.offset();
        outline.roster.seat(&mut activity);
        if let Some((newest, _)) = Self::alone(newest) {
            activity.main.adopt(newest, limits);
        }
        activity.settle_order();
        activity
    }

    /// The page to load next to show more of `subject`: its newest while it
    /// holds no content, then the one before what it shows. `None` when what
    /// shows begins the conversation, or when Blocks already fell away to
    /// the limits.
    pub fn next_page(&self, subject: &Subject) -> Option<PageAt> {
        let state = match subject {
            Subject::Main => &self.main,
            Subject::Subagent(key) => &self.agents.get(&self.resolve(key))?.state,
        };
        if !state.retained {
            return Some(PageAt::Newest);
        }
        state.older.map(PageAt::Before)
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
        let page = Self::alone(page);
        let (Some((page, shown)), Some(held)) = (page, self.state_mut(&subject)) else {
            return rejected;
        };
        let blocks = if held.retained {
            held.prepend(page, shown, limits)
        } else {
            held.adopt(page, limits)
        };
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Fold `page` by itself, answering how many Blocks its own lines draw.
    /// It is only as long as its reader made it, so nothing limits it here.
    pub(super) fn alone(page: Page) -> Option<(SubjectState, usize)> {
        let older = page.older();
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
        if older.is_some() {
            state.status = standing.status;
            state.went_on = standing.went_on;
            state.older = older;
            state.transcript.hide(Vec::new());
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
        let state = match alone.resolve_subject(&page.known_as) {
            Subject::Main => alone.main,
            Subject::Subagent(key) => alone.agents.remove(&key)?.state,
        };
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
    /// Show `page`, this Subject's newest, and nothing else. How the Subject
    /// stands is held already: `page` says it only of its own lines.
    pub(super) fn adopt(
        &mut self,
        page: SubjectState,
        limits: ActivityLimits,
    ) -> crate::transcript::Update {
        let held = std::mem::replace(self, page);
        let mut runtime = RuntimeState::capture(&held);
        runtime.transcript.run_calls_of(&self.transcript);
        runtime.timings.extend(std::mem::take(&mut self.timings));
        runtime.restore(self);
        self.coverage = held.coverage;
        // What it was told before this page counts as told.
        self.seen = held.seen;
        for delivery in std::mem::replace(&mut self.seen_order, held.seen_order) {
            self.remember(delivery, usize::MAX);
        }
        self.retracted = held.retracted;
        for id in std::mem::replace(&mut self.retracted_order, held.retracted_order) {
            if self.retracted.insert(id.clone()) {
                self.retracted_order.push_back(id);
            }
        }
        self.revision = held.revision.wrapping_add(1);
        let evicted = self.transcript.keep_at_most(limits.blocks_per_subject);
        if !evicted.is_empty() {
            self.truncated = true;
            self.older = None;
        }
        self.keep_to(limits, Default::default());
        self.transcript
            .set_earlier_dropped(self.truncated || self.older.is_some());
        crate::transcript::Update {
            dirty: self
                .transcript
                .blocks()
                .iter()
                .map(|block| block.id)
                .collect(),
            ..Default::default()
        }
    }

    fn prepend(
        &mut self,
        page: SubjectState,
        shown: usize,
        limits: ActivityLimits,
    ) -> crate::transcript::Update {
        for delivery in page.seen_order {
            self.remember(delivery, limits.dedup_ids_per_subject);
        }
        // A row still held has heard more; any other timing came with a page
        // that only carried part of the call.
        for (call, timing) in page.timings {
            if !self.transcript.draws(&call) {
                self.timings.insert(call, timing);
            }
        }
        self.timings_revision = self.timings_revision.saturating_add(1);
        self.older = page.older;
        let update = self.transcript.prepend(page.transcript, shown);
        self.transcript.set_earlier_dropped(self.older.is_some());
        update
    }
}

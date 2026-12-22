//! An Activity over a history it holds only the newest pages of: opened from
//! a log's outline and newest page, then given older pages one at a time.

use super::{
    Activity, ActivityEvent, ActivityLimits, ActivityUpdate, AgentKey, Subject, SubjectState,
    ToolTiming,
};
use crate::thread_log::page::{Line, Opening, Page, PageAt};
use crate::transcript::Input;
use crate::SessionEvent;

/// A page alone is as long as its reader made it.
const WHOLE: ActivityLimits = ActivityLimits {
    max_children: usize::MAX,
    blocks_per_subject: usize::MAX,
    content_bytes_per_subject: usize::MAX,
    dedup_ids_per_subject: usize::MAX,
};

impl Activity {
    /// The Thread as its log leaves it, showing Main's newest page. Every
    /// Subagent is known, and holds no content until `prepend` brings some.
    pub fn open(limits: ActivityLimits, opening: Opening) -> Self {
        let Opening { outline, newest } = opening;
        let mut activity = Self::new(ActivityLimits {
            max_children: usize::MAX,
            ..limits
        });
        activity.fold(newest);
        let earlier = activity.main.older.is_some();
        activity.main.transcript.set_earlier_dropped(earlier);
        for line in outline.agents {
            activity.line(line);
        }
        let agents: Vec<_> = activity.agents.keys().cloned().collect();
        for key in agents {
            activity.evict(Subject::Subagent(key));
        }
        activity.limits = limits;
        activity.sequence = outline.end.offset();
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
        let mut alone = Self::new(WHOLE);
        let page = match page.subject.clone() {
            Subject::Main => {
                let shown = alone.fold(page);
                Some((alone.main, shown))
            }
            Subject::Subagent(key) => {
                let shown = alone.fold(page);
                let key = alone.resolve(&key);
                let agent = alone.agents.remove(&key);
                agent.map(|agent| (agent.state, shown))
            }
        };
        let limits = self.limits;
        let (Some((page, shown)), Some(held)) = (page, self.state_mut(&subject)) else {
            return rejected;
        };
        let blocks = if held.retained {
            held.prepend(page, shown, limits)
        } else {
            held.take_newest(page)
        };
        ActivityUpdate {
            changed: vec![subject.clone()],
            blocks: vec![(subject, blocks)],
            ..ActivityUpdate::default()
        }
    }

    /// Fold `page`, answering how many Blocks its own lines draw.
    fn fold(&mut self, page: Page) -> usize {
        let older = page.older();
        let Page {
            subject,
            start,
            stretch,
            ..
        } = page;
        let subject = &subject;
        for line in stretch.before {
            self.line(line);
        }
        self.sequence = start.offset();
        if let Some(state) = self.paged(subject) {
            state.page_start = start.offset();
            state.transcript.hide(Vec::new());
        }
        self.part(subject);
        for line in stretch.lines {
            self.line(line);
        }
        let shown = self
            .paged(subject)
            .map_or(0, |state| state.transcript.blocks().len());
        for line in stretch.owed {
            self.line(line);
        }
        if let Some(state) = self.paged(subject).filter(|state| !state.truncated) {
            state.older = older;
        }
        shown
    }

    /// The Subject whose page this is. An older page of a Subagent uses the
    /// name it had then, and learns its later one last.
    fn paged(&mut self, subject: &Subject) -> Option<&mut SubjectState> {
        match subject {
            Subject::Main => Some(&mut self.main),
            Subject::Subagent(_) => self
                .agents
                .values_mut()
                .next()
                .map(|agent| &mut agent.state),
        }
    }

    /// What follows joins no words before it.
    fn part(&mut self, subject: &Subject) {
        let (sequence, limits) = (self.sequence, self.limits);
        let boundary = Input::Event(SessionEvent::ContentBoundary);
        if let Some(state) = self.paged(subject) {
            let at = crate::clock::instant();
            state.append(boundary, None, None, sequence, at, false, limits);
        }
    }

    fn line(&mut self, line: Line) {
        self.sequence = line.place.offset();
        let duration = line.record.tool_duration();
        if let Some(input) = line.record.input() {
            // A page can start after the line that showed its Subject to be
            // a Subagent. The reader heard that line.
            if let Input::Event(SessionEvent::Activity(event)) = &input {
                if let Some(key) = agent(event) {
                    self.ensure_agent(self.resolve(key));
                }
            }
            self.replay(input);
        }
        if let Some((subject, call, duration)) = duration {
            if let Some(state) = self.state_mut(&subject) {
                state.timings.insert(call, ToolTiming::Done(duration));
            }
        }
    }
}

/// The Subagent `event` says something of.
fn agent(event: &ActivityEvent) -> Option<&AgentKey> {
    match event {
        ActivityEvent::Discovered(info) => Some(&info.key),
        ActivityEvent::Status { key, .. }
        | ActivityEvent::Coverage { key, .. }
        | ActivityEvent::Content { key, .. }
        | ActivityEvent::HistoryContent { key, .. }
        | ActivityEvent::CompletionObservation {
            subject: Subject::Subagent(key),
            ..
        } => Some(key),
        _ => None,
    }
}

impl SubjectState {
    /// Take `page` as all this Subject shows. What the provider last said of
    /// the Subject itself stays: a page is as old as its read.
    fn take_newest(&mut self, page: SubjectState) -> crate::transcript::Update {
        let held = std::mem::replace(self, page);
        self.status = held.status;
        self.last_outcome = held.last_outcome;
        self.fresh = held.fresh;
        self.busy = held.busy;
        self.revision = held.revision.wrapping_add(1);
        self.transcript.set_earlier_dropped(self.older.is_some());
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

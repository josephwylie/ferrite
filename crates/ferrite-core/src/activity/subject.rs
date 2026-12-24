//! One Subject as it lives: its Transcript, the records that draw it again,
//! and what runs.

use super::*;

pub(super) struct Record {
    pub(super) sequence: u64,
    /// This prompt joined a turn that had one.
    pub(super) steer: bool,
    /// A turn ran as it was heard, and it says so (`SubjectState::in_turn`).
    pub(super) in_turn: bool,
    /// Said of what is over (`SubjectState::past`).
    pub(super) past: bool,
    /// The last of the deltas that joined it.
    pub(super) last: u64,
    pub(super) stream: Option<(String, bool)>, // item identity, thinking versus answer
    pub(super) content_id: Option<String>,
    pub(super) input: Input,
    pub(super) bytes: usize,
    /// Order among this Subject's records, renumbered by every rebuild.
    pub(super) serial: u64,
    /// The newest Block this record wrote. Trimming the record drops every
    /// Block up to the newest that any trimmed record wrote.
    pub(super) reach: Option<BlockId>,
    /// Set once two names of the Subject join, on what settled one of them:
    /// what of the other it did not end.
    pub(super) spares: Option<transcript::Spared>,
    /// What of its turn ran after it.
    pub(super) turn_state: TurnState,
}

impl Record {
    /// Another name of the Subject joins at `join`, which started `calls`.
    /// `turn_state`: what of its turn ran once the line at a place was heard.
    pub(super) fn spare(&mut self, calls: &BTreeSet<String>, turn_state: impl Fn(u64) -> TurnState, join: u64) {
        match &mut self.input {
            Input::Retired | Input::Event(SessionEvent::TurnEnded { .. }) => {
                let spares = self.spares.get_or_insert_default();
                for call in calls {
                    spares.calls.entry(call.clone()).or_insert(join);
                }
                spares.turn_state = spares.turn_state.and(turn_state(self.sequence));
            }
            Input::Joined { turn_state, .. } => *turn_state = None,
            _ => {}
        }
    }
}

/// What the end of a Session did to one Subject (`SubjectState::retire`).
pub(super) struct Retired {
    pub(super) update: transcript::Update,
    /// Whether anything still ran.
    pub(super) ended: bool,
}

/// What trimming the records to their limits asks of the projection.
pub(super) enum Trimmed {
    Nothing,
    /// Whole records left the front, `through` the last of them by serial;
    /// `reach` is the newest Block any of them wrote.
    Front {
        through: u64,
        reach: Option<BlockId>,
    },
    /// The newest record alone exceeded the limit and was shortened.
    Oversized,
}

/// The first line of a page, and how its Subject stood there.
#[derive(Clone)]
pub(super) struct Start {
    pub(super) at: u64,
    pub(super) standing: Standing,
}

pub(super) struct SubjectState {
    pub(super) transcript: Transcript,
    pub(super) highlights: Receiver<Input>,
    pub(super) records: VecDeque<Record>,
    pub(super) bytes: usize,
    /// The serial the next record takes.
    pub(super) serials: u64,
    /// For each Block, the serial of the last record that gave it content:
    /// created it, or streamed into it. A Block another record only settled (a tool's
    /// result, a prompt's time) is not that record's. Kept past the
    /// Transcript's own eviction until the record that began the Block is
    /// trimmed: a later record's part of it outlives the Block itself.
    pub(super) authors: BTreeMap<BlockId, u64>,
    /// What was delivered (`delivery_id`), so that it is taken once.
    pub(super) seen: Ids,
    /// The items taken back.
    pub(super) retracted: Ids,
    pub(super) timings: HashMap<String, ToolTiming>,
    /// The calls that just ended with no result, and how long each ran, until
    /// an update says so.
    pub(super) stopped: Vec<(String, Duration)>,
    pub(super) status: AgentStatus,
    /// The status it has but for a question that waits, while one does.
    pub(super) covered: Option<AgentStatus>,
    pub(super) fresh: bool,
    pub(super) busy: bool,
    /// The status it was last told to have, until it says more. Live that
    /// makes it work again; a replay leaves the status as told.
    pub(super) last_status: Option<AgentStatus>,
    /// The item it said last, and whether that is a thought. Its whole text
    /// may yet come where its rows are not held.
    pub(super) last_item: Option<(String, bool)>,
    pub(super) coverage: TranscriptCoverage,
    pub(super) last_outcome: Option<TurnOutcome>,
    /// What is said now is of what is over, not of the turn that runs, and
    /// leaves how the Subject stands as it is: `ActivityEvent::HistoryContent`,
    /// or the end of a background turn while the operator's runs.
    pub(super) past: bool,
    pub(super) timings_revision: u64,
    /// History-rebuild generation. It is intentionally distinct from the
    /// transcript and timing presentation revisions.
    pub(super) revision: u64,
    pub(super) retained: bool,
    pub(super) truncated: bool,
    /// Where the content held begins, when the history before it is not
    /// here: records before it draw unseen rows, there for what lands on them.
    pub(super) start: Option<Start>,
    pub(super) gone: gone::Gone,
    /// Nobody reads it: it goes on from the end of its history, and what it
    /// draws is cut away again (`Activity::hide`).
    pub(super) hidden: bool,
    /// What it has of the rows let go of (`gone`) may not be what its log
    /// says: a line changed one, or two histories are one now.
    pub(super) stale: bool,
    /// Whether its sequences are places in a log, which name its rows.
    pub(super) placed: bool,
}

impl SubjectState {
    pub(super) fn new(limits: ActivityLimits, placed: bool) -> Self {
        let (lexer, highlights) = Lexer::new();
        Self {
            transcript: Transcript::with_capacity(Arc::new(lexer), limits.blocks_per_subject),
            highlights,
            records: VecDeque::new(),
            bytes: 0,
            serials: 0,
            authors: BTreeMap::new(),
            seen: Ids::default(),
            retracted: Ids::default(),
            timings: HashMap::new(),
            stopped: Vec::new(),
            status: AgentStatus::Unknown,
            covered: None,
            fresh: false,
            busy: false,
            last_status: None,
            last_item: None,
            coverage: TranscriptCoverage::Unavailable,
            last_outcome: None,
            past: false,
            timings_revision: 0,
            revision: 0,
            retained: true,
            truncated: false,
            start: None,
            gone: gone::Gone::default(),
            hidden: false,
            stale: false,
            placed,
        }
    }

    /// What of its turn runs now that the record at `at` is applied. What is
    /// said of what is over leaves that as it was.
    pub(super) fn turn_state_after(&self, at: usize) -> TurnState {
        match at.checked_sub(1) {
            _ if !self.records[at].past => self.transcript.turn_state(),
            Some(before) => self.records[before].turn_state,
            None => TurnState::default(),
        }
    }

    /// What of its turn ran once the line at `at` was heard.
    pub(super) fn turn_state_at(&self, at: u64) -> TurnState {
        let heard = self.records.partition_point(|record| record.sequence <= at);
        let before = heard.checked_sub(1).map(|last| self.records[last].turn_state);
        let start = self.start.as_ref().filter(|start| start.at <= at);
        let start = start.map(|start| start.standing.transcript.turn_state());
        before.or(start).unwrap_or_default()
    }

    /// What the Transcript takes next is the line at `sequence`.
    pub(super) fn begin(&mut self, sequence: u64) {
        if self.placed {
            self.transcript.begin(sequence);
        }
    }

    pub(super) fn tell(&mut self, status: AgentStatus) {
        self.status = status;
        self.last_status = Some(status);
    }

    /// It goes on: its turn, if settled, runs again.
    pub(super) fn goes_on(&mut self, status: AgentStatus, live: bool) {
        self.last_status = None;
        if live {
            self.status = status;
            self.busy = true;
        }
    }

    pub(super) fn bookkeeping(&mut self, input: &Input, at: Instant, live: bool) {
        match input {
            Input::Prompt(_)
            | Input::Wake(_)
            | Input::Event(SessionEvent::TextDelta { .. })
            | Input::Event(SessionEvent::ThinkingDelta { .. })
            | Input::Event(SessionEvent::ReasoningSummaryDelta { .. })
            | Input::Event(SessionEvent::ReasoningSummaryPart {
                snapshot: false, ..
            })
            | Input::Answered { .. } => self.goes_on(AgentStatus::Working, live),
            Input::Event(SessionEvent::ToolOutputDelta { id, .. }) => {
                // Background work's output is not the agent working.
                if !self.in_background(id) && self.transcript.tool(id).is_some_and(|tool| tool.state == transcript::ToolState::Running) {
                    self.goes_on(AgentStatus::Working, live);
                }
            }
            Input::Event(SessionEvent::Progress { event: crate::progress::ProgressEvent::Phase { phase, .. } }) => {
                let waits = *phase == crate::progress::Phase::Waiting;
                self.goes_on(if waits { AgentStatus::Waiting } else { AgentStatus::Working }, live);
            }
            Input::Event(SessionEvent::ToolStarted { id, .. }) => {
                self.goes_on(AgentStatus::Working, live);
                if live && self.retained {
                    self.timings
                        .entry(id.clone())
                        .or_insert(ToolTiming::Running(at));
                }
            }
            // A launch into the background: its clock counts from here to
            // the handback, not from the call, which an approval may hold.
            Input::Event(SessionEvent::ToolCompleted {
                id,
                result: ToolResult::Background { .. },
                ..
            }) => {
                let launches = self
                    .transcript
                    .tool(id)
                    .is_some_and(|tool| tool.state == transcript::ToolState::Running && tool.background.is_none());
                if live && launches {
                    self.timings.insert(id.clone(), ToolTiming::Running(at));
                }
            }
            Input::Event(SessionEvent::ToolCompleted { id, result, .. }) => {
                if !self.retained {
                    // Completed timings belong to cached transcript history.
                    // An evicted child still publishes durable facts and status.
                    self.timings.remove(id);
                } else if let Some(duration) = self.completed_tool_duration(input, at) {
                    self.timings.insert(id.clone(), ToolTiming::Done(duration));
                }
                // An edit seen landing live keeps its time for the hover
                // card's age; replay never stamps one.
                if live && matches!(result, ToolResult::FileEdit { .. } | ToolResult::FileEdits { .. })
                {
                    self.transcript
                        .note_settled_at(id, crate::clock::system_time());
                }
            }
            Input::Event(SessionEvent::TurnEnded { outcome, .. }) => {
                self.tell(match outcome {
                    TurnOutcome::Completed => AgentStatus::Idle,
                    TurnOutcome::Interrupted => AgentStatus::Interrupted,
                    TurnOutcome::Error(_) => AgentStatus::Failed,
                });
                self.last_outcome = Some(outcome.clone());
                self.busy = false;
                self.stop_timings(at, Timings::Foreground);
            }
            Input::Event(SessionEvent::ToolDenied { id }) => {
                let ran = self.timings.get_mut(id).and_then(|it| it.stop(at));
                self.stopped.extend(ran.map(|ran| (id.clone(), ran)));
            }
            Input::Event(SessionEvent::RunState { state }) => {
                self.tell(match state {
                    crate::RunState::Running => AgentStatus::Working,
                    crate::RunState::RequiresAction => AgentStatus::Waiting,
                    crate::RunState::Idle => AgentStatus::Idle,
                });
                self.busy = live && !matches!(state, crate::RunState::Idle);
            }
            Input::Event(SessionEvent::Closed { .. }) => {
                self.tell(AgentStatus::Unknown);
                self.fresh = false;
                self.busy = false;
                self.stop_timings(at, Timings::All);
            }
            _ => {}
        }
        if live
            && !matches!(
                input,
                Input::Highlighted { .. } | Input::Event(SessionEvent::Closed { .. })
            )
        {
            self.fresh = true;
        }
        if !live {
            self.fresh = false;
            self.busy = false;
        }
    }

    pub(super) fn completed_tool_duration(&self, input: &Input, at: Instant) -> Option<Duration> {
        let Input::Event(SessionEvent::ToolCompleted { id, result, .. }) = input else {
            return None;
        };
        if matches!(result, ToolResult::Background { .. }) {
            return None;
        }
        result.duration_ms().map(Duration::from_millis).or_else(|| {
            self.timings.get(id).map(|timing| match timing {
                ToolTiming::Running(since) => at.saturating_duration_since(*since),
                ToolTiming::Done(total) => *total,
            })
        })
    }

    /// The calls that run at `at`, and for how long each has.
    pub(super) fn running_calls(&self, at: Instant) -> HashMap<String, Duration> {
        self.transcript
            .running_tools()
            .filter_map(|tool| match self.timings.get(&tool.call)? {
                ToolTiming::Running(since) => {
                    Some((tool.call.clone(), at.saturating_duration_since(*since)))
                }
                ToolTiming::Done(_) => None,
            })
            .collect()
    }

    /// Whether `call` launched background work that has not reported back.
    pub(super) fn in_background(&self, call: &str) -> bool {
        self.transcript.running_in_background(call)
    }

    pub(super) fn stop_timings(&mut self, at: Instant, stop: Timings) {
        let background: Vec<String> = match stop {
            Timings::Foreground => self
                .transcript
                .background_calls()
                .filter(|tool| tool.in_background())
                .map(|tool| tool.call.clone())
                .collect(),
            Timings::All => Vec::new(),
        };
        for (call, timing) in self.timings.iter_mut() {
            if background.contains(call) {
                continue;
            }
            let ran = timing.stop(at);
            self.stopped.extend(ran.map(|ran| (call.clone(), ran)));
        }
        self.stopped.sort();
        if !self.retained {
            self.timings = HashMap::new();
        }
    }

    /// Have the Transcript take `input`, heard at `at`: a turn that begins
    /// with it began then.
    pub(super) fn apply_at(&mut self, input: Input, at: Instant) -> transcript::Update {
        let began = self.transcript.turn_started();
        let update = self.transcript.apply(input);
        if self.transcript.turn_started() != began {
            self.transcript.resume_turn(at);
        }
        update
    }

    pub(super) fn append(
        &mut self,
        input: Input,
        stream: Option<(String, bool)>,
        content_id: Option<String>,
        sequence: u64,
        at: Instant,
        live: bool,
        limits: ActivityLimits,
    ) -> transcript::Update {
        let separates_item =
            stream.is_some() && self.last_item.is_some() && self.last_item != stream;
        if separates_item {
            self.append(
                Input::Event(SessionEvent::ContentBoundary),
                None,
                None,
                sequence,
                at,
                live,
                limits,
            );
        }
        self.bookkeeping(&input, at, live);
        if stream.is_some() || extends(&input) {
            self.last_item.clone_from(&stream);
        }
        if !self.retained {
            if !self.past {
                self.transcript.hear_unshown(&input);
            }
            return transcript::Update::default();
        }
        let in_turn = self.in_turn(&input);
        let undrafted = self.settle_drafts(&input);
        let newest = self.transcript.blocks().last().map(|block| block.id);
        let grown = self.grow_last(&input, &stream, &content_id, sequence);
        self.begin(grown.map_or(sequence, |at| self.records[at].sequence));
        if self.past {
            self.transcript.swap_past();
        }
        let mut update = self.apply_at(input.clone(), at);
        if self.past {
            self.transcript.swap_past();
        }
        if !update.evicted.is_empty() {
            self.truncated = true;
        }
        update.evicted.extend(undrafted);
        if matches!(input, Input::Highlighted { .. }) || unlogged(&input) {
            return update;
        }
        let input = held_input(input, &self.transcript);
        // A report repeating the last record replays as nothing after its
        // twin; the live view above has taken it already.
        if update.dirty.is_empty()
            && reports(&input)
            && self.records.back().is_some_and(|last| last.input == input)
        {
            return update;
        }
        let steer = self.transcript.steered(&input);
        let at = grown.unwrap_or_else(|| {
            let bytes = input_bytes(&input);
            self.bytes += bytes;
            self.records.push_back(Record {
                sequence,
                steer,
                in_turn,
                past: self.past,
                last: sequence,
                stream,
                content_id,
                input,
                bytes,
                serial: self.serials,
                reach: None,
                spares: None,
                turn_state: TurnState::default(),
            });
            self.serials += 1;
            self.records.len() - 1
        });
        let turn_state = self.turn_state_after(at);
        let record = &mut self.records[at];
        record.turn_state = turn_state;
        let reach = attribute(
            &mut self.authors,
            &self.transcript,
            record.serial,
            &record.input,
            &update,
            newest,
        );
        record.reach = record.reach.max(reach);
        adopt_orphans(&mut self.records, at);
        let update = self.keep_to(limits, update);
        self.prune_timings(limits);
        update
    }

    /// Have the last record say `input` too, where that goes on from it, and
    /// answer where that record is. A streamed item is retained as one
    /// growing record, not one allocation per token, even with reports
    /// between its deltas: they write no Block, so the item's words replay
    /// the same ahead of them, and trim as the one stream they are. A page
    /// joins them alike, so what a later delta begins has the same name there
    /// (`BlockId`).
    pub(super) fn grow_last(
        &mut self,
        input: &Input,
        stream: &Option<(String, bool)>,
        content_id: &Option<String>,
        sequence: u64,
    ) -> Option<usize> {
        if reports(input) {
            return None;
        }
        let between = self
            .records
            .iter()
            .rev()
            .take_while(|record| record.reach.is_none() && reports(&record.input))
            .count();
        let at = self.records.len().checked_sub(between + 1)?;
        let last = &mut self.records[at];
        if last.stream != *stream || last.content_id != *content_id || last.past != self.past {
            return None;
        }
        let bytes = input_bytes(input);
        if redraft(&mut last.input, input) {
            self.bytes -= last.bytes;
            last.bytes = bytes;
        } else if append_delta(&mut last.input, input) {
            last.bytes += bytes;
            last.last = sequence;
        } else {
            return None;
        }
        self.bytes += bytes;
        Some(at)
    }

    /// Let the oldest records over `limits` go. `update` is what the newest
    /// did.
    pub(super) fn keep_to(
        &mut self,
        limits: ActivityLimits,
        mut update: transcript::Update,
    ) -> transcript::Update {
        match self.trim(limits) {
            Trimmed::Nothing => {}
            Trimmed::Front { through, reach } => {
                let generation = self.revision;
                let trimmed = self.evict_trimmed(through, reach, limits);
                if self.revision == generation {
                    // Only the oldest Blocks went; nothing this input
                    // changed among them is still there to draw.
                    if let Some(last) = trimmed.evicted.last() {
                        update.dirty.retain(|id| id > last);
                    }
                }
                update = merge_updates(update, trimmed);
            }
            Trimmed::Oversized => update = merge_updates(update, self.rebuild(limits)),
        }
        update
    }

    /// Its calls still being written.
    pub(super) fn drafts(&self) -> impl Iterator<Item = Draft> + '_ {
        let drafts = self.transcript.drafts();
        self.records.iter().filter_map(|record| match &record.input {
            Input::Event(SessionEvent::ToolDraft { id, name, input }) if drafts.contains(id) => {
                let (id, name, input) = (id.clone(), name.clone(), input.clone());
                Some(Draft { id, name, input })
            }
            _ => None,
        })
    }

    pub(super) fn retract(&mut self, ids: &[String], limits: ActivityLimits) -> transcript::Update {
        for id in ids {
            self.retracted.insert(id, limits.dedup_ids_per_subject);
        }
        self.gone.retract(ids);
        let before = self.records.len();
        self.records.retain(|record| {
            !record
                .content_id
                .as_ref()
                .is_some_and(|id| self.retracted.contains(id))
        });
        if self.records.len() == before {
            return transcript::Update::default();
        }
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.rebuild(limits)
    }

    pub(super) fn trim(&mut self, limits: ActivityLimits) -> Trimmed {
        let max_records = limits.blocks_per_subject.saturating_mul(8).max(1);
        let mut trimmed = Trimmed::Nothing;
        while self.records.len() > 1
            && (self.bytes > limits.content_bytes_per_subject || self.records.len() > max_records)
        {
            if let Some(old) = self.records.pop_front() {
                self.bytes = self.bytes.saturating_sub(old.bytes);
                let reach = match trimmed {
                    Trimmed::Front { reach, .. } => reach.max(old.reach),
                    _ => old.reach,
                };
                trimmed = Trimmed::Front {
                    through: old.serial,
                    reach,
                };
            }
        }
        // Bound a single enormous text/tool event too. The original accepted event
        // still reaches the owning Store; only this rendering projection is shortened.
        if self.bytes > limits.content_bytes_per_subject {
            if let Some(last) = self.records.back_mut() {
                let preview = bounded_input(&last.input, limits.content_bytes_per_subject);
                last.bytes = input_bytes(&preview);
                last.input = preview;
                last.stream = None;
                self.bytes = last.bytes;
                trimmed = Trimmed::Oversized;
            }
        }
        // Records that drew no row, or one of before the page, take nothing
        // away from what shows.
        let start = self.start.as_ref().map(|start| start.at);
        let shown = |row: BlockId| start.is_none_or(|start| row.line().offset() >= start);
        let dropped = match trimmed {
            Trimmed::Nothing => false,
            Trimmed::Front { reach, .. } => reach.is_some_and(shown),
            Trimmed::Oversized => true,
        };
        if dropped {
            self.truncated = true;
            self.coverage = TranscriptCoverage::Partial;
        }
        trimmed
    }

    /// Drop the Blocks of records trimmed off the front without replaying
    /// the rest. Only a Block a surviving record gave content to needs the
    /// replay: without its beginning, that record's part would stand alone.
    /// A survivor that only settled a trimmed Block (a tool's result) would
    /// find nothing to settle in a replay either.
    pub(super) fn evict_trimmed(
        &mut self,
        through: u64,
        reach: Option<BlockId>,
        limits: ActivityLimits,
    ) -> transcript::Update {
        let Some(reach) = reach else {
            return transcript::Update::default();
        };
        if self
            .authors
            .range(..=reach)
            .any(|(_, last)| *last > through)
        {
            return self.rebuild(limits);
        }
        self.authors.retain(|id, _| *id > reach);
        self.transcript.evict_through(reach)
    }

    /// Go back to before the prompt `prompt` names
    /// (`Transcript::truncate_from`). The rewind is itself a record, so a
    /// rebuild cuts there again and comes to the same. Of the dropped turns
    /// only what gave their own Blocks words goes: the rest set the state
    /// they left, or landed on rows that stay. A prompt no longer retained
    /// came before everything that is.
    pub(super) fn rewind(&mut self, prompt: String, dropped: u64, sequence: u64) -> transcript::Update {
        let cut = self
            .records
            .iter()
            .position(|record| {
                matches!(&record.input, Input::PromptObservation { prompt_id: Some(id), .. } if *id == prompt)
            })
            .and_then(|at| {
                self.records
                    .range(..at)
                    .rposition(|record| matches!(record.input, Input::Prompt(_) | Input::Wake(_)))
            })
            .unwrap_or(0);
        self.gone.rewind(&prompt, &self.transcript);
        let input = Input::Rewind { prompt, dropped };
        self.begin(sequence);
        let update = self.transcript.apply(input.clone());
        self.forget_authors(&update);
        let transcript = &self.transcript;
        let first = update.evicted.first().copied();
        let gone = |reach: Option<BlockId>| first.zip(reach).is_some_and(|(first, reach)| reach >= first);
        let mut at = 0;
        self.records.retain(|record| {
            at += 1;
            at <= cut
                || match &record.input {
                    Input::Prompt(_)
                    | Input::Wake(_)
                    | Input::PromptObservation { .. }
                    | Input::Event(
                        SessionEvent::TurnEnded { .. }
                        | SessionEvent::Closed { .. }
                        | SessionEvent::Progress { .. },
                    )
                    | Input::Retired
                    | Input::Revived => true,
                    // Without the row it captioned it would find another.
                    Input::Event(SessionEvent::ToolSummary { .. }) => {
                        record.reach.is_some() && !gone(record.reach)
                    }
                    Input::Event(
                        SessionEvent::ToolStarted { id, .. }
                        | SessionEvent::ToolOutputDelta { id, .. }
                        | SessionEvent::FileChanges { id, .. }
                        | SessionEvent::ToolCompleted { id, .. },
                    ) => transcript.draws(id),
                    _ => !gone(record.reach),
                }
        });
        self.bytes = self.records.iter().map(|record| record.bytes).sum();
        self.record(input, sequence, None);
        self.busy = false;
        self.revision = self.revision.wrapping_add(1);
        update
    }

    /// The Blocks a rewind took have no authors any more.
    pub(super) fn forget_authors(&mut self, rewound: &transcript::Update) {
        if let Some(first) = rewound.evicted.first() {
            self.authors.retain(|block, _| block < first);
        }
    }

    /// Nothing this Subject ran runs any more, as `over` says. Kept even when
    /// nothing did: another name's records may yet join these
    /// (`Input::Joined`).
    pub(super) fn retire(&mut self, over: Input, sequence: u64) -> Retired {
        let ran = self.transcript.ran();
        let in_turn = self.in_turn(&over);
        let undrafted = self.settle_drafts(&over);
        let newest = self.transcript.blocks().last().map(|block| block.id);
        self.begin(sequence);
        let mut update = self.transcript.apply(over.clone());
        update.evicted.extend(undrafted);
        let ended = !update.dirty.is_empty() || update.unseen.is_some() || self.transcript.ran() != ran;
        if self.retained {
            let reach = attribute(
                &mut self.authors,
                &self.transcript,
                self.serials,
                &over,
                &update,
                newest,
            );
            self.record(over, sequence, reach);
            self.records.back_mut().expect("just recorded").in_turn = in_turn;
        }
        Retired { update, ended }
    }

    /// What a call still being written shows is of no line. The line that
    /// starts it draws its own row, and one that ends the turn first leaves
    /// none, so that the row stands where a replay draws it. Answers the
    /// rows that went.
    pub(super) fn settle_drafts(&mut self, input: &Input) -> Vec<BlockId> {
        let drafts = self.transcript.drafts();
        if drafts.is_empty() || self.past {
            return Vec::new();
        }
        let settled: Vec<String> = match input {
            Input::Event(SessionEvent::ToolStarted { id, .. }) => {
                drafts.get(id).into_iter().cloned().collect()
            }
            Input::Retired
            | Input::Revived
            | Input::Event(SessionEvent::TurnEnded { .. } | SessionEvent::Closed { .. }) => {
                drafts.iter().cloned().collect()
            }
            _ => return Vec::new(),
        };
        self.records.retain(|record| {
            let gone = drafted(&record.input).is_some_and(|id| settled.contains(id));
            self.bytes -= if gone { record.bytes } else { 0 };
            !gone
        });
        let rows = self.transcript.undraw(&settled);
        self.authors.retain(|row, _| !rows.contains(row));
        rows
    }

    /// Whether `input` is heard inside a turn, for what reads otherwise there:
    /// the end of a Session, which leaves a row, and a prompt, which the turn
    /// goes on with. A rebuild cannot tell: words told whole since stand where
    /// their item began, or were taken back, and so may no longer show that
    /// the turn ran.
    pub(super) fn in_turn(&self, input: &Input) -> bool {
        let tells = matches!(
            input,
            Input::Revived | Input::Event(SessionEvent::Closed { .. }) | Input::Prompt(_) | Input::Wake(_)
        );
        tells && self.transcript.turn_state().runs()
    }

    /// Keep an input the Transcript has taken, for a rebuild to take again.
    pub(super) fn record(&mut self, input: Input, sequence: u64, reach: Option<BlockId>) {
        let bytes = input_bytes(&input);
        self.records.push_back(Record {
            sequence,
            steer: false,
            in_turn: false,
            past: false,
            last: sequence,
            stream: None,
            content_id: None,
            input,
            bytes,
            serial: self.serials,
            reach,
            spares: None,
            turn_state: self.transcript.turn_state(),
        });
        self.serials += 1;
        self.bytes += bytes;
    }

    pub(super) fn rebuild(&mut self, limits: ActivityLimits) -> transcript::Update {
        let runtime = self.transcript.runtime();
        let evicted = self
            .transcript
            .blocks()
            .iter()
            .map(|block| block.id)
            .collect();
        let (lexer, highlights) = Lexer::new();
        let mut start = self.start.clone();
        let drawn = Transcript::with_capacity(Arc::new(lexer), limits.blocks_per_subject);
        let was = std::mem::replace(&mut self.transcript, drawn);
        // Blocks trimmed off the front leave the rest their names.
        self.transcript.number_from(&was);
        self.highlights = highlights; // drops answers for the old content revision
        self.authors.clear();
        for at in 0..self.records.len() {
            let sequence = self.records[at].sequence;
            if let Some(start) = start.take_if(|start| start.at <= sequence) {
                self.transcript.set_unseen();
                self.transcript.go_on_from(start.standing.transcript);
            }
            self.begin(sequence);
            let serial = at as u64;
            let record = &mut self.records[at];
            let before = record.past.then(|| self.transcript.runtime());
            if record.past {
                self.transcript.swap_past();
            }
            if record.in_turn {
                self.transcript.run();
            }
            let newest = self.transcript.blocks().last().map(|block| block.id);
            let update = match &record.spares {
                Some(spares) => self.transcript.apply_sparing(record.input.clone(), spares),
                None => self.transcript.apply(record.input.clone()),
            };
            let rewound = matches!(record.input, Input::Rewind { .. });
            if !rewound && !update.evicted.is_empty() {
                self.truncated = true;
            }
            if record.steer {
                self.transcript.mark_steer();
            }
            record.serial = serial;
            record.reach = attribute(
                &mut self.authors,
                &self.transcript,
                serial,
                &record.input,
                &update,
                newest,
            );
            if let Some(before) = before {
                self.transcript.swap_past();
                self.transcript.restore_runtime(before);
            }
            self.records[at].turn_state = self.turn_state_after(at);
            adopt_orphans(&mut self.records, at);
            if rewound {
                self.forget_authors(&update);
            }
        }
        if let Some(start) = start {
            self.transcript.set_unseen();
            self.transcript.go_on_from(start.standing.transcript);
        }
        self.serials = self.records.len() as u64;
        self.transcript
            .set_earlier_dropped(self.truncated || self.start.is_some());
        self.transcript.restore_runtime(runtime);
        self.transcript.drawn_again(&was);
        self.revision = self.revision.wrapping_add(1);
        transcript::Update {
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

    /// Whether the item `identity`, whose first record is `first`, already
    /// shows what its snapshot `whole` says. A record that came while it
    /// streamed (the minute, a server's status) parts its words in two
    /// records and leaves them whole on screen, if it wrote no row and did
    /// not end their Block.
    fn said_already(&self, first: usize, identity: &(String, bool), whole: &Input) -> bool {
        let mut said = self.records[first].input.clone();
        let mut between = false;
        for record in self.records.iter().skip(first + 1) {
            if record.stream.as_ref() == Some(identity) {
                if between || !append_delta(&mut said, &record.input) {
                    return false;
                }
            } else {
                between |= record.reach.is_some()
                    || matches!(record.input, Input::Event(SessionEvent::ContentBoundary));
            }
        }
        said == *whole
    }

    pub(super) fn snapshot(
        &mut self,
        id: Option<String>,
        text: String,
        thinking: bool,
        sequence: u64,
        at: Instant,
        live: bool,
        limits: ActivityLimits,
    ) -> transcript::Update {
        let input = if thinking {
            Input::Event(SessionEvent::ThinkingDelta { text })
        } else {
            Input::Event(SessionEvent::TextDelta { text })
        };
        if !self.retained {
            self.bookkeeping(&input, at, live);
            return transcript::Update::default();
        }
        let stream = id.clone().map(|id| (id, thinking));
        if let Some(identity) = stream.as_ref() {
            if let Some(first) = self
                .records
                .iter()
                .position(|record| record.stream.as_ref() == Some(identity))
            {
                let old_sequence = self.records[first].sequence;
                if self.said_already(first, identity, &input) {
                    return transcript::Update::default();
                }
                let bytes = input_bytes(&input);
                let own = self.records.iter().filter(|record| record.stream.as_ref() == Some(identity));
                let reach = own.filter_map(|record| record.reach).max();
                let mut kept = VecDeque::new();
                for (index, record) in self.records.drain(..).enumerate() {
                    if index == first {
                        // Serials and reach are renumbered by the rebuild below.
                        kept.push_back(Record {
                            sequence: old_sequence,
                            steer: false,
                            in_turn: false,
                            past: self.past,
                            last: sequence,
                            stream: stream.clone(),
                            content_id: id.clone(),
                            input: input.clone(),
                            bytes,
                            serial: 0,
                            reach: None,
                            spares: None,
                            // The rebuild below says.
                            turn_state: TurnState::default(),
                        });
                    }
                    if record.stream.as_ref() != Some(identity) {
                        kept.push_back(record);
                    }
                }
                // Whether trimming it takes a row away.
                kept[first].reach = reach;
                self.records = kept;
                self.bytes = self.records.iter().map(|record| record.bytes).sum();
                self.bookkeeping(&input, at, live);
                self.trim(limits);
                return self.rebuild(limits);
            }
            // Its row is of a page not here.
            if self.last_item == stream {
                self.bookkeeping(&input, at, live);
                return transcript::Update::default();
            }
        } else {
            self.coverage = TranscriptCoverage::Partial;
        }
        self.append(input, stream, id, sequence, at, live, limits)
    }

    pub(super) fn coverage(&self) -> TranscriptCoverage {
        if self.truncated && self.coverage != TranscriptCoverage::Unavailable {
            TranscriptCoverage::Partial
        } else {
            self.coverage
        }
    }

    pub(super) fn prune_timings(&mut self, limits: ActivityLimits) {
        if self.timings.len() <= limits.blocks_per_subject.max(1) {
            return;
        }
        let visible: BTreeSet<&str> = self
            .transcript
            .blocks()
            .iter()
            .filter_map(|block| {
                if let transcript::Body::Tool(tool) = &block.body {
                    Some(tool.call.as_str())
                } else {
                    None
                }
            })
            .collect();
        self.timings.retain(|id, timing| {
            visible.contains(id.as_str()) || matches!(timing, ToolTiming::Running(_))
        });
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct RuntimeState {
    pub(super) transcript: transcript::Runtime,
    pub(super) status: AgentStatus,
    /// `None` from a Server that kept none of it: the log's replay has it.
    #[serde(default)]
    last: Option<Last>,
    pub(super) fresh: bool,
    pub(super) busy: bool,
    pub(super) outcome: Option<TurnOutcome>,
    pub(super) timings: HashMap<String, ToolTiming>,
}

/// `SubjectState`'s fields of these names.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Last {
    covered: Option<AgentStatus>,
    last_status: Option<AgentStatus>,
    last_item: Option<(String, bool)>,
}

impl RuntimeState {
    pub(super) fn capture(state: &SubjectState) -> Self {
        Self {
            transcript: state.transcript.runtime(),
            status: state.status,
            last: Some(Last {
                covered: state.covered,
                last_status: state.last_status,
                last_item: state.last_item.clone(),
            }),
            fresh: state.fresh,
            busy: state.busy,
            outcome: state.last_outcome.clone(),
            timings: state.timings.clone(),
        }
    }
    pub(super) fn restore(self, state: &mut SubjectState) {
        state.transcript.restore_runtime(self.transcript);
        state.status = self.status;
        if let Some(last) = self.last {
            state.covered = last.covered;
            state.last_status = last.last_status;
            state.last_item = last.last_item;
        }
        state.fresh = self.fresh;
        state.busy = self.busy;
        state.last_outcome = self.outcome;
        state.timings = self.timings;
        // They run on, as the timings say.
        state.stopped.clear();
    }
}

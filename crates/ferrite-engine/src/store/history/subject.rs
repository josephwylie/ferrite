//! Where one Subject's lines lie in its log, cut into pieces that fold on
//! their own: each keeps the earlier lines it needs and the later ones that
//! land in it. Built line by line, in order.
//!
//! A piece may begin only at a line that joins nothing before it
//! (`Subject::begins`). What still crosses a cut is what one record says of
//! an earlier one's row (a result, a turn's end), so each open call keeps
//! its lines: an earlier piece is owed the new one, and the new piece
//! carries the old ones. A rewrite of streamed words (a snapshot, a
//! retraction) can change how all the text around it joins, so it fuses the
//! pieces it reaches instead.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::io;
use std::ops::Range;

use ferrite_core::activity::AgentStatus;
use ferrite_core::progress::{ANSWER_NEEDED, APPROVAL_NEEDED};
use ferrite_core::thread_log::activity::Coverage;
use ferrite_core::thread_log::{Record, StoredPhase, StoredRunState};
use ferrite_core::{next_steps, visual, TurnOutcome};

use super::said::{Said, What};

/// Whole lines of the log, one after another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Run {
    pub at: u64,
    pub len: u32,
}

impl Run {
    pub fn end(self) -> u64 {
        self.at + u64::from(self.len)
    }

    fn push(runs: &mut Vec<Run>, next: Run) {
        match runs.last_mut() {
            Some(last) if last.end() == next.at && last.len.checked_add(next.len).is_some() => {
                last.len += next.len
            }
            _ => runs.push(next),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Piece {
    pub start: u64,
    pub lines: Vec<Run>,
    pub before: Vec<Run>,
    pub owed: Vec<Run>,
    /// It follows what a rewind dropped, so it never folds in one page with
    /// what is before it.
    pub after_rewind: bool,
}

impl Piece {
    pub fn bytes(&self) -> u64 {
        self.lines.iter().map(|run| u64::from(run.len)).sum()
    }
}

#[derive(Debug)]
pub(super) struct TurnStart {
    pub prompt_id: Option<String>,
    pub wake: bool,
    prompt: Prompted,
    /// The line that gave `prompt_id`.
    sent: Option<Run>,
    /// `State::prompt` and `State::turn_row` before this one.
    prompt_before: Option<Prompted>,
    row_before: Option<TurnRow>,
}

impl TurnStart {
    fn at(&self) -> u64 {
        self.prompt.line.at
    }
}

/// The newest prompt since a turn's row last ended one, which makes the next
/// a steer; and what the Subject was doing when it came.
#[derive(Debug, Clone, Copy)]
struct Prompted {
    line: Run,
    doing: Option<Run>,
}

/// The last line that drew a turn's end. A status draws one only when it
/// changes, so with the one it changed.
#[derive(Debug, Clone, Copy)]
struct TurnRow {
    line: Run,
    status: Option<Run>,
}

/// What a status changed: the line that brought the one before it, and
/// whether the change ended a turn.
#[derive(Debug, Clone, Copy)]
struct StatusChange {
    before: Option<Run>,
    ended: bool,
}

/// Another name joined this one at `at`, and what either ran then ran on.
#[derive(Debug)]
struct Join {
    at: u64,
    running: Vec<u64>,
}

/// The lines a rewind dropped, and those that drop them again in a fold:
/// the prompt it went back to, and the rewind.
#[derive(Debug)]
struct Rewound {
    dropped: Range<u64>,
    lines: Vec<Run>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Row,
    Visual { replaces: bool },
    NextSteps,
    Compaction,
}

#[derive(Debug)]
struct Call {
    kind: Kind,
    /// Its row's line; a result can come first.
    start: Option<Run>,
    /// Every line that shaped its row.
    lines: Vec<Run>,
    running: bool,
    /// Its work goes on in the background, and has not reported back.
    background: bool,
    /// It went to the background while it ran.
    launched: bool,
    /// Where the visual that replaced it began, and where it showed.
    replaced: Option<[Run; 2]>,
    /// The visuals it replaced. Without one of them it would another.
    replaces: Vec<u64>,
    /// The piece that already carries `lines`.
    carried: u64,
}

impl Call {
    fn new(kind: Kind, start: Option<Run>) -> Self {
        Self {
            kind,
            start,
            lines: Vec::new(),
            running: false,
            background: false,
            replaced: None,
            replaces: Vec::new(),
            launched: false,
            carried: 0,
        }
    }

    /// Undo a replacement by a visual that began at `since` or later.
    fn show_again(&mut self, since: u64) {
        if let Some(lines) = self.replaced.take_if(|[start, _]| start.at >= since) {
            self.lines.retain(|line| !lines.contains(line));
        }
    }
}

/// The compaction this turn ran or runs, whose row `call` stands for.
#[derive(Debug, Clone, Copy)]
struct Compaction {
    call: u64,
    running: bool,
    /// Its report, still to come, lands on its row.
    reportable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doing {
    Idle,
    Streaming,
    Blocked,
    Closed,
}

/// What the lines so far leave true: for each kind of latest-wins state,
/// the line that said it last.
#[derive(Debug)]
struct State {
    latest: BTreeMap<&'static str, Run>,
    list_changes: Vec<(&'static str, Run)>,
    /// The reports that add up to the turn's token counts, and whether each
    /// only went on from the one before it: a later one then stands in for it.
    usage: Vec<(Run, bool)>,
    reported: (u64, u64),
    prompt: Option<Prompted>,
    turn_row: Option<TurnRow>,
    /// None of these reaches back past the one before it.
    rewinds: Vec<Rewound>,
    /// The running or last turn's prompt, and what left the Subject idle
    /// for it to start one.
    turn: Vec<Run>,
    /// The thought the status line takes its heading from.
    thought: Thought,
    /// The one another name of this Subject left last, which the next words
    /// of thought join and take the heading from.
    joined: Option<Thought>,
    /// The newest part of a reasoning summary, and its lines.
    part: Option<(u64, Thought)>,
    /// The next words of thought join the last.
    thinking: bool,
    doing: Doing,
    phase: Option<StoredPhase>,
    /// What each call said of its progress, until it settles.
    told: BTreeMap<u64, Told>,
    status: AgentStatus,
    /// Where content first came, and the key it came under: a history is
    /// covered from there.
    began: Option<(u64, Option<Box<str>>)>,
}

/// The lines that leave a call's progress as it stands.
#[derive(Debug, Default)]
struct Told {
    last: Option<Run>,
    message: Option<Run>,
    elapsed: Option<(u64, Run)>,
}

/// The lines of a thought, with one of another kind that came between two of
/// its own: one item joins the thought of another only across such a line.
#[derive(Debug, Clone, Default)]
struct Thought {
    lines: Vec<Run>,
    /// The name it began under.
    key: Option<Box<str>>,
    /// The last line kept is not one of its own.
    parted: bool,
}

impl Thought {
    fn new(key: Option<&str>) -> Self {
        Self {
            key: key.map(Into::into),
            ..Self::default()
        }
    }
}

/// How the last Block stands, for whether the next words join it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// Nothing joins it.
    Row,
    /// A turn's end no completion has timed yet.
    UntimedEnd,
    /// An answer; `open` while more text still joins its last Block. Even
    /// closed, the next section continues its Markdown.
    Answer {
        open: bool,
    },
    Thought {
        open: bool,
    },
}

#[derive(Debug)]
pub(super) struct Subject {
    pub pieces: Vec<Piece>,
    pub turns: Vec<TurnStart>,
    cut: u64,
    hasher: RandomState,
    calls: HashMap<u64, Call>,
    /// The call each line starts or tells the progress of. Folded without the
    /// rest of the call's lines, it leaves the call running.
    needs: HashMap<u64, u64>,
    running: Vec<u64>,
    /// Results that came before their call.
    early: Vec<u64>,
    /// The calls that drew a visual, oldest first.
    visuals: Vec<u64>,
    compaction: Option<Compaction>,
    /// The last one's row. A phase that still says compacting starts no
    /// other while this one is known.
    compacted: Option<u64>,
    /// Where each identified item, and each item's stream, began.
    items: HashMap<u64, u64>,
    /// What each part of a reasoning summary says so far.
    parts: HashMap<u64, DefaultHasher>,
    /// Each line that rewrote earlier words, and where those began.
    rewrites: Vec<(u64, Run)>,
    delivered: HashSet<u64>,
    retracted: HashSet<u64>,
    /// Each status line, read against the ones before it under its own name.
    statuses: HashMap<u64, StatusChange>,
    joins: Vec<Join>,
    /// Hearing lines a second time (`join`): each was taken once already.
    again: bool,
    tail: Tail,
    state: State,
}

impl Subject {
    /// `cut`: how long a piece grows before the next begins at the first
    /// line that can begin one.
    pub fn new(cut: u64, hasher: RandomState) -> Self {
        Self {
            pieces: Vec::new(),
            turns: Vec::new(),
            cut,
            hasher,
            calls: HashMap::new(),
            needs: HashMap::new(),
            running: Vec::new(),
            early: Vec::new(),
            visuals: Vec::new(),
            compaction: None,
            compacted: None,
            items: HashMap::new(),
            parts: HashMap::new(),
            rewrites: Vec::new(),
            delivered: HashSet::new(),
            retracted: HashSet::new(),
            statuses: HashMap::new(),
            joins: Vec::new(),
            again: false,
            tail: Tail::Row,
            state: State {
                latest: BTreeMap::new(),
                list_changes: Vec::new(),
                usage: Vec::new(),
                reported: (0, 0),
                prompt: None,
                turn_row: None,
                rewinds: Vec::new(),
                turn: Vec::new(),
                thought: Thought::default(),
                joined: None,
                part: None,
                thinking: false,
                doing: Doing::Idle,
                phase: None,
                told: BTreeMap::new(),
                status: AgentStatus::Unknown,
                began: None,
            },
        }
    }

    /// Main after a conversation reset: only its model goes on.
    pub fn reset(&self, line: Run) -> Self {
        let mut fresh = Self::new(self.cut, self.hasher.clone());
        let model = self.state.latest.get("model").copied();
        fresh.state.latest.extend(model.map(|line| ("model", line)));
        fresh.state.latest.insert("session", line);
        fresh.pieces.push(Piece {
            start: line.at,
            lines: vec![line],
            before: model.into_iter().collect(),
            ..Piece::default()
        });
        fresh
    }

    /// The lines a fold of the newest page needs first, whatever piece it
    /// starts at: all this Subject's state, and every row that may yet
    /// change.
    pub fn before_newest(&self) -> Vec<Run> {
        let mut lines = self.standing();
        lines.extend(self.state.usage.iter().map(|(line, _)| line));
        for call in self.running.iter().chain(&self.compacted) {
            lines.extend(&self.calls[call].lines);
        }
        lines
    }

    /// What says how this Subject stands, without its content.
    pub fn outline(&self) -> BTreeSet<Run> {
        self.complete(self.standing(), u64::MAX)
    }

    /// The newest line of each latest-wins kind.
    fn standing(&self) -> Vec<Run> {
        let state = &self.state;
        let mut lines: Vec<Run> = state.latest.values().copied().collect();
        lines.extend(self.prompted());
        lines.extend(self.last_turn_row());
        lines.extend(&state.turn);
        lines.extend(state.list_changes.iter().map(|(_, line)| line));
        if state.phase.is_some() {
            lines.extend(&state.thought.lines);
        }
        for told in state.told.values() {
            lines.extend(told.last.iter().chain(&told.message));
            lines.extend(told.elapsed.map(|(_, line)| line));
        }
        lines.extend(state.usage.last().map(|(line, _)| line));
        lines
    }

    fn prompted(&self) -> impl Iterator<Item = Run> {
        let prompt = self.state.prompt;
        prompt
            .into_iter()
            .flat_map(|prompt| prompt.doing.into_iter().chain([prompt.line]))
    }

    fn last_turn_row(&self) -> impl Iterator<Item = Run> {
        let row = self.state.turn_row;
        row.into_iter()
            .flat_map(|row| row.status.into_iter().chain([row.line]))
    }

    /// Where the thought in `standing` begins, and the key it came under. It
    /// joins nothing before it.
    pub fn thought_begins(&self) -> Option<(u64, Option<&str>)> {
        let state = &self.state;
        let first = state.phase.and(state.thought.lines.first())?;
        Some((first.at, state.thought.key.as_deref()))
    }

    /// `lines` from before `start`, with those they do not fold without: the
    /// rest of a call one of them is of, what that replaced, and the rewind
    /// that dropped one.
    pub fn complete(&self, lines: Vec<Run>, start: u64) -> BTreeSet<Run> {
        let mut lines: BTreeSet<Run> = lines.into_iter().filter(|line| line.at < start).collect();
        loop {
            let mut more: Vec<Run> = lines
                .iter()
                .filter_map(|line| self.calls.get(self.needs.get(&line.at)?))
                .flat_map(|call| {
                    let replaced = call.replaces.iter().filter_map(|call| self.calls.get(call));
                    replaced.chain([call]).flat_map(|call| &call.lines)
                })
                .copied()
                .collect();
            for rewound in &self.state.rewinds {
                let Range { start: cut, end } = rewound.dropped;
                let within = Run { at: cut, len: 0 }..=Run {
                    at: end,
                    len: u32::MAX,
                };
                if end == start || lines.range(within).next().is_some() {
                    more.extend(&rewound.lines);
                }
            }
            let known = lines.len();
            lines.extend(more.into_iter().filter(|line| line.at < start));
            if lines.len() == known {
                return lines;
            }
        }
    }

    pub fn began(&self) -> Option<(u64, Option<&str>)> {
        let (at, key) = self.state.began.as_ref()?;
        Some((*at, key.as_deref()))
    }

    fn key(&self, kind: &'static str, id: impl Hash) -> u64 {
        self.hasher.hash_one((kind, id))
    }

    fn start(&self) -> u64 {
        self.pieces.last().map_or(0, |piece| piece.start)
    }

    fn piece_at(&self, at: u64) -> usize {
        self.pieces
            .partition_point(|piece| piece.start <= at)
            .saturating_sub(1)
    }

    /// Whether `said` joins nothing before it: folded first, it draws what
    /// it draws after everything else.
    fn begins(&self, said: &Said) -> bool {
        if self.compaction.as_ref().is_some_and(|it| it.running) {
            return false;
        }
        let closed = !matches!(
            self.tail,
            Tail::Answer { open: true } | Tail::Thought { open: true }
        );
        match &said.what {
            What::Prompt { .. } => true,
            What::Start { call, name, .. } => {
                !next_steps::is_tool(name) && !self.calls.contains_key(&self.key("call", call))
            }
            What::Thought(text) => closed && !text.is_empty(),
            // A blank line belongs to the section before it.
            What::Text(text) => {
                closed
                    && !matches!(self.tail, Tail::Answer { .. })
                    && text
                        .chars()
                        .next()
                        .is_some_and(|first| !first.is_whitespace())
            }
            _ => false,
        }
    }

    fn begin(&mut self, start: u64, after_rewind: bool) {
        let state = &self.state;
        let mut before: Vec<Run> = ["clock", "doing", "status", "phase"]
            .iter()
            .filter_map(|kind| state.latest.get(kind).copied())
            .chain(self.prompted())
            .chain(self.last_turn_row())
            .collect();
        if state.phase.is_some_and(noisy) {
            let compacted = self.compacted.and_then(|call| self.calls.get(&call));
            before.extend(compacted.into_iter().flat_map(|call| &call.lines));
        }
        for call in self.running.iter().filter_map(|call| self.calls.get(call)) {
            if call.kind == Kind::NextSteps {
                before.extend(&call.lines);
            }
        }
        self.pieces.push(Piece {
            start,
            before,
            after_rewind,
            ..Piece::default()
        });
    }

    /// Take in the next line of this Subject. A line Activity would refuse
    /// (a repeated delivery, words of a retracted item) is left out.
    pub fn take(&mut self, line: Run, said: &Said) {
        if let What::Rewind(prompt) = said.what {
            return self.rewind(line, prompt);
        }
        let retracts = matches!(said.what, What::Retract(_));
        if let Some(item) = said.item.filter(|_| !retracts && !self.again) {
            if self.retracted.contains(&self.key("item", item)) {
                return;
            }
            if let Some(kind) = said.delivery() {
                if !self.delivered.insert(self.key(kind, item)) {
                    return;
                }
            }
        }
        match self.pieces.last() {
            None => self.begin(line.at, false),
            Some(piece) if piece.bytes() >= self.cut && self.begins(said) => {
                self.begin(line.at, false)
            }
            _ => {}
        }
        let piece = self.pieces.last_mut().expect("a piece takes every line");
        Run::push(&mut piece.lines, line);
        if said.attributed && !retracts {
            let began = &mut self.state.began;
            began.get_or_insert_with(|| (line.at, said.key.map(Into::into)));
        }
        self.note(line, said);
        self.part_thought(line, said);
        if let Some(item) = said.item.filter(|_| !retracts) {
            let item = self.key("item", item);
            self.items.entry(item).or_insert(line.at);
        }
    }

    fn note(&mut self, line: Run, said: &Said) {
        let now = !said.past;
        match &said.what {
            What::Text(_) | What::Message { thinking: false } => self.answer(line, said),
            What::Thought(_) | What::Message { thinking: true } => self.thought(line, said),
            What::Whole { thinking } => {
                let stream = self.key("stream", (said.item, thinking));
                match self.items.get(&stream) {
                    Some(first) if said.item.is_some() => {
                        let first = *first;
                        self.rewrite(line, first, true);
                        self.rethink(line, &[first]);
                        self.tail = Tail::Answer { open: true };
                    }
                    _ if *thinking => self.thought(line, said),
                    _ => self.answer(line, said),
                }
            }
            What::Part {
                item,
                number,
                text,
                whole,
            } => {
                let part = self.key("part", (item, number));
                self.part(line, said, part, text, *whole);
            }
            What::Retract(ids) => {
                let mut began = Vec::new();
                for id in *ids {
                    let item = self.key("item", id);
                    self.retracted.insert(item);
                    began.extend(self.items.get(&item));
                    for thinking in [false, true] {
                        let stream = self.key("stream", (Some(id.as_str()), thinking));
                        self.items.remove(&stream);
                    }
                }
                if let Some(first) = began.iter().copied().min() {
                    // What it takes away may be all that kept the text
                    // around it apart.
                    self.rewrite(line, first, true);
                    self.rethink(line, &began);
                    self.tail = Tail::Answer { open: true };
                }
            }
            What::Boundary => self.close(),
            What::Prompt { wake } => self.prompt(line, *wake, now),
            What::PromptSent { id } => {
                if let Some(turn) = self.turns.last_mut() {
                    turn.prompt_id = id.map(str::to_owned);
                    turn.sent = Some(line);
                    let at = turn.at();
                    if at < self.start() {
                        self.owe(at, line);
                    }
                }
            }
            What::Clock => {
                self.state.latest.insert("clock", line);
            }
            What::Notice => self.row(),
            What::Start { call, name, input } => self.call(line, call, name, input, now),
            What::Call(call) => {
                let call = self.key("call", call);
                self.touch(call, line);
            }
            What::CallProgress {
                call,
                message,
                elapsed,
            } => {
                let key = self.key("call", call);
                self.needs.insert(line.at, key);
                let call = self.calls.get(&key);
                let settled = call.is_some_and(|call| {
                    call.kind == Kind::Row && call.start.is_some() && !call.running
                });
                if settled {
                    self.touch(key, line);
                } else if now && !self.turn_over() && self.state.doing != Doing::Closed {
                    let told = self.state.told.entry(key).or_default();
                    told.last = Some(line);
                    if *message {
                        told.message = Some(line);
                    }
                    if let Some(elapsed) =
                        elapsed.filter(|at| told.elapsed.is_none_or(|(most, _)| *at >= most))
                    {
                        told.elapsed = Some((elapsed, line));
                    }
                    if self.state.doing != Doing::Blocked {
                        self.doing(line, Doing::Streaming);
                    }
                    self.phase(line, Some(StoredPhase::Working));
                }
            }
            What::Denied(call) => {
                let call = self.known(call);
                self.touch(call, line);
                // A visual or next steps wait for the turn's end all the same.
                if self.calls[&call].kind == Kind::Row {
                    self.settle(call);
                }
            }
            What::Finish {
                call,
                background,
                failed,
            } => self.finish(line, call, *background, *failed),
            What::Caption(ids) => {
                let last = ids
                    .iter()
                    .map(|id| self.key("call", id))
                    .filter_map(|id| Some((self.calls.get(&id)?, id)))
                    .filter(|(call, _)| call.kind == Kind::Row)
                    .filter_map(|(call, id)| Some((call.start?.at, id)))
                    .max();
                if let Some((_, call)) = last {
                    self.touch(call, line);
                }
            }
            What::Phase { phase, detail } => self.report(line, *phase, detail, now),
            What::Compacted => match self.compaction.take_if(|it| it.reportable) {
                Some(compaction) => self.touch(compaction.call, line),
                None => self.row(),
            },
            What::List(kind) => {
                // A plan replaces a task list and a task list a plan.
                let plan = *kind != "background";
                self.state
                    .list_changes
                    .retain(|(changed, _)| plan == (*changed == "background"));
                if *kind == "plan" {
                    self.state.latest.remove("tasks");
                }
                self.state.latest.insert(kind, line);
            }
            What::ListChange(kind) => self.state.list_changes.push((kind, line)),
            What::Usage {
                input,
                output,
                window,
            } => {
                let (said_input, said_output) = self.state.reported;
                let goes_on =
                    *input >= said_input && *output >= said_output && !self.state.usage.is_empty();
                if goes_on {
                    self.state.usage.pop_if(|(_, went_on)| *went_on);
                }
                self.state.usage.push((line, goes_on));
                self.state.reported = (*input, *output);
                if *window {
                    self.state.latest.insert("context_window", line);
                }
            }
            What::Latest(kind) => {
                if *kind == "turn_details" {
                    self.settle_usage();
                }
                self.state.latest.insert(kind, line);
            }
            What::Session => {
                self.state.latest.insert("session", line);
                self.state.latest.insert("model", line);
            }
            What::Ended(outcome) => self.ended(line, &outcome.live(), now),
            What::RunState(state) => {
                let (doing, status) = match state {
                    StoredRunState::Running => (Doing::Streaming, AgentStatus::Working),
                    StoredRunState::RequiresAction => (Doing::Blocked, AgentStatus::Waiting),
                    StoredRunState::Idle => (Doing::Idle, AgentStatus::Idle),
                };
                self.doing(line, doing);
                self.status(line, status);
            }
            What::Closed => {
                for call in self.running.clone() {
                    self.touch(call, line);
                    self.stop(call);
                }
                self.forget_early();
                self.state.part = None;
                if matches!(self.state.doing, Doing::Streaming | Doing::Blocked) {
                    self.turn_row(line);
                }
                self.row();
                self.doing(line, Doing::Closed);
                self.status(line, AgentStatus::Unknown);
                self.phase(line, None);
                self.state.latest.insert("closed", line);
            }
            What::Completed => {
                if self.tail != Tail::UntimedEnd {
                    self.turn_row(line);
                }
                self.tail = Tail::Row;
                self.state.latest.insert("completed", line);
            }
            What::Status(status) => {
                let outcome = status.turn_outcome();
                let change = *self.statuses.entry(line.at).or_insert(StatusChange {
                    before: self.state.latest.get("status").copied(),
                    ended: self.state.status != *status && outcome.is_some(),
                });
                // A row still running hears each status, and reads it
                // against the one before.
                for call in self.running.clone() {
                    for line in change.before.into_iter().chain([line]) {
                        self.touch(call, line);
                    }
                }
                if let Some(outcome) = outcome.filter(|_| change.ended) {
                    self.ended(line, &outcome, true);
                    if let Some(row) = self.state.turn_row.as_mut().filter(|row| row.line == line) {
                        row.status = change.before;
                    }
                }
                if !matches!(
                    status,
                    AgentStatus::Working | AgentStatus::Pending | AgentStatus::Waiting
                ) {
                    self.retire(line);
                }
                self.status(line, *status);
            }
            What::Detached => {
                for call in self.running.clone() {
                    self.touch(call, line);
                }
                self.retire(line);
                self.state.latest.insert("coverage", line);
                self.state.began = None;
            }
            What::Introduced => {
                self.state.latest.insert("introduced", line);
            }
            What::Coverage(coverage) => {
                self.state.latest.insert("coverage", line);
                if **coverage == Coverage::Unavailable {
                    self.state.began = None;
                }
            }
            What::Rewind(_) => unreachable!("taken before any piece"),
        }
    }

    fn answer(&mut self, line: Run, said: &Said) {
        self.stream(line, said, false);
        self.state.thinking = false;
        self.tail = Tail::Answer { open: true };
        if !said.past {
            self.phase(line, Some(StoredPhase::Answering));
            self.doing(line, Doing::Streaming);
        }
    }

    fn thought(&mut self, line: Run, said: &Said) {
        self.stream(line, said, true);
        let empty = matches!(said.what, What::Thought(""));
        if !empty {
            let joined = self.state.joined.take();
            if !std::mem::replace(&mut self.state.thinking, true) {
                self.state.thought = Thought::new(said.key);
            } else if let Some(joined) = joined {
                self.state.thought = joined;
            }
            self.state.thought.lines.push(line);
            self.tail = Tail::Thought { open: true };
        }
        if !said.past {
            self.phase(line, Some(StoredPhase::Thinking));
            self.doing(line, Doing::Streaming);
        }
    }

    /// More of one part of a reasoning summary, or all of it.
    fn part(&mut self, line: Run, said: &Said, part: u64, text: &str, whole: bool) {
        let before = self.parts.get(&part);
        if text.is_empty() && (before.is_none() || !whole) {
            return;
        }
        let empty = || self.hasher.build_hasher();
        let mut words = before.filter(|_| !whole).cloned().unwrap_or_else(empty);
        words.write(text.as_bytes());
        let changed = before.is_none_or(|before| before.finish() != words.finish());
        self.parts.insert(part, words);
        match self.items.get(&part).copied() {
            Some(first) => self.rewrite(line, first, false),
            None => {
                self.items.insert(part, line.at);
                self.row();
                self.state.part = Some((part, Thought::new(said.key)));
            }
        }
        let over = whole && (self.turn_over() || self.state.doing == Doing::Closed);
        let Some((_, thought)) = self
            .state
            .part
            .as_mut()
            .filter(|(newest, _)| *newest == part)
        else {
            return;
        };
        thought.lines.push(line);
        if changed && !over && !said.past {
            self.state.thought = thought.clone();
            self.phase(line, Some(StoredPhase::Thinking));
            self.doing(line, Doing::Streaming);
        }
    }

    /// Keep the first line that comes between two of a thought's.
    fn part_thought(&mut self, line: Run, said: &Said) {
        let state = &mut self.state;
        let thought = state.joined.as_mut().unwrap_or(&mut state.thought);
        let its_own = matches!(
            said.what,
            What::Thought(_)
                | What::Part { .. }
                | What::Whole { .. }
                | What::Message { .. }
                | What::Retract(_)
        );
        if its_own {
            thought.parted = false;
        } else if state.thinking && !std::mem::replace(&mut thought.parted, true) {
            thought.lines.push(line);
        }
    }

    /// `line` changed the words that began at each of `began`, maybe a
    /// thought's.
    fn rethink(&mut self, line: Run, began: &[u64]) {
        for thought in self
            .state
            .joined
            .iter_mut()
            .chain([&mut self.state.thought])
        {
            if thought.lines.iter().any(|said| began.contains(&said.at)) {
                thought.lines.push(line);
            }
        }
    }

    /// Note where an item's streamed words begin, for a snapshot to replace.
    fn stream(&mut self, line: Run, said: &Said, thinking: bool) {
        if said.item.is_some() && !matches!(said.what, What::Message { .. }) {
            let stream = self.key("stream", (said.item, thinking));
            self.items.entry(stream).or_insert(line.at);
        }
    }

    /// `line` changes words that began at `first`: join the pieces from
    /// theirs on into one, with the piece before it when the text there may
    /// join them now. Pieces a rewind parts stay apart, so `line` itself
    /// goes to the words it changes.
    fn rewrite(&mut self, line: Run, first: u64, joins: bool) {
        self.rewrites.push((first, line));
        let home = self.piece_at(first);
        let parted = |piece: &Piece| piece.after_rewind;
        let since = self.pieces[..=home].iter().rposition(parted).unwrap_or(0);
        let from =
            since.max(home - usize::from(joins && home > 0 && first <= self.pieces[home].start));
        let until = self.pieces[home + 1..].iter().position(parted);
        match until {
            Some(until) => {
                self.fuse(from..home + 1 + until);
                self.pieces[from].lines.push(line);
            }
            None => self.fuse(from..self.pieces.len()),
        }
    }

    /// Join the pieces of `range` into its first.
    fn fuse(&mut self, range: Range<usize>) {
        let from = range.start;
        let later: Vec<Piece> = self.pieces.drain(from + 1..range.end).collect();
        let piece = &mut self.pieces[from];
        for next in later {
            for run in next.lines {
                Run::push(&mut piece.lines, run);
            }
            piece.before.extend(next.before);
            piece.owed.extend(next.owed);
        }
        let start = piece.start;
        piece.before.retain(|run| run.at < start);
    }

    /// A Block nothing joins was drawn.
    fn row(&mut self) {
        self.state.thinking = false;
        self.tail = Tail::Row;
    }

    fn close(&mut self) {
        self.state.thinking = false;
        match &mut self.tail {
            Tail::Answer { open } | Tail::Thought { open } => *open = false,
            Tail::Row | Tail::UntimedEnd => {}
        }
    }

    /// The row that ends a turn: a compaction still running settles with it.
    fn turn_row(&mut self, line: Run) {
        self.state.prompt = None;
        self.state.turn_row = Some(TurnRow {
            line,
            status: self.state.latest.get("status").copied(),
        });
        self.state.thinking = false;
        self.settle_compaction(line);
        self.tail = Tail::UntimedEnd;
    }

    fn settle_compaction(&mut self, line: Run) {
        if let Some(compaction) = self.compaction.as_mut().filter(|it| it.running) {
            compaction.running = false;
            let call = compaction.call;
            self.touch(call, line);
        }
        self.compaction.take_if(|it| !it.reportable);
    }

    fn doing(&mut self, line: Run, doing: Doing) {
        if self.state.doing != doing {
            self.state.doing = doing;
            self.state.latest.insert("doing", line);
            // The last turn's outcome is not this one's.
            if matches!(doing, Doing::Streaming | Doing::Blocked) {
                self.state.latest.insert("resumed", line);
            }
        }
    }

    /// Which outcome a status brings depends on the one it changes, and one
    /// that changes nothing brings none: keep the line that brought it.
    fn status(&mut self, line: Run, status: AgentStatus) {
        let latest = &mut self.state.latest;
        let before = latest.get("status").copied();
        if self.state.status == status && before.is_some() {
            return;
        }
        latest.extend(
            before
                .filter(|before| *before != line)
                .map(|line| ("status before", line)),
        );
        latest.insert("status", line);
        self.state.status = status;
    }

    /// The last turn ended, and nothing has run since.
    fn turn_over(&self) -> bool {
        let latest = |kind| self.state.latest.get(kind).map(|line| line.at);
        latest("ended") > latest("resumed").max(latest("rewind"))
    }

    /// `None`: the turn is over, and its live words with it.
    fn phase(&mut self, line: Run, phase: Option<StoredPhase>) {
        if phase.is_none() {
            self.state.told.clear();
        }
        self.state.phase = phase;
        self.state.latest.insert("phase", line);
    }

    fn prompt(&mut self, line: Run, wake: bool, now: bool) {
        let doing = self.state.latest.get("doing").copied();
        let prompt = Prompted { line, doing };
        self.turns.push(TurnStart {
            prompt_id: None,
            wake,
            prompt,
            sent: None,
            prompt_before: self.state.prompt,
            row_before: self.state.turn_row,
        });
        if now && self.state.doing != Doing::Streaming {
            // A turn a closed or waiting Subject starts clears nothing, so
            // the one that did still counts.
            if self.state.doing == Doing::Idle {
                self.state.turn.clear();
            }
            self.state.turn.extend(doing);
            self.state.turn.push(line);
            for call in self.running.clone() {
                if self.calls[&call].kind == Kind::NextSteps {
                    self.touch(call, line);
                    self.settle(call);
                }
            }
            self.phase(line, None);
            self.phase(line, Some(StoredPhase::Working));
            self.state.part = None;
            if self.state.doing == Doing::Idle {
                let last = self.state.usage.len().saturating_sub(1);
                self.state.usage.drain(..last);
                self.settle_usage();
                self.state.reported.1 = 0;
                self.doing(line, Doing::Streaming);
            }
        }
        self.state.prompt = Some(prompt);
        match &mut self.compaction {
            Some(compaction) if compaction.running => compaction.reportable = false,
            compaction => *compaction = None,
        }
        self.row();
    }

    /// No later report stands in for the last one.
    fn settle_usage(&mut self) {
        if let Some((_, went_on)) = self.state.usage.last_mut() {
            *went_on = false;
        }
    }

    /// The call `id` names, whether or not its row has come.
    fn known(&mut self, id: &str) -> u64 {
        let key = self.key("call", id);
        let early = &mut self.early;
        self.calls.entry(key).or_insert_with(|| {
            early.push(key);
            Call::new(Kind::Row, None)
        });
        key
    }

    fn call(&mut self, line: Run, id: &str, name: &str, input: &serde_json::Value, now: bool) {
        let kind = if next_steps::is_tool(name) {
            Kind::NextSteps
        } else if visual::is_tool(name) {
            let shown = visual::Visual::from_input(id, input, visual::Status::Checking);
            Kind::Visual {
                replaces: shown.replace,
            }
        } else {
            Kind::Row
        };
        let key = self.key("call", id);
        self.needs.insert(line.at, key);
        let repeated = self
            .calls
            .get(&key)
            .is_some_and(|call| call.start.is_some());
        if !repeated {
            if kind == Kind::NextSteps {
                for held in self.running.clone() {
                    if self.calls[&held].kind == Kind::NextSteps {
                        self.touch(held, line);
                        self.settle(held);
                    }
                }
            }
            self.known(id);
            self.early.retain(|early| *early != key);
            let call = self.calls.get_mut(&key).expect("known");
            let settled = !call.lines.is_empty() && !call.background;
            call.kind = kind;
            call.start = Some(line);
            if !settled && now {
                call.running = true;
                self.running.push(key);
            }
        }
        self.touch(key, line);
        if kind == Kind::NextSteps {
            return self.close();
        }
        if !repeated {
            self.row();
            if matches!(kind, Kind::Visual { .. }) {
                self.visuals.push(key);
            }
        }
        if now && (!repeated || kind != Kind::Row) {
            self.phase(line, Some(StoredPhase::Working));
            self.doing(line, Doing::Streaming);
        }
    }

    fn finish(&mut self, line: Run, id: &str, background: bool, failed: bool) {
        let key = self.known(id);
        self.touch(key, line);
        self.state.told.remove(&key);
        let call = self.calls.get_mut(&key).expect("known");
        match call.kind {
            // Its row waits for the turn's end, not for this.
            Kind::NextSteps | Kind::Compaction => {}
            Kind::Visual { replaces } => {
                if replaces && !failed {
                    self.replace_before(key, line);
                }
                self.settle(key);
            }
            Kind::Row if background => {
                call.launched |= call.running || call.start.is_none();
                call.background |= call.launched;
            }
            Kind::Row => {
                // Work handed back says so in a row of its own.
                if call.background {
                    self.row();
                }
                self.stop(key);
            }
        }
    }

    /// The visual `by`, shown at `line`, folds away the one before it.
    fn replace_before(&mut self, by: u64, line: Run) {
        let Some(at) = self.visuals.iter().rposition(|key| *key == by) else {
            return;
        };
        let shown = |call: &u64| self.calls[call].replaced.is_none();
        let Some(replaced) = self.visuals[..at].iter().copied().rfind(shown) else {
            return;
        };
        let start = self.calls[&by].start.expect("a shown visual started");
        self.touch(replaced, start);
        self.touch(replaced, line);
        if let Some(call) = self.calls.get_mut(&replaced) {
            call.replaced = Some([start, line]);
        }
        if let Some(call) = self.calls.get_mut(&by) {
            call.replaces.push(replaced);
        }
    }

    /// `line` bears on the row of `call`.
    fn touch(&mut self, call: u64, line: Run) {
        let current = self.start();
        let Some(call) = self.calls.get_mut(&call) else {
            return;
        };
        let earlier = (call.carried != current).then(|| call.lines.clone());
        call.carried = current;
        call.lines.push(line);
        let home = call.start.map(|start| start.at);
        self.carry(&earlier.unwrap_or_default());
        if let Some(home) = home {
            self.owe(home, line);
        }
    }

    /// The current piece needs `lines`, wherever they are.
    fn carry(&mut self, lines: &[Run]) {
        if let Some(piece) = self.pieces.last_mut() {
            let start = piece.start;
            piece
                .before
                .extend(lines.iter().filter(|line| line.at < start));
        }
    }

    /// `line` lands in the Block the line at `home` drew.
    fn owe(&mut self, home: u64, line: Run) {
        let at = self.piece_at(home);
        if line.at > home && at + 1 < self.pieces.len() {
            self.pieces[at].owed.push(line);
        }
    }

    fn settle(&mut self, call: u64) {
        self.running.retain(|running| *running != call);
        if let Some(call) = self.calls.get_mut(&call) {
            call.running = false;
        }
    }

    /// Settled for good: its work in the background reports nothing back.
    fn stop(&mut self, call: u64) {
        self.settle(call);
        if let Some(call) = self.calls.get_mut(&call) {
            call.background = false;
        }
    }

    fn forget_early(&mut self) {
        for call in std::mem::take(&mut self.early) {
            self.calls.remove(&call);
        }
    }

    fn ended(&mut self, line: Run, outcome: &TurnOutcome, now: bool) {
        let completed = *outcome == TurnOutcome::Completed;
        let mut placed = false;
        for key in self.running.clone() {
            let call = &self.calls[&key];
            placed |= call.kind == Kind::NextSteps;
            if call.kind == Kind::Row && (call.background || !now) {
                continue;
            }
            self.touch(key, line);
            self.settle(key);
        }
        if placed {
            self.row();
        }
        self.forget_early();
        self.state.part = None;
        if !completed {
            self.turn_row(line);
        }
        if now {
            self.state.doing = Doing::Idle;
            self.state.latest.insert("doing", line);
            self.phase(line, None);
            self.state.latest.insert("ended", line);
            self.state.latest.remove("resumed");
            self.status(
                line,
                match outcome {
                    TurnOutcome::Completed => AgentStatus::Idle,
                    TurnOutcome::Interrupted => AgentStatus::Interrupted,
                    TurnOutcome::Error(_) => AgentStatus::Failed,
                },
            );
        }
    }

    /// Nothing runs any more, in the background either.
    fn retire(&mut self, line: Run) {
        for call in self.running.clone() {
            if self.calls[&call].kind != Kind::NextSteps {
                self.stop(call);
            }
        }
        if matches!(self.state.doing, Doing::Streaming | Doing::Blocked) {
            self.doing(line, Doing::Idle);
        }
        self.phase(line, None);
        self.state.latest.insert("retired", line);
    }

    fn report(&mut self, line: Run, phase: StoredPhase, detail: &str, now: bool) {
        let changed = self.state.phase != Some(phase);
        let compacting = matches!(phase, StoredPhase::Compacting);
        match self.compaction {
            Some(compaction) if compaction.running => {
                if !compacting && self.state.phase == Some(StoredPhase::Compacting) {
                    self.settle_compaction(line);
                } else {
                    self.touch(compaction.call, line);
                }
            }
            _ if compacting && changed => {
                let call = self.key("compaction", line.at);
                self.calls
                    .insert(call, Call::new(Kind::Compaction, Some(line)));
                self.needs.insert(line.at, call);
                self.touch(call, line);
                self.compacted = Some(call);
                self.compaction = Some(Compaction {
                    call,
                    running: true,
                    reportable: true,
                });
                self.row();
            }
            _ => {}
        }
        // A wait on a Decision draws nothing: the Decision's row says it.
        if changed
            && noisy(phase)
            && !compacting
            && detail != APPROVAL_NEEDED
            && detail != ANSWER_NEEDED
        {
            self.row();
        }
        if now {
            if !matches!(self.state.doing, Doing::Blocked | Doing::Closed) {
                self.doing(line, Doing::Streaming);
            }
            self.phase(line, Some(phase));
        }
    }

    /// Drop the prompt `prompt` names and everything after it, as the fold
    /// does: a prompt not found came before everything there is.
    fn rewind(&mut self, line: Run, prompt: &str) {
        let turn = self
            .turns
            .iter()
            .position(|turn| turn.prompt_id.as_deref() == Some(prompt));
        let dropped = self.turns.split_off(turn.unwrap_or(0));
        let turn = turn.and(dropped.into_iter().next());
        let cut = turn.as_ref().map_or(0, TurnStart::at);
        let state = &mut self.state;
        state.prompt = turn.as_ref().and_then(|turn| turn.prompt_before);
        state.turn_row = turn.as_ref().and_then(|turn| turn.row_before);
        state.rewinds.retain(|rewound| rewound.dropped.start < cut);
        let again = turn.into_iter().flat_map(|turn| {
            let Prompted { line, doing } = turn.prompt;
            doing.into_iter().chain([line]).chain(turn.sent)
        });
        state.rewinds.push(Rewound {
            dropped: cut..line.at,
            lines: again.chain([line]).collect(),
        });
        self.pieces.retain(|piece| piece.start < cut);
        if let Some(piece) = self.pieces.last_mut() {
            for run in &mut piece.lines {
                if run.end() > cut && run.at < cut {
                    run.len = (cut - run.at) as u32;
                }
            }
            piece.lines.retain(|run| run.at < cut);
        }
        for piece in &mut self.pieces {
            piece.owed.retain(|run| run.at < cut);
        }
        // What the dropped turns said of rows that stay, stays with them.
        let mut kept = Vec::new();
        self.calls.retain(|_, call| {
            let first = call.start.or(call.lines.first().copied());
            let stays = first.is_some_and(|first| first.at < cut);
            // Its replacement goes, so it shows again.
            call.show_again(cut);
            if let Some(start) = call.start.filter(|_| stays) {
                kept.extend(
                    call.lines
                        .iter()
                        .filter(|line| line.at >= cut)
                        .map(|line| (start.at, *line)),
                );
            }
            stays
        });
        self.compaction
            .take_if(|it| !self.calls.contains_key(&it.call));
        self.compacted
            .take_if(|call| !self.calls.contains_key(call));
        for (home, line) in kept {
            let at = self.piece_at(home);
            self.pieces[at].owed.push(line);
        }
        self.rewrites.retain(|(first, _)| *first < cut);
        for (first, line) in self.rewrites.clone() {
            if line.at >= cut {
                let at = self.piece_at(first);
                self.pieces[at].lines.push(line);
            }
        }
        let steps: Vec<u64> = self
            .running
            .iter()
            .copied()
            .filter(|call| {
                self.calls
                    .get(call)
                    .is_none_or(|call| call.kind == Kind::NextSteps)
            })
            .collect();
        for key in steps {
            self.settle(key);
            if let Some(call) = self.calls.get_mut(&key) {
                call.lines.push(line);
            }
        }
        self.visuals.retain(|call| self.calls.contains_key(call));
        self.early.clear();
        self.items.retain(|_, first| *first < cut);
        self.parts.retain(|part, _| self.items.contains_key(part));
        self.state.latest.remove("turn_diff");
        self.state.latest.insert("rewind", line);
        if matches!(self.state.doing, Doing::Streaming | Doing::Blocked) {
            self.doing(line, Doing::Idle);
        }
        self.phase(line, None);
        self.state.part = None;
        self.row();
        self.begin(line.at, true);
        let piece = self.pieces.last_mut().expect("just begun");
        piece.lines.push(line);
    }

    /// `other` was this Subject under another name all along, as `line`
    /// says. From here on both names' lines fold in one order, as if one
    /// name had said them all: what ended a turn under one ended the other's
    /// calls, but for those running now. None of them folds without the rest.
    /// How the Subject stands is what this name last said of it.
    pub fn join(
        &mut self,
        other: Subject,
        line: Run,
        mut read: impl FnMut(Run) -> io::Result<Vec<(Run, Record)>>,
    ) -> io::Result<()> {
        let ours = std::mem::replace(self, Self::new(u64::MAX, other.hasher.clone()));
        let names = [&ours, &other];
        let mut lines: Vec<Run> = names
            .iter()
            .flat_map(|name| &name.pieces)
            .flat_map(|piece| &piece.lines)
            .copied()
            .collect();
        lines.sort_unstable();
        lines.dedup();
        let running = names
            .iter()
            .flat_map(|name| name.running.iter().map(|call| (*call, &name.calls[call])))
            .filter(|(_, call)| matches!(call.kind, Kind::Row | Kind::Visual { .. }))
            .map(|(id, _)| id)
            .collect();
        let mut joins: Vec<Join> = ours.joins.into_iter().chain(other.joins).collect();
        joins.sort_unstable_by_key(|join| join.at);
        joins.push(Join {
            at: line.at,
            running,
        });
        self.statuses = ours.statuses;
        self.statuses.extend(other.statuses);

        self.again = true;
        let mut joined = joins.iter().peekable();
        for run in lines {
            for (line, record) in read(run)? {
                while let Some(join) = joined.next_if(|join| join.at < line.at) {
                    self.resume(&join.running);
                }
                self.take(
                    line,
                    &Said::of(&record).expect("a Subject's line says something"),
                );
            }
        }
        for join in joined {
            self.resume(&join.running);
        }
        self.again = false;
        // Until the join, what ended a call was what its own name said.
        for (id, call) in ours.calls.iter().chain(&other.calls) {
            if let Some(joined) = self.calls.get_mut(id) {
                joined.lines.extend(&call.lines);
                joined.lines.sort_unstable();
                joined.lines.dedup();
            }
        }

        self.joins = joins;
        self.cut = ours.cut;
        self.delivered = ours.delivered;
        self.delivered.extend(other.delivered);
        self.retracted = ours.retracted;
        self.retracted.extend(other.retracted);
        let heard = std::mem::replace(&mut self.state, ours.state);
        let state = &mut self.state;
        state.prompt = heard.prompt;
        state.turn_row = heard.turn_row;
        state.thinking = heard.thinking;
        state.part = heard.part;
        state.joined = Some(heard.thought).filter(|_| heard.thinking);
        state.began = state.began.take().or(other.state.began);
        Ok(())
    }

    /// These calls run on, whatever turn has ended.
    fn resume(&mut self, running: &[u64]) {
        for id in running {
            let Some(call) = self.calls.get_mut(id).filter(|call| !call.running) else {
                continue;
            };
            call.running = true;
            call.background = call.launched;
            self.running.push(*id);
        }
    }
}

fn noisy(phase: StoredPhase) -> bool {
    matches!(
        phase,
        StoredPhase::Compacting | StoredPhase::Retrying | StoredPhase::Waiting
    )
}

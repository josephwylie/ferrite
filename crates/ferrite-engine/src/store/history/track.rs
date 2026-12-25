//! One Subject's lines, in the pieces its history can part into. The fold
//! decides where, what each piece needs from before it, and which rows a
//! later line lands on (`Pass`). This keeps the answers.

use std::collections::HashMap;

use ferrite_core::activity::{Carried, Effect, Standing, Subject};
use ferrite_core::progress::ProgressEvent;
use ferrite_core::thread_log::page::Place;
use ferrite_core::transcript::Input;
use ferrite_core::{next_steps, visual, SessionEvent};
use serde::{Deserialize, Serialize};

use super::saved::{packed, sorted};
use super::Run;

/// The lines of one Subject between two places its history can part.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Piece {
    pub start: u64,
    pub standing: Standing,
    /// The lines that made the rows still open at `start`.
    #[serde(with = "packed")]
    pub before: Vec<Run>,
    #[serde(with = "packed")]
    pub lines: Vec<Run>,
    pub owed: Vec<Owed>,
    /// The last line that changed what its rows show, but by going on. A
    /// page read before that line is out of date.
    pub changed: u64,
}

/// A later line that lands in a piece.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) struct Owed {
    pub line: Run,
    /// Where the call it speaks of began, if of any. A rewind that drops the
    /// call takes back what it did here.
    call: Option<u64>,
}

impl Piece {
    pub fn bytes(&self) -> u64 {
        self.lines.iter().map(|line| u64::from(line.len)).sum()
    }
}

/// What a later line does to a row of an older page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Landing {
    /// Its call says more and runs on: who lives on from a later page holds
    /// that row and hears it there, so the page a reader has still does.
    GoesOn,
    Settles,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Call {
    /// The line that began it.
    start: Run,
    /// Whether its row is a tool's: not a visual, nor the next steps.
    tool: bool,
}

/// One Subject's history.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Track {
    /// Never empty.
    pub pieces: Vec<Piece>,
    /// How long the last of them is.
    pub bytes: u64,
    /// The names it had, each with where it took it.
    pub names: Vec<(u64, Subject)>,
    #[serde(serialize_with = "sorted")]
    calls: HashMap<String, Call>,
    /// Where each item began.
    #[serde(serialize_with = "sorted")]
    items: HashMap<String, u64>,
    /// The line that last set how much of its turn runs.
    status_set: Option<Run>,
    /// The prompt of the turn that runs.
    prompt: Option<Run>,
    /// The line that last made two names of it one.
    pub joined: u64,
}

impl Track {
    pub fn new(subject: Subject) -> Self {
        Self {
            pieces: vec![Piece::default()],
            bytes: 0,
            names: vec![(0, subject)],
            calls: HashMap::new(),
            items: HashMap::new(),
            status_set: None,
            prompt: None,
            joined: 0,
        }
    }

    /// The name it had before the line at `at`.
    pub fn known_as(&self, at: u64) -> &Subject {
        let later = self.names.partition_point(|(since, _)| *since < at);
        &self.names[later.saturating_sub(1)].1
    }

    /// The piece the line at `at` is in.
    pub fn piece_of(&self, at: u64) -> usize {
        let after = self.pieces.partition_point(|piece| piece.start <= at);
        after.saturating_sub(1)
    }

    /// Its line at `at`.
    pub fn line_at(&self, at: Place) -> Option<Run> {
        let lines = &self.pieces[self.piece_of(at.offset())].lines;
        let found = lines.binary_search_by_key(&at.offset(), |line| line.at);
        found.ok().map(|found| lines[found])
    }

    pub fn take(&mut self, line: Run) {
        self.bytes += u64::from(line.len);
        let last = self.pieces.last_mut().expect("never empty");
        last.lines.push(line);
    }

    /// Start a piece at `at`, before which the last one ends.
    pub fn cut(&mut self, at: u64, carried: Carried) {
        self.pieces.push(self.piece_from(at, carried));
        self.bytes = 0;
    }

    /// A piece with no line yet that starts at `at`, where the last ends.
    pub fn piece_from(&self, at: u64, carried: Carried) -> Piece {
        let last = self.pieces.last().expect("never empty");
        let made = |line: &&Run| {
            let place = Place::at(line.at);
            carried.lines.iter().any(|made| made.contains(&place))
        };
        let lines = last.before.iter().chain(&last.lines);
        let before = lines.filter(made).copied().collect();
        Piece {
            start: at,
            standing: carried.standing,
            before,
            changed: at,
            ..Piece::default()
        }
    }

    /// Make one piece of `home` and every one after it.
    pub fn fuse(&mut self, home: usize, by: u64) {
        let fused = self.pieces.drain(home..);
        let whole = fused.reduce(|mut whole, piece| {
            whole.lines.extend(piece.lines);
            whole.owed.extend(piece.owed);
            whole
        });
        let mut whole = whole.expect("a piece that is there");
        let start = whole.start;
        let owed = whole.owed.drain(..).map(|owed| owed.line);
        whole.lines.extend(owed.filter(|line| line.at >= start));
        whole.lines.sort_unstable();
        whole.lines.dedup();
        self.bytes = whole.bytes();
        whole.changed = by;
        self.pieces.push(whole);
    }

    /// `line`, which speaks of `call` if of any, lands in piece `home`.
    fn owe(&mut self, home: usize, line: Run, call: Option<Call>, by: Landing) {
        // The call that replaces a visual there means nothing without its
        // start.
        let start = call.map(|call| call.start);
        let call = start.map(|start| start.at);
        let start = start.filter(|start| self.piece_of(start.at) > home);
        let lines = start.into_iter().chain([line]);
        let owed = lines.map(|line| Owed { line, call });
        self.pieces[home].owed.extend(owed);
        if by == Landing::Settles {
            self.pieces[home].changed = line.at;
        }
    }

    /// The call whose row `input` says something of.
    fn call_of(&self, input: &Input) -> Option<(&str, Call)> {
        let Input::Event(event) = input else {
            return None;
        };
        let known = |id: &str| {
            let (id, call) = self.calls.get_key_value(id)?;
            Some((id.as_str(), *call))
        };
        let tool = |id: &str| known(id).filter(|(_, call)| call.tool);
        match event {
            SessionEvent::ToolStarted { id, .. }
            | SessionEvent::ToolOutputDelta { id, .. }
            | SessionEvent::FileChanges { id, .. }
            | SessionEvent::ToolCompleted { id, .. }
            | SessionEvent::ToolDenied { id } => known(id),
            SessionEvent::Progress {
                event: ProgressEvent::Tool { id, .. },
            } => tool(id),
            // It shows on the last of them.
            SessionEvent::ToolSummary { ids, .. } => {
                let calls = ids.iter().filter_map(|id| tool(id));
                calls.max_by_key(|(_, call)| call.start.at)
            }
            _ => None,
        }
    }

    /// The first piece `effect` reaches back into, to change what stands there.
    /// `has_call`: whether the fold still has what a call left.
    pub fn reaches(&self, effect: &Effect, has_call: impl Fn(&str) -> bool) -> Option<usize> {
        let changed = effect.changes.iter().filter_map(|item| self.items.get(item));
        let input = effect.input.as_ref();
        let first = match input {
            // These find no row to change either way.
            Some(Input::Event(
                SessionEvent::ToolOutputDelta { .. }
                | SessionEvent::ToolDenied { .. }
                | SessionEvent::Progress { .. },
            )) => None,
            _ => {
                let call = input.and_then(|input| self.call_of(input));
                let gone = call.filter(|(id, _)| !has_call(id));
                gone.map(|(_, call)| call.start.at)
            }
        };
        let cut = effect.rewinds.map(Place::offset);
        let first = changed.copied().chain(first).chain(cut).min()?;
        // What a piece begins with parts it from the one before. That may go.
        Some(self.piece_of(first.saturating_sub(1)))
    }

    /// Forget what a rewind to before `at` drops.
    fn rewind(&mut self, at: u64, by: u64) {
        self.prompt = None;
        self.items.retain(|_, item| *item < at);
        self.calls.retain(|_, call| call.start.at < at);
        for piece in &mut self.pieces {
            let owed = piece.owed.len();
            piece
                .owed
                .retain(|owed| owed.call.is_none_or(|call| call < at));
            if piece.owed.len() < owed {
                piece.changed = by;
            }
        }
    }

    /// The fold took `line`, which has `effect` and changed the rows that began
    /// at `landed`.
    pub fn hear(&mut self, line: Run, effect: Effect, landed: Vec<Place>) {
        self.take(line);
        if let Some(cut) = effect.rewinds {
            return self.rewind(cut.offset(), line.at);
        }
        let call = effect.input.as_ref().and_then(|input| self.call_of(input));
        let call = call.map(|(_, call)| call);
        let by = match &effect.input {
            Some(Input::Event(SessionEvent::ToolOutputDelta { .. })) => Landing::GoesOn,
            _ => Landing::Settles,
        };
        // Whether it ends a turn depends on what of its turn ran.
        let set = self.status_set.filter(|_| effect.sets_status);
        let prompt = self.prompt.filter(|_| effect.sets_status);
        for row in landed {
            let home = self.piece_of(row.offset());
            for earlier in set.into_iter().chain(prompt) {
                self.owe(home, earlier, None, by);
            }
            self.owe(home, line, call, by);
        }
        if effect.sets_status {
            self.status_set = Some(line);
        }
        if let Some(prompted) = effect.prompts {
            self.prompt = prompted.then_some(line);
        }
        self.note(line, effect);
    }

    /// A Session started at `line`, which ended the calls whose rows began at
    /// `landed`.
    pub fn connected(&mut self, line: Run, landed: Vec<Place>) {
        self.take(line);
        self.prompt = None;
        for row in landed {
            let home = self.piece_of(row.offset());
            self.owe(home, line, None, Landing::Settles);
        }
    }

    /// Note what `line` names, for a later line to name again.
    fn note(&mut self, line: Run, effect: Effect) {
        for item in effect.adds {
            self.items.entry(item).or_insert(line.at);
        }
        if let Some(Input::Event(SessionEvent::ToolStarted { id, name, .. })) = effect.input {
            let tool = !visual::is_tool(&name) && !next_steps::is_tool(&name);
            self.calls.entry(id).or_insert(Call { start: line, tool });
        }
    }

    /// The other Subject was this one all along. Its history is read as one
    /// from the start.
    pub fn join(&mut self, other: Self, by: u64) {
        self.pieces.extend(other.pieces);
        self.pieces[0].start = 0;
        self.fuse(0, by);
        self.joined = by;
        self.calls.extend(other.calls);
        for (item, at) in other.items {
            let first = self.items.entry(item).or_insert(at);
            *first = at.min(*first);
        }
    }
}

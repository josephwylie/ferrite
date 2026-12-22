//! One Subject's lines, in the pieces its history can part into. The fold
//! decides where, what each piece needs from before it, and which rows a
//! later line lands on (`Pass`). This keeps the answers.

use std::collections::HashMap;
use std::sync::Arc;

use ferrite_core::activity::{Carried, Standing, Subject, Told};
use ferrite_core::progress::ProgressEvent;
use ferrite_core::thread_log::page::{Names, Place, Turn};
use ferrite_core::transcript::Input;
use ferrite_core::{next_steps, visual, SessionEvent};

use super::Run;

/// The lines of one Subject between two places its history can part.
#[derive(Debug, Default)]
pub(super) struct Piece {
    pub start: u64,
    pub standing: Standing,
    /// The lines that made the rows still open at `start`.
    pub before: Vec<Run>,
    pub lines: Vec<Run>,
    pub owed: Vec<Owed>,
}

/// A later line that lands in a piece.
#[derive(Debug, Clone, Copy)]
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

#[derive(Debug, Clone, Copy)]
struct Call {
    /// The line that began it.
    start: Run,
    /// Whether its row is a tool's: not a visual, nor the next steps.
    tool: bool,
}

/// One Subject's history.
#[derive(Debug)]
pub(super) struct Track {
    /// Never empty.
    pub pieces: Vec<Piece>,
    /// How long the last of them is.
    pub bytes: u64,
    /// The names it had, each with where it took it.
    pub names: Vec<(u64, Subject)>,
    calls: HashMap<String, Call>,
    /// Where each item began.
    items: HashMap<String, u64>,
    /// The line that last said how the Subject stands.
    stood: Option<Run>,
    turns: Vec<(u64, Turn)>,
    /// What the log names of it, once it is read (`name`).
    pub named: Arc<Names>,
}

impl Track {
    pub fn new(subject: Subject) -> Self {
        Self {
            pieces: vec![Piece::default()],
            bytes: 0,
            names: vec![(0, subject)],
            calls: HashMap::new(),
            items: HashMap::new(),
            stood: None,
            turns: Vec::new(),
            named: Arc::default(),
        }
    }

    /// The log is read: note where all that it names began.
    pub fn name(&mut self) {
        let mut names = std::mem::take(&mut self.items);
        let calls = std::mem::take(&mut self.calls).into_iter();
        names.extend(calls.map(|(id, call)| {
            let kind = if call.tool { "tool" } else { "call" };
            (Names::item(kind, &id), call.start.at)
        }));
        names.extend(self.turns.iter().filter_map(|(at, turn)| {
            let id = turn.prompt_id.as_ref()?;
            Some((Names::item("prompt", id), *at))
        }));
        self.named = Arc::new(Names::new(names));
    }

    pub fn turns(&self) -> impl Iterator<Item = &Turn> {
        self.turns.iter().map(|(_, turn)| turn)
    }

    /// The name it had before the line at `at`.
    pub fn known_as(&self, at: u64) -> &Subject {
        let later = self.names.partition_point(|(since, _)| *since < at);
        &self.names[later.saturating_sub(1)].1
    }

    /// The piece the line at `at` is in.
    fn piece_of(&self, at: u64) -> usize {
        let after = self.pieces.partition_point(|piece| piece.start <= at);
        after.saturating_sub(1)
    }

    pub fn take(&mut self, line: Run) {
        self.bytes += u64::from(line.len);
        let last = self.pieces.last_mut().expect("never empty");
        last.lines.push(line);
    }

    /// The lines that made the rows `carried` holds.
    pub fn made(&self, carried: &Carried) -> Vec<Run> {
        let last = self.pieces.last().expect("never empty");
        let made = |line: &&Run| {
            let place = Place::at(line.at);
            carried.lines.iter().any(|made| made.contains(&place))
        };
        let lines = last.before.iter().chain(&last.lines);
        lines.filter(made).copied().collect()
    }

    /// Start a piece at `at`, before which the last one ends.
    pub fn cut(&mut self, at: u64, carried: Carried) {
        let before = self.made(&carried);
        self.pieces.push(Piece {
            start: at,
            standing: carried.standing,
            before,
            ..Piece::default()
        });
        self.bytes = 0;
    }

    /// Make one piece of `home` and every one after it.
    pub fn fuse(&mut self, home: usize) {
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
        self.pieces.push(whole);
    }

    /// `line`, which speaks of `call` if of any, lands in piece `home`.
    fn owe(&mut self, home: usize, line: Run, call: Option<Call>) {
        // The call that replaces a visual there means nothing without its
        // start.
        let start = call.map(|call| call.start);
        let call = start.map(|start| start.at);
        let start = start.filter(|start| self.piece_of(start.at) > home);
        let lines = start.into_iter().chain([line]);
        let owed = lines.map(|line| Owed { line, call });
        self.pieces[home].owed.extend(owed);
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

    /// The first piece `told` reaches back into, to change what stands there.
    /// `holds`: whether the fold still has what a call left.
    pub fn reaches(&self, told: &Told, holds: impl Fn(&str) -> bool) -> Option<usize> {
        let changed = told.changes.iter().filter_map(|item| self.items.get(item));
        let input = told.input.as_ref();
        let first = match input {
            Some(Input::Rewind { prompt, .. }) => Some(self.prompted_at(prompt)),
            // These find no row to change either way.
            Some(Input::Event(
                SessionEvent::ToolOutputDelta { .. } | SessionEvent::ToolDenied { .. },
            )) => None,
            _ => {
                let call = input.and_then(|input| self.call_of(input));
                let gone = call.filter(|(id, _)| !holds(id));
                gone.map(|(_, call)| call.start.at)
            }
        };
        let first = changed.copied().chain(first).min()?;
        // What a piece begins with parts it from the one before. That may go.
        Some(self.piece_of(first.saturating_sub(1)))
    }

    /// Where prompt `id` is. One not here came before everything that is.
    fn prompted_at(&self, id: &str) -> u64 {
        let named = |(_, turn): &&(u64, Turn)| turn.prompt_id.as_deref() == Some(id);
        self.turns.iter().find(named).map_or(0, |(at, _)| *at)
    }

    /// Forget what a rewind to before `at` drops.
    fn rewind(&mut self, at: u64) {
        self.turns.retain(|(turn, _)| *turn < at);
        self.items.retain(|_, item| *item < at);
        self.calls.retain(|_, call| call.start.at < at);
        for piece in &mut self.pieces {
            piece
                .owed
                .retain(|owed| owed.call.is_none_or(|call| call < at));
        }
    }

    /// The fold took `line`, which says `told` and changed the rows that began
    /// at `landed`.
    pub fn hear(&mut self, line: Run, told: Told, landed: Vec<Place>) {
        self.take(line);
        if let Some(Input::Rewind { prompt, .. }) = &told.input {
            self.rewind(self.prompted_at(prompt));
            return;
        }
        let call = told.input.as_ref().and_then(|input| self.call_of(input));
        let call = call.map(|(_, call)| call);
        // Whether it ends a turn depends on how the Subject stood.
        let stood = self.stood.filter(|_| told.stands);
        for row in landed {
            let home = self.piece_of(row.offset());
            if let Some(stood) = stood {
                self.owe(home, stood, None);
            }
            self.owe(home, line, call);
        }
        if told.stands {
            self.stood = Some(line);
        }
        self.note(line, told);
    }

    /// Note what `line` names, for a later line to name again.
    fn note(&mut self, line: Run, told: Told) {
        for item in told.adds {
            self.items.entry(item).or_insert(line.at);
        }
        let turn = |wake| {
            let prompt_id = None;
            (line.at, Turn { prompt_id, wake })
        };
        match told.input {
            Some(Input::Prompt(_)) => self.turns.push(turn(false)),
            Some(Input::Wake(_)) => self.turns.push(turn(true)),
            Some(Input::PromptObservation { prompt_id, .. }) => {
                if let Some((_, turn)) = self.turns.last_mut() {
                    turn.prompt_id = prompt_id;
                }
            }
            Some(Input::Event(SessionEvent::ToolStarted { id, name, .. })) => {
                let tool = !visual::is_tool(&name) && !next_steps::is_tool(&name);
                self.calls.entry(id).or_insert(Call { start: line, tool });
            }
            _ => {}
        }
    }

    /// The other Subject was this one all along. Its history is read as one
    /// from the start.
    pub fn join(&mut self, other: Self) {
        self.pieces.extend(other.pieces);
        self.pieces[0].start = 0;
        self.fuse(0);
        self.calls.extend(other.calls);
        for (item, at) in other.items {
            let first = self.items.entry(item).or_insert(at);
            *first = at.min(*first);
        }
        self.turns.extend(other.turns);
        self.turns.sort_by_key(|(at, _)| *at);
    }
}

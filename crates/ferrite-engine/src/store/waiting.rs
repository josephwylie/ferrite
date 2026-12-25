//! What was handed over for a log and is not in it yet: its next lines, as
//! it will hold them. Where each stands is known as it is handed over
//! (`Place`), so none of them moves after. A change the disk refuses leaves
//! a line of its length that says nothing.

use std::collections::VecDeque;
use std::io;
use std::sync::mpsc;

use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::Record;

use super::receipt::{Receipt, Settles};

/// How much is written at once.
const BATCH: usize = 1024 * 1024;

pub(super) enum Entry {
    /// Shown already: written as soon as the disk takes it, however often
    /// that is tried.
    Record(Line),
    /// Written whole or refused, once every one of `after` is on disk.
    Commit {
        line: Line,
        after: Vec<Receipt>,
        told: Settles,
        settled: Settled,
    },
    /// Settled once everything before it is synced through the drive's
    /// cache, with a mark after it.
    Finish(Settles),
    /// Told where the log ends once everything before it is written.
    Boundary(mpsc::Sender<io::Result<u64>>),
    /// The owner is done with the log, its Thread parked or not.
    Release { parked: bool },
}

/// When whoever waits for a commit hears that it is in the log.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Settled {
    /// Once it is written, which a crash of Ferrite cannot undo.
    Written,
    /// Once a sync covers it, which a power cut cannot undo either. A sync
    /// that fails refuses nothing: the line may be on the drive, so it is
    /// tried until one covers it, however long that is. Whoever waits says
    /// how long it does (`Queue::settle`).
    Synced,
}

/// A record, and the line the log has of it.
pub(super) struct Line {
    pub(super) record: Record,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Waiting {
    entries: VecDeque<Entry>,
    /// Where the first line here will stand (`Place`), which is where the log
    /// ends. `None` until its file is opened.
    at: Option<u64>,
    /// How long the lines here are.
    len: usize,
    /// How many lines here came to say something else (`refuse_commits`).
    refused: u64,
}

/// What a log's writer still holds of it, for whoever reads the log.
pub(super) struct Unwritten {
    pub(super) bytes: Vec<u8>,
    /// Where they stand. The file is theirs from there on.
    pub(super) at: u64,
    /// Moves when a line that could be read here was taken back.
    pub(super) refused: u64,
    /// The file is still to be made, with a header before these.
    pub(super) unmade: bool,
}

/// What comes next for whoever writes.
pub(super) enum Next {
    /// The first `count` lines, which no one waits for.
    Lines {
        bytes: Vec<u8>,
        count: usize,
        quiet: bool,
    },
    /// A change, still first here until it is `committed` or refused.
    Commit {
        bytes: Vec<u8>,
        after: Vec<Receipt>,
        quiet: bool,
    },
    /// What is no line.
    Other(Entry),
}

impl Line {
    pub(super) fn of(record: Record) -> Self {
        let mut bytes = serde_json::to_vec(&record).expect("a record is JSON");
        bytes.push(b'\n');
        Self { record, bytes }
    }

    /// One the disk may refuse: long enough that what then stands there can
    /// be said.
    pub(super) fn refusable(record: Record) -> Self {
        let mut line = Self::of(record);
        let least = Self::of(nothing()).len();
        line.pad(least);
        line
    }

    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    fn pad(&mut self, len: usize) {
        self.bytes.pop();
        self.bytes.resize(self.bytes.len().max(len - 1), b' ');
        self.bytes.push(b'\n');
    }

    /// Say nothing, at the same length.
    fn void(&mut self) {
        let len = self.len();
        *self = Self::of(nothing());
        self.pad(len);
    }

    /// Whether it is of Ferrite's own, and no use of the Thread.
    fn quiet(&self) -> bool {
        self.record.is_bookkeeping() || self.record.says_nothing()
    }
}

/// A record every Ferrite reads and none draws: the summary of no call.
fn nothing() -> Record {
    Record::ToolSummary {
        ids: Vec::new(),
        summary: String::new(),
    }
}

impl Entry {
    fn line(&self) -> Option<&Line> {
        match self {
            Entry::Record(line) | Entry::Commit { line, .. } => Some(line),
            Entry::Finish(_) | Entry::Boundary(_) | Entry::Release { .. } => None,
        }
    }

    pub(super) fn refuse(self, why: &str) {
        match self {
            Entry::Commit { told, .. } | Entry::Finish(told) => told.settle(Err(why.into())),
            Entry::Boundary(through) => {
                let _ = through.send(Err(io::Error::other(why.to_string())));
            }
            Entry::Record(_) | Entry::Release { .. } => {}
        }
    }
}

impl Waiting {
    /// The log ends at `at` before what waits.
    pub(super) fn opens_at(&mut self, at: u64) {
        self.at = Some(at);
    }

    /// Where the next line will stand.
    pub(super) fn end(&self) -> Option<Place> {
        Some(Place::at(self.at? + self.len as u64))
    }

    /// Where what is on the disk ends.
    pub(super) fn written(&self) -> Option<Place> {
        self.at.map(Place::at)
    }

    /// Take `entry` as the last.
    pub(super) fn push(&mut self, entry: Entry) {
        self.len += entry.line().map_or(0, Line::len);
        self.entries.push_back(entry);
    }

    /// Take `mark`, if it moves no line that was told where it stands.
    pub(super) fn mark(&mut self, mark: Line) -> bool {
        let clear = self.no_lines();
        if clear {
            self.len += mark.len();
            self.entries.push_front(Entry::Record(mark));
        }
        clear
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn no_lines(&self) -> bool {
        self.len == 0
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn commits(&self) -> usize {
        let commits = self.entries.iter();
        commits.filter(|entry| matches!(entry, Entry::Commit { .. })).count()
    }

    pub(super) fn releases(&self, which: impl Fn(bool) -> bool) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, Entry::Release { parked } if which(*parked)))
    }

    /// What is to be written or done next. The lines stay here until they
    /// are `landed`, so a batch asked for again begins with the same bytes.
    pub(super) fn next(&mut self) -> Option<Next> {
        let quiet = match self.entries.front_mut()? {
            Entry::Record(line) => line.quiet(),
            Entry::Commit { line, after, .. } => {
                return Some(Next::Commit {
                    bytes: line.bytes.clone(),
                    after: std::mem::take(after),
                    quiet: line.quiet(),
                })
            }
            _ => return self.entries.pop_front().map(Next::Other),
        };
        let (mut bytes, mut count) = (Vec::new(), 0);
        for entry in &self.entries {
            let Entry::Record(line) = entry else { break };
            if line.quiet() != quiet {
                break;
            }
            bytes.extend_from_slice(&line.bytes);
            count += 1;
            if bytes.len() >= BATCH {
                break;
            }
        }
        Some(Next::Lines { bytes, count, quiet })
    }

    /// The first `count` lines are in the log.
    pub(super) fn landed(&mut self, count: usize) -> Vec<Line> {
        let lines: Vec<Line> = self.entries.drain(..count).filter_map(|entry| match entry {
            Entry::Record(line) => Some(line),
            _ => None,
        }).collect();
        self.passed(&lines);
        lines
    }

    /// The change that is first here is in the log.
    pub(super) fn committed(&mut self) -> Option<(Line, Settles, Settled)> {
        let Some(Entry::Commit { line, told, settled, .. }) = self
            .entries
            .pop_front_if(|entry| matches!(entry, Entry::Commit { .. }))
        else {
            return None;
        };
        self.passed(std::slice::from_ref(&line));
        Some((line, told, settled))
    }

    fn passed(&mut self, lines: &[Line]) {
        let len: usize = lines.iter().map(Line::len).sum();
        self.len -= len;
        if let Some(at) = &mut self.at {
            *at += len as u64;
        }
    }

    /// The change that is first here will not be in the log.
    pub(super) fn refuse_first(&mut self) -> Option<Settles> {
        let first = self.entries.front_mut()?;
        void(first, &mut self.refused)
    }

    /// The disk takes nothing for now: no change may land later than whoever
    /// asked for it was told it did not. Who is to be told so.
    pub(super) fn refuse_commits(&mut self) -> Vec<Entry> {
        let mut refused = Vec::new();
        for mut entry in std::mem::take(&mut self.entries) {
            if matches!(entry, Entry::Boundary(_)) {
                refused.push(entry);
                continue;
            }
            refused.extend(void(&mut entry, &mut self.refused).map(Entry::Finish));
            self.entries.push_back(entry);
        }
        refused
    }

    /// Nothing more of it is ever written.
    pub(super) fn close(&mut self) -> VecDeque<Entry> {
        if let Some(end) = self.end() {
            self.opens_at(end.offset());
        }
        self.len = 0;
        std::mem::take(&mut self.entries)
    }

    /// `line` is never written, and none stands where it would have.
    pub(super) fn lose(&mut self, line: &Line) {
        if let Some(at) = &mut self.at {
            *at += line.len() as u64;
        }
    }

    pub(super) fn unwritten(&self) -> Unwritten {
        Unwritten {
            bytes: self.bytes(),
            at: self.at.unwrap_or(u64::MAX),
            refused: self.refused,
            unmade: false,
        }
    }

    /// Its lines but for the first `written` bytes, unless they say nothing.
    pub(super) fn lost(&self, written: usize) -> Vec<u8> {
        let mut lines = self.entries.iter().filter_map(Entry::line);
        if lines.all(|line| line.record.says_nothing()) {
            return Vec::new();
        }
        self.bytes().split_off(written)
    }

    fn bytes(&self) -> Vec<u8> {
        let lines = self.entries.iter().filter_map(Entry::line);
        lines.flat_map(|line| &line.bytes).copied().collect()
    }
}

/// `entry`, if it is a change, as a line that says nothing in its place.
fn void(entry: &mut Entry, refused: &mut u64) -> Option<Settles> {
    match std::mem::replace(entry, Entry::Release { parked: false }) {
        Entry::Commit { mut line, told, .. } => {
            line.void();
            *entry = Entry::Record(line);
            *refused += 1;
            Some(told)
        }
        kept => {
            *entry = kept;
            None
        }
    }
}

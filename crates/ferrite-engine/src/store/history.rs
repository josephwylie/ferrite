//! A Thread's log read by what is on screen: one forward pass indexes where
//! each Subject's lines lie, then any page of one Subject reads only its own
//! lines and those it needs from elsewhere. This module alone knows the
//! log's layout. A caller opens the Thread (`opening`), and from then on asks
//! what a `Reader` lacks each time the log grew (`catch_up`, `answer`).
//!
//! What a page draws is what a replay of the whole log draws there, however
//! the log is cut.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;

use ferrite_core::activity::Subject;
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::{
    Answer, Held, Line, Older, Opening, Outline, Page, Place, Span,
};
use ferrite_core::thread_log::{Header, LogRecord, SCHEMA_VERSION};
use ferrite_core::ThreadId;
use serde::de::DeserializeOwned;

use index::Index;
use track::Track;

#[cfg(any(test, feature = "test-support"))]
pub mod check;
mod index;
mod track;

/// How much of a Subject's log one page aims to hold.
const PAGE_BYTES: u64 = 512 * 1024;
/// How long a piece of a page grows before the next begins.
const PIECE_BYTES: u64 = 32 * 1024;

/// How finely a log is cut.
#[derive(Debug, Clone, Copy)]
struct Cuts {
    page: u64,
    piece: u64,
}

const CUTS: Cuts = Cuts {
    page: PAGE_BYTES,
    piece: PIECE_BYTES,
};

/// One line of a log, or several with nothing between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Run {
    at: u64,
    len: u32,
}

impl Run {
    fn end(self) -> u64 {
        self.at + u64::from(self.len)
    }
}

/// One log, indexed as far as it was read, ready to read a page of. Reading
/// moves its place in the file, so one reads at a time.
pub struct History {
    index: Index,
    page_bytes: u64,
    /// Where the lines read so far end.
    end: u64,
}

impl super::Store {
    /// Index `id`'s log, holding of it only what later lines still touch.
    pub fn history(&self, id: ThreadId) -> Result<History, LoadError> {
        History::read(id, File::open(self.log_path(id))?, CUTS)
    }
}

impl History {
    fn read(id: ThreadId, file: File, cuts: Cuts) -> Result<Self, LoadError> {
        let mut line = Vec::new();
        BufReader::new(&file).read_until(b'\n', &mut line)?;
        let header: Header = serde_json::from_slice(&line).map_err(|_| LoadError::Corrupt {
            detail: format!("thread {id} has no readable header"),
        })?;
        if header.schema > SCHEMA_VERSION {
            return Err(LoadError::FutureSchema {
                found: header.schema,
                supported: SCHEMA_VERSION,
            });
        }
        let mut history = Self {
            index: Index::new(file, cuts.piece),
            page_bytes: cuts.page,
            end: line.len() as u64,
        };
        history.catch_up()?;
        Ok(history)
    }

    /// Read what was written since. The first line that does not parse is
    /// where the log ends.
    pub fn catch_up(&mut self) -> io::Result<()> {
        let mut file = self.index.file.try_clone()?;
        let more = file.metadata()?.len().saturating_sub(self.end);
        file.seek(SeekFrom::Start(self.end))?;
        let mut lines = BufReader::with_capacity(more.clamp(1, 256 * 1024) as usize, file);
        let mut bytes = Vec::new();
        while let Some((line, record)) = next(&mut lines, &mut bytes, self.end)? {
            self.index.take(line, record)?;
            self.end = line.end();
        }
        Ok(())
    }

    /// What opens the Thread.
    pub fn opening(&mut self) -> io::Result<Opening> {
        let main = &self.index.tracks.main;
        let rest = |subject| self.index.rest(&subject, self.end);
        let outline = Outline {
            roster: self.index.pass.roster(rest)?,
            turns: main.turns().cloned().collect(),
        };
        let newest = self.page(&Subject::Main, main, self.newest_of(main))?;
        Ok(Opening::new(outline, newest))
    }

    /// What `held` lacks of the log as read so far, or `None` when nothing.
    pub fn answer(&mut self, held: &Held) -> io::Result<Option<Answer>> {
        let subject = self.resolve(&held.subject);
        let met = Track::new(subject.clone());
        let track = match self.index.tracks.of(&subject) {
            Some(track) => track,
            None if self.index.pass.knows(&subject) => &met,
            None => return Ok(None),
        };
        let page = |pieces| self.page(&subject, track, pieces);

        let last = self.newest_of(track);
        let stands = held.newest.filter(|newest| {
            let start = starts(track, newest.start);
            let whole = track.joined <= newest.read.offset();
            whole && start.is_some_and(|start| !held.long || start >= last.start)
        });
        let newest = match stands {
            Some(_) => None,
            None => Some(page(last.clone())?),
        };
        let first = stands.map_or(track.pieces[last.start].start, |held| held.start.offset());

        // Cover again all that was, with what still stands and pages for the
        // rest, and one page more when asked.
        let covered = held.older.last().map_or(first, |span| {
            track.pieces[track.piece_of(span.start.offset())].start
        });
        let mut standing: BTreeMap<u64, Span> = held
            .older
            .iter()
            .filter_map(|span| Some((span.end?.offset(), *span)))
            .filter(|(_, span)| self.is_current(track, span))
            .collect();
        let mut older = Vec::new();
        let (mut end, mut more) = (first, held.more);
        while end > covered || end > 0 && std::mem::take(&mut more) {
            let read = match standing.remove(&end) {
                Some(span) => Older::Held(span),
                None => {
                    let before = starts(track, Place::at(end)).expect("a page starts there");
                    let mut start = self.start_of(track, before);
                    // Not again what still stands.
                    let next = standing.range(..end).next_back();
                    if let Some(next) = next.and_then(|(at, _)| starts(track, Place::at(*at))) {
                        start = start.max(next);
                    }
                    Older::Read(page(start..before)?)
                }
            };
            end = read.span().start.offset();
            older.push(read);
        }
        let same = older.len() == held.older.len()
            && older.iter().all(|older| matches!(older, Older::Held(_)));
        let answer = Answer {
            subject: subject.clone(),
            read: self.index.last,
            newest,
            older,
        };
        Ok((!same || stands.is_none() || held.more).then_some(answer))
    }

    /// The pieces of the newest page of `track`.
    fn newest_of(&self, track: &Track) -> Range<usize> {
        self.start_of(track, track.pieces.len())..track.pieces.len()
    }

    /// The first piece of the page that ends before the piece at `end`.
    fn start_of(&self, track: &Track, end: usize) -> usize {
        let mut start = end - 1;
        let mut bytes = track.pieces[start].bytes();
        while start > 0 {
            bytes += track.pieces[start - 1].bytes();
            if bytes > self.page_bytes {
                break;
            }
            start -= 1;
        }
        start
    }

    fn page(&self, subject: &Subject, track: &Track, pieces: Range<usize>) -> io::Result<Page> {
        let page = self.index.page(subject, track, pieces)?;
        Ok(page.compact())
    }

    fn resolve(&self, subject: &Subject) -> Subject {
        match subject {
            Subject::Main => Subject::Main,
            Subject::Subagent(key) => Subject::Subagent(self.index.pass.resolve(key)),
        }
    }

    /// Whether no line since `span` was read changed its rows.
    fn is_current(&self, track: &Track, span: &Span) -> bool {
        let end = span.end.and_then(|end| starts(track, end));
        let (Some(start), Some(end)) = (starts(track, span.start), end) else {
            return false;
        };
        let mut held = track.pieces[start..end].iter();
        held.all(|piece| piece.changed <= span.read.offset())
    }
}

/// The piece that starts at `place`.
fn starts(track: &Track, place: Place) -> Option<usize> {
    let pieces = &track.pieces;
    pieces
        .binary_search_by_key(&place.offset(), |piece| piece.start)
        .ok()
}

/// The line at `at`, read into `bytes`.
fn next<T: DeserializeOwned>(
    lines: &mut impl BufRead,
    bytes: &mut Vec<u8>,
    at: u64,
) -> io::Result<Option<(Run, T)>> {
    bytes.clear();
    let len = lines.read_until(b'\n', bytes)?;
    let len = u32::try_from(len).map_err(io::Error::other)?;
    let record = serde_json::from_slice(bytes).ok();
    Ok(record.map(|record| (Run { at, len }, record)))
}

/// Read `lines`, which stand in order, those with nothing between at once.
fn read(mut file: &File, lines: &[Run]) -> io::Result<Vec<Line>> {
    let mut read = Vec::with_capacity(lines.len());
    let mut bytes = Vec::new();
    for run in lines.chunk_by(|line, next| line.end() == next.at) {
        let (first, last) = (run[0], run[run.len() - 1]);
        bytes.resize((last.end() - first.at) as usize, 0);
        file.seek(SeekFrom::Start(first.at))?;
        file.read_exact(&mut bytes)?;
        for line in run {
            let at = (line.at - first.at) as usize;
            let record: LogRecord = serde_json::from_slice(&bytes[at..at + line.len as usize])?;
            read.push(Line {
                place: Place::at(line.at),
                record,
            });
        }
    }
    Ok(read)
}

#[cfg(test)]
mod lived;
#[cfg(test)]
mod made_up;
#[cfg(test)]
mod stories;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod world;

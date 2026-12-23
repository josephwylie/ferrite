//! A Thread's log read by what is on screen: one forward pass indexes where
//! each Subject's lines lie, then any page of one Subject reads only its own
//! lines and those it needs from elsewhere. This module alone knows the
//! log's layout; a caller sees an `Opening`, then the older `Page`s an
//! `Activity` asks for.
//!
//! What a page draws is what a replay of the whole log draws there, however
//! the log is cut. The newest page of a Subject is what an Activity lives on
//! from (`Activity::open`, `show`); an older one is only rows (`Page::rows`).

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;

use ferrite_core::activity::{AgentKey, Rows, Subject};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::{Line, Opening, Outline, Page, PageAt, Place};
use ferrite_core::thread_log::{Header, LogRecord, SCHEMA_VERSION};
use ferrite_core::ThreadId;
use serde::de::DeserializeOwned;

use index::Index;
use track::Track;

#[cfg(any(test, feature = "test-support"))]
pub mod check;
mod index;
#[cfg(any(test, feature = "test-support"))]
pub mod reader;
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

/// One log, indexed as far as it was read, ready to read a page of.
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
    pub fn opening(&self) -> io::Result<Opening> {
        let outline = Outline {
            end: Place::at(self.end),
            roster: self.index.pass.roster(),
            turns: self.index.tracks.main.turns().cloned().collect(),
        };
        let newest = self.page(&Subject::Main, PageAt::Newest)?;
        Ok(Opening::new(outline, newest.expect("Main has a page")))
    }

    /// The page of `subject` at `at`, about as long as pages aim to be.
    /// `None` when the log has no such place, or lost it since.
    pub fn page(&self, subject: &Subject, at: PageAt) -> io::Result<Option<Page>> {
        self.pieces_of(subject, |track| {
            let end = match at {
                PageAt::Newest => track.pieces.len(),
                PageAt::Before(place) => starts(track, place)?,
            };
            Some(self.start_of(track, end)?..end)
        })
    }

    /// The first piece of the page that ends before the piece at `end`.
    fn start_of(&self, track: &Track, end: usize) -> Option<usize> {
        let mut start = end.checked_sub(1)?;
        let mut bytes = track.pieces[start].bytes();
        while start > 0 {
            bytes += track.pieces[start - 1].bytes();
            if bytes > self.page_bytes {
                break;
            }
            start -= 1;
        }
        Some(start)
    }

    /// Where the newest page of `subject` starts now.
    pub fn newest_start(&self, subject: &Subject) -> Place {
        let track = self.index.tracks.of(&self.resolve(subject));
        let start = track.and_then(|track| {
            let start = self.start_of(track, track.pieces.len())?;
            Some(track.pieces[start].start)
        });
        Place::at(start.unwrap_or_default())
    }

    /// The page from `start` to `end`, or to where the log ends.
    pub fn span(
        &self,
        subject: &Subject,
        start: Place,
        end: Option<Place>,
    ) -> io::Result<Option<Page>> {
        self.pieces_of(subject, |track| {
            let start = starts(track, start)?;
            let end = end.map_or(Some(track.pieces.len()), |end| starts(track, end))?;
            (start < end).then_some(start..end)
        })
    }

    fn pieces_of(
        &self,
        subject: &Subject,
        pieces: impl FnOnce(&Track) -> Option<Range<usize>>,
    ) -> io::Result<Option<Page>> {
        let subject = self.resolve(subject);
        let empty;
        let track = match self.index.tracks.of(&subject) {
            Some(track) => track,
            None if self.index.pass.knows(&subject) => {
                empty = Track::new(subject.clone());
                &empty
            }
            None => return Ok(None),
        };
        let Some(pieces) = pieces(track) else {
            return Ok(None);
        };
        let (index, told) = (&self.index, subject.clone());
        let resolve = |key: &AgentKey| index.pass.resolve(key);
        let told = || index.pass.told_ids(&told);
        let page =
            index
                .tracks
                .page(&index.file, subject, track, pieces, resolve, self.end, told)?;
        Ok(Some(page.compact()))
    }

    fn resolve(&self, subject: &Subject) -> Subject {
        match subject {
            Subject::Main => Subject::Main,
            Subject::Subagent(key) => Subject::Subagent(self.index.pass.resolve(key)),
        }
    }

    /// Whether a page can still start at `place`, and whose rows from there
    /// on are the rows an Activity that read it at `read` lives on from.
    pub fn goes_on_from(&self, subject: &Subject, place: Place, read: Place) -> bool {
        let track = self.index.tracks.of(&self.resolve(subject));
        track.is_none_or(|track| {
            starts(track, place).is_some() && (track.joined == 0 || track.joined < read.offset())
        })
    }

    /// The last place at or before `place` a page can start.
    pub fn start_before(&self, subject: &Subject, place: Place) -> Place {
        let track = self.index.tracks.of(&self.resolve(subject));
        Place::at(track.map_or(0, |track| {
            track.pieces[track.piece_of(place.offset())].start
        }))
    }

    /// Whether no line since `rows` were read changed them.
    pub fn is_current(&self, rows: &Rows) -> bool {
        let Some(track) = self.index.tracks.of(&self.resolve(&rows.subject)) else {
            return false;
        };
        let end = rows.end.map(|end| starts(track, end));
        let (Some(start), Some(Some(end))) = (starts(track, rows.start), end) else {
            return false;
        };
        let mut held = track.pieces[start..end].iter();
        held.all(|piece| piece.changed < rows.read.offset())
    }

    /// Where the lines read so far end.
    pub fn end(&self) -> Place {
        Place::at(self.end)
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
mod tests;

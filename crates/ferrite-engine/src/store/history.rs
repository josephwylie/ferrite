//! A Thread's log read by what is on screen: one forward pass indexes where
//! each Subject's lines lie, then any page of one Subject reads only its own
//! lines and those it needs from elsewhere. This module alone knows the
//! log's layout; a caller sees an `Opening`, then the older `Page`s an
//! `Activity` asks for.
//!
//! What a page draws is what a replay of the whole log draws there, however
//! the log is cut: `ferrite_core::Activity::open` and `prepend` fold them.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use ferrite_core::activity::{AgentKey, Subject};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::{Line, Opening, Outline, Page, PageAt, Place};
use ferrite_core::thread_log::{Header, LogRecord, SCHEMA_VERSION};
use ferrite_core::ThreadId;
use serde::de::DeserializeOwned;

use index::{Index, Tracks};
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

/// One log as it stood when opened, ready to read a page of.
pub struct History {
    file: File,
    page_bytes: u64,
    tracks: Tracks,
    outline: Outline,
}

impl super::Store {
    /// Index `id`'s log, holding of it only what later lines still touch.
    pub fn history(&self, id: ThreadId) -> Result<History, LoadError> {
        History::read(id, File::open(self.log_path(id))?, CUTS)
    }
}

impl History {
    fn read(id: ThreadId, file: File, cuts: Cuts) -> Result<Self, LoadError> {
        let mut lines = BufReader::with_capacity(256 * 1024, &file);
        let mut line = Vec::new();
        lines.read_until(b'\n', &mut line)?;
        let header: Header = serde_json::from_slice(&line).map_err(|_| LoadError::Corrupt {
            detail: format!("thread {id} has no readable header"),
        })?;
        if header.schema > SCHEMA_VERSION {
            return Err(LoadError::FutureSchema {
                found: header.schema,
                supported: SCHEMA_VERSION,
            });
        }
        let mut index = Index::new(&file, cuts.piece);
        let mut at = line.len() as u64;
        // The first line that does not parse is where the log ends.
        while let Some((line, record)) = next(&mut lines, &mut line, at)? {
            index.take(line, record)?;
            at = line.end();
        }
        let (tracks, roster) = index.finish();
        let outline = Outline {
            end: Place::at(at),
            roster,
            turns: tracks.main.turns().cloned().collect(),
        };
        Ok(Self {
            file,
            page_bytes: cuts.page,
            tracks,
            outline,
        })
    }

    /// What opens the Thread.
    pub fn opening(&self) -> io::Result<Opening> {
        let main = &self.tracks.main;
        let newest = self.page_to(Subject::Main, main, main.pieces.len())?;
        Ok(Opening::new(self.outline.clone(), newest))
    }

    /// The page of `subject` at `at`. `None` when there is none: the log
    /// names no such Subject, or has grown since `at` was asked for and what
    /// came joined the history on both sides of it, or dropped it. Then what
    /// is loaded is out of date too, and the caller starts over from the
    /// newest.
    pub fn page(&self, subject: &Subject, at: PageAt) -> io::Result<Option<Page>> {
        let subject = match subject {
            Subject::Main => Subject::Main,
            Subject::Subagent(key) => Subject::Subagent(self.resolve(key)),
        };
        let Some(track) = self.tracks.of(&subject) else {
            return Ok(None);
        };
        let end = match at {
            PageAt::Newest => Ok(track.pieces.len()),
            PageAt::Before(place) => track
                .pieces
                .binary_search_by_key(&place.offset(), |piece| piece.start),
        };
        match end {
            Ok(end) if end > 0 => self.page_to(subject, track, end).map(Some),
            _ => Ok(None),
        }
    }

    /// The page that ends with the piece before `end`.
    fn page_to(&self, subject: Subject, track: &Track, end: usize) -> io::Result<Page> {
        let mut start = end - 1;
        let mut bytes = track.pieces[start].bytes();
        while start > 0 {
            bytes += track.pieces[start - 1].bytes();
            if bytes > self.page_bytes {
                break;
            }
            start -= 1;
        }
        let resolve = |key: &AgentKey| self.resolve(key);
        let page = self
            .tracks
            .page(&self.file, subject, track, start..end, resolve)?;
        Ok(page.compact())
    }

    fn resolve(&self, key: &AgentKey) -> AgentKey {
        self.outline.roster.resolve(key)
    }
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

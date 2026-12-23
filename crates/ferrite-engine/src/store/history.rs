//! A Thread's log read by what is on screen: one forward pass indexes where
//! each Subject's lines lie, then any page of one Subject reads only its own
//! lines and those it needs from elsewhere. This module alone knows the
//! log's layout. A caller opens the Thread (`opening`), and from then on
//! brings a `Reader`'s questions here (`answer`).
//!
//! What a page draws is what a replay of the whole log draws there, however
//! the log is cut.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Weak};

use ferrite_core::activity::{Activity, Live, Subject};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::{
    Answer, Held, Lacked, Older, Opening, Page, Place, Question, Rows, Span,
};
use ferrite_core::thread_log::{Header, SCHEMA_VERSION};

use index::Index;
use log::{next, Log};
use track::Track;

use super::waiting::Unwritten;
use super::{log::Log as Writer, ThreadWriter};

#[cfg(any(test, feature = "test-support"))]
pub mod check;
mod index;
mod log;
mod reopening;
mod track;

pub use reopening::Reopening;

/// How much of a Subject's log one page aims to hold.
const PAGE_BYTES: u64 = 512 * 1024;
/// How long a piece of a page grows before the next begins.
const PIECE_BYTES: u64 = 32 * 1024;

/// How much of a log is parsed before the index takes it.
const BATCH: u64 = 1024 * 1024;
/// After every line there is.
const END: Place = Place::LAST;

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

/// One log, indexed as far as it was read, ready to read a page of. It may
/// be read on any thread, one at a time.
///
/// Each reading names the place it goes to (`ThreadWriter::end`), and has
/// every line before that, written yet or not. Nobody waits for a disk that
/// a line has still to reach, nor is one asked to write.
pub struct LogPages {
    index: Index,
    page_bytes: u64,
    /// Where the first line after the header stands, and the first not read.
    start: u64,
    end: u64,
    /// What writes the log. Nothing does once its Thread is parked, and all
    /// of it is on the disk then.
    writer: Weak<Writer>,
    /// How many lines its writer took back when it was last read
    /// (`Unwritten::refused`).
    refused: u64,
}

impl ThreadWriter {
    /// Index the log this writes, holding of it only what later lines still
    /// touch.
    pub fn log_pages(&self) -> Result<LogPages, LoadError> {
        self.log_pages_cut(CUTS)
    }

    fn log_pages_cut(&self, cuts: Cuts) -> Result<LogPages, LoadError> {
        LogPages::read(self.log.path(), Arc::downgrade(&self.log), cuts)
    }

    /// What `activity`, its Thread's, is beside the log as that ends now: for
    /// `LogPages::opening`.
    pub fn live(&self, activity: &Activity) -> Live {
        Live::of(activity, self.end())
    }
}

impl LogPages {
    fn read(path: &Path, writer: Weak<Writer>, cuts: Cuts) -> Result<Self, LoadError> {
        let file = File::open(path)?;
        let mut line = Vec::new();
        BufReader::new(&file).read_until(b'\n', &mut line)?;
        let header: Header = serde_json::from_slice(&line).map_err(|_| LoadError::Corrupt {
            detail: format!("{} has no readable header", path.display()),
        })?;
        if header.schema > SCHEMA_VERSION {
            return Err(LoadError::FutureSchema {
                found: header.schema,
                supported: SCHEMA_VERSION,
            });
        }
        let start = line.len() as u64;
        let mut history = Self {
            index: Index::new(Log::new(file), cuts.piece),
            page_bytes: cuts.page,
            start,
            end: start,
            writer,
            refused: 0,
        };
        history.read_on(END)?;
        Ok(history)
    }

    /// Read the lines before `end`, which its writer took by now. The first
    /// that does not parse is where the log ends.
    fn read_on(&mut self, end: Place) -> io::Result<()> {
        let read = self.read_lines(end);
        if read.is_err() {
            // The index may have half of what a line did.
            self.forget();
        }
        read
    }

    fn forget(&mut self) {
        self.index.clear();
        self.end = self.start;
    }

    fn read_lines(&mut self, end: Place) -> io::Result<()> {
        let unwritten = self.writer.upgrade().map(|writer| writer.unwritten());
        let Unwritten { bytes, at, refused } = unwritten.unwrap_or(Unwritten {
            bytes: Vec::new(),
            at: u64::MAX,
            refused: self.refused,
        });
        self.index.log.hold(bytes, at);
        if refused != self.refused {
            // A line it may have read says something else now.
            self.refused = refused;
            self.forget();
        }
        let mut bytes = Vec::new();
        let mut taken = Vec::new();
        loop {
            // Read some, then take them: one that reaches back reads too.
            let mut lines = self.index.log.lines_from(self.end)?;
            let mut at = self.end;
            while at < end.offset() && at - self.end < BATCH {
                let Some((line, record)) = next(&mut lines, &mut bytes, at)? else {
                    break;
                };
                at = line.end();
                taken.push((line, record));
            }
            drop(lines);
            if taken.is_empty() {
                return Ok(());
            }
            for (line, record) in taken.drain(..) {
                self.index.take(line, record)?;
                self.end = line.end();
            }
        }
    }

    /// What opens the Thread (`Reader::open`): as it was at `live`, or, where
    /// nothing says more, as its log leaves it.
    ///
    /// The lines `live` was made after have to be asked for in the order the
    /// Thread took them: one from before a line read already is refused, and
    /// its caller asks with one of now.
    pub fn opening(&mut self, live: Option<Live>) -> io::Result<Opening> {
        let end = live.as_ref().map_or(END, Live::end);
        self.read_on(end)?;
        if live.is_some() && self.end != end.offset() {
            return Err(io::Error::other("the log was read to another line"));
        }
        let main = &self.index.tracks.main;
        let rest = |subject| self.index.rest(&subject, self.end);
        let roster = self.index.pass.roster(rest)?;
        let newest = self.page(&Subject::Main, main, self.newest_of(main))?;
        Ok(Opening::new(roster, newest, live))
    }

    /// What `question` lacks of the log before `end`, or before a later line
    /// if one was read already. Its `Reader` takes the answer whenever it
    /// comes.
    pub fn answer(&mut self, question: &Question, end: Place) -> io::Result<Answer> {
        self.read_on(end)?;
        let lacked = question.held.iter().map(|held| self.lacked(held));
        let lacked: Vec<_> = lacked.collect::<io::Result<_>>()?;
        let lacked = lacked.into_iter().flatten().collect();
        Ok(question.answered(self.index.last, lacked))
    }

    /// What `held` lacks of the log as read so far, or `None` when nothing.
    fn lacked(&self, held: &Held) -> io::Result<Option<Lacked>> {
        let subject = self.resolve(&held.subject);
        let met = Track::new(subject.clone());
        let track = match self.index.tracks.of(&subject) {
            Some(track) => track,
            None if self.index.pass.knows(&subject) => &met,
            None => return Ok(None),
        };
        if held.unread {
            return Ok(Some(Lacked {
                newest: Some(self.index.rest(&subject, self.end)?),
                older: Vec::new(),
                subject,
            }));
        }
        let page = |pieces| self.page(&subject, track, pieces);

        let last = self.newest_of(track);
        let current = held.newest.filter(|newest| {
            let start = starts(track, newest.start);
            let whole = track.joined <= newest.read.offset();
            whole && start.is_some_and(|start| !held.long || start >= last.start)
        });
        let newest = match current {
            Some(_) => None,
            None => Some(page(last.clone())?),
        };
        let first = current.map_or(track.pieces[last.start].start, |held| held.start.offset());

        // Cover again all that was, with what still stands and pages for the
        // rest, and one page more when asked.
        let covered = held.from.map_or(first, |from| {
            track.pieces[track.piece_of(from.offset())].start
        });
        let mut away = BTreeSet::new();
        let mut kept: BTreeMap<u64, Span> = BTreeMap::new();
        for page in &held.older {
            let Some(end) = page.span.end.map(Place::offset) else {
                continue;
            };
            if page.rows != Rows::Wanted && self.is_current(track, &page.span) {
                kept.insert(end, page.span);
            } else if page.rows == Rows::Named {
                away.insert(end);
            }
        }
        let mut older = Vec::new();
        let (mut end, mut more) = (first, held.more);
        while end > covered || end > 0 && std::mem::take(&mut more) {
            let read = match kept.remove(&end) {
                Some(span) => Older::Held(span),
                None => {
                    let before = starts(track, Place::at(end)).expect("a page starts there");
                    let mut start = self.start_of(track, before);
                    // Not again what still stands.
                    let next = kept.range(..end).next_back();
                    if let Some(next) = next.and_then(|(at, _)| starts(track, Place::at(*at))) {
                        start = start.max(next);
                    }
                    let read = page(start..before)?;
                    match away.contains(&end) {
                        true => Older::Named(read.span(), read.names()),
                        false => Older::Read(read),
                    }
                }
            };
            end = read.span().start.offset();
            older.push(read);
        }
        let same = older.len() == held.older.len()
            && older.iter().all(|older| matches!(older, Older::Held(_)));
        let lacked = Lacked {
            subject: subject.clone(),
            newest,
            older,
        };
        Ok((!same || current.is_none()).then_some(lacked))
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

#[cfg(test)]
mod apart;
#[cfg(test)]
mod asks;
#[cfg(test)]
mod lived;
#[cfg(test)]
mod made_up;
#[cfg(test)]
mod stories;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window;
#[cfg(test)]
mod world;

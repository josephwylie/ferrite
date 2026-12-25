//! A Thread's log read by what is on screen: one forward pass indexes where
//! each Subject's lines lie, then any page of one Subject reads only its own
//! lines and those it needs from elsewhere. This module alone knows the
//! log's layout. A caller opens the Thread (`opening`), and from then on
//! brings a `Reader`'s questions here (`answer`).
//!
//! What a page draws is what a replay of the whole log draws there, however
//! the log is cut.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::ops::{Range, RangeInclusive};
use std::sync::Weak;
use std::time::Duration;

use ferrite_core::activity::{Live, Subject};
use ferrite_core::header::LoadError;
use ferrite_core::spawn::giving_way;
use ferrite_core::thread_log::page::{
    Answer, Held, Lacked, Older, Opening, Page, Place, Question, Reach, Span,
};
use ferrite_core::transcript::BlockId;
use ferrite_core::ThreadId;
use serde::{Deserialize, Serialize};

use index::Index;
use log::{next, Log};
use saved::IndexFile;
use track::Track;

use super::waiting::Unwritten;
use super::{log::Log as Writer, LogFile, Store};

#[cfg(any(test, feature = "test-support"))]
pub mod check;
mod index;
mod log;
mod reopening;
mod saved;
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
pub(super) struct Cuts {
    page: u64,
    piece: u64,
}

pub(super) const CUTS: Cuts = Cuts {
    page: PAGE_BYTES,
    piece: PIECE_BYTES,
};

/// One line of a log, or several with nothing between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "(u64, u32, bool)", into = "(u64, u32, bool)")]
pub(super) struct Run {
    pub(super) at: u64,
    len: u32,
    /// Whether a provider switch carries what it says (`Exchanges`).
    spoken: bool,
}

impl Run {
    fn end(self) -> u64 {
        self.at + u64::from(self.len)
    }
}

/// One log, indexed as far as it was read, ready to read a page of. It may
/// be read on any thread, one at a time, and reads nothing before it is asked
/// something.
///
/// Each reading names the place it goes to (`ThreadWriter::end`), and has
/// every line before that, written yet or not. Nobody waits for a disk that
/// a line has still to reach, nor is one asked to write.
pub struct LogPages {
    index: Index,
    page_bytes: u64,
    /// Where the first line not read stands.
    end: u64,
    /// What writes the log. Nothing does once its Thread is parked, and all
    /// of it is on the disk then.
    writer: Weak<Writer>,
    /// How many lines its writer took back when it was last read
    /// (`Unwritten::refused`).
    refused: u64,
    /// Where the index is kept beside the log, for a log of a Store.
    file: Option<IndexFile>,
    /// Whether what is here of it began as what that file had.
    from_file: bool,
}

/// Why a log was not read to where it was asked.
#[derive(Debug)]
pub enum Unread {
    /// Lines from after that place were read already: ask with one of now.
    Passed,
    /// The log ends before that place, whoever asks.
    Ends,
    Disk(io::Error),
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Passed => write!(f, "the log was read past there"),
            Self::Ends => write!(f, "the log ends before there"),
            Self::Disk(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Unread {}

impl From<io::Error> for Unread {
    fn from(error: io::Error) -> Self {
        Self::Disk(error)
    }
}

impl From<Unread> for LoadError {
    fn from(unread: Unread) -> Self {
        Self::Io(match unread {
            Unread::Disk(error) => error,
            unread => io::Error::other(unread),
        })
    }
}

impl LogPages {
    pub(super) fn of(file: LogFile, writer: Weak<Writer>, cuts: Cuts) -> Self {
        Self {
            index: Index::new(Log::new(file), cuts.piece),
            page_bytes: cuts.page,
            end: Place::FIRST.offset(),
            writer,
            refused: 0,
            file: None,
            from_file: false,
        }
    }

    /// These, with their index kept beside the log, which is that of `thread`,
    /// and saved each time that has grown by `step`.
    pub(super) fn kept(self, store: &Store, thread: ThreadId, step: u64) -> Self {
        let whose = Some((store.shared.clone(), thread));
        Self { file: Some(IndexFile::beside(&store.log_path(thread), step, whose)), ..self }
    }

    /// Where the log has to end before its index is to be saved (`save`).
    pub fn save_due(&self) -> Place {
        self.file.as_ref().map_or(END, |file| Place::at(file.due()))
    }

    /// Have what was read of the log in the file of its index, if that is due.
    pub fn save(&mut self) {
        self.save_to(Place::at(self.end));
    }

    /// Have the index of the lines before `end` in its file, if that is due.
    pub fn save_to(&mut self, end: Place) {
        let Some(file) = self.file.as_mut().filter(|file| end.offset() >= file.due()) else {
            return;
        };
        // First, so that whatever stops it, a panic too, does so once.
        file.put_off(end.offset());
        if let Err(error) = self.write_index(end) {
            ferrite_core::log!("the index of a log could not be saved: {error}");
        }
    }

    /// Whether its index may be written (`IndexFile::has_room`).
    pub(super) fn has_room(&self) -> io::Result<()> {
        self.file.as_ref().map_or(Ok(()), IndexFile::has_room)
    }

    fn write_index(&mut self, end: Place) -> Result<(), Unread> {
        self.has_room()?;
        self.read_to(end)?;
        let Some(file) = &mut self.file else {
            return Ok(());
        };
        // A line that is still to be written may come to say something else.
        if self.index.log.is_written(self.end) {
            let saved = self.index.at_rest(self.end)?;
            file.write(&self.index.log, self.index.piece, self.end, &saved)?;
        }
        Ok(())
    }

    /// Have the index of all the log in its file, if that is due, as long as
    /// `goes_on` says so.
    pub(super) fn save_all(&mut self, goes_on: impl Fn() -> bool) -> io::Result<()> {
        while goes_on() {
            let end = self.end;
            giving_way(|| self.read_on(Place::at(end + BATCH)))?;
            if self.end == end {
                self.save();
                break;
            }
        }
        self.let_go();
        Ok(())
    }

    /// The file of its index may be why what was read of the log is wrong:
    /// read all of it again.
    pub fn distrust(&mut self) {
        if let Some(file) = self.file.as_mut().filter(|_| self.from_file) {
            file.is_bad();
        }
        self.let_go();
    }

    /// What `read` makes of the log. One that fails on an index that came from
    /// a file is made again without: the log was changed under it.
    fn sure<T>(
        &mut self,
        mut read: impl FnMut(&mut Self) -> Result<T, Unread>,
    ) -> Result<T, Unread> {
        let made = read(self);
        if self.from_file && matches!(made, Err(Unread::Disk(_))) {
            self.distrust();
            return read(self);
        }
        made
    }

    /// Let go of all that was read: it is read again once it is asked for.
    pub fn let_go(&mut self) {
        self.forget();
        self.rest();
    }

    /// How long to wait for the next question before its file is closed
    /// (`rest`).
    pub fn lingers(&self) -> Duration {
        self.index.log.lingers()
    }

    /// Its open file goes bad for good, as one on a share that went away.
    #[cfg(test)]
    pub fn lose_file(&mut self) {
        let log = &mut self.index.log;
        let how = std::fs::OpenOptions::new().append(true).open(&log.on_disk.path);
        log.file.as_mut().expect("it was read").file = how.unwrap().into();
    }

    /// Close its file until it is asked something. What was read is kept.
    pub fn rest(&mut self) {
        self.index.log.close();
    }

    /// Read the lines before `end`, and no fewer.
    fn read_to(&mut self, end: Place) -> Result<(), Unread> {
        self.read_on(end)?;
        match end == END || self.end >= end.offset() {
            true => Ok(()),
            false => Err(Unread::Ends),
        }
    }

    /// Read the lines before `end`, which its writer took by now.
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
        self.end = Place::FIRST.offset();
    }

    /// Go on from the file of its index, if that is good.
    fn go_on_from_file(&mut self) -> io::Result<()> {
        self.from_file = false;
        let file = self.file.as_mut().filter(|_| self.index.log.file.is_some());
        let read = file.and_then(|file| file.read(&self.index.log, self.index.piece));
        if let Some((end, saved)) = read {
            (self.end, self.from_file) = (end, true);
            self.index.go_on_from(saved)?;
        }
        Ok(())
    }

    fn read_lines(&mut self, end: Place) -> io::Result<()> {
        self.meet_writer()?;
        if self.end == Place::FIRST.offset() {
            self.go_on_from_file()?;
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
                if let Some(record) = record {
                    self.index.take(line, record)?;
                }
                self.end = line.end();
            }
        }
    }

    /// Have the lines its writer still holds, and the file open once there is
    /// one.
    fn meet_writer(&mut self) -> io::Result<()> {
        // What is not there yet is in the file by the time that is read.
        let unwritten = self.writer.upgrade().map(|writer| writer.unwritten());
        let Unwritten { bytes, at, refused, unmade } = unwritten.unwrap_or(Unwritten {
            bytes: Vec::new(),
            at: u64::MAX,
            refused: self.refused,
            unmade: false,
        });
        if !unmade {
            self.index.log.open()?;
        }
        self.index.log.hold(bytes, at);
        if refused != self.refused {
            // A line it may have read says something else now.
            self.refused = refused;
            self.forget();
        }
        Ok(())
    }

    /// What opens the Thread (`Reader::open`): as it was at `live`, or, where
    /// nothing says more, as its log leaves it.
    ///
    /// The lines `live` was made after have to be asked for in the order the
    /// Thread took them: one from before a line read already is refused, and
    /// its caller asks with one of now.
    pub fn opening(&mut self, live: Option<Live>) -> Result<Opening, Unread> {
        self.sure(|pages| pages.make_opening(live.clone()))
    }

    fn make_opening(&mut self, live: Option<Live>) -> Result<Opening, Unread> {
        let end = live.as_ref().map_or(END, Live::end);
        self.read_to(end)?;
        if live.is_some() && self.end != end.offset() {
            return Err(Unread::Passed);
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
    pub fn answer(&mut self, question: &Question, end: Place) -> Result<Answer, Unread> {
        self.sure(|pages| {
            pages.read_to(end)?;
            let lacked = question.held.iter().map(|held| pages.lacked(held));
            let lacked: Vec<_> = lacked.collect::<io::Result<_>>()?;
            let lacked = lacked.into_iter().flatten().collect();
            Ok(question.answered(pages.index.last, lacked))
        })
    }

    /// The page that holds the rows of `subject` that `names` spans, in the log
    /// before `end` (`answer`). `None`: it knows no such Subject.
    pub fn rows_of(
        &mut self,
        subject: &Subject,
        names: &RangeInclusive<BlockId>,
        end: Place,
    ) -> Result<Option<Page>, Unread> {
        self.sure(|pages| {
            pages.read_to(end)?;
            let subject = pages.resolve(subject);
            let Some(track) = pages.index.tracks.of(&subject) else {
                return Ok(None);
            };
            let [first, last] = [names.start(), names.end()];
            let piece = |row: &BlockId| track.piece_of(row.line().offset());
            Ok(Some(pages.page(&subject, track, piece(first)..piece(last) + 1)?))
        })
    }

    /// The page of `subject` that ends where the one that starts at `before`
    /// does, or its newest, in the log before `end` (`answer`). `None` where
    /// that one is its first.
    pub fn page_before(
        &mut self,
        subject: &Subject,
        before: Option<Place>,
        end: Place,
    ) -> Result<Option<Page>, Unread> {
        self.read_to(end)?;
        let subject = self.resolve(subject);
        let Some(track) = self.index.tracks.of(&subject) else {
            return Ok(None);
        };
        let until = before.map_or(track.pieces.len(), |before| piece_from(track, before));
        if until == 0 {
            return Ok(None);
        }
        Ok(Some(self.page(&subject, track, self.start_of(track, until)..until)?))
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
        // The piece the newest page starts with.
        let first = current.and_then(|held| starts(track, held.start)).unwrap_or(last.start);
        let older = match held.reach {
            Reach::To(line) => match track.piece_of(line.offset()) {
                on_newest if on_newest >= first => Vec::new(),
                start => vec![Older::Read(page(start..self.end_of(track, start, first))?)],
            },
            Reach::Around { from, apart, before, after } => {
                let from = from.map_or(first, |from| track.piece_of(from.offset()).min(first));
                let until = held.older.first().filter(|_| apart).and_then(|page| page.end);
                let until = until.map_or(first, |until| piece_from(track, until).min(first));
                let mut older = Vec::new();
                if after && until < first {
                    older.push(Older::Read(page(until..self.end_of(track, until, first))?));
                }
                self.cover(track, &held.older, from..until, before, &mut older, &page)?;
                older
            }
        };
        let same = older.len() == held.older.len()
            && older.iter().all(|older| matches!(older, Older::Held(_)));
        let lacked = Lacked {
            subject: subject.clone(),
            newest,
            older,
        };
        Ok((!same || current.is_none()).then_some(lacked))
    }

    /// Put the pages of `pieces` after those of `older`, newest first: what of
    /// `held` still stands, and pages for the rest; and one page `before`.
    fn cover(
        &self,
        track: &Track,
        held: &[Span],
        pieces: Range<usize>,
        mut before: bool,
        older: &mut Vec<Older>,
        page: &impl Fn(Range<usize>) -> io::Result<Page>,
    ) -> io::Result<()> {
        let current = held.iter().filter(|span| self.is_current(track, span));
        let current = current.filter_map(|span| Some((starts(track, span.end?)?, *span)));
        let mut kept: BTreeMap<usize, Span> = current.collect();
        let mut end = pieces.end;
        while end > pieces.start || end > 0 && std::mem::take(&mut before) {
            let read = match kept.remove(&end) {
                Some(span) => Older::Held(span),
                None => {
                    // Not again what still stands.
                    let next = kept.range(..end).next_back().map_or(0, |(at, _)| *at);
                    Older::Read(page(self.start_of(track, end).max(next)..end)?)
                }
            };
            end = starts(track, read.span().start).expect("a page starts there");
            older.push(read);
        }
        Ok(())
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

    /// The piece after the last of the page that starts with the one at
    /// `start`, no later than the one at `until`.
    fn end_of(&self, track: &Track, start: usize, until: usize) -> usize {
        let mut bytes = 0;
        let pieces = track.pieces[start..until].iter();
        let fits = pieces.take_while(|piece| {
            bytes += piece.bytes();
            bytes <= self.page_bytes
        });
        start + fits.count().max(1)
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

/// The first piece that starts at `place` or after it.
fn piece_from(track: &Track, place: Place) -> usize {
    track.pieces.partition_point(|piece| piece.start < place.offset())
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
mod kept;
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
pub(crate) mod world;

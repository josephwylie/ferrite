//! A log as its lines were taken: those its writer still holds follow those
//! on the disk, so that reading it writes nothing.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::time::Duration;

use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::{Line, Place};
use ferrite_core::thread_log::{Header, LogRecord, SCHEMA_VERSION};
use serde::de::DeserializeOwned;

use super::saved::hash;
use super::Run;
use crate::store::{open, LogFile, LogRead};

/// How much is read of a log at a time as it is read on.
const READ: u64 = 256 * 1024;

/// How much of each end of a log tells it from others.
const TOLD_BY: u64 = 64 * 1024;

pub(super) struct Log {
    pub on_disk: LogFile,
    /// `None` once nobody read it for a while (`open`), and while there is
    /// none.
    pub file: Option<LogRead>,
    /// How long its header is, which no place counts (`Place`).
    header: u64,
    /// What the writer held when this was last read on, and where that
    /// stands. The file may have it too by now, and has it the same.
    held: Vec<u8>,
    held_at: u64,
}

impl Log {
    pub fn new(on_disk: LogFile) -> Self {
        Self {
            on_disk,
            file: None,
            header: 0,
            held: Vec::new(),
            held_at: u64::MAX,
        }
    }

    /// Open its file, unless it is and no read of it failed.
    pub fn open(&mut self) -> io::Result<()> {
        if self.file.as_ref().is_none_or(|file| file.failed.get()) {
            self.file = None;
            let file = self.on_disk.open()?;
            self.header = header_of(&file)?;
            self.file = Some(file);
        }
        Ok(())
    }

    /// How long its file stays open if nobody reads it: no longer once a read
    /// of it failed.
    pub fn lingers(&self) -> Duration {
        match &self.file {
            Some(file) if !file.failed.get() => open::lingers(self.on_disk.linger),
            _ => Duration::ZERO,
        }
    }

    pub fn close(&mut self) {
        self.file = None;
        self.hold(Vec::new(), u64::MAX);
    }

    /// Its writer holds `held`, which goes on from `at`.
    pub fn hold(&mut self, held: Vec<u8>, at: u64) {
        (self.held, self.held_at) = (held, at);
    }

    /// The bytes from `at` on.
    fn from(&self, at: u64) -> io::Result<impl Read + '_> {
        let on_disk: Box<dyn Read> = match &self.file {
            Some(file) => {
                let mut file: &LogRead = file;
                file.seek(SeekFrom::Start(self.header + at - Place::FIRST.offset()))?;
                Box::new(file.take(self.held_at.saturating_sub(at)))
            }
            None => Box::new(io::empty()),
        };
        let skipped = at.saturating_sub(self.held_at).min(self.held.len() as u64);
        Ok(on_disk.chain(&self.held[skipped as usize..]))
    }

    /// Its lines from `at` on.
    pub fn lines_from(&self, at: u64) -> io::Result<impl BufRead + '_> {
        let on_disk = self.file.as_ref().map_or(Ok(0), LogRead::len)?;
        let len = on_disk + self.held.len() as u64;
        let more = len.saturating_sub(at).clamp(1, READ);
        Ok(BufReader::with_capacity(more as usize, self.from(at)?))
    }

    /// Whether every line before `end` was in its file when it was last held.
    pub fn is_written(&self, end: u64) -> bool {
        self.file.is_some() && end <= self.held_at
    }

    /// What tells whether another log has the lines before `end` that this
    /// one has: a hash of the first of their bytes and of the last. An error
    /// where the log ends before.
    pub fn fingerprint(&self, end: u64) -> io::Result<String> {
        let start = Place::FIRST.offset();
        let bytes = |from: u64, to: u64| {
            let mut bytes = vec![0; to.saturating_sub(from) as usize];
            self.from(from)?.read_exact(&mut bytes)?;
            io::Result::Ok(bytes)
        };
        let first = end.min(start + TOLD_BY);
        let last = end.saturating_sub(TOLD_BY).max(first);
        Ok(hash(&[&bytes(start, first)?, &bytes(last, end)?]))
    }

    /// `runs`, which stand in order, those with nothing between read at once.
    pub fn lines(&self, runs: &[Run]) -> io::Result<Vec<Line>> {
        let mut read = Vec::with_capacity(runs.len());
        let mut bytes = Vec::new();
        for run in runs.chunk_by(|line, next| line.end() == next.at) {
            let (first, last) = (run[0], run[run.len() - 1]);
            bytes.resize((last.end() - first.at) as usize, 0);
            self.from(first.at)?.read_exact(&mut bytes)?;
            for line in run {
                let at = (line.at - first.at) as usize;
                let record: LogRecord =
                    serde_json::from_slice(&bytes[at..at + line.len as usize])?;
                read.push(Line {
                    place: Place::at(line.at),
                    record,
                });
            }
        }
        Ok(read)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Log {
    /// Its header, which it has once it is open.
    pub fn header(&self) -> io::Result<Vec<u8>> {
        let mut file = self.file.as_ref().ok_or_else(|| io::Error::other("it is not open"))?;
        let mut header = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.take(self.header).read_to_end(&mut header)?;
        Ok(header)
    }
}

/// How long the header of `file` is. One of a newer Ferrite's is refused.
fn header_of(mut file: &LogRead) -> io::Result<u64> {
    file.seek(SeekFrom::Start(0))?;
    let mut line = Vec::new();
    BufReader::new(file).read_until(b'\n', &mut line)?;
    let header: Header =
        serde_json::from_slice(&line).map_err(|_| io::Error::other("it has no readable header"))?;
    if header.schema > SCHEMA_VERSION {
        return Err(io::Error::other(LoadError::FutureSchema {
            found: header.schema,
            supported: SCHEMA_VERSION,
        }));
    }
    Ok(line.len() as u64)
}

/// The line at `at`, read into `bytes`, once its writer wrote it to the end.
/// What it says is `None` where it is damaged: the log goes on after it.
pub(super) fn next<T: DeserializeOwned>(
    lines: &mut impl BufRead,
    bytes: &mut Vec<u8>,
    at: u64,
) -> io::Result<Option<(Run, Option<T>)>> {
    bytes.clear();
    let len = lines.read_until(b'\n', bytes)?;
    let len = u32::try_from(len).map_err(io::Error::other)?;
    if !bytes.ends_with(b"\n") {
        return Ok(None);
    }
    let line = Run { at, len, spoken: false };
    Ok(Some((line, serde_json::from_slice(bytes).ok())))
}

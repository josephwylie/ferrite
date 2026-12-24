//! A log as its lines were taken: those its writer still holds follow those
//! on the disk, so that reading it writes nothing.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::time::Duration;

use ferrite_core::thread_log::page::{Line, Place};
use ferrite_core::thread_log::LogRecord;
use serde::de::DeserializeOwned;

use super::Run;
use crate::store::{open, LogFile, LogRead};

/// How much is read of a log at a time as it is read on.
const READ: u64 = 256 * 1024;

pub(super) struct Log {
    pub on_disk: LogFile,
    /// `None` once nobody read it for a while (`open`), and while there is
    /// none.
    pub file: Option<LogRead>,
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
            held: Vec::new(),
            held_at: u64::MAX,
        }
    }

    /// Open its file, unless it is.
    pub fn open(&mut self) -> io::Result<()> {
        if self.file.is_none() {
            self.file = Some(self.on_disk.open()?);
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
                file.seek(SeekFrom::Start(at))?;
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

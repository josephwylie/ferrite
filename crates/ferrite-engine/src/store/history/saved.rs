//! The index of a log as a file beside it, `log.index`, so that a Thread
//! opens without all of its log being read again.
//!
//! The file is a line that says what it is of (`Head`) and what the pass over
//! the log came to where it was taken (`Saved`). It covers the log to one
//! place, and whoever reads it goes on with the lines after that. It is good
//! for as long as the log still has those it covers: Ferrite appends to a log,
//! cuts its end off, or writes its header anew, so the first of the bytes and
//! the last say so (`Log::fingerprint`). One that is not good, for whatever
//! reason, is as none: it holds nothing the log does not.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ferrite_core::activity::Roster;
use ferrite_core::disk::{pump, rename_over};
use ferrite_core::thread_log::page::{Page, Place};
use ferrite_core::ThreadId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::index::Tracks;
use super::log::Log;
use super::track::Track;
use super::Run;
use crate::store::resumption::Resumption;
use crate::store::Shared;

/// Which fold made an index. Another number wherever the same log would give
/// another one: how it is folded, parted into pieces, or written down.
/// `kept::the_fold_has_its_number` says when.
pub(super) const FOLD: u32 = 1;

/// What the file begins with.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Head {
    fold: u32,
    /// How long a piece grew before the next began (`Cuts`).
    piece: u64,
    /// The first line it does not cover.
    end: u64,
    /// `Log::fingerprint` of those it does.
    log: String,
    /// The hash of all that follows: a power cut can leave part of it.
    rest: String,
}

/// An index at rest: what each Subject goes on from, and where its lines are.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Saved<T, R> {
    pub roster: Roster,
    /// What Main goes on from, as the roster has it of each Subagent.
    pub main: Page,
    pub tracks: T,
    pub resumption: R,
    /// The last line that says anything.
    pub last: Place,
}

/// The track of a Subagent, as the file has it until somebody asks for it. A
/// long log is of hundreds of them, most of which nobody opens again.
#[derive(Debug)]
pub(super) struct Filed {
    /// What the file has, until the track says more.
    text: Option<Box<RawValue>>,
    track: OnceCell<Track>,
}

impl Filed {
    pub fn into_track(self) -> Track {
        let _: &Track = &self;
        self.track.into_inner().expect("it was just read")
    }
}

impl From<Track> for Filed {
    fn from(track: Track) -> Self {
        Self { text: None, track: track.into() }
    }
}

impl Deref for Filed {
    type Target = Track;

    fn deref(&self) -> &Track {
        self.track.get_or_init(|| {
            let text = self.text.as_ref().expect("a track is here or in the file");
            serde_json::from_str(text.get()).expect("the file has what this fold wrote")
        })
    }
}

impl DerefMut for Filed {
    fn deref_mut(&mut self) -> &mut Track {
        let _: &Track = self;
        self.text = None;
        self.track.get_mut().expect("it was just read")
    }
}

impl Serialize for Filed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.text {
            Some(text) => text.serialize(serializer),
            None => Track::serialize(self, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Filed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = Some(Deserialize::deserialize(deserializer)?);
        Ok(Self { text, track: OnceCell::new() })
    }
}

/// The file that has the index of one log, or will.
pub(super) struct IndexFile {
    path: PathBuf,
    /// The Store it is in, and whose it is. `None`: a log by itself has one.
    whose: Option<(Arc<Shared>, ThreadId)>,
    /// How far a log grows, at least, before its index is saved again.
    step: u64,
    /// How far the log goes, at least, before this is written.
    due: u64,
    /// The log does not have what it says, so it is not read again.
    bad: bool,
}

impl IndexFile {
    pub fn beside(log: &Path, step: u64, whose: Option<(Arc<Shared>, ThreadId)>) -> Self {
        Self {
            path: log.with_file_name("log.index"),
            whose,
            step,
            due: step,
            bad: false,
        }
    }

    /// Where the log has to end before this is written.
    pub fn due(&self) -> u64 {
        self.due
    }

    /// It could not be written where the log ended at `end`.
    pub fn put_off(&mut self, end: u64) {
        self.due = end.saturating_add(self.step);
    }

    /// It has `len` bytes that cover the log to `end`. A long one is written
    /// less often, so that no more is written of it than of its log.
    fn covers(&mut self, end: u64, len: usize) {
        self.due = end.saturating_add(self.step.max(len as u64));
    }

    /// Its log says something else than this does.
    pub fn is_bad(&mut self) {
        (self.bad, self.due) = (true, self.step);
    }

    /// What it has, and the place that covers `log` to, if it is of `log` as
    /// it is now, cut into pieces of `piece`.
    pub fn read(&mut self, log: &Log, piece: u64) -> Option<(u64, Saved<Tracks, Resumption>)> {
        pump::waits();
        if self.bad {
            return None;
        }
        let bytes = fs::read(&self.path).ok()?;
        let line = bytes.iter().position(|byte| *byte == b'\n')?;
        let head: Head = serde_json::from_slice(&bytes[..line]).ok()?;
        let rest = &bytes[line + 1..];
        let end = head.end;
        let now = Head {
            fold: FOLD,
            piece,
            end,
            log: log.fingerprint(end).ok()?,
            rest: hash(&[rest]),
        };
        if head != now {
            return None;
        }
        let saved = serde_json::from_slice(rest).ok()?;
        self.covers(end, bytes.len());
        Some((end, saved))
    }

    /// Have it be `saved`, which covers `log` to `end`. A crash leaves the one
    /// that was there or this, and may leave the half that was written of
    /// this, which the next one writes over.
    pub fn write(
        &mut self,
        log: &Log,
        piece: u64,
        end: u64,
        saved: &Saved<&Tracks, &Resumption>,
    ) -> io::Result<()> {
        pump::waits();
        #[cfg(any(test, feature = "test-support"))]
        if let Some((shared, _)) = &self.whose {
            shared.faults.index_begun();
        }
        let rest = serde_json::to_vec(saved)?;
        let head = Head {
            fold: FOLD,
            piece,
            end,
            log: log.fingerprint(end)?,
            rest: hash(&[&rest]),
        };
        let mut bytes = serde_json::to_vec(&head)?;
        bytes.push(b'\n');
        bytes.extend_from_slice(&rest);
        // One the disk refuses is tried again once the log has grown as much.
        self.covers(end, bytes.len());
        let unnamed = self.path.with_extension("index.tmp");
        fs::write(&unnamed, bytes)?;
        rename_over(&unnamed, &self.path)?;
        self.bad = false;
        Ok(())
    }
}

/// `of` one after another, as one hash.
pub(super) fn hash(of: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for bytes in of {
        hash.update(bytes);
    }
    format!("{:x}", hash.finalize())
}

/// A map in the order of its keys, so that one index is always the same bytes.
pub(super) fn sorted<K: Ord + Serialize, V: Serialize, S: Serializer>(
    map: &HashMap<K, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    map.iter().collect::<BTreeMap<_, _>>().serialize(serializer)
}

impl From<(u64, u32, bool)> for Run {
    fn from((at, len, spoken): (u64, u32, bool)) -> Self {
        Self { at, len, spoken }
    }
}

impl From<Run> for (u64, u32, bool) {
    fn from(run: Run) -> Self {
        (run.at, run.len, run.spoken)
    }
}

/// Runs in one word of text. A log has hundreds of thousands of them, most of
/// which follow the one before.
pub(super) mod packed {
    use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine as _};
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    use super::Run;

    pub fn serialize<S: Serializer>(runs: &[Run], serializer: S) -> Result<S::Ok, S::Error> {
        let (mut bytes, mut end) = (Vec::with_capacity(runs.len() * 4), 0);
        for run in runs {
            put(&mut bytes, run.at.wrapping_sub(end));
            put(&mut bytes, u64::from(run.len) << 1 | u64::from(run.spoken));
            end = run.end();
        }
        serializer.serialize_str(&STANDARD_NO_PAD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Run>, D::Error> {
        let text = String::deserialize(deserializer)?;
        let bytes = STANDARD_NO_PAD.decode(text).map_err(D::Error::custom)?;
        let (mut bytes, mut runs, mut end) = (bytes.as_slice(), Vec::new(), 0u64);
        while !bytes.is_empty() {
            let run = take(&mut bytes).zip(take(&mut bytes)).and_then(|(gap, len)| {
                let at = end.wrapping_add(gap);
                let run = Run { at, len: u32::try_from(len >> 1).ok()?, spoken: len & 1 == 1 };
                end = at.checked_add(u64::from(run.len))?;
                Some(run)
            });
            runs.push(run.ok_or_else(|| D::Error::custom("runs that are none"))?);
        }
        Ok(runs)
    }

    /// `number`, seven bits to a byte, the last of which has its top bit unset.
    fn put(bytes: &mut Vec<u8>, mut number: u64) {
        while number > 0x7f {
            bytes.push(number as u8 | 0x80);
            number >>= 7;
        }
        bytes.push(number as u8);
    }

    fn take(bytes: &mut &[u8]) -> Option<u64> {
        let mut number = 0;
        for shift in (0..u64::BITS).step_by(7) {
            let byte = *bytes.split_off_first()?;
            number |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(number);
            }
        }
        None
    }
}

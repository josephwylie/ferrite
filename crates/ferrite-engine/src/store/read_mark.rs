//! Whether a log is still the one a reader read, so it may read on from
//! where it stopped rather than from the start.

use std::hash::Hasher;
use std::io::{self, Read, Seek, SeekFrom};

/// How much of what was read is checked again, at its start and at its end.
const CHECKED: u64 = 4096;

/// How far a reader read a log, and what stood there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReadMark {
    pub through: u64,
    check: u64,
}

impl ReadMark {
    /// The mark of a reader that has read `log`'s first `through` bytes.
    pub fn of(log: &mut (impl Read + Seek), through: u64) -> io::Result<Self> {
        let mut check = std::hash::DefaultHasher::new();
        let mut bytes = Vec::new();
        for from in [0, through.saturating_sub(CHECKED)] {
            bytes.clear();
            log.seek(SeekFrom::Start(from))?;
            log.by_ref().take(CHECKED.min(through - from)).read_to_end(&mut bytes)?;
            check.write(&bytes);
        }
        Ok(Self { through, check: check.finish() })
    }

    /// Is `log` still the log this marks? It may have grown: a log only
    /// grows. One that is shorter, or holds other bytes at the start or the
    /// end of what was read, was written again.
    pub fn still_marks(&self, log: &mut (impl Read + Seek)) -> io::Result<bool> {
        Ok(log.seek(SeekFrom::End(0))? >= self.through && Self::of(log, self.through)? == *self)
    }
}

//! What a window with nothing of a Thread is sent of its log, a piece at a
//! time: as much as its Activity retains, from a base on (`Bases`), whole
//! enough that it shows what a replay of all of it shows.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::time::Duration;

use ferrite_core::activity::{ActivityInput, AgentKey, Subject};
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::Record;

use super::log::next;
use super::{LogPages, Run, Unread, BATCH};
use crate::store::replayed;

/// A log's replay, as far as it was read (`LogPages::replay_on`).
pub struct Replay {
    /// The lines from before the base, still to be read.
    carry: Vec<Run>,
    /// The next line from the base on, and where the replay ends.
    at: u64,
    end: u64,
    timings: BTreeMap<Subject, HashMap<String, Duration>>,
    /// Who was known from before the base. What they said there is not read:
    /// a window asks for it when it shows them.
    evict: BTreeSet<String>,
}

impl LogPages {
    /// The log before `end`, to be read by `replay_on`.
    pub fn replay(&mut self, end: Place) -> Result<Replay, Unread> {
        self.read_to(end)?;
        let base = self.index.bases.base().filter(|base| base.at < end.offset());
        let (at, carry) = base.map_or((self.start, Vec::new()), |base| (base.at, base.carry));
        Ok(Replay {
            carry,
            at,
            end: end.offset().min(self.end),
            timings: BTreeMap::new(),
            evict: BTreeSet::new(),
        })
    }

    /// The next of `replay`'s inputs, in order, until it `is_over`.
    pub fn replay_on(&mut self, replay: &mut Replay) -> io::Result<Vec<ActivityInput>> {
        self.meet_writer()?;
        let mut inputs = Vec::new();
        for line in self.index.log.lines(&std::mem::take(&mut replay.carry))? {
            let record = line.record.as_ref();
            if let Record::Activity { observation, .. } = record {
                replay.evict.extend(observation.children().map(str::to_string));
            }
            replay.take(record, &mut inputs);
        }
        let (mut lines, mut bytes) = (self.index.log.lines_from(replay.at)?, Vec::new());
        let until = replay.end.min(replay.at + BATCH);
        while replay.at < until {
            let Some((line, record)) = next::<Record>(&mut lines, &mut bytes, replay.at)? else {
                // Its file ends here, whatever was there when it was indexed.
                replay.at = replay.end;
                break;
            };
            replay.at = line.end();
            if let Some(record) = record {
                replay.take(&record, &mut inputs);
            }
        }
        if replay.is_over() {
            // After all of it, so that nothing lands on one let go of.
            let timings = std::mem::take(&mut replay.timings).into_iter();
            inputs.extend(
                timings.map(|(subject, timings)| ActivityInput::RestoreTimings { subject, timings }),
            );
            let evict = std::mem::take(&mut replay.evict).into_iter();
            inputs.extend(evict.map(|key| {
                ActivityInput::Evict(Subject::Subagent(AgentKey::from_stored(key)))
            }));
        }
        Ok(inputs)
    }
}

impl Replay {
    pub fn is_over(&self) -> bool {
        self.at >= self.end
    }

    fn take(&mut self, record: &Record, inputs: &mut Vec<ActivityInput>) {
        for (subject, call, took) in record.durations() {
            self.timings.entry(subject).or_default().insert(call, took);
        }
        inputs.extend(replayed(record));
    }
}

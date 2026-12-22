//! How loaded a machine is: what its Server read of the CPU, the memory and
//! the volumes its agents fill, each with how pressed it is. The Server
//! reads and judges it; a window draws it, an agent picks a machine by it.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::disk::{self, Space};
use crate::ThreadId;

/// How often a window that shows a machine's load reads it.
pub const READ_EVERY: Duration = Duration::from_secs(5);
/// How often it looks whether an asked reading has landed.
pub const LANDED_EVERY: Duration = Duration::from_millis(50);

/// How pressed a machine, or one part of it, is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pressure {
    #[default]
    None,
    Elevated,
    /// Agents slow down or fail.
    Severe,
}

/// How far back past a threshold a reading comes before its pressure ends,
/// so one that hovers there does not flap.
const LEAVES_AT: f64 = 0.8;

impl Pressure {
    /// The pressure now, from what it was: `elevated` and `severe` say how
    /// far the reading is towards each threshold, 1 being on it.
    pub fn settle(self, elevated: f64, severe: f64) -> Self {
        let past = |reach: f64, level| reach >= if self >= level { LEAVES_AT } else { 1. };
        if past(severe, Self::Severe) {
            Self::Severe
        } else if past(elevated, Self::Elevated) {
            Self::Elevated
        } else {
            Self::None
        }
    }

    /// Of `free` bytes, `elevated` under the first and `severe` under the
    /// second.
    fn of_free(self, free: u64, elevated: f64, severe: f64) -> Self {
        let free = (free as f64).max(1.);
        self.settle(elevated / free, severe / free)
    }

    /// Of memory: under a tenth of `total` available, and a twentieth.
    pub fn of_memory(self, free: u64, total: u64) -> Self {
        self.of_free(free, total as f64 * 0.1, total as f64 * 0.05)
    }

    /// Of a volume: under [`disk::LOW`] or 15% free, whichever is less, and
    /// [`disk::SHORT`] or 5%.
    pub fn of_disk(self, Space { free, total }: Space) -> Self {
        let at_most = |bytes: u64, share: f64| (bytes as f64).min(total as f64 * share);
        self.of_free(free, at_most(disk::LOW, 0.15), at_most(disk::SHORT, 0.05))
    }

    /// Of the CPU: work for one and a half cores a core, and for three. A
    /// busy CPU alone is no pressure, and an idle one never is, though
    /// Linux counts a wait on the disk as work.
    pub fn of_cpu(self, percent: f64, work_per_core: f64) -> Self {
        if percent < 90. {
            return self.settle(0., 0.);
        }
        self.settle(work_per_core / 1.5, work_per_core / 3.)
    }
}

/// One machine's load, as its Server read it. A part is absent where the
/// system does not say it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineLoad {
    /// The worst of its parts' pressure.
    #[serde(default)]
    pub pressure: Pressure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<Cpu>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Gauge>,
    /// Windows: what the system has promised of its memory and page file.
    /// An allocation fails once it is out, with memory still free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<Gauge>,
    /// The volumes holding the Store, the temp folder and the Threads'
    /// checkouts, the most pressed first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<Disk>,
    /// While pressed: the Threads whose agents take the most, with every
    /// process they started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heaviest: Vec<Agent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Cpu {
    /// How busy it was since the last reading.
    pub percent: u8,
    /// Over the last minute, the work running and waiting, in cores of work
    /// for each core there is.
    pub work_per_core: f32,
    pub pressure: Pressure,
}

/// Bytes used of a total.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gauge {
    pub used: u64,
    pub total: u64,
    pub pressure: Pressure,
}

impl Gauge {
    pub fn share(self) -> f32 {
        self.used as f32 / self.total.max(1) as f32
    }

    pub fn free(self) -> u64 {
        self.total.saturating_sub(self.used)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// `C:`, `Work`; the system's own has none where it goes by none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub space: Gauge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    pub thread: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub memory: u64,
    /// How many cores' worth of the CPU.
    pub cores: f32,
}

impl MachineLoad {
    /// Memory as it runs out first: commit once that is the shorter.
    pub fn tightest_memory(&self) -> Option<(&'static str, Gauge)> {
        let named = [("Memory", self.memory), ("Commit", self.commit)];
        named
            .into_iter()
            .filter_map(|(name, gauge)| Some((name, gauge?)))
            .reduce(|a, b| {
                let short = |gauge: Gauge| (gauge.pressure, gauge.share());
                if short(b.1) > short(a.1) {
                    b
                } else {
                    a
                }
            })
    }

    /// `pressure` as the worst of its parts.
    pub fn judged(mut self) -> Self {
        self.pressure = [&self.memory, &self.commit]
            .into_iter()
            .flatten()
            .map(|gauge| gauge.pressure)
            .chain(self.cpu.map(|cpu| cpu.pressure))
            .chain(self.disks.iter().map(|disk| disk.space.pressure))
            .max()
            .unwrap_or_default();
        self
    }
}

/// `3.9`, `64`: gigabytes of `unit` bytes, one decimal under ten.
pub fn gigabytes(bytes: u64, unit: u64) -> String {
    let gb = bytes as f64 / unit as f64;
    if gb < 9.95 {
        format!("{gb:.1}")
    } else {
        format!("{gb:.0}")
    }
}

/// A gigabyte of memory, as every system says it.
pub const MEMORY_GB: u64 = 1 << 30;

#[cfg(test)]
mod tests {
    use super::*;
    use Pressure::{Elevated, None, Severe};

    /// A reading that hovers at a threshold keeps the pressure it reached
    /// until it is well back under it.
    #[test]
    fn pressure_does_not_flap_at_its_threshold() {
        let gb = |gb: f64| (gb * MEMORY_GB as f64) as u64;
        let mut now = None;
        let heard: Vec<_> = [8., 6.3, 6.5, 3.1, 3.5, 4.2, 7.9, 8.1]
            .into_iter()
            .map(|free| {
                now = now.of_memory(gb(free), gb(64.));
                now
            })
            .collect();
        assert_eq!(
            heard,
            [None, Elevated, Elevated, Severe, Severe, Elevated, Elevated, None]
        );
    }

    /// 4 GB left of a big disk is severe, 15 low; a small volume is judged
    /// by its share.
    #[test]
    fn a_disk_is_judged_by_its_bytes_and_a_small_one_by_its_share() {
        let of = |free, total| {
            None.of_disk(Space {
                free: free * disk::GB,
                total: total * disk::GB,
            })
        };
        assert_eq!(
            [of(4, 1000), of(15, 1000), of(91, 1000)],
            [Severe, Elevated, None]
        );
        assert_eq!([of(4, 22), of(2, 22), of(1, 22)], [None, Elevated, Severe]);
    }

    /// A CPU a build keeps busy is not pressed until work queues for it.
    #[test]
    fn a_busy_cpu_is_pressed_only_by_work_that_waits() {
        let of = |percent, work| None.of_cpu(percent, work);
        assert_eq!(
            [of(100., 1.), of(100., 2.), of(100., 3.5)],
            [None, Elevated, Severe]
        );
        assert_eq!(of(20., 9.), None, "work waiting on a disk is not the CPU's");
        assert_eq!(Severe.of_cpu(20., 9.), None);
    }

    /// With memory free and commit nearly out, commit is what is said.
    #[test]
    fn commit_is_said_once_it_is_the_shorter() {
        let gauge = |used, total, pressure| {
            Some(Gauge {
                used,
                total,
                pressure,
            })
        };
        let load = MachineLoad {
            memory: gauge(58, 64, Elevated),
            commit: gauge(92, 96, Severe),
            ..Default::default()
        }
        .judged();
        assert_eq!(load.tightest_memory().map(|(name, _)| name), Some("Commit"));
        assert_eq!(load.pressure, Severe);
        let load = MachineLoad {
            commit: gauge(20, 96, None),
            ..load
        };
        assert_eq!(load.tightest_memory().map(|(name, _)| name), Some("Memory"));
    }
}

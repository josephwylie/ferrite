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

    /// Of the CPU: one and a half tasks a core, and three, however busy it
    /// is: a system may crowd its tasks onto some of its cores and leave
    /// the others idle. Only where a wait on a disk counts as a task
    /// (`counts_disk_waits`) does it take a busy CPU too. A busy one alone
    /// is no pressure, so with its tasks not known yet nothing is said of it.
    pub fn of_cpu(
        self,
        percent: f64,
        tasks_per_core: Option<f64>,
        counts_disk_waits: bool,
    ) -> Option<Self> {
        let busy = percent >= 90.;
        match tasks_per_core {
            Some(tasks) if busy || !counts_disk_waits => Some(self.settle(tasks / 1.5, tasks / 3.)),
            None if busy => None,
            _ => Some(Self::None),
        }
    }
}

/// One machine's load, as its Server read it. A part is absent where the
/// system does not say it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineLoad {
    /// The worst of its parts' pressure. Absent while the CPU's is not
    /// known and nothing else is pressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<Pressure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<Cpu>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Gauge>,
    /// Windows: what the system has promised (its commit) of its memory and
    /// page file. An allocation fails once it is out, with memory still
    /// free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_memory: Option<Gauge>,
    /// The volumes holding the Store, the temp folder and the Threads'
    /// checkouts, the most pressed first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<Disk>,
    /// While pressed: the Threads whose agents, with every process they
    /// started, take the most memory, then those that take the most of the
    /// CPU.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heaviest: Vec<Agent>,
    /// While pressed: the memory every Thread's agent holds, together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_memory: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Cpu {
    /// How busy it was over the last moments.
    pub percent: u8,
    /// Over the last minute, how many tasks ran or waited to, for each
    /// core. Absent until there is a minute to say it of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks_per_core: Option<f32>,
    /// Absent while the CPU is busy and its tasks are not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<Pressure>,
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
    /// What there is of memory, by what to call it.
    pub fn memories(&self) -> impl Iterator<Item = (&'static str, Gauge)> {
        [
            ("Memory", self.memory),
            ("Virtual memory", self.virtual_memory),
        ]
        .into_iter()
        .filter_map(|(name, gauge)| Some((name, gauge?)))
    }

    /// Memory as it runs out first: virtual memory once that is the shorter.
    pub fn tightest_memory(&self) -> Option<(&'static str, Gauge)> {
        self.memories().reduce(|a, b| {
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
        let known = self
            .memories()
            .map(|(_, gauge)| gauge.pressure)
            .chain(self.cpu.and_then(|cpu| cpu.pressure))
            .chain(self.disks.iter().map(|disk| disk.space.pressure))
            .max()
            .unwrap_or_default();
        let all_known = self.cpu.is_none_or(|cpu| cpu.pressure.is_some());
        self.pressure = (all_known || known > Pressure::None).then_some(known);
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
    /// One that keeps its queue on half its cores is, at half busy.
    #[test]
    fn a_cpu_is_pressed_only_by_work_that_waits() {
        let of = |percent, tasks| None.of_cpu(percent, Some(tasks), false);
        assert_eq!(
            [of(100., 1.), of(100., 2.), of(100., 3.5), of(56., 5.9)],
            [Some(None), Some(Elevated), Some(Severe), Some(Severe)]
        );
        let on_a_disk = |percent| Severe.of_cpu(percent, Some(9.), true);
        assert_eq!(
            on_a_disk(20.),
            Some(None),
            "a wait on a disk is not the CPU's"
        );
        assert_eq!(on_a_disk(100.), Some(Severe));
    }

    /// A busy CPU whose tasks are not known yet leaves the machine's
    /// pressure unsaid, unless another part is pressed anyway.
    #[test]
    fn a_pressure_not_known_yet_is_not_said_to_be_none() {
        let load = |percent, memory| {
            MachineLoad {
                cpu: Some(Cpu {
                    percent: percent as u8,
                    tasks_per_core: Option::None,
                    pressure: None.of_cpu(percent, Option::None, false),
                }),
                memory: Some(Gauge {
                    used: 1,
                    total: 2,
                    pressure: memory,
                }),
                ..Default::default()
            }
            .judged()
            .pressure
        };
        assert_eq!(load(97., None), Option::None);
        assert_eq!(load(97., Elevated), Some(Elevated));
        assert_eq!(load(20., None), Some(None), "it is not busy");
    }

    /// With memory free and virtual memory nearly out, that is what is said.
    #[test]
    fn virtual_memory_is_said_once_it_is_the_shorter() {
        let gauge = |used, total, pressure| {
            Some(Gauge {
                used,
                total,
                pressure,
            })
        };
        let load = MachineLoad {
            memory: gauge(58, 64, Elevated),
            virtual_memory: gauge(92, 96, Severe),
            ..Default::default()
        }
        .judged();
        let shorter = load.tightest_memory().map(|(name, _)| name);
        assert_eq!(shorter, Some("Virtual memory"));
        assert_eq!(load.pressure, Some(Severe));
        let load = MachineLoad {
            virtual_memory: gauge(20, 96, None),
            ..load
        };
        assert_eq!(load.tightest_memory().map(|(name, _)| name), Some("Memory"));
    }
}

//! This computer's load ([`MachineLoad`]): read on one thread of its own,
//! for a window's details card, an API caller and the Server's own slow
//! check, which warns of severe pressure and names the heaviest agents.
//! The check runs while a window is attached and an agent has a process.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use ferrite_core::disk;
use ferrite_core::machine_load::{
    gigabytes, Agent, Cpu, Disk, Gauge, MachineLoad, Pressure, MEMORY_GB,
};
use ferrite_core::ThreadId;
use sysinfo::{MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// How often the Server looks for itself. Pressure is warned of once it
/// stands at two looks.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// How old a reading answers the next one who asks.
const FRESH: Duration = Duration::from_secs(1);
const HEAVIEST: usize = 3;
/// macOS runs with its memory pressed by design: agents holding less than
/// this together are not why (T3 Code's floor).
const MAC_AGENTS_HOLD: u64 = 8 * MEMORY_GB;

/// What is read, as the pump sees it now.
#[derive(Default)]
pub(super) struct Subject {
    /// A folder on each volume that matters.
    pub places: Vec<PathBuf>,
    /// Each agent's process, to name the heaviest; empty names none.
    pub agents: Vec<Process>,
}

pub(super) struct Process {
    pub thread: ThreadId,
    pub title: Option<String>,
    pub pid: u32,
}

pub(super) type Read = Box<dyn FnMut(Subject) -> MachineLoad + Send>;

type Ask = (Subject, ferrite_core::doorbell::Sender<MachineLoad>);

pub(super) struct Loads {
    /// [`CHECK_EVERY`], or a test's.
    pub every: Duration,
    asks: Sender<Ask>,
    checked: Option<Instant>,
    checking: Option<Receiver<MachineLoad>>,
    warned: Warned,
}

impl Loads {
    /// Loads that `read` reads, on a thread of their own.
    pub fn new(mut read: Read) -> Self {
        let (asks, asked) = mpsc::channel::<Ask>();
        std::thread::Builder::new()
            .name("ferrite-load".into())
            .spawn(move || {
                while let Ok((subject, answer)) = asked.recv() {
                    let _ = answer.send(read(subject));
                }
            })
            .expect("the load reader starts");
        Self {
            every: CHECK_EVERY,
            asks,
            checked: None,
            checking: None,
            warned: Warned::default(),
        }
    }

    pub fn ask(&self, subject: Subject) -> Receiver<MachineLoad> {
        let (answer, answered) = ferrite_core::doorbell::channel();
        let _ = self.asks.send((subject, answer));
        answered
    }

    /// Whether the slow check is due.
    pub fn due(&self) -> bool {
        let now = ferrite_core::clock::instant();
        self.checking.is_none()
            && self
                .checked
                .is_none_or(|at| now.saturating_duration_since(at) >= self.every)
    }

    /// Look, unless there is no agent to make the pressure.
    pub fn check(&mut self, subject: Subject) {
        self.checked = Some(ferrite_core::clock::instant());
        if !subject.agents.is_empty() {
            self.checking = Some(self.ask(subject));
        }
    }

    /// What the check found to warn of since the last call: titles, each
    /// with its facts.
    pub fn warnings(&mut self) -> Vec<(String, String)> {
        match self.checking.as_ref().map(Receiver::try_recv) {
            None | Some(Err(mpsc::TryRecvError::Empty)) => Vec::new(),
            Some(landed) => {
                self.checking = None;
                landed
                    .map(|load| self.warned.hear(&load))
                    .unwrap_or_default()
            }
        }
    }
}

/// Which parts are severely pressed, and whether that was said: once for
/// each time one is, until it is pressed no more.
#[derive(Default)]
struct Warned(BTreeMap<String, bool>);

impl Warned {
    fn hear(&mut self, load: &MachineLoad) -> Vec<(String, String)> {
        let mut warnings = Vec::new();
        for (title, pressure, facts) in parts(load) {
            match (pressure, self.0.get(&title)) {
                (Pressure::None, _) => {
                    self.0.remove(&title);
                }
                (Pressure::Severe, None) => {
                    self.0.insert(title, false);
                }
                (Pressure::Severe, Some(false)) => {
                    self.0.insert(title.clone(), true);
                    warnings.push((title, facts));
                }
                (Pressure::Elevated, Some(false)) => {
                    self.0.remove(&title);
                }
                _ => {}
            }
        }
        warnings
    }
}

/// Each part of `load` as a warning of it: its title and facts.
fn parts(load: &MachineLoad) -> Vec<(String, Pressure, String)> {
    let mut parts = Vec::new();
    if let Some((name, gauge)) = load.tightest_memory() {
        let mine: u64 = load.heaviest.iter().map(|agent| agent.memory).sum();
        let pressure = if cfg!(target_os = "macos") && mine < MAC_AGENTS_HOLD {
            Pressure::None
        } else {
            gauge.pressure
        };
        let of = if name == "Commit" { " commit" } else { "" };
        let mut facts = format!(
            "{} of {} GB{of} free",
            gigabytes(gauge.free(), MEMORY_GB),
            gigabytes(gauge.total, MEMORY_GB)
        );
        for agent in &load.heaviest {
            facts += &format!(
                " · {} {} GB",
                called(agent),
                gigabytes(agent.memory, MEMORY_GB)
            );
        }
        parts.push(("Memory is almost full".into(), pressure, facts));
    }
    if let Some(cpu) = load.cpu {
        let mut facts = format!("{}% busy", cpu.percent);
        let mut agents: Vec<_> = load.heaviest.iter().collect();
        agents.sort_by(|a, b| b.cores.total_cmp(&a.cores));
        for agent in agents {
            facts += &format!(" · {} {:.1} cores", called(agent), agent.cores);
        }
        parts.push(("CPU is overloaded".into(), cpu.pressure, facts));
    }
    for disk in &load.disks {
        let name = disk.name.as_deref().unwrap_or("Disk");
        parts.push((
            format!("{name} is almost full"),
            disk.space.pressure,
            format!("{} GB free", gigabytes(disk.space.free(), disk::GB)),
        ));
    }
    parts
}

fn called(agent: &Agent) -> String {
    match &agent.title {
        Some(title) => title.clone(),
        None => format!("Thread {}", agent.thread),
    }
}

/// The system's own reading.
pub(super) fn system() -> Read {
    let mut meter: Option<Meter> = None;
    Box::new(move |subject| meter.get_or_insert_with(Meter::new).read(subject))
}

struct Meter {
    system: System,
    last: Option<(Instant, MachineLoad)>,
}

impl Meter {
    fn new() -> Self {
        let mut system = System::new();
        // The CPU's share is over the time since it was last read.
        system.refresh_cpu_usage();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        Self { system, last: None }
    }

    fn read(&mut self, subject: Subject) -> MachineLoad {
        let mut load = match self.last.take() {
            Some((at, load)) if at.elapsed() < FRESH => load,
            last => self.measure(
                &subject.places,
                last.map(|(_, load)| load).unwrap_or_default(),
            ),
        };
        self.last = Some((Instant::now(), load.clone()));
        if load.pressure > Pressure::None && !subject.agents.is_empty() {
            load.heaviest = self.heaviest(subject.agents);
        }
        load
    }

    fn measure(&mut self, places: &[PathBuf], was: MachineLoad) -> MachineLoad {
        self.system.refresh_cpu_usage();
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::new().with_ram());
        let cores = self.system.cpus().len().max(1) as f64;
        let percent = f64::from(self.system.global_cpu_usage()).clamp(0., 100.);
        // Windows counts only what waits for a core; the others what runs too.
        let running = if cfg!(windows) { percent / 100. } else { 0. };
        let work = System::load_average().one / cores + running;
        let total = self.system.total_memory();
        let free = self.system.available_memory().min(total);
        let memory_was = was.memory.map(|gauge| gauge.pressure).unwrap_or_default();
        MachineLoad {
            cpu: Some(Cpu {
                percent: percent.round() as u8,
                work_per_core: work as f32,
                pressure: was
                    .cpu
                    .map(|cpu| cpu.pressure)
                    .unwrap_or_default()
                    .of_cpu(percent, work),
            }),
            memory: (total > 0).then(|| Gauge {
                used: total - free,
                total,
                pressure: pressed().unwrap_or_else(|| memory_was.of_memory(free, total)),
            }),
            commit: Self::commit(was.commit),
            disks: disks(places, &was.disks),
            ..Default::default()
        }
        .judged()
    }

    /// Asked of Windows itself: `sysinfo` reads no commit until it passes
    /// the physical memory.
    #[cfg(windows)]
    fn commit(was: Option<Gauge>) -> Option<Gauge> {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: a live struct whose length says its size.
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return None;
        }
        let (free, total) = (status.ullAvailPageFile, status.ullTotalPageFile);
        Some(Gauge {
            used: total.saturating_sub(free),
            total,
            pressure: was
                .map(|gauge| gauge.pressure)
                .unwrap_or_default()
                .of_memory(free, total),
        })
    }

    #[cfg(not(windows))]
    fn commit(_: Option<Gauge>) -> Option<Gauge> {
        None
    }

    /// Each agent's process with all it started, the heaviest first.
    fn heaviest(&mut self, agents: Vec<Process>) -> Vec<Agent> {
        let what = ProcessRefreshKind::new().with_memory().with_cpu();
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, what);
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, what);
        let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (pid, process) in self.system.processes() {
            // A thread of a process is listed as its child on Linux, with
            // the process's own memory.
            if process.thread_kind().is_some() {
                continue;
            }
            // A pid is used again: a child older than its parent is another's.
            let parent = process
                .parent()
                .and_then(|parent| self.system.process(parent));
            if let Some(parent) =
                parent.filter(|parent| parent.start_time() <= process.start_time())
            {
                children.entry(parent.pid()).or_default().push(*pid);
            }
        }
        let agents: Vec<Agent> = agents
            .into_iter()
            .map(|agent| {
                let (mut memory, mut percent) = (0, 0.);
                let mut tree = vec![Pid::from_u32(agent.pid)];
                while let Some(pid) = tree.pop() {
                    if let Some(process) = self.system.process(pid) {
                        memory += process.memory();
                        percent += process.cpu_usage();
                    }
                    tree.extend(children.remove(&pid).unwrap_or_default());
                }
                Agent {
                    thread: agent.thread,
                    title: agent.title,
                    memory,
                    cores: percent / 100.,
                }
            })
            .filter(|agent| agent.memory > 0)
            .collect();
        heaviest_of(&agents)
    }
}

fn heaviest_of(agents: &[Agent]) -> Vec<Agent> {
    let mut agents = agents.to_vec();
    agents.sort_by_key(|agent| std::cmp::Reverse(agent.memory));
    agents.truncate(HEAVIEST);
    agents
}

/// macOS judges its own memory: free memory says little there.
#[cfg(target_os = "macos")]
fn pressed() -> Option<Pressure> {
    let (mut level, mut size) = (0i32, std::mem::size_of::<i32>());
    // SAFETY: a NUL-terminated name, and a live i32 of the size passed.
    let read = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&mut level as *mut i32).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    match (read, level) {
        (0, 1) => Some(Pressure::None),
        (0, 2) => Some(Pressure::Elevated),
        (0, 4) => Some(Pressure::Severe),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
fn pressed() -> Option<Pressure> {
    None
}

/// The volumes holding `places`, each once, the most pressed first.
fn disks(places: &[PathBuf], was: &[Disk]) -> Vec<Disk> {
    let volumes: BTreeMap<PathBuf, &PathBuf> = places
        .iter()
        .filter_map(|place| Some((disk::volume(place)?, place)))
        .collect();
    let mut disks: Vec<Disk> = volumes
        .into_iter()
        .filter_map(|(mount, place)| {
            let space = disk::space(place).filter(|space| space.total > 0)?;
            let name = named(&mount);
            let was = was.iter().find(|disk| disk.name == name);
            Some(Disk {
                space: Gauge {
                    used: space.total - space.free.min(space.total),
                    total: space.total,
                    pressure: was
                        .map(|disk| disk.space.pressure)
                        .unwrap_or_default()
                        .of_disk(space),
                },
                name,
            })
        })
        .collect();
    disks.sort_by(|a, b| {
        let pressed = |disk: &Disk| (disk.space.pressure, disk.space.share());
        pressed(b)
            .partial_cmp(&pressed(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    disks
}

/// `C:` for a drive, a volume mounted in a folder by the folder; a Unix
/// system's own by none.
fn named(mount: &Path) -> Option<String> {
    if cfg!(windows) {
        let name = mount.file_name().unwrap_or(mount.as_os_str());
        return Some(name.to_string_lossy().trim_end_matches('\\').to_string());
    }
    let mounted = ["/Volumes", "/mnt", "/media", "/run/media"];
    mounted
        .iter()
        .any(|under| mount.starts_with(under))
        .then(|| Some(mount.file_name()?.to_string_lossy().into_owned()))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(free_gb: u64) -> MachineLoad {
        let space = Gauge {
            used: (100 - free_gb) * disk::GB,
            total: 100 * disk::GB,
            pressure: Pressure::default().of_disk(disk::Space {
                free: free_gb * disk::GB,
                total: 100 * disk::GB,
            }),
        };
        MachineLoad {
            disks: vec![Disk {
                name: Some("C:".into()),
                space,
            }],
            ..Default::default()
        }
    }

    /// Severe pressure is said at its second look, once, and again only
    /// after it has ended.
    #[test]
    fn severe_pressure_is_warned_of_once_each_time_it_comes() {
        let mut warned = Warned::default();
        let mut said = |free| warned.hear(&load(free)).len();
        assert_eq!(
            [said(3), said(50), said(3)],
            [0, 0, 0],
            "a spike is not said"
        );
        assert_eq!(
            [said(3), said(3), said(10), said(3)],
            [1, 0, 0, 0],
            "it has not ended"
        );
        assert_eq!([said(50), said(3), said(3)], [0, 0, 1], "it came again");
    }

    fn agent(thread: u64, title: Option<&str>, tenths_of_gb: u64, cores: f32) -> Agent {
        Agent {
            thread: ThreadId::new(thread),
            title: title.map(Into::into),
            memory: tenths_of_gb * MEMORY_GB / 10,
            cores,
        }
    }

    /// Each warning names the three agents that take the most of what ran
    /// out, however little they take of the other, and none that takes next
    /// to nothing of it.
    #[test]
    fn a_warning_names_the_heaviest_agents() {
        let load = MachineLoad {
            commit: Some(Gauge {
                used: 92 * MEMORY_GB,
                total: 96 * MEMORY_GB,
                pressure: Pressure::Severe,
            }),
            cpu: Some(Cpu {
                percent: 100,
                work_per_core: 4.,
                pressure: Pressure::Severe,
            }),
            heaviest: heaviest_of(&[
                agent(3, Some("Build"), 400, 1.5),
                agent(4, None, 120, 0.),
                agent(5, Some("Idle"), 90, 0.),
                agent(6, Some("Chat"), 80, 0.),
                agent(7, Some("Burn"), 3, 6.),
            ]),
            ..Default::default()
        };
        let said: Vec<_> = parts(&load)
            .into_iter()
            .map(|(title, _, facts)| (title, facts))
            .collect();
        assert_eq!(
            said,
            [
                (
                    "Memory is almost full".to_string(),
                    "4.0 of 96 GB virtual memory free · Build 40 GB · Thread 4 12 GB · Idle 9.0 GB"
                        .to_string()
                ),
                (
                    "CPU is overloaded".to_string(),
                    "100% busy · Burn 6.0 cores · Build 1.5 cores".to_string()
                ),
            ]
        );
    }

    /// A meter whose last reading, `ago`, said 77 cores of work a core.
    fn read_before(ago: Duration) -> Meter {
        let mut meter = Meter::new();
        let load = MachineLoad {
            cpu: Some(Cpu {
                percent: 1,
                work_per_core: 77.,
                pressure: Pressure::None,
            }),
            ..Default::default()
        };
        meter.last = Some((Instant::now() - ago, load));
        meter
    }

    /// Those who ask less than a second apart do not keep one reading.
    #[test]
    fn a_reading_ages_while_it_is_asked_for() {
        let mut meter = read_before(Duration::from_millis(500));
        let mut was_kept = || {
            let cpu = meter.read(Subject::default()).cpu;
            cpu.is_some_and(|cpu| cpu.work_per_core == 77.)
        };
        assert!(was_kept(), "half a second old, it is answered again");
        std::thread::sleep(Duration::from_millis(600));
        assert!(!was_kept(), "over a second old, it is not");
    }

    /// The CPU's share is of the last moments, not of all the time since
    /// anybody last asked.
    #[test]
    fn the_cpu_is_sampled_afresh_once_the_last_reading_is_old() {
        let mut meter = read_before(Duration::from_secs(30));
        let asked = Instant::now();
        meter.read(Subject::default());
        assert!(asked.elapsed() >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    }

    /// This computer has a CPU, memory and the disk its temp folder is on.
    #[test]
    fn this_computer_is_read() {
        let here = std::env::temp_dir();
        let load = system()(Subject {
            places: vec![here.clone(), here],
            agents: Vec::new(),
        });
        assert!(load.cpu.is_some() && load.memory.is_some_and(|memory| memory.used > 0));
        assert_eq!(load.commit.is_some(), cfg!(windows));
        assert_eq!(load.disks.len(), 1, "one volume, once: {load:?}");
    }
}

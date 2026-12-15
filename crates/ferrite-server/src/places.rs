//! Places on the self-hosted servers this machine is home to (ADR 0057).
//! A Session takes a place before its CLI starts and gives it back when it
//! ends. While every slot of the server is held it waits in line, oldest
//! first; holding one, it waits while the server is woken, if it does not
//! answer, by its start command, run once for all who wait on it. Once the
//! last place is given back and no place is taken for the server's idle
//! minutes, its stop command runs. Ferrite runs these commands and never
//! owns the server they start. Places, the line and whether the server is
//! up live in memory alone.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferrite_core::account::AccountId;
use ferrite_core::endpoint::{Address, Command, EndpointName, Hosting};
use ferrite_core::protocol::Withheld;

use crate::accounts::Accounts;

mod carry;
mod remote;
mod taken;
pub(crate) use carry::Carried;
pub(crate) use remote::{Holders, RemotePlace};
pub(crate) use taken::Taken;
#[cfg(test)]
pub(crate) use taken::DialEndpoint;

/// How long a start command has for its server to answer.
const WAKE_MINUTES: i64 = 10;
/// How long a stop command has to end.
const STOP_DEADLINE: Duration = Duration::from_secs(120);
/// How long an ask from another computer waits for its spot to move
/// before it is answered as it stands.
pub(crate) const ASK: Duration = Duration::from_secs(25);
/// How long a holder on another computer may go unheard, two of its asks,
/// before its place or spot is let go.
const SILENT_MS: i64 = 2 * ASK.as_millis() as i64 + 10_000;
/// How often a server being woken is asked again whether it answers.
const POLL: Duration = Duration::from_secs(1);
/// How much of a start command's output its last line is looked for in.
const TAIL: u64 = 64 * 1024;

/// What places ask of the world: how this machine hosts a server, whether
/// it answers, and running its commands.
pub(crate) trait Host: Send + Sync + 'static {
    /// How this machine hosts `name`, or why it is not its home.
    fn hosting(&self, name: &EndpointName) -> Result<Hosting, String>;
    /// Where `name` listens and its key, or why not.
    fn reach(&self, name: &EndpointName) -> Result<(Address, Withheld), String>;
    /// Whether `name` answers when asked what it serves, or why not.
    fn answers(&self, name: &EndpointName, address: &Address, key: &Withheld) -> Result<(), String>;
    /// Start `command`, the start command of `name`, outliving this
    /// process.
    fn start(&self, name: &EndpointName, command: &Command) -> io::Result<Box<dyn Started>>;
    /// Run `command`, a stop command, to its end: why not, when it failed.
    fn stop(&self, command: &Command) -> Result<(), String>;
}

/// A start command running.
pub(crate) trait Started: Send {
    /// How it ended, once it has.
    fn ended(&mut self) -> Option<Ended>;
}

/// How a command ended: its exit code (none when a signal ended it), and
/// the last line it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ended {
    pub(crate) code: Option<i32>,
    pub(crate) last: String,
}

/// Where a holder stands for a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Spot {
    /// In line, `ahead` before it.
    Waiting { ahead: u32 },
    /// Holding a place, while the server's start command wakes it.
    Waking,
    /// Holding a place on a server that answers; `wanted` while another
    /// waits for one.
    Held { wanted: bool },
    /// A holder on another computer that held a place no longer does: this
    /// Server restarted and gave it to another, or it was given back.
    Lost,
    Refused(String),
}

/// Who asks for a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asker {
    /// A Session on this computer.
    Here,
    /// A holder on another computer, kept only while it keeps asking;
    /// `holding` once it was told it holds a place.
    There { holding: bool },
}

/// One who asks for a place: a Session here, or a holder on another
/// computer, named by the Server that asks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct HolderId(String);

impl HolderId {
    pub(crate) fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

/// The places on every server this machine is home to.
#[derive(Clone)]
pub(crate) struct Places(Arc<Shared>);

struct Shared {
    lines: Mutex<BTreeMap<AccountId, Line>>,
    /// Told whenever any line moves.
    moved: Condvar,
    host: Box<dyn Host>,
    clock: Clock,
    /// This computer's name, as refusals give it.
    machine: String,
    poll: Duration,
    holders: AtomicU64,
}

pub(crate) type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// One server's places.
#[derive(Default)]
struct Line {
    waiting: VecDeque<HolderId>,
    held: BTreeMap<HolderId, Seat>,
    /// Refusals not yet read by whom they refuse.
    refused: BTreeMap<HolderId, String>,
    /// When each holder on another computer last asked.
    heard: BTreeMap<HolderId, i64>,
    /// Holders on another computer that gave back their place, and when:
    /// an ask of theirs still under way never takes another.
    released: BTreeMap<HolderId, i64>,
    /// A thread asks whether the server answers, and wakes it if not.
    waking: bool,
    stopping: bool,
    /// When the last place was given back, with none taken since.
    idle_since: Option<i64>,
}

/// A place held, and what is known of its server since it was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seat {
    Unchecked,
    Waking,
    Up,
}

impl Line {
    /// Seat whom the line has room for, oldest first.
    fn seat(&mut self, slots: Option<NonZeroU32>) {
        while !self.waiting.is_empty() && self.room(slots) {
            let next = self.waiting.pop_front().expect("one waits");
            self.held.insert(next, Seat::Unchecked);
            self.idle_since = None;
        }
    }

    fn spot(&self, holder: &HolderId) -> Option<Spot> {
        if let Some(seat) = self.held.get(holder) {
            return Some(match seat {
                Seat::Up => Spot::Held {
                    wanted: !self.waiting.is_empty(),
                },
                Seat::Waking => Spot::Waking,
                Seat::Unchecked => Spot::Waiting { ahead: 0 },
            });
        }
        let ahead = self.waiting.iter().position(|waiting| waiting == holder)?;
        Some(Spot::Waiting { ahead: ahead as u32 })
    }

    /// Let `holder` go; the last place given back starts the idle time of
    /// a server that has a stop command.
    fn leave(&mut self, holder: &HolderId, now_ms: i64, stops: bool) {
        self.waiting.retain(|waiting| waiting != holder);
        self.heard.remove(holder);
        if self.held.remove(holder).is_some() && self.idle() && stops {
            self.idle_since = Some(now_ms);
        }
    }

    fn idle(&self) -> bool {
        self.held.is_empty() && self.waiting.is_empty()
    }

    fn room(&self, slots: Option<NonZeroU32>) -> bool {
        slots.is_none_or(|slots| self.held.len() < slots.get() as usize)
    }

    fn unchecked(&self) -> bool {
        self.held.values().any(|seat| *seat != Seat::Up)
    }

    /// Refuse every place not on a server that answers, and, when none is,
    /// every spot in line too: they waited on the same wake.
    fn refuse(&mut self, why: &str, now_ms: i64, stops: bool) {
        let refused: Vec<HolderId> = self
            .held
            .iter()
            .filter(|(_, seat)| **seat != Seat::Up)
            .map(|(holder, _)| holder.clone())
            .collect();
        let up = refused.len() < self.held.len();
        let waiting: Vec<HolderId> = if up { Vec::new() } else { self.waiting.drain(..).collect() };
        for holder in refused.into_iter().chain(waiting) {
            self.leave(&holder, now_ms, stops);
            self.refused.insert(holder, why.to_owned());
        }
    }
}

impl Places {
    /// The places on the servers `held` keeps, a start command's output
    /// kept under `settings`.
    pub(crate) fn hosted(held: Arc<Accounts>, settings: &std::path::Path, clock: Clock) -> Self {
        let host = Hosted {
            held,
            logs: settings.join("endpoints"),
        };
        Self::polling(Box::new(host), clock, crate::delegates::this_computer(), POLL)
    }

    fn polling(host: Box<dyn Host>, clock: Clock, machine: String, poll: Duration) -> Self {
        Self(Arc::new(Shared {
            lines: Mutex::new(BTreeMap::new()),
            moved: Condvar::new(),
            host,
            clock,
            machine,
            poll,
            holders: AtomicU64::new(0),
        }))
    }

    fn lines(&self) -> MutexGuard<'_, BTreeMap<AccountId, Line>> {
        self.0.lines.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn now(&self) -> i64 {
        (self.0.clock)()
    }

    /// Take a place on `name` for a Session here, telling `told` each move
    /// of its wait; the wait ends, its spot given back, once `cancelled`
    /// is set.
    pub(crate) fn take(
        &self,
        name: &EndpointName,
        told: &mut dyn FnMut(&Spot),
        cancelled: &AtomicBool,
    ) -> Result<Place, String> {
        let holder = HolderId(format!("here-{}", self.0.holders.fetch_add(1, Ordering::Relaxed)));
        let mut last = None;
        loop {
            let spot = self.ask(name, &holder, Asker::Here);
            match spot {
                Spot::Held { .. } => {
                    return Ok(Place {
                        places: self.clone(),
                        name: name.clone(),
                        holder,
                    })
                }
                Spot::Refused(why) => return Err(why),
                Spot::Lost => return Err(format!("The place on {name} was given back. Nothing ran.")),
                _ if last.as_ref() != Some(&spot) => told(&spot),
                _ => {}
            }
            last = Some(spot);
            if cancelled.load(Ordering::Relaxed) {
                self.give_back(name, &holder);
                return Err(format!("The wait for {name} was cancelled. Nothing ran."));
            }
            let lines = self.lines();
            drop(self.0.moved.wait_timeout(lines, Duration::from_millis(100)));
        }
    }

    /// Where `holder`, on another computer, stands for a place on `name`,
    /// as `ask` says: answered once that is not `seen`, or `wait` passed.
    pub(crate) fn hold(&self, name: &EndpointName, holder: &HolderId, holding: bool, seen: Option<&Spot>, wait: Duration) -> Spot {
        let deadline = Instant::now() + wait;
        loop {
            let spot = self.ask(name, holder, Asker::There { holding });
            let left = deadline.saturating_duration_since(Instant::now());
            if Some(&spot) != seen || matches!(spot, Spot::Lost | Spot::Refused(_)) || left.is_zero() {
                return spot;
            }
            let lines = self.lines();
            drop(self.0.moved.wait_timeout(lines, left.min(Duration::from_millis(100))));
        }
    }

    /// Where `holder` stands for a place on `name`, joining its line when
    /// it is in none. A holder on another computer that held a place and
    /// is not known here gets one back when one is free, and is otherwise
    /// told it lost it.
    pub(crate) fn ask(&self, name: &EndpointName, holder: &HolderId, asker: Asker) -> Spot {
        let hosting = match self.0.host.hosting(name) {
            Ok(hosting) => hosting,
            Err(why) => {
                self.give_back(name, holder);
                return Spot::Refused(format!("{why} Nothing ran."));
            }
        };
        let now_ms = self.now();
        let mut lines = self.lines();
        let line = lines.entry(name.account_id()).or_default();
        if let Some(why) = line.refused.remove(holder) {
            return Spot::Refused(why);
        }
        if line.released.contains_key(holder) {
            return Spot::Lost;
        }
        let known = line.spot(holder).is_some();
        if let Asker::There { holding } = asker {
            if holding && !known && !(line.room(hosting.slots) && line.waiting.is_empty()) {
                return Spot::Lost;
            }
            line.heard.insert(holder.clone(), now_ms);
        }
        if !known {
            line.waiting.push_back(holder.clone());
        }
        line.seat(hosting.slots);
        self.wake_if_due(name, line);
        line.spot(holder).expect("in line")
    }

    /// Give back `holder`'s place on `name`, or its spot in line.
    pub(crate) fn give_back(&self, name: &EndpointName, holder: &HolderId) {
        self.leave(name, holder, false);
    }

    /// Give back the place, or spot, of `holder` on another computer, which
    /// asks for none again.
    pub(crate) fn release(&self, name: &EndpointName, holder: &HolderId) {
        self.leave(name, holder, true);
    }

    fn leave(&self, name: &EndpointName, holder: &HolderId, released: bool) {
        let hosting = self.0.host.hosting(name).unwrap_or_default();
        let now_ms = self.now();
        let mut lines = self.lines();
        let line = lines.entry(name.account_id()).or_default();
        if released {
            line.released.insert(holder.clone(), now_ms);
        }
        line.refused.remove(holder);
        line.leave(holder, now_ms, stops(&hosting));
        line.seat(hosting.slots);
        self.wake_if_due(name, line);
        self.0.moved.notify_all();
    }

    /// Whether another waits for a place on `name`, which `holder` holds.
    pub(crate) fn wanted(&self, name: &EndpointName, holder: &HolderId) -> bool {
        let lines = self.lines();
        lines
            .get(&name.account_id())
            .is_some_and(|line| line.held.contains_key(holder) && !line.waiting.is_empty())
    }

    /// Each pass of the pump: let go of each holder on another computer
    /// gone silent, and stop each server idle its minutes.
    pub(crate) fn rest(&self) {
        let now_ms = self.now();
        let mut lines = self.lines();
        for (id, line) in lines.iter_mut() {
            line.released.retain(|_, released_ms| now_ms - *released_ms < SILENT_MS);
            if line.heard.is_empty() && line.idle_since.is_none() {
                continue;
            }
            let Ok(name) = EndpointName::parse(id.as_str()) else {
                continue;
            };
            let hosting = self.0.host.hosting(&name).unwrap_or_default();
            let silent: Vec<HolderId> = line
                .heard
                .iter()
                .filter(|(_, heard_ms)| now_ms - **heard_ms >= SILENT_MS)
                .map(|(holder, _)| holder.clone())
                .collect();
            for holder in &silent {
                line.leave(holder, now_ms, stops(&hosting));
            }
            if !silent.is_empty() {
                line.seat(hosting.slots);
                self.wake_if_due(&name, line);
                self.0.moved.notify_all();
            }
            let Some(stop) = hosting.power.and_then(|power| power.stop) else {
                continue;
            };
            let idle_ms = i64::from(stop.idle_minutes.get()) * 60_000;
            let due = line.idle_since.is_some_and(|since| now_ms - since >= idle_ms);
            if due && line.idle() && !line.waking && !line.stopping {
                line.stopping = true;
                line.idle_since = None;
                let places = self.clone();
                spawn("ferrite-endpoint-stop", move || places.stop(&name, &stop.command));
            }
        }
    }

    /// Start a thread that wakes `name`'s server for the places taken on
    /// it, unless one does or its stop command runs.
    fn wake_if_due(&self, name: &EndpointName, line: &mut Line) {
        if line.unchecked() && !line.waking && !line.stopping {
            line.waking = true;
            let places = self.clone();
            let name = name.clone();
            spawn("ferrite-endpoint-wake", move || places.wake(&name));
        }
    }

    /// Until every place on `name` is on a server that answers or refused:
    /// ask whether it answers, and when not, run its start command.
    fn wake(&self, name: &EndpointName) {
        loop {
            let hosting = self.0.host.hosting(name);
            let answered = match (&hosting, &self.0.host.reach(name)) {
                (Err(why), _) | (_, Err(why)) => Err(format!("{why} Nothing ran.")),
                (Ok(hosting), Ok((address, key))) => match self.0.host.answers(name, &address, &key) {
                    Ok(()) => Ok(()),
                    Err(why) => match &hosting.power {
                        None => Err(format!("On {}, {why} Nothing ran.", self.0.machine)),
                        Some(power) => self.start(name, &address, &key, &power.start),
                    },
                },
            };
            let hosting = hosting.unwrap_or_default();
            let now_ms = self.now();
            let mut lines = self.lines();
            let line = lines.entry(name.account_id()).or_default();
            match answered {
                Ok(()) => line.held.values_mut().for_each(|seat| *seat = Seat::Up),
                Err(why) => {
                    line.refuse(&why, now_ms, stops(&hosting));
                    line.seat(hosting.slots);
                }
            }
            self.0.moved.notify_all();
            if !line.unchecked() {
                line.waking = false;
                return;
            }
        }
    }

    /// Run `command` and ask `name` until it answers: why not, when the
    /// command failed first or its time ran out.
    fn start(&self, name: &EndpointName, address: &Address, key: &Withheld, command: &Command) -> Result<(), String> {
        let machine = &self.0.machine;
        self.mark_waking(name);
        let started_ms = self.now();
        let mut started = self.0.host.start(name, command).map_err(|error| {
            format!("{name} did not start on {machine}: `{command}` could not run: {error}. Nothing ran.")
        })?;
        let mut running = true;
        loop {
            if self.0.host.answers(name, address, key).is_ok() {
                return Ok(());
            }
            if running {
                match started.ended() {
                    Some(Ended { code: Some(0), .. }) => running = false,
                    Some(Ended { code, last }) => {
                        let code = code.map_or("a signal".to_owned(), |code| code.to_string());
                        let said = if last.is_empty() { String::new() } else { format!(": {last}") };
                        return Err(format!(
                            "{name} did not start on {machine}: `{command}` ended with {code}{said}. Nothing ran."
                        ));
                    }
                    None => {}
                }
            }
            if self.now() - started_ms >= WAKE_MINUTES * 60_000 {
                return Err(format!(
                    "{name} did not answer on {machine} within {WAKE_MINUTES} minutes of `{command}`. Nothing ran."
                ));
            }
            self.mark_waking(name);
            std::thread::sleep(self.0.poll);
        }
    }

    /// Each place taken on `name` and not yet on a server that answers
    /// waits on its wake.
    fn mark_waking(&self, name: &EndpointName) {
        let mut lines = self.lines();
        if let Some(line) = lines.get_mut(&name.account_id()) {
            for seat in line.held.values_mut().filter(|seat| **seat == Seat::Unchecked) {
                *seat = Seat::Waking;
            }
        }
        self.0.moved.notify_all();
    }

    fn stop(&self, name: &EndpointName, command: &Command) {
        if let Err(why) = self.0.host.stop(command) {
            ferrite_core::log!("server: the stop command of {name} failed: {why}");
        }
        let mut lines = self.lines();
        let line = lines.entry(name.account_id()).or_default();
        line.stopping = false;
        self.wake_if_due(name, line);
        self.0.moved.notify_all();
    }
}

fn stops(hosting: &Hosting) -> bool {
    hosting.power.as_ref().is_some_and(|power| power.stop.is_some())
}

fn spawn(name: &str, run: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(run) {
        ferrite_core::log!("server: {name} could not start: {error}");
    }
}

/// A place held by a Session here, given back when it is dropped.
pub(crate) struct Place {
    places: Places,
    name: EndpointName,
    holder: HolderId,
}

impl Place {
    /// Whether another waits for a place on its server.
    pub(crate) fn wanted(&self) -> bool {
        self.places.wanted(&self.name, &self.holder)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.places.give_back(&self.name, &self.holder);
    }
}

/// The servers this machine's accounts keep, and their commands run as
/// Settings commands are. A start command's output goes to
/// `<logs>/<name>.log`, written afresh each start, where a failure's last
/// line is read: never a pipe, which would break when this process ends
/// while the server it started runs on.
struct Hosted {
    held: Arc<Accounts>,
    logs: PathBuf,
}

impl Host for Hosted {
    fn hosting(&self, name: &EndpointName) -> Result<Hosting, String> {
        self.held.hosting(name)
    }

    fn reach(&self, name: &EndpointName) -> Result<(Address, Withheld), String> {
        self.held.reach(name)
    }

    fn answers(&self, name: &EndpointName, address: &Address, key: &Withheld) -> Result<(), String> {
        ferrite_engine::providers::endpoint::models(name, address, key).map(drop)
    }

    fn start(&self, name: &EndpointName, command: &Command) -> io::Result<Box<dyn Started>> {
        std::fs::create_dir_all(&self.logs)?;
        let log = self.logs.join(format!("{}.log", name.as_str()));
        let out = File::create(&log)?;
        let mut process = command.process();
        process.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            process.current_dir(home);
        }
        ferrite_core::spawn::detach(&mut process);
        let child = ferrite_core::spawn::spawn_detached(&mut process)?;
        Ok(Box::new(Running { child: Some(child), log }))
    }

    fn stop(&self, command: &Command) -> Result<(), String> {
        let output = ferrite_engine::providers::within(command.process(), STOP_DEADLINE)
            .map_err(|error| format!("`{command}` did not end: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let said = [output.stderr, output.stdout]
            .iter()
            .find_map(|bytes| last_line(&String::from_utf8_lossy(bytes)))
            .unwrap_or_default();
        Err(format!("`{command}` ended with {}: {said}", output.status))
    }
}

/// A start command's process and where its output goes.
struct Running {
    child: Option<Child>,
    log: PathBuf,
}

impl Started for Running {
    fn ended(&mut self) -> Option<Ended> {
        let status = self.child.as_mut()?.try_wait().ok()??;
        self.child = None;
        Some(Ended {
            code: status.code(),
            last: read_tail(&self.log).as_deref().and_then(last_line).unwrap_or_default(),
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Reaped whenever it ends, which is meant to be long after.
        if let Some(mut child) = self.child.take() {
            spawn("ferrite-endpoint-reap", move || drop(child.wait()));
        }
    }
}

fn read_tail(path: &std::path::Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn last_line(text: &str) -> Option<String> {
    text.lines().map(str::trim).rfind(|line| !line.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests;

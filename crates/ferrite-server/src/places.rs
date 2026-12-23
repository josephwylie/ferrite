//! Places on the self-hosted servers this machine is home to (ADR 0057).
//! A Session takes a place before its CLI starts and gives it back when it
//! ends. While every slot of the server is held it waits in line, oldest
//! first; holding one, it waits while the server is woken, if it does not
//! answer, by its start command, run once for all who wait on it and never
//! beside one still running. Once the last place is given back and no place
//! is taken for the server's idle minutes, it is rested: its stop command
//! runs, or Ferrite has it unload its models (ADR 0058), which it loads
//! again at its next request. A park that gives back the last place rests
//! it at once. Ferrite runs these commands and never owns the server they
//! start. Places, the line and what is known of the server's power live in
//! memory alone, timed by a monotonic clock; where the server stands toward
//! its rest is told windows (`standing`).

use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ferrite_core::endpoint::{Address, Command, EndpointName, GivenBack, Hosting};
use ferrite_core::protocol::Withheld;
use ferrite_core::spawn::NoConsoleWindow as _;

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
const WAKE: Duration = Duration::from_secs(WAKE_MINUTES * 60);
const WAKE_MINUTES: u64 = 10;
/// How long a stop command has to end.
const STOP_DEADLINE: Duration = Duration::from_secs(120);
/// How long an ask from another computer waits for its spot to move
/// before it is answered as it stands.
pub(crate) const ASK: Duration = Duration::from_secs(25);
/// How long a holder on another computer may go unheard, two of its asks,
/// before its place or spot is let go.
const SILENT: Duration = Duration::from_secs(2 * ASK.as_secs() + 10);
/// How often a server being woken is asked again whether it answers.
const POLL: Duration = Duration::from_secs(1);
/// How many times a server a Session runs on is asked whether it answers
/// before a new place on it is refused: it is never started beside them.
const BUSY_ASKS: u32 = 3;
/// How much of a start command's output its last line is looked for in,
/// and all that is kept of it once its server answers.
const TAIL: u64 = 64 * 1024;
/// How often start output no wake needs is let go.
const TRIM: Duration = Duration::from_secs(60);

/// What places ask of the world: how this machine hosts a server, whether
/// it answers, and running its commands.
pub(crate) trait Host: Send + Sync + 'static {
    /// How this machine hosts `name`, or why it is not its home.
    fn hosting(&self, name: &EndpointName) -> Result<Hosting, String>;
    /// When `name` was last added or changed, while this machine is its
    /// home: a rest told is of the server as it stood then.
    fn changed(&self, name: &EndpointName) -> Option<i64>;
    /// Where `name` listens and its key, or why not.
    fn reach(&self, name: &EndpointName) -> Result<(Address, Withheld), String>;
    /// Whether `name` answers when asked what it serves, or why not.
    fn answers(&self, name: &EndpointName, address: &Address, key: &Withheld) -> Result<(), String>;
    /// Start `command`, the start command of `name`, outliving this
    /// process.
    fn start(&self, name: &EndpointName, command: &Command) -> io::Result<Box<dyn Started>>;
    /// Run `command`, a stop command, to its end: why not, when it failed.
    fn stop(&self, command: &Command) -> Result<(), String>;
    /// Have `name`'s server unload its models, with its own key: why not,
    /// when it did not.
    fn unload(&self, name: &EndpointName) -> Result<(), String>;
    /// Let go of what each server's start command wrote, but where `needed`
    /// says that a wake may still read its last line. It waits for the disk.
    fn trim(&self, needed: &dyn Fn(&EndpointName) -> bool);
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

/// One who asks for a place. A Session here is numbered by this Server;
/// a holder on another computer is named by the Server that asks, and no
/// name it sends is ever one here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum HolderId {
    Here(u64),
    There(String),
}

/// The places on every server this machine is home to.
#[derive(Clone)]
pub(crate) struct Places(Arc<Shared>);

struct Shared {
    lines: Mutex<BTreeMap<EndpointName, Line>>,
    /// Told whenever any line moves.
    moved: Condvar,
    host: Box<dyn Host>,
    clock: Clock,
    /// This computer's name, as refusals give it.
    machine: String,
    poll: Duration,
    holders: AtomicU64,
    /// When start output was last let go.
    trimmed: Mutex<Option<Instant>>,
}

/// A monotonic clock: a step of the wall clock never moves a place.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// One server's places.
#[derive(Default)]
struct Line {
    waiting: VecDeque<HolderId>,
    held: BTreeMap<HolderId, Seat>,
    /// Refusals not yet read by whom they refuse, and when each was made.
    refused: BTreeMap<HolderId, (String, Instant)>,
    /// When each holder on another computer last asked.
    heard: BTreeMap<HolderId, Instant>,
    /// Holders on another computer that gave back their place, and when:
    /// an ask of theirs still under way never takes another.
    released: BTreeMap<HolderId, Instant>,
    power: Power,
    /// Its start command while it runs, from a wake that ended or not, and
    /// the command it is: never a second of it beside it.
    start: Option<(Command, Box<dyn Started>)>,
    /// A park left it unused while a wake ran: it is rested as the wake
    /// settles, unless a place was taken since.
    parked: bool,
}

/// What is known of a server's power.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Power {
    /// Nothing: not asked since this Server started, nor since a wake or
    /// a rest failed.
    #[default]
    Unknown,
    /// A wake runs: asking whether it answers, and starting it if not.
    Waking,
    /// It answered; `idle_since` when the last place was given back, with
    /// none taken since and a way to rest it.
    Up { idle_since: Option<Instant> },
    /// It is being rested, as it was due to be: its stop command runs, or
    /// it unloads.
    Stopping { due: Instant },
    /// It was rested, as it stood when last `changed`. Nothing else is
    /// known of it since, as for `Unknown`; once it is changed, removed or
    /// added again, windows are not told it was rested either.
    Rested { changed: Option<i64> },
}

/// Where a server this machine rests stands, as windows are told it
/// (`endpoint::Resting`), on the monotonic clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// A place on it is held or waited for.
    InUse,
    /// Unused: it is rested at this instant, unless a place is taken first.
    Due(Instant),
    Rested,
}

impl Standing {
    /// As windows are told it, `now` being `now_ms` on the wall clock.
    pub(crate) fn told(self, now: Instant, now_ms: i64) -> ferrite_core::endpoint::Resting {
        use ferrite_core::endpoint::Resting;
        match self {
            Standing::InUse => Resting::InUse,
            Standing::Due(at) => {
                let ahead = at.saturating_duration_since(now).as_millis() as i64 - now.saturating_duration_since(at).as_millis() as i64;
                Resting::Due { at_ms: now_ms + ahead }
            }
            Standing::Rested => Resting::Rested,
        }
    }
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
            self.parked = false;
            if let Power::Up { idle_since } = &mut self.power {
                *idle_since = None;
            }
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

    /// Let `holder` go; the last place given back on a server that answers
    /// and `stops` starts its idle time. Whether it held a place.
    fn leave(&mut self, holder: &HolderId, now: Instant, stops: bool) -> bool {
        self.waiting.retain(|waiting| waiting != holder);
        self.heard.remove(holder);
        let held = self.held.remove(holder).is_some();
        if held && self.idle() && stops {
            if let Power::Up { idle_since } = &mut self.power {
                *idle_since = Some(now);
            }
        }
        held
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

    fn up(&self) -> bool {
        self.held.values().any(|seat| *seat == Seat::Up)
    }

    /// Refuse every place not on a server that answers, and the `waiting`
    /// too when they waited on the same wake.
    fn refuse(&mut self, why: &str, waiting: bool, now: Instant) {
        let unchecked = self.held.iter().filter(|(_, seat)| **seat != Seat::Up).map(|(holder, _)| holder.clone());
        let mut refused: Vec<HolderId> = unchecked.collect();
        if waiting {
            refused.extend(self.waiting.drain(..));
        }
        for holder in refused {
            self.leave(&holder, now, false);
            self.refused.insert(holder, (why.to_owned(), now));
        }
    }

    /// Whether it ran `command` and that still runs. One that ended is let
    /// go, and so is another command, which an edit has since replaced.
    fn start_runs(&mut self, command: &Command) -> bool {
        let runs = self.start.as_mut().is_some_and(|(ran, start)| ran == command && start.ended().is_none());
        if !runs {
            self.start = None;
        }
        runs
    }
}

/// What came of asking a server whether it answers, and starting it.
enum Woken {
    Up,
    /// It did not answer while a Session ran on it: ask again.
    Busy,
    /// It did not answer while a Session ran on it, asked `BUSY_ASKS`
    /// times: the places not yet on it are refused with this, and those in
    /// line wait on. It is still up.
    Full(String),
    /// Refused with this, and those in line with it, who wait on the same
    /// wake.
    Refused(String),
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
            trimmed: Mutex::new(None),
        }))
    }

    fn lines(&self) -> MutexGuard<'_, BTreeMap<EndpointName, Line>> {
        self.0.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn now(&self) -> Instant {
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
        let holder = HolderId::Here(self.0.holders.fetch_add(1, Ordering::Relaxed));
        let mut last = None;
        loop {
            let spot = self.ask(name, &holder, false);
            match spot {
                Spot::Held { .. } => {
                    return Ok(Place {
                        places: self.clone(),
                        name: name.clone(),
                        holder,
                        why: GivenBack::Ended,
                    })
                }
                Spot::Refused(why) => return Err(why),
                Spot::Lost => return Err(format!("The place on {name} was given back. Nothing ran.")),
                _ if last.as_ref() != Some(&spot) => told(&spot),
                _ => {}
            }
            last = Some(spot);
            if cancelled.load(Ordering::Relaxed) {
                self.give_back(name, &holder, GivenBack::Ended);
                return Err(format!("The wait for {name} was cancelled. Nothing ran."));
            }
            let lines = self.lines();
            drop(self.0.moved.wait_timeout(lines, Duration::from_millis(100)));
        }
    }

    /// Where `holder`, on another computer, stands for a place on `name`,
    /// as `ask` says: answered once that is not `seen`, or `wait` passed.
    pub(crate) fn hold(&self, name: &EndpointName, holder: String, holding: bool, seen: Option<&Spot>, wait: Duration) -> Spot {
        let holder = HolderId::There(holder);
        let deadline = Instant::now() + wait;
        loop {
            let spot = self.ask(name, &holder, holding);
            let left = deadline.saturating_duration_since(Instant::now());
            if Some(&spot) != seen || matches!(spot, Spot::Lost | Spot::Refused(_)) || left.is_zero() {
                return spot;
            }
            let lines = self.lines();
            drop(self.0.moved.wait_timeout(lines, left.min(Duration::from_millis(100))));
        }
    }

    /// Where `holder` stands for a place on `name`, joining its line when
    /// it is in none. A holder on another computer that was told it holds
    /// a place (`holding`) and is not known here gets one back when one is
    /// free, and is otherwise told it lost it.
    fn ask(&self, name: &EndpointName, holder: &HolderId, holding: bool) -> Spot {
        let hosting = match self.0.host.hosting(name) {
            Ok(hosting) => hosting,
            Err(why) => {
                self.give_back(name, holder, GivenBack::Ended);
                return Spot::Refused(format!("{why} Nothing ran."));
            }
        };
        let now = self.now();
        let mut lines = self.lines();
        let line = lines.entry(name.clone()).or_default();
        if let Some((why, _)) = line.refused.remove(holder) {
            return Spot::Refused(why);
        }
        if line.released.contains_key(holder) {
            return Spot::Lost;
        }
        let known = line.spot(holder).is_some();
        if let HolderId::There(_) = holder {
            if holding && !known && !(line.room(hosting.slots) && line.waiting.is_empty()) {
                return Spot::Lost;
            }
            line.heard.insert(holder.clone(), now);
        }
        if !known {
            line.waiting.push_back(holder.clone());
        }
        line.seat(hosting.slots);
        self.wake_if_due(name, line);
        line.spot(holder).expect("in line")
    }

    /// Give back `holder`'s place on `name`, or its spot in line, as `why`
    /// says.
    pub(crate) fn give_back(&self, name: &EndpointName, holder: &HolderId, why: GivenBack) {
        self.leave(name, holder, false, why);
    }

    /// Give back the place, or spot, of `holder` on another computer, which
    /// asks for none again, as `why` says.
    pub(crate) fn release(&self, name: &EndpointName, holder: String, why: GivenBack) {
        self.leave(name, &HolderId::There(holder), true, why);
    }

    /// Let `holder` go. A park that gives back a place and leaves a server
    /// that answers unused, nobody holding or waiting, rests it now if its
    /// hosting rests it, or once the wake under way settles; any other way
    /// starts its idle minutes. A holder that no longer holds one, let go
    /// already, rests nothing.
    fn leave(&self, name: &EndpointName, holder: &HolderId, released: bool, why: GivenBack) {
        let hosting = self.0.host.hosting(name).unwrap_or_default();
        let now = self.now();
        let mut lines = self.lines();
        let line = lines.entry(name.clone()).or_default();
        if released {
            line.released.insert(holder.clone(), now);
        }
        line.refused.remove(holder);
        let held = line.leave(holder, now, rests(&hosting));
        line.seat(hosting.slots);
        self.wake_if_due(name, line);
        match Rest::of(&hosting) {
            Some((_, rest)) if why == GivenBack::Parked && held && line.idle() => match line.power {
                Power::Up { idle_since: Some(_) } => self.begin_rest(name, line, rest, now),
                Power::Waking => line.parked = true,
                _ => {}
            },
            _ => {}
        }
        self.0.moved.notify_all();
    }

    /// Whether another waits for a place on `name`, which `holder` holds.
    pub(crate) fn wanted(&self, name: &EndpointName, holder: &HolderId) -> bool {
        let lines = self.lines();
        lines
            .get(name)
            .is_some_and(|line| line.held.contains_key(holder) && !line.waiting.is_empty())
    }

    /// Each pass of the pump: let go of each holder on another computer
    /// gone silent, rest each server idle its minutes, and let go of start
    /// output no wake needs. How a server is hosted is read with no line
    /// held: another thread may hold the accounts across a credential
    /// store's answer.
    pub(crate) fn rest(&self) {
        let now = self.now();
        let due: Vec<EndpointName> = {
            let mut lines = self.lines();
            let gone = |at: &Instant| now.saturating_duration_since(*at) >= SILENT;
            lines
                .iter_mut()
                .filter_map(|(name, line)| {
                    line.released.retain(|_, at| !gone(at));
                    line.refused.retain(|_, (_, at)| !gone(at));
                    let idle = matches!(line.power, Power::Up { idle_since: Some(_) });
                    (idle || line.heard.values().any(gone)).then(|| name.clone())
                })
                .collect()
        };
        for name in due {
            let hosting = self.0.host.hosting(&name).unwrap_or_default();
            let mut lines = self.lines();
            let Some(line) = lines.get_mut(&name) else {
                continue;
            };
            let silent: Vec<HolderId> = line
                .heard
                .iter()
                .filter(|(_, heard)| now.saturating_duration_since(**heard) >= SILENT)
                .map(|(holder, _)| holder.clone())
                .collect();
            for holder in &silent {
                line.leave(holder, now, rests(&hosting));
            }
            if !silent.is_empty() {
                line.seat(hosting.slots);
                self.wake_if_due(&name, line);
                self.0.moved.notify_all();
            }
            let Power::Up { idle_since: Some(since) } = line.power else {
                continue;
            };
            let Some((idle_minutes, rest)) = Rest::of(&hosting) else {
                // Removed, or no longer rested: nothing idles it.
                line.power = Power::Up { idle_since: None };
                continue;
            };
            let due = since + minutes(idle_minutes);
            if line.idle() && now >= due {
                self.begin_rest(&name, line, rest, due);
            }
        }
        self.trim(now);
    }

    /// Where each server whose places were asked for since this Server
    /// started, and that its hosting rests, stands toward its rest, when
    /// that is known. How a server is hosted is read with no line held, as
    /// `rest` reads it, for each line that may stand: its idle minutes say
    /// when it is due, and whether it is changed since it was rested.
    pub(crate) fn standing(&self) -> BTreeMap<EndpointName, Standing> {
        let standing: Vec<EndpointName> = self
            .lines()
            .iter()
            .filter(|(_, line)| !line.idle() || !matches!(line.power, Power::Unknown | Power::Up { idle_since: None }))
            .map(|(name, _)| name.clone())
            .collect();
        let rests: BTreeMap<EndpointName, (NonZeroU32, Option<i64>)> = standing
            .into_iter()
            .filter_map(|name| {
                let (idle_minutes, _) = Rest::of(&self.0.host.hosting(&name).ok()?)?;
                let changed = self.0.host.changed(&name);
                Some((name, (idle_minutes, changed)))
            })
            .collect();
        self.lines()
            .iter()
            .filter_map(|(name, line)| {
                // A server nothing rests stands nowhere, held or not.
                let (idle_minutes, changed) = *rests.get(name)?;
                let standing = match line.power {
                    _ if !line.idle() => Standing::InUse,
                    Power::Waking => Standing::InUse,
                    Power::Up { idle_since: Some(since) } => Standing::Due(since + minutes(idle_minutes)),
                    Power::Stopping { due } => Standing::Due(due),
                    Power::Rested { changed: rested } if rested == changed => Standing::Rested,
                    Power::Rested { .. } | Power::Up { idle_since: None } | Power::Unknown => return None,
                };
                Some((name.clone(), standing))
            })
            .collect()
    }

    /// Let go of start output, once each `TRIM`, but that of a server whose
    /// wake may still read its last line.
    fn trim(&self, now: Instant) {
        {
            let mut trimmed = self.0.trimmed.lock().unwrap_or_else(PoisonError::into_inner);
            if trimmed.is_some_and(|at| now.saturating_duration_since(at) < TRIM) {
                return;
            }
            *trimmed = Some(now);
        }
        let places = self.clone();
        std::thread::spawn(move || {
            places.0.host.trim(&|name| {
                places.lines().get(name).is_some_and(|line| match line.power {
                    Power::Up { .. } => false,
                    Power::Waking => true,
                    Power::Unknown | Power::Stopping { .. } | Power::Rested { .. } => line.start.is_some(),
                })
            });
        });
    }

    /// Start a thread that wakes `name`'s server for the places taken on
    /// it, unless one does or its stop command runs.
    fn wake_if_due(&self, name: &EndpointName, line: &mut Line) {
        if !line.unchecked() || matches!(line.power, Power::Waking | Power::Stopping { .. }) {
            return;
        }
        let (places, woken) = (self.clone(), name.clone());
        if spawn("ferrite-endpoint-wake", move || places.wake(&woken)) {
            line.power = Power::Waking;
        }
    }

    /// Until every place on `name` is on a server that answers or refused:
    /// ask whether it answers, and when not, run its start command.
    fn wake(&self, name: &EndpointName) {
        let _settled = Settled { places: self, name };
        let mut busy = 0;
        loop {
            let (woken, hosting) = self.woken(name, &mut busy);
            let now = self.now();
            let mut lines = self.lines();
            let line = lines.entry(name.clone()).or_default();
            match &woken {
                Woken::Up => line.held.values_mut().for_each(|seat| *seat = Seat::Up),
                Woken::Busy => {}
                Woken::Full(why) => {
                    line.refuse(why, false, now);
                    line.seat(hosting.slots);
                }
                Woken::Refused(why) => {
                    line.refuse(why, true, now);
                    line.seat(hosting.slots);
                }
            }
            self.0.moved.notify_all();
            if !line.unchecked() {
                // A server busy with a Session is up, though that Session
                // has since ended: its stop command runs once it idles.
                line.power = match line.up() || matches!(woken, Woken::Up | Woken::Full(_)) {
                    true => Power::Up {
                        idle_since: (line.idle() && rests(&hosting)).then_some(now),
                    },
                    false => Power::Unknown,
                };
                let parked = std::mem::take(&mut line.parked);
                match Rest::of(&hosting) {
                    Some((_, rest)) if parked && matches!(line.power, Power::Up { idle_since: Some(_) }) => {
                        self.begin_rest(name, line, rest, now)
                    }
                    _ => {}
                }
                return;
            }
            drop(lines);
            if matches!(woken, Woken::Busy) {
                std::thread::sleep(self.0.poll);
            }
        }
    }

    /// Ask `name` whether it answers, and start it when it does not and no
    /// Session ran on it as it was asked; `busy` counts the asks made while
    /// one did.
    fn woken(&self, name: &EndpointName, busy: &mut u32) -> (Woken, Hosting) {
        let (hosting, (address, key)) = match (self.0.host.hosting(name), self.0.host.reach(name)) {
            (Ok(hosting), Ok(reach)) => (hosting, reach),
            (Err(why), _) | (_, Err(why)) => return (Woken::Refused(format!("{why} Nothing ran.")), Hosting::default()),
        };
        let running = self.lines().get(name).is_some_and(Line::up);
        let Err(why) = self.0.host.answers(name, &address, &key) else {
            return (Woken::Up, hosting);
        };
        let unanswered = format!("On {}, {why} Nothing ran.", self.0.machine);
        let woken = if running {
            *busy += 1;
            match *busy < BUSY_ASKS {
                true => Woken::Busy,
                false => Woken::Full(unanswered),
            }
        } else {
            // A server Ferrite unloads is never started: it loads again
            // when asked, so one that does not answer is down.
            match hosting.start() {
                None => Woken::Refused(unanswered),
                Some(start) => match self.start(name, &address, &key, start) {
                    Ok(()) => Woken::Up,
                    Err(why) => Woken::Refused(why),
                },
            }
        };
        (woken, hosting)
    }

    /// Run `command`, unless the one run before still runs, and ask `name`
    /// until it answers: why not, when the command failed first or its time
    /// ran out.
    fn start(&self, name: &EndpointName, address: &Address, key: &Withheld, command: &Command) -> Result<(), String> {
        let machine = &self.0.machine;
        let began = self.now();
        self.mark_waking(name);
        if !self.lines().entry(name.clone()).or_default().start_runs(command) {
            let started = self.0.host.start(name, command).map_err(|error| {
                format!("{name} did not start on {machine}: `{command}` could not run: {error}. Nothing ran.")
            })?;
            self.lines().entry(name.clone()).or_default().start = Some((command.clone(), started));
        }
        loop {
            if self.0.host.answers(name, address, key).is_ok() {
                return Ok(());
            }
            let ended = {
                let mut lines = self.lines();
                let line = lines.entry(name.clone()).or_default();
                let ended = line.start.as_mut().and_then(|(_, start)| start.ended());
                if ended.is_some() {
                    line.start = None;
                }
                ended
            };
            if let Some(Ended { code, last }) = ended.filter(|ended| ended.code != Some(0)) {
                let code = code.map_or("a signal".to_owned(), |code| code.to_string());
                let said = if last.is_empty() { String::new() } else { format!(": {last}") };
                return Err(format!(
                    "{name} did not start on {machine}: `{command}` ended with {code}{said}. Nothing ran."
                ));
            }
            if self.now().saturating_duration_since(began) >= WAKE {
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
        if let Some(line) = lines.get_mut(name) {
            for seat in line.held.values_mut().filter(|seat| **seat == Seat::Unchecked) {
                *seat = Seat::Waking;
            }
        }
        self.0.moved.notify_all();
    }

    /// Start a thread that rests `name` as `rest` says, its rest told due
    /// at `due` while it runs.
    fn begin_rest(&self, name: &EndpointName, line: &mut Line, rest: Rest, due: Instant) {
        let (places, rested) = (self.clone(), name.clone());
        if spawn("ferrite-endpoint-stop", move || places.stop(&rested, &rest)) {
            line.power = Power::Stopping { due };
        }
    }

    /// Rest `name` as `rest` says. Nothing else is known of it after, so
    /// it is rested again only once a place has been taken on it since.
    fn stop(&self, name: &EndpointName, rest: &Rest) {
        let _settled = Settled { places: self, name };
        let changed = self.0.host.changed(name);
        let rested = match rest {
            Rest::Stop(command) => self.0.host.stop(command).map_err(|why| format!("the stop command of {name} failed: {why}")),
            Rest::Unload => self.0.host.unload(name),
        };
        if let Err(why) = &rested {
            ferrite_core::log!("server: {why}");
        }
        let mut lines = self.lines();
        let line = lines.entry(name.clone()).or_default();
        line.power = match rested {
            Ok(()) => Power::Rested { changed },
            Err(_) => Power::Unknown,
        };
        self.wake_if_due(name, line);
        self.0.moved.notify_all();
    }
}

/// Settles the line of a wake or a stop that failed on its way: nothing is
/// known of its server, and every place it woke for is refused, so no
/// later place waits on it for good.
struct Settled<'a> {
    places: &'a Places,
    name: &'a EndpointName,
}

impl Drop for Settled<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let (places, name) = (self.places, self.name);
        let why = format!("{name} could not be woken on {}: Ferrite failed as it tried. Nothing ran.", places.0.machine);
        let mut lines = places.lines();
        let line = lines.entry(name.clone()).or_default();
        line.power = Power::Unknown;
        line.refuse(&why, true, places.now());
        places.0.moved.notify_all();
    }
}

/// How an idle server is rested.
enum Rest {
    Stop(Command),
    Unload,
}

impl Rest {
    /// How `hosting` rests its server, and after how many idle minutes:
    /// none when nothing does.
    fn of(hosting: &Hosting) -> Option<(NonZeroU32, Rest)> {
        match hosting.power.as_ref()? {
            ferrite_core::endpoint::Power::Unload { idle_minutes } => Some((*idle_minutes, Rest::Unload)),
            ferrite_core::endpoint::Power::Commands { stop, .. } => stop.as_ref().map(|stop| (stop.idle_minutes, Rest::Stop(stop.command.clone()))),
        }
    }
}

fn rests(hosting: &Hosting) -> bool {
    Rest::of(hosting).is_some()
}

fn minutes(count: NonZeroU32) -> Duration {
    Duration::from_secs(u64::from(count.get()) * 60)
}

/// Run `run` on a thread called `name`: whether it started.
fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    match std::thread::Builder::new().name(name.into()).spawn(run) {
        Ok(_) => true,
        Err(error) => {
            ferrite_core::log!("server: {name} could not start: {error}");
            false
        }
    }
}

/// A place held by a Session here, given back when it is dropped.
pub(crate) struct Place {
    places: Places,
    name: EndpointName,
    holder: HolderId,
    /// Why it is given back once dropped.
    why: GivenBack,
}

impl Place {
    /// Whether another waits for a place on its server.
    pub(crate) fn wanted(&self) -> bool {
        self.places.wanted(&self.name, &self.holder)
    }

    /// Give it back now, as `why` says.
    pub(crate) fn give_back(mut self, why: GivenBack) {
        self.why = why;
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.places.give_back(&self.name, &self.holder, self.why);
    }
}

/// The servers this machine's accounts keep, and their commands run as
/// Settings commands are, from the home directory with no console window.
/// A start command's output is appended to `<logs>/<name>.log`, emptied
/// each start, where a failure's last line is read: never a pipe, which
/// would break when this process ends while the server it started runs on.
/// Appended, it can be let go of while the server writes on.
struct Hosted {
    held: Arc<Accounts>,
    logs: PathBuf,
}

impl Hosted {
    fn log(&self, name: &EndpointName) -> PathBuf {
        self.logs.join(format!("{}.log", name.as_str()))
    }

    /// Where a start command of `name` writes: its log, emptied.
    fn output(&self, name: &EndpointName) -> io::Result<File> {
        ferrite_core::disk::pump::waits();
        std::fs::create_dir_all(&self.logs)?;
        let log = self.log(name);
        // Emptied through a handle of its own: one that only appends may
        // not cut its file.
        File::create(&log)?;
        OpenOptions::new().append(true).open(log)
    }
}

impl Host for Hosted {
    fn hosting(&self, name: &EndpointName) -> Result<Hosting, String> {
        self.held.hosting(name)
    }

    fn changed(&self, name: &EndpointName) -> Option<i64> {
        self.held.changed(name)
    }

    fn reach(&self, name: &EndpointName) -> Result<(Address, Withheld), String> {
        self.held.reach(name)
    }

    fn answers(&self, name: &EndpointName, address: &Address, key: &Withheld) -> Result<(), String> {
        ferrite_engine::providers::endpoint::models(name, address, key)
            .map(drop)
            .map_err(String::from)
    }

    fn start(&self, name: &EndpointName, command: &Command) -> io::Result<Box<dyn Started>> {
        let out = self.output(name)?;
        let mut process = homed(command);
        process.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
        ferrite_core::spawn::detach(&mut process);
        let child = ferrite_core::spawn::spawn_detached(&mut process)?;
        Ok(Box::new(Running {
            child: Some(child),
            log: self.log(name),
        }))
    }

    fn stop(&self, command: &Command) -> Result<(), String> {
        let output = ferrite_engine::providers::within(homed(command), STOP_DEADLINE)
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

    fn unload(&self, name: &EndpointName) -> Result<(), String> {
        let (address, key) = self.held.reach(name)?;
        let kind = self
            .held
            .kind(name)
            .ok_or_else(|| format!("{name} never said what server it is, so Ferrite cannot have it unload its models"))?;
        ferrite_engine::providers::endpoint::unload(name, &address, kind, &key)
    }

    fn trim(&self, needed: &dyn Fn(&EndpointName) -> bool) {
        ferrite_core::disk::asks();
        let Ok(logs) = std::fs::read_dir(&self.logs) else {
            return;
        };
        for log in logs.flatten() {
            let path = log.path();
            let named = path.file_stem().and_then(|stem| EndpointName::parse(&stem.to_string_lossy()).ok());
            let Some(name) = named else {
                continue;
            };
            if log.metadata().is_ok_and(|kept| kept.len() > TAIL) && !needed(&name) {
                if let Err(error) = OpenOptions::new().write(true).open(&path).and_then(|log| log.set_len(0)) {
                    ferrite_core::log!("server: the start output of {name} could not be let go: {error}");
                }
            }
        }
    }
}

/// `command` run as the home's own: from its home directory, with no
/// console window.
fn homed(command: &Command) -> std::process::Command {
    let mut process = command.process();
    process.no_console_window();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        process.current_dir(home);
    }
    process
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
    ferrite_core::disk::pump::waits();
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

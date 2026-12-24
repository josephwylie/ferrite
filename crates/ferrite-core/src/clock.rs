//! The one clock behind every time Ferrite shows: a prompt's send time, a
//! turn's completion stamp and elapsed, a running call's live counter, a
//! notification's age.
//!
//! Live it is the system clock. A visual-reference scene or a test installs
//! a [`Fixture`] — a process-global override, so every thread reads the same
//! frozen, steppable time — and the transcript then reads `7:18 pm` and `12s`
//! on every run. Dropping the fixture restores the system clock. A test that
//! shares its process with others freezes its own thread instead
//! ([`ThreadFixture`]), leaving every other test on the system clock.
//!
//! Replay never reads this clock: what a log says was observed (a stored
//! `completed_at`, a stored `sent_at`) is what is drawn, and an older log that
//! never stored one draws nothing rather than a fresh guess.

use std::cell::RefCell;
use std::marker::PhantomData;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local};

/// The installed override: a wall time and the monotonic instant captured
/// with it, both moved together by `offset`.
struct Override {
    origin_local: DateTime<Local>,
    origin_instant: Instant,
    offset: Duration,
}

impl Override {
    /// Frozen at `at` until moved.
    fn at(at: DateTime<Local>) -> Override {
        Override {
            origin_local: at,
            origin_instant: Instant::now(),
            offset: Duration::ZERO,
        }
    }

    fn now(&self) -> DateTime<Local> {
        self.origin_local + chrono::Duration::from_std(self.offset).unwrap_or_default()
    }

    fn instant(&self) -> Instant {
        self.origin_instant + self.offset
    }
}

static OVERRIDE: Mutex<Option<Override>> = Mutex::new(None);

thread_local! {
    /// This thread's own override, ahead of the process's.
    static HERE: RefCell<Option<Override>> = const { RefCell::new(None) };
}

fn installed() -> MutexGuard<'static, Option<Override>> {
    OVERRIDE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `read` of the override this thread sees: its own, else the process's.
fn fixed<T>(read: impl Fn(&Override) -> T) -> Option<T> {
    HERE.with(|here| here.borrow().as_ref().map(&read))
        .or_else(|| installed().as_ref().map(read))
}

/// The local wall time now: the fixture's, when one is installed.
pub fn now() -> DateTime<Local> {
    fixed(Override::now).unwrap_or_else(Local::now)
}

/// A monotonic instant now, for elapsed spans (a turn's clock, a running
/// call's counter). Under a fixture it is the instant captured at install,
/// moved by everything the fixture advanced since.
pub fn instant() -> Instant {
    fixed(Override::instant).unwrap_or_else(Instant::now)
}

/// The wall time now as a `SystemTime`, for ages (`2 min ago`).
pub fn system_time() -> SystemTime {
    fixed(|fixed| SystemTime::from(fixed.now())).unwrap_or_else(SystemTime::now)
}

/// Wall time `at` (a stamp another process wrote: a Delegate's start) as
/// an instant, so a live counter counts from it as from an `instant()`.
/// The same `at` reads the same each time: it is measured from one pair of
/// readings taken together, not from two fresh ones.
pub fn instant_at(at: SystemTime) -> Instant {
    instant_from(anchor(), at)
}

/// A monotonic instant and the wall time read with it: the fixture's now,
/// else one pair taken once.
fn anchor() -> (Instant, SystemTime) {
    static ANCHOR: OnceLock<(Instant, SystemTime)> = OnceLock::new();
    fixed(|fixed| (fixed.instant(), SystemTime::from(fixed.now())))
        .unwrap_or_else(|| *ANCHOR.get_or_init(|| (Instant::now(), SystemTime::now())))
}

/// A monotonic instant and the wall time read with it now: the fixture's,
/// else the system's.
fn pair() -> (Instant, SystemTime) {
    fixed(|fixed| (fixed.instant(), SystemTime::from(fixed.now())))
        .unwrap_or_else(|| (Instant::now(), SystemTime::now()))
}

/// Wall time `at` as an instant, measured from `instant` and `wall` read
/// together.
fn instant_from((instant, wall): (Instant, SystemTime), at: SystemTime) -> Instant {
    match wall.duration_since(at) {
        Ok(ago) => instant.checked_sub(ago).unwrap_or(instant),
        Err(ahead) => instant + ahead.duration(),
    }
}

/// The wall time an instant `at` stands for: `instant_from` the other way.
fn wall_from((instant, wall): (Instant, SystemTime), at: Instant) -> SystemTime {
    match instant.checked_duration_since(at) {
        Some(ago) => wall.checked_sub(ago).unwrap_or(SystemTime::UNIX_EPOCH),
        None => wall + at.duration_since(instant),
    }
}

/// A time held in what one computer hands another. Between them it is
/// milliseconds since the Server's boot, as every time on their link is, so
/// it reads as long ago on each however far apart their clocks are.
pub enum Moment<'a> {
    Instant(&'a mut Instant),
    Wall(&'a mut SystemTime),
}

impl Moment<'_> {
    pub fn since(&self, boot: Instant) -> i64 {
        let at = match self {
            Self::Instant(at) => **at,
            Self::Wall(at) => instant_from(pair(), **at),
        };
        // To the nearest: one on the boot's own milliseconds is that one.
        let ms = |span: std::time::Duration| (span.as_secs_f64() * 1000.0).round() as i64;
        match at.checked_duration_since(boot) {
            Some(after) => ms(after),
            None => -ms(boot.duration_since(at)),
        }
    }

    pub fn set(self, ms: i64, boot: Instant) {
        let span = std::time::Duration::from_millis(ms.unsigned_abs());
        let set = if ms < 0 { boot.checked_sub(span).unwrap_or(boot) } else { boot + span };
        match self {
            Self::Instant(at) => *at = set,
            Self::Wall(at) => *at = wall_from(pair(), set),
        }
    }
}

/// An instant of this clock carried to another process as the wall time
/// it stands for, and read there on that process's clock: how a restart's
/// hand-off holds a running clock (`#[serde(with = "clock::carried")]`).
/// Each side measures from both clocks read as it converts, so what
/// crosses is each instant's age. A pair read earlier would be off by as
/// long as the machine has slept since: its wall clock ran on through the
/// sleep, its monotonic one did not.
pub mod carried {
    use std::time::{Instant, SystemTime};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(at: &Instant, serializer: S) -> Result<S::Ok, S::Error> {
        super::wall_from(super::pair(), *at).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Instant, D::Error> {
        let at = SystemTime::deserialize(deserializer)?;
        Ok(super::instant_from(super::pair(), at))
    }

    /// The same, for one that may not be running.
    pub mod option {
        use std::time::{Instant, SystemTime};

        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        pub fn serialize<S: Serializer>(
            at: &Option<Instant>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            let pair = super::super::pair();
            at.map(|at| super::super::wall_from(pair, at)).serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Instant>, D::Error> {
            let at = Option::<SystemTime>::deserialize(deserializer)?;
            Ok(at.map(|at| super::super::instant_from(super::super::pair(), at)))
        }
    }
}

/// A forge's RFC 3339 stamp (`2026-10-21T01:25:30Z`) as a wall time, for
/// its age; `None` when malformed, so no age is invented.
pub fn parse_stamp(stamp: &str) -> Option<SystemTime> {
    DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(SystemTime::from)
}

/// A wall time as every stamp prints it: `7:31 pm`.
pub fn label(at: DateTime<Local>) -> String {
    at.format("%-I:%M %P").to_string()
}

/// The wall time now as a stored stamp (RFC 3339 with its offset,
/// `2026-11-04T19:18:02+11:00`): what a prompt's `sent_at` and a turn's
/// `completed_at` keep, so the transcript can say how long ago they were.
pub fn now_stamp() -> String {
    now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// [`now_stamp`] to the millisecond: a subagent's `completed_at`, the end
/// its card measures it to, which whole seconds would misplace.
pub fn now_stamp_ms() -> String {
    now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}

/// A Unix time, in seconds, as an RFC 3339 stamp in UTC
/// (`2027-02-20T10:00:00Z`), as T3 Code says a link's `expiresAt`.
pub fn utc_stamp(secs: u64) -> Option<String> {
    let at = DateTime::from_timestamp(i64::try_from(secs).ok()?, 0)?;
    Some(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// A stored stamp ([`now_stamp`]) as a local wall time; `None` for one
/// written before stamps were kept (`7:18 pm`), which reads as it was.
pub fn parse_local(stamp: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|at| at.with_timezone(&Local))
}

/// A day as a long thread's date divider names it: `Wednesday 4 November`,
/// with its year when it is another year's.
pub fn day_heading(at: DateTime<Local>, now: DateTime<Local>) -> String {
    use chrono::Datelike;
    if at.year() == now.year() {
        at.format("%A %-d %B").to_string()
    } else {
        at.format("%A %-d %B %Y").to_string()
    }
}

/// [`now_stamp`] cut to its minute: what a transcript row's time shows, so
/// a log keeps one clock line per minute it was busy.
pub fn minute_stamp() -> String {
    use chrono::Timelike;
    let now = now();
    now.with_second(0)
        .unwrap_or(now)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// A transcript row's time as T3 Code words it (`formatChatTimestamp`):
/// `8:01 pm` today, `yesterday at 8:01 pm`, `11/9 8:01 pm` before that,
/// and `11/9/2025 8:01 pm` in another year.
pub fn day_aware_label(at: DateTime<Local>, now: DateTime<Local>) -> String {
    use chrono::Datelike;
    match (now.date_naive() - at.date_naive()).num_days() {
        0 => label(at),
        1 => format!("yesterday at {}", label(at)),
        _ if at.year() == now.year() => format!("{} {}", at.format("%-m/%-d"), label(at)),
        _ => format!("{} {}", at.format("%-m/%-d/%Y"), label(at)),
    }
}

/// The tooltip over [`day_aware_label`] (T3's
/// `formatChatTimestampTooltip`): `8:01 pm, 9th November 2026`.
pub fn day_aware_tooltip(at: DateTime<Local>) -> String {
    use chrono::Datelike;
    let day = at.day();
    let suffix = match (day % 10, day % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{}, {day}{suffix} {}", label(at), at.format("%B %Y"))
}

/// The day `at` fell on, for a list grouped by day (the bell's): how many
/// days before `now` it was and its heading, `Today`, `Yesterday`, else the
/// weekday. A time after `now` (clocks disagree) counts as today. `None`
/// past the last six days, which no heading names.
pub fn recent_day(at: SystemTime, now: SystemTime) -> Option<(u32, String)> {
    let at = DateTime::<Local>::from(at).date_naive();
    let ago = (DateTime::<Local>::from(now).date_naive() - at).num_days();
    let ago = ago.max(0);
    let heading = match ago {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        2..=6 => at.format("%A").to_string(),
        _ => return None,
    };
    Some((ago as u32, heading))
}

/// A wall time ahead of `now`, as a reset reads one: the stamp alone on
/// the same day (`3:30 pm`), after its weekday within a week (`Tue 3:30
/// pm`), else after its date (`19 Jan 3:30 pm`).
pub fn day_label(at: SystemTime, now: SystemTime) -> String {
    let at = DateTime::<Local>::from(at);
    match (at.date_naive() - DateTime::<Local>::from(now).date_naive()).num_days() {
        0 => label(at),
        8.. => format!("{} {}", at.format("%-d %b"), label(at)),
        _ => format!("{} {}", at.format("%a"), label(at)),
    }
}

/// The wall time now, as a stamp prints it.
pub fn now_label() -> String {
    label(now())
}

/// How far a Server's wall clock runs ahead of this computer's, read at
/// its `welcome` (T3 Code's `recordServerClock`): a time the Server
/// stamped reads on this computer's clock through [`ServerClock::local_ms`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerClock {
    ahead_ms: i64,
}

impl ServerClock {
    /// The Server stamped `server_ms` between this side's `requested_ms`
    /// and `received_ms`, so the offset lies within that window. The one
    /// nearest 0 is kept, so clocks that agree read as 0 rather than shift
    /// every time by the network's latency; a Server that sends no time
    /// reads as agreeing.
    pub fn sampled(server_ms: Option<i64>, requested_ms: i64, received_ms: i64) -> Self {
        let ahead_ms = match server_ms {
            Some(server) if server > received_ms => server.saturating_sub(received_ms),
            Some(server) if server < requested_ms => server.saturating_sub(requested_ms),
            _ => 0,
        };
        Self { ahead_ms }
    }

    /// `server_ms`, milliseconds since the epoch on the Server's clock, on
    /// this computer's.
    pub fn local_ms(self, server_ms: i64) -> i64 {
        server_ms.saturating_sub(self.ahead_ms)
    }
}

/// A frozen, steppable clock for scenes and tests. Only one is installed at
/// a time; dropping it restores the system clock.
#[must_use = "the fixture holds the clock only while it lives"]
pub struct Fixture {
    _held: (),
}

impl Fixture {
    /// Freeze the clock at `at`.
    pub fn install(at: DateTime<Local>) -> Fixture {
        *installed() = Some(Override::at(at));
        Fixture { _held: () }
    }

    /// Move the clock to `at`. Monotonic spans move with it; a time before
    /// the current one re-anchors the wall clock without moving instants
    /// backwards.
    pub fn set(&self, at: DateTime<Local>) {
        if let Some(fixed) = installed().as_mut() {
            match (at - fixed.origin_local).to_std() {
                Ok(delta) if delta >= fixed.offset => fixed.offset = delta,
                _ => {
                    fixed.origin_instant += fixed.offset;
                    fixed.origin_local = at;
                    fixed.offset = Duration::ZERO;
                }
            }
        }
    }

    /// Step the clock forward by `by`.
    pub fn advance(&self, by: Duration) {
        if let Some(fixed) = installed().as_mut() {
            fixed.offset += by;
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        *installed() = None;
    }
}

/// A clock frozen for the installing thread alone: a test that counts what
/// the clock redraws reads one time however long the machine takes, while
/// the tests beside it keep theirs. Every other thread reads on unaffected.
#[must_use = "the fixture holds the clock only while it lives"]
pub struct ThreadFixture {
    /// Dropped on the thread it froze.
    _here: PhantomData<*const ()>,
}

impl ThreadFixture {
    /// Freeze this thread's clock at `at`.
    pub fn install(at: DateTime<Local>) -> ThreadFixture {
        HERE.with(|here| *here.borrow_mut() = Some(Override::at(at)));
        ThreadFixture { _here: PhantomData }
    }

    /// Step this thread's clock forward by `by`.
    pub fn advance(&self, by: Duration) {
        self.turn_to(self.elapsed() + by);
    }

    /// How far this thread's clock stepped so far.
    pub fn elapsed(&self) -> Duration {
        HERE.with(|here| here.borrow().as_ref().map_or(Duration::ZERO, |it| it.offset))
    }

    /// Have this thread's clock read what it did after `elapsed`.
    pub fn turn_to(&self, elapsed: Duration) {
        HERE.with(|here| {
            if let Some(fixed) = here.borrow_mut().as_mut() {
                fixed.offset = elapsed;
            }
        });
    }
}

impl Drop for ThreadFixture {
    fn drop(&mut self) {
        HERE.with(|here| *here.borrow_mut() = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn a_row_time_names_its_day_once_it_is_not_today() {
        let at = |year: i32, month: u32, day: u32| {
            Local
                .with_ymd_and_hms(year, month, day, 20, 1, 0)
                .single()
                .expect("an unambiguous local time")
        };
        let now = at(2026, 11, 10) + chrono::Duration::hours(2);
        assert_eq!(day_aware_label(at(2026, 11, 10), now), "8:01 pm");
        assert_eq!(day_aware_label(at(2026, 11, 9), now), "yesterday at 8:01 pm");
        assert_eq!(day_aware_label(at(2026, 11, 2), now), "11/2 8:01 pm");
        assert_eq!(day_aware_label(at(2025, 11, 9), now), "11/9/2025 8:01 pm");
        assert_eq!(day_aware_tooltip(at(2026, 11, 9)), "8:01 pm, 9th November 2026");
        assert_eq!(day_aware_tooltip(at(2026, 11, 1)), "8:01 pm, 1st November 2026");
        assert_eq!(day_aware_tooltip(at(2026, 11, 12)), "8:01 pm, 12th November 2026");
        assert_eq!(day_aware_tooltip(at(2026, 11, 23)), "8:01 pm, 23rd November 2026");
    }

    #[test]
    fn recent_days_are_named_for_six_days_and_no_further() {
        let at = |day: u32| {
            SystemTime::from(Local.with_ymd_and_hms(2026, 11, day, 9, 0, 0).unwrap())
        };
        let now = at(11);
        assert_eq!(recent_day(at(11), now), Some((0, "Today".into())));
        assert_eq!(recent_day(at(12), now), Some((0, "Today".into())), "a clock ahead");
        assert_eq!(recent_day(at(10), now), Some((1, "Yesterday".into())));
        assert_eq!(recent_day(at(9), now), Some((2, "Monday".into())));
        assert_eq!(recent_day(at(5), now), Some((6, "Thursday".into())));
        assert_eq!(recent_day(at(4), now), None);
    }

    #[test]
    fn a_fixture_freezes_and_steps_every_reading() {
        let at = Local
            .with_ymd_and_hms(2026, 10, 4, 19, 18, 0)
            .single()
            .expect("an unambiguous local time");
        let fixture = Fixture::install(at);
        let started = instant();
        assert_eq!(now_label(), "7:18 pm");
        fixture.advance(Duration::from_secs(12));
        assert_eq!(label(now()), "7:18 pm");
        assert_eq!(
            crate::progress::settled_duration_label(instant().saturating_duration_since(started)),
            "12s"
        );
        fixture.set(at + chrono::Duration::minutes(13));
        assert_eq!(now_label(), "7:31 pm");
        assert_eq!(
            instant().saturating_duration_since(started),
            Duration::from_secs(13 * 60)
        );
        let wall = system_time()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(wall, (at + chrono::Duration::minutes(13)).timestamp());
        drop(fixture);
        // Back on the system clock: it moves again.
        let before = instant();
        std::thread::sleep(Duration::from_millis(2));
        assert!(instant() > before);
    }

    #[test]
    fn a_day_label_names_the_weekday_past_today() {
        let at = |day, hour| {
            SystemTime::from(
                Local
                    .with_ymd_and_hms(2026, 11, day, hour, 30, 0)
                    .single()
                    .expect("an unambiguous local time"),
            )
        };
        // Tuesday 3 November 2026.
        assert_eq!(day_label(at(3, 15), at(3, 9)), "3:30 pm");
        assert_eq!(day_label(at(10, 3), at(3, 9)), "Tue 3:30 am");
        assert_eq!(day_label(at(29, 3), at(3, 9)), "29 Nov 3:30 am", "a month's window");
    }

    #[test]
    fn a_stamp_names_its_day_and_round_trips() {
        let at = |day, hour, minute| {
            Local
                .with_ymd_and_hms(2026, 11, day, hour, minute, 0)
                .single()
                .expect("an unambiguous local time")
        };
        let now = at(4, 19, 18);
        let last_year = Local
            .with_ymd_and_hms(2025, 10, 28, 9, 0, 0)
            .single()
            .unwrap();
        assert_eq!(day_heading(at(3, 9, 0), now), "Tuesday 3 November");
        assert_eq!(day_heading(last_year, now), "Tuesday 28 October 2025");
        // A stamp round-trips; a label from before stamps does not parse.
        let _fixture = ThreadFixture::install(now);
        assert_eq!(parse_local(&now_stamp()), Some(now));
        assert_eq!(parse_local("7:18 pm"), None);
    }

    #[test]
    fn a_thread_fixture_freezes_its_thread_until_dropped() {
        let at = Local
            .with_ymd_and_hms(2026, 10, 4, 19, 18, 0)
            .single()
            .expect("an unambiguous local time");
        let fixture = ThreadFixture::install(at);
        let frozen = instant();
        assert_eq!(now_label(), "7:18 pm");
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(instant(), frozen, "a frozen thread reads one time");
        drop(fixture);
        assert!(instant() > frozen, "back on the system clock");
    }

    #[test]
    fn a_server_time_reads_on_this_computers_clock() {
        // The hello left at 1 000 and its welcome came back at 1 100.
        let table = [
            ("no time sent", None, 5_000, 5_000),
            ("stamped inside the round trip", Some(1_050), 5_000, 5_000),
            ("stamped as it was asked", Some(1_000), 5_000, 5_000),
            ("stamped as it answered", Some(1_100), 5_000, 5_000),
            ("a minute ahead", Some(61_100), 65_000, 5_000),
            ("a minute behind", Some(-59_000), -55_000, 5_000),
        ];
        for (case, server_ms, stamped, local) in table {
            let clock = ServerClock::sampled(server_ms, 1_000, 1_100);
            assert_eq!(clock.local_ms(stamped), local, "{case}");
        }
        let hostile = ServerClock::sampled(Some(i64::MIN), 1_000, 1_100);
        assert_eq!(hostile.local_ms(i64::MAX), i64::MAX, "saturates, never panics");
    }
}

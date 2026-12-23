//! An account's usage read with no Thread (ADR 0055). Readings come from a
//! Session's events, so an account no Thread has run on reads "Not
//! reported". A read starts a Session on that account for itself alone,
//! asks it for the account's windows (`Session::read_limits`), and ends it
//! once they come. Where the read finds nothing and the provider's turns
//! report more, it runs one turn (`UsageRead::turn`) and ends at its
//! reading. A read that finds nothing leaves the account as it was.
//!
//! Nothing here repeats by itself: a read runs when it is asked. A page
//! that shows usage asks as it opens (`refresh_usage`). An account is read
//! again then once its last try is five minutes old, whatever that brought:
//! a turn does not report every window, a window resets, a failed read may
//! work now. Only an account's first try may cost a turn, and only while
//! it has no reading. One whose sign-in expired is read each time: the
//! operator may have signed in again since.

use std::collections::HashMap;
use std::time::SystemTime;

use super::*;
use crate::providers::UsageRead;
use ferrite_core::protocol::WireAccountState;
use ferrite_core::RateLimits;

/// How long an account's last try serves a page that opens.
const FRESH_FOR: Duration = Duration::from_secs(5 * 60);

/// How long a read may take, a turn included, before it is given up.
const READ_FOR: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct UsageReads {
    running: Vec<Reading>,
    /// When a read was last started for each account, in this Engine's life:
    /// wall time, which runs on while the machine sleeps.
    tried: HashMap<(Provider, Account), SystemTime>,
}

/// What a read came to.
enum Read {
    /// Its windows, none of them where it found nothing.
    Limits(RateLimits),
    SignInExpired,
}

/// One account's read, under way.
struct Reading {
    provider: Provider,
    account: Account,
    session: SessionLifecycle,
    read: UsageRead,
    asked: Asked,
    until: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// Its Session is starting.
    Nothing,
    /// `read_limits`.
    Read,
    /// The read found nothing: the turn.
    Turn,
}

impl Reading {
    /// Where it got to: `None` while under way, else what it came to.
    fn step(&mut self, now: Instant) -> Option<Read> {
        let ended = Some(Read::Limits(RateLimits::default()));
        if now >= self.until {
            ferrite_core::log!("usage read of {:?}: gave up", self.provider);
            return ended;
        }
        match self.session.poll() {
            Ok(false) => return None,
            Ok(true) => {}
            Err(error) => {
                ferrite_core::log!("usage read of {:?}: did not start: {error}", self.provider);
                return ended;
            }
        }
        let session = self.session.session_mut()?;
        if self.asked == Asked::Nothing {
            if let Err(error) = session.read_limits() {
                ferrite_core::log!("usage read of {:?}: {error}", self.provider);
                return ended;
            }
            self.asked = Asked::Read;
        }
        while let Ok(event) = session.events().try_recv() {
            match event {
                SessionEvent::RateLimits(limits) if !limits.is_empty() => {
                    return Some(Read::Limits(limits));
                }
                SessionEvent::RateLimits(_) if session.sign_in_expired() => {
                    return Some(Read::SignInExpired);
                }
                SessionEvent::RateLimits(_) if self.asked == Asked::Read => {
                    let Some(prompt) = self.read.turn else {
                        return ended;
                    };
                    if let Err(error) = session.send(prompt) {
                        ferrite_core::log!("usage read of {:?}: its turn: {error}", self.provider);
                        return ended;
                    }
                    self.asked = Asked::Turn;
                }
                SessionEvent::TurnEnded { .. } if self.asked == Asked::Turn => return ended,
                SessionEvent::Closed { .. } => return ended,
                _ => {}
            }
        }
        None
    }
}

impl Engine {
    /// Read `account`'s usage now, whatever it last read: it was just
    /// added, or its token renewed. Whether a read started.
    pub fn read_usage(&mut self, provider: Provider, account: Account) -> bool {
        self.start_usage_read(provider, account, true)
    }

    /// `provider`'s CLI was signed in here: read its usage now.
    pub fn signed_in(&mut self, provider: Provider) -> bool {
        self.limit_cache
            .set_sign_in_expired(provider, &Account::Cli, false);
        self.start_usage_read(provider, Account::Cli, false)
    }

    /// Read the usage of each of `accounts` whose last try is no longer
    /// fresh, or whose sign-in had expired, for a page that opens. Whether
    /// any read started.
    pub fn refresh_usage(
        &mut self,
        accounts: impl IntoIterator<Item = (Provider, Account)>,
    ) -> bool {
        let now = ferrite_core::clock::system_time();
        let fresh = |at: &SystemTime| now.duration_since(*at).is_ok_and(|age| age < FRESH_FOR);
        let mut started = false;
        for (provider, account) in accounts {
            let tried = self.usage_reads.tried.get(&(provider, account.clone()));
            if tried.is_some_and(fresh) && !self.limit_cache.sign_in_expired(provider, &account) {
                continue;
            }
            let turn = tried.is_none() && self.limit_cache.get(provider, &account).is_empty();
            started |= self.start_usage_read(provider, account, turn);
        }
        started
    }

    /// `turn`: whether it may run one where the read itself finds nothing.
    fn start_usage_read(&mut self, provider: Provider, account: Account, turn: bool) -> bool {
        self.usage_reads.tried.insert(
            (provider, account.clone()),
            ferrite_core::clock::system_time(),
        );
        let mut reads = self.usage_reads.running.iter();
        let running = reads.any(|read| read.provider == provider && read.account == account);
        if self.restarting || running {
            return false;
        }
        let Some(mut read) = crate::providers::usage_read(provider) else {
            return false;
        };
        read.turn = read.turn.filter(|_| turn);
        let cwd = std::env::temp_dir();
        let args: Vec<String> = read.args.iter().map(ToString::to_string).collect();
        let started = self.spawner.start(SpawnRequest {
            thread: None,
            provider,
            account: account.clone(),
            model: read.model,
            effort: read.effort,
            resume: None,
            resume_at: None,
            permission_mode: None,
            name: None,
            cwd: Some(&cwd),
            additional_directories: Vec::new(),
            launch: AgentLaunch { args: &args },
            owner: None,
            cap: None,
            delegated_from: None,
        });
        match started {
            Ok(session) => {
                self.usage_reads.running.push(Reading {
                    provider,
                    account,
                    session,
                    read,
                    asked: Asked::Nothing,
                    until: Instant::now() + READ_FOR,
                });
                true
            }
            Err(error) => {
                ferrite_core::log!("usage read of {provider:?}: did not start: {error}");
                false
            }
        }
    }

    /// Take what each read under way has read; end each that is done.
    pub(super) fn pump_usage_reads(&mut self) {
        let now = Instant::now();
        let mut read = Vec::new();
        let running = &mut self.usage_reads.running;
        running.retain_mut(|reading| match reading.step(now) {
            None => true,
            Some(came_to) => {
                read.push((reading.provider, reading.account.clone(), came_to));
                false
            }
        });
        let thresholds = &self.allowance_thresholds;
        for (provider, account, came_to) in read {
            let (limits, expired) = match came_to {
                Read::Limits(limits) => (limits, false),
                Read::SignInExpired => (RateLimits::default(), true),
            };
            self.limit_cache
                .set_sign_in_expired(provider, &account, expired);
            let warnings = self
                .limit_cache
                .hear(provider, &account, limits, thresholds);
            self.allowance_warnings.extend(warnings);
        }
    }

    /// End every read under way: a restart hands none on.
    pub(super) fn end_usage_reads(&mut self) {
        self.usage_reads.running.clear();
    }

    /// What a window shows of `provider`'s accounts: each one's readings,
    /// and each being read or whose sign-in expired, which may have none.
    pub(super) fn account_states(&self, provider: Provider) -> Vec<WireAccountState> {
        let mut states = self.limit_cache.wire(provider);
        let running = self.usage_reads.running.iter();
        for read in running.filter(|read| read.provider == provider) {
            state_of(&mut states, &read.account).reading = true;
        }
        for account in self.limit_cache.expired_sign_ins(provider) {
            state_of(&mut states, account).sign_in_expired = true;
        }
        states
    }
}

/// `account`'s state among `states`, added where it has none.
fn state_of<'a>(
    states: &'a mut Vec<WireAccountState>,
    account: &Account,
) -> &'a mut WireAccountState {
    let account = account.into();
    let at = states.iter().position(|state| state.account == account);
    let at = at.unwrap_or_else(|| {
        states.push(WireAccountState {
            account,
            label: Default::default(),
            limits: RateLimits::default(),
            reading: false,
            sign_in_expired: false,
        });
        states.len() - 1
    });
    &mut states[at]
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use ferrite_core::clock::ThreadFixture;
    use ferrite_core::{LimitWindow, RateLimitWindow, TurnOutcome};

    use super::*;

    /// What each Session started was asked, and the provider's end of its
    /// events.
    #[derive(Clone, Default)]
    struct Clis {
        started: Arc<Mutex<Vec<mpsc::Sender<SessionEvent>>>>,
        turns: Arc<Mutex<Vec<String>>>,
        expired: Arc<Mutex<bool>>,
    }

    struct Cli {
        events: Receiver<SessionEvent>,
        turns: Arc<Mutex<Vec<String>>>,
        expired: Arc<Mutex<bool>>,
    }

    impl Session for Cli {
        fn events(&self) -> &Receiver<SessionEvent> {
            &self.events
        }
        fn read_limits(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn sign_in_expired(&self) -> bool {
            *self.expired.lock().unwrap()
        }
        fn send(&mut self, text: &str) -> io::Result<()> {
            self.turns.lock().unwrap().push(text.into());
            Ok(())
        }
        fn interrupt(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn respond_to_decision(&mut self, _: &str, _: DecisionAnswer) -> io::Result<()> {
            Ok(())
        }
    }

    impl Spawner for Clis {
        fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
            let (says, events) = mpsc::channel();
            self.started.lock().unwrap().push(says);
            Ok(Box::new(Cli {
                events,
                turns: self.turns.clone(),
                expired: self.expired.clone(),
            }))
        }
    }

    struct World {
        engine: Engine,
        clis: Clis,
        clock: ThreadFixture,
    }

    impl World {
        fn new(name: &str) -> Self {
            let store = std::env::temp_dir().join(format!(
                "ferrite-engine-usage-{}-{name}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&store);
            let clis = Clis::default();
            World {
                clock: ThreadFixture::install(chrono::Local::now()),
                engine: Engine::try_new(Store::open(&store).unwrap(), Box::new(clis.clone()))
                    .unwrap(),
                clis,
            }
        }

        /// A page of usage opens: whether Claude's CLI sign-in is read.
        fn open_page(&mut self) -> bool {
            let started = self
                .engine
                .refresh_usage([(Provider::Claude, Account::Cli)]);
            self.engine.pump();
            started
        }

        /// The latest read's Session says `event`.
        fn say(&mut self, event: SessionEvent) {
            self.clis
                .started
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .send(event)
                .unwrap();
            self.engine.pump();
        }

        /// The weekly share a page shows.
        fn weekly(&self) -> Option<f32> {
            let limits = self.engine.account_limits(Provider::Claude, &Account::Cli);
            limits
                .get(&LimitWindow::weekly())
                .map(|weekly| weekly.used_fraction)
        }

        /// The latest read finds nothing, since the sign-in expired or not.
        fn find_nothing(&mut self, expired: bool) {
            *self.clis.expired.lock().unwrap() = expired;
            self.say(SessionEvent::RateLimits(RateLimits::default()));
        }

        /// Whether a page says the account must sign in again.
        fn says_expired(&self) -> bool {
            let states = self.engine.account_states(Provider::Claude);
            states.iter().any(|state| state.sign_in_expired)
        }

        fn turns(&self) -> usize {
            self.clis.turns.lock().unwrap().len()
        }
    }

    fn weekly(used: f32, resets_in: Duration) -> SessionEvent {
        let resets_at = ferrite_core::clock::now().timestamp() as u64 + resets_in.as_secs();
        SessionEvent::RateLimits(RateLimits::from([RateLimitWindow::new(
            LimitWindow::weekly(),
            used,
            Some(resets_at),
        )]))
    }

    /// An account whose windows have all reset has no reading, and is read
    /// again as any other is: once its last read is five minutes old, and
    /// for no turn's price.
    #[test]
    fn an_account_whose_windows_all_reset_is_read_again() {
        let mut world = World::new("reset");
        assert!(world.open_page());
        world.say(weekly(0.4, Duration::from_secs(75)));
        assert_eq!(world.weekly(), Some(0.4));

        world.clock.advance(Duration::from_secs(76));
        assert_eq!(world.weekly(), None, "its only window reset");
        assert!(!world.open_page(), "its last read is fresh");

        world.clock.advance(FRESH_FOR);
        assert!(world.open_page());
        world.say(SessionEvent::RateLimits(RateLimits::default()));
        assert_eq!(world.turns(), 0, "a read that finds nothing runs no turn");

        world.clock.advance(FRESH_FOR);
        assert!(world.open_page());
        world.say(weekly(0.1, Duration::from_secs(3_600)));
        assert_eq!(world.weekly(), Some(0.1));
    }

    /// A read that failed is tried again at the same pace, and only an
    /// account's first try may run a turn.
    #[test]
    fn a_failed_read_is_tried_again_after_five_minutes_without_a_turn() {
        let mut world = World::new("failed");
        assert!(world.open_page());
        world.say(SessionEvent::RateLimits(RateLimits::default()));
        assert_eq!(
            world.turns(),
            1,
            "nothing was known of it: its first try runs one"
        );
        world.say(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Error("no usage".into()),
            cost_usd: None,
        });

        for _ in 0..3 {
            world.clock.advance(FRESH_FOR - Duration::from_secs(1));
            assert!(!world.open_page(), "its last try is fresh");
            world.clock.advance(Duration::from_secs(1));
            assert!(world.open_page());
            world.say(SessionEvent::RateLimits(RateLimits::default()));
        }
        assert_eq!(world.turns(), 1);
    }

    /// An account whose sign-in expired says so, costs no turn, and is read
    /// each time a page opens, until a read is not refused for that.
    #[test]
    fn an_expired_sign_in_says_so_until_a_read_works() {
        let mut world = World::new("expired");
        assert!(world.open_page());
        world.find_nothing(true);
        assert!(world.says_expired());

        assert!(world.open_page(), "the operator may have signed in since");
        world.find_nothing(true);
        assert!(world.says_expired());
        assert_eq!(world.turns(), 0);

        assert!(world.open_page());
        world.find_nothing(false);
        assert!(!world.says_expired());
        assert!(!world.open_page(), "its last try is fresh");
    }

    /// A Thread's reading on the account says its sign-in works.
    #[test]
    fn a_threads_reading_ends_an_expired_sign_in() {
        let mut world = World::new("thread");
        assert!(world.open_page());
        world.find_nothing(true);

        let SessionEvent::RateLimits(limits) = weekly(0.2, Duration::from_secs(3_600)) else {
            unreachable!()
        };
        let cache = &mut world.engine.limit_cache;
        cache.hear(Provider::Claude, &Account::Cli, limits, &[]);
        assert!(!world.says_expired());
    }

    /// Signing in takes the word away at once and reads the account.
    #[test]
    fn signing_in_reads_an_expired_account_again() {
        let mut world = World::new("signed-in");
        assert!(world.open_page());
        world.find_nothing(true);

        assert!(world.engine.signed_in(Provider::Claude));
        assert!(!world.says_expired());
        world.engine.pump();
        world.say(weekly(0.2, Duration::from_secs(3_600)));
        assert_eq!(world.weekly(), Some(0.2));
        assert_eq!(world.turns(), 0);
    }
}

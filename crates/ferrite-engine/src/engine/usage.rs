//! An account's usage read with no Thread (ADR 0055). Readings come from a
//! Session's events, so an account no Thread has run on reads "Not
//! reported". A read starts a Session on that account for itself alone,
//! asks it for the account's windows (`Session::read_limits`), and ends it
//! once they come. Where the read finds nothing and the provider's turns
//! report more, it runs one turn (`UsageRead::turn`) and ends at its
//! reading. A read that finds nothing leaves the account as it was.
//!
//! Nothing here repeats by itself: a read runs when it is asked. A page
//! that shows usage asks as it opens (`refresh_usage`). An account with a
//! reading is read again then, for the windows a turn does not report, but
//! never at the price of a turn; one the Engine has tried to read with
//! nothing found is not tried again until it restarts.

use std::collections::HashMap;
use std::time::SystemTime;

use super::*;
use crate::providers::UsageRead;
use ferrite_core::RateLimits;
use ferrite_core::protocol::WireAccountState;

/// How long an account's last read serves a page that opens.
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
    /// Where it got to: `None` while under way, else what it read.
    fn step(&mut self, now: Instant) -> Option<RateLimits> {
        let ended = Some(RateLimits::default());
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
                SessionEvent::RateLimits(limits) if !limits.is_empty() => return Some(limits),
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

    /// Read the usage of each of `accounts` a page that opens should not
    /// show as it is: one with no reading, once; one with a reading, when
    /// its last read is no longer fresh. Whether any read started.
    pub fn refresh_usage(
        &mut self,
        accounts: impl IntoIterator<Item = (Provider, Account)>,
    ) -> bool {
        let now = ferrite_core::clock::system_time();
        let fresh = |at: &SystemTime| now.duration_since(*at).is_ok_and(|age| age < FRESH_FOR);
        let mut started = false;
        for (provider, account) in accounts {
            let known = !self.limit_cache.get(provider, &account).is_empty();
            let tried = self.usage_reads.tried.get(&(provider, account.clone()));
            if tried.is_none_or(|at| known && !fresh(at)) {
                started |= self.start_usage_read(provider, account, !known);
            }
        }
        started
    }

    /// `turn`: whether it may run one where the read itself finds nothing.
    fn start_usage_read(&mut self, provider: Provider, account: Account, turn: bool) -> bool {
        self.usage_reads
            .tried
            .insert((provider, account.clone()), ferrite_core::clock::system_time());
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
            Some(limits) => {
                read.push((reading.provider, reading.account.clone(), limits));
                false
            }
        });
        let thresholds = &self.allowance_thresholds;
        for (provider, account, limits) in read {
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
    /// and each being read, which may have none yet.
    pub(super) fn account_states(&self, provider: Provider) -> Vec<WireAccountState> {
        let mut states = self.limit_cache.wire(provider);
        let reading = self.usage_reads.running.iter();
        for reading in reading.filter(|read| read.provider == provider) {
            let account = (&reading.account).into();
            match states.iter_mut().find(|state| state.account == account) {
                Some(state) => state.reading = true,
                None => states.push(WireAccountState {
                    account,
                    label: Default::default(),
                    limits: RateLimits::default(),
                    reading: true,
                }),
            }
        }
        states
    }
}

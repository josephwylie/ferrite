//! The last subscription windows each account reported, and who it said it
//! was, remembered across Sessions and launches (ADR 0055).
//!
//! Rate limits are an account fact, not a Thread's: the same budgets cover every Thread whose Session runs on that account,
//! and two accounts of one provider have budgets of their own. The transcript log
//! deliberately does not replay them (a percentage from an old log is a
//! lie), so without this cache the meter reads "Not reported" on every
//! launch until the first turn of the first Thread happens to report.
//!
//! A remembered reading is served only while its window can still be the
//! one it was measured in — see `served`. An expired window reverts to
//! unknown rather than showing a percentage that has since rolled over.
//! Each window is its own reading: a report naming only one (Claude's
//! older flat events, a plan with one window) leaves the other as it was.
//!
//! A reading that rises across one of the operator's warning thresholds
//! (`Settings::allowance_warnings`) is an `AllowanceWarning`: said once per
//! crossing, because the remembered reading it is compared with survives
//! launches too.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use ferrite_core::account::{Account, AccountLabel};
use ferrite_core::allowance::{AllowanceWarning, RateLimitWindow, RateLimits};
use ferrite_core::protocol::WireAccountState;
use ferrite_core::provider::Provider;

/// The cache file's shape. 2: each window keeps its own `saved_at`. 3: a
/// list of accounts, each with its label and windows (ADR 0055).
const SCHEMA: u32 = 3;

/// What one account of a provider last said: who it is, and its windows,
/// each with when it was reported by our own clock, so freshness never
/// depends on a provider's units.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Heard {
    account: Account,
    #[serde(default)]
    label: AccountLabel,
    #[serde(flatten)]
    limits: RateLimits,
}

/// A provider's file: each account it heard from.
#[derive(Serialize)]
struct File<'a> {
    schema: u32,
    accounts: Vec<&'a Heard>,
}

/// The warnings one change of an account's reading earns: per window, the
/// highest threshold `before` was under and `after` reaches — one, however
/// many a jump passes. A window unknown before (the first reading, or a
/// fresh window after the last rolled over) counts from nothing; one
/// unknown after says nothing. Each names the account, and its `name` when
/// its CLI reported one.
fn warnings(
    provider: Provider,
    account: &Account,
    name: Option<&str>,
    before: &RateLimits,
    after: &RateLimits,
    thresholds: &[u8],
) -> Vec<AllowanceWarning> {
    after.iter().filter_map(|reading| {
        let after = reading.used_fraction;
        let before = before.get(&reading.window).map_or(0.0, |before| before.used_fraction);
        let threshold = thresholds
            .iter()
            .copied()
            .filter(|percent| {
                let at = f32::from(*percent) / 100.0;
                before < at && after >= at
            })
            .max()?;
        Some(AllowanceWarning {
            provider,
            account: account.clone(),
            name: name.map(str::to_owned),
            window: reading.window.clone(),
            threshold,
            used_fraction: after,
        })
    })
    .collect()
}

/// Every account's last windows and label, by provider. One file per
/// provider, `rate-limits/{provider}.json`, lists its accounts.
pub(crate) struct LimitCache {
    dir: PathBuf,
    heard: Vec<(Provider, Heard)>,
    /// The accounts last refused since their sign-in expired, in this
    /// Engine's life. A reading says the sign-in works.
    expired: HashSet<(Provider, Account)>,
}

impl LimitCache {
    /// Missing, corrupt, or newer-schema caches leave that provider's
    /// accounts unknown. Loading never writes.
    pub(crate) fn load(store: &Path) -> Self {
        let dir = store.join("rate-limits");
        let heard = Provider::ALL
            .into_iter()
            .flat_map(|provider| {
                read(&dir.join(file_name(provider)))
                    .into_iter()
                    .map(move |heard| (provider, heard))
            })
            .collect();
        Self {
            dir,
            heard,
            expired: HashSet::new(),
        }
    }

    /// What this account last reported, with any window that can no
    /// longer be the one measured dropped back to unknown.
    pub(crate) fn get(&self, provider: Provider, account: &Account) -> RateLimits {
        self.find(provider, account).map(|heard| standing(&heard.limits, now())).unwrap_or_default()
    }

    pub(crate) fn set_sign_in_expired(&mut self, provider: Provider, account: &Account, expired: bool) {
        let key = (provider, account.clone());
        if expired {
            self.expired.insert(key);
        } else {
            self.expired.remove(&key);
        }
    }

    pub(crate) fn sign_in_expired(&self, provider: Provider, account: &Account) -> bool {
        self.expired_sign_ins(provider).any(|expired| expired == account)
    }

    pub(crate) fn expired_sign_ins(&self, provider: Provider) -> impl Iterator<Item = &Account> {
        self.expired.iter().filter(move |(of, _)| *of == provider).map(|(_, account)| account)
    }

    /// The account's name, when its CLI reported one.
    pub(crate) fn name(&self, provider: Provider, account: &Account) -> Option<&str> {
        self.find(provider, account)?.label.name.as_deref()
    }

    /// What a window shows of each account of `provider`: its label, and
    /// each window still served with when it was taken.
    pub(crate) fn wire(&self, provider: Provider) -> Vec<WireAccountState> {
        let now = now();
        self.heard
            .iter()
            .filter(|(of, _)| *of == provider)
            .map(|(_, heard)| WireAccountState {
                account: (&heard.account).into(),
                label: heard.label.clone(),
                limits: standing(&heard.limits, now),
                reading: false,
                sign_in_expired: false,
            })
            .collect()
    }

    /// A reported window replaces the one remembered; a window the report
    /// does not name is kept, so a report with neither says nothing and one
    /// announcement cannot erase a usable reading. Disk failure must not
    /// discard the live answer.
    pub(crate) fn remember(
        &mut self,
        provider: Provider,
        account: &Account,
        limits: RateLimits,
    ) -> bool {
        if limits.is_empty() {
            return false;
        }
        self.set_sign_in_expired(provider, account, false);
        let now = now();
        // A repeat of a reading still served is that reading, first
        // sighting and all: the window has certainly rolled over a span
        // after it, and memory stays what disk holds. A repeat of one
        // that has expired is a new reading of a new window.
        let repeats = |kept: &RateLimitWindow, reported: &RateLimitWindow| {
            served(kept, now)
                && (kept.used_fraction, kept.resets_at) == (reported.used_fraction, reported.resets_at)
        };
        self.change(provider, account, |heard| {
            for reported in limits.iter() {
                if !heard.limits.get(&reported.window).is_some_and(|kept| repeats(kept, reported)) {
                    heard.limits.put(RateLimitWindow {
                        saved_at: Some(now),
                        ..reported.clone()
                    });
                }
            }
        })
    }

    /// Remember what `account` read, and the warnings its rise earns.
    pub(crate) fn hear(
        &mut self,
        provider: Provider,
        account: &Account,
        limits: RateLimits,
        thresholds: &[u8],
    ) -> Vec<AllowanceWarning> {
        let before = self.get(provider, account);
        if !self.remember(provider, account, limits) {
            return Vec::new();
        }
        let after = self.get(provider, account);
        let name = self.name(provider, account);
        warnings(provider, account, name, &before, &after, thresholds)
    }

    /// Who the account is, as its Session reported it: replaces what was
    /// known, since a CLI's own sign-in may have become someone else.
    pub(crate) fn label(
        &mut self,
        provider: Provider,
        account: &Account,
        label: AccountLabel,
    ) -> bool {
        self.change(provider, account, |heard| heard.label = label)
    }

    /// Apply `change` to the account's entry, made empty if it has none,
    /// and write the provider's file when it changed anything. Providers
    /// repeat the same report every turn; only a changed one is worth the
    /// write, and only a changed one is worth a repaint.
    fn change(
        &mut self,
        provider: Provider,
        account: &Account,
        change: impl FnOnce(&mut Heard),
    ) -> bool {
        let at = match self
            .heard
            .iter()
            .position(|(of, heard)| *of == provider && heard.account == *account)
        {
            Some(at) => at,
            None => {
                self.heard.push((
                    provider,
                    Heard {
                        account: account.clone(),
                        label: AccountLabel::default(),
                        limits: RateLimits::default(),
                    },
                ));
                self.heard.len() - 1
            }
        };
        let before = self.heard[at].1.clone();
        change(&mut self.heard[at].1);
        if self.heard[at].1 == before {
            return false;
        }
        let file = File {
            schema: SCHEMA,
            accounts: self
                .heard
                .iter()
                .filter(|(of, _)| *of == provider)
                .map(|(_, heard)| heard)
                .collect(),
        };
        if let Err(error) = save(&self.dir.join(file_name(provider)), &file) {
            ferrite_core::log!("could not save {provider:?} rate limits: {error}");
        }
        true
    }

    fn find(&self, provider: Provider, account: &Account) -> Option<&Heard> {
        self.heard
            .iter()
            .find(|(of, heard)| *of == provider && heard.account == *account)
            .map(|(_, heard)| heard)
    }
}

fn file_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claude.json",
        Provider::Codex => "codex.json",
        Provider::Grok => "grok.json",
        Provider::Gemini => "gemini.json",
    }
}

/// The remembered windows that can still be the ones they were measured in.
fn standing(kept: &RateLimits, now: u64) -> RateLimits {
    let mut limits = kept.clone();
    limits.retain(|reading| served(reading, now));
    limits
}

/// Whether a remembered window can still be the one it was measured in.
///
/// The provider's own `resets_at` decides when it reads as a unix instant
/// after the reading was taken — the two providers do not agree on that
/// field's units, so a value that does not is not guessed at. Otherwise
/// the window's own rolling span is the outer bound: a 5-hour reading is
/// certainly stale five hours later, whatever the provider meant.
fn served(kept: &RateLimitWindow, now: u64) -> bool {
    let saved_at = kept.saved_at.unwrap_or_default();
    let spans = saved_at.saturating_add(kept.window.span().as_secs());
    let expires = match kept.resets_at {
        Some(resets_at) if resets_at > saved_at => resets_at.min(spans),
        _ => spans,
    };
    now < expires
}

fn now() -> u64 {
    ferrite_core::clock::system_time()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or_default()
}

/// A provider's accounts as its file holds them. A schema 2 file is one
/// provider's windows from before accounts, when every Session ran on the
/// CLI's own sign-in: it is the `Cli` account's, written as schema 3 at its
/// next change.
fn read(path: &Path) -> Vec<Heard> {
    #[derive(Deserialize)]
    struct Schema {
        schema: u32,
    }
    #[derive(Deserialize)]
    struct Accounts {
        accounts: Vec<Heard>,
    }
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Schema>(&bytes).map(|file| file.schema) {
        Ok(SCHEMA) => serde_json::from_slice::<Accounts>(&bytes)
            .map(|file| file.accounts)
            .unwrap_or_default(),
        Ok(2) => serde_json::from_slice::<RateLimits>(&bytes)
            .map(|limits| {
                vec![Heard {
                    account: Account::Cli,
                    label: AccountLabel::default(),
                    limits,
                }]
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn save(path: &Path, file: &File) -> io::Result<()> {
    static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(path.parent().expect("a cache file has a directory"))?;
    // One file per provider; independent app processes never share a temp
    // filename. Renaming preserves the previous complete file on failure.
    let tmp = path.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        NEXT_WRITE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        fs::write(&tmp, serde_json::to_vec(file).map_err(io::Error::other)?)?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::account::AccountId;
    use ferrite_core::LimitWindow;

    const FIVE_HOUR: u64 = 5 * 60 * 60;
    const WEEKLY: u64 = 7 * 24 * 60 * 60;

    const CLI: &Account = &Account::Cli;

    fn held(id: &str) -> Account {
        Account::Held(AccountId::new(id))
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrite-limit-cache-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn limits(five: f32, weekly: f32) -> RateLimits {
        RateLimits::from([five_hour(five), weekly_at(weekly)])
    }

    fn five_hour(used: f32) -> RateLimitWindow {
        RateLimitWindow::new(LimitWindow::five_hour(), used, None)
    }

    fn weekly_at(used: f32) -> RateLimitWindow {
        RateLimitWindow::new(LimitWindow::weekly(), used, None)
    }

    /// What the cache reads for `account`, whenever it was taken.
    fn read_of(cache: &LimitCache, provider: Provider, account: &Account) -> RateLimits {
        let readings = cache.get(provider, account);
        readings.iter().cloned().map(|reading| RateLimitWindow { saved_at: None, ..reading }).collect()
    }

    #[test]
    fn a_reported_reading_survives_a_relaunch() {
        let dir = scratch("relaunch");
        let mut cache = LimitCache::load(&dir);
        assert_eq!(read_of(&cache, Provider::Claude, CLI), RateLimits::default());
        assert!(cache.remember(Provider::Claude, CLI, limits(0.52, 0.08)));
        // The same reading again is not a change worth a repaint.
        assert!(!cache.remember(Provider::Claude, CLI, limits(0.52, 0.08)));

        let loaded = LimitCache::load(&dir);
        assert_eq!(read_of(&loaded, Provider::Claude, CLI), limits(0.52, 0.08));
        // One provider's cache says nothing about the other.
        assert_eq!(read_of(&loaded, Provider::Codex, CLI), RateLimits::default());
    }

    #[test]
    fn two_accounts_of_one_provider_keep_separate_readings() {
        let dir = scratch("two-accounts");
        let mut cache = LimitCache::load(&dir);
        let (work, home) = (held("work"), held("home"));
        cache.remember(Provider::Claude, &work, limits(0.9, 0.4));
        cache.remember(Provider::Claude, &home, limits(0.1, 0.2));
        cache.label(
            Provider::Claude,
            &home,
            AccountLabel {
                name: Some("home@example.com".into()),
                plan: Some("Pro".into()),
            },
        );

        let loaded = LimitCache::load(&dir);
        assert_eq!(read_of(&loaded, Provider::Claude, &work), limits(0.9, 0.4));
        assert_eq!(read_of(&loaded, Provider::Claude, &home), limits(0.1, 0.2));
        assert_eq!(read_of(&loaded, Provider::Claude, CLI), RateLimits::default());
        assert_eq!(
            loaded.name(Provider::Claude, &home),
            Some("home@example.com")
        );
        assert_eq!(loaded.name(Provider::Claude, &work), None);
        let shown: Vec<_> = loaded
            .wire(Provider::Claude)
            .into_iter()
            .map(|state| {
                (
                    state.account,
                    state.label.name,
                    state.limits.get(&LimitWindow::five_hour()).map(|w| w.used_fraction),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ((&work).into(), None, Some(0.9)),
                ((&home).into(), Some("home@example.com".into()), Some(0.1)),
            ]
        );
    }

    #[test]
    fn a_reading_on_the_wire_says_when_it_was_taken() {
        let dir = scratch("taken");
        let mut cache = LimitCache::load(&dir);
        let before = now();
        cache.remember(Provider::Codex, CLI, limits(0.3, 0.1));
        let [state] = cache.wire(Provider::Codex).try_into().ok().unwrap();
        let taken = state.limits.get(&LimitWindow::five_hour()).unwrap().saved_at.unwrap();
        assert!((before..=now()).contains(&taken));
    }

    /// Every Session before accounts ran on the CLI's own sign-in, so a
    /// schema 2 file is that account's, and a reading of another account
    /// keeps it.
    #[test]
    fn an_old_cache_file_is_read_as_the_cli_accounts() {
        let dir = scratch("schema-2");
        let path = dir.join("rate-limits/claude.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let saved_at = now() - 60;
        fs::write(
            &path,
            format!(
                r#"{{"schema":2,"five_hour":{{"used_fraction":0.52,"resets_at":null,"saved_at":{saved_at}}},"weekly":{{"used_fraction":0.08,"resets_at":null,"saved_at":{saved_at}}}}}"#
            ),
        )
        .unwrap();

        let mut cache = LimitCache::load(&dir);
        assert_eq!(read_of(&cache, Provider::Claude, CLI), limits(0.52, 0.08));
        assert_eq!(
            read_of(&cache, Provider::Claude, &held("a")),
            RateLimits::default()
        );

        cache.remember(Provider::Claude, &held("a"), limits(0.3, 0.3));
        let loaded = LimitCache::load(&dir);
        assert_eq!(read_of(&loaded, Provider::Claude, CLI), limits(0.52, 0.08));
        assert_eq!(read_of(&loaded, Provider::Claude, &held("a")), limits(0.3, 0.3));
    }

    #[test]
    fn a_window_that_has_rolled_over_reads_as_unknown_again() {
        let saved = |window: RateLimitWindow, ago| RateLimitWindow {
            saved_at: Some(now() - ago),
            ..window
        };
        assert!(!served(&saved(five_hour(0.9), WEEKLY + 1), now()));
        assert!(!served(&saved(weekly_at(0.9), WEEKLY + 1), now()));
        // A fresh weekly reading outlives a five-hour one taken with it.
        assert!(!served(&saved(five_hour(0.9), FIVE_HOUR + 1), now()));
        assert!(served(&saved(weekly_at(0.9), FIVE_HOUR + 1), now()));
    }

    #[test]
    fn a_providers_own_reset_instant_expires_the_reading_early() {
        let saved_at = now() - 60;
        let resets = |resets_at| RateLimitWindow {
            resets_at: Some(resets_at),
            saved_at: Some(saved_at),
            ..five_hour(0.4)
        };
        assert!(!served(&resets(saved_at + 30), now()));
        // A reset instant in units we cannot read is ignored, not obeyed.
        assert!(served(&resets(11), now()));
    }

    #[test]
    fn a_corrupt_cache_leaves_the_provider_unknown_and_is_not_overwritten() {
        let dir = scratch("corrupt");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, CLI, limits(0.5, 0.1));
        cache.remember(Provider::Codex, CLI, limits(0.2, 0.3));
        let path = dir.join("rate-limits/claude.json");
        for bad in ["truncated", r#"{"schema":99}"#] {
            fs::write(&path, bad).unwrap();
            let loaded = LimitCache::load(&dir);
            assert_eq!(read_of(&loaded, Provider::Claude, CLI), RateLimits::default());
            assert_eq!(read_of(&loaded, Provider::Codex, CLI), limits(0.2, 0.3));
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                bad,
                "loading never overwrites"
            );
        }
    }

    #[test]
    fn an_empty_report_cannot_erase_a_usable_reading() {
        let dir = scratch("empty");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, CLI, limits(0.5, 0.1));
        assert!(!cache.remember(Provider::Claude, CLI, RateLimits::default()));
        assert_eq!(read_of(&cache, Provider::Claude, CLI), limits(0.5, 0.1));
    }

    /// A report naming one window keeps the other, so the next report of
    /// it at the same use is no new crossing.
    #[test]
    fn a_one_window_report_keeps_the_other_and_does_not_rewarn() {
        let dir = scratch("one-window");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, CLI, limits(0.85, 0.1));
        let weekly_only = RateLimits::from([weekly_at(0.2)]);
        assert!(cache.remember(Provider::Claude, CLI, weekly_only));
        assert_eq!(read_of(&cache, Provider::Claude, CLI), limits(0.85, 0.2));

        let before = cache.get(Provider::Claude, CLI);
        cache.remember(Provider::Claude, CLI, limits(0.85, 0.2));
        let after = cache.get(Provider::Claude, CLI);
        assert!(warnings(Provider::Claude, CLI, None, &before, &after, &[80, 95]).is_empty());
    }

    /// A turn names the account's own window alone; the model's window an
    /// earlier read found stays, and warns for itself.
    #[test]
    fn a_models_own_window_is_kept_and_warned_of_by_itself() {
        let dir = scratch("scoped");
        let mut cache = LimitCache::load(&dir);
        let opus = |used| RateLimitWindow::new(LimitWindow::weekly().of("Opus"), used, None);
        cache.remember(Provider::Claude, CLI, RateLimits::from([weekly_at(0.1), opus(0.7)]));
        cache.remember(Provider::Claude, CLI, RateLimits::from([weekly_at(0.2)]));
        let loaded = LimitCache::load(&dir);
        let both = RateLimits::from([weekly_at(0.2), opus(0.7)]);
        assert_eq!(read_of(&loaded, Provider::Claude, CLI), both);

        let warned = cache.hear(Provider::Claude, CLI, RateLimits::from([opus(0.9)]), &[80]);
        assert_eq!(warned.len(), 1);
        assert_eq!(warned[0].window, LimitWindow::weekly().of("Opus"));
    }

    /// A repeat keeps the first sighting, on disk as in memory; once that
    /// window has rolled over, the same use reported again is a new window
    /// and a new crossing.
    #[test]
    fn a_repeat_of_an_expired_window_is_a_new_reading() {
        let dir = scratch("expired-repeat");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, CLI, limits(0.85, 0.1));
        let on_disk = || fs::read(dir.join("rate-limits/claude.json")).unwrap();
        let first = on_disk();
        assert!(!cache.remember(Provider::Claude, CLI, limits(0.85, 0.1)));
        assert_eq!(on_disk(), first);

        let rolled_over = now() - FIVE_HOUR - 1;
        for (_, heard) in &mut cache.heard {
            heard.limits.put(RateLimitWindow {
                saved_at: Some(rolled_over),
                ..five_hour(0.85)
            });
        }
        let before = cache.get(Provider::Claude, CLI);
        assert!(cache.remember(Provider::Claude, CLI, limits(0.85, 0.1)));
        let after = cache.get(Provider::Claude, CLI);
        assert_eq!(
            warnings(Provider::Claude, CLI, None, &before, &after, &[80, 95])
                .into_iter()
                .map(|warning| (warning.window, warning.threshold))
                .collect::<Vec<_>>(),
            [(LimitWindow::five_hour(), 80)]
        );
    }

    #[test]
    fn a_rising_window_warns_once_per_threshold_it_crosses() {
        let thresholds = [80, 95];
        let crossed = |before: RateLimits, after: RateLimits| {
            warnings(Provider::Claude, CLI, None, &before, &after, &thresholds)
                .into_iter()
                .map(|warning| (warning.window, warning.threshold))
                .collect::<Vec<_>>()
        };
        assert_eq!(crossed(limits(0.5, 0.1), limits(0.79, 0.1)), []);
        assert_eq!(
            crossed(limits(0.79, 0.1), limits(0.8, 0.1)),
            [(LimitWindow::five_hour(), 80)]
        );
        // Already past it: the next report is not a second crossing.
        assert_eq!(crossed(limits(0.8, 0.1), limits(0.9, 0.1)), []);
        // A jump past both says the higher one, once.
        assert_eq!(
            crossed(limits(0.5, 0.5), limits(0.5, 0.97)),
            [(LimitWindow::weekly(), 95)]
        );
        // Falling back (a reset) is no warning; rising again is a new one.
        assert_eq!(crossed(limits(0.9, 0.1), limits(0.1, 0.1)), []);
        assert_eq!(
            crossed(limits(0.1, 0.1), limits(0.85, 0.1)),
            [(LimitWindow::five_hour(), 80)]
        );
    }

    #[test]
    fn a_warning_names_its_account() {
        let first = RateLimits::from([five_hour(0.83)]);
        let work = held("work");
        let warned = warnings(
            Provider::Claude,
            &work,
            Some("work@example.com"),
            &RateLimits::default(),
            &first,
            &[80, 95],
        );
        assert_eq!(
            warned,
            [AllowanceWarning {
                provider: Provider::Claude,
                account: work,
                name: Some("work@example.com".into()),
                window: LimitWindow::five_hour(),
                threshold: 80,
                used_fraction: 0.83,
            }]
        );
    }

    #[test]
    fn an_unknown_window_counts_from_nothing_and_says_nothing_after() {
        let first = RateLimits::from([five_hour(0.83)]);
        let warned = warnings(
            Provider::Codex,
            CLI,
            None,
            &RateLimits::default(),
            &first,
            &[80, 95],
        );
        assert_eq!(
            warned,
            [AllowanceWarning {
                provider: Provider::Codex,
                account: Account::Cli,
                name: None,
                window: LimitWindow::five_hour(),
                threshold: 80,
                used_fraction: 0.83,
            }]
        );
        assert!(warnings(
            Provider::Codex,
            CLI,
            None,
            &first,
            &RateLimits::default(),
            &[80]
        )
        .is_empty());
        // No thresholds: the warnings are off.
        assert!(warnings(
            Provider::Codex,
            CLI,
            None,
            &RateLimits::default(),
            &first,
            &[]
        )
        .is_empty());
    }
}

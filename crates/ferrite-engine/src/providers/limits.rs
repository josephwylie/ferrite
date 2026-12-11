//! The last subscription windows each account reported, and who it said it
//! was, remembered across Sessions and launches (ADR 0055).
//!
//! Rate limits are an account fact, not a Thread's: the same 5-hour and
//! weekly budget covers every Thread whose Session runs on that account,
//! and two accounts of one provider have budgets of their own. The transcript log
//! deliberately does not replay them (a percentage from an old log is a
//! lie), so without this cache the meter reads "Not reported" on every
//! launch until the first turn of the first Thread happens to report.
//!
//! A remembered reading is served only while its window can still be the
//! one it was measured in — see `window`. An expired window reverts to
//! unknown rather than showing a percentage that has since rolled over.
//! Each window is its own reading: a report naming only one (Claude's
//! older flat events, a plan with one window) leaves the other as it was.
//!
//! A reading that rises across one of the operator's warning thresholds
//! (`Settings::allowance_warnings`) is an `AllowanceWarning`: said once per
//! crossing, because the remembered reading it is compared with survives
//! launches too.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use ferrite_core::account::{Account, AccountLabel};
use ferrite_core::allowance::{AllowanceWarning, LimitWindow};
use ferrite_core::protocol::{WireAccountState, WireRateLimits, WireRateWindow};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::RateLimits;
use ferrite_core::RateLimitWindow;

/// The rolling spans the two windows name, in seconds — the longest a
/// reading can possibly still describe when the provider gave no usable
/// reset instant.
const FIVE_HOUR: u64 = 5 * 60 * 60;
const WEEKLY: u64 = 7 * 24 * 60 * 60;

/// The cache file's shape. 2: each window keeps its own `saved_at`. 3: a
/// list of accounts, each with its label and windows (ADR 0055).
const SCHEMA: u32 = 3;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
struct Window {
    used_fraction: f32,
    resets_at: Option<u64>,
    /// When this window was reported, in unix seconds — our own clock, so
    /// freshness never depends on a provider's units.
    saved_at: u64,
}

/// What one account of a provider last said: who it is, and its windows.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Heard {
    account: Account,
    #[serde(default)]
    label: AccountLabel,
    five_hour: Option<Window>,
    weekly: Option<Window>,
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
    before: RateLimits,
    after: RateLimits,
    thresholds: &[u8],
) -> Vec<AllowanceWarning> {
    [
        (LimitWindow::FiveHour, before.five_hour, after.five_hour),
        (LimitWindow::Weekly, before.weekly, after.weekly),
    ]
    .into_iter()
    .filter_map(|(window, before, after)| {
        let after = after?.used_fraction;
        let before = before.map_or(0.0, |before| before.used_fraction);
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
            window,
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
        Self { dir, heard }
    }

    /// What this account last reported, with any window that can no
    /// longer be the one measured dropped back to unknown.
    pub(crate) fn get(&self, provider: Provider, account: &Account) -> RateLimits {
        let Some(heard) = self.find(provider, account) else {
            return RateLimits::default();
        };
        let now = now();
        RateLimits {
            five_hour: window(heard.five_hour, FIVE_HOUR, now),
            weekly: window(heard.weekly, WEEKLY, now),
        }
    }

    /// The account's name, when its CLI reported one.
    pub(crate) fn name(&self, provider: Provider, account: &Account) -> Option<&str> {
        self.find(provider, account)?.label.name.as_deref()
    }

    /// What a window shows of each account of `provider`: its label, and
    /// each window still served with when it was taken.
    pub(crate) fn wire(&self, provider: Provider) -> Vec<WireAccountState> {
        let now = now();
        let wire = |saved: Option<Window>, span| {
            served(saved, span, now).map(|saved| WireRateWindow {
                used_fraction: saved.used_fraction,
                resets_at: saved.resets_at,
                saved_at: Some(saved.saved_at),
            })
        };
        self.heard
            .iter()
            .filter(|(of, _)| *of == provider)
            .map(|(_, heard)| WireAccountState {
                account: (&heard.account).into(),
                label: heard.label.clone(),
                limits: WireRateLimits {
                    five_hour: wire(heard.five_hour, FIVE_HOUR),
                    weekly: wire(heard.weekly, WEEKLY),
                },
                reading: false,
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
        if limits.five_hour.is_none() && limits.weekly.is_none() {
            return false;
        }
        let now = now();
        // A repeat of a reading still served is that reading, first
        // sighting and all: the window has certainly rolled over a span
        // after it, and memory stays what disk holds. A repeat of one
        // that has expired is a new reading of a new window.
        let merged = |reported: Option<RateLimitWindow>, kept: Option<Window>, span| match reported
        {
            Some(reported) if window(kept, span, now) == Some(reported) => kept,
            Some(reported) => Some(store_window(reported, now)),
            None => kept,
        };
        self.change(provider, account, |heard| {
            heard.five_hour = merged(limits.five_hour, heard.five_hour, FIVE_HOUR);
            heard.weekly = merged(limits.weekly, heard.weekly, WEEKLY);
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
        warnings(provider, account, name, before, after, thresholds)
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
                        five_hour: None,
                        weekly: None,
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

/// A remembered window, if it can still be the window it was measured in.
///
/// The provider's own `resets_at` decides when it reads as a unix instant
/// after the reading was taken — the two providers do not agree on that
/// field's units, so a value that does not is not guessed at. Otherwise
/// the window's own rolling span is the outer bound: a 5-hour reading is
/// certainly stale five hours later, whatever the provider meant.
fn window(saved: Option<Window>, span: u64, now: u64) -> Option<RateLimitWindow> {
    served(saved, span, now).map(|saved| RateLimitWindow {
        used_fraction: saved.used_fraction,
        resets_at: saved.resets_at,
    })
}

fn served(saved: Option<Window>, span: u64, now: u64) -> Option<Window> {
    let saved = saved?;
    let saved_at = saved.saved_at;
    let expires = match saved.resets_at {
        Some(resets_at) if resets_at > saved_at => resets_at.min(saved_at.saturating_add(span)),
        _ => saved_at.saturating_add(span),
    };
    (now < expires).then_some(saved)
}

fn store_window(window: RateLimitWindow, saved_at: u64) -> Window {
    Window {
        used_fraction: window.used_fraction,
        resets_at: window.resets_at,
        saved_at,
    }
}

fn now() -> u64 {
    SystemTime::now()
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
    #[derive(Deserialize)]
    struct BeforeAccounts {
        five_hour: Option<Window>,
        weekly: Option<Window>,
    }
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Schema>(&bytes).map(|file| file.schema) {
        Ok(SCHEMA) => serde_json::from_slice::<Accounts>(&bytes)
            .map(|file| file.accounts)
            .unwrap_or_default(),
        Ok(2) => serde_json::from_slice::<BeforeAccounts>(&bytes)
            .map(|file| {
                vec![Heard {
                    account: Account::Cli,
                    label: AccountLabel::default(),
                    five_hour: file.five_hour,
                    weekly: file.weekly,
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
        RateLimits {
            five_hour: window_at(five),
            weekly: window_at(weekly),
        }
    }

    fn window_at(used_fraction: f32) -> Option<RateLimitWindow> {
        Some(RateLimitWindow {
            used_fraction,
            resets_at: None,
        })
    }

    #[test]
    fn a_reported_reading_survives_a_relaunch() {
        let dir = scratch("relaunch");
        let mut cache = LimitCache::load(&dir);
        assert_eq!(cache.get(Provider::Claude, CLI), RateLimits::default());
        assert!(cache.remember(Provider::Claude, CLI, limits(0.52, 0.08)));
        // The same reading again is not a change worth a repaint.
        assert!(!cache.remember(Provider::Claude, CLI, limits(0.52, 0.08)));

        let loaded = LimitCache::load(&dir);
        assert_eq!(loaded.get(Provider::Claude, CLI), limits(0.52, 0.08));
        // One provider's cache says nothing about the other.
        assert_eq!(loaded.get(Provider::Codex, CLI), RateLimits::default());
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
        assert_eq!(loaded.get(Provider::Claude, &work), limits(0.9, 0.4));
        assert_eq!(loaded.get(Provider::Claude, &home), limits(0.1, 0.2));
        assert_eq!(loaded.get(Provider::Claude, CLI), RateLimits::default());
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
                    state.limits.five_hour.map(|w| w.used_fraction),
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
        let taken = state.limits.five_hour.unwrap().saved_at.unwrap();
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
        assert_eq!(cache.get(Provider::Claude, CLI), limits(0.52, 0.08));
        assert_eq!(
            cache.get(Provider::Claude, &held("a")),
            RateLimits::default()
        );

        cache.remember(Provider::Claude, &held("a"), limits(0.3, 0.3));
        let loaded = LimitCache::load(&dir);
        assert_eq!(loaded.get(Provider::Claude, CLI), limits(0.52, 0.08));
        assert_eq!(loaded.get(Provider::Claude, &held("a")), limits(0.3, 0.3));
    }

    #[test]
    fn a_window_that_has_rolled_over_reads_as_unknown_again() {
        let saved = |saved_at| {
            Some(Window {
                used_fraction: 0.9,
                resets_at: None,
                saved_at,
            })
        };
        let stale = saved(now() - WEEKLY - 1);
        assert_eq!(window(stale, FIVE_HOUR, now()), None);
        assert_eq!(window(stale, WEEKLY, now()), None);
        // A fresh weekly reading outlives a five-hour one taken with it.
        let recent = saved(now() - FIVE_HOUR - 1);
        assert_eq!(window(recent, FIVE_HOUR, now()), None);
        assert!(window(recent, WEEKLY, now()).is_some());
    }

    #[test]
    fn a_providers_own_reset_instant_expires_the_reading_early() {
        let saved_at = now() - 60;
        let saved = Some(Window {
            used_fraction: 0.4,
            resets_at: Some(saved_at + 30),
            saved_at,
        });
        assert_eq!(window(saved, FIVE_HOUR, now()), None);
        // A reset instant in units we cannot read is ignored, not obeyed.
        let opaque = Some(Window {
            used_fraction: 0.4,
            resets_at: Some(11),
            saved_at,
        });
        assert!(window(opaque, FIVE_HOUR, now()).is_some());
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
            assert_eq!(loaded.get(Provider::Claude, CLI), RateLimits::default());
            assert_eq!(loaded.get(Provider::Codex, CLI), limits(0.2, 0.3));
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
        assert_eq!(cache.get(Provider::Claude, CLI), limits(0.5, 0.1));
    }

    /// A report naming one window keeps the other, so the next report of
    /// it at the same use is no new crossing.
    #[test]
    fn a_one_window_report_keeps_the_other_and_does_not_rewarn() {
        let dir = scratch("one-window");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, CLI, limits(0.85, 0.1));
        let weekly_only = RateLimits {
            five_hour: None,
            weekly: window_at(0.2),
        };
        assert!(cache.remember(Provider::Claude, CLI, weekly_only));
        assert_eq!(cache.get(Provider::Claude, CLI), limits(0.85, 0.2));

        let before = cache.get(Provider::Claude, CLI);
        cache.remember(Provider::Claude, CLI, limits(0.85, 0.2));
        let after = cache.get(Provider::Claude, CLI);
        assert!(warnings(Provider::Claude, CLI, None, before, after, &[80, 95]).is_empty());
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
            heard.five_hour = heard.five_hour.map(|window| Window {
                saved_at: rolled_over,
                ..window
            });
        }
        let before = cache.get(Provider::Claude, CLI);
        assert!(cache.remember(Provider::Claude, CLI, limits(0.85, 0.1)));
        let after = cache.get(Provider::Claude, CLI);
        assert_eq!(
            warnings(Provider::Claude, CLI, None, before, after, &[80, 95])
                .into_iter()
                .map(|warning| (warning.window, warning.threshold))
                .collect::<Vec<_>>(),
            [(LimitWindow::FiveHour, 80)]
        );
    }

    #[test]
    fn a_rising_window_warns_once_per_threshold_it_crosses() {
        let thresholds = [80, 95];
        let crossed = |before, after| {
            warnings(Provider::Claude, CLI, None, before, after, &thresholds)
                .into_iter()
                .map(|warning| (warning.window, warning.threshold))
                .collect::<Vec<_>>()
        };
        assert_eq!(crossed(limits(0.5, 0.1), limits(0.79, 0.1)), []);
        assert_eq!(
            crossed(limits(0.79, 0.1), limits(0.8, 0.1)),
            [(LimitWindow::FiveHour, 80)]
        );
        // Already past it: the next report is not a second crossing.
        assert_eq!(crossed(limits(0.8, 0.1), limits(0.9, 0.1)), []);
        // A jump past both says the higher one, once.
        assert_eq!(
            crossed(limits(0.5, 0.5), limits(0.5, 0.97)),
            [(LimitWindow::Weekly, 95)]
        );
        // Falling back (a reset) is no warning; rising again is a new one.
        assert_eq!(crossed(limits(0.9, 0.1), limits(0.1, 0.1)), []);
        assert_eq!(
            crossed(limits(0.1, 0.1), limits(0.85, 0.1)),
            [(LimitWindow::FiveHour, 80)]
        );
    }

    #[test]
    fn a_warning_names_its_account() {
        let first = RateLimits {
            five_hour: window_at(0.83),
            weekly: None,
        };
        let work = held("work");
        let warned = warnings(
            Provider::Claude,
            &work,
            Some("work@example.com"),
            RateLimits::default(),
            first,
            &[80, 95],
        );
        assert_eq!(
            warned,
            [AllowanceWarning {
                provider: Provider::Claude,
                account: work,
                name: Some("work@example.com".into()),
                window: LimitWindow::FiveHour,
                threshold: 80,
                used_fraction: 0.83,
            }]
        );
    }

    #[test]
    fn an_unknown_window_counts_from_nothing_and_says_nothing_after() {
        let first = RateLimits {
            five_hour: window_at(0.83),
            weekly: None,
        };
        let warned = warnings(
            Provider::Codex,
            CLI,
            None,
            RateLimits::default(),
            first,
            &[80, 95],
        );
        assert_eq!(
            warned,
            [AllowanceWarning {
                provider: Provider::Codex,
                account: Account::Cli,
                name: None,
                window: LimitWindow::FiveHour,
                threshold: 80,
                used_fraction: 0.83,
            }]
        );
        assert!(warnings(
            Provider::Codex,
            CLI,
            None,
            first,
            RateLimits::default(),
            &[80]
        )
        .is_empty());
        // No thresholds: the warnings are off.
        assert!(warnings(
            Provider::Codex,
            CLI,
            None,
            RateLimits::default(),
            first,
            &[]
        )
        .is_empty());
    }
}

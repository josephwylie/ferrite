//! The last subscription windows a provider reported, remembered across
//! Sessions and launches.
//!
//! Rate limits are an account fact, not a Thread's: the same 5-hour and
//! weekly budget covers every Thread on that provider. The transcript log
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

use ferrite_core::allowance::{AllowanceWarning, LimitWindow};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::RateLimits;
use ferrite_core::RateLimitWindow;

/// The rolling spans the two windows name, in seconds — the longest a
/// reading can possibly still describe when the provider gave no usable
/// reset instant.
const FIVE_HOUR: u64 = 5 * 60 * 60;
const WEEKLY: u64 = 7 * 24 * 60 * 60;

/// The cache file's shape. 2: each window keeps its own `saved_at`.
const SCHEMA: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
struct Window {
    used_fraction: f32,
    resets_at: Option<u64>,
    /// When this window was reported, in unix seconds — our own clock, so
    /// freshness never depends on a provider's units.
    saved_at: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
struct Snapshot {
    schema: u32,
    five_hour: Option<Window>,
    weekly: Option<Window>,
}

/// The warnings one change of reading earns: per window, the highest
/// threshold `before` was under and `after` reaches — one, however many a
/// jump passes. A window unknown before (the first reading, or a fresh
/// window after the last rolled over) counts from nothing; one unknown
/// after says nothing.
pub(crate) fn warnings(
    provider: Provider,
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
            window,
            threshold,
            used_fraction: after,
        })
    })
    .collect()
}

pub(crate) struct LimitCache {
    dir: PathBuf,
    claude: Option<Snapshot>,
    codex: Option<Snapshot>,
    grok: Option<Snapshot>,
    gemini: Option<Snapshot>,
}

impl LimitCache {
    /// Missing, corrupt, or newer-schema caches leave that provider
    /// unknown. Loading never writes.
    pub(crate) fn load(store: &Path) -> Self {
        let dir = store.join("rate-limits");
        Self {
            claude: read(&dir.join("claude.json")),
            codex: read(&dir.join("codex.json")),
            grok: read(&dir.join("grok.json")),
            gemini: read(&dir.join("gemini.json")),
            dir,
        }
    }

    /// What this provider last reported, with any window that can no
    /// longer be the one measured dropped back to unknown.
    pub(crate) fn get(&self, provider: Provider) -> RateLimits {
        let Some(snapshot) = self.snapshot(provider) else {
            return RateLimits::default();
        };
        let now = now();
        RateLimits {
            five_hour: window(snapshot.five_hour, FIVE_HOUR, now),
            weekly: window(snapshot.weekly, WEEKLY, now),
        }
    }

    /// A reported window replaces the one remembered; a window the report
    /// does not name is kept, so a report with neither says nothing and one
    /// announcement cannot erase a usable reading. Disk failure must not
    /// discard the live answer.
    pub(crate) fn remember(&mut self, provider: Provider, limits: RateLimits) -> bool {
        if limits.five_hour.is_none() && limits.weekly.is_none() {
            return false;
        }
        let (known, name) = match provider {
            Provider::Claude => (&mut self.claude, "claude.json"),
            Provider::Codex => (&mut self.codex, "codex.json"),
            Provider::Grok => (&mut self.grok, "grok.json"),
            Provider::Gemini => (&mut self.gemini, "gemini.json"),
        };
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
        let snapshot = Snapshot {
            schema: SCHEMA,
            five_hour: merged(
                limits.five_hour,
                known.and_then(|known| known.five_hour),
                FIVE_HOUR,
            ),
            weekly: merged(limits.weekly, known.and_then(|known| known.weekly), WEEKLY),
        };
        // Providers repeat the same reading every turn; only a changed one
        // is worth the write, and only a changed one is worth a repaint.
        if *known == Some(snapshot) {
            return false;
        }
        *known = Some(snapshot);
        if let Err(error) = save(&self.dir.join(name), &snapshot) {
            ferrite_core::log!("could not save {provider:?} rate limits: {error}");
        }
        true
    }

    fn snapshot(&self, provider: Provider) -> Option<Snapshot> {
        match provider {
            Provider::Claude => self.claude,
            Provider::Codex => self.codex,
            Provider::Grok => self.grok,
            Provider::Gemini => self.gemini,
        }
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
    let saved = saved?;
    let saved_at = saved.saved_at;
    let expires = match saved.resets_at {
        Some(resets_at) if resets_at > saved_at => resets_at.min(saved_at.saturating_add(span)),
        _ => saved_at.saturating_add(span),
    };
    (now < expires).then_some(RateLimitWindow {
        used_fraction: saved.used_fraction,
        resets_at: saved.resets_at,
    })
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

fn read(path: &Path) -> Option<Snapshot> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok())
        .filter(|snapshot| snapshot.schema == SCHEMA)
}

fn save(path: &Path, snapshot: &Snapshot) -> io::Result<()> {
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
        fs::write(
            &tmp,
            serde_json::to_vec(snapshot).map_err(io::Error::other)?,
        )?;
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

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrite-limit-cache-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn limits(five: f32, weekly: f32) -> RateLimits {
        RateLimits {
            five_hour: Some(RateLimitWindow {
                used_fraction: five,
                resets_at: None,
            }),
            weekly: Some(RateLimitWindow {
                used_fraction: weekly,
                resets_at: None,
            }),
        }
    }

    #[test]
    fn a_reported_reading_survives_a_relaunch() {
        let dir = scratch("relaunch");
        let mut cache = LimitCache::load(&dir);
        assert_eq!(cache.get(Provider::Claude), RateLimits::default());
        assert!(cache.remember(Provider::Claude, limits(0.52, 0.08)));
        // The same reading again is not a change worth a repaint.
        assert!(!cache.remember(Provider::Claude, limits(0.52, 0.08)));

        let loaded = LimitCache::load(&dir);
        assert_eq!(loaded.get(Provider::Claude), limits(0.52, 0.08));
        // One provider's cache says nothing about the other.
        assert_eq!(loaded.get(Provider::Codex), RateLimits::default());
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
        cache.remember(Provider::Claude, limits(0.5, 0.1));
        cache.remember(Provider::Codex, limits(0.2, 0.3));
        let path = dir.join("rate-limits/claude.json");
        for bad in ["truncated", r#"{"schema":99}"#] {
            fs::write(&path, bad).unwrap();
            let loaded = LimitCache::load(&dir);
            assert_eq!(loaded.get(Provider::Claude), RateLimits::default());
            assert_eq!(loaded.get(Provider::Codex), limits(0.2, 0.3));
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
        cache.remember(Provider::Claude, limits(0.5, 0.1));
        assert!(!cache.remember(Provider::Claude, RateLimits::default()));
        assert_eq!(cache.get(Provider::Claude), limits(0.5, 0.1));
    }

    /// A report naming one window keeps the other, so the next report of
    /// it at the same use is no new crossing.
    #[test]
    fn a_one_window_report_keeps_the_other_and_does_not_rewarn() {
        let dir = scratch("one-window");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, limits(0.85, 0.1));
        let weekly_only = RateLimits {
            five_hour: None,
            weekly: window_at(0.2),
        };
        assert!(cache.remember(Provider::Claude, weekly_only));
        assert_eq!(cache.get(Provider::Claude), limits(0.85, 0.2));

        let before = cache.get(Provider::Claude);
        cache.remember(Provider::Claude, limits(0.85, 0.2));
        let after = cache.get(Provider::Claude);
        assert!(warnings(Provider::Claude, before, after, &[80, 95]).is_empty());
    }

    /// A repeat keeps the first sighting, on disk as in memory; once that
    /// window has rolled over, the same use reported again is a new window
    /// and a new crossing.
    #[test]
    fn a_repeat_of_an_expired_window_is_a_new_reading() {
        let dir = scratch("expired-repeat");
        let mut cache = LimitCache::load(&dir);
        cache.remember(Provider::Claude, limits(0.85, 0.1));
        let first = cache.claude;
        assert!(!cache.remember(Provider::Claude, limits(0.85, 0.1)));
        assert!(LimitCache::load(&dir).claude == first);

        let rolled_over = now() - FIVE_HOUR - 1;
        if let Some(snapshot) = cache.claude.as_mut() {
            snapshot.five_hour = snapshot.five_hour.map(|window| Window {
                saved_at: rolled_over,
                ..window
            });
        }
        let before = cache.get(Provider::Claude);
        assert!(cache.remember(Provider::Claude, limits(0.85, 0.1)));
        let after = cache.get(Provider::Claude);
        assert_eq!(
            warnings(Provider::Claude, before, after, &[80, 95])
                .into_iter()
                .map(|warning| (warning.window, warning.threshold))
                .collect::<Vec<_>>(),
            [(LimitWindow::FiveHour, 80)]
        );
    }

    fn window_at(used_fraction: f32) -> Option<RateLimitWindow> {
        Some(RateLimitWindow {
            used_fraction,
            resets_at: None,
        })
    }

    #[test]
    fn a_rising_window_warns_once_per_threshold_it_crosses() {
        let thresholds = [80, 95];
        let reading = |five, weekly| RateLimits {
            five_hour: window_at(five),
            weekly: window_at(weekly),
        };
        let crossed = |before, after| {
            warnings(Provider::Claude, before, after, &thresholds)
                .into_iter()
                .map(|warning| (warning.window, warning.threshold))
                .collect::<Vec<_>>()
        };
        assert_eq!(crossed(reading(0.5, 0.1), reading(0.79, 0.1)), []);
        assert_eq!(
            crossed(reading(0.79, 0.1), reading(0.8, 0.1)),
            [(LimitWindow::FiveHour, 80)]
        );
        // Already past it: the next report is not a second crossing.
        assert_eq!(crossed(reading(0.8, 0.1), reading(0.9, 0.1)), []);
        // A jump past both says the higher one, once.
        assert_eq!(
            crossed(reading(0.5, 0.5), reading(0.5, 0.97)),
            [(LimitWindow::Weekly, 95)]
        );
        // Falling back (a reset) is no warning; rising again is a new one.
        assert_eq!(crossed(reading(0.9, 0.1), reading(0.1, 0.1)), []);
        assert_eq!(
            crossed(reading(0.1, 0.1), reading(0.85, 0.1)),
            [(LimitWindow::FiveHour, 80)]
        );
    }

    #[test]
    fn an_unknown_window_counts_from_nothing_and_says_nothing_after() {
        let first = RateLimits {
            five_hour: window_at(0.83),
            weekly: None,
        };
        let warned = warnings(Provider::Codex, RateLimits::default(), first, &[80, 95]);
        assert_eq!(
            warned,
            [AllowanceWarning {
                provider: Provider::Codex,
                window: LimitWindow::FiveHour,
                threshold: 80,
                used_fraction: 0.83,
            }]
        );
        assert!(warnings(Provider::Codex, first, RateLimits::default(), &[80]).is_empty());
        // No thresholds: the warnings are off.
        assert!(warnings(Provider::Codex, RateLimits::default(), first, &[]).is_empty());
    }
}

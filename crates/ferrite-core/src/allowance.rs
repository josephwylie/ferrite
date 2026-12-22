//! An account's subscription windows (ADR 0022, ADR 0055): which windows
//! a provider meters, how much of each is used, and a use rising past one
//! of the operator's thresholds. Reading and remembering them are the
//! Server's (`providers::limits`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::provider::Provider;

/// Which window of an account: how long it runs, and what it meters where
/// that is not every model, in the provider's own words (`Opus`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LimitWindow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub minutes: u32,
}

impl LimitWindow {
    pub fn lasting(minutes: u32) -> Self {
        Self {
            scope: None,
            minutes,
        }
    }

    pub fn five_hour() -> Self {
        Self::lasting(5 * 60)
    }

    pub fn weekly() -> Self {
        Self::lasting(7 * 24 * 60)
    }

    /// This window for `scope` alone.
    pub fn of(self, scope: impl Into<String>) -> Self {
        Self {
            scope: Some(scope.into()),
            ..self
        }
    }

    pub fn span(&self) -> Duration {
        Duration::from_secs(u64::from(self.minutes) * 60)
    }

    /// Its length in words: `5-hour`, `Weekly`, `30-day`.
    pub fn length(&self) -> String {
        const DAY: u32 = 24 * 60;
        match self.minutes {
            minutes if minutes == 7 * DAY => "Weekly".into(),
            minutes if minutes == DAY => "Daily".into(),
            minutes if minutes % DAY == 0 => format!("{}-day", minutes / DAY),
            minutes if minutes % 60 == 0 => format!("{}-hour", minutes / 60),
            minutes => format!("{minutes}-minute"),
        }
    }

    /// `Weekly`, `Weekly \u{b7} Opus`.
    pub fn name(&self) -> String {
        match &self.scope {
            Some(scope) => format!("{} \u{b7} {scope}", self.length()),
            None => self.length(),
        }
    }
}

/// One window as last reported, its use normalized to a fraction.
#[derive(Clone, Debug, PartialEq)]
pub struct RateLimitWindow {
    pub window: LimitWindow,
    pub used_fraction: f32,
    /// The provider's own reset instant. The providers disagree on its
    /// units: read it through `remaining`.
    pub resets_at: Option<u64>,
    /// When the Server took the reading, in unix seconds. Absent from a
    /// Session's own report and from a Server before accounts.
    pub saved_at: Option<u64>,
}

impl RateLimitWindow {
    pub fn new(window: LimitWindow, used_fraction: f32, resets_at: Option<u64>) -> Self {
        Self {
            window,
            used_fraction,
            resets_at,
            saved_at: None,
        }
    }

    /// How long until it resets. Only a reset inside the window's own span
    /// is read as a unix instant: a guess is worse than none.
    pub fn remaining(&self, now: SystemTime) -> Option<Duration> {
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        self.resets_at?
            .checked_sub(now)
            .map(Duration::from_secs)
            .filter(|left| !left.is_zero() && *left <= self.window.span())
    }

    /// Where even spending would put its use now: the share of the window
    /// already gone.
    pub fn pace(&self, now: SystemTime) -> Option<f32> {
        let left = self.remaining(now)?;
        Some(1. - left.as_secs_f32() / self.window.span().as_secs_f32())
    }
}

/// An account's windows, one reading each: those for every model first,
/// shortest first, then those for some models alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Kept", into = "Kept")]
pub struct RateLimits(Vec<RateLimitWindow>);

impl RateLimits {
    pub fn iter(&self) -> std::slice::Iter<'_, RateLimitWindow> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, window: &LimitWindow) -> Option<&RateLimitWindow> {
        self.iter().find(|each| each.window == *window)
    }

    /// `reading` takes the place of its window's last one.
    pub fn put(&mut self, reading: RateLimitWindow) {
        match self
            .0
            .binary_search_by(|each| each.window.cmp(&reading.window))
        {
            Ok(at) => self.0[at] = reading,
            Err(at) => self.0.insert(at, reading),
        }
    }

    /// Take each reading of `newer`, keeping the windows it does not name.
    pub fn merge(&mut self, newer: RateLimits) {
        newer.0.into_iter().for_each(|reading| self.put(reading));
    }

    pub fn retain(&mut self, keep: impl FnMut(&RateLimitWindow) -> bool) {
        self.0.retain(keep);
    }
}

impl FromIterator<RateLimitWindow> for RateLimits {
    fn from_iter<T: IntoIterator<Item = RateLimitWindow>>(readings: T) -> Self {
        let mut limits = Self::default();
        readings.into_iter().for_each(|reading| limits.put(reading));
        limits
    }
}

impl<const N: usize> From<[RateLimitWindow; N]> for RateLimits {
    fn from(readings: [RateLimitWindow; N]) -> Self {
        readings.into_iter().collect()
    }
}

/// `RateLimits` as the wire and the files hold it. The two windows Ferrite
/// has always kept have fields of their own, so an older Server, window or
/// file reads and is read; every other window stands in `others`.
#[derive(Serialize, Deserialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    five_hour: Option<KeptWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weekly: Option<KeptWindow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    others: Vec<KeptOther>,
}

#[derive(Serialize, Deserialize)]
struct KeptWindow {
    used_fraction: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resets_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_at: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct KeptOther {
    #[serde(flatten)]
    window: LimitWindow,
    #[serde(flatten)]
    reading: KeptWindow,
}

impl KeptWindow {
    fn of(self, window: LimitWindow) -> RateLimitWindow {
        RateLimitWindow {
            window,
            used_fraction: self.used_fraction,
            resets_at: self.resets_at,
            saved_at: self.saved_at,
        }
    }
}

impl From<Kept> for RateLimits {
    fn from(kept: Kept) -> Self {
        let five_hour = kept.five_hour.map(|each| each.of(LimitWindow::five_hour()));
        let weekly = kept.weekly.map(|each| each.of(LimitWindow::weekly()));
        let others = kept
            .others
            .into_iter()
            .map(|each| each.reading.of(each.window));
        five_hour.into_iter().chain(weekly).chain(others).collect()
    }
}

impl From<RateLimits> for Kept {
    fn from(limits: RateLimits) -> Self {
        let mut kept = Self {
            five_hour: None,
            weekly: None,
            others: Vec::new(),
        };
        for RateLimitWindow {
            window,
            used_fraction,
            resets_at,
            saved_at,
        } in limits.0
        {
            let reading = KeptWindow {
                used_fraction,
                resets_at,
                saved_at,
            };
            if window == LimitWindow::five_hour() {
                kept.five_hour = Some(reading);
            } else if window == LimitWindow::weekly() {
                kept.weekly = Some(reading);
            } else {
                kept.others.push(KeptOther { window, reading });
            }
        }
        kept
    }
}

/// A window's use rising across one of the operator's thresholds, on one
/// account of the provider (ADR 0055).
#[derive(Clone, Debug, PartialEq)]
pub struct AllowanceWarning {
    pub provider: Provider,
    pub account: Account,
    /// The account's name, when its CLI reported one.
    pub name: Option<String>,
    pub window: LimitWindow,
    /// The highest threshold crossed, in percent.
    pub threshold: u8,
    pub used_fraction: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 3_600;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn a_window_is_named_by_its_length_and_the_providers_own_scope() {
        assert_eq!(LimitWindow::five_hour().name(), "5-hour");
        assert_eq!(LimitWindow::weekly().name(), "Weekly");
        assert_eq!(
            LimitWindow::weekly().of("Opus").name(),
            "Weekly \u{b7} Opus"
        );
        assert_eq!(LimitWindow::lasting(30 * 24 * 60).name(), "30-day");
        assert_eq!(LimitWindow::lasting(24 * 60).name(), "Daily");
        assert_eq!(LimitWindow::lasting(90).name(), "90-minute");
    }

    #[test]
    fn the_pace_is_the_share_of_the_window_gone() {
        let now = 1_800_000_000;
        let resets = |resets_at| RateLimitWindow::new(LimitWindow::five_hour(), 0.5, resets_at);
        assert_eq!(resets(Some(now + 2 * HOUR)).pace(at(now)), Some(0.6));
        assert_eq!(resets(Some(now + 5 * HOUR)).pace(at(now)), Some(0.));
        for unread in [
            None,
            Some(11),
            Some(now),
            Some(now + 6 * HOUR),
            Some(now * 1_000),
        ] {
            assert_eq!(resets(unread).pace(at(now)), None, "{unread:?}");
        }
    }

    /// The shape every Ferrite before named windows wrote and reads.
    #[test]
    fn the_first_two_windows_keep_their_old_fields() {
        let old = r#"{"five_hour":{"used_fraction":0.5,"resets_at":9},"weekly":{"used_fraction":0.25,"saved_at":7}}"#;
        let limits: RateLimits = serde_json::from_str(old).unwrap();
        assert_eq!(
            limits.get(&LimitWindow::five_hour()).unwrap().resets_at,
            Some(9)
        );
        assert_eq!(
            limits.get(&LimitWindow::weekly()).unwrap().saved_at,
            Some(7)
        );
        assert_eq!(serde_json::to_string(&limits).unwrap(), old);
        // A Server's hand-off held them as a pair.
        let pair =
            r#"[{"used_fraction":0.5,"resets_at":9},{"used_fraction":0.25,"resets_at":null}]"#;
        let handed: RateLimits = serde_json::from_str(pair).unwrap();
        assert_eq!(
            handed.get(&LimitWindow::weekly()).unwrap().used_fraction,
            0.25
        );
        let null: RateLimits = serde_json::from_str(r#"{"five_hour":null,"weekly":null}"#).unwrap();
        assert!(null.is_empty());
    }

    #[test]
    fn every_other_window_comes_back_beside_them() {
        let limits = RateLimits::from([
            RateLimitWindow::new(LimitWindow::weekly().of("Opus"), 0.75, Some(9)),
            RateLimitWindow::new(LimitWindow::weekly(), 0.25, Some(9)),
            RateLimitWindow::new(LimitWindow::lasting(1_440), 0.5, None),
        ]);
        let sent = serde_json::to_value(&limits).unwrap();
        assert_eq!(sent["weekly"]["used_fraction"], 0.25);
        assert_eq!(serde_json::from_value::<RateLimits>(sent).unwrap(), limits);
        let names: Vec<_> = limits.iter().map(|each| each.window.name()).collect();
        assert_eq!(names, ["Daily", "Weekly", "Weekly \u{b7} Opus"]);
    }
}

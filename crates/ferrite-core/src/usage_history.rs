//! What a computer's provider CLIs spent, by half hour and model, as its Server
//! counts it from their history files, and what that would have cost at
//! API prices (`prices`). No vendor charges it on a subscription: a cost
//! here is an estimate, and a model with no known price has none.

use serde::{Deserialize, Serialize};

use crate::provider::Provider;

pub mod prices;
pub mod totals;

/// Tokens by how a vendor charges them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tokens {
    /// Input neither read from the cache nor written to it.
    #[serde(skip_serializing_if = "is_default")]
    pub input: u64,
    /// Input read from the cache.
    #[serde(skip_serializing_if = "is_default")]
    pub cached: u64,
    /// Input written to the cache for its short life.
    #[serde(skip_serializing_if = "is_default")]
    pub written: u64,
    /// Input written to it for its long one, which costs more.
    #[serde(skip_serializing_if = "is_default")]
    pub written_long: u64,
    /// Output, the reasoning in it included.
    #[serde(skip_serializing_if = "is_default")]
    pub output: u64,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.prompt() + self.output
    }

    /// The whole prompt, cached or not: what a price by length goes by.
    pub fn prompt(&self) -> u64 {
        self.input + self.cached + self.written + self.written_long
    }

    fn each(&mut self, other: &Tokens, change: impl Fn(u64, u64) -> u64) {
        self.input = change(self.input, other.input);
        self.cached = change(self.cached, other.cached);
        self.written = change(self.written, other.written);
        self.written_long = change(self.written_long, other.written_long);
        self.output = change(self.output, other.output);
    }

    pub fn add(&mut self, other: &Tokens) {
        self.each(other, u64::saturating_add);
    }

    /// The larger of each: two partial records of one request.
    pub fn merge(&mut self, other: &Tokens) {
        self.each(other, u64::max);
    }
}

/// How fast a request was served, which a vendor charges more for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
    /// One a newer Server knows: no price is.
    #[serde(other)]
    Unknown,
}

/// What makes two requests of a half hour one line: they are priced alike.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Kind {
    pub provider: Provider,
    pub model: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub speed: Speed,
    /// Its prompt was past the length its model charges more from.
    #[serde(default, skip_serializing_if = "is_default")]
    pub long: bool,
}

/// A half hour's tokens of one kind: a window's own hours and days start
/// on one in nearly every time zone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    /// When it began, in unix seconds.
    pub at: i64,
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(flatten)]
    pub tokens: Tokens,
}

/// A computer's count, as far as it has got.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageHistory {
    pub spent: Vec<Spent>,
    /// The history files still to be read: none once the count is whole.
    #[serde(default)]
    pub unread: usize,
    /// The files are being looked at now: a later ask may be told more.
    #[serde(default, skip_serializing_if = "is_default")]
    pub reading: bool,
    /// The same for every Server that counts these files, so what two of
    /// them say is counted once. 0 where it is not known.
    #[serde(default, skip_serializing_if = "is_default")]
    pub origin: u64,
}

/// `counts` without a second one of the same files; of two, the one that
/// got further.
pub fn distinct<'a>(counts: impl IntoIterator<Item = &'a UsageHistory>) -> Vec<&'a UsageHistory> {
    let mut kept: Vec<&UsageHistory> = Vec::new();
    for count in counts {
        match kept.iter_mut().find(|other| count.origin != 0 && other.origin == count.origin) {
            Some(other) if count.unread < other.unread => *other = count,
            Some(_) => {}
            None => kept.push(count),
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_computers_files_are_counted_once_however_many_servers_count_them() {
        let count = |origin, unread| UsageHistory { origin, unread, ..UsageHistory::default() };
        let (halfway, whole, other) = (count(7, 3), count(7, 0), count(8, 0));
        assert_eq!(distinct([&halfway, &other, &whole]), [&whole, &other]);
        let unknown = count(0, 0);
        assert_eq!(distinct([&unknown, &unknown]).len(), 2, "nothing says they are the same");
    }
}

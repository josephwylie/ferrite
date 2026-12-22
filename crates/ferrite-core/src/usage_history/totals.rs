//! The Usage page's sums: what the counts of one computer or more come to
//! over a range that ends now, by its hours or days and by its models.

use chrono::{DateTime, Days, Local, TimeZone};

use super::prices::{self, Cost};
use super::{Kind, Tokens, UsageHistory};
use crate::provider::Provider;

/// How far back a page looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Range {
    Day,
    Week,
    #[default]
    Month,
    Quarter,
}

impl Range {
    pub const ALL: [Range; 4] = [Range::Day, Range::Week, Range::Month, Range::Quarter];

    /// Its columns: hours for a day, days for the rest.
    fn columns(self) -> usize {
        match self {
            Range::Day => 24,
            Range::Week => 7,
            Range::Month => 30,
            Range::Quarter => 90,
        }
    }
}

/// Some tokens and what those with a price cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub tokens: Tokens,
    pub cost: Cost,
    /// The tokens among them no price is known for.
    pub unpriced: u64,
}

impl Sum {
    fn take(&mut self, kind: &Kind, tokens: &Tokens) {
        self.tokens.add(tokens);
        match prices::cost(kind, tokens) {
            Some(cost) => self.cost.add(&cost),
            None => self.unpriced += tokens.total(),
        }
    }

    /// What it cost, where a price is known for any of it.
    pub fn dollars(&self) -> Option<f64> {
        (self.tokens.total() > self.unpriced).then(|| self.cost.total())
    }
}

/// An hour or a day of the range.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub at: DateTime<Local>,
    pub claude: Sum,
    pub codex: Sum,
}

impl Column {
    pub fn all(&self) -> Sum {
        let mut all = self.claude;
        all.tokens.add(&self.codex.tokens);
        all.cost.add(&self.codex.cost);
        all.unpriced += self.codex.unpriced;
        all
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub provider: Provider,
    /// As its vendor names it, without a snapshot's date.
    pub id: String,
    pub sum: Sum,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub all: Sum,
    /// Oldest first, the last one now's.
    pub columns: Vec<Column>,
    /// The dearest first, then those without a price by their tokens.
    pub models: Vec<Model>,
}

/// What `counts` hold of the `range` that ends `now`.
pub fn totals<'a>(counts: impl IntoIterator<Item = &'a UsageHistory>, range: Range, now: DateTime<Local>) -> Totals {
    let columns = range.columns();
    let hour = |at: DateTime<Local>| (at.timestamp() + i64::from(at.offset().local_minus_utc())).div_euclid(3600);
    let starts: Vec<DateTime<Local>> = (0..columns)
        .rev()
        .map(|back| match range {
            Range::Day => {
                let past = (now.timestamp() + i64::from(now.offset().local_minus_utc())).rem_euclid(3600);
                now - chrono::Duration::seconds(past + 3600 * back as i64)
            }
            _ => {
                let day = now.date_naive() - Days::new(back as u64);
                // A day that starts at one, where the clocks go forward at
                // midnight.
                let start = (0..3).find_map(|hour| Local.from_local_datetime(&day.and_hms_opt(hour, 0, 0)?).earliest());
                start.unwrap_or(now)
            }
        })
        .collect();
    let mut totals = Totals {
        columns: starts.into_iter().map(|at| Column { at, claude: Sum::default(), codex: Sum::default() }).collect(),
        ..Totals::default()
    };
    for spent in counts.into_iter().flat_map(|count| &count.spent) {
        let Some(at) = Local.timestamp_opt(spent.at, 0).single() else {
            continue;
        };
        let back = match range {
            Range::Day => hour(now) - hour(at),
            _ => (now.date_naive() - at.date_naive()).num_days(),
        };
        // A computer whose clock is ahead has nothing here past now.
        let Some(column) = usize::try_from(back.max(0)).ok().and_then(|back| columns.checked_sub(back + 1)) else {
            continue;
        };
        let side = match spent.kind.provider {
            Provider::Claude => &mut totals.columns[column].claude,
            Provider::Codex => &mut totals.columns[column].codex,
            // Neither keeps a history that says what it spent.
            Provider::Grok | Provider::Gemini => continue,
        };
        side.take(&spent.kind, &spent.tokens);
        totals.all.take(&spent.kind, &spent.tokens);
        let id = prices::undated(&spent.kind.model);
        let at = totals.models.iter().position(|model| model.provider == spent.kind.provider && model.id == id);
        let at = at.unwrap_or_else(|| {
            totals.models.push(Model { provider: spent.kind.provider, id: id.to_string(), sum: Sum::default() });
            totals.models.len() - 1
        });
        totals.models[at].sum.take(&spent.kind, &spent.tokens);
    }
    totals.models.sort_by(|a, b| {
        let dollars = |model: &Model| model.sum.dollars().unwrap_or(-1.0);
        dollars(b).total_cmp(&dollars(a)).then(b.sum.tokens.total().cmp(&a.sum.tokens.total()))
    });
    totals
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_history::{Speed, Spent};

    fn spent(at: DateTime<Local>, provider: Provider, model: &str, output: u64) -> Spent {
        Spent {
            at: at.timestamp(),
            kind: Kind { provider, model: model.into(), speed: Speed::Standard, long: false },
            tokens: Tokens { output, ..Tokens::default() },
        }
    }

    fn noon() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 22, 12, 40, 0).unwrap()
    }

    fn sum(spent: Vec<Spent>, range: Range) -> Totals {
        totals([&UsageHistory { spent, ..UsageHistory::default() }], range, noon())
    }

    #[test]
    fn a_range_ends_with_now_and_leaves_out_what_came_before_it() {
        let opus = |hours| spent(noon() - chrono::Duration::hours(hours), Provider::Claude, "claude-opus-5-6", 1_000_000);
        let day = sum(vec![opus(0), opus(23), opus(24)], Range::Day);
        assert_eq!(day.columns.len(), 24);
        assert_eq!(day.columns[23].claude.dollars(), Some(20.0));
        assert_eq!(day.columns[0].claude.dollars(), Some(20.0));
        assert_eq!(day.all.dollars(), Some(40.0));
        let week = sum(vec![opus(0), opus(13), opus(6 * 24), opus(7 * 24)], Range::Week);
        assert_eq!(week.columns[6].claude.tokens.output, 1_000_000, "since midnight");
        assert_eq!(week.columns[5].claude.tokens.output, 1_000_000);
        assert_eq!(week.all.tokens.output, 3_000_000);
    }

    #[test]
    fn a_models_snapshots_are_one_row_and_the_dearest_is_first() {
        let totals = sum(
            vec![
                spent(noon(), Provider::Codex, "unlisted", 9_000_000),
                spent(noon(), Provider::Claude, "claude-haiku-4-5-20251001", 1_000_000),
                spent(noon(), Provider::Claude, "claude-haiku-4-5", 1_000_000),
                spent(noon(), Provider::Claude, "claude-opus-5-6", 1_000_000),
            ],
            Range::Month,
        );
        let rows: Vec<_> = totals.models.iter().map(|model| (model.id.as_str(), model.sum.dollars())).collect();
        assert_eq!(rows, [("claude-opus-5-6", Some(20.0)), ("claude-haiku-4-5", Some(10.0)), ("unlisted", None)]);
        assert_eq!((totals.all.dollars(), totals.all.unpriced), (Some(30.0), 9_000_000));
    }
}

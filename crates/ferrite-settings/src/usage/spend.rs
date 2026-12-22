//! Cost and Tokens: the range's total, its hours or days as bars by
//! provider, and a table of its models, its hours or days, or its types of
//! tokens. A cost is the API's price for the tokens (`prices`), which no
//! subscription charges, and is named an estimate; what has no known price
//! shows its tokens and no cost.

use ferrite_core::models::display_name;
use ferrite_core::provider::Provider;
use ferrite_core::usage_history::distinct;
use ferrite_core::usage_history::prices::Cost;
use ferrite_core::usage_history::totals::{Column, Model, Range, Sum};
use ferrite_pane::pane::compact_count;
use ferrite_ui::components::{Tip as _, row_button, tabular};
use ferrite_ui::controls;
use ferrite_ui::provider::Origin;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, SharedString, div, px, relative, rgb};

use super::{Count, Shown, UsageView, tab};
use crate::accounts::percent;

/// The bars stand as high as this many of the table's rows.
const PLOT_ROWS: u8 = 7;
const PLOT_H: f32 = PLOT_ROWS as f32 * ROW;
const BAR_W: f32 = CTL_SM;
/// The widest amount beside the bars, and a table's number.
const AXIS_W: f32 = AGE_W + AGE_W;
const NUMBER_W: f32 = MODEL_PICKER_RAIL_W;
/// At most this many lines of the grid and labels under the bars.
const GRID_LINES: f64 = 4.;
const LABELS: usize = 8;
/// What stands for nothing.
const NONE: &str = "\u{2013}";
const NO_PRICE: &str = "No known price";

/// What the table's rows are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    Model,
    Time,
    Type,
}

/// The providers whose CLIs keep a history that says what they spent.
const PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];

fn side(column: &Column, provider: Provider) -> &Sum {
    match provider {
        Provider::Codex => &column.codex,
        _ => &column.claude,
    }
}

impl UsageView {
    pub(super) fn spend(&self, cx: &mut Context<Self>) -> Div {
        let nothing = self.totals.all.tokens.total() == 0;
        let unread = distinct(self.histories()).iter().map(|count| count.unread).sum();
        if nothing {
            let failure = self.counts.iter().find_map(|count| count.failure.clone());
            let waiting = self.counts.is_empty()
                || self.counts.iter().any(|count| count.history.is_none() && count.failure.is_none());
            let word = match &failure {
                _ if waiting || unread > 0 => "Reading\u{2026}",
                Some(_) => "Not reported",
                None => "No history",
            };
            let word = div().id("usage-nothing").debug_selector(|| "usage-nothing".into()).child(word);
            let word = match failure {
                Some(failure) => word.tip(failure),
                None => word,
            };
            return div().text_color(rgb(TEXT_3)).child(word);
        }
        div()
            .flex()
            .flex_col()
            .child(self.stats(unread))
            .child(self.chart())
            .child(self.table_tabs(cx))
            .child(match self.by {
                By::Model => self.models(cx),
                By::Time => self.times(),
                By::Type => types(&self.totals.all),
            })
    }

    /// `sum` as what the page shows measures it.
    fn measure(&self, sum: &Sum) -> f64 {
        match self.shown {
            Shown::Tokens => sum.tokens.total() as f64,
            _ => sum.cost.total(),
        }
    }

    fn say(&self, amount: f64) -> String {
        match self.shown {
            Shown::Tokens => tokens(amount as u64),
            _ => dollars(amount),
        }
    }

    /// The total and what it is made of, their names on one line, and the
    /// bars' legend.
    fn stats(&self, unread: usize) -> Div {
        let all = &self.totals.all;
        let used = &all.tokens;
        let (name, total, rest) = match self.shown {
            Shown::Tokens => (
                "Tokens",
                stat_value(tokens(used.total())),
                vec![
                    ("Uncached input", tokens(used.input)),
                    ("Cached input", tokens(used.cached)),
                    ("Cache writes", tokens(used.written + used.written_long)),
                    ("Output", tokens(used.output)),
                ],
            ),
            _ => (
                "API-price estimate",
                stat_value(cost(all)),
                [("Cache savings", dollars(all.cost.saved)), ("Tokens", tokens(used.total()))]
                    .into_iter()
                    .chain((all.unpriced > 0).then(|| (NO_PRICE, tokens(all.unpriced))))
                    .collect(),
            ),
        };
        let stat = |name: &'static str, value: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().text_color(rgb(TEXT_3)).child(name))
                .child(value)
        };
        let legend = PROVIDERS.into_iter().filter(|provider| {
            self.totals.columns.iter().any(|column| side(column, *provider).tokens.total() > 0)
        });
        div()
            .debug_selector(|| "usage-stats".into())
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(px(2. * S6))
            .pb(px(S5))
            .child(stat(name, total.text_size(px(T_2XL)).font_weight(W_STRONG).into_any_element()))
            .children(rest.into_iter().map(|(name, value)| {
                let value = tabular(div().line_height(px(CTL_SM)).text_size(px(T_MD)).font_weight(W_LABEL).child(value));
                stat(name, value.into_any_element())
            }))
            .child(
                div()
                    .ml_auto()
                    .self_end()
                    .flex()
                    .gap(px(S6))
                    .line_height(px(CTL_SM))
                    .text_color(rgb(TEXT_2))
                    .when(unread > 0, |end| {
                        let files = if unread == 1 { "file" } else { "files" };
                        end.child(tabular(
                            div()
                                .debug_selector(|| "usage-reading".into())
                                .text_color(rgb(TEXT_3))
                                .child(format!("Reading {unread} {files}\u{2026}")),
                        ))
                    })
                    .children(self.missing())
                    .children(legend.map(|provider| {
                        let (_, ink) = ferrite_ui::provider::mark(provider);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S3))
                            .child(div().size(px(S4)).rounded(px(R_TIGHT)).bg(rgb(ink)))
                            .child(ferrite_ui::provider::title(provider))
                    })),
            )
    }

    /// The computers the total is without, and under the pointer why.
    fn missing(&self) -> Option<AnyElement> {
        let missing: Vec<&Count> = self.counts.iter().filter(|count| count.history.is_none()).collect();
        let (first, rest) = missing.split_first()?;
        let word = match rest.len() {
            0 => format!("Without {}", first.name),
            more => format!("Without {} and {more} more", first.name),
        };
        let why = missing.iter().map(|count| {
            let why = count.failure.as_deref().unwrap_or("Reading\u{2026}");
            format!("{}: {why}", count.name)
        });
        let why = why.collect::<Vec<_>>().join("\n");
        let word = div().id("usage-missing").debug_selector(|| "usage-missing".into()).child(word);
        Some(word.text_color(rgb(TEXT_3)).tip(why).into_any_element())
    }

    /// The range's hours or days, each a bar of what every provider spent
    /// in it, over a grid of round amounts.
    fn chart(&self) -> Div {
        let columns = &self.totals.columns;
        let highest = columns.iter().map(|column| self.measure(&column.all())).fold(0., f64::max);
        let (step, top) = grid(highest);
        let share = |amount: f64| (amount / top) as f32;
        let lines = (0..=(top / step).round() as usize).map(|line| {
            let amount = step * line as f64;
            div()
                .absolute()
                .bottom(relative(share(amount)))
                .left_0()
                .right_0()
                .h(px(0.))
                .flex()
                .items_center()
                .gap(px(S4))
                .child(tabular(
                    div()
                        .w(px(AXIS_W - S4))
                        .flex()
                        .justify_end()
                        .text_size(px(T_XS))
                        .text_color(rgb(TEXT_3))
                        .child(div().debug_selector(move || format!("usage-axis-{line}")).child(self.mark(amount, top))),
                ))
                .child(div().flex_1().h(px(HAIRLINE_W)).bg(LINE))
        });
        let bars = columns.iter().enumerate().map(|(at, column)| {
            let parts = PROVIDERS.map(|provider| (provider, self.measure(side(column, provider))));
            let mut fact = self.time(column, true);
            for (provider, amount) in parts.iter().filter(|(_, amount)| *amount > 0.) {
                fact += &format!(" \u{b7} {} {}", ferrite_ui::provider::title(*provider), self.say(*amount));
            }
            let bar = parts.into_iter().rev().filter(|(_, amount)| *amount > 0.).map(|(provider, amount)| {
                let (_, ink) = ferrite_ui::provider::mark(provider);
                div().w_full().h(relative(share(amount))).min_h(px(HAIRLINE_W)).rounded(px(R_TIGHT)).bg(rgb(ink))
            });
            div()
                .id(("usage-column", at))
                .debug_selector(move || format!("usage-column-{at}"))
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(HAIRLINE_W))
                .hover(|column| column.bg(HOVER))
                .tip(fact)
                .child(
                    div()
                        .size_full()
                        .max_w(px(BAR_W))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .gap(px(S1))
                        .children(bar),
                )
        });
        let every = columns.len().div_ceil(LABELS);
        let labels = columns.chunks(every).map(|chunk| {
            div()
                .w(relative(chunk.len() as f32 / columns.len() as f32))
                .whitespace_nowrap()
                .overflow_hidden()
                // Under its own bar, where each has one.
                .when(every == 1, |label| label.flex().justify_center())
                .children(chunk.first().map(|first| self.time(first, false)))
        });
        div()
            .debug_selector(|| "usage-chart".into())
            .pt(px(S4))
            .child(
                div()
                    .relative()
                    .h(px(PLOT_H))
                    .children(lines)
                    .child(div().absolute().inset_0().left(px(AXIS_W)).flex().children(bars)),
            )
            .child(tabular(
                div()
                    .pl(px(AXIS_W))
                    .pt(px(S2))
                    .flex()
                    .text_size(px(T_XS))
                    .text_color(rgb(TEXT_3))
                    .children(labels),
            ))
    }

    /// A grid line's amount, as short as it goes where the grid ends at
    /// `top`: six digits of dollars are too wide written out.
    fn mark(&self, amount: f64, top: f64) -> String {
        match self.shown {
            Shown::Tokens => compact_count(amount as u64),
            _ if top >= 1e5 => format!("${}", compact_count(amount as u64)),
            _ if amount.fract() == 0. => format!("${}", grouped(amount as u64)),
            _ => format!("${amount:.2}"),
        }
    }

    /// An hour or a day's name: `3 pm`, `21 Dec`; `whole`, with its weekday.
    fn time(&self, column: &Column, whole: bool) -> String {
        let form = match (self.range, whole) {
            (Range::Day, _) => "%-I %P",
            (_, true) => "%a %-d %b",
            (_, false) => "%-d %b",
        };
        column.at.format(form).to_string()
    }

    /// What the table is by. Its words, not its tabs' edge, stand over the
    /// first column's.
    fn table_tabs(&self, cx: &mut Context<Self>) -> Div {
        let time = if self.range == Range::Day { "Hour" } else { "Day" };
        let tabs = [(By::Model, "Model"), (By::Time, time), (By::Type, "Type")].map(|(by, label)| {
            let id = format!("usage-by-{}", label.to_lowercase());
            tab(id, label, by == self.by, cx).on_click(cx.listener(move |view, _, _, cx| {
                view.by = by;
                view.open = None;
                cx.notify();
            }))
        });
        controls::segments(false).ml(px(-S4)).pt(px(S6)).children(tabs)
    }

    fn models(&self, cx: &mut Context<Self>) -> Div {
        let mut models: Vec<&Model> = self.totals.models.iter().collect();
        if self.shown == Shown::Tokens {
            models.sort_by_key(|model| std::cmp::Reverse(model.sum.tokens.total()));
        }
        let whole = self.measure(&self.totals.all);
        let rows = models.into_iter().map(|model| {
            let id = SharedString::from(format!("usage-model-{}", model.id));
            let selector = id.clone();
            let open = self.open.as_ref() == Some(&id);
            let share = match self.shown {
                Shown::Cost if model.sum.dollars().is_none() => NONE.into(),
                _ => share(self.measure(&model.sum), whole),
            };
            let (origin, called) = face(model);
            let words = format!("{id}-name");
            let name = div()
                .flex()
                .items_center()
                .gap(px(S4))
                .min_w_0()
                .child(origin.badge())
                .child(div().truncate().debug_selector(move || words).child(called));
            let press = id.clone();
            let line = cells(name, [share.into(), tokens(model.sum.tokens.total()).into(), priced(&id, &model.sum)]);
            let row = row_button(id, line, open, cx)
                .px_0()
                .debug_selector(move || selector.to_string())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.open = (!open).then(|| press.clone());
                    cx.notify();
                }));
            div()
                .border_t(px(HAIRLINE_W))
                .border_color(LINE)
                .child(row)
                .when(open, |row| {
                    let parts = parts(&model.sum).map(|(name, tokens, cost)| {
                        let name = div().pl(px(ICON + S4)).child(name);
                        div()
                            .h(px(CTL_SM))
                            .flex()
                            .items_center()
                            .text_color(rgb(TEXT_2))
                            .child(cells(name, [String::new().into(), tokens.into(), cost.into()]))
                    });
                    row.child(div().debug_selector(|| "usage-model-detail".into()).pb(px(S4)).children(parts))
                })
        });
        table(["Model", "Share", "Tokens", "Cost"]).children(rows)
    }

    /// The range's hours or days, the newest first.
    fn times(&self) -> Div {
        let time = if self.range == Range::Day { "Hour" } else { "Day" };
        let rows = self.totals.columns.iter().rev().enumerate().map(|(at, column)| {
            let all = column.all();
            let id = SharedString::from(format!("usage-time-{at}"));
            let selector = id.clone();
            let cell = |sum: &Sum| SharedString::from(self.say(self.measure(sum)));
            let numbers = [
                cell(&column.claude).into(),
                cell(&column.codex).into(),
                tokens(all.tokens.total()).into(),
                priced(&id, &all),
            ];
            row(cells(div().child(self.time(column, true)), numbers)).debug_selector(move || selector.to_string())
        });
        table([time, "Claude", "Codex", "Tokens", "Cost"]).children(rows)
    }
}

/// Whose a model is, and its name. One its CLI's vendor does not make ran
/// on a server the operator hosts, and is called what that server calls it.
fn face(model: &Model) -> (Origin, String) {
    let id = model.id.as_str();
    let vendors = match model.provider {
        Provider::Codex => {
            let numbered = id.strip_prefix('o').is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
            numbered || id.starts_with("gpt-") || id.starts_with("codex-")
        }
        _ => id.starts_with("claude-"),
    };
    match vendors {
        true => (Origin::Provider(model.provider), display_name(id)),
        false => (Origin::SelfHosted, id.to_string()),
    }
}

/// The range's tokens by how a vendor charges them.
fn types(all: &Sum) -> Div {
    let rows = parts(all).map(|(name, tokens, cost)| row(cells(div().child(name), [tokens.into(), cost.into()])));
    table(["Type", "Tokens", "Cost"]).children(rows)
}

/// Each type's name, tokens and cost.
fn parts(sum: &Sum) -> [(&'static str, String, String); 4] {
    let Cost { input, cached, written, output, .. } = sum.cost;
    let used = &sum.tokens;
    [
        ("Uncached input", tokens(used.input), dollars(input)),
        ("Cached input", tokens(used.cached), dollars(cached)),
        ("Cache writes", tokens(used.written + used.written_long), dollars(written)),
        ("Output", tokens(used.output), dollars(output)),
    ]
}

fn stat_value(value: String) -> Div {
    let value = div().debug_selector(|| "usage-total".into()).line_height(px(CTL_SM)).child(value);
    tabular(value)
}

/// What stands in a cell after the first.
enum Cell {
    Text(SharedString),
    /// Told under the pointer why there is no more to it.
    Told(SharedString, SharedString, SharedString),
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Cell::Text(text.into())
    }
}

impl From<SharedString> for Cell {
    fn from(text: SharedString) -> Self {
        Cell::Text(text)
    }
}

/// The cost of what the row `id` counts, which says when some of it has no
/// known price.
fn priced(id: &str, sum: &Sum) -> Cell {
    match sum.unpriced {
        0 => cost(sum).into(),
        unpriced if unpriced == sum.tokens.total() => Cell::Told(format!("{id}-cost").into(), NONE.into(), NO_PRICE.into()),
        unpriced => Cell::Told(
            format!("{id}-cost").into(),
            cost(sum).into(),
            format!("{} tokens have no known price", tokens(unpriced)).into(),
        ),
    }
}

/// A row's name and its numbers, each at the end of its column.
fn cells<const N: usize>(name: Div, numbers: [Cell; N]) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .text_size(px(T_SM))
        // What may be cut is cut to its line, which must hold a tail.
        .line_height(px(LH_SM))
        .child(name.flex_1().min_w_0().truncate())
        .children(numbers.into_iter().map(|cell| {
            let place = div().w(px(NUMBER_W)).min_w_0().flex().justify_end();
            tabular(match cell {
                Cell::Text(text) => place.child(text),
                Cell::Told(id, text, fact) => place.child(div().id(id).child(text).tip(fact)),
            })
        }))
}

fn row(cells: Div) -> Div {
    div()
        .h(px(ROW))
        .flex()
        .items_center()
        .border_t(px(HAIRLINE_W))
        .border_color(LINE)
        .text_color(rgb(TEXT_2))
        .child(cells)
}

/// A table under the names of its columns.
fn table<const N: usize>(names: [&'static str; N]) -> Div {
    let mut names = names.into_iter();
    let first = names.next().unwrap_or_default();
    let head = div()
        .w_full()
        .h(px(CTL_SM))
        .flex()
        .items_center()
        .text_color(rgb(TEXT_3))
        .child(div().flex_1().min_w_0().child(first))
        .children(names.map(|name| div().w(px(NUMBER_W)).min_w_0().flex().justify_end().child(name)));
    div().debug_selector(|| "usage-table".into()).flex().flex_col().child(head)
}

/// A step of 1, 2 or 5 tens that lays few lines, and the line at or over
/// `highest`.
fn grid(highest: f64) -> (f64, f64) {
    if highest <= 0. {
        return (1., 1.);
    }
    let tens = 10f64.powf((highest / GRID_LINES).log10().floor());
    let step = [1., 2., 5., 10.]
        .map(|of| of * tens)
        .into_iter()
        .find(|step| highest / step <= GRID_LINES)
        .unwrap_or(10. * tens);
    (step, (highest / step).ceil() * step)
}

/// How much of `whole` a part is: less than a hundredth as such.
fn share(part: f64, whole: f64) -> SharedString {
    match part / whole {
        share if share > 0. && share < 0.01 => "<1%".into(),
        share if share > 0. => percent(share as f32),
        _ => NONE.into(),
    }
}

fn cost(sum: &Sum) -> String {
    sum.dollars().map_or(NONE.into(), dollars)
}

/// `$1,204.60`; nothing as a dash, and less than a cent as such.
fn dollars(amount: f64) -> String {
    if amount <= 0. {
        return NONE.into();
    }
    if amount < 0.01 {
        return "<$0.01".into();
    }
    let cents = (amount * 100.).round() as u64;
    format!("${}.{:02}", grouped(cents / 100), cents % 100)
}

/// `1,204`.
fn grouped(whole: u64) -> String {
    let whole = whole.to_string();
    let mut grouped = String::new();
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

fn tokens(count: u64) -> String {
    match count {
        0 => NONE.into(),
        _ => compact_count(count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_amount_reads_as_money_and_nothing_as_a_dash() {
        for (amount, said) in [(0., NONE), (0.004, "<$0.01"), (0.996, "$1.00"), (12.3, "$12.30"), (1_234_567.891, "$1,234,567.89")] {
            assert_eq!(dollars(amount), said);
        }
        assert_eq!(tokens(0), NONE);
    }

    #[test]
    fn a_small_share_is_not_nothing() {
        for (part, whole, said) in [(0., 0., NONE), (0., 9., NONE), (0.02, 9., "<1%"), (4.5, 9., "50%"), (9., 9., "100%")] {
            assert_eq!(share(part, whole), said);
        }
    }

    #[test]
    fn the_grid_has_few_round_lines_and_holds_the_highest_bar() {
        for (highest, step, top) in [(0., 1., 1.), (3.2, 1., 4.), (41., 20., 60.), (400., 100., 400.), (1_300_000., 500_000., 1_500_000.)] {
            let (s, t) = grid(highest);
            assert!((s - step).abs() < 1e-6 && (t - top).abs() < 1e-6, "{highest}: {s} {t}");
        }
    }
}

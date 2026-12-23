//! The details card's groups for one Thread, as the window read them
//! (`CockpitView::details_content`), and their draw, the prototype's
//! `.groups`: Environment, Branch, Changes, Lineage, Context and Machine
//! load, each its head (`list_row::group_head`) over its rows, then `Choose
//! what to show`.

use ferrite_core::machine_load::MachineLoad;
use ferrite_ui::components::{meter, row_button};
use ferrite_ui::icons::{self, icon};
use ferrite_ui::list_row::{group_head, group_row};
use ferrite_ui::status_mark::Mark;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, ClickEvent, Div};

use super::lineage::Lineage;
use crate::pane::trail_diff_stat;
use crate::cell::{DetailsOpen, PaneAsk, PaneAsks};

/// Where a pull request stands, in one word: the Overview's PR row and
/// the details card's Branch row.
pub fn pr_state_word(pr: &ferrite_core::pull_request::PullRequest) -> &'static str {
    use ferrite_core::pull_request::PrState;
    match (pr.state, pr.draft) {
        (PrState::Merged, _) => "Merged",
        (PrState::Closed, _) => "Closed",
        (PrState::Open, true) => "Draft",
        (PrState::Open, false) => "Open",
    }
}

/// What a row's press does: show the checkout in the file manager, or
/// open a Panel tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Reveal(std::path::PathBuf),
    Surface(DetailsOpen),
}

/// A group's row, the prototype's `.gr`: its glyph, its line, the line
/// under it, and what a press on it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub glyph: &'static str,
    pub line: Line,
    pub under: Option<String>,
    pub action: Option<Action>,
}

/// A row's first line: words, or the Changes group's lines added and
/// removed, `+N −N` in the diff hues (`pane::trail_diff_stat`).
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Words(String),
    Tally { added: usize, removed: usize },
}

/// How much of its context window the conversation holds: its tokens, of
/// the window's size when the provider says it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextUse {
    pub tokens: u64,
    pub window: Option<u64>,
}

impl ContextUse {
    /// `27% used · 109.9k / 400k`, and the share used for the meter; with
    /// no window, `109.9k used` alone.
    fn reading(self) -> (String, Option<f32>) {
        match self.window.filter(|window| *window > 0) {
            Some(window) => {
                let used = self.tokens as f32 / window as f32;
                let words = format!(
                    "{:.0}% used \u{b7} {} / {}",
                    used * 100.,
                    count(self.tokens),
                    count(window)
                );
                (words, Some(used))
            }
            None => (format!("{} used", count(self.tokens)), None),
        }
    }
}

/// A count of tokens as the Context group says it: `999`, `109.9k`,
/// `400k`, `1.5M`.
fn count(tokens: u64) -> String {
    let (scaled, unit) = match tokens {
        0..=999 => return tokens.to_string(),
        1_000..=999_999 => (tokens as f64 / 1_000., "k"),
        _ => (tokens as f64 / 1_000_000., "M"),
    };
    let words = format!("{scaled:.1}");
    format!("{}{unit}", words.strip_suffix(".0").unwrap_or(&words))
}

/// The card's groups for one Thread, each `None` (Lineage empty) while its
/// menu hides it or the window has nothing for it.
pub struct Content {
    pub environment: Option<Row>,
    pub branch: Option<Row>,
    pub changes: Option<Row>,
    /// The shown Subject's Lineage.
    pub lineage: Lineage,
    pub context: Option<ContextUse>,
    /// Whether it shows its machine's load, which the card reads itself.
    pub load: bool,
    /// Its `Show more` presses (`DetailsCard::previous_pages`).
    pub previous_pages: usize,
}

impl Content {
    /// The groups in their order, `S1` apart, a head `S3` under the group
    /// before it, `S4` in at the sides and the foot; `Choose what to show`
    /// last, opening the card's menu.
    pub(super) fn render(&self, load: Option<&MachineLoad>, asks: &PaneAsks, cx: &gpui::App) -> Div {
        let row = |name: &'static str, row: &Option<Row>| {
            row.as_ref()
                .map(|row| (group_head(name, ""), vec![group(name, row, asks, cx)]))
        };
        let lineage = (!self.lineage.is_empty())
            .then(|| self.lineage.render(self.previous_pages, asks, cx));
        let context = self
            .context
            .map(|reading| (group_head("Context", ""), vec![context(reading)]));
        let groups = [
            row("Environment", &self.environment),
            row("Branch", &self.branch),
            row("Changes", &self.changes),
            lineage,
            context,
            load.map(|load| (group_head("Machine load", ""), super::load::rows(load))),
        ];
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .px(px(S4))
            .pb(px(S4));
        for (at, (head, rows)) in groups.into_iter().flatten().enumerate() {
            column = column
                .child(head.when(at > 0, |head| head.mt(px(S3))))
                .children(rows);
        }
        column.child(choose(asks, cx))
    }
}

/// `name`'s row: its glyph in `TEXT_3`, pressing where its action leads.
fn group(name: &'static str, row: &Row, asks: &PaneAsks, cx: &gpui::App) -> AnyElement {
    let selector = format!("details-{}", name.to_lowercase());
    let line = match &row.line {
        Line::Words(words) => words.clone().into_any_element(),
        Line::Tally { added, removed } => trail_diff_stat(*added, *removed).into_any_element(),
    };
    let face = group_row(
        selector.clone(),
        Some(Mark::Icon(row.glyph, TEXT_3)),
        line,
        row.under.clone().unwrap_or_default(),
        cx,
    )
    .debug_selector(move || selector.clone());
    match row.action.clone() {
        Some(Action::Reveal(path)) => face
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                crate::preview::open_original(&path, window, cx);
            })
            .into_any_element(),
        Some(Action::Surface(surface)) => face
            .on_click(asks.press(PaneAsk::Surface(surface)))
            .into_any_element(),
        None => face.into_any_element(),
    }
}

/// The Context group's body, `S4` in and `S3` over the next: the reading
/// in `T_SM` `TEXT_3`, and under it, `METER_TOP` down, its meter.
fn context(reading: ContextUse) -> AnyElement {
    let (words, used) = reading.reading();
    div()
        .debug_selector(|| "details-context".into())
        .px(px(S4))
        .pb(px(S3))
        .child(
            div()
                .text_size(px(T_SM))
                .line_height(px(LH_SM))
                .text_color(rgb(TEXT_3))
                .child(words),
        )
        .children(used.map(|used| meter(used, TEXT_2).mt(px(METER_TOP))))
        .into_any_element()
}

/// The card's last row, `.mi` in `T_SM`: the sliders and `Choose what to
/// show`, opening the menu of what the card shows where it was pressed.
fn choose(asks: &PaneAsks, cx: &gpui::App) -> AnyElement {
    let face = div()
        .flex()
        .items_center()
        .gap(px(S4))
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .child(icon(icons::SLIDERS, ICON_SM, TEXT_2))
        .child("Choose what to show");
    row_button("details-choose", face, false, cx)
        .debug_selector(|| "details-choose".into())
        .on_click(asks.on(|event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            Some(PaneAsk::DetailsMenu {
                at: event.position(),
            })
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Context group reads as the prototype's: the share used, then
    /// the tokens of the window, a whole thousand without its `.0`.
    #[test]
    fn the_context_group_reads_the_share_and_the_tokens() {
        let reading = |tokens, window| ContextUse { tokens, window }.reading();
        assert_eq!(
            reading(109_900, Some(400_000)),
            ("27% used \u{b7} 109.9k / 400k".into(), Some(0.27475))
        );
        assert_eq!(reading(1_500_000, None), ("1.5M used".into(), None));
        assert_eq!(reading(999, Some(0)), ("999 used".into(), None), "no window to share");
    }
}

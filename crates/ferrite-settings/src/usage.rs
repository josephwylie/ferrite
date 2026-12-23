//! Usage, in the board's place (as the PRs are): what the linked
//! computers' Claude and Codex spent, in dollars at API prices or in tokens
//! (`spend`), and how much of every account's allowance is used
//! (`limits`). The spending is each Server's count of its own history
//! files, asked for as the page opens and again while it still reads them;
//! the page shows what there is so far and names who has not answered.

use std::time::Duration;

use ferrite_client::cockpit::Ask;
use ferrite_core::MachineId;
use ferrite_core::usage_history::{UsageHistory, distinct};
use ferrite_core::usage_history::totals::{Range, Totals, totals};
use ferrite_ui::components::{Tip as _, bound_chord_in};
use ferrite_ui::controls;
use ferrite_ui::source::Source;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::component::button::Button;
use gpui::{
    App, Context, Div, EventEmitter, FocusHandle, ScrollHandle, SharedString, Task, Window, actions,
    div, px,
};

use crate::accounts::{AccountsInputs, Key, usages};

mod limits;
mod spend;

use spend::By;

actions!(usage, [Back, ShowCost, ShowTokens, ShowLimits]);

/// The key context the page holds focus under.
const KEY_CONTEXT: &str = "Usage";
/// How often the page is drawn anew, for the reset times and the pace
/// marks, and how long after a count it is asked for again.
const REDRAW_EVERY: Duration = Duration::from_secs(60);
/// How often it is asked for while files are still being read.
const ASK_WHILE_READING_EVERY: Duration = Duration::from_secs(2);

/// What the page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Cost,
    Tokens,
    Limits,
}

impl Shown {
    const ALL: [(Shown, &str, &str); 3] = [
        (Shown::Cost, "Cost", "usage::ShowCost"),
        (Shown::Tokens, "Tokens", "usage::ShowTokens"),
        (Shown::Limits, "Limits", "usage::ShowLimits"),
    ];
}

pub struct UsageView {
    inputs: Source<AccountsInputs, ()>,
    shown: Shown,
    range: Range,
    by: By,
    /// The model whose tokens are told by type under its row.
    open: Option<SharedString>,
    counts: Vec<Count>,
    /// `counts` summed over `range`.
    totals: Totals,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _redraw: Task<()>,
    next_ask: Task<()>,
}

/// What a computer's Server says its CLIs spent.
struct Count {
    machine: MachineId,
    name: SharedString,
    asked: Option<Ask<UsageHistory>>,
    /// Its last answer, which a failure since does not take back.
    history: Option<UsageHistory>,
    failure: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageEvent {
    /// Esc: the board comes back.
    Leave,
    /// The counts as they stand now are wanted (`ask`).
    Count,
    /// Show the account in Settings, where it is signed in again.
    SignIn(Key),
}

impl EventEmitter<UsageEvent> for UsageView {}

impl UsageView {
    pub fn new(inputs: Source<AccountsInputs, ()>, cx: &mut Context<Self>) -> Self {
        let redraw = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(REDRAW_EVERY).await;
                let drawn = view.update(cx, |view, cx| {
                    view.sum();
                    cx.notify();
                });
                if drawn.is_err() {
                    return;
                }
            }
        });
        Self {
            inputs,
            shown: Shown::Limits,
            range: Range::default(),
            by: By::Model,
            open: None,
            counts: Vec::new(),
            totals: Totals::default(),
            // A stop itself, so Tab goes on from it to the page's own.
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _redraw: redraw,
            next_ask: Self::ask_after(Duration::ZERO, cx),
        }
    }

    /// Ask for the counts once `wait` is over, and each minute from then
    /// until an answer says when to ask next. Limits needs none: it asks
    /// for the first, so Cost opens on one, and no more.
    fn ask_after(mut wait: Duration, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(wait).await;
                let asked = view.update(cx, |view, cx| {
                    if view.shown != Shown::Limits || view.histories().next().is_none() {
                        cx.emit(UsageEvent::Count);
                    }
                });
                if asked.is_err() {
                    return;
                }
                wait = REDRAW_EVERY;
            }
        })
    }

    pub fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    /// Answer `UsageEvent::Count`: `ask` each of `machines` that has no ask
    /// on its way. One not among them any more is not counted.
    pub fn ask(
        &mut self,
        machines: Vec<(MachineId, SharedString)>,
        mut ask: impl FnMut(MachineId) -> Ask<UsageHistory>,
    ) {
        let mut held = std::mem::take(&mut self.counts);
        for (machine, name) in machines {
            let at = held.iter().position(|count| count.machine == machine);
            let mut count = at.map(|at| held.swap_remove(at)).unwrap_or(Count {
                machine,
                name: name.clone(),
                asked: None,
                history: None,
                failure: None,
            });
            count.name = name;
            count.asked.get_or_insert_with(|| ask(machine));
            self.counts.push(count);
        }
        if !held.is_empty() {
            self.sum();
        }
    }

    /// Take the counts that were asked for, as they come.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        let mut answered = false;
        for count in &mut self.counts {
            let Some(answer) = count.asked.as_mut().and_then(Ask::answer) else {
                continue;
            };
            answered = true;
            count.asked = None;
            match answer {
                Ok(history) => {
                    count.history = Some(history);
                    count.failure = None;
                }
                Err(error) => count.failure = Some(error.to_string().into()),
            }
        }
        if !answered {
            return;
        }
        let reading = self.histories().any(|count| count.reading || count.unread > 0);
        let wait = if reading {
            ASK_WHILE_READING_EVERY
        } else {
            REDRAW_EVERY
        };
        self.next_ask = Self::ask_after(wait, cx);
        self.sum();
        cx.notify();
    }

    fn histories(&self) -> impl Iterator<Item = &UsageHistory> {
        self.counts.iter().filter_map(|count| count.history.as_ref())
    }

    fn sum(&mut self) {
        let counts = distinct(self.histories());
        self.totals = totals(counts, self.range, ferrite_core::clock::now());
    }

    pub fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if self.shown == Shown::Limits && shown != Shown::Limits {
            self.next_ask = Self::ask_after(Duration::ZERO, cx);
        }
        self.shown = shown;
        self.open = None;
        self.scroll.set_offset(Default::default());
        cx.notify();
    }

    fn look_back(&mut self, range: Range, cx: &mut Context<Self>) {
        self.range = range;
        self.sum();
        cx.notify();
    }

    /// The view head's: how far back, and what is shown.
    pub fn head_tools(&self, cx: &mut Context<Self>) -> Div {
        let ranges = Range::ALL.map(|range| {
            let label = match range {
                Range::Day => "24h",
                Range::Week => "7d",
                Range::Month => "30d",
                Range::Quarter => "90d",
            };
            tab(format!("usage-range-{label}"), label, range == self.range, cx)
                .on_click(cx.listener(move |view, _, _, cx| view.look_back(range, cx)))
        });
        let shown = Shown::ALL.map(|(shown, label, action)| {
            let id = format!("usage-show-{}", label.to_lowercase());
            tab(id, label, shown == self.shown, cx)
                .tip_with_key(label, bound_chord_in(action, Some(KEY_CONTEXT)))
                .on_click(cx.listener(move |view, _, _, cx| view.show(shown, cx)))
        });
        div()
            .flex()
            .items_center()
            .gap(px(S5))
            .when(self.shown != Shown::Limits, |tools| {
                tools
                    .child(controls::segments(false).children(ranges))
                    .child(div().w(px(HAIRLINE_W)).h(px(ICON)).bg(LINE_2))
            })
            .child(controls::segments(false).children(shown))
    }
}

/// A tab whose selector is its id.
fn tab(id: String, label: &'static str, selected: bool, cx: &App) -> Button {
    let selector = id.clone();
    controls::tab(SharedString::from(id), label, selected, cx)
        .debug_selector(move || selector.clone())
}

impl Render for UsageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.shown {
            Shown::Limits => {
                let now = ferrite_core::clock::system_time();
                let accounts = self.inputs.read(&(), cx).map(|inputs| usages(&inputs, now));
                limits::limits(&accounts.unwrap_or_default(), window, now, cx)
            }
            Shown::Cost | Shown::Tokens => self.spend(cx),
        };
        div()
            .id("usage-page")
            .debug_selector(|| "usage-page".into())
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|_, _: &Back, _, cx| cx.emit(UsageEvent::Leave)))
            .on_action(cx.listener(|view, _: &ShowCost, _, cx| view.show(Shown::Cost, cx)))
            .on_action(cx.listener(|view, _: &ShowTokens, _, cx| view.show(Shown::Tokens, cx)))
            .on_action(cx.listener(|view, _: &ShowLimits, _, cx| view.show(Shown::Limits, cx)))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .font_family(FONT_UI)
            .text_size(px(T_SM))
            .line_height(px(LH_LG))
            .child(
                div()
                    .w_full()
                    .max_w(px(S6 + limits::ACCOUNT_W + S6 + limits::WINDOWS_W + S6))
                    .mx_auto()
                    .px(px(S6))
                    .pt(px(S4))
                    .pb(px(S7))
                    .child(page),
            )
    }
}

#[cfg(test)]
mod tests;

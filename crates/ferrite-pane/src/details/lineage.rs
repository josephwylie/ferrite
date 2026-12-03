//! The details card's Lineage, the prototype's `.lrow`s under their head:
//! for the Subject a Pane shows, the parent it came from, the agents it
//! has running, then the ones that finished, a page at a time. Main's
//! also has T3's rows for a Thread on another machine (ADR 0047): the
//! Thread there that delegated it, first, and each Delegate it started,
//! after its own agents in the order it started them (T3 lists a
//! projection's subagents as they were recorded).

use ferrite_core::activity::{AgentStatus, Subject};
use ferrite_core::delegate::DelegateId;
use ferrite_core::server::ServerId;
use ferrite_core::ThreadId;
use ferrite_ui::components;
use ferrite_ui::icons::{self, icon};
use ferrite_ui::list_row::group_head;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Div, SharedString};

use crate::cell::{PaneAsk, PaneAsks};

/// One Lineage row: what the card leads to.
#[derive(Clone, Debug, PartialEq)]
pub struct Relative {
    pub leads: Leads,
    pub title: String,
    /// At the right: how long a running one has run, else its state word.
    pub meta: String,
    pub state: State,
    /// What the pointer on it reads (T3's `LineageTooltipContent`): a row
    /// for a Thread on another machine says where it opens, and what holds
    /// it up.
    pub tooltip: Option<String>,
}

/// Where a row's press goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Leads {
    /// Main or a Subagent, in this Pane.
    Subject(Subject),
    /// One of Main's Delegates, by its Server and its Thread there, which
    /// `cancel` stops while it is open. `reached`: a machine of this window
    /// answers as that Server, so the row opens it (T3 opens it only while
    /// connected to that environment).
    Elsewhere {
        server: ServerId,
        thread: ThreadId,
        reached: bool,
        cancel: Option<DelegateId>,
    },
    /// The Thread on another machine that delegated this one, opened as
    /// `Elsewhere` is once its machine says it still has it
    /// (`CockpitView::open_delegator`).
    Delegator {
        server: ServerId,
        thread: ThreadId,
        reached: bool,
    },
}

/// How a row's agent stands, which its mark says: working (the working
/// orbs), failed (a cross in `DANGER`), done (a check), or anything else
/// (a cross in `TEXT_3`: stopped, or no longer known after a restart).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Running,
    Failed,
    Done,
    Idle,
}

impl State {
    pub fn of(status: AgentStatus, fresh: bool) -> Self {
        match status {
            // How it ended outlives the Session that saw it end.
            AgentStatus::Failed | AgentStatus::NotFound => Self::Failed,
            AgentStatus::Idle => Self::Done,
            _ if !fresh => Self::Idle,
            AgentStatus::Working | AgentStatus::Pending | AgentStatus::Waiting => Self::Running,
            AgentStatus::Unknown => Self::Done,
            _ => Self::Idle,
        }
    }

    /// The mark at a row's left, as the transcript's agent rows draw it.
    fn mark(self) -> AnyElement {
        match self {
            Self::Running => components::working_mark(LIVE_MARK, TEXT),
            Self::Failed => icon(icons::CLOSE, ICON_SM, DANGER).into_any_element(),
            Self::Done => icon(icons::CHECK_CIRCLE, ICON_SM, TEXT_3).into_any_element(),
            Self::Idle => icon(icons::CLOSE, ICON_SM, TEXT_3).into_any_element(),
        }
    }
}

/// A Subject's Lineage: the Thread that delegated it (Main's alone), its
/// parent (a Subagent's alone), then its own agents newest first and its
/// Delegates oldest first, running ones apart from finished ones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lineage {
    pub delegated_from: Option<Relative>,
    pub parent: Option<Relative>,
    pub running: Vec<Relative>,
    pub previous: Vec<Relative>,
    /// The head's count (T3's `runningCount`): the running agents, and the
    /// Delegates whose status is Running.
    pub running_count: usize,
}

/// The finished agents show their first six; each `Show more` adds twelve.
const FIRST_PAGE: usize = 6;
const PAGE: usize = 12;

impl Lineage {
    /// The finished agents shown after `pages` presses of `Show more`, and
    /// how many the next press adds (none when all are shown).
    pub(super) fn previous_page(&self, pages: usize) -> (&[Relative], usize) {
        let shown = self.previous.len().min(FIRST_PAGE + PAGE * pages);
        (
            &self.previous[..shown],
            (self.previous.len() - shown).min(PAGE),
        )
    }

    pub(super) fn is_empty(&self) -> bool {
        self.delegated_from.is_none()
            && self.parent.is_none()
            && self.running.is_empty()
            && self.previous.is_empty()
    }

    /// The group: its head, `Lineage · N running` (`Lineage` with none
    /// running), over a row each for the Thread that delegated it, the
    /// parent, the running agents and Delegates, then the finished ones a
    /// page at a time after `pages` presses of `Show more`, the next press
    /// last while any are left.
    pub(super) fn render(
        &self,
        pages: usize,
        asks: &PaneAsks,
        cx: &gpui::App,
    ) -> (Div, Vec<AnyElement>) {
        let running = self.running_count;
        let head = match running {
            0 => group_head("Lineage", ""),
            _ => group_head(format!("Lineage \u{b7} {running} running"), "")
                .debug_selector(move || format!("details-lineage-running-{running}")),
        };
        let back = || icon(icons::CORNER_LEFT_UP, ICON_SM, TEXT_2).into_any_element();
        let mut rows = Vec::new();
        if let Some(from) = &self.delegated_from {
            rows.push(relative("details-lineage-delegated-from".into(), from, back(), asks, cx));
        }
        if let Some(parent) = &self.parent {
            rows.push(relative("details-lineage-parent".into(), parent, back(), asks, cx));
        }
        let agent = |agent: &Relative| {
            let selector = match &agent.leads {
                Leads::Elsewhere { .. } | Leads::Delegator { .. } => {
                    format!("details-lineage-delegate-{}", agent.title)
                }
                Leads::Subject(_) => format!("details-lineage-agent-{}", agent.title),
            };
            relative(selector, agent, agent.state.mark(), asks, cx)
        };
        let (shown, more) = self.previous_page(pages);
        rows.extend(self.running.iter().chain(shown).map(agent));
        if more > 0 {
            let plus = icon(icons::PLUS, ICON_SM, TEXT_2).into_any_element();
            let face = face(plus, format!("Show {more} more"), None, None);
            rows.push(
                press(format!("details-lineage-show-more-{more}"), face, cx)
                    .on_click(asks.press(PaneAsk::MorePreviousAgents))
                    .into_any_element(),
            );
        }
        (head, rows)
    }
}

/// What an open Delegate's stop says: T3's `Stop subagent`, naming T3's
/// delegated task.
const STOP_TIP: &str = "Stop delegated task";

/// One row, the prototype's `.lrow`, pressed where it leads: a Subject in
/// this Pane, or a Thread on a machine this window reaches. A Thread on a
/// machine it does not reach is drawn alone, as T3 draws its row disabled.
/// An open Delegate's row has T3's stop at its right while the pointer is
/// on it, over its meta.
fn relative(
    selector: String,
    relative: &Relative,
    mark: AnyElement,
    asks: &PaneAsks,
    cx: &gpui::App,
) -> AnyElement {
    let group = SharedString::from(format!("{selector}-group"));
    let cancel = match &relative.leads {
        Leads::Elsewhere { cancel, .. } => *cancel,
        Leads::Subject(_) | Leads::Delegator { .. } => None,
    };
    let delegator = matches!(relative.leads, Leads::Delegator { .. });
    let body = face(
        mark,
        relative.title.clone(),
        Some(relative.meta.clone()),
        cancel.map(|_| group.clone()),
    );
    let tooltip = relative.tooltip.clone();
    let row: AnyElement = match relative.leads.clone() {
        Leads::Subject(subject) => {
            let parent = selector == "details-lineage-parent";
            press(selector.clone(), body, cx)
                .on_click(asks.press(PaneAsk::Subject { subject, parent }))
                .into_any_element()
        }
        Leads::Elsewhere {
            server,
            thread: there,
            reached: true,
            ..
        }
        | Leads::Delegator {
            server,
            thread: there,
            reached: true,
        } => press(selector.clone(), body, cx)
            .when_some(tooltip, |row, tip| row.tooltip_builder(ferrite_ui::menu::tooltip(tip)))
            .on_click(asks.press(PaneAsk::Elsewhere {
                server,
                thread: there,
                delegator,
            }))
            .into_any_element(),
        Leads::Elsewhere { reached: false, .. } | Leads::Delegator { reached: false, .. } => {
            let selector = selector.clone();
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .when_some(tooltip, |row, tip| row.tooltip(ferrite_ui::menu::tooltip(tip)))
                .flex()
                .items_center()
                .w_full()
                .h(px(ROW))
                .px(px(S4))
                .text_color(rgb(TEXT_2))
                .child(body)
                .into_any_element()
        }
    };
    let Some(delegate) = cancel else {
        return row;
    };
    let stop = format!("{selector}-stop");
    div()
        .relative()
        .group(group.clone())
        .child(row)
        .child(
            div()
                .absolute()
                .right(px(S2))
                .top(px((ROW - CTL_XS) / 2.))
                .id(SharedString::from(format!("{stop}-tip")))
                .invisible()
                .group_hover(group, |style| style.visible())
                .tooltip(ferrite_ui::menu::tooltip(STOP_TIP))
                .child(
                    components::button(SharedString::from(stop.clone()))
                        .debug_selector(move || stop.clone())
                        .accessibility_label(STOP_TIP)
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(CTL_XS))
                        .child(icon(icons::STOP, ICON_SM, DANGER))
                        .on_click(asks.press(PaneAsk::CancelDelegate(delegate))),
                ),
        )
        .into_any_element()
}

/// A row's press: the list row (`components::row_button`, the `.mi`),
/// `TEXT_2` at rest and `TEXT` on `HOVER` under the pointer.
fn press(selector: String, face: Div, cx: &gpui::App) -> gpui::component::button::Button {
    components::row_button(SharedString::from(selector.clone()), face, false, cx)
        .debug_selector(move || selector.clone())
}

/// A row's face in `T_SM`, `S4` apart: `mark`, the title cut to fit, and
/// the meta in `TEXT_3` tabular figures, which gives way to a stop under
/// the pointer on `stop_group`.
fn face(
    mark: AnyElement,
    title: String,
    meta: Option<String>,
    stop_group: Option<SharedString>,
) -> Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(S4))
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .child(mark)
        .child(
            div()
                .debug_selector({
                    let title = title.clone();
                    move || format!("details-lineage-title-{title}")
                })
                .flex_1()
                .min_w_0()
                // Cut to fit by its width alone: `truncate`'s clip would
                // take the descenders, which reach below a 12px face's
                // 14px line.
                .whitespace_nowrap()
                .text_ellipsis()
                .child(title),
        )
        .children(meta.map(|meta| {
            components::tabular(div())
                .flex_shrink_0()
                .text_color(rgb(TEXT_3))
                .when_some(stop_group, |meta, group| {
                    meta.group_hover(group, |style| style.invisible())
                })
                .child(meta)
        }))
}

//! The PRs destination as a view of its own (ADR 0041), the prototype's
//! `prs` screen: one Project's pull requests, listed and read whole, in
//! the board's place (as the Factory board is), whatever is checked out.
//! The root holds it for the window's life, so what it holds outlives it
//! being hidden. What it shows of the window it reads through a `Source`
//! the root makes over itself (`prs_inputs`); what it asks of the window (a
//! list read, a PR read, the board back, a Project added) it says as a
//! `PrsEvent`, which the Cockpit answers once the view's own update has
//! ended.
//!
//! The shape it holds:
//!
//! - **Scope:** a Project (the repository its root belongs to), which the
//!   view head names and the window sets (`show`), and a state `filter`,
//!   whose tabs stand at the view head's end (`head_tools`). Each
//!   (Project, filter) keeps the last list read beside the state of its
//!   newest read (`ListStatus`), so a refresh or a failure never takes the
//!   rows away, and an answer lands only if it carries the request still
//!   out for its list.
//! - **List:** each PR a two-line row (`list_row`): its mark, the checks
//!   of its head rolled up while open, merged in `MERGED`, closed in
//!   `DANGER`; its title; its number, author, branches and age.
//! - **Selection:** the PR whose row is marked, which is the row the
//!   keyboard is on, by ⇥ or by an arrow, and whether its detail shows. Leaving the detail (esc, or the head's `Pull requests` crumb)
//!   returns to the list as it was left: its scroll, its mark, its filter
//!   and its scope.
//! - **Detail:** the PR as a Thread's PR tab shows it (`pr_content`), read
//!   by number in the Project's repository (`PrTarget::project`), with no
//!   actions: they belong to a Thread's own PR. The view holds the
//!   window's PR reader (`PullRequestView`) as its child and draws that
//!   body by reading it; Code's body is Changes', a view the root hands it.
//! - **Freshness:** the view, a scope or filter chosen, and a detail opened
//!   each read again, over the content the last read left.
//! - **Keys:** the view owns its keys under the `PullRequests` context:
//!   ↑ ↓ move the keyboard along the rows, ⏎ is the control's it is on,
//!   and the marked row's while it rests on the list; esc goes back to the
//!   list, then closes the view. ⇥ goes round the view and its head tools. The open PR's views are stops it declares
//!   (`tab_stops`) and the root enters in the window's row, so ← → ⇱ ⇲
//!   walk them as they walk a Thread's PR tab's.

use std::collections::HashMap;

use ferrite_core::protocol::{
    ReviewPullRequests, WireCheckStatus, WirePrFilter, WirePrList, WirePrRow, WirePrUnread,
};
use ferrite_core::pull_request::PrTarget;
use ferrite_core::ProjectKey;
use ferrite_ui::components::{led, text_button, ButtonKind};
use ferrite_ui::icons;
use ferrite_ui::list_row::two_line_row;
use ferrite_ui::source::Source;
use ferrite_ui::status_mark::{status_mark, Mark};
use ferrite_ui::stop::Semantics;
use gpui::prelude::*;
use gpui::{
    actions, div, px, rgb, AnyElement, AnyView, App, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, ScrollHandle, SharedString, Window,
};

use crate::pull_request::read::{over_last_read, PrFailure};
use crate::pull_request::{PrShown, PrStop, PrTone, PullRequestView};
use crate::PrTab;

actions!(pull_requests, [Next, Previous, Open, Back]);

/// The key context the destination holds focus under.
const KEY_CONTEXT: &str = "PullRequests";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ListStatus {
    Reading { request: u64 },
    Settled,
    Failed(PrFailure),
}

struct ListRead {
    list: Option<WirePrList>,
    status: ListStatus,
}

pub struct PrsView {
    inputs: Source<PrsInputs>,
    /// The window's PR reader, which draws the open PR's body.
    reader: Entity<PullRequestView>,
    /// Code's body, Changes' pane of the open PR: the root's view.
    code: AnyView,
    project: Option<ProjectKey>,
    filter: WirePrFilter,
    lists: HashMap<(ProjectKey, WirePrFilter), ListRead>,
    selected: Option<u64>,
    /// Each listed row's place for the keyboard, by PR.
    row_focus: HashMap<u64, FocusHandle>,
    detail: bool,
    tab: PrTab,
    scroll: ScrollHandle,
    issued: u64,
    focus: FocusHandle,
    /// The head tools', which the view head draws apart from the rest.
    head_focus: FocusHandle,
}

/// What the PRs draw from, as the Cockpit has it this frame.
pub struct PrsInputs {
    /// The handles of the stops `tab_stops` declared, as the root entered
    /// them in the window's row this frame.
    pub stops: HashMap<PrStop, FocusHandle>,
}

/// What the PRs ask of the window.
#[derive(Clone, Copy, Debug)]
pub enum PrsEvent {
    /// Read this Project's list in this state.
    Read(ProjectKey, WirePrFilter),
    /// A PR's detail opened: read it again over what the last read left.
    Opened(PrTarget),
    /// Esc on the list: the board comes back.
    Leave,
    AddProject,
}

impl EventEmitter<PrsEvent> for PrsView {}

const FILTERS: [(WirePrFilter, &str); 3] = [
    (WirePrFilter::Open, "Open"),
    (WirePrFilter::Closed, "Closed"),
    (WirePrFilter::All, "All"),
];

/// The repository's PR index, from the address of one of its PRs.
fn index_of(url: &str) -> Option<String> {
    let (repo, _) = url.rsplit_once("/pull/")?;
    Some(format!("{repo}/pulls"))
}

impl PrsView {
    pub fn new(
        inputs: Source<PrsInputs>,
        reader: Entity<PullRequestView>,
        code: AnyView,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            inputs,
            reader,
            code,
            project: None,
            filter: WirePrFilter::Open,
            lists: HashMap::new(),
            selected: None,
            row_focus: HashMap::new(),
            detail: false,
            tab: PrTab::Summary,
            scroll: ScrollHandle::new(),
            issued: 0,
            focus: cx.focus_handle(),
            head_focus: cx.focus_handle(),
        }
    }

    /// The Project the PRs are scoped to.
    pub fn project(&self) -> Option<ProjectKey> {
        self.project
    }

    /// What holds the keyboard while the destination shows: the part it is
    /// in, else the marked row, else the view.
    pub fn focus_target(&self, window: &Window, cx: &App) -> FocusHandle {
        if self.head_focus.contains_focused(window, cx) {
            return self.head_focus.clone();
        }
        let on_row = !self.focus.is_focused(window) && self.focus.contains_focused(window, cx);
        self.selected
            .filter(|number| !self.detail && !on_row && self.rows().iter().any(|row| row.number == *number))
            .and_then(|number| self.row_focus.get(&number))
            .unwrap_or(&self.focus)
            .clone()
    }

    /// The state the list is filtered to.
    #[cfg(test)]
    fn filter(&self) -> WirePrFilter {
        self.filter
    }

    /// The PR whose row is marked.
    #[cfg(test)]
    fn selected(&self) -> Option<u64> {
        self.selected
    }

    /// The list's scroll.
    #[cfg(test)]
    fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    fn rows(&self) -> &[WirePrRow] {
        self.project
            .and_then(|project| self.lists.get(&(project, self.filter)))
            .and_then(|read| read.list.as_ref())
            .map_or(&[], |list| list.rows.as_slice())
    }

    pub fn set_tab(&mut self, tab: PrTab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    /// Shown on `project`, its list read again. Another Project's list
    /// starts with no row marked and no detail open.
    pub fn show(&mut self, project: Option<ProjectKey>, cx: &mut Context<Self>) {
        if self.project != project {
            self.project = project;
            self.selected = None;
            self.row_focus.clear();
            self.detail = false;
        }
        if let Some(project) = project {
            self.read_list(project, cx);
        }
        cx.notify();
    }

    /// Ask for `project`'s list as the filter shows it, over the rows the
    /// last read left: they stay until the new ones land.
    fn read_list(&mut self, project: ProjectKey, cx: &mut Context<Self>) {
        cx.emit(PrsEvent::Read(project, self.filter));
    }

    /// The forge's answer to a list read, on its way.
    pub fn reading(
        &mut self,
        key: (ProjectKey, WirePrFilter),
        answer: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<ReviewPullRequests>>>,
        cx: &mut Context<Self>,
    ) {
        self.issued += 1;
        let request = self.issued;
        let status = ListStatus::Reading { request };
        match self.lists.get_mut(&key) {
            Some(read) => read.status = status,
            None => {
                self.lists.insert(key, ListRead { list: None, status });
            }
        }
        cx.spawn(async move |this, cx| {
            let read = ferrite_ui::answer::answered(answer, cx).await;
            this.update(cx, |view, cx| view.landed(key, request, read, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn landed(
        &mut self,
        key: (ProjectKey, WirePrFilter),
        request: u64,
        read: std::io::Result<ReviewPullRequests>,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.lists.get_mut(&key) else {
            return;
        };
        if slot.status != (ListStatus::Reading { request }) {
            return;
        }
        match read {
            Ok(read) => match read.list {
                Ok(list) => {
                    slot.list = Some(list);
                    slot.status = ListStatus::Settled;
                }
                Err(note) => {
                    let kind = read.unread.unwrap_or(WirePrUnread::Failed);
                    slot.status = ListStatus::Failed(PrFailure { kind, note });
                }
            },
            Err(error) => {
                slot.status = ListStatus::Failed(PrFailure {
                    kind: WirePrUnread::Failed,
                    note: error.to_string(),
                })
            }
        }
        cx.notify();
    }

    fn choose_filter(&mut self, filter: WirePrFilter, cx: &mut Context<Self>) {
        self.filter = filter;
        if let Some(project) = self.project {
            self.read_list(project, cx);
        }
        cx.notify();
    }

    /// A row pressed: its PR's detail shows, read again over what the last
    /// read left.
    fn open_detail(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project else {
            return;
        };
        // The row is drawn no more.
        window.focus(&self.focus, cx);
        self.selected = Some(number);
        self.detail = true;
        cx.emit(PrsEvent::Opened(PrTarget::project(project, number)));
        cx.notify();
    }

    /// Back to the list as it was left: esc, or the view head's crumb.
    pub fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.detail = false;
        cx.notify();
    }

    /// The keyboard moves `delta` rows from the marked one, holding at
    /// either end. With none marked it starts at the first.
    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail {
            return;
        }
        let rows = self.rows();
        let Some(last) = rows.len().checked_sub(1) else {
            return;
        };
        let at = rows.iter().position(|row| Some(row.number) == self.selected);
        let next = match at {
            Some(at) => at.saturating_add_signed(delta).min(last),
            None => 0,
        };
        if let Some(focus) = self.row_focus.get(&rows[next].number) {
            window.focus(focus, cx);
        }
        self.mark_focused_row(window, cx);
    }

    /// The row the keyboard is on is the marked one, and in view.
    fn mark_focused_row(&mut self, window: &Window, cx: &mut Context<Self>) {
        for number in self.rows().iter().map(|row| row.number).collect::<Vec<_>>() {
            self.row_focus.entry(number).or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        if self.detail {
            return;
        }
        let on = self
            .rows()
            .iter()
            .position(|row| self.row_focus[&row.number].is_focused(window))
            .map(|at| (at, self.rows()[at].number));
        if let Some((at, number)) = on.filter(|(_, number)| self.selected != Some(*number)) {
            self.selected = Some(number);
            self.scroll.scroll_to_item(at);
            cx.notify();
        }
    }

    /// The PR whose detail shows, for the view head's last crumb.
    pub fn detail_shown(&self) -> Option<u64> {
        self.detail.then_some(self.selected).flatten()
    }

    /// What the view head holds at its end: over the list, the
    /// prototype's head tabs, the state filters `Open`, `Closed` and `All`
    /// with the one shown chosen; over a PR's detail, its way to the forge
    /// and its state. Nothing with no Project.
    pub fn head_tools(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.project?;
        if let Some((target, _)) = self.open() {
            return Some(self.keyed(self.detail_tools(target, cx), &self.head_focus, cx));
        }
        let tabs = FILTERS.map(|(filter, label)| {
            let id = format!("prs-filter-{label}");
            let selector = id.clone();
            ferrite_ui::controls::tab(SharedString::from(id), label, filter == self.filter, cx)
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.choose_filter(filter, cx);
                }))
        });
        let filters = div()
            .debug_selector(|| "prs-filters".into())
            .flex()
            .items_center()
            .gap(px(ferrite_ui::theme::S2))
            .children(tabs);
        Some(self.keyed(filters, &self.head_focus, cx))
    }

    /// A part of the view that holds the keyboard under `focus`, with the
    /// view's own keys.
    fn keyed(&self, part: Div, focus: &FocusHandle, cx: &mut Context<Self>) -> Div {
        part.track_focus(focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|view, _: &Next, window, cx| view.step(1, window, cx)))
            .on_action(cx.listener(|view, _: &Previous, window, cx| view.step(-1, window, cx)))
            .on_action(cx.listener(|view, _: &Open, window, cx| {
                let on_marked = |number: &u64| {
                    let row = view.row_focus.get(number).is_some_and(|row| row.is_focused(window));
                    !view.detail && (row || view.focus.is_focused(window))
                };
                match view.selected.filter(on_marked) {
                    Some(number) => view.open_detail(number, window, cx),
                    None => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|view, _: &Back, _, cx| {
                if view.detail {
                    view.close_detail(cx);
                } else {
                    cx.emit(PrsEvent::Leave);
                }
            }))
    }


    /// The open PR's tools in the view head: `Open on the forge` once it
    /// has been read, then its state as last read, else as its row said.
    fn detail_tools(&self, target: PrTarget, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::{S4, TEXT_2};
        let snapshot = self.reader.read(cx).snapshot(target);
        let url = snapshot.map(|pr| pr.url.clone());
        let tone = snapshot.map(PrTone::of_snapshot).or_else(|| {
            let row = self.rows().iter().find(|row| row.number == target.number)?;
            Some(PrTone::of_wire(row.state, row.draft))
        });
        let open = url.map(|url| {
            let label = led(icons::EXTERNAL, "Open on the forge", TEXT_2);
            text_button("prs-open-external", ButtonKind::Quiet, label, false, cx)
                .debug_selector(|| "prs-open-external".into())
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url);
                })
        });
        let state = tone.map(|tone| tone.chip().debug_selector(|| "prs-state".into()));
        div()
            .flex()
            .items_center()
            .gap(px(S4))
            .children(open)
            .children(state)
    }

    /// The destination: the list, or the open PR.
    fn board(&self, inputs: PrsInputs, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::*;
        let body = match (self.project, self.open()) {
            (None, _) => self.no_project(cx).into_any_element(),
            (Some(_), Some(open)) => self.detail(open, &inputs.stops, cx).into_any_element(),
            (Some(project), None) => self.list(project, cx),
        };
        self.keyed(div(), &self.focus, cx)
            .debug_selector(|| "prs-board".into())
            .flex_1()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_LG))
            .text_color(rgb(TEXT))
            .child(body)
    }

    fn no_project(&self, cx: &mut Context<Self>) -> Div {
        let add = text_button(
            "prs-add-project",
            ButtonKind::Plain,
            led(icons::FOLDER_PLUS, "Add project", ButtonKind::Plain.ink()),
            false,
            cx,
        )
        .debug_selector(|| "prs-add-project".into())
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(PrsEvent::AddProject);
        }));
        notice(
            "prs-no-project",
            "No project to read pull requests from".into(),
            "Add a project, and its repository's pull requests list here.".into(),
            add.into_any_element(),
        )
    }

    fn list(&self, project: ProjectKey, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_ui::theme::*;
        let read = self.lists.get(&(project, self.filter));
        let list = read.and_then(|read| read.list.as_ref());
        let failure = read.and_then(|read| match &read.status {
            ListStatus::Failed(failure) => Some(failure),
            _ => None,
        });
        let reading = read.is_none_or(|read| matches!(read.status, ListStatus::Reading { .. }));
        let Some(list) = list else {
            return match failure {
                Some(failure) => notice(
                    "prs-failed",
                    failure.list_headline().into(),
                    failure.note.clone().into(),
                    self.retry(project, cx),
                )
                .into_any_element(),
                None if reading => quiet("prs-reading", "Reading\u{2026}"),
                None => quiet("prs-none", "No pull requests"),
            };
        };
        if list.rows.is_empty() {
            return quiet(
                "prs-empty",
                match self.filter {
                    WirePrFilter::Open => "No open pull requests",
                    WirePrFilter::Closed => "No closed pull requests",
                    WirePrFilter::All => "No pull requests",
                },
            );
        }
        let stale = failure.map(|failure| {
            div()
                .debug_selector(|| "prs-stale".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(S4))
                .h(px(ROW))
                .mt(px(S4))
                .px(px(S6))
                .text_size(px(T_SM))
                .text_color(rgb(TEXT_2))
                .child(status_mark(Some(Mark::Dot(DANGER))))
                .child(
                    div()
                        .id("prs-stale-why")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(over_last_read(failure.list_headline()))
                        .tooltip(ferrite_ui::menu::tooltip(failure.note.clone())),
                )
                .child(self.retry(project, cx))
        });
        let rows: Vec<AnyElement> = list.rows.iter().map(|row| self.row(row, cx)).collect();
        let more = list.more.then(|| {
            let index = list.rows.first().and_then(|row| index_of(&row.url));
            more_link(list.rows.len(), index, cx)
        });
        div()
            .debug_selector(|| "prs-list".into())
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .children(stale)
            .child(
                div()
                    .id("prs-rows")
                    .debug_selector(|| "prs-rows".into())
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(S4))
                    .pt(px(S5 + S1))
                    .pb(px(S5))
                    .children(rows)
                    .children(more),
            )
            .into_any_element()
    }

    fn retry(&self, project: ProjectKey, cx: &mut Context<Self>) -> AnyElement {
        text_button("prs-retry", ButtonKind::Plain, "Retry", false, cx)
            .debug_selector(|| "prs-retry".into())
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                view.read_list(project, cx);
            }))
            .into_any_element()
    }

    /// A PR of the list: its mark, its title, then its number, who opened
    /// it, between which branches, and when it was last touched.
    fn row(&self, row: &WirePrRow, cx: &mut Context<Self>) -> AnyElement {
        let number = row.number;
        let id = SharedString::from(format!("prs-row-{number}"));
        let selector = id.to_string();
        let age = row_age(&row.updated_at).map(|age| format!(" \u{b7} {age}"));
        let meta = format!(
            "#{number} \u{b7} {} \u{b7} {} \u{2192} {}{}",
            row.author,
            row.head,
            row.base,
            age.unwrap_or_default(),
        );
        two_line_row(
            id,
            row_mark(row),
            row.title.clone(),
            meta,
            self.selected == Some(number),
            cx,
        )
        .when_some(self.row_focus.get(&number), |row, focus| row.track_focus(focus))
        .debug_selector(move || selector.clone())
        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            view.open_detail(number, window, cx);
        }))
        .into_any_element()
    }

    /// The open PR: the views a Thread's PR tab has, drawn by the reader.
    fn detail(
        &self,
        (target, tab): (PrTarget, PrTab),
        stops: &HashMap<PrStop, FocusHandle>,
        cx: &mut Context<Self>,
    ) -> Div {
        let reader = self.reader.read(cx);
        let shown = PrShown {
            target,
            tab,
            branch: false,
        };
        let code = (tab == PrTab::Code).then(|| self.code.clone());
        let content = reader.pr_content(shown, code, stops, &self.reader.downgrade(), cx);
        div()
            .debug_selector(|| "prs-detail".into())
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .text_size(px(ferrite_ui::theme::T_SM))
            .child(content)
    }
}

impl PrsView {
    /// The open PR's views, as keyboard stops in the order they are
    /// drawn: the root enters them in the window's row of stops before
    /// the view draws, and hands their handles back in `PrsInputs`.
    pub fn tab_stops(&self) -> Vec<(PrStop, Semantics)> {
        let Some((_, shown)) = self.open() else {
            return Vec::new();
        };
        PrTab::ALL
            .map(|tab| (PrStop::View(tab), Semantics::tab(tab.label(), tab == shown)))
            .into()
    }

    /// The PR whose detail shows, and the view of it chosen.
    pub fn open(&self) -> Option<(PrTarget, PrTab)> {
        self.project
            .zip(self.detail.then_some(self.selected).flatten())
            .map(|(project, number)| (PrTarget::project(project, number), self.tab))
    }
}

impl Render for PrsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.mark_focused_row(window, cx);
        match self.inputs.read(&(), cx) {
            Some(inputs) => self.board(inputs, cx),
            None => div(),
        }
    }
}

/// A row's mark (the prototype's `mk`): while open, its head's checks
/// rolled up, running, passed or failed, none when none ran; once merged
/// or closed, that state's ink (`PrTone`).
fn row_mark(row: &WirePrRow) -> Option<Mark> {
    let tone = PrTone::of_wire(row.state, row.draft);
    if tone.settled() {
        return Some(Mark::Dot(tone.ink()));
    }
    use ferrite_ui::theme::{DANGER, OK};
    match row.checks? {
        WireCheckStatus::Running | WireCheckStatus::Pending => Some(Mark::Working),
        WireCheckStatus::Success => Some(Mark::Dot(OK)),
        WireCheckStatus::Failure => Some(Mark::Dot(DANGER)),
        WireCheckStatus::Skipped | WireCheckStatus::Unknown => None,
    }
}

/// A row's age as the sidebar says a Thread's: `now` in its first minute,
/// then `since_label`'s shorthand; none for a stamp that does not read.
fn row_age(stamp: &str) -> Option<SharedString> {
    let at = ferrite_core::clock::parse_stamp(stamp)?;
    let age = ferrite_ui::age::since_label(at, ferrite_core::clock::system_time());
    Some(if age.is_empty() { "now".into() } else { age })
}

/// What stands in a list's place while it says something: its title, a
/// line under it and what to do, centred.
fn notice(id: &'static str, title: SharedString, hint: SharedString, action: AnyElement) -> Div {
    use ferrite_ui::theme::*;
    div()
        .debug_selector(move || id.into())
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S4))
        .px(px(S6))
        .child(div().font_weight(W_LABEL).text_color(rgb(TEXT)).child(title))
        .child(
            div()
                .text_size(px(T_SM))
                .text_color(rgb(TEXT_2))
                .text_center()
                .child(hint),
        )
        .child(action)
}

/// A list's quiet word in its place: reading, or none to list.
fn quiet(id: &'static str, text: &'static str) -> AnyElement {
    use ferrite_ui::theme::*;
    div()
        .debug_selector(move || id.into())
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(TEXT_2))
        .child(text)
        .into_any_element()
}

/// The way past a list's cap: the repository's PR index, when one of the
/// rows names it.
fn more_link(shown: usize, index: Option<String>, cx: &mut Context<PrsView>) -> AnyElement {
    let said = format!("Showing the {shown} most recently updated. See all on the forge");
    text_button(
        "prs-more",
        ButtonKind::Quiet,
        led(icons::EXTERNAL, said, ButtonKind::Quiet.ink()),
        index.is_none(),
        cx,
    )
    .debug_selector(|| "prs-more".into())
    .self_start()
    .on_click(move |_: &ClickEvent, _, cx| {
        if let Some(index) = &index {
            cx.open_url(index);
        }
    })
    .into_any_element()
}

#[cfg(test)]
mod tests;

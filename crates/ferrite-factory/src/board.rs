//! A Project's Factory board (ADR 0037, #220): the surface shown (the
//! Coordinator's, the Workflows editor, the Archive's list or the Board's
//! six lanes of Task cards) and the open Task's panel beside the lanes.
//! Its surface tabs, the way to the Archive and New task stand at the end
//! of the window's view head (`head_tools`), as the prototype's do.
//!
//! `FactoryView` owns what the Factory keeps while it stands in the
//! window's board (ADR 0041): which surface shows and whether the Archive
//! stands in the Board's place, the open Task and its panel's tab, the last
//! command's note, the New task sheet as last closed, the lanes' scroll,
//! the skills found, the open picker's rows and its five leaf views. It
//! reads the board through a `Source` the window makes over itself and a
//! test over a fixture, asking with the open Task (`FactoryQuery`). What
//! only the window lays out, a Worker's Pane, comes as its cell
//! (`ferrite_pane::cell::CellSlot`), which the view draws where the panel
//! has it. What the operator asks it says as a `FactoryEvent`; every Server
//! ask, opening a Task and a Task's alerts stay the window's
//! (`cockpit/factory.rs`).

use std::cell::Cell;

use ferrite_core::factory_board::{self, Status, Task, TaskId};
use ferrite_core::protocol::TaskAction;
use ferrite_core::ThreadKey;
use ferrite_ui::components::{icon_button, led, text_button, ButtonKind, IconSize};
use ferrite_ui::source::Source;
use ferrite_ui::status_mark::{status_mark, Mark};
use ferrite_ui::{icons, theme};
use gpui::component::Selectable;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, SharedString, Window};

use crate::archive::ArchiveView;
use crate::coordinator::CoordinatorView;
use crate::direction::DirectionView;
use crate::new_task::KeptNewTask;
use crate::picker::Pick;
use crate::starts::StartsView;
use crate::workflows::{Skills, WorkflowsView};

mod panel;
#[cfg(test)]
mod tests;
pub use panel::{HadWorker, TaskPanel, WorkerTab};

/// The Task panel's width beside the lanes.
pub const TASK_PANEL_W: f32 = 480.;

/// What the Factory shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// The Coordinator's conversation and proposals (#224).
    Coordinator,
    Board,
    Workflows,
}

/// A Task panel's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskTab {
    Overview,
    Activity,
    Context,
    Worker,
}

impl TaskTab {
    pub const ALL: [TaskTab; 4] = [
        TaskTab::Overview,
        TaskTab::Activity,
        TaskTab::Context,
        TaskTab::Worker,
    ];

    fn word(self) -> &'static str {
        match self {
            TaskTab::Overview => "Overview",
            TaskTab::Activity => "Activity",
            TaskTab::Context => "Context",
            TaskTab::Worker => "Worker",
        }
    }

    fn key(self) -> &'static str {
        match self {
            TaskTab::Overview => "overview",
            TaskTab::Activity => "activity",
            TaskTab::Context => "context",
            TaskTab::Worker => "worker",
        }
    }
}

/// What a Project's Factory keeps while it stands in the board's place
/// (ADR 0041): which Project's it is stays the window's.
pub struct FactoryView {
    /// The board, as the window has it.
    inputs: Source<FactoryInputs, FactoryQuery>,
    /// The Task whose panel is open.
    open: Option<TaskId>,
    tab: TaskTab,
    /// What the last command said back (a refusal, a worktree kept).
    note: Option<SharedString>,
    /// The New task sheet as it was closed, for when it opens again.
    kept: Option<KeptNewTask>,
    /// The lanes' scroll, and the open Task and its lane when it last
    /// brought that lane into view.
    lanes: gpui::ScrollHandle,
    revealed: Cell<Option<(TaskId, usize)>>,
    /// The Board, the Workflows or the Coordinator's.
    surface: Surface,
    /// The skills each Workflow Step's Provider has installed.
    skills: Skills,
    /// The open Factory picker's rows.
    picks: Vec<(ferrite_ui::menu::Item, Pick)>,
    leaves: Leaves,
    /// Whether the Archive shows in the board's place.
    archive_shown: bool,
}

/// The Factory's leaf views, which the window makes and hears as the
/// Factory opens, so they go with it.
pub struct Leaves {
    /// The Workflows editor: what is chosen, the outline's focus and
    /// scroll, its fields and the one that holds the keyboard.
    pub editor: Entity<WorkflowsView>,
    /// Answers, rework and redirects being written, and their sheets.
    pub direction: Entity<DirectionView>,
    /// The Coordinator surface's field before the Coordinator runs (#224).
    pub coordinator: Entity<CoordinatorView>,
    /// How Tasks start (#225): what the GitHub login listed for its
    /// pickers.
    pub starts: Entity<StartsView>,
    /// The Archive (#226): its search and the earlier Worker being read.
    pub archive: Entity<ArchiveView>,
}

/// What the Factory asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum FactoryEvent {
    /// A surface tab: that surface shows; the Board's gives the Archive
    /// back.
    Surface(Surface),
    /// Archive: the Archive shows in the Board's place, from any surface.
    Archive,
    /// New task: its sheet opens, as it was last closed.
    NewTask,
    /// A Task's card: its panel opens.
    OpenTask(TaskId),
    /// A tab of the open Task's panel: the Worker's takes the keyboard to
    /// its Pane.
    Tab(TaskTab),
    /// Stop, Resume or Delete on the open Task.
    Command(TaskAction),
    /// One of the Workers the open Task had, opened to be read; `None`
    /// goes back to the list.
    ReadWorker(Option<ThreadKey>),
}

/// What the Factory asks the window to answer: the open Task's panel,
/// while the Board shows.
pub struct FactoryQuery {
    pub panel: Option<PanelQuery>,
}

/// The open Task's panel, as the Factory keeps it.
pub struct PanelQuery {
    pub task: TaskId,
    /// Whether it opened from the Archive: a Task cleared to the Archive
    /// since leaves the Board's panel.
    pub archived: bool,
    pub tab: TaskTab,
    /// The earlier Worker being read, if any.
    pub reading: Option<ThreadKey>,
}

/// What the Board draws from the window: the Project's Factory as the
/// board says it now.
pub struct FactoryInputs {
    /// The Tasks on the board, as their cards say them.
    pub cards: Vec<TaskCard>,
    /// Why the Factory's store could not be read.
    pub trouble: Option<String>,
    /// The open Task's panel, as asked: none once the Task is gone.
    pub panel: Option<TaskPanel>,
}

/// One Task as its card says it (the prototype's `.task`): its title over
/// its chip.
pub struct TaskCard {
    id: TaskId,
    title: String,
    status: Status,
    chip: CardChip,
}

/// What a card's chip says: its pull request, else the Step it is on,
/// else what it runs on.
#[derive(Debug, PartialEq)]
enum CardChip {
    Pr(u64),
    Said(String),
}

impl TaskCard {
    pub fn of(task: &Task) -> Self {
        let chip = match (&task.delivery.pr, task.current_step()) {
            (Some(pr), _) => CardChip::Pr(pr.number),
            (None, Some(step)) => CardChip::Said(step.name.clone()),
            (None, None) => CardChip::Said(factory_board::agent_label(&task.agent)),
        };
        Self {
            id: task.id.clone(),
            title: task.title.clone(),
            status: task.status,
            chip,
        }
    }
}

impl EventEmitter<FactoryEvent> for FactoryView {}

impl FactoryView {
    /// A Factory on the Board, nothing open, reading the board through
    /// `inputs`.
    pub fn new(inputs: Source<FactoryInputs, FactoryQuery>, leaves: Leaves) -> Self {
        Self {
            inputs,
            open: None,
            tab: TaskTab::Overview,
            note: None,
            kept: None,
            lanes: gpui::ScrollHandle::new(),
            revealed: Default::default(),
            surface: Surface::Board,
            skills: Default::default(),
            picks: Vec::new(),
            leaves,
            archive_shown: false,
        }
    }

    pub fn surface(&self) -> Surface {
        self.surface
    }

    pub fn set_surface(&mut self, surface: Surface) {
        self.surface = surface;
    }

    /// The Task whose panel is open.
    pub fn open(&self) -> Option<&TaskId> {
        self.open.as_ref()
    }

    /// The open Task's panel's tab.
    pub fn tab(&self) -> TaskTab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: TaskTab) {
        self.tab = tab;
    }

    pub fn archive_shown(&self) -> bool {
        self.archive_shown
    }

    /// What the last command said back.
    pub fn note(&self) -> Option<&SharedString> {
        self.note.as_ref()
    }

    pub fn set_note(&mut self, note: Option<SharedString>) {
        self.note = note;
    }

    /// `task`'s panel opens on its Overview, on the Board, or beside the
    /// Archive for an `archived` one, its column brought into view.
    pub fn open_task(&mut self, task: TaskId, archived: bool, cx: &mut App) {
        self.surface = Surface::Board;
        self.archive_shown = archived;
        self.open = Some(task);
        self.tab = TaskTab::Overview;
        self.note = None;
        self.revealed.set(None);
        self.leaves
            .direction
            .update(cx, |direction, _| direction.set_answering(false));
    }

    /// A Task the New task sheet started: its panel opens on the Board, and
    /// the next New task starts empty.
    pub fn open_started(&mut self, task: TaskId) {
        self.kept = None;
        self.surface = Surface::Board;
        self.open = Some(task);
        self.tab = TaskTab::Overview;
        self.note = None;
    }

    /// The open Task's panel closes.
    pub fn close_task(&mut self) {
        self.open = None;
    }

    /// Show the Archive in the board's place, no Task's panel open.
    pub fn open_archive(&mut self) {
        self.archive_shown = true;
        self.open = None;
    }

    /// The Board again in the Archive's place, no Task's panel open.
    pub fn close_archive(&mut self) {
        self.archive_shown = false;
        self.open = None;
    }

    /// The New task sheet as it was last closed, taken to open it again.
    pub fn take_kept(&mut self) -> Option<KeptNewTask> {
        self.kept.take()
    }

    /// What the New task sheet held as it closed.
    pub fn keep(&mut self, kept: KeptNewTask) {
        self.kept = Some(kept);
    }

    /// The open picker's rows.
    pub fn picks(&self) -> &[(ferrite_ui::menu::Item, Pick)] {
        &self.picks
    }

    pub fn set_picks(&mut self, picks: Vec<(ferrite_ui::menu::Item, Pick)>) {
        self.picks = picks;
    }

    pub fn skills(&self) -> &Skills {
        &self.skills
    }

    pub fn skills_mut(&mut self) -> &mut Skills {
        &mut self.skills
    }

    pub fn editor(&self) -> &Entity<WorkflowsView> {
        &self.leaves.editor
    }

    pub fn direction(&self) -> &Entity<DirectionView> {
        &self.leaves.direction
    }

    pub fn coordinator(&self) -> &Entity<CoordinatorView> {
        &self.leaves.coordinator
    }

    pub fn starts(&self) -> &Entity<StartsView> {
        &self.leaves.starts
    }

    pub fn archive(&self) -> &Entity<ArchiveView> {
        &self.leaves.archive
    }

    /// The open Task's panel, as it asks the window for it: while the
    /// Board shows.
    fn panel_query(&self, cx: &App) -> Option<PanelQuery> {
        if self.surface != Surface::Board {
            return None;
        }
        Some(PanelQuery {
            task: self.open.clone()?,
            archived: self.archive_shown,
            tab: self.tab,
            reading: self.leaves.archive.read(cx).reading.map(|(thread, _)| thread),
        })
    }

    /// What the Factory puts at the end of the window's view head (the
    /// prototype's head): the last command's note, the surface tabs, the
    /// way to the Archive, held while the Archive shows, and New task; the
    /// same on every surface, so a press never lands on a tab that moved.
    pub fn head_tools(&self, cx: &mut Context<Self>) -> Div {
        use theme::*;
        let in_archive = self.surface == Surface::Board && self.archive_shown;
        let tabs = [
            (Surface::Coordinator, "Coordinator"),
            (Surface::Board, "Board"),
            (Surface::Workflows, "Workflows"),
        ]
        .map(|(surface, word)| {
            let id = format!("factory-tab-{}", word.to_lowercase());
            let selector = id.clone();
            // The Archive is the Board's own view, under none of the tabs.
            let selected = self.surface == surface && !(surface == Surface::Board && in_archive);
            ferrite_ui::controls::tab(SharedString::from(id), word, selected, cx)
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(FactoryEvent::Surface(surface));
                }))
        });
        // Held in the selected tab's ground while it shows, as a tab is,
        // under the pointer too: a selected kit button keeps its own layer.
        let archive = text_button("factory-archive", ButtonKind::Quiet, "Archive", false, cx)
            .debug_selector(|| "factory-archive".into())
            .selected(in_archive)
            .when(in_archive, |archive| archive.bg(SEL).text_color(rgb(TEXT)))
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !in_archive {
                    cx.emit(FactoryEvent::Archive);
                }
            }));
        let new_task = text_button(
            "factory-new-task",
            ButtonKind::Primary,
            led(icons::PLUS, "New task", ButtonKind::Primary.ink()),
            false,
            cx,
        )
        .debug_selector(|| "factory-new-task".into())
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(FactoryEvent::NewTask);
        }));
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(S6))
            .children(self.note.clone().map(|note| self.note_line(note, cx)))
            .child(div().flex().flex_shrink_0().items_center().gap(px(S2)).children(tabs))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(S2))
                    .child(archive)
                    .child(new_task),
            )
    }

    /// What the last command said back, and its dismiss; it gives way
    /// first in a narrow head.
    fn note_line(&self, note: SharedString, cx: &mut Context<Self>) -> Div {
        use theme::*;
        div()
            .debug_selector(|| "factory-note".into())
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(S2))
            .text_size(px(T_SM))
            .text_color(rgb(TEXT_2))
            .child(div().min_w_0().truncate().child(note))
            .child(
                icon_button("factory-note-dismiss", icons::CLOSE, IconSize::Compact, "Dismiss", cx)
                    .debug_selector(|| "factory-note-dismiss".into())
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.note = None;
                        cx.notify();
                    })),
            )
    }

    /// The board as `inputs` say it: why its store could not be read, and
    /// the surface shown: the Coordinator's, the Workflows editor, the
    /// Archive's list or the Board's lanes, with the open Task's panel
    /// beside the Archive and the lanes.
    fn board(&self, mut inputs: FactoryInputs, cx: &mut Context<Self>) -> Div {
        use theme::*;
        // With no Task on the Board, how to start one stands in its place.
        let panel = inputs
            .panel
            .take()
            .filter(|_| self.archive_shown || !inputs.cards.is_empty())
            .map(|panel| self.task_panel(panel, cx));
        let body = match self.surface {
            Surface::Workflows => self.leaves.editor.clone().into_any_element(),
            Surface::Coordinator => self.leaves.coordinator.clone().into_any_element(),
            Surface::Board if self.archive_shown => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .child(self.leaves.archive.clone())
                .children(panel)
                .into_any_element(),
            Surface::Board => self.lanes(&inputs, panel, cx),
        };
        div()
            .debug_selector(|| "factory-board".into())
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
            .children(inputs.trouble.map(trouble))
            .child(body)
    }

    /// The Board (the prototype's `.cols`): a lane for each status with the
    /// open Task's `panel` beside them, which the root draws; while it
    /// holds no Task, how to start one.
    fn lanes(&self, inputs: &FactoryInputs, panel: Option<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        use theme::*;
        if inputs.cards.is_empty() {
            return div()
                .debug_selector(|| "factory-empty".into())
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(S4))
                .child(div().font_weight(W_LABEL).child("No tasks yet"))
                .child(
                    div()
                        .text_size(px(T_SM))
                        .text_color(rgb(TEXT_2))
                        .child("Start one with New task. Nothing runs until you do."),
                )
                .into_any_element();
        }
        let open = self.open.as_deref();
        // The open Task's lane comes into view beside its panel, and again
        // when the Task moves lane: first at the lanes' inset, whole lanes
        // to its left scrolled away and none cut (the scroll stops at the
        // last lane's end).
        if let Some(task) = open.and_then(|open| inputs.cards.iter().find(|card| card.id == open)) {
            let at = Status::ALL
                .iter()
                .position(|each| *each == task.status)
                .unwrap_or_default();
            let key = (task.id.clone(), at);
            if self.revealed.take().as_ref() != Some(&key) {
                let x = -(at as f32) * (LANE_W + S4);
                self.lanes.set_offset(gpui::point(px(x), self.lanes.offset().y));
            }
            self.revealed.set(Some(key));
        }
        let lanes = div()
            .id("factory-columns")
            .debug_selector(|| "factory-columns".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(S4))
            .pt(px(S2))
            .px(px(S4))
            .pb(px(S4))
            .overflow_scroll()
            .track_scroll(&self.lanes)
            .children(Status::ALL.map(|status| self.lane(status, inputs, open, cx)));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .child(lanes)
            .children(panel)
            .into_any_element()
    }

    /// One status's lane (the prototype's `.col6`): its name and count,
    /// then its Tasks' cards.
    fn lane(&self, status: Status, inputs: &FactoryInputs, open: Option<&str>, cx: &mut Context<Self>) -> Div {
        use theme::*;
        let cards: Vec<&TaskCard> = inputs.cards.iter().filter(|card| card.status == status).collect();
        let key = status_key(status);
        let head = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S4))
            .h(px(LANE_HEAD))
            .px(px(S3))
            .mb(px(-S3))
            .font_weight(W_LABEL)
            .child(status.column())
            .child(
                div()
                    .flex_1()
                    .text_color(rgb(TEXT_3))
                    .child(SharedString::from(cards.len().to_string())),
            );
        div()
            .debug_selector(move || format!("factory-column-{key}"))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(LANE_W))
            .gap(px(S3))
            .px(px(S3))
            .pb(px(S3))
            .rounded(px(R_PANE))
            .bg(rgb(SUNKEN))
            .child(head)
            .children(cards.into_iter().map(|card| self.task_card(card, open == Some(card.id.as_str()), cx)))
    }

    /// One Task's card (`ferrite_ui::card`): its title over its chip; the
    /// open one keeps the ring the pointer gives the others. A press opens
    /// it, or closes it when it is the one open.
    fn task_card(&self, task: &TaskCard, open: bool, cx: &mut Context<Self>) -> AnyElement {
        use theme::{ICON_SM, TEXT_2};
        let id = task.id.clone();
        let key = format!("factory-card-{}", task.id);
        let chip_key = format!("{key}-chip");
        let chip = match &task.chip {
            CardChip::Pr(number) => ferrite_ui::components::chip()
                .child(icons::icon(icons::GIT_PULL_REQUEST, ICON_SM, TEXT_2))
                .child(SharedString::from(format!("#{number}"))),
            CardChip::Said(said) => ferrite_ui::components::chip().child(SharedString::from(said.clone())),
        };
        let chip = chip.debug_selector(move || chip_key.clone()).into_any_element();
        ferrite_ui::card::card(SharedString::from(key.clone()), task.title.clone(), [chip], open, cx)
            .debug_selector(move || key.clone())
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                if view.open.as_deref() == Some(id.as_str()) {
                    view.open = None;
                    cx.notify();
                } else {
                    cx.emit(FactoryEvent::OpenTask(id.clone()));
                }
            }))
            .into_any_element()
    }
}

impl Render for FactoryView {
    /// The Factory board: why its store could not be read, and the surface
    /// shown.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = FactoryQuery {
            panel: self.panel_query(cx),
        };
        match self.inputs.read(&query, cx) {
            Some(inputs) => self.board(inputs, cx),
            None => div(),
        }
    }
}

/// Why the Factory's store could not be read, over the board: a row with
/// the failed mark.
fn trouble(trouble: String) -> AnyElement {
    use theme::*;
    div()
        .debug_selector(|| "factory-trouble".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .h(px(ROW))
        .px(px(S6))
        .text_size(px(T_SM))
        .text_color(rgb(TEXT_2))
        .child(status_mark(Some(Mark::Dot(DANGER))))
        .child(div().flex_1().min_w_0().truncate().child(SharedString::from(trouble)))
        .into_any_element()
}

/// The ink a status is said in.
pub(crate) fn status_ink(status: Status) -> u32 {
    use theme::*;
    match status {
        Status::Working => OK,
        Status::NeedsHuman | Status::Approval => WARN,
        Status::Stopped => DANGER,
        Status::Queued | Status::Completed => TEXT_2,
    }
}

/// A status's selector word: its name on the wire.
fn status_key(status: Status) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

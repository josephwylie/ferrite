//! The command palette (⌘K, the prototype's `.palette`): every Thread, the
//! Projects to jump to, then every command, filtered as the operator types
//! (FL-1…FL-5). Scoped, it is also the session import picker.
//!
//! The view holds what it shows — the rows, the filter's survivors and the
//! cursor — and draws it as the prototype does: the field (`.q`: the
//! `search` icon, the query or its `Search` placeholder, the status
//! filter's name at the right while one is on), then the shared menu rows
//! (`.mi`: the row's icon, the name with its matches lit, its key or its
//! context at the right as a `.kbd`, the cursor row `HOVER`). At rest —
//! nothing typed — it lists the Threads used last and the few commands that
//! start work; a query reaches every row, under the menus' headings. Its
//! keys are
//! `palette::*` actions bound in its `Palette` context, which it answers
//! on its own element (ADR 0041). The cockpit builds the rows as it opens
//! (`cockpit::palette`, `palette_inputs`) and runs the one chosen: the
//! palette says what was chosen, or that it was dismissed, as a
//! `PaletteEvent`.
//!
//! **Status filters.** A line of one letter is a filter, not a search: `b`
//! `w` `i` `d` keep only the rows whose state is blocked, working, idle or
//! done (`cockpit::Attention`; a Project by its roll-up), and `a`
//! keeps them all. Commands have no state and stay. The next letter turns
//! the line into a search, so no key is ever lost to a filter: `debug`
//! finds an idle Thread named so although `d` alone keeps the done ones.
//!
//! **Messages.** From two characters on, what past Threads say of them
//! stands after every other row (`messages`, ADR 0060): it comes late, so it
//! moves no row and never the cursor.

mod messages;

use std::ops::Range;

use ferrite_core::roster::PaneIdentity;
use ferrite_core::ProjectKey;
use ferrite_core::ThreadKey;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, Context, Entity, EventEmitter, IntoElement, ScrollHandle, SharedString,
    StyledText, Subscription, Window,
};

use crate::cockpit::Attention;
use ferrite_nav::ThreadState;
use ferrite_pane::composer::{Composer, Edited, Role};
use ferrite_ui::components;
use ferrite_ui::theme::*;
pub(crate) use messages::Message;
use messages::Messages;

gpui::actions!(
    palette,
    [
        // ⌘K: the palette, open or shut.
        Toggle,
        // ⌘⇧P / ⌘⇧D: the palette's two keyed commands.
        ShowParked,
        ReviewBranch,
        // Its own keys, in the `Palette` context.
        SelectNext,
        SelectPrevious,
        Confirm,
        Dismiss,
    ]
);

/// What the palette lists: everything (⌘K), the CLI sessions there are
/// to import (`import a past session`, `/import`), or the machines a new
/// Project can be made on (`add_project`, T3 Code's `choose-environment`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteScope {
    All,
    Sessions,
    Machines,
}

/// A row's section, in the order the palette draws them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Threads,
    Projects,
    Commands,
    Sessions,
    Machines,
    /// T3's add-project entry when nothing can take a Project: no heading.
    Connect,
}

impl Section {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Section::Threads => "Threads",
            Section::Projects => "Projects",
            Section::Commands => "Actions",
            Section::Sessions => "Sessions",
            Section::Machines => "Environments",
            Section::Connect => "",
        }
    }
}

/// How many Threads ⌘K lists before a query: the ones used last, as the
/// prototype's two.
pub(crate) const RECENTS_MAX: usize = 2;

/// The status filter's name, at the input row's right while it is on.
fn filter_word(filter: Attention) -> &'static str {
    use ferrite_ui::theme::words;
    match filter {
        Attention::Blocked => words::BLOCKED,
        Attention::Working => words::WORKING,
        Attention::Idle => words::IDLE,
        Attention::Done => words::DONE,
    }
}

/// Every command the palette offers (FL-4), in its table's order. Each runs
/// what its key or its old chrome ran; a row hides while its act is
/// unavailable (`cockpit::palette::command_rows`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    ParkThread,
    ShowParked,
    ReviewBranch,
    ReviewChanges,
    NewThread,
    NewWorktreeThread,
    ReopenLast,
    NewThreadIn(ProjectKey),
    FilterAll,
    FilterProject(ProjectKey),
    NewProject,
    EditProject(ProjectKey),
    Settings,
    PullRequests,
    Usage,
    ToggleSidebar,
    TogglePanel,
    ToggleDetails,
    TextLarger,
    TextSmaller,
    TextReset,
    Notifications,
    Shortcuts,
    NextRequest,
    CopyPrompt,
    ResendPrompt,
    /// The focused Thread's Rewind menu on its latest prompt.
    Rewind,
    /// A new Thread holding the focused Thread's whole conversation.
    Fork,
    Model,
    Effort,
    PermissionMode,
    RefreshMcp,
    ReconnectMcp,
    BackgroundTasks,
    ShowChanges,
    /// The Panel's `+` menu, its tab closed, a closed tab back (ADR 0039).
    SurfaceMenu,
    CloseSurface,
    ReopenSurface,
    ShowChecks,
    RefreshPr,
    OpenPr,
    /// Watch the Thread's PR for changes, or stop (ADR 0046): T3's PR menu
    /// `Watch for changes` and `Stop watching`.
    WatchPr,
    UnwatchPr,
    UpdateClis,
    UpdateFerrite,
    DiscardDraft,
    ImportSession,
    ResetKeys,
    /// The operator's own command, by its place in Settings `commands`.
    User(usize),
}

impl Command {
    /// The few acts ⌘K offers before a query (the prototype's): starting
    /// work. The rest wait for a query.
    fn primary(&self) -> bool {
        matches!(
            self,
            Command::NewThread | Command::NewWorktreeThread | Command::ImportSession
        )
    }

    /// The row's icon, where the icon family has one that says the act
    /// (the prototype's `edit`, `branch` and `layers`); the rest hold its
    /// place empty.
    fn icon(&self) -> Option<&'static str> {
        use ferrite_ui::icons::*;
        Some(match self {
            Command::NewThread | Command::NewThreadIn(_) => PEN_LINE,
            Command::NewProject => FOLDER_PLUS,
            Command::ImportSession => LAYERS,
            Command::NewWorktreeThread | Command::ReviewBranch => BRANCH,
            Command::ParkThread | Command::ShowParked => ARCHIVE,
            Command::Settings => GEAR,
            Command::PullRequests => GIT_PULL_REQUEST,
            Command::Usage => CHART_NO_AXES_COLUMN,
            Command::ToggleSidebar => SIDEBAR,
            Command::TogglePanel | Command::SurfaceMenu => PANEL_RIGHT,
            Command::ToggleDetails => DETAILS,
            Command::Notifications => BELL,
            Command::CopyPrompt => COPY,
            Command::ResendPrompt => RESEND,
            Command::Rewind => BACK,
            Command::Fork => BRANCH,
            Command::PermissionMode => SHIELD,
            Command::ShowChanges | Command::ReviewChanges => FILE,
            Command::RefreshPr | Command::RefreshMcp | Command::ReconnectMcp => REFRESH,
            Command::OpenPr => EXTERNAL,
            Command::WatchPr => EYE,
            Command::UnwatchPr => EYE_OFF,
            _ => return None,
        })
    }
}

/// What a row does when it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    /// Focus the Thread, or revive it.
    Thread(ThreadKey),
    /// Land on the Project's Thread that most needs the operator.
    Project(ProjectKey),
    /// Open the Project's Factory.
    Factory(ProjectKey),
    /// Open the Project's pull requests.
    PullRequests(ProjectKey),
    Command(Command),
    /// Import the session file and resume it: in place of `into` (a blank
    /// Pane the picker was opened for), else alongside.
    Adopt {
        path: std::path::PathBuf,
        into: Option<PaneIdentity>,
    },
    /// Make a Project on the machine: this computer (`here`) or another.
    NewProjectOn {
        machine: ferrite_core::MachineId,
        here: bool,
    },
    /// No machine can take a Project: Settings › Connections.
    ConnectMachine,
    /// Go to the message on the lines `lines` of the Thread's log, the words
    /// `typed` marked in it.
    Message {
        thread: ThreadKey,
        lines: std::ops::Range<ferrite_core::thread_log::page::Place>,
        typed: String,
    },
}

/// One palette row, ready to draw and to run.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub section: Section,
    pub name: SharedString,
    /// The words at the row's right, where it has no key: a Thread's
    /// Project, a Project's count, a command's description. Part of what
    /// the query matches.
    pub context: SharedString,
    /// A Thread's state, or a Project's roll-up: what the status filters
    /// read. `None` passes every filter.
    pub status: Option<ThreadState>,
    /// The row's tooltip: a Thread's working directory.
    pub detail: Option<SharedString>,
    /// The key that does the same, as the key table spells it (`cmd-n`),
    /// at the row's right in place of its context.
    pub keys: Option<String>,
    /// When the operator last used it (a Thread): the resting order.
    pub used: Option<std::time::SystemTime>,
    pub act: Act,
}

impl Row {
    /// Whether the status filter keeps the row: a row with no state always.
    fn passes(&self, filter: Option<Attention>) -> bool {
        match (filter, self.status) {
            (Some(filter), Some(status)) => status.attention() == filter,
            _ => true,
        }
    }
}

/// What the palette asks of the window.
pub(crate) enum PaletteEvent {
    /// ⏎ or a press on a row: run it. The window shuts the palette first.
    Run(Act),
    /// Esc: shut the palette and touch nothing else.
    Dismiss,
    /// Ask every machine for the messages that say what is typed.
    Search,
    /// The machine pick's way back (esc, backspace on an empty line, its
    /// arrow): the palette it came from, its line as it was.
    Back,
}

/// A surviving row: its index into the rows, and the name's lit ranges.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    row: usize,
    lit: Vec<Range<usize>>,
}

/// The import picker's session listing, asked of a machine's Server. It
/// lives on the picker that asked, so a picker closed or reopened since
/// drops it.
pub(crate) struct Listing {
    /// The blank Pane a pick replaces, if any.
    into: Option<PaneIdentity>,
    /// The machine whose sessions they are.
    machine: ferrite_core::MachineId,
    started: std::time::Instant,
    reply: ferrite_client::cockpit::Ask<ferrite_core::session_file::Found>,
}

/// The listing's answer: the Pane a pick replaces, the machine asked, and
/// the sessions found or why there are none.
pub(crate) type Listed = (
    Option<PaneIdentity>,
    ferrite_core::MachineId,
    std::io::Result<ferrite_core::session_file::Found>,
);

/// The palette: its scope, its rows and the filter's survivors, the cursor
/// over them, and the input line.
pub(crate) struct Palette {
    pub scope: PaletteScope,
    rows: Vec<Row>,
    /// The Thread on screen, which ⌘K at rest leaves out of its recents:
    /// the operator is already there.
    here: Option<ThreadKey>,
    shown: Vec<Shown>,
    /// The messages after them.
    messages: Messages,
    /// Counts the rows of both.
    cursor: usize,
    /// What the list says while it holds no rows at all — a list the query
    /// emptied says `no matches`.
    empty: SharedString,
    pub input: Entity<Composer>,
    scroll: ScrollHandle,
    /// The import picker's listing, until it answers.
    pub listing: Option<Listing>,
    /// The machine pick: the line of the palette it was opened from.
    pub parent_query: String,
    _edited: Subscription,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    /// A palette over `rows` (already in the order it draws them), its line
    /// seeded with `query`, opened over the Thread `here`.
    pub(crate) fn new(
        scope: PaletteScope,
        rows: Vec<Row>,
        here: Option<ThreadKey>,
        query: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = query.to_string();
        let input = cx.new(|cx| {
            let mut line = Composer::new(cx);
            line.set_role(Role::Field(Some("Palette")), cx);
            line.set_visible_row_limit(1, cx);
            if !query.is_empty() {
                line.set(query, cx);
            }
            line
        });
        let edited = cx.subscribe(&input, |palette: &mut Self, _, _: &Edited, cx| {
            palette.refilter(cx);
        });
        let mut palette = Self {
            scope,
            rows,
            here,
            shown: Vec::new(),
            messages: Messages::default(),
            cursor: 0,
            empty: NO_MATCHES.into(),
            input,
            scroll: ScrollHandle::new(),
            listing: None,
            parent_query: String::new(),
            _edited: edited,
        };
        palette.refilter(cx);
        palette
    }

    /// Replace the rows (a list that arrives after the palette opened) and
    /// what an empty list says; the query stands and filters them.
    pub(crate) fn set_rows(&mut self, rows: Vec<Row>, empty: SharedString, cx: &mut Context<Self>) {
        self.rows = rows;
        self.empty = empty;
        self.refilter(cx);
    }

    /// Wait for the sessions `machine`'s Server lists, for a pick to take
    /// the place of `into`.
    pub(crate) fn listen(
        &mut self,
        into: Option<PaneIdentity>,
        machine: ferrite_core::MachineId,
        reply: ferrite_client::cockpit::Ask<ferrite_core::session_file::Found>,
    ) {
        self.listing = Some(Listing {
            into,
            machine,
            started: std::time::Instant::now(),
            reply,
        });
    }

    /// The listing's answer once it lands, or once it has waited 15
    /// seconds; nothing while it is still out.
    pub(crate) fn listed(&mut self) -> Option<Listed> {
        let mut listing = self.listing.take()?;
        let found = match listing.reply.answer() {
            Some(found) => found,
            None if listing.started.elapsed() < std::time::Duration::from_secs(15) => {
                self.listing = Some(listing);
                return None;
            }
            None => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the listing timed out",
            )),
        };
        Some((listing.into, listing.machine, found))
    }

    /// What the line holds now.
    pub(crate) fn query(&self, cx: &gpui::App) -> String {
        self.input.read(cx).text().to_string()
    }

    /// Filter the rows by the line (`fuzzy::palette_match`, or a status
    /// filter's letter): survivors keep their order, never re-ranked; the
    /// cursor returns to the first.
    pub(crate) fn refilter(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        self.shown = filter(&self.rows, &query, self.scope, self.here);
        self.cursor = 0;
        self.scroll.scroll_to_item(0);
        let searches = self.scope == PaletteScope::All && status_filter(self.scope, &query).is_none();
        if self.messages.look_for(if searches { &query } else { "" }) {
            cx.emit(PaletteEvent::Search);
            self.say_when_slow(cx);
        }
        cx.notify();
    }

    /// The words to ask every machine for, while their answers are wanted.
    pub(crate) fn searched(&self) -> Option<&str> {
        self.messages.typed()
    }

    #[cfg(test)]
    pub(crate) fn messages(&self) -> impl Iterator<Item = &Message> {
        self.messages.rows().iter().map(|(message, _)| message)
    }

    /// `machines` were asked for the words typed.
    pub(crate) fn asked(&mut self, machines: Vec<ferrite_core::MachineId>, cx: &mut Context<Self>) {
        self.keeping_place(cx, |messages| messages.asked(machines));
    }

    /// What `machine` said of `typed`: its messages, and how many matched.
    /// Dropped once other words are typed.
    pub(crate) fn answered(
        &mut self,
        typed: &str,
        machine: ferrite_core::MachineId,
        messages: Vec<Message>,
        total: usize,
        cx: &mut Context<Self>,
    ) {
        self.keeping_place(cx, |kept| kept.answered(typed, machine, messages, total));
    }

    /// Change the messages with the cursor left on the row it is on.
    fn keeping_place(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Messages)) {
        let on = self.cursor.checked_sub(self.shown.len());
        let on = on.and_then(|at| self.messages.rows().get(at)).map(|(message, _)| message.place());
        change(&mut self.messages);
        if let Some(on) = on {
            let now = self.messages.rows().iter().position(|(message, _)| message.place() == on);
            self.cursor = now.map_or(self.cursor, |at| self.shown.len() + at).min(self.count().saturating_sub(1));
        }
        cx.notify();
    }

    /// Say it is searching only when the answer takes a moment.
    fn say_when_slow(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |palette, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(SCROLL_END_SHOW_DELAY_MS)).await;
            let _ = palette.update(cx, |palette, cx| {
                palette.messages.beat();
                cx.notify();
            });
        })
        .detach();
    }

    /// How many rows the cursor steps over.
    fn count(&self) -> usize {
        self.shown.len() + self.messages.rows().len()
    }

    /// ↑ / ↓: the cursor steps over the survivors, wrapping.
    pub(crate) fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.count() == 0 {
            return;
        }
        let count = self.count() as isize;
        self.cursor = (self.cursor as isize + delta).rem_euclid(count) as usize;
        let headed = self.headed(&self.query(cx));
        self.scroll.scroll_to_item(self.element_index(self.cursor, headed));
        cx.notify();
    }

    /// ⏎: the window runs the cursor's row. Nothing surviving, nothing runs.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(act) = self.act() {
            cx.emit(PaletteEvent::Run(act));
        }
    }

    /// Put the cursor on survivor `at` (a click).
    pub(crate) fn set_cursor(&mut self, at: usize, cx: &mut Context<Self>) {
        if at < self.count() && at != self.cursor {
            self.cursor = at;
            cx.notify();
        }
    }

    /// What the row under the cursor does.
    pub(crate) fn act(&self) -> Option<Act> {
        if let Some(row) = self.selected() {
            return Some(row.act.clone());
        }
        let (message, _) = self.messages.rows().get(self.cursor.checked_sub(self.shown.len())?)?;
        Some(Act::Message {
            thread: message.thread,
            lines: message.hit.lines.clone(),
            typed: self.messages.typed()?.to_string(),
        })
    }

    /// The row under the cursor, unless it is a message's.
    pub(crate) fn selected(&self) -> Option<&Row> {
        self.shown
            .get(self.cursor)
            .map(|shown| &self.rows[shown.row])
    }

    /// The surviving rows, in order — what the tests read.
    #[cfg(test)]
    pub(crate) fn survivors(&self) -> Vec<&Row> {
        self.shown
            .iter()
            .map(|shown| &self.rows[shown.row])
            .collect()
    }

    /// What the list says while it holds no rows — what the tests read.
    #[cfg(test)]
    pub(crate) fn empty_note(&self) -> &str {
        &self.empty
    }

    /// The lit ranges of survivor `at`'s name — what the tests read.
    #[cfg(test)]
    pub(crate) fn lit(&self, at: usize) -> Option<&[Range<usize>]> {
        self.shown.get(at).map(|shown| shown.lit.as_slice())
    }

    /// Whether the list heads its sections: ⌘K with a query, whose rows
    /// mix Threads, Projects and commands. At rest, and in a scoped
    /// palette, the rows say what they are.
    fn headed(&self, query: &str) -> bool {
        self.scope == PaletteScope::All && !query.is_empty()
    }

    /// Where survivor `at` stands among the list's children: each heading
    /// counts too.
    fn element_index(&self, at: usize, headed: bool) -> usize {
        let mut index = 0;
        let mut section = None;
        for (position, shown) in self.shown.iter().enumerate() {
            let row_section = self.rows[shown.row].section;
            if headed && section != Some(row_section) {
                section = Some(row_section);
                index += usize::from(!row_section.title().is_empty());
            }
            if position == at {
                return index;
            }
            index += 1;
        }
        // The messages' heading, then those before it.
        index + 1 + at - self.shown.len()
    }
}

/// The status filter a one-letter line asks for: `Some(None)` for `a`,
/// every state. Any other line is a search, and so is every line in the
/// import picker, whose sessions have no state.
fn status_filter(scope: PaletteScope, query: &str) -> Option<Option<Attention>> {
    if scope != PaletteScope::All {
        return None;
    }
    match query {
        "b" => Some(Some(Attention::Blocked)),
        "w" => Some(Some(Attention::Working)),
        "i" => Some(Some(Attention::Idle)),
        "d" => Some(Some(Attention::Done)),
        "a" => Some(None),
        _ => None,
    }
}

/// The rows the line keeps — a status filter's or the search's — with
/// their names' lit ranges. At rest ⌘K keeps the `RECENTS_MAX` Threads
/// used last other than the one `here`, newest first, then the primary
/// commands.
fn filter(rows: &[Row], query: &str, scope: PaletteScope, here: Option<ThreadKey>) -> Vec<Shown> {
    let whole = |index: usize| Shown {
        row: index,
        lit: Vec::new(),
    };
    if scope == PaletteScope::All && query.is_empty() {
        let mut recents: Vec<usize> = (0..rows.len())
            .filter(|index| rows[*index].section == Section::Threads)
            .filter(|index| !matches!(rows[*index].act, Act::Thread(thread) if Some(thread) == here))
            .collect();
        // Stable: Threads never used keep their tree order, last.
        recents.sort_by_key(|index| std::cmp::Reverse(rows[*index].used));
        recents.truncate(RECENTS_MAX);
        let actions = (0..rows.len()).filter(
            |index| matches!(&rows[*index].act, Act::Command(command) if command.primary()),
        );
        return recents.into_iter().chain(actions).map(whole).collect();
    }
    let (query, status) = match status_filter(scope, query) {
        Some(status) => ("", status),
        None => (query, None),
    };
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.passes(status))
        .filter_map(|(index, row)| {
            ferrite_ui::fuzzy::palette_match(query, &row.name, &row.context)
                .map(|lit| Shown { row: index, lit })
        })
        .collect()
}

pub(crate) const NO_MATCHES: &str = "No matches";

impl Render for Palette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query(cx);
        let headed = self.headed(&query);
        let picking_machine = self.scope == PaletteScope::Machines;
        let lead = if picking_machine {
            components::button("palette-back")
                .debug_selector(|| "palette-back".into())
                .p_0()
                .child(ferrite_ui::icons::icon(ferrite_ui::icons::ARROW_LEFT, ICON, TEXT))
                .on_click(cx.listener(|_, _: &gpui::ClickEvent, _, cx| cx.emit(PaletteEvent::Back)))
                .into_any_element()
        } else {
            search_icon().into_any_element()
        };
        let mut field = input_row(lead, "palette-input", self.input.clone(), query.is_empty().then_some("Search"));
        if let Some(filter) = status_filter(self.scope, &query).flatten() {
            field = field.child(
                div()
                    .debug_selector(|| "palette-filter".into())
                    .flex_shrink_0()
                    .text_size(px(T_SM))
                    .whitespace_nowrap()
                    .text_color(rgb(filter_ink(filter)))
                    .child(filter_word(filter)),
            );
        }
        if self.messages.slow() {
            field = field.child(
                div()
                    .debug_selector(|| "palette-searching".into())
                    .flex_shrink_0()
                    .text_size(px(T_SM))
                    .whitespace_nowrap()
                    .text_color(rgb(TEXT_3))
                    .child("Searching\u{2026}"),
            );
        }
        let mut list = list("palette-rows", &self.scroll);
        let mut section = None;
        for (at, shown) in self.shown.iter().enumerate() {
            let row = &self.rows[shown.row];
            if headed && section != Some(row.section) {
                section = Some(row.section);
                let title = row.section.title();
                if !title.is_empty() {
                    list = list.child(
                        ferrite_ui::menu::section(title, None, None)
                            .debug_selector(move || format!("palette-section-{at}")),
                    );
                }
            }
            list = list.child(pressable(at, row_element(at, row, &shown.lit, at == self.cursor), cx));
        }
        if !self.messages.rows().is_empty() {
            list = list.child(
                ferrite_ui::menu::section("Messages", None, self.messages.cut())
                    .debug_selector(|| "palette-section-messages".into()),
            );
        }
        for (index, (message, marks)) in self.messages.rows().iter().enumerate() {
            let at = self.shown.len() + index;
            list = list.child(pressable(at, message.element(at, marks, at == self.cursor), cx));
        }
        if self.count() == 0 {
            let note = if self.messages.waiting() {
                // Its height, so an answer moves no more than it must.
                "".into()
            } else if self.rows.is_empty() {
                self.empty.clone()
            } else {
                NO_MATCHES.into()
            };
            list = list.child(ferrite_ui::menu::note(note).debug_selector(|| "palette-empty".into()));
        }
        // It comes in as every sheet does (`dialog-in`), growing from its
        // top over its veil darkening in; it leaves as `cockpit::palette`
        // draws it (`float_out`).
        ferrite_ui::motion::dialog_in_casting(
            "palette-in",
            dialog()
                .debug_selector(|| "palette".into())
                .child(ferrite_ui::art::wash(ferrite_ui::theme::ART.palette))
                // A press inside never reaches the veil or the board under it.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_action(cx.listener(|palette, _: &SelectNext, _, cx| palette.step(1, cx)))
                .on_action(cx.listener(|palette, _: &SelectPrevious, _, cx| palette.step(-1, cx)))
                .on_action(cx.listener(|palette, _: &Confirm, _, cx| palette.confirm(cx)))
                .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(PaletteEvent::Dismiss)))
                .when(picking_machine, |dialog| {
                    dialog.capture_action(cx.listener(
                        |palette, _: &ferrite_pane::composer::Backspace, _, cx| {
                            if palette.query(cx).is_empty() {
                                cx.stop_propagation();
                                cx.emit(PaletteEvent::Back);
                            }
                        },
                    ))
                })
                .child(field)
                .child(list),
            components::lift,
            ferrite_ui::motion::FROM_TOP,
        )
    }
}

/// The status filter's word in its state's ink: hue for the two states
/// that have one (needs you, working), `TEXT_2` for idle and done (done
/// is a shape, not a hue).
fn filter_ink(filter: Attention) -> u32 {
    match filter {
        Attention::Blocked => WARN,
        Attention::Working => OK,
        Attention::Idle | Attention::Done => TEXT_2,
    }
}

/// The palette's dialog (`sheet::dialog`) at `PALETTE_W`, `S2` of air
/// under its rows. The shortcuts sheet wears it too.
pub(crate) fn dialog() -> gpui::Div {
    ferrite_ui::sheet::dialog(PALETTE_W)
        .cursor_default()
        .occlude()
        .pb(px(S2))
}

/// The dialog's field, the prototype's `.q`: `BAR_LG` over a `LINE` rule,
/// `lead` (the search icon, or the machine pick's back arrow) then the line
/// in `T_LG`, its `placeholder` in `TEXT_3` while it is empty. The caller
/// adds what stands at its right.
pub(crate) fn input_row(
    lead: impl IntoElement,
    selector: &'static str,
    input: Entity<Composer>,
    placeholder: Option<&'static str>,
) -> gpui::Div {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .h(px(BAR_LG))
        .px(px(S5))
        .border_b_1()
        .border_color(LINE)
        .child(lead)
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .text_size(px(T_LG))
                .text_color(rgb(TEXT))
                // Behind the line, so the caret stands at its start.
                .children(placeholder.map(|words| {
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .text_color(rgb(TEXT_3))
                        .child(words)
                }))
                .child(input),
        )
}

pub(crate) fn search_icon() -> impl IntoElement {
    ferrite_ui::icons::icon(ferrite_ui::icons::SEARCH, ICON, TEXT)
}

/// The dialog's list under its field: the menus' rows `S2` in from its
/// sides and top, scrolling past `PALETTE_MAX_H`.
pub(crate) fn list(id: &'static str, scroll: &ScrollHandle) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .min_h_0()
        .max_h(px(PALETTE_MAX_H))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .pt(px(S2))
        .px(px(S2))
}

/// `element`, the row at `at`: a press runs it.
fn pressable(at: usize, element: gpui::Stateful<gpui::Div>, cx: &mut Context<Palette>) -> gpui::Stateful<gpui::Div> {
    element.on_click(cx.listener(move |palette, _: &gpui::ClickEvent, _, cx| {
        cx.stop_propagation();
        palette.set_cursor(at, cx);
        palette.confirm(cx);
    }))
}

/// A row's icon: a Thread is a recent one (the prototype's `clock`), a
/// Project its folder, its Factory and pull requests theirs, a session one
/// to bring back (`layers`), a command its own where it has one.
fn icon(row: &Row) -> Option<&'static str> {
    use ferrite_ui::icons::*;
    match &row.act {
        Act::Thread(_) => Some(CLOCK_FACE),
        Act::Project(_) => Some(FOLDER),
        Act::Factory(_) => Some(FACTORY),
        Act::PullRequests(_) => Some(GIT_PULL_REQUEST),
        Act::Command(command) => command.icon(),
        Act::Adopt { .. } => Some(LAYERS),
        Act::NewProjectOn { here, .. } => Some(machine(*here)),
        Act::ConnectMachine => Some(GEAR),
        Act::Message { .. } => None,
    }
}

/// One palette row, the menus' `.mi`: the icon in its `ICON_SM` place (held
/// empty where there is none, so the names start on one edge), the name
/// with its matches lit, and at the right its key or else its context as a
/// `.kbd`; the cursor row `HOVER`, its words `TEXT`. A Thread's working
/// directory is its tooltip.
fn row_element(
    at: usize,
    row: &Row,
    lit: &[Range<usize>],
    cursor: bool,
) -> gpui::Stateful<gpui::Div> {
    let ink = if cursor { TEXT } else { TEXT_2 };
    let name =
        StyledText::new(row.name.clone()).with_highlights(components::match_highlights(lit, false));
    let trail = row
        .keys
        .clone()
        .or_else(|| (!row.context.is_empty()).then(|| row.context.to_string()));
    let face = ferrite_ui::menu::row_frame(cursor)
        .flex_shrink_0()
        .debug_selector(move || format!("palette-row-{at}"))
        .text_color(rgb(ink))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .size(px(ICON_SM))
                .children(icon(row).map(|path| ferrite_ui::icons::icon(path, ICON_SM, ink))),
        )
        .child(div().flex_1().min_w_0().truncate().child(name))
        .children(trail.map(|words| {
            div()
                .flex_shrink_0()
                .max_w(px(PALETTE_W / 2.))
                .ml(px(S2))
                .truncate()
                .child(ferrite_ui::menu::key_label(&words))
        }));
    ferrite_ui::menu::with_role(("palette-row", at), face, cursor, true)
        .when_some(row.detail.clone(), |row, detail| row.tooltip(ferrite_ui::menu::tooltip(detail)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(name: &str, context: &str, id: u64) -> Row {
        state_thread(name, context, id, ThreadState::Working)
    }

    fn state_thread(name: &str, context: &str, id: u64, status: ThreadState) -> Row {
        Row {
            section: Section::Threads,
            name: name.to_string().into(),
            context: context.to_string().into(),
            status: Some(status),
            detail: None,
            keys: None,
            used: None,
            act: Act::Thread(ThreadKey::fixture(0, id)),
        }
    }

    fn command(name: &str, context: &str, command: Command) -> Row {
        Row {
            section: Section::Commands,
            name: name.to_string().into(),
            context: context.to_string().into(),
            status: None,
            detail: None,
            keys: None,
            used: None,
            act: Act::Command(command),
        }
    }

    fn session(name: &str, context: &str) -> Row {
        Row {
            section: Section::Sessions,
            name: name.to_string().into(),
            context: context.to_string().into(),
            status: None,
            detail: None,
            keys: None,
            used: None,
            act: Act::Adopt {
                path: name.into(),
                into: None,
            },
        }
    }

    fn names<'a>(rows: &'a [Row], shown: &[Shown]) -> Vec<&'a str> {
        shown
            .iter()
            .map(|shown| rows[shown.row].name.as_ref())
            .collect()
    }

    /// The filter keeps the table's order and lights only the names.
    #[test]
    fn par_keeps_the_prototypes_rows_in_order() {
        let rows = vec![
            thread("Nav rows jitter on stream start", "ferrite \u{b7} done", 1),
            thread("Perf: layout cache", "perf sweep \u{b7} working", 2),
            thread("Close stale issues", "perf sweep \u{b7} question", 3),
            thread("Parked \u{b7} Release 0.5.0 notes", "ferrite \u{b7} 2h", 4),
            thread("Port onboarding flow", "zeron \u{b7} working", 5),
            command("park thread", "", Command::ParkThread),
            command("show parked", "", Command::ShowParked),
            command(
                "review branch",
                "against the default branch",
                Command::ReviewBranch,
            ),
        ];
        let shown = filter(&rows, "par", PaletteScope::All, None);
        assert_eq!(
            names(&rows, &shown),
            [
                "Perf: layout cache",
                "Parked \u{b7} Release 0.5.0 notes",
                "Port onboarding flow",
                "park thread",
                "show parked",
            ]
        );
    }

    /// At rest (nothing typed) ⌘K opens as the prototype's does: the
    /// Threads used last, newest first and at most `RECENTS_MAX`, then the
    /// few commands that start work. Every other row waits for a query, and
    /// the Thread on screen is not a recent.
    #[test]
    fn at_rest_all_lists_recents_then_actions() {
        let used = |thread: &mut Row, ago: u64| {
            thread.used = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000 - ago));
        };
        let mut rows: Vec<Row> = (1..=10)
            .map(|id| thread(&format!("thread {id}"), "", id))
            .collect();
        used(&mut rows[9], 1);
        used(&mut rows[0], 5);
        rows.push(command("park thread", "", Command::ParkThread));
        rows.push(command("new thread", "", Command::NewThread));
        let shown = names(&rows, &filter(&rows, "", PaletteScope::All, None));
        assert_eq!(shown.len(), RECENTS_MAX + 1);
        assert_eq!(&shown[..2], ["thread 10", "thread 1"], "newest first");
        assert_eq!(shown.last(), Some(&"new thread"), "only what starts work");
        let here = Some(ThreadKey::fixture(0, 10));
        let shown = names(&rows, &filter(&rows, "", PaletteScope::All, here));
        assert_eq!(&shown[..2], ["thread 1", "thread 2"], "not the one on screen");
        let threads = filter(&rows, "thread", PaletteScope::All, None);
        assert_eq!(threads.len(), 12, "a query reaches every row");
    }

    /// A one-letter line keeps the rows in its one of the four states —
    /// failed reads as idle — and every command, which has no state; `a`
    /// keeps every row.
    #[test]
    fn a_status_letter_keeps_its_states_rows_and_every_command() {
        let rows = vec![
            state_thread("waits", "", 1, ThreadState::Waiting(ferrite_nav::Ask::Approval)),
            state_thread("broke", "", 2, ThreadState::Failed),
            state_thread("runs", "", 3, ThreadState::Working),
            state_thread("finished", "", 5, ThreadState::Done),
            state_thread("quiet", "", 6, ThreadState::Rest),
            state_thread("shelved", "", 7, ThreadState::Parked),
            command("settings", "", Command::Settings),
        ];
        let kept = |query| names(&rows, &filter(&rows, query, PaletteScope::All, None));
        assert_eq!(kept("b"), ["waits", "settings"]);
        assert_eq!(kept("w"), ["runs", "settings"]);
        assert_eq!(kept("d"), ["finished", "settings"]);
        assert_eq!(kept("i"), ["broke", "quiet", "shelved", "settings"]);
        assert_eq!(kept("a").len(), rows.len());
    }

    /// The letter after a status letter makes the line a search, whatever
    /// the state: no name is hidden by the filter its first letter names.
    #[test]
    fn a_second_letter_searches_every_state() {
        let rows = vec![
            state_thread("debug crash", "", 1, ThreadState::Rest),
            state_thread("wire up", "", 2, ThreadState::Done),
        ];
        let kept = |query| names(&rows, &filter(&rows, query, PaletteScope::All, None));
        assert_eq!(kept("d"), ["wire up"]);
        assert_eq!(kept("de"), ["debug crash"]);
        assert_eq!(kept("wi"), ["wire up"]);
    }

    /// In the import picker a status letter is a search: a session has no
    /// state for it to filter by.
    #[test]
    fn a_status_letter_searches_the_import_picker() {
        let rows = vec![
            session("deploy script", "ferrite"),
            session("fix the nav", "zeron"),
        ];
        let shown = filter(&rows, "d", PaletteScope::Sessions, None);
        assert_eq!(names(&rows, &shown), ["deploy script"]);
    }

    /// The headings are sentence case, commands are `Actions`, and the
    /// prototype's rows lead with its icons: a Thread its `clock`, the
    /// commands that start work `edit`, `branch` and `layers`.
    #[test]
    fn headings_and_icons_follow_the_prototype() {
        use ferrite_ui::icons::{BRANCH, CLOCK_FACE, LAYERS, PEN_LINE};
        assert_eq!(Section::Threads.title(), "Threads");
        assert_eq!(Section::Commands.title(), "Actions");
        assert_eq!(icon(&thread("a thread", "", 1)), Some(CLOCK_FACE));
        assert_eq!(Command::NewThread.icon(), Some(PEN_LINE));
        assert_eq!(Command::NewWorktreeThread.icon(), Some(BRANCH));
        assert_eq!(Command::ImportSession.icon(), Some(LAYERS));
        assert_eq!(Command::FilterAll.icon(), None);
    }
}

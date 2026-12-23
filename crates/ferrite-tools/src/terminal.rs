//! The Terminal: the user's shell in the Thread's folder,
//! `ferrite-terminal`'s grid, a Panel Surface a tab (ADR 0039).
//!
//! - **Opening:** ⌘J brings the Thread's last terminal forward, or starts
//!   its first; the row's `+` and the Panel's (Terminal, T) start another.
//!   Closing a tab ends its shells; a shell that exits on its own goes.
//! - **The row** (`draw`): Find, Split right, Split down, New, and `⋯`,
//!   whose menu is the right-click's. Split, a × closes the shown shell.
//! - **Split:** a tab's shells lie beside or under one another, `SPLIT_MOST`
//!   at most. The one last pressed is shown: the row and the tab's title
//!   are its.
//! - **Title** (`title`): what the shell names itself, else `Terminal N`.
//! - **Find** (`find`): the shared bar, over the whole scrollback.
//! - **The menu:** Attach selection as context (with a selection), Copy,
//!   Paste, Select all, Clear terminal; then Cursor style ›, Blink cursor,
//!   Copy on select, Scrollback ›. A selection also hangs the `Attach as
//!   context` pill over itself.
//! - **Attach as context** is the Reply card in the Composer's tray, the
//!   same one the message menu's `Attach message as context` makes.
//!
//! Every Thread's shells live in one view of their own (ADR 0041), which
//! the Panel draws as the body of whichever terminal it shows. What it draws
//! of the window it reads through a `Source`, which the Cockpit makes over
//! itself (`terminal_inputs`) and a test over a fixture; what it asks of
//! the window (a menu, Attach, an address opened, a shell started or
//! closed, a tab gone) it says as a `TerminalsEvent`. Starting a shell needs
//! the Thread's folder and the machine, and closing one may need the
//! operator's word, so both are the window's.

use std::collections::HashMap;
use std::path::Path;

use ferrite_core::machine::Bridge;
use ferrite_core::ThreadKey;
use ferrite_pane::find::Find;
use ferrite_terminal::{Cursor, Settings, Terminal, TerminalEvent, TerminalView};
use ferrite_ui::components::MenuDoor;
use ferrite_ui::source::Source;
use ferrite_ui::{menu, theme};
use gpui::{
    AppContext as _, Axis, Context, Entity, EventEmitter, Focusable, Pixels, Point, SharedString,
    Window,
};

mod draw;
mod find;
mod title;

/// What a Terminal menu row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Attach,
    Copy,
    Paste,
    SelectAll,
    Clear,
    ToggleBlink,
    ToggleCopyOnSelect,
    Cursor(Cursor),
    Scrollback(usize),
}

/// A parent row's submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sub {
    CursorStyle,
    Scrollback,
}

/// What a row of the `⋯` menu does: a verb, or a submenu beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Verb(Verb),
    Sub(Sub),
}

/// The scrollbacks the menu offers.
const SCROLLBACKS: [usize; 3] = [1_000, theme::TERMINAL_SCROLLBACK, 100_000];

/// The most shells one tab holds.
const SPLIT_MOST: usize = 4;

/// One shell of the window, whichever tab holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellId(u64);

struct Shell {
    id: ShellId,
    /// It runs on another machine: a failed end is the connection's and
    /// leaves the shell's place to say so, and what it runs is not seen.
    remote: bool,
    /// What it, or a program in it, names its window.
    title: Option<SharedString>,
    state: State,
}

enum State {
    Running {
        view: Entity<TerminalView>,
        find: Option<Find>,
    },
    /// Why it never started, or ended.
    Failed(String),
}

impl Shell {
    fn view(&self) -> Option<&Entity<TerminalView>> {
        match &self.state {
            State::Running { view, .. } => Some(view),
            State::Failed(_) => None,
        }
    }
}

struct Tab {
    /// `Terminal N`'s N, and its Surface's (`SurfaceId::Terminal`).
    number: u64,
    /// Never empty: the tab goes with its last shell.
    shells: Vec<Shell>,
    /// The shell the row acts on: the last pressed.
    shown: usize,
    /// How the shells lie.
    split: Axis,
}

impl Tab {
    /// The shown shell's grid, while it runs.
    fn view(&self) -> Option<&Entity<TerminalView>> {
        self.shells[self.shown].view()
    }

    /// Take shell `id` out; the one now in its place is shown.
    fn remove(&mut self, id: ShellId) {
        let Some(at) = self.shells.iter().position(|shell| shell.id == id) else {
            return;
        };
        self.shells.remove(at);
        if self.shown > at || self.shown == self.shells.len() {
            self.shown = self.shown.saturating_sub(1);
        }
    }
}

/// What closing shells would end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Running {
    /// The programs that run in them, by name.
    pub programs: Vec<String>,
    /// One of them runs on another machine, where Ferrite cannot see what
    /// it runs.
    pub unseen: bool,
}

impl Running {
    pub fn add(&mut self, more: Running) {
        self.programs.extend(more.programs);
        self.unseen |= more.unseen;
    }

    /// The programs as the subject of a sentence, with its verb, or `None`
    /// when none runs.
    pub fn named(&self) -> Option<String> {
        let mut names: Vec<&str> = Vec::new();
        for name in &self.programs {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        let (last, rest) = names.split_last()?;
        Some(match rest {
            [] => format!("{last} is"),
            rest => format!("{} and {last} are", rest.join(", ")),
        })
    }

    /// Why closing wants the operator's word, or `None` when nothing would
    /// be lost.
    pub fn warning(&self) -> Option<String> {
        if let Some(programs) = self.named() {
            return Some(format!("{programs} still running and would stop."));
        }
        self.unseen
            .then(|| "It is on another machine. A program still running there would stop.".into())
    }
}

/// One Thread's shells.
#[derive(Default)]
struct Shells {
    tabs: Vec<Tab>,
    /// Tabs opened, which numbers the next.
    made: u64,
}

/// What the `⋯` menu sets, for every terminal of the window.
struct Prefs {
    settings: Settings,
    scrollback: usize,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            scrollback: theme::TERMINAL_SCROLLBACK,
        }
    }
}

fn scrollback_label(lines: usize) -> String {
    let digits = lines.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    format!("{out} lines")
}

fn spawn_shell(
    machine: Option<&Bridge>,
    directory: &Path,
    scrollback: usize,
    size: (u16, u16),
) -> std::io::Result<Terminal> {
    match machine {
        Some(machine) => {
            let (program, args) = machine.terminal_command(directory)?;
            Terminal::spawn_command(&std::env::temp_dir(), &program, args, scrollback, size)
        }
        None => Terminal::spawn(directory, scrollback, size),
    }
}

/// Every Thread's shells, and what the `⋯` menu set. One view, not one
/// per Thread: the menu's choices are the window's.
pub struct TerminalsView {
    /// The shell the Panel shows, as the window has it.
    inputs: Source<TerminalInputs>,
    threads: HashMap<ThreadKey, Shells>,
    /// Shells started, which names the next.
    started: u64,
    prefs: Prefs,
    /// The shown shell is to take the keyboard once it is drawn.
    focus_wanted: bool,
    /// Whether the shell had a selection as its menu opened.
    selected: bool,
}

/// What the Terminal draws from, as the window has it this frame.
pub struct TerminalInputs {
    /// The Thread whose Panel shows a shell, and the shell it shows.
    pub thread: ThreadKey,
    pub number: u64,
    /// Whether that Thread is the focused one: only then does the shell
    /// take the keyboard it was opened for.
    pub focused: bool,
    /// The row's `⋯`, which opens the shell's menu.
    pub more: MenuDoor,
}

/// What the Terminal asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalsEvent {
    /// `Attach as context`: the text, a Reply in the Thread's Composer.
    Attach { thread: ThreadKey, text: String },
    /// A right-click in a shell: its menu, at the press.
    Menu { thread: ThreadKey, at: Point<Pixels> },
    /// A ⌘-press on an address the shell printed.
    Open { thread: ThreadKey, address: String },
    /// The row's `⋯`: the same menu, under its button.
    MoreButton { thread: ThreadKey },
    /// Another terminal, in a tab of its own.
    New { thread: ThreadKey },
    /// Another shell in this tab, beside or under the shown one.
    Split {
        thread: ThreadKey,
        number: u64,
        axis: Axis,
    },
    /// Close one shell of a split tab.
    Close {
        thread: ThreadKey,
        number: u64,
        shell: ShellId,
    },
    /// Try again, on a shell that could not start.
    Retry { thread: ThreadKey, shell: ShellId },
    /// A tab's title changed.
    Titled,
    /// A tab's last shell ended on its own: the tab goes.
    Ended { thread: ThreadKey, number: u64 },
}

impl EventEmitter<TerminalsEvent> for TerminalsView {}

impl TerminalsView {
    pub fn new(inputs: Source<TerminalInputs>) -> Self {
        Self {
            inputs,
            threads: HashMap::new(),
            started: 0,
            prefs: Prefs::default(),
            focus_wanted: false,
            selected: false,
        }
    }

    fn tab(&self, thread: ThreadKey, number: u64) -> Option<&Tab> {
        self.threads.get(&thread)?.tabs.iter().find(|tab| tab.number == number)
    }

    fn tab_mut(&mut self, thread: ThreadKey, number: u64) -> Option<&mut Tab> {
        self.threads.get_mut(&thread)?.tabs.iter_mut().find(|tab| tab.number == number)
    }

    fn shell_mut(&mut self, id: ShellId) -> Option<&mut Shell> {
        self.threads
            .values_mut()
            .flat_map(|shells| &mut shells.tabs)
            .flat_map(|tab| &mut tab.shells)
            .find(|shell| shell.id == id)
    }

    /// The shown shell of terminal `number` of `thread`, while it runs.
    pub fn shell(&self, thread: ThreadKey, number: u64) -> Option<Entity<TerminalView>> {
        self.tab(thread, number)?.view().cloned()
    }

    /// Whether a shell of terminal `number` of `thread`, or its find bar,
    /// has the keyboard.
    pub fn holds_focus(
        &self,
        thread: ThreadKey,
        number: u64,
        window: &Window,
        cx: &gpui::App,
    ) -> bool {
        self.tab(thread, number)
            .into_iter()
            .flat_map(|tab| &tab.shells)
            .any(|shell| match &shell.state {
                State::Running { view, find } => {
                    view.focus_handle(cx).is_focused(window)
                        || find
                            .as_ref()
                            .is_some_and(|find| find.holds_focus(window, cx))
                }
                State::Failed(_) => false,
            })
    }

    /// What terminal `number`'s tab says: the shown shell's title, or the
    /// terminal's own name.
    pub fn title(&self, thread: ThreadKey, number: u64) -> SharedString {
        self.tab(thread, number)
            .and_then(|tab| tab.shells[tab.shown].title.clone())
            .unwrap_or_else(|| {
                if number == 1 {
                    "Terminal".into()
                } else {
                    format!("Terminal {number}").into()
                }
            })
    }

    /// What closing terminal `number` of `thread` would end, or only
    /// `shell` of it.
    pub fn running(
        &self,
        thread: ThreadKey,
        number: u64,
        only: Option<ShellId>,
        cx: &gpui::App,
    ) -> Running {
        let shells = self
            .tab(thread, number)
            .into_iter()
            .flat_map(|tab| &tab.shells);
        Self::running_in(
            shells.filter(|shell| only.is_none_or(|only| shell.id == only)),
            cx,
        )
    }

    /// What every terminal of the window runs.
    pub fn all_running(&self, cx: &gpui::App) -> Running {
        Self::running_in(
            self.threads
                .values()
                .flat_map(|shells| &shells.tabs)
                .flat_map(|tab| &tab.shells),
            cx,
        )
    }

    fn running_in<'a>(shells: impl Iterator<Item = &'a Shell>, cx: &gpui::App) -> Running {
        let mut running = Running::default();
        for shell in shells {
            let Some(view) = shell.view().map(|view| view.read(cx)) else {
                continue;
            };
            if shell.remote {
                running.unseen |= view.used();
            } else {
                running.programs.extend(view.jobs());
            }
        }
        running
    }

    /// The shell ⌘W closes on its own: the shown one, of a split tab.
    pub fn split_shown(&self, thread: ThreadKey, number: u64) -> Option<ShellId> {
        let tab = self
            .tab(thread, number)
            .filter(|tab| tab.shells.len() > 1)?;
        Some(tab.shells[tab.shown].id)
    }

    /// One more terminal for `thread`, its shell in `directory`: its number.
    pub fn open(
        &mut self,
        thread: ThreadKey,
        directory: &Path,
        machine: Option<&Bridge>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let shell = self.start_shell(directory, machine, cx);
        let shells = self.threads.entry(thread).or_default();
        shells.made += 1;
        let number = shells.made;
        shells.tabs.push(Tab {
            number,
            shells: vec![shell],
            shown: 0,
            split: Axis::Horizontal,
        });
        self.focus_wanted = true;
        cx.notify();
        number
    }

    /// One more shell in terminal `number`, after the shown one. All of the
    /// tab's then lie along `axis`.
    pub fn split(
        &mut self,
        thread: ThreadKey,
        number: u64,
        axis: Axis,
        directory: &Path,
        machine: Option<&Bridge>,
        cx: &mut Context<Self>,
    ) {
        if self
            .tab(thread, number)
            .is_none_or(|tab| tab.shells.len() >= SPLIT_MOST)
        {
            return;
        }
        let shell = self.start_shell(directory, machine, cx);
        if let Some(tab) = self.tab_mut(thread, number) {
            tab.shown += 1;
            tab.shells.insert(tab.shown, shell);
            tab.split = axis;
        }
        self.focus_wanted = true;
        cx.emit(TerminalsEvent::Titled);
        cx.notify();
    }

    /// A shell in `directory`, or the reason there is none: its place says
    /// why instead of the door looking dead.
    fn start_shell(
        &mut self,
        directory: &Path,
        machine: Option<&Bridge>,
        cx: &mut Context<Self>,
    ) -> Shell {
        self.started += 1;
        let id = ShellId(self.started);
        let (settings, scrollback) = (self.prefs.settings, self.prefs.scrollback);
        // The column's width in cells, reckoned from the face's usual advance.
        let columns = ((theme::SIDE_PANEL_W - 2. * theme::S5)
            / (theme::T_SM * theme::CODE_ADVANCE)) as u16;
        let lines = (theme::TERMINAL_FIRST_ROWS) as u16;
        let state = match spawn_shell(machine, directory, scrollback, (columns, lines)) {
            Ok(shell) => {
                let view = cx.new(|cx| TerminalView::new(shell, settings, cx));
                cx.subscribe(&view, move |terminals, _, event: &TerminalEvent, cx| {
                    terminals.on_shell_event(id, event, cx)
                })
                .detach();
                State::Running { view, find: None }
            }
            Err(error) => State::Failed(error.to_string()),
        };
        Shell {
            id,
            remote: machine.is_some(),
            title: None,
            state,
        }
    }

    /// Start `shell` again, where it failed to start.
    pub fn retry(
        &mut self,
        shell: ShellId,
        directory: &Path,
        machine: Option<&Bridge>,
        cx: &mut Context<Self>,
    ) {
        if self
            .shell_mut(shell)
            .is_none_or(|shell| shell.view().is_some())
        {
            return;
        }
        let again = self.start_shell(directory, machine, cx);
        if let Some(shell) = self.shell_mut(shell) {
            *shell = again;
            self.focus_wanted = true;
            cx.notify();
        }
    }

    fn on_shell_event(&mut self, id: ShellId, event: &TerminalEvent, cx: &mut Context<Self>) {
        let holder = self.threads.iter_mut().find_map(|(thread, shells)| {
            let tab = shells
                .tabs
                .iter_mut()
                .find(|tab| tab.shells.iter().any(|shell| shell.id == id))?;
            Some((*thread, tab))
        });
        let Some((thread, tab)) = holder else {
            return;
        };
        let number = tab.number;
        let at = tab
            .shells
            .iter()
            .position(|shell| shell.id == id)
            .expect("the tab found by it");
        let shell = &mut tab.shells[at];
        match event {
            TerminalEvent::Attach(text) => cx.emit(TerminalsEvent::Attach { thread, text: text.clone() }),
            TerminalEvent::ContextMenu(at) => {
                self.read_selection(thread, number, cx);
                cx.emit(TerminalsEvent::Menu { thread, at: *at })
            }
            TerminalEvent::Failed(status) if shell.remote => {
                shell.state = State::Failed(format!(
                    "The remote terminal ended ({status}). Check the connection in Settings, then try again."
                ));
                cx.notify();
            }
            TerminalEvent::Exited | TerminalEvent::Failed(_) => {
                if self.end_shell(thread, number, id, cx) {
                    cx.emit(TerminalsEvent::Ended { thread, number });
                }
            }
            TerminalEvent::Open(address) => cx.emit(TerminalsEvent::Open {
                thread,
                address: address.clone(),
            }),
            TerminalEvent::Title(title) => {
                let title = title
                    .as_deref()
                    // A remote shell's first title is the console's own, for
                    // the program that carries the connection.
                    .filter(|title| !(shell.remote && title.ends_with(".exe")))
                    .and_then(title::tidy)
                    .map(SharedString::from);
                if shell.title != title {
                    shell.title = title;
                    cx.emit(TerminalsEvent::Titled);
                }
            }
        }
    }

    /// Shell `id` was pressed, its grid or its find bar: its tab shows it.
    fn show_shell(&mut self, id: ShellId, cx: &mut Context<Self>) {
        let tabs = self.threads.values_mut().flat_map(|shells| &mut shells.tabs);
        let pressed = tabs.into_iter().find_map(|tab| {
            let at = tab.shells.iter().position(|shell| shell.id == id)?;
            Some((tab, at))
        });
        if let Some((tab, at)) = pressed.filter(|(tab, at)| tab.shown != *at) {
            tab.shown = at;
            cx.emit(TerminalsEvent::Titled);
            cx.notify();
        }
    }

    /// The menu's rows go by what is selected as it opens.
    fn read_selection(&mut self, thread: ThreadKey, number: u64, cx: &gpui::App) {
        self.selected = self
            .shell(thread, number)
            .is_some_and(|view| view.read(cx).selection().is_some());
    }

    /// The window let go of `machine`: each of its shells ends with it,
    /// and its tab says so, to start again once the machine is back.
    pub fn let_go(&mut self, machine: ferrite_core::MachineId, cx: &mut Context<Self>) {
        let shells = self
            .threads
            .iter_mut()
            .filter(|(thread, _)| thread.machine() == machine)
            .flat_map(|(_, shells)| &mut shells.tabs)
            .flat_map(|tab| &mut tab.shells);
        for shell in shells.filter(|shell| shell.view().is_some()) {
            shell.state =
                State::Failed("The remote terminal ended when its machine was turned off.".into());
        }
        cx.notify();
    }

    /// A machine let go is held again: its Threads' shells are theirs.
    pub fn held_again(&mut self, rehold: ferrite_core::Rehold, cx: &mut Context<Self>) {
        let moved: Vec<_> = self.threads.extract_if(|thread, _| rehold.key(*thread).is_some()).collect();
        self.threads.extend(
            moved.into_iter().filter_map(|(thread, shells)| Some((rehold.key(thread)?, shells))),
        );
        cx.notify();
    }

    /// Terminal `number` of `thread` ends, every shell of it: its tab closed.
    pub fn end(&mut self, thread: ThreadKey, number: u64, cx: &mut Context<Self>) {
        let Some(shells) = self.threads.get_mut(&thread) else {
            return;
        };
        shells.tabs.retain(|tab| tab.number != number);
        if shells.tabs.is_empty() {
            self.threads.remove(&thread);
        }
        cx.notify();
    }

    /// One shell of terminal `number` ends. Whether it was the last, and
    /// the terminal ended with it.
    pub fn end_shell(
        &mut self,
        thread: ThreadKey,
        number: u64,
        shell: ShellId,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.tab_mut(thread, number) else {
            return false;
        };
        let had_keyboard = tab
            .shells
            .iter()
            .find(|held| held.id == shell)
            .and_then(Shell::view)
            .is_some_and(|view| view.read(cx).focused());
        tab.remove(shell);
        if tab.shells.is_empty() {
            self.end(thread, number, cx);
            return true;
        }
        self.focus_wanted |= had_keyboard;
        cx.emit(TerminalsEvent::Titled);
        cx.notify();
        false
    }

    /// The shown shell is to take the keyboard (⌘J back to it).
    pub fn want_focus(&mut self) {
        self.focus_wanted = true;
    }

    /// The shown shell takes the keyboard it was opened for, after the
    /// frame that draws it. Not sooner: a handle not yet in the window's
    /// tree cannot be focused. And not inside the frame: it is built on
    /// where the keyboard was when the root drew, so the next key would
    /// still be typed into the old owner.
    fn tend_focus(&mut self, inputs: &TerminalInputs, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.focus_wanted) {
            return;
        }
        let Some(view) = self.shell(inputs.thread, inputs.number).filter(|_| inputs.focused) else {
            return;
        };
        window.defer(cx, move |window, cx| {
            if view.read(cx).is_drawn() {
                // As a press on it would: what is selected elsewhere is no
                // longer what ctrl-c copies.
                gpui::base::TextSelection::clear(window, cx);
                let focus = view.focus_handle(cx);
                window.focus(&focus, cx);
            }
        });
    }

    /// A Terminal menu row, on shell `number` of `thread`.
    pub fn run_verb(&mut self, thread: ThreadKey, number: u64, verb: Verb, cx: &mut Context<Self>) {
        let Some(view) = self.shell(thread, number) else {
            return;
        };
        match verb {
            Verb::Attach => view.update(cx, |view, cx| view.attach_selection(cx)),
            Verb::Copy => {
                view.update(cx, |view, cx| view.copy(cx));
            }
            Verb::Paste => view.update(cx, |view, cx| view.paste(cx)),
            Verb::SelectAll => view.update(cx, |view, cx| view.select_all(cx)),
            Verb::Clear => view.update(cx, |view, cx| view.clear(cx)),
            Verb::ToggleBlink => self.prefs.settings.blink ^= true,
            Verb::ToggleCopyOnSelect => self.prefs.settings.copy_on_select ^= true,
            Verb::Cursor(cursor) => self.prefs.settings.cursor = cursor,
            Verb::Scrollback(lines) => self.prefs.scrollback = lines,
        }
        let (settings, scrollback) = (self.prefs.settings, self.prefs.scrollback);
        for view in self
            .threads
            .get(&thread)
            .into_iter()
            .flat_map(|t| &t.tabs)
            .flat_map(|tab| &tab.shells)
            .filter_map(Shell::view)
        {
            view.update(cx, |view, cx| view.configure(settings, scrollback, cx));
        }
        cx.notify();
    }

    /// The right-click menu's rows: the shell's verbs, then its settings.
    pub fn context_rows(&self) -> Vec<Option<(menu::Item, Row)>> {
        let selected = self.selected;
        let row = |label: &'static str, action: &str, verb: Verb, enabled: bool| {
            let chord = ferrite_ui::components::bound_chord_in(
                action,
                Some(ferrite_ui::keymap::TERMINAL),
            );
            let mut item = menu::Item::new(label).shortcut(chord.unwrap_or_default());
            item.disabled = !enabled;
            Some((item, Row::Verb(verb)))
        };
        let mut rows = Vec::new();
        if selected {
            rows.push(row("Attach selection as context", "terminal::Attach", Verb::Attach, true));
            rows.push(None);
        }
        rows.extend([
            row("Copy", "terminal::Copy", Verb::Copy, selected),
            row("Paste", "terminal::Paste", Verb::Paste, true),
            row("Select all", "terminal::SelectAll", Verb::SelectAll, true),
            None,
            row("Clear terminal", "", Verb::Clear, true),
            None,
        ]);
        rows.extend(self.setting_rows());
        rows
    }

    /// The shell's settings, as the right-click menu ends.
    fn setting_rows(&self) -> Vec<Option<(menu::Item, Row)>> {
        let prefs = &self.prefs;
        let cursor = match prefs.settings.cursor {
            Cursor::Block => "Block",
            Cursor::Bar => "Bar",
            Cursor::Underline => "Underline",
        };
        let check = |label: &'static str, on: bool, verb: Verb| {
            let mut item = menu::Item::new(label);
            item.checked = on;
            Some((item, Row::Verb(verb)))
        };
        vec![
            Some((menu::Item::new("Cursor style").detail(cursor), Row::Sub(Sub::CursorStyle))),
            check("Blink cursor", prefs.settings.blink, Verb::ToggleBlink),
            check("Copy on select", prefs.settings.copy_on_select, Verb::ToggleCopyOnSelect),
            Some((
                menu::Item::new("Scrollback").detail(scrollback_label(prefs.scrollback)),
                Row::Sub(Sub::Scrollback),
            )),
        ]
    }

    pub fn sub_rows(&self, sub: Sub) -> Vec<(menu::Item, Verb)> {
        let prefs = &self.prefs;
        match sub {
            Sub::CursorStyle => [
                ("Block", Cursor::Block),
                ("Bar", Cursor::Bar),
                ("Underline", Cursor::Underline),
            ]
            .into_iter()
            .map(|(label, cursor)| {
                let mut item = menu::Item::new(label);
                item.checked = prefs.settings.cursor == cursor;
                (item, Verb::Cursor(cursor))
            })
            .collect(),
            Sub::Scrollback => SCROLLBACKS
                .into_iter()
                .map(|lines| {
                    let mut item = menu::Item::new(scrollback_label(lines));
                    item.checked = prefs.scrollback == lines;
                    (item, Verb::Scrollback(lines))
                })
                .collect(),
        }
    }

    /// The numbers of the Thread's terminals — what the tests read.
    #[cfg(any(test, feature = "test-support"))]
    pub fn numbers(&self, thread: ThreadKey) -> Vec<u64> {
        self.threads
            .get(&thread)
            .map(|shells| shells.tabs.iter().map(|tab| tab.number).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;

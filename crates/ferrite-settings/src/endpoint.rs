//! The sheet that adds a self-hosted model server (ADR 0056), or changes
//! one (ADR 0057). Adding, it lists first the servers found on each of the
//! operator's computers (ADR 0058), each added where it was found with one
//! press; under them one press unfolds the typed form, which takes the
//! server's name, its address and its key, and one more the rest: its
//! context window and how its home
//! hosts it (slots, a start command, a stop command and the idle minutes
//! before it). Changing, it shows the server's name, fixed, and fills in
//! the rest as its home keeps it, the key left blank to keep it; a server
//! its home can unload has "Free the GPU when idle" and its idle minutes,
//! which stand in for the commands while it is on (ADR 0058). What is
//! typed is parsed at this edge: a number or a pairing that cannot be is
//! refused under the fields before anything is asked. The rest goes out
//! through its `Connect`, which the Cockpit makes over the server's home
//! and a test over answers of its own; a refusal there is said as it is
//! worded, every field left as typed. The key goes out `Withheld` and is
//! cleared as the sheet goes.

use std::io;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError};

use ferrite_core::account::AccountId;
use ferrite_core::endpoint::{Found, Hosting, Power};
use ferrite_core::protocol::{Done, Withheld};
use ferrite_core::MachineId;
use ferrite_pane::composer::Composer;
use gpui::prelude::*;
use gpui::{App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window};

use crate::form_sheet::{self, field, Next, Previous, Submit};

mod found;
pub use found::{Find, Finder};

/// What the sheet asks the server's home to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub name: String,
    pub address: String,
    /// `None`: adding, the server takes no key; changing, it keeps its key.
    pub key: Option<Withheld>,
    pub context: Option<u32>,
    pub hosting: Hosting,
    /// Adding, the computer that alone is asked to keep it, as its home:
    /// the one it was found on. None: the first that reaches it.
    pub on: Option<MachineId>,
}

/// Ask a server's home to keep a server, answered later.
pub type Connect = Rc<dyn Fn(Connection, &mut App) -> io::Result<Receiver<io::Result<Done>>>>;

/// What the sheet is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// A new server, its name typed.
    Add,
    /// The server `name`, as its home keeps it: its name fixed.
    Edit(Kept),
}

/// A server as its home keeps it, which a change starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub name: String,
    pub address: String,
    pub context: Option<u32>,
    pub hosting: Hosting,
    /// Its home says Ferrite can have it unload its models.
    pub unloads: bool,
}

/// What the sheet asks of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndpointEvent {
    /// The server is kept, as the account `AccountId`.
    Kept(AccountId),
    /// Its Cancel or its close: the sheet goes.
    Close,
}

/// Its lines, top to bottom: ⇥ walks those shown in this order.
struct Lines {
    name: Entity<Composer>,
    address: Entity<Composer>,
    key: Entity<Composer>,
    context: Entity<Composer>,
    slots: Entity<Composer>,
    start: Entity<Composer>,
    stop: Entity<Composer>,
    idle: Entity<Composer>,
    /// The idle minutes before Ferrite frees the GPU, drawn under "Free
    /// the GPU when idle" while it is on: never the stop command's.
    minutes: Entity<Composer>,
}

impl Lines {
    fn all(&self) -> [&Entity<Composer>; 9] {
        [
            &self.name,
            &self.address,
            &self.key,
            &self.context,
            &self.slots,
            &self.start,
            &self.stop,
            &self.idle,
            &self.minutes,
        ]
    }

    /// The lines that fold away, in order: the commands and their idle
    /// minutes only while Ferrite does not free the GPU (`frees`).
    fn folded(&self, frees: bool) -> Vec<&Entity<Composer>> {
        let commands = [&self.start, &self.stop, &self.idle];
        [&self.context, &self.slots].into_iter().chain(commands.into_iter().filter(|_| !frees)).collect()
    }
}

pub struct EndpointView {
    purpose: Purpose,
    connect: Connect,
    lines: Lines,
    /// The context window and the hosting lines are shown.
    unfolded: bool,
    /// "Free the GPU when idle", on or off, on a server its home can
    /// unload: while on, the idle minutes are its, and no command is sent.
    frees: Option<bool>,
    /// Adding, the servers found on each computer, while it looks and once
    /// it has, beside what the set holds already.
    finding: Option<(Finder, Finding)>,
    /// The typed form is drawn: always to change a server; to add one,
    /// once asked for, or when none was found.
    typed: bool,
    /// The computer a typed add is kept on: the one a server that needs a
    /// key was found on.
    on: Option<MachineId>,
    /// The found server being added, by its row.
    adding: Option<usize>,
    /// The connect out, while the home asks the server.
    asking: Option<Receiver<io::Result<Done>>>,
    /// Why the last Add or Save did not take, as it was said.
    refused: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<EndpointEvent> for EndpointView {}

/// The servers found on each computer: being looked for, or listed.
enum Finding {
    Looking(Receiver<Vec<(MachineId, Found)>>),
    Listed(Vec<found::Row>),
}

/// The words a context window that is no number of tokens is refused in.
const NO_CONTEXT: &str = "The context window is a number of tokens, like 131072";
const NO_SLOTS: &str = "Slots is a whole number, 1 or more";
const NO_IDLE: &str = "Stop after idle minutes is a whole number, 1 or more";
const NO_FREE_IDLE: &str = "Idle minutes is a whole number, 1 or more";
/// The switch that has the home free the server's GPU once it idles.
const FREES: &str = "Free the GPU when idle";
/// The servers found on the operator's computers, and what a row says.
const FOUND: &str = "Found on your computers";
const LOOKING: &str = "Looking\u{2026}";
const NONE_FOUND: &str = "No model servers found on your computers.";
const MANUAL: &str = "On a computer without Ferrite\u{2026}";
const ADD: &str = "Add";
const ADDING: &str = "Adding\u{2026}";
const ADDED: &str = "Added";
const NEEDS_KEY: &str = "Needs a key";
const STOP_WITHOUT_START: &str = "A stop command needs a start command";
const IDLE_WITHOUT_STOP: &str = "Stop after idle minutes needs a stop command";
/// The idle minutes a stop command waits when none are given, and those
/// before Ferrite frees a server's GPU.
pub(crate) const IDLE_MINUTES: std::num::NonZeroU32 = std::num::NonZeroU32::new(10).unwrap();

/// `typed` as a whole number of 1 or more, or nothing typed; else refused
/// in `refusal`.
fn whole(typed: Option<String>, refusal: &'static str) -> Result<Option<u32>, &'static str> {
    match typed {
        None => Ok(None),
        Some(typed) => match typed.parse::<u32>() {
            Ok(count) if count > 0 && typed.bytes().all(|byte| byte.is_ascii_digit()) => Ok(Some(count)),
            _ => Err(refusal),
        },
    }
}

impl EndpointView {
    pub fn new(purpose: Purpose, connect: Connect, cx: &mut Context<Self>) -> Self {
        let lines = Lines {
            name: field(cx),
            address: field(cx),
            key: field(cx),
            context: field(cx),
            slots: field(cx),
            start: field(cx),
            stop: field(cx),
            idle: field(cx),
            minutes: field(cx),
        };
        for line in lines.all() {
            cx.observe(line, |_, _, cx| cx.notify()).detach();
        }
        let (mut unfolded, mut frees) = (false, None);
        if let Purpose::Edit(kept) = &purpose {
            let hosting = &kept.hosting;
            let (start, stop) = (hosting.start(), hosting.stop());
            let number = |count: Option<u32>| count.map(|count| count.to_string()).unwrap_or_default();
            let line = |command: Option<&ferrite_core::endpoint::Command>| command.map(ToString::to_string).unwrap_or_default();
            let filled = [
                (&lines.name, kept.name.clone()),
                (&lines.address, kept.address.clone()),
                (&lines.context, number(kept.context)),
                (&lines.slots, number(hosting.slots.map(|slots| slots.get()))),
                (&lines.start, line(start)),
                (&lines.stop, line(stop.map(|stop| &stop.command))),
                (&lines.idle, number(stop.map(|stop| stop.idle_minutes.get()))),
                (&lines.minutes, number(hosting.unloads_after().map(std::num::NonZeroU32::get))),
            ];
            for (line, text) in filled {
                line.update(cx, |line, cx| line.fill(text, cx));
            }
            unfolded = kept.context.is_some() || hosting.slots.is_some() || start.is_some();
            let freed = hosting.unloads_after().is_some();
            frees = (kept.unloads || freed).then_some(freed);
        }
        Self {
            purpose,
            connect,
            lines,
            unfolded,
            frees,
            finding: None,
            typed: true,
            on: None,
            adding: None,
            asking: None,
            refused: None,
            focus: cx.focus_handle(),
        }
    }

    /// The sheet that adds a server, asking `finder` at once for those
    /// found on each computer, which it lists above its typed form. When
    /// the window cannot ask, none was found.
    pub fn finding(finder: Finder, connect: Connect, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(Purpose::Add, connect, cx);
        let finding = match (finder.find)(cx) {
            Ok(looking) => {
                view.typed = false;
                Finding::Looking(looking)
            }
            Err(_) => Finding::Listed(Vec::new()),
        };
        view.finding = Some((finder, finding));
        view
    }

    /// What takes the keyboard as the sheet comes up: its first line, or
    /// the sheet while no line is drawn.
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.shown().first().map_or_else(|| self.focus.clone(), |line| line.read(cx).focus_handle(cx))
    }

    /// Whether the keyboard is in the sheet, in any of its lines.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// The lines drawn now, in order: a change's name is fixed, the idle
    /// minutes follow "Free the GPU when idle" while it is on, and the
    /// folded lines are drawn while unfolded.
    fn shown(&self) -> Vec<&Entity<Composer>> {
        if !self.typed {
            return Vec::new();
        }
        let editing = matches!(self.purpose, Purpose::Edit(_));
        let frees = self.frees == Some(true);
        let lines = &self.lines;
        [&lines.name, &lines.address, &lines.key]
            .into_iter()
            .skip(usize::from(editing))
            .chain(frees.then_some(&lines.minutes))
            .chain(self.unfolded.then(|| lines.folded(frees)).into_iter().flatten())
            .collect()
    }

    /// Flip "Free the GPU when idle"; what each line holds stays.
    fn flip(&mut self, cx: &mut Context<Self>) {
        self.frees = self.frees.map(|on| !on);
        cx.notify();
    }

    /// Unfold the typed form under the servers found, or fold it away;
    /// unfolded so, it adds where the first that reaches the server is.
    fn unfold_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = !self.typed;
        if self.typed {
            self.on = None;
            window.focus(&self.focus(cx), cx);
        }
        cx.notify();
    }

    /// Unfold the folded lines, or fold them away; what they hold stays.
    fn fold(&mut self, cx: &mut Context<Self>) {
        self.unfolded = !self.unfolded;
        cx.notify();
    }

    /// Add or Save takes no press while the typed form is folded away, its
    /// name or its address is blank, or the home is asked.
    fn ready(&self, cx: &App) -> bool {
        self.typed
            && self.asking.is_none()
            && form_sheet::typed(&self.lines.name, cx).is_some()
            && form_sheet::typed(&self.lines.address, cx).is_some()
    }

    /// What is typed, as the home is asked it, or why it cannot be.
    fn connection(&self, cx: &App) -> Result<Connection, SharedString> {
        let typed = |line: &Entity<Composer>| form_sheet::typed(line, cx);
        let context = whole(typed(&self.lines.context), NO_CONTEXT)?;
        let slots = whole(typed(&self.lines.slots), NO_SLOTS)?;
        let connection = |hosting| Connection {
            name: typed(&self.lines.name).unwrap_or_default(),
            address: typed(&self.lines.address).unwrap_or_default(),
            key: typed(&self.lines.key).map(Withheld::new),
            context,
            hosting,
            on: self.on,
        };
        if self.frees == Some(true) {
            let minutes = whole(typed(&self.lines.minutes), NO_FREE_IDLE)?;
            return Ok(connection(Hosting::unloading(slots, Some(minutes.unwrap_or(IDLE_MINUTES.get())))?));
        }
        let idle = whole(typed(&self.lines.idle), NO_IDLE)?;
        let (start, stop) = (typed(&self.lines.start), typed(&self.lines.stop));
        if stop.is_some() && start.is_none() {
            return Err(STOP_WITHOUT_START.into());
        }
        if idle.is_some() && stop.is_none() {
            return Err(IDLE_WITHOUT_STOP.into());
        }
        let idle = stop.as_ref().map(|_| idle.unwrap_or(IDLE_MINUTES.get()));
        Ok(connection(Hosting::parse(slots, start.as_deref(), stop.as_deref(), idle)?))
    }

    /// Add or Save: what cannot be is refused here; the rest goes to the
    /// home, the key withheld.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let asked = match self.connection(cx) {
            Ok(connection) => (self.connect)(connection, cx).map_err(|error| error.to_string().into()),
            Err(refusal) => Err(refusal),
        };
        match asked {
            Ok(answer) => {
                self.asking = Some(answer);
                self.refused = None;
            }
            Err(refusal) => self.refused = Some(refusal),
        }
        cx.notify();
    }

    /// The lines as a person would have typed them, in order (name,
    /// address, key, context window, slots, start, stop, idle minutes),
    /// unfolded when any folded one holds words, then Add pressed.
    #[cfg(feature = "visual-reference")]
    pub fn type_and_submit(&mut self, typed: [&str; 8], cx: &mut Context<Self>) {
        for (line, text) in self.lines.all().into_iter().zip(typed) {
            line.update(cx, |line, cx| line.set(text.to_string(), cx));
        }
        self.unfolded |= typed[3..].iter().any(|text| !text.is_empty());
        self.submit(cx);
    }

    /// List what was found, once it lands; when nothing was, the typed
    /// form unfolds.
    fn poll_found(&mut self, cx: &mut Context<Self>) {
        let Some((finder, Finding::Looking(looking))) = &self.finding else {
            return;
        };
        let found = match looking.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(found) => found,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        let rows = found::rows(found, finder);
        self.typed |= rows.is_empty();
        if let Some((_, finding)) = &mut self.finding {
            *finding = Finding::Listed(rows);
        }
        cx.notify();
    }

    /// The found server in row `at`: added where it was found, no key,
    /// its GPU freed after 10 idle minutes when its home can; or, when it
    /// takes a key, the typed form unfolded with it filled in, bound to
    /// that computer, the keyboard on the key.
    fn add_found(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, Finding::Listed(rows))) = &self.finding else {
            return;
        };
        let Some(row) = rows.get(at).cloned() else {
            return;
        };
        if self.asking.is_some() {
            return;
        }
        match row.offer {
            found::Offer::Added => return,
            found::Offer::NeedsKey => {
                self.typed = true;
                self.on = Some(row.machine);
                let filled = [(&self.lines.name, row.name.to_string()), (&self.lines.address, row.found.address.to_string())];
                for (line, text) in filled {
                    line.update(cx, |line, cx| line.fill(text, cx));
                }
                let key = self.lines.key.read(cx).focus_handle(cx);
                window.focus(&key, cx);
            }
            found::Offer::Add => {
                let hosting = Hosting {
                    slots: None,
                    power: row.found.unloads.then_some(Power::Unload {
                        idle_minutes: IDLE_MINUTES,
                    }),
                };
                let connection = Connection {
                    name: row.name.to_string(),
                    address: row.found.address.to_string(),
                    key: None,
                    context: None,
                    hosting,
                    on: Some(row.machine),
                };
                match (self.connect)(connection, cx) {
                    Ok(answer) => {
                        self.asking = Some(answer);
                        self.adding = Some(at);
                        self.refused = None;
                    }
                    Err(error) => self.refused = Some(error.to_string().into()),
                }
            }
        }
        cx.notify();
    }

    /// Take what was found, and the home's answer, once each lands.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        self.poll_found(cx);
        let Some(asking) = &self.asking else {
            return;
        };
        let answer = match asking.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("Lost the connection to the server's home")),
        };
        self.asking = None;
        self.adding = None;
        match answer {
            Ok(Done::Endpoint { endpoint }) => cx.emit(EndpointEvent::Kept(endpoint.id)),
            Ok(other) => self.refused = Some(format!("An answer this sheet does not expect: {other:?}").into()),
            Err(error) => self.refused = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// The sheet went: the key it took goes with it.
    pub fn gone(&mut self, cx: &mut App) {
        self.lines.key.update(cx, |key, cx| key.set(String::new(), cx));
    }

    /// ⇥ / ⇧⇥: the next or the previous line shown, round.
    fn walk(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let lines: Vec<FocusHandle> = self.shown().into_iter().map(|line| line.read(cx).focus_handle(cx)).collect();
        form_sheet::walk(&lines, step, window, cx);
    }

    /// One line under its label, its hint inside while it is empty.
    fn line(
        &self,
        label: &'static str,
        hint: &'static str,
        line: &Entity<Composer>,
        selector: &'static str,
        window: &Window,
        cx: &App,
    ) -> gpui::Div {
        let focused = line.read(cx).focus_handle(cx).is_focused(window);
        let empty = line.read(cx).text().is_empty();
        ferrite_ui::field::text_field(
            label.into(),
            ferrite_ui::field::hinted(line.clone(), hint, empty),
            focused,
            selector,
        )
    }

    /// The servers found, each in its row, while it looks the one quiet
    /// line that says so, or the one that says none was found; and under
    /// them the press that unfolds the typed form.
    fn found(&self, finding: &Finding, cx: &mut Context<Self>) -> gpui::Div {
        use ferrite_ui::components::{self, ButtonKind};
        use ferrite_ui::theme;
        let quiet = |said: &'static str, selector: &'static str| {
            components::text_ui()
                .text_color(gpui::rgb(theme::TEXT_3))
                .debug_selector(move || selector.into())
                .child(said)
                .into_any_element()
        };
        let listed = match finding {
            Finding::Looking(_) => quiet(LOOKING, "endpoint-looking"),
            Finding::Listed(rows) if rows.is_empty() => quiet(NONE_FOUND, "endpoint-none-found"),
            Finding::Listed(rows) => gpui::div()
                .flex()
                .flex_col()
                .child(components::section_label(FOUND))
                .child(ferrite_ui::form::directory_list(
                    rows.iter().enumerate().map(|(at, row)| self.found_row(at, row, cx)),
                ))
                .into_any_element(),
        };
        let manual = components::text_button(
            "endpoint-manual",
            ButtonKind::Quiet,
            gpui::div()
                .flex()
                .items_center()
                .gap(gpui::px(theme::S2))
                .child(MANUAL)
                .child(components::fold_chevron("endpoint-manual-chevron", self.typed, theme::ICON_SM, theme::TEXT_3)),
            false,
            cx,
        )
        .debug_selector(|| "endpoint-manual".into())
        .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            view.unfold_typed(window, cx);
        }));
        gpui::div()
            .flex()
            .flex_col()
            .gap(gpui::px(theme::S4))
            .child(listed)
            .child(gpui::div().flex().ml(gpui::px(-theme::S4)).child(manual))
    }

    /// A found server's row: its name and computer, what it said of
    /// itself under them, and at its end Add, or what stands for it.
    fn found_row(&self, at: usize, row: &found::Row, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        use ferrite_ui::components::{self, ButtonKind, MenuItem};
        let detail = row.detail();
        let mut item = MenuItem::new(row.title());
        if !detail.is_empty() {
            item = item.note(detail);
        }
        let press = match row.offer {
            found::Offer::Added => {
                item = item.tag(ADDED);
                None
            }
            found::Offer::NeedsKey => Some(NEEDS_KEY),
            found::Offer::Add if self.adding == Some(at) => Some(ADDING),
            found::Offer::Add => Some(ADD),
        };
        let button = press.map(|label| {
            components::text_button(("endpoint-found-add", at), ButtonKind::Plain, label, self.asking.is_some(), cx)
                .debug_selector(move || format!("endpoint-found-add-{at}"))
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    view.add_found(at, window, cx);
                }))
        });
        ferrite_ui::menu::row_face(&item, false, false)
            .id(("endpoint-found", at))
            .debug_selector(move || format!("endpoint-found-{at}"))
            .flex_shrink_0()
            .mx(gpui::px(-ferrite_ui::theme::MENU_ROW_PAD_X))
            .cursor_default()
            .children(button)
    }

    /// The card, for the sheet host (`form_sheet::card`).
    pub fn card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<ferrite_ui::sheet::Drawn> {
        let x = ferrite_ui::sheet::sheet_close("endpoint-x", "Close", cx).on_click(cx.listener(
            |_, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(EndpointEvent::Close);
            },
        ));
        let lines = &self.lines;
        let (title, key_hint, primary, primary_id): (SharedString, _, _, &'static str) = match &self.purpose {
            Purpose::Add => ("Self-hosted server".into(), "Optional", "Add", "endpoint-add"),
            Purpose::Edit(kept) => (kept.name.clone().into(), "Unchanged", "Save", "endpoint-save"),
        };
        let frees = self.frees == Some(true);
        let folded = self.unfolded.then(|| {
            let commands = (!frees).then(|| {
                [
                    self.line("Start command", "Optional, like qwen4 start", &lines.start, "endpoint-start-focused", window, cx),
                    self.line("Stop command", "Optional", &lines.stop, "endpoint-stop-focused", window, cx),
                    self.line("Stop after idle minutes", "10", &lines.idle, "endpoint-idle-focused", window, cx),
                ]
            });
            gpui::div()
                .flex()
                .flex_col()
                .gap(gpui::px(ferrite_ui::theme::S5))
                .debug_selector(|| "endpoint-options-fields".into())
                .child(self.line(
                    "Context window",
                    "Optional, in tokens",
                    &lines.context,
                    "endpoint-context-focused",
                    window,
                    cx,
                ))
                .child(self.line(
                    "Slots",
                    "Optional, how many run at once",
                    &lines.slots,
                    "endpoint-slots-focused",
                    window,
                    cx,
                ))
                .children(commands.into_iter().flatten())
        });
        let switch = self.frees.map(|on| {
            let toggle = ferrite_ui::components::toggle_button("endpoint-frees", on, FREES, cx)
                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.flip(cx);
                }));
            gpui::div()
                .flex()
                .items_center()
                .gap(gpui::px(ferrite_ui::theme::S5))
                .child(ferrite_ui::components::text_ui().flex_1().min_w_0().child(FREES))
                .child(gpui::div().debug_selector(|| "endpoint-frees".into()).child(toggle))
        });
        let idle = frees.then(|| self.line("Idle minutes", "10", &lines.minutes, "endpoint-minutes-focused", window, cx));
        let typed = self.typed.then(|| {
            [
                matches!(self.purpose, Purpose::Add)
                    .then(|| self.line("Name", "gpu", &lines.name, "endpoint-name-focused", window, cx)),
                Some(self.line("Address", "http://127.0.0.1:8080", &lines.address, "endpoint-address-focused", window, cx)),
                Some(self.line("Key", key_hint, &lines.key, "endpoint-key-focused", window, cx)),
                switch,
                idle,
                folded,
            ]
        });
        let found = self.finding.as_ref().map(|(_, finding)| self.found(finding, cx));
        let body = gpui::div()
            .flex()
            .flex_col()
            .gap(gpui::px(ferrite_ui::theme::S5))
            .debug_selector(|| "endpoint-fields".into())
            .children(found)
            .children(typed.into_iter().flatten().flatten())
            .children(
                self.refused
                    .clone()
                    .map(|said| ferrite_ui::form::error_line(said).debug_selector(|| "endpoint-refused".into())),
            );
        let options = ferrite_ui::components::text_button(
            "endpoint-options",
            ferrite_ui::components::ButtonKind::Quiet,
            gpui::div()
                .flex()
                .items_center()
                .gap(gpui::px(ferrite_ui::theme::S2))
                .child("Options")
                .child(ferrite_ui::components::fold_chevron(
                    "endpoint-options-chevron",
                    self.unfolded,
                    ferrite_ui::theme::ICON_SM,
                    ferrite_ui::theme::TEXT_3,
                )),
            false,
            cx,
        )
        .debug_selector(|| "endpoint-options".into())
        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            view.fold(cx);
        }));
        let label = if self.asking.is_some() { "Checking\u{2026}" } else { primary };
        let right = form_sheet::buttons()
            .child(
                ferrite_ui::components::ghost_button("endpoint-cancel", "Cancel", cx)
                    .debug_selector(|| "endpoint-cancel".into())
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(EndpointEvent::Close);
                    })),
            )
            .children(self.typed.then(|| {
                ferrite_ui::form::primary_button(primary_id, label, !self.ready(cx), cx)
                    .debug_selector(move || primary_id.into())
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.submit(cx);
                    }))
            }));
        let options = gpui::div().children(self.typed.then_some(options));
        let card = form_sheet::card("endpoint-card", title, x, body, options, right)
            .on_action(cx.listener(|view, _: &Submit, _, cx| view.submit(cx)))
            .on_action(cx.listener(|view, _: &Next, window, cx| view.walk(1, window, cx)))
            .on_action(cx.listener(|view, _: &Previous, window, cx| view.walk(-1, window, cx)))
            .track_focus(&self.focus);
        Some(ferrite_ui::sheet::Drawn { card, above: None })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::mpsc::{channel, Sender};

    use ferrite_core::endpoint::{Address, Kind};
    use ferrite_core::protocol::{WireEndpoint, WireHeldEndpoint};
    use ferrite_ui::testing::{click, mount, record, shows, Heard};
    use gpui::{div, KeyBinding, TestAppContext, VisualTestContext};

    use super::*;

    /// The server's home, as a test keeps it: each connection asked, and
    /// the answers not given yet.
    #[derive(Default)]
    struct Server {
        asked: Vec<Connection>,
        waiting: Vec<Sender<io::Result<Done>>>,
    }

    struct Owner {
        view: Entity<EndpointView>,
    }

    impl Render for Owner {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let card = self.view.update(cx, |view, cx| view.card(window, cx)).map(|drawn| drawn.card);
            div().size_full().children(card)
        }
    }

    type Opened<'a> = (Entity<EndpointView>, Rc<RefCell<Server>>, Heard<EndpointEvent>, &'a mut VisualTestContext);

    fn open(cx: &mut TestAppContext, purpose: Purpose) -> Opened<'_> {
        open_as(cx, move |connect, cx| EndpointView::new(purpose, connect, cx))
    }

    fn open_as(
        cx: &mut TestAppContext,
        make: impl FnOnce(Connect, &mut Context<EndpointView>) -> EndpointView + 'static,
    ) -> Opened<'_> {
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("enter", Submit, Some(form_sheet::KEY_CONTEXT)),
                KeyBinding::new("tab", Next, Some(form_sheet::KEY_CONTEXT)),
                KeyBinding::new("shift-tab", Previous, Some(form_sheet::KEY_CONTEXT)),
            ])
        });
        let server = Rc::new(RefCell::new(Server::default()));
        let kept = server.clone();
        let connect: Connect = Rc::new(move |connection, _| {
            let mut server = kept.borrow_mut();
            server.asked.push(connection);
            let (answer, answered) = channel();
            server.waiting.push(answer);
            Ok(answered)
        });
        let (owner, cx) = mount(cx, move |_, cx| Owner {
            view: cx.new(|cx| make(connect, cx)),
        });
        let view = owner.read_with(cx, |owner, _| owner.view.clone());
        let heard = record(cx, &view, |event: &EndpointEvent| event.clone());
        let first = view.read_with(cx, |view, cx| view.focus(cx));
        cx.update(|window, cx| window.focus(&first, cx));
        cx.run_until_parked();
        (view, server, heard, cx)
    }

    fn says(cx: &mut VisualTestContext) -> String {
        cx.update(|window, _| window.debug_text("endpoint-card"))
            .unwrap_or_default()
            .join(" ")
    }

    fn type_in(view: &Entity<EndpointView>, cx: &mut VisualTestContext, pick: fn(&Lines) -> &Entity<Composer>, text: &str) {
        let line = view.read_with(cx, |view, _| pick(&view.lines).clone());
        line.update(cx, |line, cx| line.set(text.into(), cx));
        cx.run_until_parked();
    }

    fn text_of(view: &Entity<EndpointView>, cx: &mut VisualTestContext, pick: fn(&Lines) -> &Entity<Composer>) -> String {
        view.read_with(cx, |view, cx| pick(&view.lines).read(cx).text().to_string())
    }

    fn pump(view: &Entity<EndpointView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.poll(cx));
        cx.run_until_parked();
    }

    fn primary(cx: &mut VisualTestContext, selector: &str) -> Vec<SharedString> {
        cx.update(|window, _| window.debug_text(selector)).unwrap_or_default()
    }

    fn kept(id: &str) -> Done {
        Done::Endpoint {
            endpoint: WireHeldEndpoint {
                id: AccountId::new(id),
                endpoint: WireEndpoint {
                    address: "http://127.0.0.1:8080".into(),
                    models: vec!["Qwen4-35B-A3B".into()],
                    context: None,
                    home: ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef"),
                },
                made_ms: 1,
                changed_ms: 1,
                hosting: None,
                reported: None,
                resting: None,
            },
        }
    }

    /// `gpu` as its home keeps it: a context window, two slots, started
    /// and stopped after 15 idle minutes.
    fn gpu() -> Kept {
        Kept {
            name: "gpu".into(),
            address: "http://100.64.0.7:8080".into(),
            context: Some(131_072),
            hosting: Hosting::parse(Some(2), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).unwrap(),
            unloads: false,
        }
    }

    /// Add takes no press until a name and an address are typed, and none
    /// while it asks, when it says it is checking; then the server is
    /// added and the window told which.
    #[gpui::test]
    fn add_waits_for_a_name_and_an_address_then_checks(cx: &mut TestAppContext) {
        let (view, server, heard, cx) = open(cx, Purpose::Add);
        assert!(says(cx).contains("Self-hosted server"), "{}", says(cx));
        for hint in ["gpu", "http://127.0.0.1:8080", "Optional"] {
            assert!(says(cx).contains(hint), "{hint} in {}", says(cx));
        }
        click(cx, "endpoint-add");
        cx.simulate_keystrokes("enter");
        assert!(server.borrow().asked.is_empty(), "nothing to add yet");

        type_in(&view, cx, |lines| &lines.name, "GPU box");
        click(cx, "endpoint-add");
        assert!(server.borrow().asked.is_empty(), "no address yet");

        type_in(&view, cx, |lines| &lines.address, "http://127.0.0.1:8080");
        type_in(&view, cx, |lines| &lines.key, "sk-local");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            server.borrow().asked,
            [Connection {
                name: "GPU box".into(),
                address: "http://127.0.0.1:8080".into(),
                key: Some(Withheld::new("sk-local")),
                context: None,
                hosting: Hosting::default(),
                on: None,
            }]
        );
        assert_eq!(primary(cx, "endpoint-add"), ["Checking\u{2026}"]);
        click(cx, "endpoint-add");
        assert_eq!(server.borrow().asked.len(), 1, "one ask at a time");

        server.borrow_mut().waiting.remove(0).send(Ok(kept("gpu-box"))).unwrap();
        pump(&view, cx);
        assert_eq!(heard.take(), [EndpointEvent::Kept(AccountId::new("gpu-box"))]);
        view.update(cx, |view, cx| view.gone(cx));
        assert_eq!(text_of(&view, cx, |lines| &lines.key), "", "the key goes with the sheet");
    }

    /// The sheet opens folded: Options unfolds the context window and the
    /// hosting lines in place, in order, and folds them away again, what
    /// they hold kept and sent; ⇥ walks only the lines shown.
    #[gpui::test]
    fn options_unfold_the_rest_in_place(cx: &mut TestAppContext) {
        let (view, server, _, cx) = open(cx, Purpose::Add);
        assert!(!shows(cx, "endpoint-options-fields"), "folded at first");
        for focused in ["endpoint-address-focused", "endpoint-key-focused", "endpoint-name-focused"] {
            cx.simulate_keystrokes("tab");
            assert!(shows(cx, focused), "{focused}, folded");
        }

        click(cx, "endpoint-options");
        assert!(shows(cx, "endpoint-options-fields"));
        let said = says(cx);
        let order = ["Context window", "Slots", "Start command", "Stop command", "Stop after idle minutes"]
            .map(|label| said.find(label).unwrap_or_else(|| panic!("{label} in {said}")));
        assert!(order.is_sorted(), "{said}");
        for hint in ["Optional, in tokens", "Optional, how many run at once", "Optional, like qwen4 start"] {
            assert!(said.contains(hint), "{hint} in {said}");
        }
        for focused in [
            "endpoint-address-focused",
            "endpoint-key-focused",
            "endpoint-context-focused",
            "endpoint-slots-focused",
            "endpoint-start-focused",
            "endpoint-stop-focused",
            "endpoint-idle-focused",
            "endpoint-name-focused",
        ] {
            cx.simulate_keystrokes("tab");
            assert!(shows(cx, focused), "{focused}, unfolded");
        }

        type_in(&view, cx, |lines| &lines.slots, "2");
        click(cx, "endpoint-options");
        assert!(!shows(cx, "endpoint-options-fields"), "folded away");
        type_in(&view, cx, |lines| &lines.name, "gpu");
        type_in(&view, cx, |lines| &lines.address, "http://127.0.0.1:8080");
        cx.simulate_keystrokes("enter");
        assert_eq!(server.borrow().asked[0].hosting.slots.map(|slots| slots.get()), Some(2), "folded, still sent");
    }

    /// What cannot be is refused in words under the fields before the home
    /// is asked: a context window, slots or idle minutes that are no whole
    /// number of 1 or more, a stop command with no start command, idle
    /// minutes with no stop command. A stop command with no minutes stops
    /// after 10.
    #[gpui::test]
    fn what_cannot_be_is_refused_before_anything_is_asked(cx: &mut TestAppContext) {
        let (view, server, _, cx) = open(cx, Purpose::Add);
        click(cx, "endpoint-options");
        type_in(&view, cx, |lines| &lines.name, "gpu");
        type_in(&view, cx, |lines| &lines.address, "http://127.0.0.1:8080");
        let refused = |cx: &mut VisualTestContext, said: &str| {
            cx.simulate_keystrokes("enter");
            let shown = cx.update(|window, _| window.debug_text("endpoint-refused")).unwrap_or_default();
            assert_eq!(shown, [said]);
        };
        for wrong in ["128k", "-1", "0", "99999999999"] {
            type_in(&view, cx, |lines| &lines.context, wrong);
            refused(cx, NO_CONTEXT);
        }
        type_in(&view, cx, |lines| &lines.context, "");
        for wrong in ["two", "0", "1.5"] {
            type_in(&view, cx, |lines| &lines.slots, wrong);
            refused(cx, NO_SLOTS);
        }
        type_in(&view, cx, |lines| &lines.slots, "");
        type_in(&view, cx, |lines| &lines.stop, "qwen4 stop");
        refused(cx, STOP_WITHOUT_START);
        type_in(&view, cx, |lines| &lines.stop, "");
        type_in(&view, cx, |lines| &lines.idle, "15");
        refused(cx, IDLE_WITHOUT_STOP);
        type_in(&view, cx, |lines| &lines.start, "qwen4 start");
        type_in(&view, cx, |lines| &lines.stop, "qwen4 stop");
        type_in(&view, cx, |lines| &lines.idle, "0");
        refused(cx, NO_IDLE);
        assert!(server.borrow().asked.is_empty(), "nothing asked");

        type_in(&view, cx, |lines| &lines.idle, "");
        cx.simulate_keystrokes("enter");
        assert!(!shows(cx, "endpoint-refused"));
        let asked = server.borrow().asked[0].clone();
        assert_eq!(asked.context, None, "none given, none asked");
        assert_eq!(asked.key, None, "no key, none sent");
        assert_eq!(asked.hosting, Hosting::parse(None, Some("qwen4 start"), Some("qwen4 stop"), Some(10)).unwrap());
    }

    /// A refusal from the home is said as it words it, under the fields,
    /// which keep what was typed; the keyboard stays where it was.
    #[gpui::test]
    fn a_refusal_keeps_every_field(cx: &mut TestAppContext) {
        let (view, server, heard, cx) = open(cx, Purpose::Add);
        type_in(&view, cx, |lines| &lines.name, "gpu");
        type_in(&view, cx, |lines| &lines.address, "http://127.0.0.1:9");
        cx.simulate_keystrokes("enter");
        let refusal = "gpu at http://127.0.0.1:9 did not answer: connection refused";
        server.borrow_mut().waiting.remove(0).send(Err(io::Error::other(refusal))).unwrap();
        pump(&view, cx);
        assert!(shows(cx, "endpoint-refused"));
        assert!(says(cx).contains(refusal), "{}", says(cx));
        assert!(heard.take().is_empty());
        assert_eq!(text_of(&view, cx, |lines| &lines.name), "gpu");
        assert_eq!(text_of(&view, cx, |lines| &lines.address), "http://127.0.0.1:9");
        assert!(shows(cx, "endpoint-name-focused"), "the keyboard stays in the sheet");
        assert_eq!(primary(cx, "endpoint-add"), ["Add"]);
    }

    /// A change opens filled in as the home keeps the server: its name its
    /// title and not a line, the key blank to keep it, what is set
    /// unfolded; Save sends the change, the key kept, and a refusal is
    /// said as on Add.
    #[gpui::test]
    fn a_change_opens_filled_in_and_saves(cx: &mut TestAppContext) {
        let (view, server, heard, cx) = open(cx, Purpose::Edit(gpu()));
        let said = says(cx);
        assert!(said.starts_with("gpu"), "its name, its title: {said}");
        assert!(!said.contains("Name") && !said.contains("Self-hosted server"), "{said}");
        assert!(said.contains("Unchanged"), "{said}");
        assert!(!shows(cx, "endpoint-frees"), "its home cannot unload it");
        assert!(shows(cx, "endpoint-options-fields"), "what is set shows");
        assert!(shows(cx, "endpoint-address-focused"), "the keyboard on its first line");
        assert_eq!(text_of(&view, cx, |lines| &lines.address), "http://100.64.0.7:8080");
        assert_eq!(text_of(&view, cx, |lines| &lines.context), "131072");
        assert_eq!(text_of(&view, cx, |lines| &lines.slots), "2");
        assert_eq!(text_of(&view, cx, |lines| &lines.start), "qwen4 start");
        assert_eq!(text_of(&view, cx, |lines| &lines.stop), "qwen4 stop");
        assert_eq!(text_of(&view, cx, |lines| &lines.idle), "15");
        assert_eq!(primary(cx, "endpoint-save"), ["Save"]);
        assert!(!shows(cx, "endpoint-add"));

        type_in(&view, cx, |lines| &lines.slots, "x");
        click(cx, "endpoint-save");
        assert_eq!(cx.update(|window, _| window.debug_text("endpoint-refused")).unwrap_or_default(), [NO_SLOTS]);
        type_in(&view, cx, |lines| &lines.slots, "3");
        click(cx, "endpoint-save");
        let expected = Connection {
            name: "gpu".into(),
            address: "http://100.64.0.7:8080".into(),
            key: None,
            context: Some(131_072),
            hosting: Hosting::parse(Some(3), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).unwrap(),
            on: None,
        };
        assert_eq!(server.borrow().asked, [expected]);
        assert_eq!(primary(cx, "endpoint-save"), ["Checking\u{2026}"]);
        server.borrow_mut().waiting.remove(0).send(Ok(kept("gpu"))).unwrap();
        pump(&view, cx);
        assert_eq!(heard.take(), [EndpointEvent::Kept(AccountId::new("gpu"))]);
    }

    /// A server its home can unload opens with "Free the GPU when idle" and
    /// its idle minutes, no command line drawn while it is on, and Save
    /// sends the unload, its slots kept. Off, the commands are back under
    /// Options, a stop command after its own minutes; on again, what they
    /// hold is not sent.
    #[gpui::test]
    fn a_server_that_unloads_saves_its_switch_and_minutes(cx: &mut TestAppContext) {
        let freed = Kept {
            context: None,
            hosting: Hosting::unloading(Some(2), Some(15)).unwrap(),
            unloads: true,
            ..gpu()
        };
        let (view, server, _, cx) = open(cx, Purpose::Edit(freed));
        let saved = |cx: &mut VisualTestContext| {
            click(cx, "endpoint-save");
            let asked = server.borrow().asked.last().cloned().map(|asked| asked.hosting);
            if let Some(waiting) = server.borrow_mut().waiting.pop() {
                waiting.send(Err(io::Error::other("not yet"))).unwrap();
            }
            pump(&view, cx);
            asked
        };
        assert!(shows(cx, "endpoint-frees"));
        assert_eq!(text_of(&view, cx, |lines| &lines.minutes), "15");
        let said = says(cx);
        assert!(said.contains("Idle minutes") && !said.contains("Start command"), "{said}");
        assert_eq!(saved(cx), Hosting::unloading(Some(2), Some(15)).ok());
        type_in(&view, cx, |lines| &lines.minutes, "0");
        click(cx, "endpoint-save");
        assert_eq!(cx.update(|window, _| window.debug_text("endpoint-refused")).unwrap_or_default(), [NO_FREE_IDLE]);
        type_in(&view, cx, |lines| &lines.minutes, "15");

        click(cx, "endpoint-frees");
        let said = says(cx);
        assert!(said.contains("Start command") && said.contains("Stop after idle minutes"), "{said}");
        type_in(&view, cx, |lines| &lines.start, "qwen4 start");
        type_in(&view, cx, |lines| &lines.stop, "qwen4 stop");
        assert_eq!(saved(cx), Hosting::parse(Some(2), Some("qwen4 start"), Some("qwen4 stop"), Some(10)).ok());
        click(cx, "endpoint-frees");
        assert_eq!(saved(cx), Hosting::unloading(Some(2), Some(15)).ok(), "the commands are not sent");
    }

    /// A server added with one press frees its GPU; Edit turns the switch
    /// off and saves with no command typed: nothing rests it then.
    #[gpui::test]
    fn a_server_added_with_one_press_saves_with_its_switch_off(cx: &mut TestAppContext) {
        let added = Kept {
            context: None,
            hosting: Hosting::unloading(None, Some(IDLE_MINUTES.get())).unwrap(),
            unloads: true,
            ..gpu()
        };
        let (_, server, _, cx) = open(cx, Purpose::Edit(added));
        click(cx, "endpoint-frees");
        click(cx, "endpoint-save");
        assert!(!shows(cx, "endpoint-refused"), "{}", says(cx));
        assert_eq!(server.borrow().asked.last().map(|asked| asked.hosting.clone()), Some(Hosting::default()));
    }

    /// A server with nothing optional set opens folded for a change too.
    #[gpui::test]
    fn a_change_with_nothing_optional_opens_folded(cx: &mut TestAppContext) {
        let plain = Kept {
            context: None,
            hosting: Hosting::default(),
            ..gpu()
        };
        let (_, _, _, cx) = open(cx, Purpose::Edit(plain));
        assert!(!shows(cx, "endpoint-options-fields"));
        click(cx, "endpoint-cancel");
    }

    /// The computers a test finds servers on, and the server it holds.
    fn finder(found: Receiver<Vec<(MachineId, Found)>>, here: MachineId, there: MachineId) -> Finder {
        let found = RefCell::new(Some(found));
        Finder {
            find: Rc::new(move |_| found.borrow_mut().take().ok_or_else(|| io::Error::other("asked twice"))),
            machines: vec![(here, "devbox".into()), (there, "studio".into())],
            held: vec![(
                ferrite_core::endpoint::EndpointName::parse("coder").unwrap(),
                Some(there),
                Address::parse("http://127.0.0.1:9000").unwrap(),
            )],
        }
    }

    fn served(port: u16, kind: Option<Kind>, models: &[&str]) -> Found {
        Found {
            address: Address::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            kind,
            models: models.iter().map(|model| model.to_string()).collect(),
            context: None,
            slots: None,
            keyed: false,
            unloads: false,
        }
    }

    fn texts(cx: &mut VisualTestContext, selector: &str) -> String {
        cx.update(|window, _| window.debug_text(selector)).unwrap_or_default().join(" ")
    }

    /// Add looks first, in one quiet line, the typed form folded away;
    /// then lists each server found beside its computer and what it said
    /// of itself. Add adds it on the computer it was found on, no key, its
    /// GPU freed after 10 idle minutes when its home can; one held shows
    /// Added and no press.
    #[gpui::test]
    fn add_lists_the_servers_found_and_adds_one_where_it_was_found(cx: &mut TestAppContext) {
        let (here, there) = (MachineId::mint(), MachineId::mint());
        let (tell, found) = channel();
        let (view, server, heard, cx) = open_as(cx, move |connect, cx| {
            EndpointView::finding(finder(found, here, there), connect, cx)
        });
        assert_eq!(texts(cx, "endpoint-looking"), "Looking\u{2026}");
        assert!(shows(cx, "endpoint-manual"));
        assert!(!shows(cx, "endpoint-name-focused") && !shows(cx, "endpoint-add"), "{}", says(cx));

        let poly = Found {
            context: Some(131_072),
            slots: std::num::NonZeroU32::new(1),
            unloads: true,
            ..served(8080, Some(Kind::PolyStrata), &["Qwen4-35B-A3B"])
        };
        tell.send(vec![
            (here, poly),
            (here, served(11434, Some(Kind::Ollama), &["a", "b", "c"])),
            (there, served(9000, None, &["coder"])),
        ])
        .unwrap();
        pump(&view, cx);
        assert!(!shows(cx, "endpoint-looking"));
        assert!(says(cx).contains("Found on your computers"), "{}", says(cx));
        assert_eq!(texts(cx, "endpoint-found-0"), "qwen4 \u{b7} devbox PolyStrata \u{b7} 131,072 tokens \u{b7} 1 slot Add");
        assert_eq!(texts(cx, "endpoint-found-1"), "ollama \u{b7} devbox Ollama \u{b7} 3 models Add");
        assert_eq!(texts(cx, "endpoint-found-2"), "coder \u{b7} studio Added");
        assert!(!shows(cx, "endpoint-found-add-2"), "held already: no press");

        click(cx, "endpoint-found-add-0");
        let expected = Connection {
            name: "qwen4".into(),
            address: "http://127.0.0.1:8080".into(),
            key: None,
            context: None,
            hosting: Hosting::unloading(None, Some(10)).unwrap(),
            on: Some(here),
        };
        assert_eq!(server.borrow().asked, [expected]);
        assert_eq!(texts(cx, "endpoint-found-add-0"), "Adding\u{2026}");
        click(cx, "endpoint-found-add-1");
        assert_eq!(server.borrow().asked.len(), 1, "one add at a time");

        server.borrow_mut().waiting.remove(0).send(Err(io::Error::other("qwen4 did not answer"))).unwrap();
        pump(&view, cx);
        assert_eq!(texts(cx, "endpoint-refused"), "qwen4 did not answer");
        click(cx, "endpoint-found-add-1");
        assert_eq!(server.borrow().asked[1].hosting, Hosting::default(), "its home cannot unload it");
        server.borrow_mut().waiting.remove(0).send(Ok(kept("ollama"))).unwrap();
        pump(&view, cx);
        assert_eq!(heard.take(), [EndpointEvent::Kept(AccountId::new("ollama"))]);
    }

    /// A server that answers only with a key opens the typed form filled
    /// in, bound to the computer it was found on, the keyboard on the key;
    /// the press under the list opens it bound to none.
    #[gpui::test]
    fn a_server_that_needs_a_key_opens_the_typed_form_bound_to_its_computer(cx: &mut TestAppContext) {
        let (here, there) = (MachineId::mint(), MachineId::mint());
        let (tell, found) = channel();
        let (view, server, _, cx) = open_as(cx, move |connect, cx| {
            EndpointView::finding(finder(found, here, there), connect, cx)
        });
        let keyed = Found {
            keyed: true,
            ..served(8095, Some(Kind::LlamaCpp), &["gemma5-it"])
        };
        tell.send(vec![(there, keyed)]).unwrap();
        pump(&view, cx);
        assert_eq!(texts(cx, "endpoint-found-add-0"), "Needs a key");
        click(cx, "endpoint-found-add-0");
        assert!(shows(cx, "endpoint-key-focused"), "{}", says(cx));
        assert_eq!(text_of(&view, cx, |lines| &lines.name), "gemma5");
        assert_eq!(text_of(&view, cx, |lines| &lines.address), "http://127.0.0.1:8095");
        type_in(&view, cx, |lines| &lines.key, "sk-local");
        click(cx, "endpoint-add");
        let asked = server.borrow().asked[0].clone();
        assert_eq!((asked.on, asked.key), (Some(there), Some(Withheld::new("sk-local"))));
        server.borrow_mut().waiting.remove(0).send(Err(io::Error::other("no"))).unwrap();
        pump(&view, cx);

        click(cx, "endpoint-manual");
        assert!(!shows(cx, "endpoint-name-focused"), "folded away");
        click(cx, "endpoint-manual");
        assert!(shows(cx, "endpoint-name-focused"), "the keyboard on its first line");
        click(cx, "endpoint-add");
        assert_eq!(server.borrow().asked[1].on, None, "typed, it is kept where it is reached first");
    }

    /// When none is found, it says so and the typed form is open.
    #[gpui::test]
    fn when_none_is_found_the_typed_form_opens(cx: &mut TestAppContext) {
        let (here, there) = (MachineId::mint(), MachineId::mint());
        let (tell, found) = channel();
        let (view, _, _, cx) = open_as(cx, move |connect, cx| {
            EndpointView::finding(finder(found, here, there), connect, cx)
        });
        tell.send(Vec::new()).unwrap();
        pump(&view, cx);
        assert_eq!(texts(cx, "endpoint-none-found"), "No model servers found on your computers.");
        assert!(!says(cx).contains("Found on your computers"), "{}", says(cx));
        assert_eq!(primary(cx, "endpoint-add"), ["Add"]);
        assert!(says(cx).contains("Name"), "{}", says(cx));
    }
}

//! The sheet that adds a self-hosted model server (ADR 0056), or changes
//! one (ADR 0057). Adding, it takes the server's name, its address and its
//! key; one press unfolds the rest: its context window and how its home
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
use ferrite_core::endpoint::Hosting;
use ferrite_core::protocol::{Done, Withheld};
use ferrite_pane::composer::Composer;
use gpui::prelude::*;
use gpui::{App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window};

use crate::form_sheet::{self, field, Next, Previous, Submit};

/// What the sheet asks the server's home to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub name: String,
    pub address: String,
    /// `None`: adding, the server takes no key; changing, it keeps its key.
    pub key: Option<Withheld>,
    pub context: Option<u32>,
    pub hosting: Hosting,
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
}

impl Lines {
    fn all(&self) -> [&Entity<Composer>; 8] {
        [
            &self.name,
            &self.address,
            &self.key,
            &self.context,
            &self.slots,
            &self.start,
            &self.stop,
            &self.idle,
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
    /// The connect out, while the home asks the server.
    asking: Option<Receiver<io::Result<Done>>>,
    /// Why the last Add or Save did not take, as it was said.
    refused: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<EndpointEvent> for EndpointView {}

/// The words a context window that is no number of tokens is refused in.
const NO_CONTEXT: &str = "The context window is a number of tokens, like 131072";
const NO_SLOTS: &str = "Slots is a whole number, 1 or more";
const NO_IDLE: &str = "Stop after idle minutes is a whole number, 1 or more";
const NO_FREE_IDLE: &str = "Idle minutes is a whole number, 1 or more";
/// The switch that has the home free the server's GPU once it idles.
const FREES: &str = "Free the GPU when idle";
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
        };
        for line in lines.all() {
            cx.observe(line, |_, _, cx| cx.notify()).detach();
        }
        let (mut unfolded, mut frees) = (false, None);
        if let Purpose::Edit(kept) = &purpose {
            let hosting = &kept.hosting;
            let (start, stop) = (hosting.start(), hosting.stop());
            let idle = stop.map(|stop| stop.idle_minutes).or(hosting.unloads_after());
            let number = |count: Option<u32>| count.map(|count| count.to_string()).unwrap_or_default();
            let line = |command: Option<&ferrite_core::endpoint::Command>| command.map(ToString::to_string).unwrap_or_default();
            let filled = [
                (&lines.name, kept.name.clone()),
                (&lines.address, kept.address.clone()),
                (&lines.context, number(kept.context)),
                (&lines.slots, number(hosting.slots.map(|slots| slots.get()))),
                (&lines.start, line(start)),
                (&lines.stop, line(stop.map(|stop| &stop.command))),
                (&lines.idle, number(idle.map(std::num::NonZeroU32::get))),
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
            asking: None,
            refused: None,
            focus: cx.focus_handle(),
        }
    }

    /// What takes the keyboard as the sheet comes up: its first line.
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.shown()[0].read(cx).focus_handle(cx)
    }

    /// Whether the keyboard is in the sheet, in any of its lines.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// The lines drawn now, in order: a change's name is fixed, the idle
    /// minutes follow "Free the GPU when idle" while it is on, and the
    /// folded lines are drawn while unfolded.
    fn shown(&self) -> Vec<&Entity<Composer>> {
        let editing = matches!(self.purpose, Purpose::Edit(_));
        let frees = self.frees == Some(true);
        let lines = &self.lines;
        [&lines.name, &lines.address, &lines.key]
            .into_iter()
            .skip(usize::from(editing))
            .chain(frees.then_some(&lines.idle))
            .chain(self.unfolded.then(|| lines.folded(frees)).into_iter().flatten())
            .collect()
    }

    /// Flip "Free the GPU when idle"; what each line holds stays.
    fn flip(&mut self, cx: &mut Context<Self>) {
        self.frees = self.frees.map(|on| !on);
        cx.notify();
    }

    /// Unfold the folded lines, or fold them away; what they hold stays.
    fn fold(&mut self, cx: &mut Context<Self>) {
        self.unfolded = !self.unfolded;
        cx.notify();
    }

    /// Add or Save takes no press while the name or the address is blank,
    /// or while the home is asked.
    fn ready(&self, cx: &App) -> bool {
        self.asking.is_none()
            && form_sheet::typed(&self.lines.name, cx).is_some()
            && form_sheet::typed(&self.lines.address, cx).is_some()
    }

    /// What is typed, as the home is asked it, or why it cannot be.
    fn connection(&self, cx: &App) -> Result<Connection, SharedString> {
        let typed = |line: &Entity<Composer>| form_sheet::typed(line, cx);
        let context = whole(typed(&self.lines.context), NO_CONTEXT)?;
        let slots = whole(typed(&self.lines.slots), NO_SLOTS)?;
        let frees = self.frees == Some(true);
        let idle = whole(typed(&self.lines.idle), if frees { NO_FREE_IDLE } else { NO_IDLE })?;
        let connection = |hosting| Connection {
            name: typed(&self.lines.name).unwrap_or_default(),
            address: typed(&self.lines.address).unwrap_or_default(),
            key: typed(&self.lines.key).map(Withheld::new),
            context,
            hosting,
        };
        if frees {
            return Ok(connection(Hosting::unloading(slots, Some(idle.unwrap_or(IDLE_MINUTES.get())))?));
        }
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

    /// Take the home's answer, once it lands.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(asking) = &self.asking else {
            return;
        };
        let answer = match asking.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("Lost the connection to the server's home")),
        };
        self.asking = None;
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
        let idle = frees.then(|| self.line("Idle minutes", "10", &lines.idle, "endpoint-idle-focused", window, cx));
        let body = gpui::div()
            .flex()
            .flex_col()
            .gap(gpui::px(ferrite_ui::theme::S5))
            .debug_selector(|| "endpoint-fields".into())
            .when(matches!(self.purpose, Purpose::Add), |body| {
                body.child(self.line("Name", "gpu", &lines.name, "endpoint-name-focused", window, cx))
            })
            .child(self.line("Address", "http://127.0.0.1:8080", &lines.address, "endpoint-address-focused", window, cx))
            .child(self.line("Key", key_hint, &lines.key, "endpoint-key-focused", window, cx))
            .children(switch)
            .children(idle)
            .children(folded)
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
            .child(
                ferrite_ui::form::primary_button(primary_id, label, !self.ready(cx), cx)
                    .debug_selector(move || primary_id.into())
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.submit(cx);
                    })),
            );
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
            view: cx.new(|cx| EndpointView::new(purpose, connect, cx)),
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
    /// Options, the minutes a stop command's; on again, what they hold is
    /// not sent.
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
        assert_eq!(text_of(&view, cx, |lines| &lines.idle), "15");
        let said = says(cx);
        assert!(said.contains("Idle minutes") && !said.contains("Start command"), "{said}");
        assert_eq!(saved(cx), Hosting::unloading(Some(2), Some(15)).ok());
        type_in(&view, cx, |lines| &lines.idle, "0");
        click(cx, "endpoint-save");
        assert_eq!(cx.update(|window, _| window.debug_text("endpoint-refused")).unwrap_or_default(), [NO_FREE_IDLE]);
        type_in(&view, cx, |lines| &lines.idle, "15");

        click(cx, "endpoint-frees");
        let said = says(cx);
        assert!(said.contains("Start command") && said.contains("Stop after idle minutes"), "{said}");
        type_in(&view, cx, |lines| &lines.start, "qwen4 start");
        type_in(&view, cx, |lines| &lines.stop, "qwen4 stop");
        assert_eq!(saved(cx), Hosting::parse(Some(2), Some("qwen4 start"), Some("qwen4 stop"), Some(15)).ok());
        click(cx, "endpoint-frees");
        assert_eq!(saved(cx), Hosting::unloading(Some(2), Some(15)).ok(), "the commands are not sent");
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
}

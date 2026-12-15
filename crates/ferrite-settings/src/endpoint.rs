//! Adding a self-hosted model server (ADR 0056): the sheet the Self-hosted
//! group's `+` puts up. It takes the server's name, its address, its key
//! and its context window, and asks this computer's Server to connect it,
//! which first asks the server what it serves. A refusal is said under the
//! fields as the Server words it, every field left as typed. The key goes
//! out `Withheld` and is cleared as the sheet goes. What it asks goes
//! through its `Connect`, which the Cockpit makes over this computer's
//! Server and a test over answers of its own.

use std::io;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError};

use ferrite_core::account::AccountId;
use ferrite_core::protocol::{Done, Withheld};
use ferrite_pane::composer::Composer;
use gpui::prelude::*;
use gpui::{App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, SharedString, Window};

use crate::form_sheet::{self, field, Next, Previous, Submit};

/// What the sheet asks this computer's Server to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub name: String,
    pub address: String,
    /// `None`: the server takes no key.
    pub key: Option<Withheld>,
    pub context: Option<u32>,
}

/// Ask this computer's Server to connect a server, answered later.
pub type Connect = Rc<dyn Fn(Connection, &mut App) -> io::Result<Receiver<io::Result<Done>>>>;

/// What the sheet asks of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndpointEvent {
    /// The server is connected, as the account `AccountId`.
    Added(AccountId),
    /// Its Cancel or its close: the sheet goes.
    Close,
}

/// Its lines, top to bottom: ⇥ walks them in this order.
struct Lines {
    name: Entity<Composer>,
    address: Entity<Composer>,
    key: Entity<Composer>,
    context: Entity<Composer>,
}

impl Lines {
    fn all(&self) -> [&Entity<Composer>; 4] {
        [&self.name, &self.address, &self.key, &self.context]
    }
}

pub struct EndpointView {
    connect: Connect,
    lines: Lines,
    /// The connect out, while the Server asks the server.
    asking: Option<Receiver<io::Result<Done>>>,
    /// Why the last Add did not take, as it was said.
    refused: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<EndpointEvent> for EndpointView {}

/// The words a context window that is no number of tokens is refused in.
const NO_CONTEXT: &str = "The context window is a number of tokens, like 131072";

impl EndpointView {
    pub fn new(connect: Connect, cx: &mut Context<Self>) -> Self {
        let lines = Lines {
            name: field(cx),
            address: field(cx),
            key: field(cx),
            context: field(cx),
        };
        for line in lines.all() {
            cx.observe(line, |_, _, cx| cx.notify()).detach();
        }
        Self {
            connect,
            lines,
            asking: None,
            refused: None,
            focus: cx.focus_handle(),
        }
    }

    /// What takes the keyboard as the sheet comes up: its name.
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.lines.name.read(cx).focus_handle(cx)
    }

    /// Whether the keyboard is in the sheet, in any of its lines.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Add takes no press while the name or the address is blank, or while
    /// the Server is asked.
    fn ready(&self, cx: &App) -> bool {
        self.asking.is_none()
            && form_sheet::typed(&self.lines.name, cx).is_some()
            && form_sheet::typed(&self.lines.address, cx).is_some()
    }

    /// Add: a context window that is no number is refused here; the rest
    /// goes to the Server, the key withheld.
    fn add(&mut self, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let typed = |line: &Entity<Composer>| form_sheet::typed(line, cx);
        let context = match typed(&self.lines.context) {
            None => None,
            Some(context) => match context.parse::<u32>() {
                Ok(tokens) if tokens > 0 && context.bytes().all(|byte| byte.is_ascii_digit()) => Some(tokens),
                _ => {
                    self.refused = Some(NO_CONTEXT.into());
                    cx.notify();
                    return;
                }
            },
        };
        let connection = Connection {
            name: typed(&self.lines.name).unwrap_or_default(),
            address: typed(&self.lines.address).unwrap_or_default(),
            key: typed(&self.lines.key).map(Withheld::new),
            context,
        };
        match (self.connect)(connection, cx) {
            Ok(answer) => {
                self.asking = Some(answer);
                self.refused = None;
            }
            Err(error) => self.refused = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// The lines as a person would have typed them, in order (name,
    /// address, key, context window), then Add pressed.
    #[cfg(feature = "visual-reference")]
    pub fn type_and_add(&mut self, typed: [&str; 4], cx: &mut Context<Self>) {
        for (line, text) in self.lines.all().into_iter().zip(typed) {
            line.update(cx, |line, cx| line.set(text.to_string(), cx));
        }
        self.add(cx);
    }

    /// Take the Server's answer, once it lands.
    pub fn poll(&mut self, cx: &mut Context<Self>) {
        let Some(asking) = &self.asking else {
            return;
        };
        let answer = match asking.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("Lost the connection to this computer's Server")),
        };
        self.asking = None;
        match answer {
            Ok(Done::Endpoint { endpoint }) => cx.emit(EndpointEvent::Added(endpoint.id)),
            Ok(other) => self.refused = Some(format!("An answer this sheet does not expect: {other:?}").into()),
            Err(error) => self.refused = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// The sheet went: the key it took goes with it.
    pub fn gone(&mut self, cx: &mut App) {
        self.lines.key.update(cx, |key, cx| key.set(String::new(), cx));
    }

    /// ⇥ / ⇧⇥: the next or the previous line, round.
    fn walk(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let lines: Vec<FocusHandle> = self.lines.all().map(|line| line.read(cx).focus_handle(cx)).to_vec();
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
        let body = gpui::div()
            .flex()
            .flex_col()
            .gap(gpui::px(ferrite_ui::theme::S5))
            .debug_selector(|| "endpoint-fields".into())
            .child(self.line("Name", "gpu", &lines.name, "endpoint-name-focused", window, cx))
            .child(self.line("Address", "http://127.0.0.1:8080", &lines.address, "endpoint-address-focused", window, cx))
            .child(self.line("Key", "Optional", &lines.key, "endpoint-key-focused", window, cx))
            .child(self.line(
                "Context window",
                "Optional, in tokens",
                &lines.context,
                "endpoint-context-focused",
                window,
                cx,
            ))
            .children(
                self.refused
                    .clone()
                    .map(|said| ferrite_ui::form::error_line(said).debug_selector(|| "endpoint-refused".into())),
            );
        let label = if self.asking.is_some() { "Checking\u{2026}" } else { "Add" };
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
                ferrite_ui::form::primary_button("endpoint-add", label, !self.ready(cx), cx)
                    .debug_selector(|| "endpoint-add".into())
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.add(cx);
                    })),
            );
        let card = form_sheet::card("endpoint-card", "Self-hosted server".into(), x, body, gpui::div(), right)
            .on_action(cx.listener(|view, _: &Submit, _, cx| view.add(cx)))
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

    /// This computer's Server, as a test keeps it: each connection asked,
    /// and the answers not given yet.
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

    fn open(cx: &mut TestAppContext) -> (Entity<EndpointView>, Rc<RefCell<Server>>, Heard<EndpointEvent>, &mut VisualTestContext) {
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
            view: cx.new(|cx| EndpointView::new(connect, cx)),
        });
        let view = owner.read_with(cx, |owner, _| owner.view.clone());
        let heard = record(cx, &view, |event: &EndpointEvent| event.clone());
        let name = view.read_with(cx, |view, cx| view.focus(cx));
        cx.update(|window, cx| window.focus(&name, cx));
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

    fn added(id: &str) -> Done {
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
            },
        }
    }

    /// Add takes no press until a name and an address are typed, and none
    /// while it asks, when it says it is checking; then the server is
    /// added and the window told which.
    #[gpui::test]
    fn add_waits_for_a_name_and_an_address_then_checks(cx: &mut TestAppContext) {
        let (view, server, heard, cx) = open(cx);
        assert!(says(cx).contains("Self-hosted server"), "{}", says(cx));
        for hint in ["gpu", "http://127.0.0.1:8080", "Optional", "Optional, in tokens"] {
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
        type_in(&view, cx, |lines| &lines.context, "131072");
        cx.simulate_keystrokes("enter");
        assert_eq!(
            server.borrow().asked,
            [Connection {
                name: "GPU box".into(),
                address: "http://127.0.0.1:8080".into(),
                key: Some(Withheld::new("sk-local")),
                context: Some(131_072),
            }]
        );
        assert_eq!(cx.update(|window, _| window.debug_text("endpoint-add")).unwrap_or_default(), ["Checking\u{2026}"]);
        click(cx, "endpoint-add");
        assert_eq!(server.borrow().asked.len(), 1, "one ask at a time");

        server.borrow_mut().waiting.remove(0).send(Ok(added("gpu-box"))).unwrap();
        pump(&view, cx);
        assert_eq!(heard.take(), [EndpointEvent::Added(AccountId::new("gpu-box"))]);
        view.update(cx, |view, cx| view.gone(cx));
        assert_eq!(text_of(&view, cx, |lines| &lines.key), "", "the key goes with the sheet");
    }

    /// A refusal is said as the Server words it, under the fields, which
    /// keep what was typed; the keyboard stays where it was.
    #[gpui::test]
    fn a_refusal_keeps_every_field(cx: &mut TestAppContext) {
        let (view, server, heard, cx) = open(cx);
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
        assert_eq!(cx.update(|window, _| window.debug_text("endpoint-add")).unwrap_or_default(), ["Add"]);
    }

    /// A context window that is no number of tokens is refused in words
    /// before the Server is asked.
    #[gpui::test]
    fn a_context_window_is_digits(cx: &mut TestAppContext) {
        let (view, server, _, cx) = open(cx);
        type_in(&view, cx, |lines| &lines.name, "gpu");
        type_in(&view, cx, |lines| &lines.address, "http://127.0.0.1:8080");
        for wrong in ["128k", "-1", "0", "99999999999"] {
            type_in(&view, cx, |lines| &lines.context, wrong);
            cx.simulate_keystrokes("enter");
            assert!(says(cx).contains(NO_CONTEXT), "{wrong}: {}", says(cx));
        }
        assert!(server.borrow().asked.is_empty());
        type_in(&view, cx, |lines| &lines.context, "");
        cx.simulate_keystrokes("enter");
        assert_eq!(server.borrow().asked[0].context, None, "none given, none asked");
        assert_eq!(server.borrow().asked[0].key, None, "no key, none sent");
    }

    /// ⇥ walks the lines in order and round, never off the sheet; ⇧⇥ back.
    #[gpui::test]
    fn tab_walks_the_lines_and_stays(cx: &mut TestAppContext) {
        let (_, _, heard, cx) = open(cx);
        for focused in ["endpoint-address-focused", "endpoint-key-focused", "endpoint-context-focused", "endpoint-name-focused"] {
            cx.simulate_keystrokes("tab");
            assert!(shows(cx, focused), "{focused}");
        }
        cx.simulate_keystrokes("shift-tab");
        assert!(shows(cx, "endpoint-context-focused"));
        click(cx, "endpoint-cancel");
        assert_eq!(heard.take(), [EndpointEvent::Close]);
    }
}

//! `SideChatView` in a window of its own: its tabs, what each says before
//! its fork has a Pane, and what it asks of the window. The host is the
//! window's side: the tab the Panel shows, why Bring back cannot run,
//! whether deletes are confirmed. A fork's Pane, and making, binding and
//! retiring a fork, are the Cockpit's to test.

use ferrite_ui::testing::{click, mount, record, shows};
use gpui::{TestAppContext, VisualTestContext};

use super::*;

fn owner() -> ThreadKey {
    ThreadKey::fixture(1, 1)
}

fn fork_thread() -> ThreadKey {
    ThreadKey::fixture(1, 2)
}

/// A second tab's fork, of the same Thread.
fn other_fork() -> ThreadKey {
    ThreadKey::fixture(1, 4)
}

/// The window's side of the side chat.
struct Host {
    chat: Entity<SideChatView>,
    /// The tab the Panel shows.
    tab: Option<u64>,
    blocked: Option<&'static str>,
    confirm_delete: bool,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().child(self.chat.clone())
    }
}

/// What the side chat asked, as the tests compare it.
#[derive(Debug, PartialEq)]
enum Asked {
    BringBack { owner: ThreadKey, fork: Fork },
    Trash { owner: ThreadKey, tab: u64 },
}

fn asked(event: &SideChatEvent) -> Asked {
    match event {
        SideChatEvent::BringBack { owner, fork } => Asked::BringBack {
            owner: *owner,
            fork: fork.clone(),
        },
        SideChatEvent::Trash { owner, tab } => Asked::Trash {
            owner: *owner,
            tab: *tab,
        },
    }
}

/// The side chat with no tab yet.
fn window(cx: &mut TestAppContext) -> (Entity<Host>, Entity<SideChatView>, &mut VisualTestContext) {
    cx.update(ferrite_pane::pane::init_components);
    let (host, cx) = mount(cx, |_, cx| {
        let inputs = Source::of(&cx.entity(), |host: &Host, _: &Forks, _| {
            Some(SideChatInputs {
                owner: owner(),
                tab: host.tab?,
                cell: None,
                blocked: host.blocked,
                confirm_delete: host.confirm_delete,
            })
        });
        Host {
            chat: cx.new(|_| SideChatView::new(inputs)),
            tab: None,
            blocked: None,
            confirm_delete: false,
        }
    });
    cx.simulate_resize(gpui::size(px(480.), px(700.)));
    let chat = host.read_with(cx, |host, _| host.chat.clone());
    (host, chat, cx)
}

/// One more tab, its fork asked for (or refused with `why`), shown.
fn open(host: &Entity<Host>, chat: &Entity<SideChatView>, why: Option<&str>, cx: &mut VisualTestContext) -> u64 {
    let asked = why.map_or(Ok(()), |why| Err(SharedString::from(why.to_string())));
    let id = chat.update(cx, |chat, cx| chat.open(owner(), asked, cx));
    host.update(cx, |host, cx| {
        host.tab = Some(id);
        cx.notify();
    });
    cx.run_until_parked();
    id
}

/// Until its fork has a Pane a tab has its Composer to type in, and a press
/// anywhere on it goes to that.
#[gpui::test]
fn a_starting_tab_has_its_composer(cx: &mut TestAppContext) {
    let (host, chat, cx) = window(cx);
    let id = open(&host, &chat, None, cx);
    assert!(shows(cx, "side-chat-empty"));
    click(cx, "side-chat-empty");
    cx.simulate_input("what is");
    let line = chat.read_with(cx, |chat, _| chat.composer(owner(), id)).unwrap();
    assert!(!line.read_with(cx, |line, _| line.is_empty()), "typed on its line");
    assert_eq!(chat.read_with(cx, |chat, _| chat.only_waiting()), Some(owner()), "its fork is awaited");
}

/// A tab whose fork the agent refused waits for no fork and has no line to
/// type a question no one would read.
#[gpui::test]
fn a_refused_tab_has_no_composer_and_waits_for_no_fork(cx: &mut TestAppContext) {
    let (host, chat, cx) = window(cx);
    let id = open(&host, &chat, Some("Its agent cannot start a side chat"), cx);
    assert!(shows(cx, "side-chat-empty") && !shows(cx, "side-chat-composer"));
    chat.read_with(cx, |chat, _| {
        assert!(chat.composer(owner(), id).is_none());
        assert_eq!(chat.only_waiting(), None);
    });
}

/// A second chat is `Side chat 2` with a Composer of its own; one deleted
/// leaves the other, and the names go on from there.
#[gpui::test]
fn each_tab_is_its_own_conversation(cx: &mut TestAppContext) {
    let (host, chat, cx) = window(cx);
    let first = open(&host, &chat, None, cx);
    let second = open(&host, &chat, None, cx);
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.titles(owner()), ["Side chat", "Side chat 2"]);
        assert_ne!(chat.composer(owner(), first), chat.composer(owner(), second));
    });
    let gone = chat.update(cx, |chat, cx| chat.delete(owner(), first, cx));
    assert_eq!(gone, None, "no fork of its own to retire yet");
    open(&host, &chat, None, cx);
    assert_eq!(chat.read_with(cx, |chat, _| chat.titles(owner())), ["Side chat 2", "Side chat 3"]);
}

/// A fork is to have a Pane once the window holds its history, on the
/// Composer its tab has had from the start.
#[gpui::test]
fn a_fork_settles_once_its_history_is_held(cx: &mut TestAppContext) {
    let (host, chat, cx) = window(cx);
    let id = open(&host, &chat, None, cx);
    let fork = Fork {
        thread: fork_thread(),
        began: None,
    };
    assert_eq!(chat.update(cx, |chat, cx| chat.bind(owner(), fork, cx)), Some(true), "the tab took it");
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.unsettled(), [fork_thread()]);
        assert!(chat.settled().is_empty());
        assert_eq!(chat.composer_of(fork_thread()), chat.composer(owner(), id));
    });
    chat.update(cx, |chat, cx| chat.settle(fork_thread(), Began::after(&[]), cx));
    chat.read_with(cx, |chat, _| {
        assert_eq!(chat.settled(), [fork_thread()]);
        assert!(chat.began(fork_thread()).is_some());
    });
}

/// Where a side chat begins holds with prompts sent in one second.
#[test]
fn a_side_chat_begins_after_the_threads_last_prompt() {
    use ferrite_core::transcript::{Input, Row, Transcript};
    let mut transcript = Transcript::default();
    let mut prompt = |text: &str| {
        transcript.apply(Input::Prompt(text.into()));
        transcript.apply(Input::PromptObservation {
            sent_at: "2026-12-22T10:00:00+11:00".into(),
            prompt_id: None,
        });
        transcript.blocks().to_vec()
    };
    prompt("one");
    let two = prompt("two");
    let held: Vec<_> = two.iter().map(Row::Here).collect();
    let began = Began::after(&held);
    assert_eq!(began.first(&held), None, "nothing of its own yet");
    let aside = prompt("aside").last().map(|row| row.id);
    let three = prompt("aside again");
    let rows: Vec<_> = three.iter().map(Row::Here).collect();
    assert_eq!(began.first(&rows), aside);
    assert_eq!(Began::after(&rows).first(&rows), None);
    let first = rows.first().map(Row::id);
    assert_eq!(Began::after(&[]).first(&rows), first, "a Thread with no prompt");

    let read = |saved: &str| serde_json::from_str::<Began>(saved).unwrap();
    for began in [&began, &Began::after(&[])] {
        assert_eq!(read(&serde_json::to_string(began).unwrap()), *began);
    }
    let stamped = read(r#"{"sent_at":"2026-12-22T10:00:00+11:00","same":2}"#);
    assert_eq!((stamped.first(&held), stamped.first(&rows)), (None, aside), "one saved by its stamp");
}

/// Bring back asks the window for the shown tab's fork, with where its
/// own run starts; a tab with no fork yet asks nothing.
#[gpui::test]
fn bring_back_asks_for_the_tabs_fork(cx: &mut TestAppContext) {
    let (host, chat, cx) = window(cx);
    open(&host, &chat, None, cx);
    let first = Fork {
        thread: fork_thread(),
        began: None,
    };
    chat.update(cx, |chat, cx| chat.bind(owner(), first, cx));
    open(&host, &chat, None, cx);
    let heard = record(cx, &chat, asked);
    click(cx, "side-chat-bring-back");
    assert_eq!(heard.take(), [], "no fork yet");
    let second = Fork {
        thread: other_fork(),
        began: Some(Began::after(&[])),
    };
    chat.update(cx, |chat, cx| chat.bind(owner(), second.clone(), cx));
    click(cx, "side-chat-bring-back");
    assert_eq!(
        heard.take(),
        [Asked::BringBack {
            owner: owner(),
            fork: second
        }],
        "the second tab's fork, from its own boundary"
    );
}

/// Trash asks the window to end the tab: at once, or on a second press
/// when deletes are confirmed.
#[gpui::test]
fn trash_asks_on_the_second_press_when_deletes_are_confirmed(cx: &mut TestAppContext) {
    let (host, chat, cx) = window(cx);
    let id = open(&host, &chat, None, cx);
    let heard = record(cx, &chat, asked);
    host.update(cx, |host, cx| {
        host.confirm_delete = true;
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "side-chat-trash");
    assert_eq!(heard.take(), [], "armed");
    click(cx, "side-chat-trash");
    assert_eq!(heard.take(), [Asked::Trash { owner: owner(), tab: id }]);
    host.update(cx, |host, cx| {
        host.confirm_delete = false;
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "side-chat-trash");
    assert_eq!(heard.take(), [Asked::Trash { owner: owner(), tab: id }], "unconfirmed: at once");
}

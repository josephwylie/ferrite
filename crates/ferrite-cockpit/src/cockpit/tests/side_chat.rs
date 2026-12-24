//! The side chat (Claude's): quick questions about a Thread, each a Panel
//! tab (ADR 0039) with its own fork, the transcript reflowing narrower
//! beside it — and nothing in the nav, the board or the palette.
#[allow(unused_imports)]
use super::*;
use crate::cockpit::surfaces::SurfaceId;
use ferrite_core::ThreadKey;

/// A window on `core`, its settings and Panels in `dir`.
fn window<'a>(
    core: Cockpit,
    dir: std::path::PathBuf,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
    let prefs = Preferences {
        dir,
        ..Preferences::ephemeral()
    };
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new_with_settings(core, Provider::Claude, prefs, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(700.)));
    (view, cx)
}

/// One Thread whose agent can fork, holding a finished answer.
pub(super) fn answered<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, &'a mut gpui::VisualTestContext) {
    answered_among(name, 1, cx)
}

/// `answered`, the first of `threads` Threads, shown.
fn answered_among<'a>(
    name: &str,
    threads: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, &'a mut gpui::VisualTestContext) {
    let (core, fake) = cockpit(name, threads);
    let (view, cx) = answered_in(core, &fake, cx);
    (view, fake, cx)
}

/// `core`'s first Thread, its agent one that can fork, holding a finished
/// answer, shown.
fn answered_in<'a>(
    core: Cockpit,
    fake: &Fake,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, &'a mut gpui::VisualTestContext) {
    *fake.native_controls.borrow_mut() = true;
    bind_production_keys(cx);
    let (view, cx) = window(core, Preferences::ephemeral().dir, cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::TextDelta {
            text: "alpha\n\n".into(),
        })
        .unwrap();
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    view.update(cx, |view, cx| view.focus_thread(view.panes[0].thread().unwrap(), cx));
    tick(cx);
    (view, cx)
}

pub(super) fn open_chat(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let owner = view.board_thread(cx).unwrap();
        view.open_side_chat(owner, cx);
    });
    tick(cx);
    tick(cx);
}

pub(super) fn owner(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> ferrite_core::ThreadKey {
    view.read_with(cx, |view, cx| view.board_thread(cx).unwrap())
}

/// `owner`'s side chat Surfaces, in tab order.
pub(super) fn side_tabs(
    view: &Entity<CockpitView>,
    owner: ThreadKey,
    cx: &mut gpui::VisualTestContext,
) -> Vec<u64> {
    panel_tabs(view, owner, cx)
        .0
        .into_iter()
        .filter_map(|id| match id {
            SurfaceId::SideChat(id) => Some(id),
            _ => None,
        })
        .collect()
}

/// What the cases read of the side chat, held here so a move of its
/// state changes these and not the cases.
fn shown_tab(view: &CockpitView, owner: ThreadKey) -> Option<u64> {
    match view.active_surface(owner)? {
        SurfaceId::SideChat(id) => Some(id),
        _ => None,
    }
}

/// What the shown chat's Composer holds.
pub(super) fn draft(view: &CockpitView, owner: ThreadKey, cx: &gpui::App) -> Option<String> {
    let composer = view.panel.side_chat.read(cx).composer(owner, shown_tab(view, owner)?)?;
    Some(composer.read(cx).text().to_string())
}

/// Every chat's title, its tab shown or closed, and which one shows.
fn titles(view: &CockpitView, owner: ThreadKey, cx: &gpui::App) -> (Vec<SharedString>, Option<usize>) {
    let chat = view.panel.side_chat.read(cx);
    let shown = shown_tab(view, owner).and_then(|tab| chat.tabs(owner).iter().position(|id| *id == tab));
    (chat.titles(owner), shown)
}

fn forks(view: &CockpitView, owner: ThreadKey, cx: &gpui::App) -> Vec<ThreadKey> {
    let chat = view.panel.side_chat.read(cx);
    let forks = chat.tabs(owner).into_iter().filter_map(|tab| chat.fork(owner, tab));
    forks.map(|fork| fork.thread).collect()
}

fn owns(view: &CockpitView, thread: ThreadKey, cx: &gpui::App) -> bool {
    view.panel.side_chat.read(cx).owns(thread)
}

/// The shown tab's fork, once it has one.
pub(super) fn shown_fork(view: &CockpitView, owner: ThreadKey, cx: &gpui::App) -> Option<ThreadKey> {
    Some(view.panel.side_chat.read(cx).fork(owner, shown_tab(view, owner)?)?.thread)
}

pub(super) fn composer_at(
    view: &CockpitView,
    owner: ThreadKey,
    index: usize,
    cx: &gpui::App,
) -> Option<Entity<ferrite_pane::composer::Composer>> {
    let chat = view.panel.side_chat.read(cx);
    chat.composer(owner, *chat.tabs(owner).get(index)?)
}

/// Presses Pane `index`'s Composer.
fn press_composer(view: &Entity<CockpitView>, index: usize, cx: &mut gpui::VisualTestContext) {
    let at = view
        .read_with(cx, |view, cx| view.panes[index].read(cx).geometry.get().composer)
        .expect("its Composer is drawn");
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    tick(cx);
}

/// The side chat shown, its Pane's index.
pub(super) fn side_pane(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> usize {
    view.read_with(cx, |view, cx| view.side_chat_pane(cx)).expect("the side chat has its Pane")
}

fn bring_back_blocked(view: &CockpitView, owner: ThreadKey, id: u64, cx: &gpui::App) -> Option<&'static str> {
    let owner = owner;
    view.bring_back_blocked(owner, view.panel.side_chat.read(cx).fork(owner, id).as_ref(), cx)
}

/// Presses side chat `id`'s tab, the strip's chevrons first bringing it
/// in: two side chats and Overview overflow the Panel's width.
pub(super) fn press_tab(cx: &mut gpui::VisualTestContext, id: u64) {
    let selector = format!("panel-tab-SideChat-{id}");
    for _ in 0..8 {
        let tab = debug_bounds(cx, selector.clone()).expect("its tab");
        let strip = cx.debug_bounds("panel-tabs").expect("the strip");
        if strip.contains(&tab.center()) {
            cx.simulate_click(tab.center(), gpui::Modifiers::none());
            return;
        }
        let side = if tab.center().x < strip.left() { "left" } else { "right" };
        let chevron = debug_bounds(cx, format!("panel-tabs-{side}"))
            .unwrap_or_else(|| panic!("{selector} {tab:?} past the strip {strip:?}, no chevron"));
        cx.simulate_click(chevron.center(), gpui::Modifiers::none());
        settles(cx);
    }
    panic!("{selector} never came into the strip");
}

fn shown_pane<R>(
    view: &CockpitView,
    cx: &gpui::App,
    read: impl FnOnce(&PaneView, &gpui::App) -> R,
) -> Option<R> {
    Some(read(view.panes[view.side_chat_pane(cx)?].read(cx), cx))
}

/// Opened, a side chat is a Panel tab (ADR 0039) at least its token wide,
/// the thread beside it, never wider. An empty one asks for a quick
/// question over a Composer with everything the Thread's has. The fork is
/// nothing of the nav's or the board's.
#[gpui::test]
fn a_side_chat_opens_as_a_panel_tab_with_an_empty_word(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-open", cx);
    let before = cx.debug_bounds("board").expect("the board").size.width;
    open_chat(&view, cx);
    assert_eq!(fake.forks.borrow().len(), 1, "the agent is asked for a fork");

    let panel = cx.debug_bounds("panel").expect("the Panel shows it");
    let pane = cx.debug_bounds("side-chat").expect("the pane draws");
    assert!(panel.contains(&pane.center()));
    assert!(
        panel.size.width >= px(ferrite_ui::theme::SIDE_PANEL_W + ferrite_ui::theme::CAPTION_ALLOWANCE) - px(1.),
        "its floor: {panel:?}"
    );
    let card_right = px(1600. - ferrite_ui::theme::WINDOW_PAD);
    assert!((panel.right() - card_right).abs() < px(1.), "at the card's right: {panel:?}");
    let board = cx.debug_bounds("board").expect("the board");
    assert!(
        board.size.width <= before && board.right() <= panel.left() + px(1.),
        "the thread beside it: {before:?} -> {board:?}"
    );
    let owner = owner(&view, cx);
    let ids = side_tabs(&view, owner, cx);
    assert_eq!(ids.len(), 1);
    let tab = debug_bounds(cx, format!("panel-tab-SideChat-{}", ids[0]))
        .expect("its tab in the head row");
    assert!(panel.contains(&tab.center()));
    assert_eq!(
        panel_tabs(&view, owner, cx).1,
        Some(SurfaceId::SideChat(ids[0]))
    );
    let hero = cx.debug_bounds("start-hero").expect("it says what it is for");
    assert!(panel.contains(&hero.center()));
    let fork = view.read_with(cx, |view, cx| shown_fork(view, owner, cx)).expect("the tab took the fork");
    let model = bounds(cx, format!("model-picker-{}", fork.thread().get()));
    assert!(panel.contains(&model.center()), "the Composer's own controls: {model:?}");

    view.read_with(cx, |view, cx| {
        assert_eq!(view.visible_indices(cx), [0], "the board shows the Thread");
        assert_eq!(view.cockpit.read(cx).threads().len(), 2);
        let fork = shown_fork(view, owner, cx).expect("the tab took the fork");
        assert!(owns(view, fork, cx));
        assert!(view.nav_state(cx).open_rows().all(|row| row.key != fork), "no row");
        assert_eq!(view.board_thread(cx), Some(owner), "the window stays");
        assert_eq!(draft(view, owner, cx).as_deref(), Some(""));
    });
}

/// A second chat is a second tab, `Side chat 2`, its own fork; a tab
/// switches the conversation shown; closing them leaves the Panel to its
/// other Surfaces.
#[gpui::test]
fn side_chat_tabs_are_separate_conversations(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-tabs", cx);
    open_chat(&view, cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    view.read_with(cx, |view, cx| {
        let (titles, active) = titles(view, owner, cx);
        assert_eq!(titles, ["Side chat", "Side chat 2"]);
        assert_eq!(active, Some(1), "the new tab is shown");
        let forks = forks(view, owner, cx);
        assert_eq!(forks.len(), 2, "each tab its own fork");
        assert_ne!(forks[0], forks[1]);
    });
    assert_eq!(fake.forks.borrow().len(), 2);
    let ids = side_tabs(&view, owner, cx);
    assert_eq!(ids.len(), 2, "two tabs in the head row");

    // The first tab is its own conversation: its field is its own.
    view.update(cx, |view, cx| {
        let field = composer_at(view, owner, 1, cx).expect("tab 2's field");
        field.update(cx, |field, cx| field.insert("second", cx));
    });
    press_tab(cx, ids[0]);
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(titles(view, owner, cx).1, Some(0));
        assert_eq!(draft(view, owner, cx).as_deref(), Some(""));
    });

    for id in ids {
        view.update(cx, |view, cx| view.close_surface(owner, &SurfaceId::SideChat(id), cx));
        tick(cx);
    }
    assert!(cx.debug_bounds("side-chat").is_none());
    assert!(side_tabs(&view, owner, cx).is_empty());
}

/// Closing a side chat's tab keeps the chat: the `+` menu's Side chat
/// brings back the last one closed, its words, its line and its fork, and
/// asks the agent for no other.
#[gpui::test]
fn a_closed_side_chat_comes_back_with_its_conversation(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-kept", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let id = side_tabs(&view, owner, cx)[0];
    let fork = view.read_with(cx, |view, cx| shown_fork(view, owner, cx)).unwrap();
    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("enter");
    fake.streams.borrow()[1]
        .send(SessionEvent::TextDelta { text: "Alpha is the first letter.\n\n".into() })
        .unwrap();
    tick(cx);
    cx.simulate_input("and beta");
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    assert!(side_tabs(&view, owner, cx).is_empty(), "the tab is gone");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.board_thread(cx), Some(owner), "the Thread stays");
        assert!(view.cockpit.read(cx).thread(fork).is_some(), "its agent works on");
    });
    cx.simulate_input("for the Thread");
    assert_eq!(composer_text(&view, cx), "for the Thread", "the keys are the Thread's");

    open_chat(&view, cx);
    assert_eq!(side_tabs(&view, owner, cx), [id], "the same chat");
    assert_eq!(fake.forks.borrow().len(), 1);
    view.read_with(cx, |view, cx| {
        assert_eq!(shown_fork(view, owner, cx), Some(fork));
        assert!(holds(view, fork, "the first letter", cx));
        assert_eq!(draft(view, owner, cx).as_deref(), Some("and beta"));
    });
    open_chat(&view, cx);
    assert_eq!(side_tabs(&view, owner, cx).len(), 2, "with none closed, a new one");
}

/// The keys follow the press between the two Composers.
#[gpui::test]
fn a_press_on_either_composer_takes_the_keys(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-pressed", cx);
    open_chat(&view, cx);
    let side = side_pane(&view, cx);
    press_composer(&view, 0, cx);
    cx.simulate_input("main");
    assert_eq!(composer_text(&view, cx), "main");
    press_composer(&view, side, cx);
    cx.simulate_input("what is alpha?");
    assert_eq!(composer_text(&view, cx), "main");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(fake.sent.borrow().last().map(String::as_str), Some("what is alpha?"));
}

/// ⌘⏎ in a side chat at rest sends there, and goes on to no other Thread.
#[gpui::test]
fn command_enter_in_the_side_chat_stays_there(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered_among("side-chat-command-enter", 2, cx);
    let owner = owner(&view, cx);
    open_chat(&view, cx);
    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(fake.sent.borrow().last().map(String::as_str), Some("what is alpha?"));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.board_thread(cx), Some(owner));
        assert!(view.in_side_chat(cx), "the keyboard is still the side chat's");
    });
}

/// A page or a sheet that covers the window gives the keyboard back to the
/// side chat it took it from, however many came one over the other.
#[gpui::test]
fn what_covers_the_window_gives_the_side_chat_its_keyboard_back(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-covered", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let mut typed = String::new();
    for over in ["cmd-shift-u", "cmd-,", "cmd-k", "cmd-shift-u cmd-,"] {
        for keys in over.split(' ') {
            cx.simulate_keystrokes(keys);
            tick(cx);
        }
        assert!(view.read_with(cx, |view, cx| view.thread_covered(cx)), "{over}");
        for _ in over.split(' ') {
            cx.simulate_keystrokes("escape");
            tick(cx);
            tick(cx);
        }
        cx.simulate_input("a");
        tick(cx);
        typed.push('a');
        assert_eq!(view.read_with(cx, |view, cx| draft(view, owner, cx)), Some(typed.clone()), "{over}");
        assert_eq!(view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).text().to_string()), "", "{over}");
    }
}

/// A find bar's buttons act on the chat it is over, whichever chat had the
/// keyboard.
#[gpui::test]
fn the_find_bar_acts_on_its_own_chat(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-find", cx);
    open_chat(&view, cx);
    let side = side_pane(&view, cx);
    for (own, other) in [(0, side), (side, 0)] {
        press_composer(&view, own, cx);
        cx.simulate_keystrokes("cmd-f");
        tick(cx);
        let close = cx.debug_bounds("find-close").expect("the bar is up").center();
        press_composer(&view, other, cx);
        cx.simulate_click(close, gpui::Modifiers::none());
        tick(cx);
        tick(cx);
        assert!(cx.debug_bounds("find-bar").is_none(), "the bar over {own} closed");
    }
}

/// A drag selects in the chat it begins in alone, whichever had the
/// keyboard, from beside its words too.
#[gpui::test]
fn a_drag_selects_in_the_chat_it_begins_in(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-drag", cx);
    open_chat(&view, cx);
    let side = side_pane(&view, cx);
    cx.simulate_input("what is side?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let lines = |word: &str| format!("{word} one\n\n{word} two\n\n{word} three\n\n");
    for (stream, word) in [(0, "main"), (1, "side")] {
        fake.streams.borrow()[stream].send(SessionEvent::TextDelta { text: lines(word) }).unwrap();
    }
    tick(cx);
    tick(cx);
    let last = |pane: usize, cx: &mut gpui::VisualTestContext| {
        let blocks = view.read_with(cx, |view, cx| {
            let thread = view.panes[pane].thread().unwrap();
            view.cockpit.read(cx).thread(thread).unwrap().transcript().blocks().len()
        });
        [2, 1].map(|back| super::caret_in(pane, &view, cx, blocks - back, 0))
    };
    for (from, to, word) in [(0, side, "side"), (side, 0, "main")] {
        press_composer(&view, from, cx);
        let [two, three] = last(to, cx);
        let beside = three + gpui::point(px(200.), px(0.));
        for (start, end, wanted) in [(two, three, "two\n"), (beside, two, "two\nWORD three")] {
            press_composer(&view, from, cx);
            cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_move(end, gpui::MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
            tick(cx);
            let selected = cx.update(|window, cx| gpui::base::TextSelection::selected_text(window, cx));
            assert_eq!(selected.trim_end(), format!("{word} {}", wanted.replace("WORD", word)).trim_end());
        }
    }
    // Let go over the other chat, it offers no button there: that would put
    // these words in the other chat's prompt.
    let ([_, from], [_, over]) = (last(side, cx), last(0, cx));
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(over, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(over, gpui::MouseButton::Left, gpui::Modifiers::none());
    tick(cx);
    let selected = cx.update(|window, cx| gpui::base::TextSelection::selected_text(window, cx));
    assert!(selected.contains("side") && !selected.contains("main"), "{selected:?}");
    assert!(cx.debug_bounds("selection-reply").is_none());
}

/// A selection that scrolled out of sight says nothing of where the next one
/// is, which the Cite button goes by.
#[gpui::test]
fn the_next_selection_is_only_where_it_is_painted(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-next-selection", cx);
    super::transcript_pointer::drag(&view, cx, (0, 0), (0, 5));
    let painted = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| gpui::base::TextSelection::painted_bounds(window, cx));
    assert_eq!(painted(cx).len(), 1);
    // A step, so that what comes after it is another row and leaves the
    // first none of the view.
    let step = SessionEvent::ToolStarted { id: "step".into(), name: "Bash".into(), input: serde_json::json!({ "command": "echo hi" }) };
    for event in [step, SessionEvent::TextDelta { text: "alpha beta\n\n".repeat(60) }] {
        fake.streams.borrow()[0].send(event).unwrap();
    }
    tick(cx);
    tick(cx);
    let last = view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).thread(view.panes[0].thread().unwrap()).unwrap().transcript().blocks().len() - 2
    });
    super::transcript_pointer::drag(&view, cx, (last, 0), (last, 5));
    let (painted, at) = (painted(cx), super::caret(&view, cx, last, 2));
    assert_eq!(painted.len(), 1, "{painted:?}");
    assert!(painted[0].contains(&at), "{painted:?} {at:?}");
}

/// While the agent makes the fork the side chat says so, and what is typed
/// is on its line once it starts: none of it the Thread's, and ⏎ meanwhile
/// sends nothing.
#[gpui::test]
fn a_starting_side_chat_keeps_what_is_typed(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-starting", cx);
    let owner = owner(&view, cx);
    let sent = fake.sent.borrow().len();
    // The agent names no fork yet: the tab waits.
    *fake.fail_fork.borrow_mut() = true;
    open_chat(&view, cx);
    *fake.fail_fork.borrow_mut() = false;
    assert!(cx.debug_bounds("side-chat-empty").is_some(), "it says it is starting");
    cx.simulate_input("what is ");
    cx.simulate_keystrokes("enter");
    assert_eq!(fake.sent.borrow().len(), sent);
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.fork(owner, None, None));
    });
    tick(cx);
    tick(cx);
    assert!(cx.debug_bounds("side-chat-empty").is_none(), "started");
    cx.simulate_input("alpha?");
    assert_eq!(composer_text(&view, cx), "");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(fake.sent.borrow().last().map(String::as_str), Some("what is alpha?"));
}

/// The side chat's Stop stops its own agent.
#[gpui::test]
fn stop_in_the_side_chat_stops_its_own_agent(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-stop", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.send(owner, "keep working".into()));
    });
    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("enter");
    for stream in 0..2 {
        fake.streams.borrow()[stream].send(SessionEvent::TextDelta { text: "On it.\n\n".into() }).unwrap();
    }
    tick(cx);
    let stop = cx.debug_bounds("composer-stop").expect("Stop");
    assert!(cx.debug_bounds("side-chat").unwrap().contains(&stop.center()));
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(*fake.interrupts.borrow(), 1);
    view.read_with(cx, |view, cx| {
        let cockpit = view.cockpit.read(cx);
        assert!(cockpit.thread(owner).unwrap().busy(), "the Thread's agent works on");
    });
}

/// Ask in side chat, beside Cite: the passage waits in the side chat's
/// Composer, opened if it was not, and goes with the question; the
/// Thread's own line gets none of it.
#[gpui::test]
fn ask_in_side_chat_puts_the_selection_in_its_composer(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-aside", cx);
    let owner = owner(&view, cx);
    super::transcript_pointer::drag(&view, cx, (0, 0), (0, 5));
    let aside = cx.debug_bounds("selection-reply-aside").expect("offered beside Cite");
    let cite = cx.debug_bounds("selection-reply-quote").expect("Cite");
    assert!(cite.right() <= aside.left() && cite.top() == aside.top());
    cx.simulate_click(aside.center(), gpui::Modifiers::none());
    tick(cx);
    tick(cx);
    assert_eq!(side_tabs(&view, owner, cx).len(), 1, "the side chat opens");
    view.read_with(cx, |view, cx| {
        let composer = composer_at(view, owner, 0, cx).unwrap();
        assert_eq!(quotes(composer.read(cx).replies()), [("alpha", "")]);
        assert!(view.panes[0].read(cx).composer.read(cx).replies().is_empty());
    });
    cx.simulate_input("what is this?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let sent = fake.sent.borrow().last().cloned().unwrap();
    assert!(sent.contains("> alpha") && sent.contains("what is this?"), "{sent:?}");
    assert_eq!(view.read_with(cx, |view, cx| view.board_thread(cx)), Some(owner));
}

/// A question typed in a tab goes to its fork alone — never the Thread —
/// and the tab then shows the fork's own words, not the history it
/// inherited.
#[gpui::test]
fn a_side_chat_question_goes_to_its_fork_and_shows_only_the_new_words(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-ask", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let fork = view
        .read_with(cx, |view, cx| shown_fork(view, owner, cx))
        .unwrap();
    let sent_before = fake.sent.borrow().len();

    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(fake.sent.borrow().len(), sent_before + 1);
    assert_eq!(
        fake.sent.borrow().last().map(String::as_str),
        Some("what is alpha?")
    );
    view.read_with(cx, |view, cx| {
        assert_eq!(draft(view, owner, cx).as_deref(), Some(""));
        let open = view.cockpit.read(cx).thread(fork).expect("the fork is open");
        assert!(
            open.transcript().blocks().iter().any(|block| matches!(
                &block.body,
                ferrite_core::transcript::Body::Paragraph { .. }
            )),
            "the fork holds the Thread's history too"
        );
        let main = view.cockpit.read(cx).thread(owner).unwrap();
        assert!(
            !main
                .transcript()
                .blocks()
                .iter()
                .any(|block| block.prompt_id.is_some() && block_text(block) == "what is alpha?"),
            "the Thread is unchanged"
        );
    });

    // The fork's stream answers; its words show, the history does not.
    fake.streams.borrow()[1]
        .send(SessionEvent::TextDelta {
            text: "Alpha is the first letter.\n\n".into(),
        })
        .unwrap();
    tick(cx);
    tick(cx);
    assert!(
        cx.debug_bounds("start-hero").is_none(),
        "no longer empty"
    );
    let shown = |text: &str, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| {
            view.selection.registered(fork.thread()).into_iter().any(|(_, _, _, drawn)| drawn.contains(text))
        })
    };
    assert!(shown("the first letter", cx) && !shown("alpha\n", cx));
}

fn block_text(block: &ferrite_core::transcript::Block) -> String {
    match &block.body {
        ferrite_core::transcript::Body::Prompt(text) => text.clone(),
        _ => String::new(),
    }
}

/// The side chat's row under the tabs holds Bring back and Delete. Bring back waits for a finished
/// reply, then puts the side chat's run into the main Thread's next
/// message; Delete takes the chat away, a second press first when deletes
/// are confirmed.
#[gpui::test]
fn the_side_chat_row_brings_back_and_deletes(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-head", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let id = side_tabs(&view, owner, cx)[0];
    let row = cx.debug_bounds("side-chat-head").expect("its row");
    assert_eq!(row.top(), cx.debug_bounds("side-chat").unwrap().top(), "under the tabs");
    let blocked = view.read_with(cx, |view, cx| bring_back_blocked(view, owner, id, cx));
    assert_eq!(blocked, Some("Available after a finished reply."));
    let back = cx.debug_bounds("side-chat-bring-back").unwrap();
    assert_eq!(
        super::machines::tooltip_at(cx, back.center()).as_deref(),
        blocked,
        "Bring back says why it cannot run"
    );

    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let send = |event: SessionEvent| fake.streams.borrow()[1].send(event).unwrap();
    send(SessionEvent::TextDelta {
        text: "Alpha is the first letter.\n\n".into(),
    });
    tick(cx);
    let blocked = view.read_with(cx, |view, cx| bring_back_blocked(view, owner, id, cx));
    assert_eq!(blocked, Some("Available after a finished reply."), "still answering");
    send(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    tick(cx);
    assert_eq!(view.read_with(cx, |view, cx| bring_back_blocked(view, owner, id, cx)), None);
    let back = cx.debug_bounds("side-chat-bring-back").unwrap();
    cx.simulate_click(back.center(), gpui::Modifiers::none());
    tick(cx);
    let composer = composer_text(&view, cx);
    assert!(composer.starts_with("> From a side chat:"), "{composer:?}");
    assert!(composer.contains("Alpha is the first letter."), "{composer:?}");

    view.update(cx, |view, _| view.prefs.settings.confirm_delete = true);
    let trash = cx.debug_bounds("side-chat-trash").unwrap();
    cx.simulate_click(trash.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(side_tabs(&view, owner, cx), [id], "armed: still there");
    cx.simulate_click(trash.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(side_tabs(&view, owner, cx).is_empty(), "the second press deletes it");
}

/// A reply longer than the side chat draws is brought back whole, with what
/// was asked for it.
#[gpui::test]
fn a_long_reply_is_brought_back_whole(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-long-reply", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let id = side_tabs(&view, owner, cx)[0];
    cx.simulate_input("count for me");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let send = |event: SessionEvent| fake.streams.borrow()[1].send(event).unwrap();
    let rows = 2 * ferrite_core::activity::DRAWN + 40;
    for at in 0..rows {
        send(SessionEvent::TextDelta { text: format!("line {at}.\n\n") });
    }
    send(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    tick(cx);
    assert_eq!(view.read_with(cx, |view, cx| bring_back_blocked(view, owner, id, cx)), None);
    let back = cx.debug_bounds("side-chat-bring-back").unwrap();
    cx.simulate_click(back.center(), gpui::Modifiers::none());
    until(cx, |cx| !composer_text(&view, cx).is_empty());
    let composer = composer_text(&view, cx);
    for said in ["count for me", "line 0.", &format!("line {}.", rows - 1)] {
        assert!(composer.contains(said), "{said}");
    }
}

/// A tab pressed in the head row hands its Composer the keyboard, and
/// closing the tab shown hands it to the tab left.
#[gpui::test]
fn the_side_chat_tab_shown_takes_the_keys(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-tab-keys", cx);
    open_chat(&view, cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let ids = side_tabs(&view, owner, cx);
    press_tab(cx, ids[0]);
    tick(cx);
    cx.simulate_input("first");
    view.read_with(cx, |view, cx| {
        assert_eq!(draft(view, owner, cx).as_deref(), Some("first"), "the tab pressed");
        let second = composer_at(view, owner, 1, cx).unwrap();
        assert_eq!(second.read(cx).text(), "", "not the other");
    });
    assert_eq!(composer_text(&view, cx), "", "nor the Composer");

    let shown = SurfaceId::SideChat(ids[0]);
    view.update(cx, |view, cx| view.close_surface(owner, &shown, cx));
    tick(cx);
    cx.simulate_input("left");
    view.read_with(cx, |view, cx| {
        assert_eq!(draft(view, owner, cx).as_deref(), Some("left"), "the tab left");
    });
}

/// A side chat opened from the `+` menu has the keyboard before the next
/// key: what is typed after the menu's `s` goes to its field, none of it to
/// the Composer.
#[gpui::test]
fn a_side_chat_opened_from_the_plus_menu_takes_the_next_key(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-plus-keys", cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| view.open_surface_menu(cx));
    tick(cx);
    cx.simulate_keystrokes("s");
    assert_eq!(side_tabs(&view, owner, cx).len(), 1, "s opens a side chat");
    cx.simulate_keystrokes("x");
    assert_eq!(composer_text(&view, cx), "", "the Composer did not take the letter");
    view.read_with(cx, |view, cx| {
        assert_eq!(draft(view, owner, cx).as_deref(), Some("x"), "the side chat's field did");
    });

    // A second one, while the first holds the keyboard.
    view.update(cx, |view, cx| view.open_surface_menu(cx));
    tick(cx);
    cx.simulate_keystrokes("s");
    assert_eq!(side_tabs(&view, owner, cx).len(), 2, "s opens another");
    cx.simulate_keystrokes("y");
    assert_eq!(composer_text(&view, cx), "", "the Composer did not take the second letter");
    view.read_with(cx, |view, cx| {
        let first = composer_at(view, owner, 0, cx).unwrap();
        let second = composer_at(view, owner, 1, cx).unwrap();
        assert_eq!(first.read(cx).text(), "x", "the first field kept its own");
        assert_eq!(second.read(cx).text(), "y", "the new field took the letter");
    });
}

/// Deleting a Thread ends its side chats, one whose tab is closed too:
/// each fork is retired, none left running where nothing can reach it.
#[gpui::test]
fn deleting_a_thread_retires_its_side_chats_forks(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-owner-deleted", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let fork = view
        .read_with(cx, |view, cx| shown_fork(view, owner, cx))
        .expect("the side chat has its fork");
    let tab = SurfaceId::SideChat(side_tabs(&view, owner, cx)[0]);
    view.update(cx, |view, cx| view.close_surface(owner, &tab, cx));
    press_nav_verb(&view, owner, MenuVerb::Delete, cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cockpit.read(cx).thread(owner).is_none(), "the Thread is gone");
        assert!(view.cockpit.read(cx).thread(fork).is_none(), "its side chat's fork went with it");
        assert!(!owns(view, fork, cx), "and the side chat with it");
    });
}

/// The palette lists the Thread and never its side chat's fork.
#[gpui::test]
fn the_palette_lists_no_side_chat_fork(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-palette", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    let fork = view.read_with(cx, |view, cx| shown_fork(view, owner, cx)).unwrap();
    let rows = cx.update(|_, cx| view.read(cx).palette_thread_rows(cx));
    let act = |thread| crate::palette::Act::Thread(thread);
    assert!(rows.iter().any(|row| row.act == act(owner)));
    assert!(!rows.iter().any(|row| row.act == act(fork)), "no row for the fork");
}

/// A tool row in a side chat's answer folds and unfolds there.
#[gpui::test]
fn a_tool_row_in_a_side_chat_unfolds_in_its_tab(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-tool", cx);
    open_chat(&view, cx);
    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    fake.streams.borrow()[1]
        .send(SessionEvent::ToolStarted {
            id: "side-tool".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cat <<'EOF'\nlet answer = 42;\nEOF" }),
        })
        .unwrap();
    fake.streams.borrow()[1]
        .send(SessionEvent::TextDelta {
            text: "Next file.\n\n".into(),
        })
        .unwrap();
    fake.streams.borrow()[1]
        .send(SessionEvent::ToolStarted {
            id: "next".into(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": "next.rs" }),
        })
        .unwrap();
    tick(cx);
    tick(cx);
    let chevron = view
        .read_with(cx, |view, cx| {
            shown_pane(view, cx, |pane, cx| pane.tool_bounds("side-tool", cx)).flatten()
        })
        .expect("the tool row draws in the tab")
        .center();
    let expanded = |view: &CockpitView, cx: &gpui::App| {
        shown_pane(view, cx, |pane, _| pane.tool_expanded("side-tool"))
    };
    assert_eq!(view.read_with(cx, |view, cx| expanded(view, cx)), Some(false));
    cx.simulate_click(chevron, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, cx| expanded(view, cx)), Some(true));
}

/// An answer longer than the Panel is wide wraps inside the side chat, as
/// the prototype's does, rather than running past its edge.
#[gpui::test]
fn a_side_chat_answer_wraps_to_the_panel(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-wrap", cx);
    open_chat(&view, cx);
    cx.simulate_input("why three corners?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let answer = "Controls, cards and panes nest inside each other, so each needs its own size. ".repeat(3);
    fake.streams.borrow()[1]
        .send(SessionEvent::TextDelta { text: format!("{answer}\n\n") })
        .unwrap();
    fake.streams.borrow()[1]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    tick(cx);
    let chat = cx.debug_bounds("side-chat").expect("the side chat");
    let drawn = cx.debug_bounds("transcript-answer").expect("its answer");
    assert!(chat.contains(&drawn.origin), "the side chat's answer: {drawn:?} in {chat:?}");
    assert!(
        drawn.size.height > px(2. * ferrite_ui::theme::LH_LG),
        "it wraps to lines of its own: {drawn:?}"
    );
}

/// Whether `thread`'s transcript holds `text` anywhere.
fn holds(view: &CockpitView, thread: ThreadKey, text: &str, cx: &gpui::App) -> bool {
    view.cockpit.read(cx).thread(thread).is_some_and(|open| {
        ferrite_core::transcript::plain_text(open.transcript().blocks()).contains(text)
    })
}

/// Thread 3 here and Thread 3 on a machine are two Threads: one's side
/// chat, its tabs and its fork are none of the other's.
#[gpui::test]
fn a_side_chat_keeps_two_machines_threads_apart(cx: &mut TestAppContext) {
    let (view, _fake, cx) = answered("side-chat-two-machines", cx);
    let owner = owner(&view, cx);
    open_chat(&view, cx);
    view.read_with(cx, |view, cx| {
        let fork = shown_fork(view, owner, cx).expect("the tab took the fork");
        let elsewhere = |thread: ThreadKey| ThreadKey::fixture(u32::MAX, thread.thread().get());
        let chat = view.panel.side_chat.read(cx);
        assert_eq!(titles(view, owner, cx).0.len(), 1);
        assert!(chat.titles(elsewhere(owner)).is_empty());
        assert!(owns(view, fork, cx));
        assert!(!chat.owns(elsewhere(fork)));
        assert_eq!(chat.tab_of(elsewhere(fork)), None);
    });
}

/// A side chat deleted before its fork lands takes that fork with it: the
/// window stays on the Thread, one Pane, and the fork is retired.
#[gpui::test]
fn a_fork_that_lands_after_its_chat_was_deleted_is_retired(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-deleted-early", cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| view.open_side_chat(owner, cx));
    let id = side_tabs(&view, owner, cx)[0];
    assert!(view.read_with(cx, |view, cx| shown_fork(view, owner, cx)).is_none(), "not landed yet");
    view.update(cx, |view, cx| view.delete_side_chat(owner, id, cx));
    tick(cx);
    tick(cx);
    assert_eq!(fake.forks.borrow().len(), 1, "the fork was asked");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panes.len(), 1, "the fork is no Pane");
        assert_eq!(view.focused_thread(cx), Some(owner), "the window stays");
        assert_eq!(view.cockpit.read(cx).threads(), [owner], "the fork is retired");
    });
}

/// Two Threads' side chats wait on forks; the first is deleted before
/// either lands. Each fork goes to the chat of the Thread it was made from:
/// the deleted one's is retired, the other takes its own.
#[gpui::test]
fn each_fork_lands_in_the_tab_of_the_thread_it_forks(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("side-chat-two-owners", 2);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(700.)));
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    let (first, second) = (threads[0], threads[1]);
    // A Thread's agent is heard once the window has landed on it.
    for (stream, thread, text) in [(1, second, "beta\n\n"), (0, first, "alpha\n\n")] {
        view.update(cx, |view, cx| view.focus_thread(thread, cx));
        let send = |event| fake.streams.borrow()[stream].send(event).unwrap();
        send(SessionEvent::TextDelta { text: text.into() });
        send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        });
        tick(cx);
    }
    view.read_with(cx, |view, cx| {
        assert!(holds(view, first, "alpha", cx) && holds(view, second, "beta", cx));
    });
    view.update(cx, |view, cx| {
        view.open_side_chat(first, cx);
        view.open_side_chat(second, cx);
    });
    let id = side_tabs(&view, first, cx)[0];
    view.update(cx, |view, cx| view.delete_side_chat(first, id, cx));
    tick(cx);
    tick(cx);
    assert_eq!(fake.forks.borrow().len(), 2, "both forks were asked");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panes.len(), 3, "the fork kept is the third");
        assert_eq!(view.board_thread(cx), Some(first), "the window stays");
        let fork = shown_fork(view, second, cx).expect("the second tab took a fork");
        assert!(holds(view, fork, "beta", cx), "the second Thread's own fork");
        assert_eq!(view.cockpit.read(cx).threads().len(), 3, "the first fork is retired");
    });
}

/// A script asks the windows to land on another Thread (`thread.focus`)
/// while a side chat waits on its fork: the window lands there, and the
/// fork still goes to its tab.
#[gpui::test]
fn a_focus_asked_while_a_fork_is_on_its_way_lands_the_window(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-focus-meanwhile", cx);
    let owner = owner(&view, cx);
    assert!(
        view.read_with(cx, |view, cx| view.cockpit.read(cx).names_fork_owners(view.cockpit.read(cx).first_machine())),
        "a Server that names a fork's owner"
    );
    let other = view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.open(cockpit.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: here() }))
            .unwrap()
    });
    tick(cx);
    view.update(cx, |view, cx| {
        view.cockpit
            .update(cx, |cockpit, _| cockpit.fixture_task_alert(ferrite_core::protocol::ServerMessage::Focus {
                thread: other.thread(),
                fork_of: None,
            }));
        view.open_side_chat(owner, cx);
    });
    tick(cx);
    tick(cx);
    assert_eq!(fake.forks.borrow().len(), 1, "the fork was asked");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.focused_thread(cx), Some(other), "the window lands where it was asked");
        assert!(view.pane_for(other).is_some(), "the other Thread keeps its Pane");
        let fork = shown_fork(view, owner, cx).expect("the tab took its fork");
        assert!(holds(view, fork, "alpha", cx), "the owner's own fork");
    });
}

/// A Server from before `fork_of` (one an update leaves running until
/// its agents are idle) says a fork opened without naming its owner: the
/// one side chat waiting still takes it, and the window stays.
#[gpui::test]
fn a_server_from_before_fork_of_still_gives_the_waiting_tab_its_fork(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-old-server", cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.fixture_server_before_fork_of()));
    open_chat(&view, cx);
    assert_eq!(fake.forks.borrow().len(), 1, "the fork was asked");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.board_thread(cx), Some(owner), "the window stays");
        let fork = shown_fork(view, owner, cx).expect("the tab took its fork");
        assert!(holds(view, fork, "alpha", cx), "the owner's own fork");
    });
}

/// Two Threads' side chats wait on a Server from before `fork_of`: a
/// fork that names no owner could be either's, so neither tab takes it
/// and it lands as any fork does.
#[gpui::test]
fn a_server_from_before_fork_of_guesses_no_owner_between_two(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("side-chat-old-server-two", 2);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(700.)));
    view.update(cx, |view, cx| view.cockpit.update(cx, |cockpit, _| cockpit.fixture_server_before_fork_of()));
    let threads = view.read_with(cx, |view, cx| view.cockpit.read(cx).threads());
    let (first, second) = (threads[0], threads[1]);
    for (stream, thread) in [(1, second), (0, first)] {
        view.update(cx, |view, cx| view.focus_thread(thread, cx));
        let send = |event| fake.streams.borrow()[stream].send(event).unwrap();
        send(SessionEvent::TextDelta { text: "said\n\n".into() });
        send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        });
        tick(cx);
    }
    view.update(cx, |view, cx| {
        view.open_side_chat(first, cx);
        view.open_side_chat(second, cx);
    });
    tick(cx);
    tick(cx);
    assert_eq!(fake.forks.borrow().len(), 2, "both forks were asked");
    view.read_with(cx, |view, cx| {
        assert_eq!(shown_fork(view, first, cx), None, "the first tab took no fork");
        assert_eq!(shown_fork(view, second, cx), None, "the second tab took no fork");
        let landed = view.focused_thread(cx).unwrap();
        assert!(![first, second].contains(&landed), "the window lands on a fork");
    });
}

/// A side chat whose fork failed (Claude's before it has named its
/// session) leaves no claim behind: the next side chat takes its own
/// fork, and an ordinary fork of the Thread after it still lands the
/// window.
#[gpui::test]
fn a_failed_fork_leaves_the_next_forks_where_they_belong(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-fork-failed", cx);
    let owner = owner(&view, cx);
    *fake.fail_fork.borrow_mut() = true;
    open_chat(&view, cx);
    *fake.fail_fork.borrow_mut() = false;
    open_chat(&view, cx);
    let tabs = side_tabs(&view, owner, cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panel.side_chat.read(cx).fork(owner, tabs[0]), None, "the failed fork's tab waits");
        assert!(view.panel.side_chat.read(cx).fork(owner, tabs[1]).is_some(), "the next tab takes its fork");
    });

    *fake.fail_fork.borrow_mut() = true;
    open_chat(&view, cx);
    *fake.fail_fork.borrow_mut() = false;
    view.update(cx, |view, cx| view.fork_thread(owner, cx));
    tick(cx);
    tick(cx);
    view.read_with(cx, |view, cx| {
        let landed = view.focused_thread(cx).unwrap();
        assert_ne!(landed, owner, "the window lands on the ordinary fork");
        assert!(!owns(view, landed, cx), "no side chat took it");
    });
}

/// A Thread whose agent cannot fork still gets its tab: no fork is
/// asked, and the tab says why in the empty word's place.
#[gpui::test]
fn a_side_chat_the_agent_cannot_fork_still_opens_its_tab(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("side-chat-refused", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1600.), px(700.)));
    tick(cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    assert!(fake.forks.borrow().is_empty(), "no fork is asked");
    assert_eq!(side_tabs(&view, owner, cx).len(), 1, "the tab is there");
    assert!(cx.debug_bounds("side-chat-empty").is_some(), "the reason shows");
    assert!(view.read_with(cx, |view, cx| shown_fork(view, owner, cx)).is_none());
}

/// A fork the agent refuses once its tab is open (another of the Thread's
/// is still under way) leaves that tab waiting for none: the fork that
/// lands is not its.
#[gpui::test]
fn a_refused_fork_leaves_its_tab_waiting_for_none(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-refused-late", cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| {
        view.open_side_chat(owner, cx);
        view.open_side_chat(owner, cx);
    });
    tick(cx);
    tick(cx);
    let tabs = side_tabs(&view, owner, cx);
    assert_eq!(tabs.len(), 2);
    assert_eq!(fake.forks.borrow().len(), 1, "the agent was asked for one");
    let refused = view.read_with(cx, |view, cx| view.panel.side_chat.read(cx).fork(owner, tabs[1]));
    assert_eq!(refused, None, "the refused tab took no fork");
}

/// Escape in the side chat stops its own agent and never the Thread's.
#[gpui::test]
fn escape_in_the_side_chat_stops_only_its_own_agent(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-escape", cx);
    open_chat(&view, cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| {
        let _ = view.cockpit.update(cx, |cockpit, _| cockpit.send(owner, "keep working".into()));
    });
    let streams = |at: usize, event: SessionEvent| fake.streams.borrow()[at].send(event).unwrap();
    streams(0, SessionEvent::TextDelta { text: "On it.\n\n".into() });
    tick(cx);
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(*fake.interrupts.borrow(), 0, "the Thread's agent works on");

    streams(
        0,
        SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        },
    );
    cx.simulate_input("what is alpha?");
    cx.simulate_keystrokes("enter");
    streams(1, SessionEvent::TextDelta { text: "Alpha is\n\n".into() });
    tick(cx);
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(*fake.interrupts.borrow(), 1, "the side chat's agent stops");
}

/// The Composer's chord in the side chat sends the side chat's line, and
/// leaves the Thread's as it was typed.
#[gpui::test]
fn the_send_chord_in_the_side_chat_sends_its_own_line(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-chord", cx);
    let line = view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.clone());
    line.update(cx, |line, cx| line.insert("for the Thread", cx));
    open_chat(&view, cx);
    cx.simulate_input("what is alpha?");
    cx.dispatch_action(crate::cockpit::sends::CommandEnter);
    tick(cx);
    assert_eq!(fake.sent.borrow().last().map(String::as_str), Some("what is alpha?"));
    assert!(!line.read_with(cx, |line, _| line.is_empty()), "the Thread's line stays");
}

/// The side chat's agent, asked a question, asks `decision` of the
/// operator: its fork, and the request's serial.
fn asked_back(
    view: &Entity<CockpitView>,
    fake: &Fake,
    decision: Decision,
    cx: &mut gpui::VisualTestContext,
) -> (ThreadKey, u64) {
    open_chat(view, cx);
    let owner = owner(view, cx);
    cx.simulate_input("close the issue");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let streams = fake.streams.borrow();
    streams.last().unwrap().send(SessionEvent::DecisionRequested { decision }).unwrap();
    drop(streams);
    tick(cx);
    tick(cx);
    view.read_with(cx, |view, cx| {
        let fork = shown_fork(view, owner, cx).expect("the tab took its fork");
        let open = view.cockpit.read(cx).thread(fork).expect("the fork is open");
        (fork, open.pending_decisions()[0].handle.serial)
    })
}

/// An approval the side chat's agent asks for shows in its tab, and its
/// button answers it. The keyboard then goes back to the side chat's line.
#[gpui::test]
fn a_side_chat_approval_is_shown_and_answered_in_its_tab(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-approval", cx);
    let (fork, serial) = asked_back(&view, &fake, super::decision_box::bash("ask", "gh issue close 212"), cx);
    let chat = cx.debug_bounds("side-chat").expect("the side chat");
    let allow = bounds(cx, format!("request-allow-{}-{serial}", fork.thread().get()));
    assert!(chat.contains(&allow.center()), "Allow {allow:?} is in the side chat {chat:?}");
    cx.simulate_click(allow.center(), gpui::Modifiers::none());
    tick(cx);
    let answers = fake.answered.borrow().clone();
    assert!(
        matches!(&answers[..], [(id, DecisionAnswer::Allow { .. })] if id == "ask"),
        "{answers:?}"
    );
    cx.simulate_input("and then?");
    let owner = owner(&view, cx);
    assert_eq!(view.read_with(cx, |view, cx| draft(view, owner, cx)).as_deref(), Some("and then?"));
}

/// The digits and the chords answer the side chat's request while the
/// keyboard is there, never the Thread's own.
#[gpui::test]
fn the_decision_keys_in_a_side_chat_answer_its_own_request(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-approval-keys", cx);
    asked_back(&view, &fake, super::decision_box::bash("side", "ls"), cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::DecisionRequested {
            decision: super::decision_box::bash("main", "rm notes.md"),
        })
        .unwrap();
    tick(cx);
    cx.simulate_keystrokes("1");
    tick(cx);
    fake.streams.borrow()[1]
        .send(SessionEvent::DecisionRequested {
            decision: super::decision_box::bash("again", "ls"),
        })
        .unwrap();
    tick(cx);
    cx.simulate_keystrokes("cmd-.");
    tick(cx);
    let answers = fake.answered.borrow().clone();
    assert!(
        matches!(
            &answers[..],
            [(side, DecisionAnswer::Allow { .. }), (again, DecisionAnswer::Deny { .. })]
                if side == "side" && again == "again"
        ),
        "{answers:?}"
    );
}

/// The arrows walk an approval in the side chat, Tab opens its note and
/// Enter sends the answer they stand on: the keys of a Pane's card.
#[gpui::test]
fn the_arrows_tab_and_enter_answer_a_side_chat_approval(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-approval-arrows", cx);
    asked_back(&view, &fake, super::decision_box::bash("side", "git push"), cx);
    cx.simulate_keystrokes("tab");
    tick(cx);
    let chat = cx.debug_bounds("side-chat").unwrap();
    let note = cx.debug_bounds("decision-note").expect("Tab opens the note");
    assert!(chat.contains(&note.center()), "in the side chat: {note:?}");
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("decision-note").is_none());
    assert!(fake.answered.borrow().is_empty(), "nothing is answered yet");
    cx.simulate_keystrokes("up enter");
    tick(cx);
    let answers = fake.answered.borrow().clone();
    assert!(
        matches!(&answers[..], [(id, DecisionAnswer::Deny { .. })] if id == "side"),
        "up from the first answer is the last, Deny: {answers:?}"
    );
}

/// Escape in a question's own answer stops the side chat's agent, and what
/// is typed next is on the side chat's line, never the Thread's.
#[gpui::test]
fn escape_in_a_side_chat_questions_own_answer_stays_in_the_side_chat(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-own-answer", cx);
    let SessionEvent::DecisionRequested { decision } = question("ask") else {
        panic!("a question is a request");
    };
    let (fork, serial) = asked_back(&view, &fake, decision, cx);
    let field = bounds(cx, format!("request-other-{}-{serial}-0", fork.thread().get()));
    cx.simulate_click(field.center(), gpui::Modifiers::none());
    cx.simulate_input("green");
    let stopped = *fake.interrupts.borrow();
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert_eq!(*fake.interrupts.borrow(), stopped + 1, "the side chat's agent stops");
    fake.streams.borrow()[1]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Interrupted,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    tick(cx);
    assert!(cx.debug_bounds("question-island").is_none(), "the question goes with its turn");
    cx.simulate_input("typed after");
    let owner = owner(&view, cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(draft(view, owner, cx).as_deref(), Some("typed after"));
        assert!(view.panes[0].read(cx).composer.read(cx).is_empty(), "the Thread's line has none of it");
    });
}

/// A window made again on the same Threads has the side chats the last one
/// had: the same tabs, on the same forks, which show their own words alone
/// and are listed nowhere as Threads. One whose tab was closed comes back
/// from the `+` menu.
#[gpui::test]
fn a_side_chat_comes_back_after_a_restart(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("side-chat-restart", 1);
    *fake.native_controls.borrow_mut() = true;
    let store = std::env::temp_dir().join(format!("ferrite-view-{}-side-chat-restart", std::process::id()));
    let dir = super::scratch("side-chat-restart-prefs");
    bind_production_keys(cx);
    let ids = {
        let (view, cx) = window(core, dir.clone(), cx);
        tick(cx);
        let say = |at: usize, text: &str| {
            let stream = fake.streams.borrow()[at].clone();
            stream.send(SessionEvent::TextDelta { text: format!("{text}\n\n") }).unwrap();
            let ended = SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None };
            stream.send(ended).unwrap();
        };
        cx.simulate_input("the main question");
        cx.simulate_keystrokes("enter");
        tick(cx);
        say(0, "the main answer");
        tick(cx);
        open_chat(&view, cx);
        cx.simulate_input("the side question");
        cx.simulate_keystrokes("enter");
        tick(cx);
        say(1, "the side answer");
        tick(cx);
        let owner = owner(&view, cx);
        view.update(cx, |view, cx| view.close_surface(owner, &SurfaceId::Overview, cx));
        tick(cx);
        side_tabs(&view, owner, cx)
    };
    cx.quit();

    let fake = Fake::default();
    *fake.native_controls.borrow_mut() = true;
    let mut core = Cockpit::new(Store::open(&store).unwrap(), Box::new(fake.clone()));
    let mut parked = core.parked().unwrap();
    parked.sort();
    assert_eq!(parked.len(), 2, "the Thread and its fork");
    let _ = core.reopen(parked[0]);
    let (view, cx) = window(core, dir, cx);
    for _ in 0..4 {
        tick(cx);
    }
    let owner = owner(&view, cx);
    assert_eq!(owner, parked[0], "the fork is not on the board");
    assert_eq!(side_tabs(&view, owner, cx), ids);
    view.read_with(cx, |view, cx| {
        assert_eq!(shown_fork(view, owner, cx), Some(parked[1]));
        assert!(view.parked_threads(cx).is_empty() && view.parked_threads_all(cx).is_empty());
        let drawn = |text: &str| view.selection.registered(parked[1].thread()).into_iter().any(|(_, _, _, drawn)| drawn.contains(text));
        assert!(drawn("the side question") && drawn("the side answer"), "its own words");
        assert!(!drawn("the main"), "none of the Thread's");
    });
    let chat = cx.debug_bounds("side-chat").unwrap();
    assert!(chat.contains(&bounds(cx, format!("model-picker-{}", parked[1].thread().get())).center()));
    super::close_tab(&format!("panel-tab-SideChat-{}", ids[0]), cx);
    open_chat(&view, cx);
    assert_eq!(side_tabs(&view, owner, cx), ids, "the closed chat, not a new one");
}

/// A question the side chat's agent asks is answered in its tab.
#[gpui::test]
fn a_side_chat_question_is_answered_in_its_tab(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-question", cx);
    let SessionEvent::DecisionRequested { decision } = question("ask") else {
        panic!("a question is a request");
    };
    asked_back(&view, &fake, decision, cx);
    assert!(cx.debug_bounds("question-island").is_some(), "the question shows");
    cx.simulate_keystrokes("2");
    tick(cx);
    let answers = fake.answered.borrow().clone();
    assert!(
        matches!(
            &answers[..],
            [(id, DecisionAnswer::Questions { answers })] if id == "ask" && answers[0].picks == [1]
        ),
        "{answers:?}"
    );
}

/// A press on the alert of a request asked out of sight lands on the side
/// chat that asks it, beside its own Thread.
#[gpui::test]
fn a_side_chat_requests_alert_opens_its_tab(cx: &mut TestAppContext) {
    use ferrite_core::notifications::DecisionNoticeId;
    let (view, fake, cx) = answered("side-chat-alert", cx);
    let (fork, _) = asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let owner = owner(&view, cx);
    let id = side_tabs(&view, owner, cx)[0];
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
    let request = view.read_with(cx, |view, cx| {
        assert_eq!(view.shown_surface(0, cx), None, "the Panel is shut");
        DecisionNoticeId {
            thread: fork.thread(),
            handle: view.cockpit.read(cx).thread(fork).unwrap().pending_decisions()[0].handle.clone(),
        }
    });
    view.update(cx, |view, cx| {
        view.notice_verb(ferrite_nav::notifications::Verb::OpenDecision(fork.machine(), request), cx)
    });
    tick(cx);
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.board_thread(cx), Some(owner));
        assert_eq!(view.shown_surface(0, cx), Some(SurfaceId::SideChat(id)));
    });
    assert!(cx.debug_bounds("question-island").is_some(), "its request shows");
}

fn press_row(thread: ThreadKey, cx: &mut gpui::VisualTestContext) {
    let row = bounds(cx, format!("nav-thread-{}", thread.thread().get()));
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    settles(cx);
}

/// `owner` is shown with its side chat's card, and the keyboard is there.
#[track_caller]
fn lands_on_the_card(
    view: &Entity<CockpitView>,
    owner: ThreadKey,
    from: &str,
    cx: &mut gpui::VisualTestContext,
) {
    view.read_with(cx, |view, cx| assert_eq!(view.board_thread(cx), Some(owner), "{from}"));
    let card = cx.debug_bounds("question-island").unwrap_or_else(|| panic!("no card {from}"));
    let chat = cx.debug_bounds("side-chat").unwrap_or_else(|| panic!("no side chat {from}"));
    assert!(chat.contains(&card.center()), "{from}: {card:?} in {chat:?}");
    cx.simulate_input("x");
    let line = view.read_with(cx, |view, cx| draft(view, owner, cx));
    assert!(line.is_some_and(|line| line.ends_with('x')), "the keyboard is in the side chat {from}");
}

/// The nav row of a Thread whose side chat waits says so, and a press on it
/// opens the card, wherever the operator is.
#[gpui::test]
fn a_press_on_a_waiting_side_chats_row_opens_its_card(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered_among("side-chat-row", 2, cx);
    asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let owner = owner(&view, cx);
    let other = view.read_with(cx, |view, _| view.panes[1].thread().unwrap());

    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
    view.read_with(cx, |view, cx| {
        let status = view.thread_row(owner, cx).status;
        assert!(matches!(status, ferrite_pane::status::ThreadState::Waiting(_)), "{status:?}");
    });
    press_row(owner, cx);
    lands_on_the_card(&view, owner, "from a shut Panel", cx);

    view.update(cx, |view, cx| {
        view.upsert_surface(owner, SurfaceId::Overview, cx)
    });
    settles(cx);
    assert!(cx.debug_bounds("side-chat").is_none(), "another tab is shown");
    press_row(owner, cx);
    lands_on_the_card(&view, owner, "from another tab", cx);

    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    press_row(other, cx);
    view.read_with(cx, |view, cx| assert_eq!(view.board_thread(cx), Some(other)));
    press_row(owner, cx);
    lands_on_the_card(&view, owner, "from another Thread", cx);
}

/// The keys that step through the sidebar's Threads land as its rows do.
#[gpui::test]
fn the_thread_keys_open_a_waiting_side_chats_card(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered_among("side-chat-thread-keys", 2, cx);
    asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let owner = owner(&view, cx);
    let other = view.read_with(cx, |view, _| view.panes[1].thread().unwrap());
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    press_row(other, cx);
    cx.dispatch_action(crate::cockpit::NextThread);
    settles(cx);
    lands_on_the_card(&view, owner, "by the next-Thread key", cx);
}

/// A Thread that waits itself opens on its own card, not its side chat's.
#[gpui::test]
fn a_row_opens_the_threads_own_card_first(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-row-both", cx);
    asked_back(&view, &fake, super::decision_box::bash("side", "ls"), cx);
    fake.streams.borrow()[0]
        .send(SessionEvent::DecisionRequested {
            decision: super::decision_box::bash("main", "rm notes.md"),
        })
        .unwrap();
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    settles(cx);
    let owner = owner(&view, cx);
    press_row(owner, cx);
    assert!(cx.debug_bounds("side-chat").is_none(), "the Panel stays shut");
    cx.simulate_keystrokes("1");
    tick(cx);
    let answers = fake.answered.borrow().clone();
    assert!(matches!(&answers[..], [(id, _)] if id == "main"), "{answers:?}");
}

/// A parked Thread still comes back when its side chat waits, on the card.
#[gpui::test]
fn a_parked_thread_comes_back_on_its_side_chats_card(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered_among("side-chat-parked", 2, cx);
    asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| view.close_pane(PaneIdentity::Thread(owner), cx));
    settles(cx);
    view.read_with(cx, |view, _| assert!(view.pane_for(owner).is_none(), "it is parked"));
    view.update(cx, |view, cx| view.land_on_thread(owner, cx));
    tick(cx);
    settles(cx);
    lands_on_the_card(&view, owner, "from parked", cx);
}

/// A parked Thread's row says that its side chat waits, on a folded shelf
/// too, and says nothing once it is answered.
#[gpui::test]
fn a_parked_threads_row_says_its_side_chat_waits(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered_among("side-chat-parked-mark", 2, cx);
    asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| view.close_pane(PaneIdentity::Thread(owner), cx));
    settles(cx);
    let row = format!("nav-thread-{}", owner.thread().get());
    assert!(debug_bounds(cx, row.clone()).is_some(), "its row shows on the folded shelf");
    let status = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, cx| view.thread_row(owner, cx).status);
    assert!(matches!(status(cx), ferrite_pane::status::ThreadState::Waiting(_)), "{:?}", status(cx));

    press_row(owner, cx);
    cx.simulate_keystrokes("1");
    settles(cx);
    view.update(cx, |view, cx| view.close_pane(PaneIdentity::Thread(owner), cx));
    settles(cx);
    assert_eq!(status(cx), ferrite_pane::status::ThreadState::Parked);
    assert!(debug_bounds(cx, row).is_none(), "folded away again");
}

/// A side chat's toast names the Thread it belongs to.
#[gpui::test]
fn a_side_chats_toast_names_its_thread(cx: &mut TestAppContext) {
    use ferrite_nav::notifications::{Alert, RowTarget};
    let (view, fake, cx) = answered("side-chat-toast", cx);
    let owner = owner(&view, cx);
    view.update(cx, |view, cx| {
        view.cockpit.update(cx, |cockpit, _| cockpit.rename_thread(owner, "Alpha").now().unwrap());
        view.facts.renamed(view.cockpit.read(cx), owner);
    });
    let (fork, _) = asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let title = view.read_with(cx, |view, cx| {
        let handle = view.cockpit.read(cx).thread(fork).unwrap().pending_decisions()[0].handle.clone();
        let id = ferrite_core::notifications::DecisionNoticeId { thread: fork.thread(), handle };
        let alert = Alert { target: RowTarget::Decision(id), thread: fork };
        view.alert_row(&alert, ferrite_core::clock::system_time(), cx).expect("the request's row").title
    });
    assert_eq!(title, "Alpha");
}

/// A new side chat is in its Thread's permission mode before its first
/// turn, says so in its Composer, and shift-tab changes it.
#[gpui::test]
fn a_new_side_chat_starts_in_its_threads_mode_and_changes_it(cx: &mut TestAppContext) {
    let choice = |value: &str| ferrite_core::PermissionModeChoice { value: value.into(), label: value.into() };
    let (view, fake, cx) = answered("side-chat-mode", cx);
    *fake.modes.borrow_mut() = Some(["default", "acceptEdits", "plan"].map(choice).to_vec());
    let owner = owner(&view, cx);
    let main = fake.streams.borrow()[0].clone();
    main.send(SessionEvent::PermissionMode { mode: "plan".into() }).unwrap();
    main.send(SessionEvent::TextDelta { text: "beta\n\n".into() }).unwrap();
    tick(cx);

    open_chat(&view, cx);
    let fork = view.read_with(cx, |view, cx| shown_fork(view, owner, cx)).unwrap();
    let mode = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.cockpit.read(cx).thread(fork).unwrap().permission_mode().map(str::to_owned))
    };
    assert_eq!(mode(cx).as_deref(), Some("plan"));
    let chip = bounds(cx, format!("composer-mode-{}", fork.thread().get()));
    assert!(cx.debug_bounds("side-chat").unwrap().contains(&chip.center()), "{chip:?}");
    let spawned = fake.spawned_modes.borrow().len();

    cx.simulate_keystrokes("shift-tab");
    tick(cx);
    assert_eq!(fake.spawned_modes.borrow()[spawned..], [Some("plan".into())], "its agent starts in the Thread's mode");
    let asked = fake.controls.borrow().clone();
    assert!(
        matches!(&asked[..], [ferrite_core::SessionControl::SetPermissionMode { mode }] if mode == "default"),
        "{asked:?}"
    );
}

/// The card's menu of answers stays in the window at the Panel's default
/// width and at its least.
#[gpui::test]
fn the_answers_menu_in_a_side_chat_stays_in_the_window(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-menu", cx);
    let (fork, serial) = asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let mut widths = Vec::new();
    for window in [1600., 1000.] {
        cx.simulate_resize(gpui::size(px(window), px(700.)));
        settles(cx);
        widths.push(cx.debug_bounds("side-chat").expect("the side chat").size.width);
        let more = bounds(cx, format!("request-more-{}-{serial}", fork.thread().get()));
        cx.simulate_click(more.center(), gpui::Modifiers::none());
        settles(cx);
        let menu = cx.debug_bounds("decision-allow-menu").expect("the menu");
        assert!(menu.right() <= px(window) && menu.left() >= px(0.), "{menu:?} in {window}");
        assert!(menu.bottom() <= px(700.), "{menu:?} in the window");
        cx.simulate_keystrokes("escape");
        settles(cx);
    }
    assert!(widths[1] < widths[0], "the Panel narrowed: {widths:?}");
}

/// The next-Decision key reaches a side chat's request as a Pane's.
#[gpui::test]
fn the_next_decision_key_opens_a_waiting_side_chat(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-next", cx);
    asked_back(&view, &fake, super::decision_box::bash("ask", "ls"), cx);
    let owner = owner(&view, cx);
    let id = side_tabs(&view, owner, cx)[0];
    view.update(cx, |view, cx| view.toggle_panel_now(cx));
    tick(cx);
    cx.dispatch_action(crate::cockpit::NextDecision);
    tick(cx);
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.shown_surface(0, cx), Some(SurfaceId::SideChat(id)));
    });
    assert!(cx.debug_bounds("question-island").is_some(), "its request shows");
}

/// Opens a side chat whose agent answers `answer` alone, and says where in
/// its transcript the answer is: its Pane and its first block.
fn answered_aside(
    view: &Entity<CockpitView>,
    fake: &Fake,
    answer: &str,
    cx: &mut gpui::VisualTestContext,
) -> (usize, usize) {
    open_chat(view, cx);
    cx.simulate_input("where is it?");
    cx.simulate_keystrokes("enter");
    tick(cx);
    let stream = fake.streams.borrow().last().unwrap().clone();
    let pane = side_pane(view, cx);
    let blocks = |view: &CockpitView, cx: &gpui::App| {
        let fork = view.panes[pane].thread().unwrap();
        view.cockpit.read(cx).thread(fork).unwrap().transcript().blocks().len()
    };
    let first = view.read_with(cx, blocks);
    stream.send(SessionEvent::TextDelta { text: format!("{answer}\n\n") }).unwrap();
    let ended = SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None };
    stream.send(ended).unwrap();
    tick(cx);
    tick(cx);
    (pane, first)
}

/// Presses the answer's first link, which its text begins with.
fn press_link(view: &Entity<CockpitView>, (pane, block): (usize, usize), cx: &mut gpui::VisualTestContext) {
    let at = caret_in(pane, view, cx, block, 2);
    cx.simulate_click(at, gpui::Modifiers::none());
    settles(cx);
}

/// A web link in a side chat's answer opens in Browser on the Panel the
/// side chat is drawn in, its Thread's. The side chat's tab stays beside
/// it, and its link opens Browser again.
#[gpui::test]
fn a_web_link_in_a_side_chat_opens_browser_in_its_panel(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-web-link", cx);
    let owner = owner(&view, cx);
    let answer = answered_aside(&view, &fake, "[example](https://example.com/) is it.", cx);
    let tab = side_tabs(&view, owner, cx)[0];
    for _ in 0..2 {
        press_link(&view, answer, cx);
        assert_eq!(cx.opened_url(), None, "it stays in Ferrite");
        assert_eq!(panel_tabs(&view, owner, cx).1, Some(SurfaceId::Browser));
        assert!(cx.debug_bounds("browser-toolbar").is_some(), "Browser is on screen");
        assert_eq!(side_tabs(&view, owner, cx), [tab]);
        press_tab(cx, tab);
        tick(cx);
        assert!(cx.debug_bounds("side-chat").is_some(), "back in the side chat");
    }
}

/// A file a side chat's answer names opens on the Panel the side chat is
/// drawn in: in Files when it is of the Thread's checkout, else, as from a
/// side chat that works in another folder, in a tab of its own.
#[gpui::test]
fn a_file_in_a_side_chats_answer_opens_in_its_panel(cx: &mut TestAppContext) {
    let (core, fake, checkout) = bound_cockpit("side-chat-file-link", Provider::Claude);
    let (view, cx) = answered_in(core, &fake, cx);
    let owner = owner(&view, cx);
    let answer = answered_aside(&view, &fake, "[README.md](README.md) says so.", cx);
    press_link(&view, answer, cx);
    assert_eq!(panel_tabs(&view, owner, cx).1, Some(SurfaceId::Files));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.tools.files.read(cx).active_path(owner), Some(checkout.join("README.md")));
    });

    let elsewhere = checkout.with_file_name("elsewhere").join("notes.md");
    std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    std::fs::write(&elsewhere, "words of another folder\n").unwrap();
    let link = url::Url::from_file_path(&elsewhere).unwrap();
    let answer = answered_aside(&view, &fake, &format!("[notes.md]({link}) says so."), cx);
    press_link(&view, answer, cx);
    assert_eq!(panel_tabs(&view, owner, cx).1, Some(SurfaceId::File(elsewhere)));
    assert!(cx.debug_bounds("panel-preview").is_some(), "it is on screen");
}

/// What a Panel saved for a side chat's fork, from when its links opened
/// there, holds stays out of its Thread's Panel.
#[gpui::test]
fn a_panel_kept_for_a_side_chats_fork_is_not_its_threads(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-stale-panel", cx);
    let owner = owner(&view, cx);
    answered_aside(&view, &fake, "It is here.", cx);
    view.update(cx, |view, cx| {
        let fork = shown_fork(view, owner, cx).unwrap();
        view.panel.surfaces.apply(fork, true, crate::cockpit::surfaces::SurfaceAction::Open(SurfaceId::Browser));
        cx.notify();
    });
    settles(cx);
    assert!(cx.debug_bounds("side-chat").is_some(), "the side chat still shows");
}

/// `View live output` in a side chat opens the list under its own line: its
/// Thread's Background tab lists the Thread's work alone.
#[gpui::test]
fn live_output_in_a_side_chat_opens_under_its_own_line(cx: &mut TestAppContext) {
    let (view, fake, cx) = answered("side-chat-live-output", cx);
    let owner = owner(&view, cx);
    let (pane, _) = answered_aside(&view, &fake, "Running it.", cx);
    super::background_work::launch_command_in(&fake, 1, "call", "npm run dev", "Start the server");
    super::background_work::running_in(&fake, 1, &[("task:call", "Start the server")]);
    tick(cx);
    let transcript = view.read_with(cx, |view, cx| view.panes[pane].read(cx).transcript()).unwrap();
    for _ in 0..2 {
        transcript.update(cx, |_, cx| cx.emit(ferrite_pane::transcript::TranscriptEvent::OpenBackground));
        tick(cx);
        let chat = cx.debug_bounds("side-chat").expect("the side chat still shows");
        assert!(chat.contains(&bounds(cx, "background-tree-command".into()).center()), "its command and output");
    }
    assert!(!panel_tabs(&view, owner, cx).0.contains(&SurfaceId::Background));
}

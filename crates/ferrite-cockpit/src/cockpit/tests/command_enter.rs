//! ⌘⏎ down the list: it answers one Thread and shows the next, and nothing
//! it shows is sent or answered unread.
use super::*;
use super::nav_order::streaming;
use super::sends::fail_start;
use ferrite_core::provider::ProviderChoice;

/// A window on `count` Threads with the app's keys, on the first the
/// sidebar lists: the window, its Fake, and the list's order.
fn list<'a>(
    name: &str,
    count: usize,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, Fake, Vec<ThreadKey>, &'a mut gpui::VisualTestContext) {
    let (core, fake) = cockpit(name, count);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let order = view.read_with(cx, |view, cx| view.thread_order(cx));
    view.update(cx, |view, cx| view.focus_thread(order[0], cx));
    tick(cx);
    (view, fake, order, cx)
}

fn shown(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<ThreadKey> {
    view.read_with(cx, |view, cx| view.focused_thread(cx))
}

/// The words on the shown Pane's line.
fn line(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).composer.read(cx).text().to_string())
}

/// Why the shown draft did not start.
fn why(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        let pane = view.panes[view.focused(cx)].read(cx);
        pane.draft().expect("a draft").error.as_ref().map(|why| why.to_string())
    })
}

/// `event` from the agent of `thread`.
fn hear(view: &Entity<CockpitView>, fake: &Fake, thread: ThreadKey, event: SessionEvent, cx: &mut gpui::VisualTestContext) {
    let at = view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).threads().iter().position(|open| *open == thread).unwrap()
    });
    fake.streams.borrow()[at].send(event).unwrap();
    tick(cx);
}

/// Long enough to have read what a jump showed.
fn look(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
}

/// The keyboard repeats a key held down.
fn repeat(keys: &str, cx: &mut gpui::VisualTestContext) {
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse(keys).unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    tick(cx);
}

/// The next Thread waits on a request: neither a second ⌘⏎, nor ⏎, nor the
/// key held down allows it, and a press after a look does.
#[gpui::test]
fn a_request_the_key_lands_on_is_not_allowed_unread(cx: &mut TestAppContext) {
    let (view, fake, order, cx) = list("reply-next-request", 2, cx);
    hear(&view, &fake, order[1], decision("perm-1"), cx);
    view.update(cx, |view, cx| view.focus_thread(order[0], cx));
    tick(cx);

    cx.simulate_input("answer");
    cx.simulate_keystrokes("cmd-enter cmd-enter enter 1");
    tick(cx);
    assert_eq!(*fake.sent.borrow(), ["answer"]);
    assert_eq!(shown(&view, cx), Some(order[1]));
    assert!(fake.answered.borrow().is_empty(), "nobody has read it");
    assert_eq!(line(&view, cx), "1", "a digit typed there is a digit");
    cx.simulate_keystrokes("backspace");

    look(cx);
    repeat("cmd-enter", cx);
    repeat("enter", cx);
    assert!(fake.answered.borrow().is_empty(), "a key held down answers nothing");

    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(fake.answered.borrow().len(), 1);
}

/// A request that comes in after the jump is as unread as one that waited.
#[gpui::test]
fn a_request_that_arrives_after_the_jump_is_not_allowed_unread(cx: &mut TestAppContext) {
    let (view, fake, order, cx) = list("reply-next-late", 2, cx);
    cx.simulate_input("answer");
    cx.simulate_keystrokes("cmd-enter");
    look(cx);
    hear(&view, &fake, order[1], decision("perm-1"), cx);
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert!(fake.answered.borrow().is_empty());

    look(cx);
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(fake.answered.borrow().len(), 1);
}

/// Half-written words in the next Thread stay on its line until it was
/// looked at, and then go at the first press.
#[gpui::test]
fn words_the_key_lands_on_are_not_sent_unread(cx: &mut TestAppContext) {
    let (view, fake, order, cx) = list("reply-next-words", 3, cx);
    view.update(cx, |view, cx| view.focus_thread(order[1], cx));
    tick(cx);
    cx.simulate_input("half");
    view.update(cx, |view, cx| view.focus_thread(order[0], cx));
    tick(cx);

    cx.simulate_input("answer");
    cx.simulate_keystrokes("cmd-enter cmd-enter enter");
    look(cx);
    repeat("cmd-enter", cx);
    repeat("enter", cx);
    assert_eq!(*fake.sent.borrow(), ["answer"]);
    assert_eq!((shown(&view, cx), line(&view, cx)), (Some(order[1]), "half".into()));

    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(*fake.sent.borrow(), ["answer", "half"]);
    assert_eq!(shown(&view, cx), Some(order[2]));

    cx.simulate_input("ok");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(*fake.sent.borrow(), ["answer", "half", "ok"], "words typed there wait for nothing");
}

/// A working Thread takes no reply, so the key passes it with its shelf
/// open too.
#[gpui::test]
fn a_working_thread_is_passed_with_its_shelf_open(cx: &mut TestAppContext) {
    let (view, fake, order, cx) = list("reply-next-working", 3, cx);
    hear(&view, &fake, order[1], streaming(), cx);
    view.update(cx, |view, cx| view.set_shelf_open(ferrite_nav::Shelf::Working, true, cx));
    look(cx);
    view.update(cx, |view, cx| view.focus_thread(order[2], cx));
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.thread_order(cx)),
        [order[0], order[2], order[1]],
        "the working one is listed last"
    );
    cx.simulate_input("answer");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(shown(&view, cx), Some(order[0]));
}

/// A start that fails behind a fresh draft keeps its words and its reason.
/// The next ⌘⏎ leads to another fresh one, and ⌘N walks every draft, so no
/// words are out of reach.
#[gpui::test]
fn a_failed_start_and_the_words_beside_it_stay_in_reach(cx: &mut TestAppContext) {
    let (view, fake, _, cx) = list("reply-next-failed", 1, cx);
    let (gate, held) = ferrite_core::doorbell::channel();
    *fake.start_gate.borrow_mut() = Some(held);
    cx.simulate_keystrokes("cmd-n");
    cx.simulate_input("first");
    cx.simulate_keystrokes("cmd-enter");
    fail_start(&gate, "no git here", cx);
    settles(cx);
    assert_eq!((line(&view, cx), why(&view, cx)), (String::new(), None), "a fresh draft");

    cx.simulate_input("second");
    cx.simulate_keystrokes("cmd-enter");
    settles(cx);
    assert_eq!(*fake.sent.borrow(), ["second"]);
    assert_eq!((line(&view, cx), why(&view, cx)), (String::new(), None), "a fresh draft again");

    cx.simulate_input("third");
    let notice = cx.debug_bounds("notification-card").expect("the notice stays").center();
    cx.simulate_click(notice, gpui::Modifiers::default());
    settles(cx);
    assert_eq!(line(&view, cx), "first");
    let reason = why(&view, cx);
    assert!(reason.as_ref().is_some_and(|why| why.contains("no git here")), "{reason:?}");

    cx.simulate_keystrokes("cmd-n");
    tick(cx);
    assert_eq!(line(&view, cx), "third");
    cx.simulate_keystrokes("cmd-n");
    tick(cx);
    assert_eq!((line(&view, cx), why(&view, cx)), ("first".into(), reason));
}

/// The draft after a start is set as the started one was, but for the
/// worktree that one took.
#[gpui::test]
fn the_draft_after_a_start_keeps_its_choices(cx: &mut TestAppContext) {
    let (view, _, _, cx) = list("reply-next-choices", 1, cx);
    let base = scratch("reply-next-choices-repo");
    let repo = repo_with_worktree_and_branches(&base);
    view.update(cx, |view, cx| view.aim_launch(&repo, cx));
    let project = view.read_with(cx, |view, _| view.launch.project().unwrap());
    view.update(cx, |view, cx| view.open_draft_in_project(project, cx));
    view.update(cx, |view, cx| {
        view.update_focused_draft(cx, |draft| {
            let model = ProviderChoice { provider: Provider::Claude, model: Some("sonnet".into()) };
            draft.binding.choose_provider(model, &[]);
            draft.binding.choose_effort(Some("high".into()));
            draft.binding.choose_permission_mode(Some("plan".into()));
            draft.binding.choose_target(DraftTarget::Existing {
                branch: "feature/wt".into(),
                path: base.join("wt-feature"),
            });
        });
    });
    tick(cx);
    cx.simulate_input("first");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    view.read_with(cx, |view, cx| {
        let pane = view.panes[view.focused(cx)].read(cx);
        let draft = &pane.draft().expect("a fresh draft");
        assert_eq!((pane.composer.read(cx).text(), &draft.error), ("", &None));
        let draft = &draft.binding;
        assert_eq!(draft.project(), project);
        assert_eq!(draft.provider().model.as_deref(), Some("sonnet"));
        assert_eq!((draft.effort(), draft.permission_mode()), (Some("high"), Some("plan")));
        assert_eq!(*draft.target(), DraftTarget::Main);
    });
}

/// ⌘⏎ at rest answers the list down: it sends and shows the next open
/// Thread, passing a snoozed one, and moves nowhere when nothing was sent.
/// In a new Thread's draft it starts that one behind a fresh draft.
#[gpui::test]
fn command_enter_at_rest_sends_and_goes_on(cx: &mut TestAppContext) {
    let (view, fake, order, cx) = list("reply-next", 3, cx);
    view.update(cx, |view, cx| {
        view.focus_thread(order[0], cx);
        let later = ferrite_core::clock::system_time() + Duration::from_secs(3600);
        view.snooze_thread(order[1], Some(later), cx);
    });
    tick(cx);

    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(shown(&view, cx), Some(order[0]), "an empty line sends nothing, so it stays");
    cx.simulate_input("answer");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(*fake.sent.borrow(), ["answer"]);
    assert_eq!(shown(&view, cx), Some(order[2]), "past the snoozed one");

    view.update(cx, |view, cx| view.open_draft(DraftTarget::Main, cx));
    tick(cx);
    let first = view.read_with(cx, |view, cx| view.panes[view.focused(cx)].identity);
    cx.simulate_input("a new thing");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(fake.sent.borrow().last().map(String::as_str), Some("a new thing"));
    view.read_with(cx, |view, cx| {
        let pane = &view.panes[view.focused(cx)];
        assert!(pane.identity.draft().is_some() && pane.identity != first, "a fresh draft");
        assert!(pane.read(cx).composer.read(cx).is_empty());
        assert_eq!(view.cockpit.read(cx).threads().len(), 4, "the first one started");
    });
}

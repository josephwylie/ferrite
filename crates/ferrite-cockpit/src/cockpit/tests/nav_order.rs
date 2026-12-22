//! Where a Thread sits in the nav, and what it says there: a Thread works
//! while its turn or any background work runs, and sits on the Working
//! shelf; truly done, it goes to the top of the list. Nothing else moves
//! a row.
use super::*;
use ferrite_core::progress::{ProgressEvent, TaskStatus};

fn shell(status: TaskStatus) -> SessionEvent {
    SessionEvent::Progress {
        event: ProgressEvent::Background {
            id: "shell".into(),
            label: "sleep 120".into(),
            status,
            detail: String::new(),
        },
    }
}

fn turn_ended() -> SessionEvent {
    SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    }
}

fn streaming() -> SessionEvent {
    SessionEvent::TextDelta {
        text: "working".into(),
    }
}

fn ids(rows: &[nav::ThreadRow]) -> Vec<ThreadKey> {
    rows.iter().map(|row| row.key).collect()
}

/// A shell that outlives Main's turn keeps the Thread working: on the
/// Working shelf, never `done`, no Notice. When it exits the Thread is
/// done and comes back at the top of the list, the others where they were.
#[gpui::test]
fn a_thread_whose_shell_outlives_its_turn_works_until_the_shell_ends(cx: &mut TestAppContext) {
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let (core, fake) = cockpit("nav-shell-outlives-turn", 3);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let before = view.read_with(cx, |view, cx| ids(&view.nav_state(cx).active));
    let last = *before.last().unwrap();
    let send = |event: SessionEvent| {
        let at = threads.iter().position(|thread| *thread == last).unwrap();
        fake.streams.borrow()[at].send(event).unwrap();
    };
    send(streaming());
    tick(cx);
    send(shell(TaskStatus::Working));
    send(turn_ended());
    tick(cx);
    clock.advance(Duration::from_secs(60));
    cx.executor().advance_clock(PUMP_FALLBACK);
    tick(cx);
    view.read_with(cx, |view, cx| {
        let state = view.nav_state(cx);
        assert_eq!(ids(&state.working), vec![last], "its shell still runs");
        assert_eq!(
            state.working[0].status.attention(),
            ferrite_core::Attention::Working,
            "never done while its shell runs"
        );
        assert!(
            !view
                .cockpit
                .read(cx)
                .notifications(last.machine())
                .notices()
                .any(|notice| notice.thread == last.thread()),
            "a running shell is no finish"
        );
    });
    send(shell(TaskStatus::Completed));
    tick(cx);
    clock.advance(Duration::from_secs(4));
    // The in-process Engine reads the time as the pump runs, which an idle
    // window's fallback does (ADR 0041).
    cx.executor().advance_clock(PUMP_FALLBACK);
    tick(cx);
    view.read_with(cx, |view, cx| {
        let state = view.nav_state(cx);
        assert!(state.working.is_empty());
        let mut expected = vec![last];
        expected.extend(&before[..before.len() - 1]);
        assert_eq!(
            ids(&state.active),
            expected,
            "done goes to the top; the others keep their places"
        );
        assert!(view
            .cockpit
            .read(cx)
            .notifications(last.machine())
            .notices()
            .any(|notice| notice.thread == last.thread()));
    });
}

/// The Working shelf keeps the newest send first: a Thread whose turn
/// ends while its shell runs is still working and keeps its place.
#[gpui::test]
fn a_working_row_keeps_its_place_when_its_turn_hands_over_to_a_shell(cx: &mut TestAppContext) {
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let (core, fake) = cockpit("nav-working-holds-still", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let send = |at: usize, event: SessionEvent| fake.streams.borrow()[at].send(event).unwrap();
    send(0, streaming());
    tick(cx);
    clock.advance(Duration::from_secs(5));
    send(1, streaming());
    tick(cx);
    let working = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| ids(&view.nav_state(cx).working))
    };
    assert_eq!(working(cx), vec![threads[1], threads[0]], "newest send first");
    send(1, shell(TaskStatus::Working));
    send(1, turn_ended());
    tick(cx);
    assert_eq!(
        working(cx),
        vec![threads[1], threads[0]],
        "its work goes on, so its row stays"
    );
}

/// A window that starts watching a Thread while its shell runs (it opens,
/// or the work began between two of its frames) is told the shell runs:
/// the Thread is working there too.
#[gpui::test]
fn a_window_that_starts_watching_mid_shell_sees_the_thread_working(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("nav-watch-mid-shell", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    for event in [streaming(), shell(TaskStatus::Working), turn_ended()] {
        fake.streams.borrow()[1].send(event).unwrap();
    }
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cockpit.read(cx).thread(threads[1]).unwrap().background_work());
        assert_eq!(ids(&view.nav_state(cx).working), vec![threads[1]]);
    });
}

/// A window that starts watching a Thread while its background Subagent
/// runs is told the Subagent runs: the Thread is working there too, and
/// done at the top of the list once the Subagent ends.
#[gpui::test]
fn a_window_that_starts_watching_mid_subagent_sees_the_thread_working(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};
    let (core, fake) = cockpit("nav-watch-mid-subagent", 2);
    let threads = core.threads();
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    let key = AgentKey::new(Provider::Claude, "ui-fixture", "toolu_bg");
    let mut info = AgentInfo::new(key.clone());
    info.name = Some("sleep 170".into());
    info.parent = Some(Subject::Main);
    let events = [
        streaming(),
        SessionEvent::Activity(ActivityEvent::Discovered(info)),
        SessionEvent::Activity(ActivityEvent::Status {
            key: key.clone(),
            state: AgentStatus::Working,
        }),
        turn_ended(),
    ];
    for event in events {
        fake.streams.borrow()[1].send(event).unwrap();
    }
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cockpit.read(cx).thread(threads[1]).unwrap().background_work());
        let state = view.nav_state(cx);
        assert_eq!(ids(&state.working), vec![threads[1]]);
        assert_eq!(
            state.working[0].status.attention(),
            ferrite_core::Attention::Working,
            "never done while its Subagent runs"
        );
    });
    fake.streams.borrow()[1]
        .send(SessionEvent::Activity(ActivityEvent::Status {
            key,
            state: AgentStatus::Idle,
        }))
        .unwrap();
    tick(cx);
    view.read_with(cx, |view, cx| {
        let state = view.nav_state(cx);
        assert!(state.working.is_empty());
        assert_eq!(state.active[0].key.thread(), threads[1].thread(), "done goes to the top");
    });
}

/// ⌘⏎ at rest answers the list down: it sends and shows the next open
/// Thread, passing a snoozed one, and moves nowhere when nothing was sent.
/// In a new Thread's draft it starts that one behind a fresh draft.
#[gpui::test]
fn command_enter_at_rest_sends_and_goes_on(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("reply-next", 3);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    tick(cx);
    let shown = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, cx| view.focused_thread(cx));
    let order = view.read_with(cx, |view, cx| view.thread_order(cx));
    view.update(cx, |view, cx| {
        view.focus_thread(order[0], cx);
        let later = ferrite_core::clock::system_time() + Duration::from_secs(3600);
        view.snooze_thread(order[1], Some(later), cx);
    });
    tick(cx);

    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(shown(cx), Some(order[0]), "an empty line sends nothing, so it stays");
    cx.simulate_input("answer");
    cx.simulate_keystrokes("cmd-enter");
    tick(cx);
    assert_eq!(*fake.sent.borrow(), ["answer"]);
    assert_eq!(shown(cx), Some(order[2]), "past the snoozed one");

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

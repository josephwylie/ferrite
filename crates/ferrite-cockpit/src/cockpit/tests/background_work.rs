use super::*;
use ferrite_core::progress::{BackgroundTask, ProgressEvent, TaskStatus};

fn running(fake: &Fake, tasks: &[(&str, &str)]) {
    running_in(fake, 0, tasks);
}

fn running_in(fake: &Fake, thread: usize, tasks: &[(&str, &str)]) {
    fake.streams.borrow()[thread]
        .send(SessionEvent::Progress {
            event: ProgressEvent::BackgroundSnapshot {
                tasks: tasks
                    .iter()
                    .map(|(id, label)| BackgroundTask {
                        id: (*id).into(),
                        label: (*label).into(),
                        detail: "local_bash".into(),
                        status: TaskStatus::Working,
                    })
                    .collect(),
            },
        })
        .unwrap();
}

/// ADR 0038: running background work is the transcript's last line, above
/// the Composer, and goes when the work does.
#[gpui::test]
fn background_work_is_the_transcripts_last_line(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-line", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    assert!(debug_bounds(cx, "background-work-line".into()).is_none());
    running(&fake, &[("task:1", "cargo test --workspace")]);
    tick(cx);
    assert!(debug_bounds(cx, "background-work-line".into()).is_some());
    assert!(debug_bounds(cx, "background-details".into()).is_some());
    assert!(
        debug_bounds(cx, "background-work-detail".into()).is_none(),
        "one task names itself in the title and has no description"
    );
    running(&fake, &[]);
    tick(cx);
    assert!(debug_bounds(cx, "background-work-line".into()).is_none());
}

fn press_details(cx: &mut gpui::VisualTestContext) {
    let details = bounds(cx, "background-details".into());
    cx.simulate_click(details.center(), gpui::Modifiers::none());
    tick(cx);
}

fn drawn(cx: &mut gpui::VisualTestContext, selector: &str) -> String {
    cx.update(|window, _| window.debug_text(selector)).unwrap_or_default().join(" ")
}

/// `Details` lists the work under the line, a branch each, and turns to
/// `Hide`, which shuts it. A list whose work has all ended goes with its
/// line, and the next work's line starts shut.
#[gpui::test]
fn details_lists_the_work_under_the_line_until_hide(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-tree", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let long = format!("cargo test {}", "--package ferrite ".repeat(12));
    running(&fake, &[("task:1", &long), ("task:2", "npm run dev")]);
    tick(cx);
    assert!(debug_bounds(cx, "background-tree".into()).is_none());
    let title = drawn(cx, "background-work-title");
    assert!(title.ends_with("2 commands"), "the labels give way first: {title}");
    assert!(
        debug_bounds(cx, "background-work-detail".into()).is_some(),
        "several tasks list their labels after the title"
    );
    assert_eq!(drawn(cx, "background-details"), "Details");
    press_details(cx);
    assert!(!view.read_with(cx, |view, cx| view.sheet_up(cx)), "nothing covers the window");
    assert_eq!(drawn(cx, "background-details"), "Hide");
    assert!(debug_bounds(cx, "background-work-detail".into()).is_none(), "the list has the labels");
    let line = bounds(cx, "background-work-line".into());
    let first = bounds(cx, "background-tree-task:1".into());
    let second = bounds(cx, "background-tree-task:2".into());
    assert!(first.top() >= line.bottom(), "the list is under its line");
    assert_eq!(second.top(), first.bottom(), "the branches join");
    assert!(drawn(cx, "background-tree-task:1").contains("cargo test"));

    press_details(cx);
    assert!(debug_bounds(cx, "background-tree".into()).is_none());

    press_details(cx);
    running(&fake, &[]);
    tick(cx);
    assert!(debug_bounds(cx, "background-tree".into()).is_none());
    running(&fake, &[("task:3", "cargo test")]);
    tick(cx);
    assert_eq!(drawn(cx, "background-details"), "Details", "the next line starts shut");
}

/// Launch `command` into the background as `call`, the provider's task
/// `task:<call>`.
fn launch_command(fake: &Fake, call: &str, command: &str, title: &str) {
    launch_command_in(fake, 0, call, command, title);
}

fn launch_command_in(fake: &Fake, thread: usize, call: &str, command: &str, title: &str) {
    let send = |event: SessionEvent| fake.streams.borrow()[thread].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: call.into(),
        name: "Bash".into(),
        input: serde_json::json!({"command": command, "description": title}),
    });
    send(SessionEvent::ToolCompleted {
        id: call.into(),
        output: "Command running in background with ID: b1.".into(),
        is_error: false,
        result: ferrite_core::ToolResult::Background { task: format!("task:{call}") },
    });
}

fn end_turn(fake: &Fake) {
    fake.streams.borrow()[0]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
}

/// A command's branch holds what it ran and prints as the command does; the
/// commands stand in the order they started, whatever the provider's.
#[gpui::test]
fn a_commands_branch_shows_its_command_and_live_output(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-tree-command", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    launch_command(&fake, "call", "cargo test --workspace", "Run the tests");
    launch_command(&fake, "later", "npm run dev", "Start the server");
    end_turn(&fake);
    running(&fake, &[("task:later", "Start the server"), ("task:call", "Run the tests")]);
    tick(cx);
    press_details(cx);
    let (first, second) = (bounds(cx, "background-tree-call".into()), bounds(cx, "background-tree-later".into()));
    assert!(first.top() < second.top(), "as started");
    let branch = drawn(cx, "background-tree-call");
    assert!(branch.contains("Run the tests") && branch.contains("cargo test --workspace"), "{branch}");
    fake.streams.borrow()[0]
        .send(SessionEvent::ToolOutputDelta { id: "call".into(), text: "running 3 tests\n".into() })
        .unwrap();
    tick(cx);
    assert!(drawn(cx, "background-tree-call").contains("running 3 tests"));
}

/// One Claude subagent goes by three names (its `Agent` call, its task and
/// its agent id, joined by aliases): the line counts the agent once.
#[gpui::test]
fn one_running_subagent_is_waited_on_once(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject, TranscriptCoverage};
    let (core, fake) = cockpit("background-one-subagent", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let key = |native: &str| AgentKey::new(Provider::Claude, "ui-fixture", native);
    let emit = |event: ActivityEvent| {
        fake.streams.borrow()[0].send(SessionEvent::Activity(event)).unwrap();
    };
    let mut info = AgentInfo::new(key("toolu_count"));
    info.name = Some("Count .txt files in directory".into());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    emit(ActivityEvent::Discovered(info));
    emit(ActivityEvent::Status {
        key: key("toolu_count"),
        state: AgentStatus::Working,
    });
    for alias in ["task:t1", "agent:a1"] {
        emit(ActivityEvent::Alias {
            from: key(alias),
            to: key("toolu_count"),
        });
    }
    tick(cx);
    assert_eq!(
        view.read_with(cx, |view, cx| view.background_work_title(0, cx)).as_deref(),
        Some("Waiting on a subagent")
    );
    assert!(debug_bounds(cx, "background-work-line".into()).is_some());
}

/// A refused `Stop` clears its `Stopping...`, says why beside the line,
/// and the same button retries it.
#[gpui::test]
fn a_refused_background_stop_offers_retry(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-refused", 1);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    *fake.fail_control.borrow_mut() = true;
    let stop = bounds(cx, "background-stop-all".into());
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_none(), "nothing is pending");
    assert!(debug_bounds(cx, "background-stop-refused".into()).is_some(), "it says why");
    *fake.fail_control.borrow_mut() = false;
    let retry = bounds(cx, "background-stop-all".into());
    cx.simulate_click(retry.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(
        *fake.controls.borrow(),
        [ferrite_core::SessionControl::StopTask { id: "task:1".into() }]
    );
    assert!(debug_bounds(cx, "background-stopping".into()).is_some());
    assert!(debug_bounds(cx, "background-stop-refused".into()).is_none());
}

fn refuse_stop_later(fake: &Fake, id: &str) {
    fake.streams.borrow()[0]
        .send(SessionEvent::ControlRefused {
            control: ferrite_core::SessionControl::StopTask { id: id.into() },
            message: "no such task".into(),
        })
        .unwrap();
}

/// Claude answers a `stop_task` after it was accepted: the refusal comes as
/// an event naming the control, and the line gets its reason and `Retry`;
/// a retry waits again, and the next refusal reads as its own.
#[gpui::test]
fn a_stop_the_provider_refuses_later_offers_retry(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-late", 1);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    let stop = bounds(cx, "background-stop-all".into());
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_some());
    refuse_stop_later(&fake, "task:1");
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_none(), "nothing is pending");
    assert!(debug_bounds(cx, "background-stop-refused".into()).is_some(), "it says why");
    let retry = bounds(cx, "background-stop-all".into());
    cx.simulate_click(retry.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_some(), "the retry waits again");
    assert!(debug_bounds(cx, "background-stop-refused".into()).is_none());
    refuse_stop_later(&fake, "task:1");
    tick(cx);
    assert!(debug_bounds(cx, "background-stop-refused".into()).is_some(), "its refusal is its own");
}

/// A provider that never answers leaves the task running: past the wait
/// the line stops saying `Stopping...` and offers `Retry`.
#[gpui::test]
fn a_stop_the_provider_never_settles_offers_retry(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-silent", 1);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    let stop = bounds(cx, "background-stop-all".into());
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_some());
    cx.executor().advance_clock(super::super::background_work::STOP_SETTLES_WITHIN);
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_none());
    assert!(debug_bounds(cx, "background-stop-refused".into()).is_some(), "it says why");
    assert!(debug_bounds(cx, "background-stop-all".into()).is_some(), "Retry is offered");
}

fn press_stop(cx: &mut gpui::VisualTestContext) {
    let stop = bounds(cx, "background-stop-all".into());
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
}

fn reason(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| view.background_stop_reason(0, "task:1", cx))
}

/// A provider's refusal is the reason the line gives, even when the wait
/// for an answer runs out after it.
#[gpui::test]
fn the_wait_running_out_keeps_the_providers_reason(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-reason-kept", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    press_stop(cx);
    refuse_stop_later(&fake, "task:1");
    tick(cx);
    cx.executor().advance_clock(super::super::background_work::STOP_SETTLES_WITHIN);
    tick(cx);
    assert_eq!(reason(&view, cx).as_deref(), Some("no such task"));
}

/// A Retry owns its own wait: the first press's timer cannot cut it short.
#[gpui::test]
fn an_earlier_stops_timer_does_not_cut_a_retry_short(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-stale-timer", 1);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    *fake.fail_control.borrow_mut() = true;
    press_stop(cx);
    cx.executor().advance_clock(super::super::background_work::STOP_SETTLES_WITHIN / 2 + std::time::Duration::from_secs(1));
    *fake.fail_control.borrow_mut() = false;
    press_stop(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_some());
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    tick(cx);
    assert!(
        debug_bounds(cx, "background-stopping".into()).is_some(),
        "the retry has had 5 of its 10 seconds"
    );
}

/// A refusal that comes after the wait ran out answers the stop that
/// timed out, not the Retry sent since.
#[gpui::test]
fn a_late_refusal_is_not_blamed_on_the_retry(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-late-blame", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    press_stop(cx);
    cx.executor().advance_clock(super::super::background_work::STOP_SETTLES_WITHIN);
    tick(cx);
    press_stop(cx);
    refuse_stop_later(&fake, "task:1");
    tick(cx);
    assert!(debug_bounds(cx, "background-stopping".into()).is_some(), "the retry still waits");
    refuse_stop_later(&fake, "task:1");
    tick(cx);
    assert_eq!(reason(&view, cx).as_deref(), Some("no such task"));
}

/// A stop is remembered only while its task runs.
#[gpui::test]
fn a_finished_tasks_stop_is_forgotten(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-pruned", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    press_stop(cx);
    assert_eq!(view.read_with(cx, |view, cx| view.background.read(cx).stops_held()), 1);
    running(&fake, &[]);
    tick(cx);
    assert_eq!(view.read_with(cx, |view, cx| view.background.read(cx).stops_held()), 0);
    running(&fake, &[("task:1", "cargo test")]);
    tick(cx);
    assert!(debug_bounds(cx, "background-stop-says-Stop".into()).is_some(), "the line is plain Stop again");
}

/// Main's `Agent` call `call`, in the background or awaited, and the agent
/// it started.
fn launch_agent(fake: &Fake, call: &str, background: bool) -> ferrite_core::activity::AgentKey {
    launch_agent_in(fake, 0, call, background)
}

fn launch_agent_in(
    fake: &Fake,
    thread: usize,
    call: &str,
    background: bool,
) -> ferrite_core::activity::AgentKey {
    let send = |event: SessionEvent| fake.streams.borrow()[thread].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: call.into(),
        name: "Agent".into(),
        input: serde_json::json!({"description": call, "prompt": "Read the docs"}),
    });
    if background {
        send(SessionEvent::ToolCompleted {
            id: call.into(),
            output: "Async agent launched.".into(),
            is_error: false,
            result: ferrite_core::ToolResult::Background { task: format!("agent:{call}") },
        });
    }
    working_agent_in(fake, thread, call, call)
}

fn working_agent(fake: &Fake, native: &str, name: &str) -> ferrite_core::activity::AgentKey {
    working_agent_in(fake, 0, native, name)
}

fn working_agent_in(
    fake: &Fake,
    thread: usize,
    native: &str,
    name: &str,
) -> ferrite_core::activity::AgentKey {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject, TranscriptCoverage};
    let key = AgentKey::new(Provider::Claude, "ui-fixture", native);
    let mut info = AgentInfo::new(key.clone());
    info.name = Some(name.into());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    let stream = &fake.streams.borrow()[thread];
    stream.send(SessionEvent::Activity(ActivityEvent::Discovered(info))).unwrap();
    stream
        .send(SessionEvent::Activity(ActivityEvent::Status {
            key: key.clone(),
            state: AgentStatus::Working,
        }))
        .unwrap();
    key
}

/// A line of agents alone offers T3's plain `Stop`, which ends each of them.
#[gpui::test]
fn stop_on_a_line_of_agents_stops_them(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-agents", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let first = working_agent(&fake, "toolu_a", "Read the docs");
    let second = working_agent(&fake, "toolu_b", "Run the audit");
    tick(cx);
    assert!(debug_bounds(cx, "background-stop-says-Stop".into()).is_some());
    press_stop(cx);
    let mut stopped = fake.stopped.borrow().clone();
    stopped.sort();
    assert_eq!(stopped, [first, second]);
}

/// Commands and agents together: `Stop` ends both.
#[gpui::test]
fn stop_on_commands_and_agents_stops_both(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-all-work", 1);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    let agent = working_agent(&fake, "toolu_a", "Read the docs");
    tick(cx);
    assert!(debug_bounds(cx, "background-stop-says-Stop".into()).is_some());
    press_stop(cx);
    assert_eq!(
        *fake.controls.borrow(),
        [ferrite_core::SessionControl::StopTask { id: "task:1".into() }]
    );
    assert_eq!(*fake.stopped.borrow(), [agent]);
}

/// Where the Session cannot stop commands, the line does not pretend to:
/// its `Stop` ends the agents and says what it leaves running.
#[gpui::test]
fn stop_that_cannot_reach_commands_says_what_it_leaves(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-stop-agents-only-of-both", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    working_agent(&fake, "toolu_a", "Read the docs");
    tick(cx);
    assert!(debug_bounds(cx, "background-stop-says-Stop".into()).is_some());
    assert!(debug_bounds(cx, "background-stop-remains-1 command left running".into()).is_some());
}

/// An agent whose status is not known has nothing to stop: the line stops
/// the command and names the agent it leaves.
#[gpui::test]
fn stop_that_cannot_reach_an_unknown_agent_names_it(cx: &mut TestAppContext) {
    use ferrite_core::activity::{
        ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject, TranscriptCoverage,
    };
    let (core, fake) = cockpit("background-stop-unknown-agent", 1);
    *fake.native_controls.borrow_mut() = true;
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "cargo test")]);
    let key = AgentKey::new(Provider::Claude, "ui-fixture", "toolu_a");
    let mut info = AgentInfo::new(key.clone());
    info.name = Some("Read the docs".into());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    let stream = &fake.streams.borrow()[0];
    stream.send(SessionEvent::Activity(ActivityEvent::Discovered(info))).unwrap();
    stream
        .send(SessionEvent::Activity(ActivityEvent::Status { key, state: AgentStatus::Unknown }))
        .unwrap();
    tick(cx);
    assert!(debug_bounds(cx, "background-stop-says-Stop".into()).is_some());
    assert!(debug_bounds(cx, "background-stop-remains-1 agent left running".into()).is_some());
}

fn open_background_tab(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    cx.simulate_resize(gpui::size(px(1400.), px(800.)));
    view.update(cx, |view, cx| {
        let thread = view.focused_thread(cx).unwrap();
        view.open_background(thread, cx);
    });
    tick(cx);
}

/// The line, its tree and the Background tab count the same work: an
/// agent the Thread waits on is in all three.
#[gpui::test]
fn an_agent_waited_on_is_in_the_line_the_tree_and_the_tab(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-inventory-agent", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    working_agent(&fake, "toolu_a", "Read the docs");
    tick(cx);
    open_background_tab(&view, cx);
    assert!(debug_bounds(cx, "background-work-line".into()).is_some());
    assert!(debug_bounds(cx, "background-running-0".into()).is_some(), "the tab lists it");
    press_details(cx);
    assert!(debug_bounds(cx, "background-tree-open-toolu_a".into()).is_some(), "the tree lists it");
}

/// A press on an agent's row in the Background tab, and on its branch under
/// the line, give the Pane that agent's full chat. The tree is still open
/// on the way back.
#[gpui::test]
fn opening_a_background_agent_shows_its_full_chat(cx: &mut TestAppContext) {
    use ferrite_core::activity::Subject;
    let (core, fake) = cockpit("background-open-agent", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let key = working_agent(&fake, "toolu_a", "Read the docs");
    tick(cx);
    open_background_tab(&view, cx);
    let row = bounds(cx, "background-running-0".into());
    cx.simulate_click(row.center(), gpui::Modifiers::none());
    tick(cx);
    let selected = |view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.panes[0].read(cx).selected.clone())
    };
    assert_eq!(selected(&view, cx), Subject::Subagent(key.clone()), "the tab's row");

    cx.update(|window, app| {
        view.update(app, |view, cx| view.select_subject(view.panes[0].thread().unwrap(), Subject::Main, window, cx))
    });
    tick(cx);
    press_details(cx);
    let open = bounds(cx, "background-tree-open-toolu_a".into());
    cx.simulate_click(open.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(selected(&view, cx), Subject::Subagent(key), "its branch");
    cx.update(|window, app| {
        view.update(app, |view, cx| view.select_subject(view.panes[0].thread().unwrap(), Subject::Main, window, cx))
    });
    tick(cx);
    assert!(debug_bounds(cx, "background-tree".into()).is_some());
}

/// While Main's turn runs its agents are rows of the transcript, so the line
/// stays away, but the Background tab keeps listing them.
#[gpui::test]
fn an_agent_is_in_the_tab_while_main_is_busy(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-inventory-busy", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    launch_agent(&fake, "toolu_bg", true);
    launch_agent(&fake, "toolu_fg", false);
    tick(cx);
    assert!(view.read_with(cx, |view, cx| {
        view.cockpit.read(cx).thread(view.panes[0].thread().unwrap()).unwrap().busy()
    }));
    open_background_tab(&view, cx);
    assert!(debug_bounds(cx, "background-work-line".into()).is_none(), "the rows show it");
    assert!(debug_bounds(cx, "background-running-0".into()).is_some(), "the tab lists it");
    assert!(
        debug_bounds(cx, "background-running-1".into()).is_none(),
        "the agent Main waits on is not background work"
    );
}

/// A command only a progress snapshot knows of is in the tab as well.
#[gpui::test]
fn a_command_known_only_from_a_snapshot_is_in_the_tab(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-inventory-command", 1);
    *fake.native_controls.borrow_mut() = true;
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    running(&fake, &[("task:1", "npm run dev")]);
    tick(cx);
    open_background_tab(&view, cx);
    let row = bounds(cx, "background-running-0".into());
    cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    tick(cx);
    let stop = bounds(cx, "background-stop-task:1".into());
    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    tick(cx);
    assert_eq!(
        *fake.controls.borrow(),
        [ferrite_core::SessionControl::StopTask { id: "task:1".into() }]
    );
    assert!(debug_bounds(cx, "background-stopping".into()).is_some(), "the line says so too");
}

/// The line's clock lays out again as its reading widens, `9s` to `10s`,
/// so it never runs into `Details`.
#[gpui::test]
fn the_lines_clock_widens_clear_of_details(cx: &mut TestAppContext) {
    ferrite_ui::motion::testing::drive();
    let held = hold_wall_clock();
    let (core, fake) = cockpit("background-clock-width", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let send = |event: SessionEvent| fake.streams.borrow()[0].send(event).unwrap();
    send(SessionEvent::ToolStarted {
        id: "toolu_bg".into(),
        name: "Agent".into(),
        input: serde_json::json!({"description": "Read the docs", "prompt": "Read the docs"}),
    });
    send(SessionEvent::ToolCompleted {
        id: "toolu_bg".into(),
        output: "Async agent launched.".into(),
        is_error: false,
        result: ferrite_core::ToolResult::Background { task: "agent:bg".into() },
    });
    send(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    });
    tick(cx);
    let step = |cx: &mut gpui::VisualTestContext, by: u64| {
        held.advance(Duration::from_secs(by));
        cx.executor().advance_clock(Duration::from_secs(by));
        tick(cx);
    };
    step(cx, 9);
    let narrow = bounds(cx, "background-line-clock".into());
    step(cx, 1);
    let wide = bounds(cx, "background-line-clock".into());
    let details = bounds(cx, "background-details".into());
    assert!(wide.size.width > narrow.size.width, "`10s` is laid out wider than `9s`");
    assert!(wide.right() <= details.left(), "the clock stays clear of Details");
}

/// The Background tab says how a command ended once: a failure by its code
/// under what it printed; a command its Session's end cut off by that, as
/// it has no code.
#[gpui::test]
fn a_finished_command_says_once_how_it_ended(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-ended", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let send = |event: SessionEvent| fake.streams.borrow()[0].send(event).unwrap();
    launch_command(&fake, "failed", "echo oops; exit 3", "Fail");
    launch_command(&fake, "cut", "npm run dev", "Start the dev server");
    end_turn(&fake);
    send(SessionEvent::ToolCompleted {
        id: "failed".into(),
        output: "Exit code 3\noops\n".into(),
        is_error: true,
        result: ferrite_core::ToolResult::Command {
            stdout: "oops\n".into(),
            stderr: String::new(),
            exit_code: Some(3),
            duration_ms: None,
        },
    });
    send(SessionEvent::Closed { reason: "the session ended".into() });
    tick(cx);
    open_background_tab(&view, cx);
    let mut opened = |row: &str, says: &str| {
        assert!(drawn(cx, row).contains(says), "{}", drawn(cx, row));
        let press = |cx: &mut gpui::VisualTestContext| {
            let at = bounds(cx, row.to_owned()).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            tick(cx);
        };
        press(cx);
        let output = cx.update(|window, _| window.debug_text("background-output")).unwrap();
        press(cx);
        output
    };
    assert_eq!(
        opened("background-finished-0", "Cut off"),
        ["$ npm run dev", "[cut off when the session ended]"]
    );
    assert_eq!(
        opened("background-finished-1", "Failed"),
        ["$ echo oops; exit 3", "oops", "[exited with code 3]"]
    );
}

/// An open list is the operator's: it stands through Main's turns, every
/// piece of work that still runs keeps its row, and it goes with the last.
#[gpui::test]
fn an_open_list_keeps_its_rows_through_mains_turns(cx: &mut TestAppContext) {
    use ferrite_core::activity::{ActivityEvent, AgentStatus};
    let (core, fake) = cockpit("background-tree-turns", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    let ended = |key: &ferrite_core::activity::AgentKey| {
        let event = ActivityEvent::Status { key: key.clone(), state: AgentStatus::Idle };
        fake.streams.borrow()[0].send(SessionEvent::Activity(event)).unwrap();
    };
    let handed_back = |call: &str| {
        fake.streams.borrow()[0]
            .send(SessionEvent::ToolCompleted {
                id: call.into(),
                output: "Read.".into(),
                is_error: false,
                result: ferrite_core::ToolResult::Opaque,
            })
            .unwrap();
    };
    let first = launch_agent(&fake, "toolu_first", true);
    // Awaited, and still working after the turn that waited on it.
    let outlived = launch_agent(&fake, "toolu_outlived", false);
    let last = launch_agent(&fake, "toolu_last", true);
    end_turn(&fake);
    tick(cx);
    press_details(cx);
    let rows = |cx: &mut gpui::VisualTestContext| {
        ["toolu_first", "toolu_outlived", "toolu_last"]
            .map(|call| debug_bounds(cx, format!("background-tree-{call}")).is_some())
    };
    assert_eq!(rows(cx), [true; 3]);

    fake.streams.borrow()[0].send(SessionEvent::TextDelta { text: "Working on it".into() }).unwrap();
    tick(cx);
    assert_eq!(rows(cx), [true; 3], "Main's turn takes no row");
    assert_eq!(drawn(cx, "background-work-title"), "Running 3 subagents");

    ended(&first);
    handed_back("toolu_first");
    tick(cx);
    assert_eq!(rows(cx), [false, true, true], "only the ended one goes");
    end_turn(&fake);
    tick(cx);
    assert_eq!(rows(cx), [false, true, true]);
    assert_eq!(drawn(cx, "background-details"), "Hide");

    ended(&outlived);
    ended(&last);
    handed_back("toolu_last");
    tick(cx);
    assert!(debug_bounds(cx, "background-work-line".into()).is_none());
}

/// Subagents stand in the order of their calls, as commands do, in the
/// list and in the tab alike.
#[gpui::test]
fn work_stands_in_call_order_subagents_first(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-order", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    launch_command(&fake, "run", "npm run dev", "Start the server");
    launch_agent(&fake, "toolu_z", true);
    launch_agent(&fake, "toolu_a", true);
    end_turn(&fake);
    tick(cx);
    open_background_tab(&view, cx);
    press_details(cx);
    let tops = ["toolu_z", "toolu_a", "run"].map(|call| bounds(cx, format!("background-tree-{call}")).top());
    assert!(tops[0] < tops[1] && tops[1] < tops[2], "{tops:?}");
    for (row, title) in ["toolu_z", "toolu_a", "Start the server"].into_iter().enumerate() {
        let row = drawn(cx, &format!("background-running-{row}"));
        assert!(row.contains(title), "{row}");
    }
}

/// `Details` pressed while calls still arrive opens the list, though the
/// line has moved from under the pointer before the button is let go.
#[gpui::test]
fn details_opens_the_list_while_calls_still_arrive(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("background-details-burst", 1);
    let (_view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    launch_command(&fake, "call-1", "sleep 41", "Job 1");
    launch_command(&fake, "call-2", "sleep 42", "Job 2");
    tick(cx);
    let details = bounds(cx, "background-details".into());
    cx.simulate_mouse_down(details.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    for job in 3..=12 {
        launch_command(&fake, &format!("call-{job}"), "sleep 50", &format!("Job {job}"));
    }
    tick(cx);
    assert!(!bounds(cx, "background-details".into()).contains(&details.center()), "the line moved");
    cx.simulate_mouse_up(details.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    tick(cx);
    assert_eq!(drawn(cx, "background-details"), "Hide");
    assert!(debug_bounds(cx, "background-tree".into()).is_some());
}

/// A window that starts watching a Thread whose background work already
/// runs (it restarted, or was on another Thread) reads it as running since
/// its launch, not as cut off.
#[gpui::test]
fn a_window_that_comes_later_reads_running_work_as_running(cx: &mut TestAppContext) {
    let held = hold_wall_clock();
    let (core, fake) = cockpit("background-late-window", 2);
    let thread = core.threads()[1];
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    launch_command_in(&fake, 1, "call", "sleep 600", "Long bg");
    running_in(&fake, 1, &[("task:call", "Long bg")]);
    launch_agent_in(&fake, 1, "toolu_agent", true);
    fake.streams.borrow()[1]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    tick(cx);
    held.advance(Duration::from_secs(75));
    view.update(cx, |view, cx| view.show_thread(thread, cx));
    tick(cx);
    tick(cx);
    press_details(cx);
    let agent = drawn(cx, "background-tree-toolu_agent");
    assert!(agent.contains("1m 15s"), "{agent}");
    let branch = drawn(cx, "background-tree-call");
    assert!(branch.contains("No output yet") && branch.contains("1m 15s"), "{branch}");
    open_background_tab(&view, cx);
    let row = drawn(cx, "background-running-1");
    assert!(row.contains("Long bg") && row.contains("1m 15s"), "{row}");
    assert!(debug_bounds(cx, "background-finished-0".into()).is_none(), "it has not finished");
}

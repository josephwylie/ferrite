//! Keeping the computer awake while agents work: what counts as work, how
//! long the hold outlasts it, and that one process ever has one hold.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::keep_awake::{Hold, KeepAwake, Standing, GRACE, RETRY};
use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};
use ferrite_core::progress::{ProgressEvent, TaskStatus};

/// The system as the test plays it: the holds that stand, how many were
/// ever asked for, and whether it grants them and keeps to them.
#[derive(Default)]
pub(super) struct System {
    standing: AtomicUsize,
    most: AtomicUsize,
    asked: AtomicUsize,
    refuses: std::sync::atomic::AtomicBool,
    ended: std::sync::atomic::AtomicBool,
    /// A hold asked for is not given yet.
    starts: std::sync::atomic::AtomicBool,
}

struct Held(Arc<System>);

impl Hold for Held {
    fn standing(&mut self) -> Standing {
        match (self.0.ended.load(Ordering::SeqCst), self.0.starts.load(Ordering::SeqCst)) {
            (true, _) => Standing::Over("no logind".into()),
            (false, true) => Standing::Starting,
            (false, false) => Standing::Stands,
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.standing.fetch_sub(1, Ordering::SeqCst);
    }
}

impl System {
    pub(super) fn keeper(self: &Arc<Self>) -> KeepAwake {
        let system = Arc::clone(self);
        KeepAwake::new(Box::new(move || {
            system.asked.fetch_add(1, Ordering::SeqCst);
            if system.refuses.load(Ordering::SeqCst) {
                return Err(io::Error::other("no logind"));
            }
            let standing = system.standing.fetch_add(1, Ordering::SeqCst) + 1;
            system.most.fetch_max(standing, Ordering::SeqCst);
            Ok(Box::new(Held(Arc::clone(&system))))
        }))
    }

    pub(super) fn standing(&self) -> usize {
        self.standing.load(Ordering::SeqCst)
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    pub(super) fn until_standing(&self, count: usize) {
        let deadline = Instant::now() + PATIENCE;
        while self.standing() != count {
            assert!(Instant::now() < deadline, "never {count} holds");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn frozen() -> ferrite_core::clock::ThreadFixture {
    ferrite_core::clock::ThreadFixture::install(chrono::Local::now())
}

#[test]
fn the_hold_outlasts_the_work_by_a_minute_and_bridges_a_gap_shorter() {
    let clock = frozen();
    let system = Arc::new(System::default());
    let mut awake = system.keeper();
    awake.step(false);
    assert_eq!(system.standing(), 0, "nothing works");

    awake.step(true);
    awake.step(false);
    clock.advance(GRACE - Duration::from_secs(1));
    awake.step(false);
    assert_eq!(system.standing(), 1);
    awake.step(true);
    clock.advance(GRACE - Duration::from_secs(1));
    awake.step(false);
    assert_eq!((system.standing(), system.asked()), (1, 1), "the same hold");
    clock.advance(Duration::from_secs(1));
    awake.step(false);
    assert_eq!(system.standing(), 0);
}

#[test]
fn turning_it_off_lets_the_computer_sleep_at_once() {
    let system = Arc::new(System::default());
    let mut awake = system.keeper();
    awake.step(true);
    awake.on = false;
    awake.step(true);
    assert_eq!(system.standing(), 0);
    awake.on = true;
    awake.step(true);
    assert_eq!(system.standing(), 1);
}

#[test]
fn a_refused_or_ended_hold_is_asked_for_again_less_and_less_often() {
    let clock = frozen();
    let system = Arc::new(System::default());
    let mut awake = system.keeper();
    system.refuses.store(true, Ordering::SeqCst);
    awake.step(true);
    awake.step(true);
    assert_eq!(system.asked(), 1);
    clock.advance(RETRY);
    awake.step(true);
    clock.advance(RETRY);
    awake.step(true);
    assert_eq!(system.asked(), 2, "the wait doubled");
    clock.advance(RETRY);
    system.refuses.store(false, Ordering::SeqCst);
    awake.step(true);
    assert_eq!(system.standing(), 1);

    system.ended.store(true, Ordering::SeqCst);
    awake.step(true);
    assert_eq!(system.standing(), 0, "the ended one is not kept");
    system.ended.store(false, Ordering::SeqCst);
    clock.advance(Duration::from_secs(10 * 60));
    awake.step(true);
    assert_eq!(system.standing(), 1);
}

/// A hold that is still starting may never stand: the log says that it does
/// once it does, and why not where it never did.
#[test]
fn the_log_says_the_computer_is_kept_awake_only_once_it_is() {
    let dir = scratch("awake-log");
    ferrite_core::diagnostics::open_server(&dir);
    let logged = |words: &str| {
        let log = std::fs::read_to_string(ferrite_core::diagnostics::logs(&dir).join("server.log"));
        log.unwrap_or_default().contains(words)
    };
    let clock = frozen();
    let system = Arc::new(System::default());
    let mut awake = system.keeper();
    system.starts.store(true, Ordering::SeqCst);
    awake.step(true);
    awake.step(true);
    system.ended.store(true, Ordering::SeqCst);
    awake.step(true);
    assert!(!logged("keeping the computer awake"), "it never was");
    assert!(logged("cannot keep the computer awake: no logind"));

    system.ended.store(false, Ordering::SeqCst);
    clock.advance(RETRY);
    awake.step(true);
    assert!(!logged("keeping the computer awake"), "it is not yet");
    system.starts.store(false, Ordering::SeqCst);
    awake.step(true);
    assert!(logged("keeping the computer awake"));
}

fn turn_ended() -> SessionEvent {
    SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    }
}

#[test]
fn a_turn_is_work_until_it_ends_or_waits_on_the_operator() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, _clock) = at_rest("awake-turn", spawner, &providers);
    assert!(!engine.agents_at_work(), "at rest");
    let _ = engine.send(thread, "go".into());
    assert!(engine.agents_at_work());

    agent.send(decision()).unwrap();
    pump_engine_until(&mut engine, "it waits on the operator", |engine| {
        !engine.agents_at_work()
    });
    let handle = engine.thread(thread).unwrap().activity().decisions()[0]
        .handle
        .clone();
    engine.execute(&allow(thread, &(&handle).into())).unwrap();
    pump_engine_until(&mut engine, "answered, it works on", Engine::agents_at_work);

    agent.send(turn_ended()).unwrap();
    pump_engine_until(&mut engine, "it ended", |engine| !engine.agents_at_work());
}

#[test]
fn a_subagent_that_outlives_its_turn_is_work_and_a_background_shell_is_not() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, _clock) = at_rest("awake-subagent", spawner, &providers);
    let child = AgentKey::new(Provider::Claude, "claude-1", "child");
    let mut info = AgentInfo::new(child.clone());
    info.parent = Some(Subject::Main);
    let status = |state| {
        SessionEvent::Activity(ActivityEvent::Status {
            key: child.clone(),
            state,
        })
    };
    let _ = engine.send(thread, "go".into());
    agent
        .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
        .unwrap();
    agent.send(status(AgentStatus::Working)).unwrap();
    agent
        .send(SessionEvent::Progress {
            event: ProgressEvent::Background {
                id: "shell".into(),
                label: "npm run dev".into(),
                status: TaskStatus::Working,
                detail: String::new(),
            },
        })
        .unwrap();
    agent.send(turn_ended()).unwrap();
    pump_engine_until(&mut engine, "the turn ended", |engine| {
        !engine.thread(thread).unwrap().working()
    });
    assert!(engine.agents_at_work(), "the Subagent works on");

    agent.send(status(AgentStatus::Idle)).unwrap();
    pump_engine_until(&mut engine, "only the shell runs", |engine| {
        !engine.agents_at_work()
    });
    assert!(engine.thread(thread).unwrap().background_work());
}

/// A Decision of a Subagent stops Main's turn only while Main waits for that
/// Subagent: one behind Main asks alone, and the turn is work.
#[test]
fn a_subagents_decision_stops_a_turn_only_in_the_foreground() {
    let (spawner, providers) = spawn();
    let (mut engine, thread, agent, _clock) = at_rest("awake-asks", spawner, &providers);
    let child = AgentKey::new(Provider::Claude, "claude-1", "child");
    let mut info = AgentInfo::new(child.clone());
    info.parent = Some(Subject::Main);
    let started = |id: &str, name: &str| SessionEvent::ToolStarted {
        id: id.into(),
        name: name.into(),
        input: serde_json::json!({}),
    };
    let SessionEvent::DecisionRequested { decision } = decision() else {
        unreachable!()
    };
    let _ = engine.send(thread, "go".into());
    agent.send(started("spawn", "Agent")).unwrap();
    agent
        .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
        .unwrap();
    agent
        .send(SessionEvent::Activity(ActivityEvent::Decision {
            subject: Some(Subject::Subagent(child)),
            decision,
        }))
        .unwrap();
    pump_engine_until(&mut engine, "Main waits for who asks", |engine| {
        engine.decision_pending(thread) && !engine.agents_at_work()
    });

    agent
        .send(SessionEvent::ToolCompleted {
            id: "spawn".into(),
            is_error: false,
            output: String::new(),
            result: ferrite_core::ToolResult::Background {
                task: "child".into(),
            },
        })
        .unwrap();
    pump_engine_until(&mut engine, "it goes on alone", Engine::agents_at_work);
    agent.send(turn_ended()).unwrap();
    // Claude's Session still waits, for the Subagent, with no turn of Main's.
    let state = ferrite_core::RunState::RequiresAction;
    agent.send(SessionEvent::RunState { state }).unwrap();
    pump_engine_until(&mut engine, "only the Subagent waits", |engine| {
        !engine.agents_at_work() && engine.thread(thread).unwrap().working()
    });
    let sent = "0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12";
    let _ = engine.send_as(thread, "meanwhile".into(), Some(sent));
    reads_queued(&agent, sent.into());
    agent.send(started("shell", "Bash")).unwrap();
    pump_engine_until(&mut engine, "the next turn runs", Engine::agents_at_work);
    assert!(engine.decision_pending(thread));
}

/// A Decision waiting beside a command of Main's that runs is work until the
/// command ends. A call sent beside it but not yet said to run is not: the
/// provider keeps it back until the operator answers.
#[test]
fn a_command_running_beside_a_decision_is_work() {
    let child = AgentKey::new(Provider::Claude, "claude-1", "child");
    for (name, waiting, gated, subject) in [
        ("subagents", "Agent", "its-own", Some(Subject::Subagent(child.clone()))),
        ("mains", "Write", "waiting", None),
    ] {
        let (spawner, providers) = spawn();
        let (mut engine, thread, agent, _clock) =
            at_rest(&format!("awake-beside-{name}"), spawner, &providers);
        let mut info = AgentInfo::new(child.clone());
        info.parent = Some(Subject::Main);
        let started = |id: &str, name: &str| SessionEvent::ToolStarted {
            id: id.into(),
            name: name.into(),
            input: serde_json::json!({}),
        };
        let runs = |id: &str| SessionEvent::Progress {
            event: ProgressEvent::Tool {
                id: id.into(),
                message: String::new(),
                elapsed_ms: Some(30_000),
            },
        };
        let SessionEvent::DecisionRequested { mut decision } = decision() else {
            unreachable!()
        };
        decision.tool_use_id = gated.into();
        let _ = engine.send(thread, "go".into());
        agent
            .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
            .unwrap();
        agent.send(started("waiting", waiting)).unwrap();
        agent.send(started("shell", "Bash")).unwrap();
        agent
            .send(SessionEvent::Activity(ActivityEvent::Decision { subject, decision }))
            .unwrap();
        // The call that waits may be timed as well.
        agent.send(runs("waiting")).unwrap();
        pump_engine_until(&mut engine, "nothing is said to run", |engine| {
            engine.decision_pending(thread) && !engine.agents_at_work()
        });

        agent.send(runs("shell")).unwrap();
        pump_engine_until(&mut engine, "the command runs", Engine::agents_at_work);
        agent
            .send(SessionEvent::ToolCompleted {
                id: "shell".into(),
                is_error: false,
                output: String::new(),
                result: ferrite_core::ToolResult::Opaque,
            })
            .unwrap();
        pump_engine_until(&mut engine, "only the Decision is left", |engine| {
            !engine.agents_at_work()
        });
        assert!(engine.decision_pending(thread));
    }
}

/// The Server holds the computer awake through a turn, lets go before its
/// successor holds it, and lets go as it stops.
#[test]
fn a_restart_and_a_stop_leave_no_hold_behind() {
    let system = Arc::new(System::default());
    let holds = |system: &Arc<System>| -> Configure {
        let system = Arc::clone(system);
        Box::new(move |server: &mut Server| server.keep_awake = system.keeper())
    };
    let dir = scratch("awake-restart");
    let harness = serve_configured(dir.clone(), None, Tuning::default(), holds(&system));
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    window.watch(thread, None);
    window.command(
        2,
        Op::Send {
            thread,
            text: "go".into(),
            prompt_id: None,
        },
    );
    system.until_standing(1);

    window.command(3, Op::Restart { when: When::Now });
    let restart::Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    restart::until_let_go(&mut window);
    assert_eq!(harness.server.join().unwrap(), 0);
    assert_eq!(system.standing(), 0);

    let next = dir.join("next");
    std::fs::create_dir_all(&next).unwrap();
    let successor = launch(
        dir,
        &next,
        (harness.spawn, harness.sessions),
        harness.peers,
        taken,
        Tuning::default(),
        holds(&system),
    );
    system.until_standing(1);
    let mut back = attach(&successor.address);
    back.command(4, Op::Stop { when: When::Now });
    assert_eq!(successor.server.join().unwrap(), 0);
    assert_eq!(system.standing(), 0);
    assert_eq!(system.most.load(Ordering::SeqCst), 1, "never held twice");
}

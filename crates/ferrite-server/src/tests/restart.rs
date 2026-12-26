//! A restart that hands every open Thread to the Server that replaces this
//! one (`handoff`): its window reattaches to the same boot and resumes as
//! if it had never gone, and its agents never stopped. One that cannot be
//! handed over carries on here; a Thread that cannot be frozen in time is
//! ended and reopened.

use super::*;
pub(super) use crate::handoff::Taken;
use ferrite_core::protocol::WireOutcome;
use ferrite_engine::engine::EngineHandoff;
use ferrite_engine::providers::handoff::Transferred;

/// What a test Server's restart started in place of a process: the
/// hand-off, taken as a successor takes it.
pub(super) struct Relaunched {
    pub executable: PathBuf,
    pub taken: Taken,
}

/// The successor of a test Server: this process, which takes the hand-off
/// as soon as it is written, and hands it to the test to serve.
pub(super) struct InProcess {
    pub executable: PathBuf,
    pub relaunched: Sender<Relaunched>,
}

impl handoff::Successor for InProcess {
    fn transfer(&self, handoff: &EngineHandoff) -> io::Result<EngineHandoff<Transferred>> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            // SAFETY: this process's pseudo-handle, valid for the call.
            handoff.transfer(unsafe {
                std::os::windows::io::BorrowedHandle::borrow_raw(GetCurrentProcess())
            })
        }
        #[cfg(unix)]
        {
            Ok(handoff.transfer())
        }
    }

    fn predecessor(&self) -> io::Result<Option<Transferred>> {
        Ok(None)
    }

    fn taken(&mut self, file: &Path) -> io::Result<()> {
        let taken = handoff::take(file, Some(std::process::id()))?;
        self.relaunched
            .send(Relaunched {
                executable: self.executable.clone(),
                taken,
            })
            .map_err(|_| io::Error::other("the test is gone"))
    }

    fn replace(&mut self, _: &EngineHandoff) -> io::Result<()> {
        Ok(())
    }
}

/// The Server `harness`'s restart handed its boot to, on the same Store
/// once the old one is gone, listening at the addresses `base` names: in
/// one process the old Server's listeners keep their names.
pub(super) fn serve_successor(harness: Harness, taken: Taken, base: &Path) -> Harness {
    assert_eq!(harness.server.join().unwrap(), 0, "the old Server went");
    std::fs::create_dir_all(base).unwrap();
    launch(
        harness.dir,
        base,
        (harness.spawn, harness.sessions),
        harness.peers,
        taken,
        Tuning::default(),
        Box::new(|_| {}),
    )
}

/// Take what arrives until the Server lets this window go.
pub(super) fn until_let_go(window: &mut Window) {
    while let Ok(message) = window.client.messages.recv_timeout(PATIENCE) {
        window.receive(message);
    }
}

pub(super) fn heard(thread: ThreadId, text: &'static str) -> impl Fn(&Window) -> bool {
    move |window| window.said(thread).iter().any(|said| said.contains(text))
}

fn turn_ended() -> SessionEvent {
    SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    }
}

/// `thread`'s turn ends, and `window` hears that no turn runs or waits: a
/// prompt sent now is a turn of its own. Sooner, it goes into the agent's
/// queue. `busy` does not say so: it stays false after a prompt until its
/// agent speaks.
fn end_turn(window: &mut Window, thread: ThreadId, provider: &doorbell::Sender<SessionEvent>) {
    assert!(window.mirrors.view(thread).is_some_and(|view| view.needs_queue()), "a turn runs");
    provider.send(turn_ended()).unwrap();
    window.until(|window| window.mirrors.view(thread).is_some_and(|view| !view.needs_queue()));
}

/// The lines of `thread`'s log, in the Store in `dir`, that say `text` is
/// history: one that only holds a prompt does not.
pub(super) fn logged(dir: &Path, thread: ThreadId, text: &str) -> usize {
    let log = dir.join("threads").join(thread.to_string()).join("log.jsonl");
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter(|line| line.contains(text) && !line.contains(r#""type":"prompt_held""#))
        .count()
}

/// The hand-off files left in the Store in `dir`.
fn handoffs(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join("threads"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("handoff-"))
        .collect()
}

/// Whether the Store in `dir` is marked for the API's callers as
/// restarting.
fn marked(dir: &Path) -> bool {
    let api = ferrite_core::link::api_address(&dir.join("threads"));
    ferrite_core::server::restart::mark(&api).exists()
}

/// Mid-turn, with a Decision pending and a prompt in its provider's queue,
/// a restart hands the Thread over: the window reattaches to the same boot
/// on another process and resumes from the ring with no history read
/// again; the turn goes on to its end, the Decision is answered across the
/// restart and reaches the provider, the queued prompt starts as the
/// operator's, and the log holds each record once. The API's callers wait
/// through the gap until the successor listens.
#[test]
fn a_restart_hands_a_turn_over_and_the_window_resumes_as_if_never_gone() {
    let dir = scratch("handover");
    let harness = serve_in(dir.clone(), None);
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    window.command(2, Op::Send { thread, text: "go".into(), prompt_id: None });
    told_prompts(&harness, 1);
    provider.send(text("BEFORE-RESTART ")).unwrap();
    provider.send(decision()).unwrap();
    let handle = pending_handle(&mut window, thread, None);
    let queued = window.command(3, Op::Queue { thread, text: "QUEUED-PROMPT".into(), prompt_id: None, follow_up: Default::default() });
    assert!(matches!(queued, ServerMessage::Reply { error: None, .. }), "{queued:?}");
    let client_id = harness.queued.lock().unwrap()[0].clone();
    window.until(heard(thread, "BEFORE-RESTART"));
    assert!(!heard(thread, "QUEUED-PROMPT")(&window), "not started yet");

    let reply = window.command(4, Op::Restart { when: When::Now });
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    let Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    assert!(window.closed().is_empty(), "its Decision stays pending: {:?}", window.closed());
    assert!(handoffs(&dir).is_empty(), "the hand-off was taken");
    assert!(marked(&dir), "the API's callers wait for the successor");
    assert!(link::connect(&harness.api).is_err(), "refused, a caller asks again");
    // The provider runs on while no Server reads it.
    provider.send(text("AFTER-RESTART ")).unwrap();

    let successor = serve_successor(harness, taken, &dir.join("next"));
    let mut back = attach(&successor.address);
    assert!(!marked(&dir), "the successor listens");
    assert_eq!(back.boot_id, window.boot_id, "the same boot");
    assert_ne!(back.instance, window.instance, "another Server process");
    back.go_on(window);
    back.until(heard(thread, "AFTER-RESTART"));
    assert_eq!(back.openings, 0, "resumed from the ring");

    assert_eq!(pending_handle(&mut back, thread, None), handle);
    let answered = back.command(5, allow(thread, &handle));
    assert!(matches!(answered, ServerMessage::Reply { error: None, .. }), "{answered:?}");
    assert_eq!(successor.answers.lock().unwrap().len(), 1, "it reached the provider");
    provider.send(turn_ended()).unwrap();
    provider
        .send(SessionEvent::Queue(ferrite_core::QueueEvent::Started {
            historical: false,
            client_id,
            text: None,
        }))
        .unwrap();
    back.until(heard(thread, "QUEUED-PROMPT"));

    back.command(6, Op::Stop { when: When::Now });
    assert_eq!(successor.server.join().unwrap(), 0);
    for text in [
        "\"text\":\"go\"",
        "BEFORE-RESTART",
        "AFTER-RESTART",
        "turn_ended",
        "QUEUED-PROMPT",
    ] {
        assert_eq!(logged(&dir, thread, text), 1, "{text} logged once");
    }
}

/// What a window sends again after a restart cut off its reply is taken
/// once. A prompt and a queued prompt under the ids the window made: the
/// successor answers each as sent and hands its provider nothing more,
/// and the log holds the prompt once. A Decision's answer: the successor
/// reads it already answered, which the window takes as no news, and the
/// provider hears one.
#[test]
fn what_a_window_sends_again_across_a_restart_is_taken_once() {
    let dir = scratch("handover-once");
    let harness = serve_in(dir.clone(), None);
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    let send = Op::Send {
        thread,
        text: "ONCE-PROMPT".into(),
        prompt_id: Some("0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12".into()),
    };
    let queue = Op::Queue {
        thread,
        text: "ONCE-QUEUED".into(),
        prompt_id: Some("6a1b3c5d-7e9f-4012-8345-6789abcdef01".into()),
        follow_up: Default::default(),
    };
    let sent = window.command(2, send.clone());
    assert!(matches!(sent, ServerMessage::Reply { error: None, .. }), "{sent:?}");
    told_prompts(&harness, 1);
    provider.send(decision()).unwrap();
    let handle = pending_handle(&mut window, thread, None);
    let answered = window.command(3, allow(thread, &handle));
    assert!(matches!(answered, ServerMessage::Reply { error: None, .. }), "{answered:?}");
    let queued = window.command(4, queue.clone());
    assert!(matches!(queued, ServerMessage::Reply { error: None, .. }), "{queued:?}");
    assert_eq!(
        *harness.queued.lock().unwrap(),
        vec!["6a1b3c5d-7e9f-4012-8345-6789abcdef01".to_string()],
        "the provider holds it under the window's id"
    );

    let reply = window.command(5, Op::Restart { when: When::Now });
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    let Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    let successor = serve_successor(harness, taken, &dir.join("next"));
    let mut back = attach(&successor.address);

    let again = back.command(6, send);
    assert!(matches!(again, ServerMessage::Reply { error: None, .. }), "{again:?}");
    let again = back.command(7, queue);
    assert!(matches!(again, ServerMessage::Reply { error: None, .. }), "{again:?}");
    let again = back.command(8, allow(thread, &handle));
    assert!(refused_with(&again, ErrorCode::AlreadyAnswered), "{again:?}");
    assert_eq!(successor.told.lock().unwrap().prompts.len(), 1, "sent once");
    assert_eq!(successor.queued.lock().unwrap().len(), 1, "queued once");
    assert_eq!(successor.answers.lock().unwrap().len(), 1, "answered once");

    back.command(9, Op::Stop { when: When::Now });
    assert_eq!(successor.server.join().unwrap(), 0);
    assert_eq!(logged(&dir, thread, "ONCE-PROMPT"), 1, "logged once");
}

/// A restart whose successor cannot be started thaws every Thread here:
/// the same Server carries on, its windows told it did not restart, its
/// agents go on as before, and the API takes its callers again, who wait
/// for no restart.
#[test]
fn a_restart_that_cannot_relaunch_carries_on_here() {
    let harness = serve_configured(
        scratch("handover-fails"),
        None,
        Tuning::default(),
        Box::new(|server| {
            server.relaunch = Box::new(|_, _| Err(io::Error::other("no successor")));
        }),
    );
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    window.command(2, Op::Send { thread, text: "go".into(), prompt_id: None });
    told_prompts(&harness, 1);
    provider.send(text("BEFORE ")).unwrap();
    window.until(heard(thread, "BEFORE"));
    let mut connected = call(&harness);

    window.command(3, Op::Restart { when: When::Now });
    window.until(|window| !window.notices.is_empty());
    assert_eq!(window.notices, vec![ferrite_core::protocol::NOT_RESTARTED.to_string()]);
    assert!(!marked(&harness.dir), "no restart is under way");
    let listed = call(&harness).answer("1", "thread.list", serde_json::json!({}));
    assert!(listed["result"]["threads"].is_array(), "{listed}");
    let listed = connected.answer("1", "thread.list", serde_json::json!({}));
    assert!(listed["result"]["threads"].is_array(), "{listed}");
    provider.send(text("STILL HERE")).unwrap();
    window.until(heard(thread, "STILL HERE"));
    end_turn(&mut window, thread, &provider);
    window.command(4, Op::Send { thread, text: "again".into(), prompt_id: None });
    assert_eq!(told_prompts(&harness, 2)[1], "again");
    assert!(handoffs(&harness.dir).is_empty(), "no hand-off is left behind");
    window.command(5, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// The disk still saves as the wait for it runs out: the restart is refused,
/// and the pump, which panics here where it waits for the disk, carries on.
#[test]
fn a_restart_the_disk_holds_up_carries_on_here() {
    let (saved, saves) = mpsc::channel::<()>();
    let harness = serve_configured(
        scratch("handover-disk"),
        None,
        Tuning::default(),
        Box::new(|server| {
            server.quiesce = Duration::from_millis(50);
            let save = move || {
                let _ = saves.recv();
                Ok::<_, String>(())
            };
            server.apart(save, |_, _| {});
        }),
    );
    let mut window = attach(&harness.address);
    window.command(1, Op::Restart { when: When::Now });
    window.until(|window| !window.notices.is_empty());
    assert_eq!(window.notices, vec![ferrite_core::protocol::NOT_RESTARTED.to_string()]);
    assert!(harness.relaunched.try_recv().is_err(), "no successor was started");
    drop(saved);
    window.command(2, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// A hand-off as the build before the Server opened a Thread by pages wrote
/// it (`main` at 4bf08d4aa): the first test above run there to its restart,
/// its file and its Store copied as its successor was given it. The Store's
/// path reads `@STORE@`.
const HANDED_OVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tests/fixtures/handoff-v1");

/// An update to this build from that one hands over the turn that runs: the
/// window opens the Thread there, the question asked there is answered here,
/// and the turn goes on to its end.
#[test]
fn a_server_before_pages_hands_its_running_turn_to_this_one() {
    let dir = scratch("handover-before-pages");
    let (store, written) = (dir.join("threads"), Path::new(HANDED_OVER));
    std::fs::create_dir_all(store.join("1")).unwrap();
    for file in ["log.jsonl", "queue.json", "announced.json"] {
        let file = Path::new("1").join(file);
        std::fs::copy(written.join("store").join(&file), store.join(file)).unwrap();
    }
    let path = serde_json::to_string(&store).unwrap();
    let handoff = std::fs::read_to_string(written.join("handoff.json")).unwrap();
    let file = dir.join("handoff.json");
    std::fs::write(&file, handoff.replace("@STORE@", path.trim_matches('"'))).unwrap();
    let taken = handoff::take(&file, Some(std::process::id())).unwrap();
    assert!(!file.exists(), "it says it took it");

    let (spawn, sessions) = Spawn::new(None);
    let (provider, pipe) = doorbell::channel();
    spawn.parked.pipes.lock().unwrap().insert(0, pipe);
    let peers = Arc::new(crate::peers::Peers::new(dir.clone()));
    let base = store.clone();
    let harness = launch(dir.clone(), &base, (spawn, sessions), peers, taken, Tuning::default(), Box::new(|_| {}));

    let thread = ThreadId::new(1);
    let mut window = attach(&harness.address);
    window.watch(thread);
    window.until(heard(thread, "BEFORE-RESTART"));
    provider.send(text("AFTER-RESTART ")).unwrap();
    window.until(heard(thread, "AFTER-RESTART"));
    let handle = pending_handle(&mut window, thread, None);
    let answered = window.command(2, allow(thread, &handle));
    assert!(matches!(answered, ServerMessage::Reply { error: None, .. }), "{answered:?}");
    assert_eq!(harness.answers.lock().unwrap().len(), 1, "it reached the provider");
    provider.send(turn_ended()).unwrap();
    let client_id = "00006284-0001-4000-8003-f989951d647c".into();
    let started = ferrite_core::QueueEvent::Started { historical: false, client_id, text: None };
    provider.send(SessionEvent::Queue(started)).unwrap();
    window.until(heard(thread, "QUEUED-PROMPT"));
    end_turn(&mut window, thread, &provider);
    window.command(3, Op::Send { thread, text: "again".into(), prompt_id: None });
    assert_eq!(told_prompts(&harness, 1), ["again"], "the same agent goes on");
    window.command(4, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
    for text in ["BEFORE-RESTART", "AFTER-RESTART", "QUEUED-PROMPT", "again"] {
        assert_eq!(logged(&dir, thread, text), 1, "{text} logged once");
    }
    assert_eq!(logged(&dir, thread, "\"type\":\"turn_ended\""), 2, "each turn ended once");
}

/// The operator sends a prompt as a handed-over turn ends, and the Server
/// takes it before the end: it goes into the agent's queue, once, and is
/// drawn as the operator's when the agent starts it.
#[test]
fn a_prompt_sent_as_a_handed_over_turn_ends_reaches_the_agent_and_is_drawn() {
    let dir = scratch("handover-ending");
    let harness = serve_in(dir.clone(), None);
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    window.command(2, Op::Send { thread, text: "go".into(), prompt_id: None });
    told_prompts(&harness, 1);
    provider.send(text("BEFORE-RESTART")).unwrap();
    window.until(heard(thread, "BEFORE-RESTART"));
    window.command(3, Op::Restart { when: When::Now });
    let Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    let successor = serve_successor(harness, taken, &dir.join("next"));
    let mut back = attach(&successor.address);
    back.go_on(window);

    back.command(4, Op::Send { thread, text: "again".into(), prompt_id: None });
    subagents::until("the prompt in the agent's queue", || !successor.queued.lock().unwrap().is_empty());
    let client_id = successor.queued.lock().unwrap()[0].clone();
    provider.send(turn_ended()).unwrap();
    reads_queued(&provider, client_id);
    back.until(heard(thread, "again"));
    assert_eq!(successor.told.lock().unwrap().heard, ["go", "again"], "the agent was handed it once");

    back.command(5, Op::Stop { when: When::Now });
    assert_eq!(successor.server.join().unwrap(), 0);
    assert_eq!(logged(&dir, thread, "again"), 1, "logged once");
}

/// A Thread that still cannot be frozen when the quiesce runs out is left
/// out: it ends, its Decision closes as `server_restart`, and the successor
/// reopens it with nothing running, its turn read as interrupted, while the
/// Thread handed over carries on.
#[test]
fn a_thread_not_frozen_in_time_ends_while_the_other_carries_on() {
    let dir = scratch("handover-left");
    let harness = serve_configured(
        dir.clone(),
        None,
        Tuning::default(),
        Box::new(|server| server.quiesce = Duration::from_millis(300)),
    );
    let mut window = attach(&harness.address);
    let (handed, handed_provider) = open(&mut window, &harness);
    let (left, left_provider) = open(&mut window, &harness);
    harness.spawn.parked.busy.lock().unwrap().insert(1);
    window.watch(handed);
    window.watch(left);
    window.command(2, Op::Send { thread: handed, text: "go".into(), prompt_id: None });
    window.command(3, Op::Send { thread: left, text: "go".into(), prompt_id: None });
    told_prompts(&harness, 2);
    handed_provider.send(text("HANDED ")).unwrap();
    left_provider.send(text("LEFT ")).unwrap();
    left_provider.send(decision()).unwrap();
    pending_handle(&mut window, left, None);
    window.until(heard(handed, "HANDED"));

    window.command(4, Op::Restart { when: When::Now });
    let Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    assert_eq!(window.closed(), vec![ClosedBy::ServerRestart]);
    assert!(left_provider.send(text("UNHEARD")).is_err(), "its Session ended");
    handed_provider.send(text("CARRIED ON")).unwrap();

    let successor = serve_successor(harness, taken, &dir.join("next"));
    let mut back = attach(&successor.address);
    back.watch(handed);
    back.watch(left);
    back.until(heard(handed, "CARRIED ON"));
    back.until(heard(left, "LEFT"));
    back.until(|window| {
        window
            .digest(left)
            .is_some_and(|digest| matches!(digest.outcome, Some(WireOutcome::Interrupted)))
    });
    let view = back.mirrors.view(left).unwrap();
    assert!(view.activity().decisions().is_empty(), "its Decision went with it");
    assert!(
        successor.sessions.try_recv().is_err(),
        "it reopens with nothing running"
    );
    back.command(5, Op::Stop { when: When::Now });
    assert_eq!(successor.server.join().unwrap(), 0);
}

/// A Session left out of the restart ends within the freeze, before the
/// successor is started: what it said last is taken as ever, its log holds
/// it, and the window hears it, then that its Session closed.
#[test]
fn a_session_left_out_ends_heard_to_its_last_word_before_the_hand_over() {
    let dir = scratch("handover-last-word");
    let last: Arc<Mutex<Option<doorbell::Sender<SessionEvent>>>> = Arc::default();
    let speaker = Arc::clone(&last);
    let ended_first = Arc::new(Mutex::new(None));
    let ended = Arc::clone(&ended_first);
    let (relaunches, relaunched) = mpsc::channel();
    let harness = serve_configured(
        dir.clone(),
        None,
        Tuning::default(),
        Box::new(move |server| {
            server.quiesce = Duration::from_millis(300);
            // Past the freeze: the Session left out has ended.
            server.relaunch = Box::new(move |executable: &Path, _: &Path| {
                if let Some(provider) = speaker.lock().unwrap().as_ref() {
                    *ended.lock().unwrap() = Some(provider.send(text("TOO LATE")).is_err());
                }
                Ok(Box::new(InProcess {
                    executable: executable.to_owned(),
                    relaunched: relaunches.clone(),
                }) as Box<dyn handoff::Successor>)
            });
        }),
    );
    let mut window = attach(&harness.address);
    let (left, provider) = open(&mut window, &harness);
    harness.spawn.parked.busy.lock().unwrap().insert(0);
    window.watch(left);
    window.command(2, Op::Send { thread: left, text: "go".into(), prompt_id: None });
    told_prompts(&harness, 1);
    provider.send(text("WORKING ")).unwrap();
    window.until(heard(left, "WORKING"));
    window.until(|window| window.mirrors.view(left).is_some_and(|view| view.working()));
    *last.lock().unwrap() = Some(provider.clone());

    provider.send(text("LAST WORD")).unwrap();
    window.command(3, Op::Restart { when: When::Now });
    let Relaunched { .. } = relaunched.recv_timeout(PATIENCE).unwrap();
    assert_eq!(*ended_first.lock().unwrap(), Some(true), "ended before the hand-over");
    until_let_go(&mut window);
    assert!(heard(left, "LAST WORD")(&window), "the window heard it");
    let view = window.mirrors.view(left).unwrap();
    assert!(!view.working(), "its Thread heard its Session close");
    assert_eq!(harness.server.join().unwrap(), 0);
    assert_eq!(logged(&dir, left, "LAST WORD"), 1, "its log holds it");
    assert_eq!(logged(&dir, left, "TOO LATE"), 0);
}

/// An agent's tool call that waits on its Subagent through the API answers
/// at once when a restart is asked, as its timeout would, and the restart
/// goes only once that answer is out.
#[test]
fn a_tool_call_waiting_on_a_subagent_answers_before_the_restart_goes() {
    let harness = start("handover-tool-wait");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    let api = harness.api.clone();
    let waiting = std::thread::spawn(move || {
        let mut stream = link::connect(&api).unwrap();
        let request = serde_json::json!({
            "id": "1",
            "method": "tools.call",
            "caller": thread,
            "params": {
                "tool": "spawn_subagent",
                "arguments": {
                    "provider": "codex",
                    "task": "Audit parser.rs",
                    "mode": "wait",
                    "timeoutMs": 300_000
                }
            }
        });
        link::send(&mut stream, &request).unwrap();
        link::Lines::new(stream).next_line().unwrap()
    });
    let _subagent = harness.sessions.recv_timeout(PATIENCE).unwrap();

    window.command(2, Op::Restart { when: When::Now });
    let answer = waiting.join().unwrap().expect("answered before the restart went");
    let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
    let text = answer["result"]["text"].as_str().expect("a tool's answer");
    let payload: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["waitTimedOut"], true, "{payload}");
    let Relaunched { .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// A hand-off a failed restart could not delete is gone before the next
/// restart starts its successor, which would otherwise read it before the
/// new one is written.
#[test]
fn a_stale_hand_off_is_gone_before_the_successor_starts() {
    let dir = scratch("handover-stale");
    let (seen, saw) = mpsc::channel();
    let (relaunches, relaunched) = mpsc::channel();
    let harness = serve_configured(
        dir.clone(),
        None,
        Tuning::default(),
        Box::new(move |server| {
            server.relaunch = Box::new(move |executable: &Path, file: &Path| {
                seen.send(file.exists()).unwrap();
                Ok(Box::new(InProcess {
                    executable: executable.to_owned(),
                    relaunched: relaunches.clone(),
                }) as Box<dyn handoff::Successor>)
            });
        }),
    );
    let stale = dir
        .join("threads")
        .join(format!("handoff-{}.json", std::process::id()));
    std::fs::write(&stale, br#"{"version":1}"#).unwrap();
    let mut window = attach(&harness.address);

    window.command(2, Op::Restart { when: When::Now });
    assert!(!saw.recv_timeout(PATIENCE).unwrap(), "the successor met a stale hand-off");
    let Relaunched { .. } = relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// `stop` hands nothing over: every Session ends.
#[test]
fn stop_now_still_ends_every_session() {
    let harness = start("stop-ends");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    window.command(2, Op::Send { thread, text: "go".into(), prompt_id: None });
    told_prompts(&harness, 1);

    window.command(3, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
    assert!(provider.send(text("UNHEARD")).is_err(), "its Session ended");
    assert!(harness.relaunched.try_recv().is_err(), "nothing was handed over");
    assert!(handoffs(&harness.dir).is_empty());
}

/// A Server that dies takes its agents with it. A steer no agent had read
/// comes back to the Composer when the next one reopens the Thread, ahead of
/// what waited for the turn.
#[test]
fn a_steer_not_read_when_the_server_dies_comes_back() {
    use ferrite_core::prompt_queue::FollowUp;
    let dir = scratch("steer-crash");
    let store = dir.join("threads");
    let (spawner, providers) = spawn();
    let mut dead = engine(&store, spawner);
    let thread = open_in(&mut dead, &dir);
    let provider = providers.recv().unwrap();
    let _ = dead.send(thread, "go".into());
    provider.send(text("working")).unwrap();
    pump_engine_until(&mut dead, "the turn never ran", |engine| {
        engine.thread(thread).unwrap().busy()
    });
    for (text, follow_up) in [("wait for it", FollowUp::Queue), ("now this", FollowUp::Steer)] {
        assert!(dead.queue_as(thread, text.into(), None, follow_up));
    }
    dead.pump();
    drop(dead);

    // The next Server dies too, with no window there to take them.
    drop(reopened(&store, thread));
    assert_eq!(given_back(&mut reopened(&store, thread), thread), ["wait for it", "now this"], "as they were sent");
    assert_eq!(given_back(&mut reopened(&store, thread), thread), [""; 0], "given back once");
}

/// A prompt sent while its agent still starts is in no log and no queue of
/// a provider's: the Server that dies then gives it back too.
#[test]
fn a_prompt_held_for_a_starting_agent_comes_back_when_the_server_dies() {
    let dir = scratch("starting-crash");
    let store = dir.join("threads");
    let (_shut, opens) = std::sync::mpsc::channel();
    let (spawner, _providers) = Spawn::new(Some(Arc::new(Mutex::new(opens))));
    let mut dead = engine(&store, Box::new(spawner));
    let thread = open_starting(&mut dead, &dir);
    assert_eq!(dead.send(thread, "say hi".into()), ferrite_core::prompt_queue::Admission::Held);
    while dead.store().saving() {
        dead.settle_saves();
    }
    dead.settle_saves();
    drop(dead);

    assert_eq!(given_back(&mut reopened(&store, thread), thread), ["say hi"]);
}

fn reopened(store: &Path, thread: ThreadId) -> Engine {
    let (spawner, _providers) = spawn();
    let mut engine = engine(store, spawner);
    let read = engine.reopen_later(thread).unwrap().read().unwrap();
    engine.take_unwatched(read).unwrap();
    engine
}

/// What comes back to the Composer, once it is known what its agent read.
fn given_back(engine: &mut Engine, thread: ThreadId) -> Vec<String> {
    pump_engine_until(engine, "a prompt is still queued", |engine| engine.thread(thread).unwrap().queue().is_empty());
    let texts = std::iter::from_fn(|| engine.take_retrieved_prompt(thread)).map(|(text, _)| text).collect();
    engine.pump();
    texts
}

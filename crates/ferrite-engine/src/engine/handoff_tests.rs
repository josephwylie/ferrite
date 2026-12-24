//! A restart that keeps every open Thread running (`handoff`): an Engine
//! frozen mid-turn and continued, by another Engine on its Store or by
//! itself, reads to its windows and in its log as one that never stopped.

use std::fs;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use ferrite_core::activity::ActivityLimits;
use crate::providers::handoff::{CliHandoff, Held, SessionHandoff, Transferred};
use ferrite_core::activity::{AgentInfo, AgentKey, AgentStatus, ExecutionEvent, TranscriptCoverage};
use ferrite_core::clock::ThreadFixture;
use ferrite_core::progress::{ProgressEvent, TaskStatus};
use ferrite_core::activity::DecisionHandle;
use ferrite_core::prompt_queue::FollowUp;
use ferrite_core::{search, QueueEvent, TurnOutcome};

/// A provider's process, as the test plays it: the pipe its events go
/// down, and what it was told. It outlives the Sessions built around it,
/// as a CLI outlives the Server that restarts around it.
#[derive(Default)]
struct Process {
    /// What it said that no Session has read: here while it is frozen.
    pipe: Option<mpsc::Receiver<SessionEvent>>,
    prompts: Vec<String>,
    queued: Vec<String>,
    answers: Vec<(String, DecisionAnswer)>,
}

/// Every process the test started, by the order they started in.
#[derive(Clone, Default)]
struct Processes {
    all: Arc<Mutex<Vec<Process>>>,
    /// The provider's end of each one's pipe.
    said: Arc<Mutex<Vec<mpsc::Sender<SessionEvent>>>>,
    /// How many more prompts the providers take into their queues: none,
    /// and the next cannot be queued yet.
    room: Arc<AtomicUsize>,
}

impl Processes {
    fn say(&self, process: usize, event: SessionEvent) {
        self.said.lock().unwrap()[process].send(event).unwrap();
    }

    fn told(&self, process: usize) -> (Vec<String>, Vec<String>, Vec<(String, DecisionAnswer)>) {
        let all = self.all.lock().unwrap();
        let told = &all[process];
        (told.prompts.clone(), told.queued.clone(), told.answers.clone())
    }
}

/// A Session around one scripted process, with no process of its own: a
/// freeze leaves the process its pipe, and a thaw takes it back.
struct Scripted {
    process: usize,
    events: mpsc::Receiver<SessionEvent>,
    processes: Processes,
    frozen: bool,
}

impl Scripted {
    /// Its process, to tell something: a frozen Session writes nothing.
    fn process(&self) -> io::Result<std::sync::MutexGuard<'_, Vec<Process>>> {
        if self.frozen {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the Session is frozen"));
        }
        Ok(self.processes.all.lock().unwrap())
    }
}

impl Session for Scripted {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }
    fn send(&mut self, text: &str) -> io::Result<()> {
        let process = self.process;
        self.process()?[process].prompts.push(text.into());
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        self.process().map(drop)
    }
    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        let process = self.process;
        self.process()?[process].answers.push((id.into(), answer));
        Ok(())
    }
    fn enqueue(&mut self, client_id: &str, _: &str) -> io::Result<()> {
        let process = self.process;
        let mut all = self.process()?;
        let room = &self.processes.room;
        if room
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |room| room.checked_sub(1))
            .is_err()
        {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "the provider cannot queue yet"));
        }
        all[process].queued.push(client_id.into());
        Ok(())
    }
    fn freezable(&self) -> io::Result<()> {
        Ok(())
    }
    /// What it read before the freeze stays in `events()`; what its process
    /// says after waits in the pipe for the Session that thaws.
    fn freeze(&mut self) -> io::Result<SessionHandoff> {
        let (read, events) = mpsc::channel();
        let pipe = std::mem::replace(&mut self.events, events);
        for event in pipe.try_iter() {
            read.send(event).unwrap();
        }
        self.processes.all.lock().unwrap()[self.process].pipe = Some(pipe);
        self.frozen = true;
        Ok(SessionHandoff::Processless {
            provider: Provider::Codex,
            state: json!({ "process": self.process }),
        })
    }
}

/// Starts a scripted process for each Session, and thaws a frozen one
/// around its process.
struct Spawn {
    processes: Processes,
    /// The next start waits until the test lets it through.
    gate: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
}

impl Spawn {
    fn new(processes: &Processes) -> (Self, Arc<Mutex<Option<mpsc::Receiver<()>>>>) {
        let gate = Arc::new(Mutex::new(None));
        let spawn = Spawn {
            processes: processes.clone(),
            gate: gate.clone(),
        };
        (spawn, gate)
    }

    fn started(&self) -> Scripted {
        let (said, events) = mpsc::channel();
        let mut all = self.processes.all.lock().unwrap();
        all.push(Process::default());
        self.processes.said.lock().unwrap().push(said);
        Scripted {
            process: all.len() - 1,
            events,
            processes: self.processes.clone(),
            frozen: false,
        }
    }
}

impl Spawner for Spawn {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        Ok(Box::new(self.started()))
    }
    fn start(&mut self, request: SpawnRequest) -> io::Result<SessionLifecycle> {
        let Some(gate) = self.gate.lock().unwrap().take() else {
            return self.spawn(request).map(SessionLifecycle::ready);
        };
        let session = self.started();
        SessionLifecycle::background(move |_| {
            let _ = gate.recv();
            Ok(Box::new(session) as Box<dyn Session + Send>)
        })
    }
    fn thaw(&mut self, _: SpawnRequest, handoff: SessionHandoff) -> io::Result<Box<dyn Session>> {
        let SessionHandoff::Processless { state, .. } = handoff else {
            return Err(io::Error::other("not a scripted Session"));
        };
        let process = state["process"].as_u64().expect("a process") as usize;
        let pipe = self.processes.all.lock().unwrap()[process]
            .pipe
            .take()
            .ok_or_else(|| io::Error::other("its pipe is another Session's"))?;
        Ok(Box::new(Scripted {
            process,
            events: pipe,
            processes: self.processes.clone(),
            frozen: false,
        }))
    }
}

/// A window's mirror of one Thread, fed what its Engine publishes, as a
/// window's is (`protocol::incoming`).
struct Mirror {
    thread: ThreadId,
    activity: Activity,
    limits: ActivityLimits,
    generation: u64,
    seq: u64,
    /// Every input it was sent, with its `seq`.
    inputs: Vec<(u64, Value)>,
    /// How many times it was told to start over.
    resets: usize,
}

impl Mirror {
    fn new(thread: ThreadId, limits: ActivityLimits) -> Self {
        Self {
            thread,
            activity: Activity::new(limits),
            limits,
            generation: 0,
            seq: 0,
            inputs: Vec::new(),
            resets: 0,
        }
    }

    fn apply(&mut self, input: &protocol::WireInput, at: Instant) {
        if let Some(input) = protocol::incoming(input, self.generation, at) {
            if let ActivityInput::Connect { generation, .. } = input {
                self.generation = generation;
            }
            self.activity.apply(input);
        }
    }

    fn hear(&mut self, messages: &[ServerMessage], boot: Instant) {
        for message in messages {
            match message {
                ServerMessage::History {
                    thread,
                    after,
                    inputs,
                } if *thread == self.thread => {
                    if *after == 0 {
                        self.activity = Activity::new(self.limits);
                        self.generation = 0;
                        self.resets += 1;
                    }
                    for input in inputs {
                        self.apply(input, boot);
                    }
                }
                ServerMessage::HistoryEnd { thread, seq, live } if *thread == self.thread => {
                    self.seq = *seq;
                    for input in live {
                        self.apply(input, boot);
                    }
                }
                ServerMessage::Input {
                    thread,
                    seq,
                    at_ms,
                    input,
                } if *thread == self.thread => {
                    assert_eq!(*seq, self.seq + 1, "inputs follow one another");
                    self.seq = *seq;
                    self.inputs.push((*seq, normal(json!({ "at_ms": at_ms, "input": input }))));
                    self.apply(input, protocol::instant_at(*at_ms, boot));
                }
                _ => {}
            }
        }
    }
}

/// One Engine's run of the script, and a window watching it.
struct Run {
    engine: Engine,
    processes: Processes,
    gate: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
    dir: PathBuf,
    thread: ThreadId,
    mirror: Mirror,
    clock: ThreadFixture,
}

impl Run {
    /// An Engine on `dir`, a copy of `origin`, with its Thread open.
    fn open(origin: &Path, dir: PathBuf, thread: ThreadId, at: chrono::DateTime<chrono::Local>) -> Self {
        copy_dir(origin, &dir);
        let clock = ThreadFixture::install(at);
        let processes = Processes::default();
        let (spawn, gate) = Spawn::new(&processes);
        let mut engine = Engine::try_new(Store::open(&dir).unwrap(), Box::new(spawn)).unwrap();
        // Read here, on this thread's clock.
        let read = engine.reopen_later(thread).unwrap().read().unwrap();
        engine.take_in(read).unwrap();
        let mirror = Mirror::new(thread, engine.store.activity_limits());
        let mut run = Run {
            engine,
            processes,
            gate,
            dir,
            thread,
            mirror,
            clock,
        };
        run.hear();
        let history = run.history();
        run.mirror.hear(&history, run.engine.boot);
        run
    }

    /// What a window that opens the Thread now is given of it.
    fn history(&mut self) -> Vec<ServerMessage> {
        let mut messages = Vec::new();
        let mut send = |message| {
            messages.push(message);
            Ok(())
        };
        self.engine.history(self.thread).unwrap().send(&mut send).unwrap();
        messages
    }

    /// What this Engine hands over, every Thread of it, as its successor
    /// reads it.
    fn frozen(&mut self) -> EngineHandoff {
        let Frozen { handoff, left } = self.engine.freeze();
        assert!(left.is_empty(), "every Thread freezes: {left:?}");
        self.hear();
        through_json(handoff)
    }

    /// Another Engine in its place, on the same Store, which `handoff` is
    /// given to.
    fn continued(self, handoff: EngineHandoff) -> Self {
        let Self { engine, processes, dir, thread, mirror, clock, .. } = self;
        drop(engine);
        let (spawn, gate) = Spawn::new(&processes);
        let store = Store::open(&dir).unwrap();
        let (engine, failures) =
            Engine::try_continue(store, Box::new(spawn), Box::new(handoff::RefuseGiven), handoff).unwrap();
        assert!(failures.is_empty(), "every Session thaws: {failures:?}");
        let mut run = Self { engine, processes, gate, dir, thread, mirror, clock };
        run.hear();
        run
    }

    fn restarts(mut self) -> Self {
        let handoff = self.frozen();
        self.continued(handoff)
    }

    fn hear(&mut self) {
        let messages = self.engine.take_messages();
        let boot = self.engine.boot;
        self.mirror.hear(&messages, boot);
    }

    fn pump(&mut self) {
        self.engine.pump();
        self.hear();
    }

    /// A second of the run passes, and the Engine takes what it was told,
    /// and what the disk saves in that time.
    fn tick(&mut self) {
        self.clock.advance(Duration::from_secs(1));
        self.pump();
        while self.engine.threads[&self.thread].native_queue.saves() {
            std::thread::sleep(Duration::from_millis(1));
            self.engine.settle_saves();
        }
        self.pump();
    }

    /// Pump until the Thread's Session has started.
    fn started(&mut self) {
        for _ in 0..2_000 {
            self.pump();
            let starting = self.engine.threads[&self.thread]
                .session
                .as_ref()
                .is_some_and(SessionLifecycle::is_starting);
            if !starting {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the Session never started");
    }

    fn say(&self, process: usize, event: SessionEvent) {
        self.processes.say(process, event);
    }

    /// The Main Decision waiting on the operator.
    fn decision(&self) -> DecisionHandle {
        let view = self.engine.threads[&self.thread].activity.view();
        view.decisions()[0].handle.clone()
    }

    /// What a window, the log and the Engine hold of the Thread, its
    /// generations and client ids made alike (`normal`).
    fn seen(&mut self) -> Value {
        let engine = &mut self.engine;
        engine.threads.get_mut(&self.thread).unwrap().writer.write_now().unwrap();
        let published = &engine.published[&self.thread];
        json!({
            "state": normal(serde_json::to_value(engine.thread_state(self.thread)).unwrap()),
            "digest": normal(serde_json::to_value(&published.digest).unwrap()),
            "activity": held(&engine.threads[&self.thread]),
            "mirror": mirrored(&self.mirror),
            "log": log(&self.dir, self.thread),
        })
    }
}

/// The script's first half: a Codex Thread mid-turn with its text
/// streaming, a tool and a background task running, a Subagent of its
/// own and a managed one working, a Decision waiting on the operator, a
/// prompt in its provider's queue and one Ferrite holds; and, last, what
/// its provider says that the Engine has not taken yet.
fn before(run: &mut Run) {
    let thread = run.thread;
    // The first start waits: what is said meanwhile waits for it.
    let (open, gate) = mpsc::channel();
    *run.gate.lock().unwrap() = Some(gate);
    assert_eq!(run.engine.send(thread, "build it".into()), Admission::Held);
    assert!(run.engine.queue(thread, "then test it".into()));
    open.send(()).unwrap();
    run.started();
    run.tick();
    run.say(0, SessionEvent::Init {
        session_id: "conversation-1".into(),
        model: "gpt-test".into(),
    });
    run.say(0, SessionEvent::TextDelta {
        text: "Building ".into(),
    });
    run.say(0, SessionEvent::ToolStarted {
        id: "call-1".into(),
        name: "shell".into(),
        input: json!({ "command": "cargo build" }),
    });
    run.say(0, SessionEvent::Progress {
        event: ProgressEvent::Background {
            id: "task-1".into(),
            label: "dev server".into(),
            status: TaskStatus::Working,
            detail: String::new(),
        },
    });
    let explorer = AgentKey::new(Provider::Codex, "conversation-1", "explorer");
    run.say(0, SessionEvent::Activity(ActivityEvent::Discovered(AgentInfo {
        key: explorer.clone(),
        parent: Some(Subject::Main),
        name: Some("explorer".into()),
        description: None,
        kind: None,
        coverage: TranscriptCoverage::Live,
    })));
    run.say(0, SessionEvent::Activity(ActivityEvent::Status {
        key: explorer.clone(),
        state: AgentStatus::Working,
    }));
    run.say(0, SessionEvent::Activity(ActivityEvent::Content {
        key: explorer,
        id: None,
        event: ExecutionEvent::TextDelta {
            text: "Reading the crate".into(),
        },
    }));
    run.say(0, SessionEvent::DecisionRequested {
        decision: Decision {
            delivery: Default::default(),
            kind: Default::default(),
            policy: Default::default(),
            id: "perm-1".into(),
            tool_use_id: "call-2".into(),
            tool_name: "shell".into(),
            description: "rm -rf target".into(),
            input: json!({ "command": "rm -rf target" }),
            suggestions: vec![],
        },
    });
    run.tick();
    // One more prompt fits the provider's queue: the one held goes there,
    // and the next is held behind it.
    run.processes.room.store(1, Ordering::SeqCst);
    assert!(run.engine.queue(thread, "and lint it".into()));
    run.tick();
    let spec = ManagedSubagentSpec {
        provider: Provider::Codex,
        model: None,
        effort: None,
        title: Some("checker".into()),
        role: None,
        task: "check the build".into(),
        cwd: None,
        cap: None,
        call_id: None,
        machine: None,
        notify_on_complete: false,
    };
    run.engine.start_managed_subagent(thread, spec, None).unwrap();
    run.tick();
    run.say(1, SessionEvent::Init {
        session_id: "checker-1".into(),
        model: "gpt-test".into(),
    });
    run.say(1, SessionEvent::TextDelta {
        text: "Checking".into(),
    });
    run.tick();
    let main = run.engine.threads[&thread].activity.view();
    assert!(main.main().busy(), "Main is mid-turn");
    assert_eq!(main.decisions().len(), 1, "a Decision waits");
    assert!(run.engine.threads[&thread].native_queue.waits_for_session(), "a prompt is held");
    assert_eq!(run.processes.told(0).1.len(), 1, "a prompt is in its provider's queue");
    // Said, and not yet taken.
    run.clock.advance(Duration::from_secs(1));
    run.say(0, SessionEvent::TextDelta {
        text: "the crate".into(),
    });
    run.say(1, SessionEvent::TextDelta {
        text: " the build".into(),
    });
}

/// The script's second half: the Decision answered, the work finished,
/// the turn ended.
fn after(run: &mut Run, decision: &DecisionHandle) {
    let thread = run.thread;
    run.tick();
    let answer = DecisionAnswer::Allow { input: json!({}) };
    assert!(run.engine.respond_decision(thread, decision, answer).unwrap());
    let explorer = AgentKey::new(Provider::Codex, "conversation-1", "explorer");
    run.say(0, SessionEvent::ToolCompleted {
        id: "call-1".into(),
        output: "built".into(),
        is_error: false,
        result: Default::default(),
    });
    run.say(0, SessionEvent::Progress {
        event: ProgressEvent::Background {
            id: "task-1".into(),
            label: "dev server".into(),
            status: TaskStatus::Completed,
            detail: String::new(),
        },
    });
    run.say(0, SessionEvent::Activity(ActivityEvent::Status {
        key: explorer,
        state: AgentStatus::Idle,
    }));
    run.say(1, SessionEvent::TextDelta {
        text: " is green".into(),
    });
    run.say(1, SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    });
    run.tick();
    run.say(0, SessionEvent::TextDelta {
        text: " done.".into(),
    });
    run.say(0, SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    });
    run.tick();
    run.tick();
}

/// The script run whole on one Engine that never stops.
fn uninterrupted(origin: &Path, name: &str, thread: ThreadId, at: chrono::DateTime<chrono::Local>) -> (Value, Vec<(u64, Value)>, Process) {
    let mut run = Run::open(origin, scratch(name), thread, at);
    before(&mut run);
    // Where the other freezes, this one takes what was said.
    run.pump();
    let decision = run.decision();
    after(&mut run, &decision);
    let seen = run.seen();
    let told = run.processes.all.lock().unwrap().remove(0);
    (seen, run.mirror.inputs.clone(), told)
}

/// A Thread frozen mid-turn, written down, and continued by another
/// Engine on the same Store reads as one that never stopped: to a window
/// that kept its mirror, in its own state and digest, and in its log. The
/// successor publishes nothing of the hand-over; what it publishes next
/// follows the last `seq` its window saw. The Decision asked before the
/// restart is answered after it, and the answer reaches the provider.
#[test]
fn a_thread_continued_by_another_engine_reads_as_one_that_never_stopped() {
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("successor");
    let (expected, expected_inputs, expected_told) =
        uninterrupted(&origin, "successor-uninterrupted", thread, at);

    let mut run = Run::open(&origin, scratch("successor-restarted"), thread, at);
    before(&mut run);
    let decision = run.decision();
    let handoff = run.frozen();
    assert_eq!(handoff.threads().collect::<Vec<_>>(), vec![thread]);
    let carried = run.mirror.seq;
    let logged = fs::read(log_path(&run.dir, thread)).unwrap();
    let mut run = run.continued(handoff);
    assert_eq!(run.mirror.seq, carried, "the successor publishes nothing of the hand-over");
    assert_eq!(run.mirror.resets, 1, "nor starts its windows over");
    assert_eq!(
        fs::read(log_path(&run.dir, thread)).unwrap(),
        logged,
        "nor writes its log"
    );
    after(&mut run, &decision);

    assert!(
        run.mirror.inputs.iter().any(|(seq, _)| *seq == carried + 1),
        "what it publishes next follows the last seq its window saw"
    );
    same("inputs", &json!(run.mirror.inputs), &json!(expected_inputs));
    same("seen", &run.seen(), &expected);
    let told = run.processes.all.lock().unwrap().remove(0);
    assert_eq!(told.answers, expected_told.answers, "the answer reached the provider");
    assert_eq!(told.prompts, expected_told.prompts);
    assert_eq!(told.answers.len(), 1);
}

const HANDED: &str = "3f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const HELD: &str = "4f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";

/// A Codex Thread nobody watches, its turn running, with one of the
/// operator's prompts in its agent's queue and one held for the turn's end.
/// Nothing is kept of its log.
fn with_prompts(name: &str) -> Run {
    let (origin, thread) = parked_thread(name);
    let mut run = Run::open(&origin, scratch(&format!("{name}-restarted")), thread, chrono::Local::now());
    run.engine.set_watched(BTreeSet::new());
    let _ = run.engine.send(thread, "work".into());
    run.tick();
    run.say(0, SessionEvent::Init { session_id: "conversation-1".into(), model: "gpt-test".into() });
    run.say(0, SessionEvent::TextDelta { text: "at work".into() });
    run.tick();
    run.processes.room.store(1, Ordering::SeqCst);
    for (text, id, follow_up) in [("the handed one", HANDED, FollowUp::Steer), ("the held one", HELD, FollowUp::Queue)] {
        assert!(run.engine.queue_as(thread, text.into(), Some(id), follow_up));
        run.tick();
    }
    assert_eq!(run.processes.told(0).1, [HANDED], "one is with its agent");
    run.engine.threads[&thread].desk.let_go_unused(Duration::ZERO);
    run
}

/// The kind of each line of `run`'s log that names the prompt `id`.
fn lines_of(run: &mut Run, id: &str) -> Vec<String> {
    run.engine.threads.get_mut(&run.thread).unwrap().writer.write_now().unwrap();
    let log = fs::read_to_string(log_path(&run.dir, run.thread)).unwrap();
    let lines = log.lines().filter(|line| line.contains(id));
    lines.map(|line| serde_json::from_str::<Value>(line).unwrap()["type"].as_str().unwrap().into()).collect()
}

/// How often a search of what was said finds `words`.
fn found(run: &Run, words: &str) -> usize {
    let query = search::Request::Find { query: words.into() };
    match crate::store::Said::default().answer(&run.engine.store, &query).unwrap() {
        search::Reply::Found(found) => found.total,
        reply => panic!("{reply:?}"),
    }
}

/// The prompts it holds and has handed over go to the Engine that takes it
/// with what its log says of them, which is not read for that: one with an
/// agent is not written down as held for none, and each is read once, said
/// once and found once, through as many restarts as come.
#[test]
fn a_restart_leaves_each_prompt_of_an_unwatched_thread_where_it_was() {
    let mut run = with_prompts("unwatched-prompts");
    let [handed, held] = [HANDED, HELD].map(|id| lines_of(&mut run, id));
    assert_eq!(handed.last().unwrap(), "prompt_held", "{handed:?}");
    assert_eq!(held, ["prompt_held"]);
    assert_eq!(found(&run, "the handed one") + found(&run, "the held one"), 0, "neither was said yet");

    let mut run = run.restarts();
    run.tick();
    assert_eq!([lines_of(&mut run, HANDED), lines_of(&mut run, HELD)], [handed, held], "the log is told nothing");
    let mut run = run.restarts();
    run.say(0, SessionEvent::Queue(QueueEvent::Started { historical: false, client_id: HANDED.into(), text: None }));
    let ended = || SessionEvent::TurnEnded { outcome: TurnOutcome::Completed, cost_usd: None };
    run.say(0, ended());
    run.tick();
    run.tick();
    let mut run = run.restarts();
    run.say(0, ended());
    run.say(0, SessionEvent::Closed { reason: "exited".into() });
    run.tick();
    let mut run = run.restarts();
    run.tick();

    let (told, queued, _) = run.processes.told(0);
    assert_eq!((told, queued), (vec!["work".into(), "the held one".into()], vec![HANDED.into()]), "each once");
    assert_eq!(run.processes.all.lock().unwrap().len(), 1, "no other agent was started");
    for (words, id) in [("the handed one", HANDED), ("the held one", HELD)] {
        assert_eq!(found(&run, words), 1, "{words}");
        let lines = lines_of(&mut run, id);
        for kind in ["prompt_held", "prompt"] {
            assert_eq!(lines.iter().filter(|line| *line == kind).count(), 1, "{words}: {lines:?}");
        }
    }
    let mut run = Run::open(&run.dir, scratch("unwatched-prompts-died"), run.thread, chrono::Local::now());
    assert_eq!(run.engine.thread(run.thread).unwrap().queue().len(), 0);
    assert!(run.engine.take_retrieved_prompt(run.thread).is_none(), "none comes back");
}

/// A prompt its agent ended without waits for the Composer of whoever opens
/// the Thread. Let go to its digest and handed over, it comes back once.
#[test]
fn a_prompt_given_back_in_a_thread_let_go_comes_back_once_after_a_restart() {
    let mut run = with_prompts("let-go-prompt");
    let thread = run.thread;
    run.say(0, SessionEvent::Queue(QueueEvent::Started { historical: false, client_id: HANDED.into(), text: None }));
    run.tick();
    run.say(0, SessionEvent::Closed { reason: "exited".into() });
    run.tick();
    run.engine.threads.get_mut(&thread).unwrap().read_back_at = None;
    run.engine.publish();
    assert!(!run.engine.threads[&thread].held, "let go to its digest");
    let logged = lines_of(&mut run, HELD);

    let mut run = run.restarts();
    assert!(!run.engine.threads[&thread].held, "still");
    run.tick();
    assert_eq!(lines_of(&mut run, HELD), logged, "the log is told nothing");
    let mut back = std::iter::from_fn(|| run.engine.take_retrieved_prompt(thread)).map(|(text, _)| text);
    assert_eq!(back.next().as_deref(), Some("the held one"));
    assert_eq!(back.next(), None);
    run.tick();
    lines_of(&mut run, HELD);
    let mut run = Run::open(&run.dir, scratch("let-go-prompt-died"), thread, chrono::Local::now());
    assert!(run.engine.take_retrieved_prompt(thread).is_none(), "the window has it");
    assert_eq!(found(&run, "the held one"), 0, "no agent was told it");
}

/// Where the hand-off of the last build before this Thread was opened from
/// pages lies (`tests/fixtures/handoff-v1`), as `main` at 4bf08d4aa wrote
/// it: `before` run there on a Codex Thread with two turns behind it (1),
/// beside an idle one let go to its digest (2), then frozen, transferred and
/// written down. Its Store's path reads `@STORE@`.
const HANDED_OVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/handoff-v1");

/// That hand-off, taken in from the Store in `dir`, its two processes
/// running on.
fn taken_in(dir: PathBuf) -> Run {
    let at = chrono::DateTime::parse_from_rfc3339("2026-12-24T12:00:10+11:00").unwrap();
    let clock = ThreadFixture::install(at.with_timezone(&chrono::Local));
    let written = fs::read_to_string(format!("{HANDED_OVER}/handoff.json")).unwrap();
    let store = serde_json::to_string(&dir).unwrap();
    let written = written.replace("@STORE@", store.trim_matches('"'));
    serde_json::from_str::<EngineHandoff<Transferred>>(&written).unwrap().check().unwrap();
    let handoff = adopted(&written);

    let processes = Processes::default();
    let (spawn, gate) = Spawn::new(&processes);
    for _ in 0..2 {
        let mut started = spawn.started();
        started.freeze().unwrap();
    }
    let (engine, failures) =
        Engine::try_continue(Store::open(&dir).unwrap(), Box::new(spawn), Box::new(handoff::RefuseGiven), handoff)
            .unwrap();
    assert!(failures.is_empty(), "every Session thaws: {failures:?}");
    let thread = ThreadId::new(1);
    let mirror = Mirror::new(thread, engine.store.activity_limits());
    let mut run = Run { engine, processes, gate, dir, thread, mirror, clock };
    assert!(run.engine.take_messages().iter().all(|message| !matches!(
        message,
        ServerMessage::History { .. } | ServerMessage::Input { .. }
    )), "nothing of the hand-over is told");
    let history = run.history();
    run.mirror.hear(&history, run.engine.boot);
    assert_eq!(run.mirror.seq, 33, "what the old Server told its windows last");
    run
}

/// Its agents run on in the Engine that took them: nothing was cut short,
/// all it held is held, and the turn goes on to its end.
fn runs_on(mut run: Run) {
    let idle = ThreadId::new(2);
    let held = |run: &Run, thread| run.engine.threads[&thread].prompt_history.entries().to_vec();
    assert_eq!(held(&run, run.thread), ["first prompt", "second prompt", "build it"]);
    assert_eq!(held(&run, idle), ["asked long ago"]);
    assert!(!run.engine.threads[&idle].held, "still let go to its digest");
    let state = &run.engine.threads[&run.thread];
    assert!(state.session.is_some() && state.managed_subagents["sub-1"].session.is_some());
    let view = state.activity.view();
    assert!(view.main().busy(), "mid-turn");
    let working = view.children().iter().filter(|child| child.status() == AgentStatus::Working).count();
    assert_eq!(working, 2);

    let decision = run.decision();
    after(&mut run, &decision);
    assert_eq!(run.mirror.inputs[0].0, 34, "what follows follows what was told");
    let (_, _, answers) = run.processes.told(0);
    assert_eq!(answers.len(), 1, "the answer reached the provider that asked");
    let view = run.engine.threads[&run.thread].activity.view();
    assert_eq!(view.main().reply().as_deref(), Some(" done."));
    assert_eq!(view.main().transcript().turn_outcome(), Some(&TurnOutcome::Completed));
    let settled = view.children().iter().all(|child| child.status() == AgentStatus::Idle);
    assert!(settled, "what its Subagents said since is heard");
    run.engine.threads.get_mut(&run.thread).unwrap().writer.write_now().unwrap();
    let log = fs::read_to_string(log_path(&run.dir, run.thread)).unwrap();
    assert_eq!(log.matches("\"type\":\"turn_ended\"").count(), 3, "each turn ends once: {log}");
}

/// An update to this build from the last one that knew no pages loses no
/// agent: what it does not say is read off the log.
#[test]
fn a_hand_off_of_the_build_before_pages_is_taken_in_with_its_agents_running() {
    let dir = scratch("before-pages");
    copy_dir(&Path::new(HANDED_OVER).join("store"), &dir);
    runs_on(taken_in(dir));
}

/// So does one over logs this build rewrites as it opens them: no place in
/// the old file is one in the new.
#[test]
fn a_hand_off_over_logs_of_the_schema_before_is_taken_in_with_its_agents_running() {
    let dir = scratch("before-schema");
    copy_dir(&Path::new(HANDED_OVER).join("store"), &dir);
    let of = |schema: u32| format!("{{\"schema\":{schema},");
    let now = ferrite_core::thread_log::SCHEMA_VERSION;
    for thread in [1, 2] {
        let log = log_path(&dir, ThreadId::new(thread));
        let text = fs::read_to_string(&log).unwrap();
        let (_, rest) = text.split_once(',').unwrap();
        fs::write(&log, of(now - 1) + rest).unwrap();
    }
    let run = taken_in(dir);
    let log = fs::read_to_string(log_path(&run.dir, run.thread)).unwrap();
    assert!(log.starts_with(&of(now)), "it was rewritten");
    runs_on(run);
}

/// A restart that fails continues here: the Engine thaws what it froze,
/// and its Thread reads as one that never stopped.
#[test]
fn a_thread_continued_by_its_own_engine_reads_as_one_that_never_stopped() {
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("here");
    let (expected, expected_inputs, expected_told) =
        uninterrupted(&origin, "here-uninterrupted", thread, at);

    let mut run = Run::open(&origin, scratch("here-restarted"), thread, at);
    before(&mut run);
    let decision = run.decision();
    let Frozen { handoff, left } = run.engine.freeze();
    assert!(left.is_empty(), "every Thread freezes: {left:?}");
    let failures = run.engine.thaw(handoff);
    assert!(failures.is_empty(), "every Session thaws: {failures:?}");
    after(&mut run, &decision);

    assert_eq!(run.mirror.resets, 1, "its window never started over");
    same("inputs", &json!(run.mirror.inputs), &json!(expected_inputs));
    same("seen", &run.seen(), &expected);
    let told = run.processes.all.lock().unwrap().remove(0);
    assert_eq!(told.answers, expected_told.answers, "the answer reached the provider");
    assert_eq!(told.prompts, expected_told.prompts);
}

/// The log has what was said of a question that waits, so a window that opens
/// then is told only that it waits.
#[test]
fn a_question_that_waits_is_drawn_once_by_a_window_that_opens() {
    let (origin, thread) = parked_thread("asks");
    let mut run = Run::open(&origin, scratch("asks-watched"), thread, chrono::Local::now());
    let _ = run.engine.send(thread, "build it".into());
    run.started();
    run.say(0, SessionEvent::DecisionRequested {
        decision: Decision {
            delivery: ferrite_core::DecisionDelivery::Async,
            kind: Default::default(),
            policy: Default::default(),
            id: "ask-1".into(),
            tool_use_id: "call-1".into(),
            tool_name: "ask".into(),
            description: "Which crate?".into(),
            input: json!({}),
            suggestions: vec![],
        },
    });
    // What is said after it parts it from the end of the log.
    run.say(0, SessionEvent::TextDelta { text: "Meanwhile".into() });
    run.tick();

    let mut opened = Mirror::new(thread, run.engine.store.activity_limits());
    opened.hear(&run.history(), run.engine.boot);
    for mirror in [&run.mirror, &opened] {
        let view = mirror.activity.view();
        let rows = view.main().transcript().blocks().iter();
        let asked = rows.filter(|row| format!("{:?}", row.body).contains("Which crate?"));
        assert_eq!(asked.count(), 1);
        assert_eq!(view.pending_decisions().len(), 1);
    }
    run.engine.halt_sessions();
}

/// A Thread whose Session is still starting cannot be frozen: it is left
/// out, says why, and the Engine that follows reopens it as any restart
/// does. Nothing new starts while the restart is pending.
#[test]
fn a_thread_still_starting_is_left_out_and_reopened() {
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("starting");
    let mut run = Run::open(&origin, scratch("starting-restarted"), thread, at);
    let (_open, gate) = mpsc::channel::<()>();
    *run.gate.lock().unwrap() = Some(gate);
    assert_eq!(run.engine.send(thread, "build it".into()), Admission::Held);
    run.pump();

    let unfreezable = run.engine.unfreezable();
    assert!(
        matches!(unfreezable[..], [(id, Unfreezable::Starting)] if id == thread),
        "{unfreezable:?}"
    );
    assert!(unfreezable[0].1.passes(), "a start passes");
    run.engine.hold_for_restart(true);
    let refused = run.engine.start_managed_subagent(
        thread,
        ManagedSubagentSpec {
            provider: Provider::Codex,
            model: None,
            effort: None,
            title: None,
            role: None,
            task: "check".into(),
            cwd: None,
            cap: None,
            call_id: None,
            machine: None,
            notify_on_complete: false,
        },
        None,
    );
    assert_eq!(refused.unwrap_err().to_string(), handoff::RESTARTING);
    let checkout = scratch("starting-another");
    let opened = run.engine.open(Provider::Claude, WorkspaceChoice::Main { checkout });
    assert_eq!(opened.unwrap_err().to_string(), handoff::RESTARTING);

    let Frozen { handoff, left } = run.engine.freeze();
    assert!(matches!(left[..], [(id, Unfreezable::Starting)] if id == thread));
    assert_eq!(handoff.threads().count(), 0);
    let handoff = through_json(handoff);
    run.engine.halt_sessions();
    let Run { engine, processes, dir, .. } = run;
    drop(engine);

    let (spawn, _) = Spawn::new(&processes);
    let (mut engine, failures) =
        Engine::try_continue(
            Store::open(&dir).unwrap(),
            Box::new(spawn),
            Box::new(handoff::RefuseGiven),
            handoff,
        )
        .unwrap();
    assert!(failures.is_empty());
    assert!(!engine.threads.contains_key(&thread), "it is not taken over");
    assert_eq!(engine.store.open_threads().unwrap(), vec![thread], "it is still open");
    engine.revive(thread, None).unwrap();
    engine.await_openings();
    assert!(engine.threads[&thread].session.is_none(), "it reopens with nothing running");
}

/// A Thread holding a path that is not Unicode, a managed Subagent's cwd
/// or a checkout it follows, has no JSON for it: the freeze leaves it out
/// and says why. Only it: the Thread beside it is handed over, and the
/// hand-off is written down whole.
#[test]
fn a_thread_whose_record_cannot_be_written_down_is_left_out_alone() {
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("unwritable");
    let mut run = Run::open(&origin, scratch("unwritable-restarted"), thread, at);
    let sent = run.engine.send(thread, "build it".into());
    assert!(matches!(sent, Admission::Delivered | Admission::Held), "{sent:?}");
    run.started();
    let spec = ManagedSubagentSpec {
        provider: Provider::Codex,
        model: None,
        effort: None,
        title: Some("checker".into()),
        role: None,
        task: "check the build".into(),
        cwd: None,
        cap: None,
        call_id: None,
        machine: None,
        notify_on_complete: false,
    };
    run.engine.start_managed_subagent(thread, spec, None).unwrap();
    for _ in 0..2_000 {
        if run.engine.unfreezable().is_empty() {
            break;
        }
        run.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(run.engine.unfreezable().is_empty(), "{:?}", run.engine.unfreezable());
    let checkout = scratch("unwritable-beside");
    let beside = run.engine.open(Provider::Codex, WorkspaceChoice::Main { checkout }).unwrap();

    let state = run.engine.threads.get_mut(&thread).unwrap();
    let listed = vec![scratch("unwritable-follow").join(not_unicode())];
    state.follow.gathered.observe_listing(listed, Instant::now(), None);
    left_out_alone(&mut run, thread, beside);

    let state = run.engine.threads.get_mut(&thread).unwrap();
    state.follow.gathered.observe_listing(Vec::new(), Instant::now(), None);
    let managed = state.managed_subagents.values_mut().next().unwrap();
    managed.cwd = Some(not_unicode());
    left_out_alone(&mut run, thread, beside);
    run.engine.halt_sessions();
}

/// A Thread left out of the hand-off ends within the freeze, before the
/// boot is copied: what its Session and its managed Subagent said last is
/// taken into its log and its window, then each hears its Session close.
/// Nothing the boot holds changes once copied, and a restart that then
/// fails leaves the Thread ended, not working with no Session.
#[test]
fn a_thread_left_out_ends_within_the_freeze_heard_to_its_last_word() {
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("left-out");
    let mut run = Run::open(&origin, scratch("left-out-restarted"), thread, at);
    before(&mut run);
    let state = run.engine.threads.get_mut(&thread).unwrap();
    let listed = vec![scratch("left-out-follow").join(not_unicode())];
    state.follow.gathered.observe_listing(listed, Instant::now(), None);

    let Frozen { handoff, left } = run.engine.freeze();
    assert!(
        matches!(left[..], [(id, Unfreezable::Record(_))] if id == thread),
        "{left:?}"
    );
    let copied = boot(&run.engine);
    run.hear();
    assert_eq!(boot(&run.engine), copied, "nothing the boot holds changes once copied");
    let state = &run.engine.threads[&thread];
    assert!(state.session.is_none(), "its Session ended");
    assert!(
        state
            .managed_subagents
            .values()
            .all(|managed| managed.session.is_none() && managed.status.is_terminal()),
        "and its managed Subagent's"
    );
    let heard = held(state);
    assert!(heard["main"].to_string().contains("the crate"), "{heard}");
    assert!(heard["children"].to_string().contains("the build"), "{heard}");
    assert!(!state.activity.view().main().busy(), "it heard its Session close");
    assert!(!run.mirror.activity.view().main().busy(), "and so did its window");
    let told = mirrored(&run.mirror);
    assert!(told["main"].to_string().contains("the crate"), "{told}");

    assert!(run.engine.thaw(handoff).is_empty());
    run.tick();
    let state = &run.engine.threads[&thread];
    assert!(
        state.session.is_some() || !state.activity.view().main().busy(),
        "not working with no Session"
    );
    run.engine.halt_sessions();
    let Run { engine, processes, dir, .. } = run;
    drop(engine);

    let (spawn, _) = Spawn::new(&processes);
    let mut engine = Engine::try_new(Store::open(&dir).unwrap(), Box::new(spawn)).unwrap();
    engine.revive(thread, None).unwrap();
    engine.await_openings();
    let logged = held(&engine.threads[&thread]);
    assert!(logged["main"].to_string().contains("the crate"), "its log holds it: {logged}");
    assert!(logged["children"].to_string().contains("the build"), "{logged}");
}

/// What the boot holds beyond its Threads, as a hand-off copies it.
fn boot(engine: &Engine) -> Value {
    json!({
        "revision": engine.revision,
        "notifications": serde_json::to_value(&engine.notifications).unwrap(),
        "attention": serde_json::to_value(&engine.attention_count).unwrap(),
    })
}

/// Freeze `run`: `thread` alone is left out, what it holds having no JSON,
/// and `beside` is handed over, written down whole. Then thaw it.
fn left_out_alone(run: &mut Run, thread: ThreadId, beside: ThreadId) {
    let Frozen { handoff, left } = run.engine.freeze();
    assert!(
        matches!(left[..], [(id, Unfreezable::Record(_))] if id == thread),
        "{left:?}"
    );
    let read = adopted(&written(&handoff));
    assert_eq!(read.threads().collect::<Vec<_>>(), vec![beside]);
    assert!(run.engine.thaw(handoff).is_empty(), "it thaws");
}

#[cfg(windows)]
fn not_unicode() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(&[0xD800]).into()
}

#[cfg(unix)]
fn not_unicode() -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(b"\xff").into()
}

/// An idle Thread whose Session has ended is handed over too: its window's
/// `seq` and its Activity go on, and its next Session starts as ever.
#[test]
fn an_idle_thread_with_no_session_keeps_its_seq_and_activity() {
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("idle");
    let mut run = Run::open(&origin, scratch("idle-restarted"), thread, at);
    assert_eq!(run.engine.send(thread, "say hi".into()), Admission::Delivered);
    run.tick();
    run.say(0, SessionEvent::Init {
        session_id: "conversation-1".into(),
        model: "gpt-test".into(),
    });
    run.say(0, SessionEvent::TextDelta { text: "Hi".into() });
    run.say(0, SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    });
    run.say(0, SessionEvent::Closed {
        reason: "exited".into(),
    });
    run.tick();
    assert!(run.engine.threads[&thread].session.is_none());
    let before = held(&run.engine.threads[&thread]);

    let handoff = run.frozen();
    let carried = run.mirror.seq;
    let mut run = run.continued(handoff);
    assert_eq!(run.mirror.seq, carried);
    assert_eq!(held(&run.engine.threads[&thread]), before);

    assert_eq!(run.engine.send(thread, "again".into()), Admission::Delivered);
    run.tick();
    assert!(
        run.mirror.inputs.iter().any(|(seq, _)| *seq == carried + 1),
        "what it publishes next follows the last seq its window saw"
    );
    assert_eq!(run.mirror.resets, 1);
    assert_eq!(run.processes.told(1).0, vec!["again".to_string()], "a new Session took it");
}

/// A Thread pinned to a held account is on it still in the Engine that
/// continues it: its next Session starts there, not on the CLI's sign-in.
/// The active accounts go with it.
#[test]
fn a_thread_keeps_its_account_across_a_restart() {
    use ferrite_core::account::{Account, AccountId};
    let at = chrono::Local::now();
    let (origin, thread) = parked_thread("account");
    let mut run = Run::open(&origin, scratch("account-restarted"), thread, at);
    let work = Account::Held(AccountId::new("work"));
    run.engine.pin_account(thread, Some(work.clone())).unwrap();
    let mut active = ferrite_core::account::ActiveAccounts::default();
    active.set(Provider::Claude, Account::Held(AccountId::new("home")), 1);
    run.engine.set_active_accounts(active.clone());
    let Frozen { handoff, left } = run.engine.freeze();
    assert!(left.is_empty());
    let handoff = through_json(handoff);
    let Run { engine, processes, dir, .. } = run;
    drop(engine);
    let (spawn, _gate) = Spawn::new(&processes);
    let (engine, failures) = Engine::try_continue(
        Store::open(&dir).unwrap(),
        Box::new(spawn),
        Box::new(handoff::RefuseGiven),
        handoff,
    )
    .unwrap();
    assert!(failures.is_empty());
    assert_eq!(engine.threads[&thread].account, work);
    assert_eq!(engine.active_accounts, active, "what a Subagent thaws on, before the Server says");
}

/// `actual` is `expected`; where it is not, the first place they part.
fn same(path: &str, actual: &Value, expected: &Value) {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            for key in expected.keys().chain(actual.keys()) {
                let missing = Value::String("<missing>".into());
                let at = format!("{path}.{key}");
                same(&at, actual.get(key).unwrap_or(&missing), expected.get(key).unwrap_or(&missing));
            }
        }
        (Value::Array(actual), Value::Array(expected)) => {
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                same(&format!("{path}[{index}]"), actual, expected);
            }
            assert_eq!(actual.len(), expected.len(), "{path}: as many");
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

/// The hand-off as a successor reads it: transferred, written down, read
/// and adopted.
fn through_json(handoff: EngineHandoff) -> EngineHandoff {
    let written = written(&handoff);
    // The same descriptors, which `exec` would have left open.
    #[cfg(unix)]
    std::mem::forget(handoff);
    adopted(&written)
}

/// `handoff` as this process, its successor, reads it.
pub(super) fn written(handoff: &EngineHandoff) -> String {
    #[cfg(windows)]
    let transferred = {
        use std::os::windows::io::BorrowedHandle;
        // SAFETY: the pseudo-handle of this process is valid for its life.
        let this = unsafe {
            BorrowedHandle::borrow_raw(windows_sys::Win32::System::Threading::GetCurrentProcess())
        };
        handoff.transfer(this).unwrap()
    };
    #[cfg(unix)]
    let transferred = handoff.transfer();
    serde_json::to_string(&transferred).unwrap()
}

pub(super) fn adopted(written: &str) -> EngineHandoff {
    let read: EngineHandoff<Transferred> = serde_json::from_str(written).unwrap();
    // SAFETY: every handle it names was transferred into this process for
    // it, and nothing else here owns one.
    unsafe { read.adopt() }.unwrap()
}

/// A Session around a real process that rests until it is ended, as a CLI
/// between turns does: its freeze hands the process over, running.
struct Resting {
    process: crate::providers::process::Process,
    pipes: Option<(Held, Held, Held)>,
    events: Receiver<SessionEvent>,
    /// Held, so its events never read as ended.
    _said: mpsc::Sender<SessionEvent>,
}

impl Resting {
    fn start() -> Self {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "ping -n 120 127.0.0.1 >NUL"]);
            command
        } else {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", "sleep 120"]);
            command
        };
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let (process, (stdin, stdout, stderr)) =
            crate::providers::process::Process::tree(command).unwrap();
        let (said, events) = mpsc::channel();
        Resting {
            process,
            pipes: Some((stdin.unwrap().into(), stdout.unwrap().into(), stderr.unwrap().into())),
            events,
            _said: said,
        }
    }
}

impl Session for Resting {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }
    fn send(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn respond_to_decision(&mut self, _: &str, _: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }
    fn pid(&self) -> Option<u32> {
        Some(self.process.id())
    }
    fn freezable(&self) -> io::Result<()> {
        Ok(())
    }
    fn freeze(&mut self) -> io::Result<SessionHandoff> {
        let (stdin, stdout, stderr) = self.pipes.take().expect("frozen once");
        Ok(SessionHandoff::Cli(CliHandoff {
            provider: Provider::Codex,
            process: self.process.release(stdin, stdout, stderr)?,
            unread: Vec::new(),
            adapter: Value::Null,
        }))
    }
}

/// Starts a resting process for each Session, and thaws none.
struct Rests;

impl Spawner for Rests {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        Ok(Box::new(Resting::start()))
    }
}

/// A Thread the Engine that follows cannot take over is reopened as any
/// restart reopens it, and the process its Session handed over, running,
/// is ended: on Unix as on Windows, where only the last handle to its job
/// closing would have ended it.
#[test]
fn a_thread_not_taken_over_ends_the_process_it_handed_over() {
    let (origin, thread) = parked_thread("refused");
    let dir = scratch("refused-restarted");
    copy_dir(&origin, &dir);
    let mut engine = Engine::try_new(Store::open(&dir).unwrap(), Box::new(Rests)).unwrap();
    engine.revive(thread, None).unwrap();
    engine.await_openings();
    assert_eq!(engine.send(thread, "rest".into()), Admission::Delivered);
    let pid = engine.threads[&thread]
        .session
        .as_ref()
        .and_then(SessionLifecycle::session)
        .and_then(|session| session.pid())
        .expect("its process");
    let Frozen { handoff, left } = engine.freeze();
    assert!(left.is_empty(), "{left:?}");
    let handoff = through_json(handoff);
    drop(engine);
    assert!(!ended_within(pid, Duration::from_millis(200)), "its process runs on, handed over");
    // The successor finds its log written by a later Ferrite.
    fs::write(log_path(&dir, thread), "{\"schema\":999}\n").unwrap();

    let (_engine, failures) =
        Engine::try_continue(
            Store::open(&dir).unwrap(),
            Box::new(Rests),
            Box::new(handoff::RefuseGiven),
            handoff,
        )
        .unwrap();

    assert!(
        matches!(failures[..], [ThawFailure { thread: id, subagent: None, .. }] if id == thread),
        "{failures:?}"
    );
    assert!(ended_within(pid, Duration::from_secs(10)), "the process it handed over is ended");
}

/// Whether process `pid` has ended, waiting up to `within`.
#[cfg(windows)]
fn ended_within(pid: u32, within: Duration) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    // SAFETY: plain calls on a handle opened here and closed before return.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return true;
        }
        let ended = WaitForSingleObject(process, within.as_millis() as u32) == WAIT_OBJECT_0;
        CloseHandle(process);
        ended
    }
}

/// Whether process `pid` has ended, waiting up to `within`: ended, it was
/// reaped, so its pid names no process.
#[cfg(unix)]
fn ended_within(pid: u32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        // SAFETY: signal 0 only asks whether the pid names a process.
        if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A Store holding one parked Codex Thread, working in a checkout of its
/// own: each run copies it, so every Engine reads the same Thread.
fn parked_thread(name: &str) -> (PathBuf, ThreadId) {
    let root = scratch(name);
    let checkout = root.join("checkout");
    fs::create_dir_all(&checkout).unwrap();
    let origin = root.join("origin");
    let store = Store::open(&origin).unwrap();
    let binding = WorkspaceBinding::Main { checkout };
    let (thread, _) = store.create(Provider::Codex, None, binding).unwrap();
    store.quit(Duration::from_secs(5));
    drop(store);
    (origin, thread)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-handoff-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn log_path(dir: &Path, thread: ThreadId) -> PathBuf {
    dir.join(thread.to_string()).join("log.jsonl")
}

/// Every record of the Thread's log, in order.
fn log(dir: &Path, thread: ThreadId) -> Value {
    let log = fs::read_to_string(log_path(dir, thread)).unwrap();
    let records = log.lines().map(|line| normal(serde_json::from_str(line).unwrap()));
    Value::Array(records.collect())
}

/// What an Activity holds, as a window would read it.
fn mirrored(mirror: &Mirror) -> Value {
    let runtime = serde_json::to_value(mirror.activity.runtime()).unwrap();
    dump(mirror.activity.view(), runtime)
}

/// What the Engine holds of `thread`: of its Subagents, no row.
fn held(thread: &Thread) -> Value {
    dump(thread.activity.view(), serde_json::to_value(thread.activity.runtime()).unwrap())
}

fn dump(view: ActivityView, runtime: Value) -> Value {
    let blocks = |transcript: &Transcript| -> Vec<String> {
        transcript
            .blocks()
            .iter()
            .map(|block| normal_text(&format!("{:?} {:?}", block.id, block.body)))
            .collect()
    };
    let children: Vec<Value> = view
        .children()
        .iter()
        .map(|child| {
            json!({
                "key": child.key().as_str(),
                "status": format!("{:?}", child.status()),
                "blocks": blocks(child.transcript()),
                "last": view.subject(&child.subject()).and_then(|child| child.last_words()),
            })
        })
        .collect();
    json!({
        "main": blocks(view.main().transcript()),
        "status": format!("{:?}", view.main().status()),
        "children": children,
        "runtime": normal(runtime),
    })
}

/// `value` with what counts a process-wide or a wall clock made alike: a
/// Session's generation, a client id, a file's modification time.
fn normal(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| match key.as_str() {
                    "generation" => (key, json!("G")),
                    "written_ms" => (key, Value::Null),
                    _ => (key, normal(value)),
                })
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.into_iter().map(normal).collect()),
        Value::String(text) => Value::String(normal_text(&text)),
        value => value,
    }
}

/// `text` with every client id, and every generation it names, made alike.
fn normal_text(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        if let Some(length) = client_id_at(rest) {
            out.push_str("<id>");
            rest = &rest[length..];
        } else if let Some(tail) = rest.strip_prefix("generation") {
            let separated = tail.trim_start_matches([':', ' ', '=', '"']);
            let after = separated.trim_start_matches(|c: char| c.is_ascii_digit());
            out.push_str("generation");
            out.push_str(&tail[..tail.len() - separated.len()]);
            if after.len() < separated.len() {
                out.push('G');
            }
            rest = after;
        } else {
            out.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    out
}

/// The length of the client id `text` starts with (`client_id`), if it
/// starts with one.
fn client_id_at(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = 0;
    for (index, run) in [8, 4, 4, 4, 12].into_iter().enumerate() {
        if index > 0 {
            if bytes.get(at) != Some(&b'-') {
                return None;
            }
            at += 1;
        }
        if !bytes.get(at..at + run)?.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        at += run;
    }
    Some(at)
}

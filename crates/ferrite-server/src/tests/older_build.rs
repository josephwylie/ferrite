//! A restart from one build of the Server into another. What the old one
//! hands over was written by code this build does not have, so it is a
//! document from outside: `fixtures/handoff-<version>.json` holds one, with
//! the Store beside it, as the build it names wrote them.
//!
//! To make one, check out that build, put this file in it and run
//! `write_a_hand_off` with `FERRITE_HANDOFF_FIXTURE` naming the file.

use super::restart::{until_let_go, heard, InProcess, Relaunched};
use super::*;
use ferrite_core::prompt_queue::{Delivery, FollowUp};
use ferrite_core::{QueueEvent, QueuedPrompt};
use ferrite_engine::engine::EngineHandoff;
use ferrite_engine::providers::handoff::{ProcessHandoff, Transferred};

const CLAUDE_STEERS: &str = "1a2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const CLAUDE_WAITS: &str = "2a2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const CODEX_STEERS: &str = "3a2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const CODEX_QUEUED: &str = "4a2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";

/// The Store's directory in a fixture, wherever it is laid out.
const HOME: &str = "@HOME@";

/// `text`, JSON that names paths under `home`, with those paths at `HOME`.
fn placeless(text: &str, home: &Path) -> String {
    let quoted = |text: &str| serde_json::to_string(text).unwrap().trim_matches('"').to_string();
    let home = quoted(&home.display().to_string());
    let mut parts = text.split(home.as_str());
    let mut placeless = parts.next().unwrap().to_string();
    for part in parts {
        let (path, rest) = part.split_at(part.find('"').unwrap_or(0));
        placeless += &format!("{HOME}{}{rest}", path.replace(r"\\", "/"));
    }
    placeless
}

/// What is done to a hand-off's file once it is written.
type Between = Box<dyn FnMut(&Path) -> io::Result<()>>;

/// A successor that reaches its hand-off after `between` did.
struct Interposed {
    successor: InProcess,
    between: Between,
}

impl handoff::Successor for Interposed {
    fn transfer(&self, handoff: &EngineHandoff) -> io::Result<EngineHandoff<Transferred>> {
        self.successor.transfer(handoff)
    }
    fn predecessor(&self) -> io::Result<Option<Transferred>> {
        self.successor.predecessor()
    }
    fn taken(&mut self, file: &Path) -> io::Result<()> {
        (self.between)(file)?;
        self.successor.taken(file)
    }
    fn replace(&mut self, handoff: &EngineHandoff) -> io::Result<()> {
        self.successor.replace(handoff)
    }
}

/// A Server whose restart leaves `between` with the hand-off's file, before
/// its successor reads it.
fn serve_interposed(
    dir: PathBuf,
    between: impl FnMut(&Path) -> io::Result<()> + Clone + Send + 'static,
) -> (Harness, Receiver<Relaunched>) {
    let (relaunches, relaunched) = mpsc::channel();
    let harness = serve_configured(
        dir,
        None,
        Tuning::default(),
        Box::new(move |server| {
            server.relaunch = Box::new(move |executable: &Path, _: &Path| {
                let successor = InProcess { executable: executable.to_owned(), relaunched: relaunches.clone() };
                Ok(Box::new(Interposed { successor, between: Box::new(between.clone()) }) as Box<dyn handoff::Successor>)
            });
        }),
    );
    (harness, relaunched)
}

/// Two Threads mid-turn, each with two of the operator's prompts not read
/// yet. Claude was handed one that steers and has not said so, and another
/// waits for the turn's end. Codex took one that steers, and has the other in
/// its queue.
#[test]
#[ignore = "writes a fixture"]
fn write_a_hand_off() {
    let out = std::env::var("FERRITE_HANDOFF_FIXTURE").expect("where to write it");
    std::fs::write(out, serde_json::to_string_pretty(&hand_off("write-handoff")).unwrap() + "\n").unwrap();
}

/// That fixture, as this build writes it.
fn hand_off(name: &str) -> serde_json::Value {
    let dir = scratch(name);
    let text = Arc::<Mutex<String>>::default();
    let written = Arc::clone(&text);
    let (harness, relaunched) = serve_interposed(dir.clone(), move |file| {
        *written.lock().unwrap() = std::fs::read_to_string(file)?;
        Ok(())
    });
    let mut window = attach(&harness.address);
    let mut opens = |provider| {
        let workspace = WireChoice::Main { checkout: harness.dir.clone() };
        match window.command(1, Op::Open { provider, workspace }) {
            ServerMessage::Reply { ok: Some(Done::Thread { thread }), .. } => (thread, harness.sessions.recv_timeout(PATIENCE).unwrap()),
            reply => panic!("open failed: {reply:?}"),
        }
    };
    let ((claude, claudes), (codex, codexs)) = (opens(Provider::Claude), opens(Provider::Codex));
    let mut asked = 10;
    let mut ask = |window: &mut Window, op: Op| {
        asked += 1;
        let reply = window.command(asked, op);
        assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    };
    for (thread, provider, session, said) in [(claude, &claudes, "claude-session", "CLAUDE BEFORE "), (codex, &codexs, "codex-thread", "CODEX BEFORE ")] {
        window.watch(thread);
        provider.send(SessionEvent::Init { session_id: session.into(), model: "a-model".into() }).unwrap();
        ask(&mut window, Op::Send { thread, text: "work".into(), prompt_id: None });
        provider.send(super::text(said)).unwrap();
        window.until(heard(thread, said.trim()));
    }
    let queue = |thread, text: &str, id: &str, follow_up| Op::Queue { thread, text: text.into(), prompt_id: Some(id.into()), follow_up };
    ask(&mut window, queue(claude, "CLAUDE STEERS", CLAUDE_STEERS, FollowUp::Steer));
    ask(&mut window, queue(claude, "CLAUDE WAITS", CLAUDE_WAITS, FollowUp::Queue));
    ask(&mut window, queue(codex, "CODEX STEERS", CODEX_STEERS, FollowUp::Steer));
    ask(&mut window, queue(codex, "CODEX QUEUED", CODEX_QUEUED, FollowUp::Steer));
    for (native, id, text) in [(format!("steer:{CODEX_STEERS}"), CODEX_STEERS, "CODEX STEERS"), ("native".into(), CODEX_QUEUED, "CODEX QUEUED")] {
        let taken = QueuedPrompt { id: native, client_id: id.into(), text: text.into() };
        codexs.send(SessionEvent::Queue(QueueEvent::Accepted(taken))).unwrap();
    }
    window.until(|window| window.mirrors.view(codex).is_some_and(|view| {
        view.queue().iter().filter(|item| item.delivery != Delivery::Sending).count() == 2
    }));

    window.command(5, Op::Restart { when: When::Now });
    let Relaunched { taken, .. } = relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    assert_eq!(harness.server.join().unwrap(), 0);
    let store: BTreeMap<String, String> = files(&dir.join("threads"), "")
        .into_iter()
        .filter(|(name, _)| !name.ends_with(".lock"))
        .map(|(name, text)| (name, placeless(&text, &dir)))
        .collect();
    let text = placeless(&text.lock().unwrap(), &dir);
    drop(taken);
    serde_json::json!({ "handoff": text, "store": store })
}

/// What the files under `dir` hold, by their names from there.
fn files(dir: &Path, within: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let name = format!("{within}{}", entry.file_name().to_string_lossy());
        if entry.file_type().unwrap().is_dir() {
            found.extend(files(&entry.path(), &format!("{name}/")));
        } else if let Ok(text) = std::fs::read_to_string(entry.path()) {
            found.push((name, text));
        }
    }
    found
}

/// Main at 4bf08d4aa, the last build before a prompt was a line in the log.
const BEFORE_HELD_PROMPTS: &str = include_str!("fixtures/handoff-1.json");
/// `perf/pump-prompts` at b461aa816, the last build that read each log whole.
const BEFORE_PAGES: &str = include_str!("fixtures/handoff-2.json");

/// `fixture`'s Store laid out in `dir`, and its hand-off beside it.
fn lay_out(fixture: &str, dir: &Path) -> PathBuf {
    let home = serde_json::to_string(&dir.display().to_string()).unwrap();
    let placed = |text: &serde_json::Value| text.as_str().unwrap().replace(HOME, home.trim_matches('"'));
    let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
    let store = dir.join("threads");
    for (name, text) in fixture["store"].as_object().unwrap() {
        let file = store.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, placed(text)).unwrap();
    }
    let file = store.join("handoff.json");
    std::fs::write(&file, placed(&fixture["handoff"])).unwrap();
    file
}

/// The Server is updated while two agents work, and each has a prompt it has
/// not said it read and one for later. Both agents work on, and each reads
/// each prompt once.
#[test]
fn an_update_from_the_build_before_held_prompts_keeps_the_agents_and_their_prompts() {
    keeps_the_agents_and_their_prompts(BEFORE_HELD_PROMPTS, scratch("older-build"));
}

/// The same from the build that had held prompts in the log and no pages,
/// whose hand-off leaves it to the log to say which it holds.
#[test]
fn an_update_from_the_build_before_pages_keeps_the_agents_and_their_prompts() {
    keeps_the_agents_and_their_prompts(BEFORE_PAGES, scratch("older-build-prompts"));
}

fn keeps_the_agents_and_their_prompts(fixture: &str, dir: PathBuf) {
    let file = lay_out(fixture, &dir);
    let (spawn, sessions) = Spawn::new(None);
    let [claude, codex] = [0, 1].map(|index| {
        let (provider, events) = doorbell::channel();
        spawn.parked.pipes.lock().unwrap().insert(index, events);
        spawn.parked.started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        provider
    });
    let taken = handoff::take(&file, Some(std::process::id())).unwrap();
    let next = dir.join("next");
    std::fs::create_dir_all(&next).unwrap();
    let peers = Arc::new(crate::peers::Peers::new(dir.clone()));
    let harness = launch(dir.clone(), &next, (spawn, sessions), peers, taken, Tuning::default(), Box::new(|_| {}));
    let mut window = attach(&harness.address);
    let [first, second] = [1, 2].map(ThreadId::new);
    for (thread, provider, said) in [(first, &claude, "CLAUDE AFTER"), (second, &codex, "CODEX AFTER")] {
        window.watch(thread);
        provider.send(super::text(said)).unwrap();
        window.until(heard(thread, said));
    }
    assert!(harness.sessions.try_recv().is_err(), "no agent was started again");
    let queued = |window: &Window, thread| -> Vec<(String, Delivery)> {
        let queue = window.mirrors.view(thread).unwrap().queue().to_vec();
        queue.into_iter().map(|item| (item.text, item.delivery)).collect()
    };
    assert_eq!(queued(&window, first), [("CLAUDE WAITS".into(), Delivery::Queued), ("CLAUDE STEERS".into(), Delivery::Sending)]);
    assert_eq!(queued(&window, second), [("CODEX QUEUED".into(), Delivery::Queued), ("CODEX STEERS".into(), Delivery::Steering)]);

    let reads = |provider: &doorbell::Sender<SessionEvent>, id: &str| {
        let read = QueueEvent::Started { historical: false, client_id: id.into(), text: None };
        provider.send(SessionEvent::Queue(read)).unwrap();
    };
    let ends = |provider: &doorbell::Sender<SessionEvent>| {
        provider.send(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None }).unwrap();
    };
    reads(&claude, CLAUDE_STEERS);
    ends(&claude);
    assert_eq!(told_prompts(&harness, 1), ["CLAUDE WAITS"]);
    reads(&codex, CODEX_STEERS);
    ends(&codex);
    reads(&codex, CODEX_QUEUED);
    for (thread, said) in [(first, ["CLAUDE STEERS", "CLAUDE WAITS"]), (second, ["CODEX STEERS", "CODEX QUEUED"])] {
        for said in said {
            window.until(heard(thread, said));
        }
        window.until(|window| queued(window, thread).is_empty());
        let back = window.command(1, Op::TakeRecovered { thread });
        assert!(!matches!(back, ServerMessage::Reply { ok: Some(Done::Recovered { .. }), .. }), "{back:?}");
    }
    window.command(2, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
    assert_eq!(harness.told.lock().unwrap().heard, ["CLAUDE WAITS"], "nothing went out twice");
    for (thread, said) in [(first, "CLAUDE STEERS"), (first, "CLAUDE WAITS"), (second, "CODEX STEERS"), (second, "CODEX QUEUED")] {
        assert_eq!(super::restart::logged(&dir, thread, said), 1, "{said} is history once");
        let log = std::fs::read_to_string(dir.join("threads").join(thread.to_string()).join("log.jsonl")).unwrap();
        let held = log.lines().filter(|line| line.contains("prompt_held") && line.contains(said)).count();
        assert_eq!(held, 1, "{said} is held once");
    }
}

/// A hand-off of this build says all that one of the build before it did, so
/// that build reads it too, where an update is taken back.
#[test]
fn the_build_before_finds_all_it_said_in_a_hand_off_of_this_one() {
    let handoff = |fixture: &serde_json::Value| {
        let mut handoff: serde_json::Value = serde_json::from_str(fixture["handoff"].as_str().unwrap()).unwrap();
        // What its windows were told, of as many kinds as the moment had.
        handoff["server"]["rings"] = serde_json::Value::Null;
        handoff
    };
    lacks_nothing("", &handoff(&hand_off("lacks-nothing")), &handoff(&serde_json::from_str(BEFORE_PAGES).unwrap()));
}

/// Every key of `theirs` is in `ours`, with a value of its kind, but for the
/// one that build defaults.
fn lacks_nothing(path: &str, ours: &serde_json::Value, theirs: &serde_json::Value) {
    use serde_json::Value;
    match (ours, theirs) {
        (Value::Object(ours), Value::Object(theirs)) => {
            for (key, theirs) in theirs.iter().filter(|(key, _)| *key != "went_on") {
                let ours = ours.get(key).unwrap_or_else(|| panic!("{path}.{key} is missing"));
                lacks_nothing(&format!("{path}.{key}"), ours, theirs);
            }
        }
        (Value::Array(ours), Value::Array(theirs)) => {
            for (at, (ours, theirs)) in ours.iter().zip(theirs).enumerate() {
                lacks_nothing(&format!("{path}[{at}]"), ours, theirs);
            }
        }
        // Nothing is said of the kind of what is not there.
        (Value::Null, _) | (_, Value::Null) => {}
        _ => {
            let kinds = [ours, theirs].map(std::mem::discriminant);
            assert_eq!(kinds[0], kinds[1], "{path} is {ours} for {theirs}");
        }
    }
}

/// The same on macOS and Linux, where the old Server became this one by
/// `exec` and there is none to refuse the hand-off to. The agents it names
/// end, so none works on with nobody to hear it. The Server starts afresh on
/// the Store: each Thread is open again with what was said in it, and what no
/// agent had is back for the Composer.
#[test]
fn an_unreadable_hand_off_with_no_server_to_go_back_to_ends_its_agents() {
    let dir = scratch("unread-exec");
    let file = lay_out(BEFORE_HELD_PROMPTS, &dir);
    let mut runs_on = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" });
    if cfg!(windows) {
        runs_on.args(["-n", "120", "127.0.0.1"]);
    } else {
        runs_on.arg("120");
    }
    let agent = ProcessHandoff::started(runs_on).unwrap();
    let runs = handoff::Predecessor::by_pid(agent.pid).expect("the agent runs");
    let mut document: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    document["version"] = 99.into();
    document["processes"] = serde_json::to_value([agent]).unwrap();
    std::fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(!runs.exited(Duration::ZERO));

    let taken = handoff::take(&file, None).unwrap();
    assert!(runs.exited(PATIENCE), "its agent ended");
    assert!(!file.exists(), "no later Server reads it");

    let next = dir.join("next");
    std::fs::create_dir_all(&next).unwrap();
    let peers = Arc::new(crate::peers::Peers::new(dir.clone()));
    let harness = launch(dir.clone(), &next, Spawn::new(None), peers, taken, Tuning::default(), Box::new(|_| {}));
    let mut window = attach(&harness.address);
    for (thread, said) in [(1, "CLAUDE BEFORE"), (2, "CODEX BEFORE")] {
        window.watch(ThreadId::new(thread));
        window.until(heard(ThreadId::new(thread), said));
    }
    let first = ThreadId::new(1);
    window.until(|window| window.mirrors.view(first).is_some_and(|view| view.recovered().is_some()));
    let mut back = Vec::new();
    while let ServerMessage::Reply { ok: Some(Done::Recovered { text, .. }), .. } =
        window.command(1, Op::TakeRecovered { thread: first })
    {
        back.push(text);
    }
    assert!(back.contains(&"CLAUDE WAITS".to_string()), "{back:?}");
    window.command(2, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
}

/// A build is offered a hand-off it cannot read, as one from a build with
/// other fields is, wherever in it that shows. It takes nothing: the Server
/// that wrote it says it did not restart, and its agent works on.
#[test]
fn a_hand_off_the_next_build_cannot_read_costs_no_agent() {
    let spoils: [(&str, fn(&mut serde_json::Value)); 8] = [
        ("version", |document| document["version"] = 99.into()),
        ("schema", |document| document["log_schema"] = 9_999.into()),
        ("server", |document| document["server"] = serde_json::Value::Null),
        ("thread", |document| document["engine"]["threads"][0]["carried"]["live"]["native_queue"] = 7.into()),
        ("held", |document| document["engine"]["threads"][0]["carried"]["live"]["held"] = "?".into()),
        ("managed", |document| document["engine"]["threads"][0]["carried"]["live"]["managed_subagents"] = 7.into()),
        ("adapter", |document| {
            let process = serde_json::json!({ "pid": 0, "process": 0, "job": 0, "stdin": 0, "stdout": 0, "stderr": 0 });
            let cli = serde_json::json!({ "provider": "codex", "process": process, "unread": [], "adapter": { "queue": 7 } });
            document["engine"]["threads"][0]["session"] = serde_json::json!({ "Cli": cli });
        }),
        ("hosted", |document| document["server"]["subagents"] = 7.into()),
    ];
    for (part, spoil) in spoils {
        let (harness, _relaunched) = serve_interposed(scratch(&format!("unread-{part}")), move |file| {
            let mut document = serde_json::from_slice(&std::fs::read(file)?)?;
            spoil(&mut document);
            std::fs::write(file, serde_json::to_vec(&document)?)
        });
        let mut window = attach(&harness.address);
        let (thread, provider) = open(&mut window, &harness);
        window.watch(thread);
        window.command(2, Op::Send { thread, text: "work".into(), prompt_id: None });
        told_prompts(&harness, 1);
        window.command(3, Op::Restart { when: When::Now });
        window.until(|window| !window.notices.is_empty());
        assert_eq!(window.notices, [ferrite_core::protocol::NOT_RESTARTED], "{part}");
        provider.send(super::text("STILL HERE")).unwrap();
        window.until(heard(thread, "STILL HERE"));
        window.command(4, Op::Stop { when: When::Now });
        assert_eq!(harness.server.join().unwrap(), 0);
    }
}

//! What a slow disk costs a window: how long the Server leaves another
//! window's keystroke unanswered while each thing the operator or an agent
//! does is written down, and how many times its pump waited for the drive.
//!
//! The counts are what the test holds. The waits it prints, for a disk slowed
//! by each of `FERRITE_DISK_DELAY_MS` (`0,100,5000`):
//!
//! ```sh
//! FERRITE_DISK_DELAY_MS=0,100,5000 cargo nextest run -p ferrite-server \
//!     --no-capture no_window_waits_for_the_disk
//! ```

use super::*;
use ferrite_core::disk::slow::{self, Call};
use ferrite_core::prompt_queue::FollowUp;
use ferrite_core::protocol::{AccountsStep, ProjectAction, TaskAction, WireAccount};
use ferrite_core::{QueueEvent, QueuedPrompt};

/// A drive that takes 5 s to sync holds one action up for half a minute.
const SLOW_PATIENCE: Duration = Duration::from_secs(240);

/// How long a window may wait for its keystroke's answer, however slow the
/// disk.
const ANSWERED: Duration = Duration::from_secs(1);

/// What a row works on: one Thread, its turn running, and the window that
/// acts on it.
struct Stage {
    harness: Harness,
    window: Window,
    thread: ThreadId,
    /// Another open Thread, which the other window types in.
    beside: ThreadId,
    provider: doorbell::Sender<SessionEvent>,
    delay: Duration,
    asked: u64,
    ready: Sender<(PathBuf, std::thread::ThreadId, ThreadId)>,
    probed: Receiver<()>,
}

struct Row {
    action: &'static str,
    act: fn(Stage),
}

const ROWS: &[Row] = &[
    Row { action: "words stream", act: words },
    Row { action: "an agent asks, right after a turn ended", act: ask_behind_a_sync },
    Row { action: "a prompt, the agent idle", act: idle_prompt },
    Row { action: "a prompt steers the running turn", act: steer },
    Row { action: "a prompt waits for the turn's end", act: queued },
    Row { action: "first send, known Project", act: first_send },
    Row { action: "first send, new Project", act: first_send_elsewhere },
    Row { action: "a parked Thread opens", act: revive },
    Row { action: "a Thread parks and opens again", act: park_and_revive },
    Row { action: "a Thread parks", act: park },
    Row { action: "a rewind", act: rewind },
    Row { action: "a Thread is renamed", act: rename },
    Row { action: "an agent says its commands", act: commands },
    Row { action: "a Project is renamed", act: rename_project },
    Row { action: "this machine's defaults change", act: defaults },
    Row { action: "the active account changes", act: account },
    Row { action: "a Factory Task starts", act: task },
    Row { action: "a window attaches and watches", act: attaches },
    Row { action: "a past session is imported", act: import },
    Row { action: "a keyed start, right after a park", act: keyed_start },
    Row { action: "a first send git refuses", act: first_send_refused },
    Row { action: "an agent starts a Thread in a Project", act: start_in_project },
    Row { action: "an agent adds a worktree", act: add_worktree },
    Row { action: "the Projects are listed", act: list_projects },
    Row { action: "a Project is opened", act: open_project },
    Row { action: "a Project gains a folder", act: add_folder },
    Row { action: "a Project is found by its folder", act: find_project },
    Row { action: "a prompt, a Thread with a root of its own", act: rooted_prompt },
    Row { action: "an agent edits files in a worktree", act: edits_elsewhere },
    Row { action: "a restart, its executable gone", act: restart_refused },
];

#[test]
fn no_window_waits_for_the_disk() {
    let delays = std::env::var("FERRITE_DISK_DELAY_MS").unwrap_or_else(|_| "0".into());
    let mut wrong = Vec::new();
    for delay in delays.split(',').map(|ms| Duration::from_millis(ms.trim().parse().unwrap())) {
        for (nth, row) in ROWS.iter().enumerate() {
            let waited = measure(&format!("disk-{}-{nth}", delay.as_millis()), delay, row.act);
            println!(
                "DISK {:>5} ms | {:<40} | {} syncs, {} renames, {} calls behind a sync | \
                 worst {:>8.1} ms of {} answers, held {:>8.1} ms",
                delay.as_millis(),
                row.action,
                waited.syncs,
                waited.renames,
                waited.behind,
                waited.worst.as_secs_f64() * 1e3,
                waited.answers,
                waited.held.as_secs_f64() * 1e3,
            );
            if waited.worst > ANSWERED {
                wrong.push(format!("{}: another window waited {:?}", row.action, waited.worst));
            }
            if waited.syncs != 0 || waited.behind != 0 {
                wrong.push(format!("{}: the pump waited for the drive, {waited:?}", row.action));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Each on a drive that takes longer than a window may wait.
fn holds_no_window(action: &str) {
    let row = ROWS.iter().find(|row| row.action == action).expect("a row of the table");
    let waited = measure("disk-real", ANSWERED * 3 / 2, row.act);
    assert!(waited.worst < ANSWERED, "{waited:?}");
}

#[test]
fn a_first_send_holds_no_other_window() {
    holds_no_window("first send, new Project");
}

#[test]
fn a_park_and_a_reopen_hold_no_other_window() {
    holds_no_window("a Thread parks and opens again");
}

#[test]
fn a_factory_task_holds_no_other_window() {
    holds_no_window("a Factory Task starts");
}

#[test]
fn an_import_holds_no_other_window() {
    holds_no_window("a past session is imported");
}

#[test]
fn a_keyed_start_holds_no_other_window() {
    holds_no_window("a keyed start, right after a park");
}

/// The operator prompts again and the answer streams while the drive is
/// still busy with the turn before: a window types on.
#[test]
fn a_keystroke_is_answered_while_words_stream_and_the_disk_takes_5_s() {
    let waited = measure("disk-typing-words", SLOW, words_behind_a_sync);
    assert!(waited.worst < ANSWERED, "{waited:?}");
}

/// The same while what an agent said is written before its question.
#[test]
fn a_keystroke_is_answered_while_an_agent_asks_and_the_disk_takes_5_s() {
    let waited = measure("disk-typing-asked", SLOW, ask_behind_a_sync);
    assert!(waited.worst < ANSWERED, "{waited:?}");
}

/// A Thread opens from a log that takes long to read, and a window is given
/// its history: another window types on in another Thread.
#[test]
fn a_keystroke_is_answered_while_a_slow_log_opens() {
    let waited = measure("disk-typing-opens", Duration::ZERO, |mut stage| {
        let thread = stage.thread;
        let said = |window: &Window| window.said(thread).iter().any(|said| said.contains("working"));
        stage.window.until(said);
        stage.ask(Op::Park { thread });
        stage.go();
        slow::reading(ANSWERED * 3 / 2);
        let asked = Instant::now();
        stage.ask(Op::Revive { thread });
        assert!(asked.elapsed() > ANSWERED, "the log was slow: {:?}", asked.elapsed());
        let histories = stage.window.openings;
        stage.watch();
        stage.window.until(|window| window.openings > histories && said(window));
        slow::reading(Duration::ZERO);
    });
    assert!(waited.worst < ANSWERED, "{waited:?}");
}

/// A window was given a Thread's history, and the log it was read from takes
/// long to close, as behind a sync on Windows: another window types on, and
/// what is asked of the log meanwhile is answered.
#[test]
fn a_keystroke_is_answered_while_a_log_that_was_read_closes() {
    let at_once = Tuning { linger: Some(Duration::ZERO), ..Tuning::default() };
    let waited = measure_tuned("disk-typing-closes", Duration::ZERO, at_once, |mut stage| {
        stage.end_turn();
        stage.go();
        let store = stage.harness.dir.join("threads");
        slow::closing(ANSWERED * 3 / 2);
        for _ in 0..2 {
            let openings = stage.window.openings;
            stage.window.unwatch();
            stage.watch();
            stage.window.until(|window| window.openings > openings);
            let open = slow::open_files(&store).unwrap();
            assert!(open.iter().any(|file| file.ends_with("log.jsonl")), "it still closes: {open:?}");
        }
        stage.rest();
        slow::closing(Duration::ZERO);
    });
    assert!(waited.worst < ANSWERED, "{waited:?}");
}

/// A window opens the Thread while its words wait to be written: it reads
/// each of them once, and those that follow.
#[test]
fn a_window_that_opens_mid_stream_reads_every_word_once() {
    let harness = start("disk-mid-stream");
    let mut first = attach(&harness.address);
    let (thread, provider) = open(&mut first, &harness);
    first.watch(thread);
    first.command(2, Op::Send { thread, text: "go".into(), prompt_id: None });
    let words = |range: std::ops::Range<usize>| range.map(|n| format!("w{n} ")).collect::<String>();
    let says = |window: &Window, words: &str| window.said(thread).iter().any(|said| said.contains(words));
    for word in 0..20 {
        provider.send(text(&format!("w{word} "))).unwrap();
    }
    first.until(|window| says(window, "w19"));
    slow::delay(Duration::from_millis(50));
    let mut second = attach(&harness.address);
    second.watch(thread);
    for word in 20..40 {
        provider.send(text(&format!("w{word} "))).unwrap();
    }
    second.until(|window| says(window, "w39"));
    slow::delay(Duration::ZERO);
    assert!(says(&second, words(0..40).trim_end()), "{:?}", second.said(thread));
}

fn first_prompt(checkout: &std::path::Path) -> Op {
    Op::Bootstrap {
        provider: Provider::Claude,
        model: None,
        effort: None,
        permission_mode: None,
        account: None,
        workspace: WireChoice::Main { checkout: checkout.into() },
        prompt: "begin".into(),
        group: None,
        new_group_with: None,
    }
}

/// The disk is asked about the folder first, and the cancel waits behind
/// that, or it would find nothing to cancel.
#[test]
fn a_first_send_cancelled_while_its_folder_is_looked_at_never_starts() {
    let harness = start("disk-cancelled");
    let mut window = attach(&harness.address);
    slow::delay(Duration::from_millis(200));
    window.client.send(&ClientMessage::Command(Command { id: 1, op: first_prompt(&harness.dir) })).unwrap();
    let cancelled = answer(&mut window, 2, Op::CancelBootstrap { request: 1 });
    slow::delay(Duration::ZERO);
    assert!(
        matches!(cancelled, ServerMessage::Reply { ok: Some(Done::Changed { changed: true }), .. }),
        "{cancelled:?}"
    );
}

#[test]
fn a_first_send_starts_though_its_window_closes_while_the_folder_is_looked_at() {
    let harness = start("disk-closed");
    let folder = harness.dir.join("elsewhere");
    std::fs::create_dir(&folder).unwrap();
    let mut window = attach(&harness.address);
    slow::delay(Duration::from_millis(200));
    for (id, op) in [(1, first_prompt(&harness.dir)), (2, first_prompt(&folder))] {
        window.client.send(&ClientMessage::Command(Command { id, op })).unwrap();
    }
    drop(window);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let projects = call(&harness).answer("a", "project.list", serde_json::json!({}));
        if projects["result"]["projects"].as_array().is_some_and(|projects| projects.len() == 2) {
            break;
        }
        assert!(Instant::now() < deadline, "{projects}");
        std::thread::sleep(Duration::from_millis(20));
    }
    slow::delay(Duration::ZERO);
}

/// What the window said of itself goes with it, though it still waited its
/// turn when the window closed. What it asked of the Thread is done.
#[test]
fn a_draft_told_of_as_its_window_closes_is_nobodys() {
    let harness = start("disk-closed-draft");
    let mut window = attach(&harness.address);
    let (thread, _provider) = open(&mut window, &harness);
    window.command(1, Op::Park { thread });
    slow::delay(Duration::from_millis(500));
    for (id, op) in [
        (2, Op::Revive { thread }),
        (3, Op::Composing { thread, unsent: true }),
        (4, Op::Focused { thread: Some(thread) }),
        (5, Op::Rename { thread, title: "Renamed".into() }),
    ] {
        window.client.send(&ClientMessage::Command(Command { id, op })).unwrap();
    }
    drop(window);
    let deadline = Instant::now() + PATIENCE;
    let open = loop {
        let mut open = call(&harness).answer("a", "thread.get", serde_json::json!({ "thread": thread }));
        let open = open["result"]["thread"].take();
        if open["title"] == "Renamed" {
            break open;
        }
        assert!(Instant::now() < deadline, "{open}");
        std::thread::sleep(Duration::from_millis(20));
    };
    slow::delay(Duration::ZERO);
    assert_eq!((&open["draft"], &open["focused"]), (&false.into(), &false.into()), "{open}");
    assert!(harness.sessions.try_recv().is_err(), "its agent started for nobody");
}

/// The removal begins while the disk is asked about the worktree the Thread
/// is to start in.
#[test]
fn no_thread_starts_in_a_worktree_whose_removal_began_while_it_was_looked_at() {
    for request in [None, Some("once")] {
        let harness = start(&format!("disk-start-removed-{}", request.is_some()));
        let repo = repo_in(&harness.dir);
        let mut caller = call(&harness);
        let create = serde_json::json!({ "cwd": repo, "branch": "going", "base": "main" });
        let created = caller.answer("1", "worktree.create", create);
        let tree = PathBuf::from(created["result"]["worktree"]["path"].as_str().unwrap());

        slow::delay(Duration::from_millis(300));
        caller.ask("2", "thread.start", serde_json::json!({ "cwd": tree, "request": request }));
        caller.ask("3", "worktree.remove", serde_json::json!({ "path": tree }));
        let answers = [caller.next(), caller.next()];
        slow::delay(Duration::ZERO);
        for answer in &answers {
            assert_eq!(answer.get("error").is_some(), answer["id"] == "2", "{answers:?}");
        }
        assert!(!tree.exists());
        assert!(harness.sessions.try_recv().is_err(), "no agent started");
    }
}

/// An act that ends lets the one behind it go before anything else is heard.
#[test]
fn what_waits_behind_an_act_goes_on_with_it() {
    let mut server = stop::peer("disk-behind").server;
    let ((first, first_over), (second, second_over)) = (Settles::pending(), Settles::pending());
    let (went, order) = mpsc::channel();
    let behind = went.clone();
    server.once_saved(vec![second_over], move |_, _| behind.send("behind").unwrap());
    server.once_saved(vec![first_over], move |_, _| {
        went.send("first").unwrap();
        second.settle(Ok(()));
    });
    first.settle(Ok(()));
    server.answer_saved();
    assert_eq!(order.try_iter().collect::<Vec<_>>(), ["first", "behind"]);
}

/// The disk has a new Worker's Thread, and the pump has not taken that in,
/// when the Factory parks it.
#[test]
fn a_worker_parked_just_as_the_disk_has_it_parks() {
    let mut peer = stop::peer("disk-parked-as-made");
    let (server, dir) = (&mut peer.server, &peer.dir);
    let opened = server.owing(|server| Ok::<_, String>(open_starting(&mut server.engine, dir)));
    let thread = opened.wait(|why| why).unwrap();

    server.carry_out(ferrite_engine::factory::Effect::Park { thread });
    server.engine.settle_saves();
    server.answer_saved();
    assert!(server.engine.thread(thread).is_none(), "it is parked");
}

/// The disk has not said yet where the agent went when the Thread parks.
#[test]
fn a_thread_parked_as_its_agent_moves_opens_where_it_went() {
    let harness = start("disk-moved-parked");
    let mut window = attach(&harness.address);
    let (thread, provider) = open(&mut window, &harness);
    window.watch(thread);
    let tree = harness.dir.join("beside");
    std::fs::create_dir(&tree).unwrap();
    let listed = vec![harness.dir.clone(), tree.clone()];
    window.command(1, Op::WorktreesListed { thread, listed, age_ms: 0 });
    slow::delay(Duration::from_millis(300));
    for edit in 0..3 {
        provider
            .send(SessionEvent::ToolStarted {
                id: format!("edit-{edit}"),
                name: "Edit".into(),
                input: serde_json::json!({ "file_path": tree.join("file.txt") }),
            })
            .unwrap();
    }
    provider.send(text("moved")).unwrap();
    window.until(|window| window.said(thread).iter().any(|said| said.contains("moved")));
    for (id, op) in [(2, Op::Park { thread }), (3, Op::Revive { thread })] {
        let done = answer(&mut window, id, op);
        assert!(matches!(done, ServerMessage::Reply { error: None, .. }), "{done:?}");
    }
    slow::delay(Duration::ZERO);
    let open = call(&harness).answer("a", "thread.get", serde_json::json!({ "thread": thread }));
    let tree = dunce::canonicalize(tree).unwrap();
    assert_eq!(open["result"]["thread"]["cwd"], serde_json::json!(tree), "{open}");
}

const SLOW: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct Waited {
    /// The longest another window's keystroke went unanswered.
    worst: Duration,
    answers: usize,
    /// The pump's own calls into the drive.
    syncs: usize,
    renames: usize,
    /// Log writes, and looks at a log, that waited for the worker's sync.
    behind: usize,
    /// How long the pump sat in the disk in all, over every wait.
    held: Duration,
}

fn measure(name: &str, delay: Duration, act: fn(Stage)) -> Waited {
    measure_tuned(name, delay, Tuning::default(), act)
}

fn measure_tuned(name: &str, delay: Duration, tuning: Tuning, act: fn(Stage)) -> Waited {
    let (ready, staged) = mpsc::channel();
    let (probing, probed) = mpsc::channel();
    let name = name.to_string();
    let acting = std::thread::spawn(move || act(Stage::set(&name, delay, tuning, ready, probed)));
    let (address, pump, beside) = staged.recv_timeout(PATIENCE).unwrap();
    let mut other = attach(&address);
    let mut keystroke = 0;
    let mut answered = |other: &mut Window| {
        keystroke += 1;
        let asked = Instant::now();
        answer(other, keystroke, Op::Composing { thread: beside, unsent: false });
        asked.elapsed()
    };
    answered(&mut other);
    slow::take();
    slow::delay(delay);
    probing.send(()).unwrap();
    let mut waits = Vec::new();
    while !acting.is_finished() {
        waits.push(answered(&mut other));
        std::thread::sleep(Duration::from_millis(3));
    }
    slow::delay(Duration::ZERO);
    acting.join().unwrap();
    let calls: Vec<_> = slow::take().into_iter().filter(|took| took.thread == pump).collect();
    let count = |call| calls.iter().filter(|took| took.call == call).count();
    Waited {
        worst: waits.iter().copied().max().unwrap_or_default(),
        answers: waits.len(),
        syncs: count(Call::Sync),
        renames: count(Call::Rename),
        behind: calls.iter().filter(|took| took.behind_sync).count(),
        held: calls.iter().filter(|took| took.call != Call::Pass).map(|took| took.took).sum(),
    }
}

/// Ask `op` as command `id`, and wait for its answer however slow the disk.
fn answer(window: &mut Window, id: u64, op: Op) -> ServerMessage {
    window.client.send(&ClientMessage::Command(Command { id, op })).unwrap();
    let deadline = Instant::now() + SLOW_PATIENCE;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match window.client.messages.recv_timeout(left).expect("the Server answers") {
            reply @ ServerMessage::Reply { id: got, .. } if got == id => return reply,
            message => window.receive(message),
        }
    }
}

impl Stage {
    fn set(
        name: &str,
        delay: Duration,
        tuning: Tuning,
        ready: Sender<(PathBuf, std::thread::ThreadId, ThreadId)>,
        probed: Receiver<()>,
    ) -> Self {
        // No row restarts it: what it would start is gone.
        let gone = Box::new(|server: &mut Server| server.info.executable = "gone".into());
        let harness = serve_configured(scratch(name), None, tuning, gone);
        let mut window = attach(&harness.address);
        let (beside, _) = open(&mut window, &harness);
        let (thread, provider) = open(&mut window, &harness);
        let mut stage = Self { harness, window, thread, beside, provider, delay, asked: 100, ready, probed };
        stage.watch();
        stage.prompt("go", None);
        stage.say("working");
        stage
    }

    /// The scene is set and at rest: the disk slows from here on, and the
    /// other window types.
    fn go(&mut self) {
        self.rest();
        let store = Store::open(self.harness.dir.join("threads")).unwrap();
        store.settle_all();
        self.rest();
        let pump = self.harness.server.thread().id();
        self.ready.send((self.harness.address.clone(), pump, self.beside)).unwrap();
        self.probed.recv_timeout(PATIENCE).unwrap();
    }

    fn ask(&mut self, op: Op) -> ServerMessage {
        self.asked += 1;
        let reply = answer(&mut self.window, self.asked, op);
        assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
        reply
    }

    /// What the API gives a caller, however slow the disk.
    fn api(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let mut caller = call(&self.harness);
        caller.ask("a", method, params);
        let mut answer = caller.heard.recv_timeout(SLOW_PATIENCE).expect("the Server answers");
        assert!(answer["error"].is_null(), "{answer}");
        answer["result"].take()
    }

    fn watch(&mut self) {
        self.window.watch(self.thread);
    }

    fn prompt(&mut self, said: &str, prompt_id: Option<String>) {
        self.ask(Op::Send { thread: self.thread, text: said.into(), prompt_id });
    }

    fn say(&self, said: &str) {
        self.provider.send(text(said)).unwrap();
    }

    fn end_turn(&self) {
        self.provider
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
    }

    /// The pump has finished what it was given.
    fn rest(&mut self) {
        let thread = self.thread;
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(50));
            self.ask(Op::Composing { thread, unsent: false });
        }
    }

    fn project(&mut self) -> ferrite_core::project::ProjectId {
        self.window.mirrors.view(self.thread).and_then(|view| view.project_id()).expect("its Project")
    }
}

/// Long enough, on a slowed disk, for the words to be written twice.
fn words(mut stage: Stage) {
    stage.go();
    let long = match stage.delay {
        Duration::ZERO => Duration::from_millis(200),
        delay => Duration::from_millis(5_400) + delay * 2,
    };
    let began = Instant::now();
    while began.elapsed() < long {
        stage.say(" word");
        std::thread::sleep(Duration::from_millis(25));
    }
    stage.rest();
}

/// Wait for the Store's worker to begin a sync, unless it is too quick to
/// be seen.
fn a_sync_runs(delay: Duration) {
    let began = Instant::now();
    while !slow::syncing() && began.elapsed() < Duration::from_millis(200) {
        std::thread::sleep(Duration::from_micros(200));
    }
    assert!(slow::syncing() || delay.is_zero(), "the worker syncs what the turn wrote");
}

fn words_behind_a_sync(mut stage: Stage) {
    stage.go();
    stage.end_turn();
    a_sync_runs(stage.delay);
    stage.prompt("go on", None);
    for _ in 0..40 {
        stage.say(" word");
        std::thread::sleep(Duration::from_millis(25));
    }
    stage.rest();
}

/// What it said is written before it waits on the operator.
fn ask_behind_a_sync(mut stage: Stage) {
    stage.go();
    stage.end_turn();
    a_sync_runs(stage.delay);
    stage.say("may I?");
    stage.provider.send(decision()).unwrap();
    stage.rest();
}

fn idle_prompt(mut stage: Stage) {
    stage.end_turn();
    stage.go();
    stage.prompt("again", None);
    stage.rest();
}

const PROMPT: &str = "0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12";

/// The agent takes the prompt into its queue, then starts it, as Claude
/// does.
fn steer(mut stage: Stage) {
    stage.go();
    let thread = stage.thread;
    stage.ask(Op::Queue {
        thread,
        text: "and this".into(),
        prompt_id: Some(PROMPT.into()),
        follow_up: FollowUp::Steer,
    });
    for event in [
        QueueEvent::Accepted(QueuedPrompt {
            id: "native".into(),
            client_id: PROMPT.into(),
            text: "and this".into(),
        }),
        QueueEvent::Started {
            historical: false,
            client_id: PROMPT.into(),
            text: Some("and this".into()),
        },
    ] {
        stage.provider.send(SessionEvent::Queue(event)).unwrap();
    }
    stage.rest();
}

fn queued(mut stage: Stage) {
    stage.go();
    let thread = stage.thread;
    stage.ask(Op::Queue {
        thread,
        text: "then this".into(),
        prompt_id: Some(PROMPT.into()),
        follow_up: FollowUp::Queue,
    });
    stage.end_turn();
    stage.rest();
}

fn first_send_in(stage: &mut Stage, checkout: PathBuf) {
    stage.ask(first_prompt(&checkout));
    stage.rest();
}

fn first_send(mut stage: Stage) {
    stage.go();
    let checkout = stage.harness.dir.clone();
    first_send_in(&mut stage, checkout);
}

fn first_send_elsewhere(mut stage: Stage) {
    let elsewhere = stage.harness.dir.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    stage.go();
    first_send_in(&mut stage, elsewhere);
}

fn revive(mut stage: Stage) {
    let thread = stage.thread;
    stage.ask(Op::Park { thread });
    stage.go();
    stage.ask(Op::Revive { thread });
    stage.rest();
}

/// The revive's read waits for what the park left the Store's worker.
fn park_and_revive(mut stage: Stage) {
    let thread = stage.thread;
    stage.go();
    stage.ask(Op::Park { thread });
    stage.ask(Op::Revive { thread });
    stage.rest();
}

fn park(mut stage: Stage) {
    let thread = stage.thread;
    stage.go();
    stage.ask(Op::Park { thread });
    stage.rest();
}

fn rewind(mut stage: Stage) {
    let thread = stage.thread;
    stage.end_turn();
    stage.prompt("not this", Some(PROMPT.into()));
    stage.end_turn();
    stage.go();
    stage.ask(Op::Rewind { thread, prompt: PROMPT.into(), files: false, edit: false });
    stage.rest();
}

fn rename(mut stage: Stage) {
    let thread = stage.thread;
    stage.go();
    stage.ask(Op::Rename { thread, title: "Renamed".into() });
    stage.rest();
}

fn commands(mut stage: Stage) {
    stage.go();
    stage
        .provider
        .send(SessionEvent::Commands {
            commands: vec![ferrite_core::SessionCommand {
                name: "review".into(),
                description: String::new(),
                path: None,
                source: None,
            }],
        })
        .unwrap();
    stage.rest();
}

fn rename_project(mut stage: Stage) {
    let project = stage.project();
    stage.go();
    stage.ask(Op::Project { action: ProjectAction::Rename { project, title: "Renamed".into() } });
    stage.rest();
}

fn defaults(mut stage: Stage) {
    stage.go();
    let set = ferrite_core::settings::ServerDefaults { auto_title: false, ..Default::default() };
    stage.ask(Op::ServerDefaults { set: Some(set) });
    stage.rest();
}

/// As a window carries it from another machine: the account need not be
/// held here yet.
fn account(mut stage: Stage) {
    stage.go();
    let id = ferrite_core::account::AccountId::new("work");
    stage.ask(Op::Accounts {
        step: AccountsStep::Activate {
            provider: Provider::Claude,
            account: WireAccount::Held { id },
            set_ms: Some(1),
        },
    });
    stage.rest();
}

/// Its Worker works in a worktree, which git makes off the pump.
fn task(mut stage: Stage) {
    // Not in the open Thread's Project, which would be the Task's.
    let repo = repo_in(&scratch(&format!("disk-repo-{}", stage.delay.as_millis())));
    let opened = call(&stage.harness).answer("p", "project.open", serde_json::json!({ "cwd": repo }));
    let project = opened["result"]["project"]["id"].as_str().expect("the Project opens");
    let project = serde_json::from_value(project.parse::<u64>().unwrap().into()).unwrap();
    stage.go();
    stage.ask(Op::Task {
        action: TaskAction::Start {
            project,
            instructions: "Rename the config key".into(),
            request: Some("ask".into()),
            workflow: None,
            pr: None,
        },
    });
    if stage.harness.sessions.recv_timeout(PATIENCE + stage.delay * 20).is_err() {
        panic!("no Worker: {}", call(&stage.harness).answer("t", "task.list", serde_json::json!({})));
    }
    stage.rest();
}

fn attaches(mut stage: Stage) {
    stage.go();
    let mut window = attach(&stage.harness.address);
    let thread = stage.thread;
    window.watch(thread);
    window.until(|window| window.said(thread).iter().any(|said| said.contains("working")));
    stage.rest();
}

fn import(mut stage: Stage) {
    let path = stage.harness.dir.join("past.jsonl");
    let line = r#"{"type":"user","sessionId":"past-1","cwd":"/workspace","message":{"role":"user","content":"before"}}"#;
    std::fs::write(&path, format!("{line}\n")).unwrap();
    stage.go();
    stage.ask(Op::Import { path });
    stage.rest();
}

/// Its key is looked for among every Thread's, the one still being parked
/// too.
fn keyed_start(mut stage: Stage) {
    let thread = stage.thread;
    stage.go();
    stage.ask(Op::Park { thread });
    let cwd = stage.harness.dir.clone();
    let started = stage.api("thread.start", serde_json::json!({ "cwd": cwd, "request": "once" }));
    assert!(started["thread"].is_object(), "{started}");
    stage.rest();
}

/// `git worktree add` refuses the branch: what the start registered is taken
/// back.
fn first_send_refused(mut stage: Stage) {
    let repo = repo_in(&scratch(&format!("disk-refused-{}", stage.delay.as_millis())));
    stage.go();
    stage.asked += 1;
    let refused = answer(
        &mut stage.window,
        stage.asked,
        Op::Bootstrap {
            provider: Provider::Claude,
            model: None,
            effort: None,
            permission_mode: None,
            account: None,
            workspace: WireChoice::NamedWorktree { repo, branch: "main".into(), base: None },
            prompt: "begin".into(),
            group: None,
            new_group_with: None,
        },
    );
    assert!(matches!(refused, ServerMessage::Reply { error: Some(_), .. }), "{refused:?}");
    stage.rest();
}

fn start_in_project(mut stage: Stage) {
    let project = stage.project();
    let cwd = stage.harness.dir.clone();
    let project = ferrite_engine::api::project_id(project);
    stage.go();
    let started = stage.api("thread.start", serde_json::json!({ "cwd": cwd, "project": project }));
    assert!(started["thread"].is_object(), "{started}");
    stage.rest();
}

fn add_worktree(mut stage: Stage) {
    let repo = repo_in(&scratch(&format!("disk-worktree-{}", stage.delay.as_millis())));
    stage.go();
    let made = stage.api("worktree.create", serde_json::json!({ "cwd": repo, "branch": "beside" }));
    assert!(made["worktree"].is_object(), "{made}");
    stage.rest();
}

fn list_projects(mut stage: Stage) {
    stage.go();
    let listed = stage.api("project.list", serde_json::json!({}));
    assert_eq!(listed["projects"].as_array().map(Vec::len), Some(1), "{listed}");
    stage.rest();
}

fn elsewhere(stage: &Stage) -> PathBuf {
    let elsewhere = scratch(&format!("disk-elsewhere-{}", stage.delay.as_millis()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    elsewhere
}

fn open_project(mut stage: Stage) {
    let cwd = elsewhere(&stage);
    stage.go();
    let opened = stage.api("project.open", serde_json::json!({ "cwd": cwd }));
    assert!(opened["project"].is_object(), "{opened}");
    stage.rest();
}

fn add_folder(mut stage: Stage) {
    let project = stage.project();
    let roots = vec![elsewhere(&stage)];
    stage.go();
    stage.ask(Op::Project { action: ProjectAction::AddDirectories { project, roots } });
    stage.rest();
}

fn find_project(mut stage: Stage) {
    let cwd = stage.harness.dir.clone();
    stage.go();
    let cleared = stage.api("task.clear", serde_json::json!({ "cwd": cwd }));
    assert_eq!(cleared["changed"], false, "{cleared}");
    stage.rest();
}

/// Some Threads from before Projects name a root of their own.
fn rooted_prompt(mut stage: Stage) {
    let thread = ThreadId::new(90);
    let root = elsewhere(&stage);
    let main = &stage.harness.dir;
    let header = serde_json::json!({
        "schema": 5,
        "provider": "claude",
        "workspace": { "kind": "main", "checkout": main },
        "session_project_root": root,
    });
    let log = stage.harness.dir.join("threads").join("90");
    std::fs::create_dir(&log).unwrap();
    std::fs::write(log.join("log.jsonl"), format!("{header}\n")).unwrap();
    stage.ask(Op::Revive { thread });
    stage.thread = thread;
    stage.go();
    stage.prompt("again", None);
    stage.rest();
}

/// Which of its checkouts a Thread works in is read off its agent's edits.
fn edits_elsewhere(mut stage: Stage) {
    let main = stage.harness.dir.clone();
    let tree = main.join("beside");
    std::fs::create_dir(&tree).unwrap();
    let thread = stage.thread;
    stage.ask(Op::WorktreesListed { thread, listed: vec![main, tree.clone()], age_ms: 0 });
    stage.go();
    for edit in 0..3 {
        stage
            .provider
            .send(SessionEvent::ToolStarted {
                id: format!("edit-{edit}"),
                name: "Edit".into(),
                input: serde_json::json!({ "file_path": tree.join("file.txt") }),
            })
            .unwrap();
    }
    let binding = |window: &Window| {
        window.mirrors.view(thread).and_then(|view| view.workspace().map(|bound| bound.cwd().to_path_buf()))
    };
    let tree = dunce::canonicalize(tree).unwrap();
    let deadline = Instant::now() + SLOW_PATIENCE;
    while binding(&stage.window).as_deref() != Some(tree.as_path()) {
        assert!(Instant::now() < deadline, "bound to {:?}", binding(&stage.window));
        stage.rest();
    }
}

fn restart_refused(mut stage: Stage) {
    stage.go();
    stage.asked += 1;
    let refused = answer(&mut stage.window, stage.asked, Op::Restart { when: When::Now });
    assert!(matches!(refused, ServerMessage::Reply { error: Some(_), .. }), "{refused:?}");
    stage.rest();
}

/// The two waits no other window can ask through: a launch, before the
/// Server serves, and a stop, its last act.
#[test]
fn a_slow_disk_holds_a_launch_and_a_stop() {
    let delays = std::env::var("FERRITE_DISK_DELAY_MS").unwrap_or_else(|_| "0".into());
    for delay in delays.split(',').map(|ms| Duration::from_millis(ms.trim().parse().unwrap())) {
        let mut synced = Vec::new();
        for open in [1, 4] {
            let (store, _) = left_open(&format!("disk-launch-{}-{open}", delay.as_millis()), open);
            Store::open(&store).unwrap().settle_all();
            server_id::open(&store).unwrap();
            slow::take();
            slow::delay(delay);
            let began = Instant::now();
            let harness = serve_in(store.parent().unwrap().to_path_buf(), None);
            let _window = attach(&harness.address);
            let took = began.elapsed();
            slow::delay(Duration::ZERO);
            let calls = slow::take();
            let syncs = calls.iter().filter(|took| took.call == Call::Sync).count();
            println!(
                "DISK {:>5} ms | launch with {open} open | {syncs} syncs on every thread | \
                 first answer after {:.1} ms",
                delay.as_millis(),
                took.as_secs_f64() * 1e3,
            );
            synced.push(syncs);
        }
        assert_eq!(synced[0], synced[1], "a Thread left open costs the launch no sync");

        let (ready, _staged) = mpsc::channel();
        let (_probing, probed) = mpsc::channel();
        let mut stage = Stage::set(&format!("disk-stop-{}", delay.as_millis()), delay, Tuning::default(), ready, probed);
        stage.rest();
        slow::delay(delay);
        stage.end_turn();
        a_sync_runs(delay);
        stage.say("the last words");
        std::thread::sleep(Duration::from_millis(20));
        let Stage { harness, mut window, .. } = stage;
        let began = Instant::now();
        answer(&mut window, 9_000, Op::Stop { when: When::Now });
        assert_eq!(harness.server.join().unwrap(), 0);
        println!(
            "DISK {:>5} ms | the Server stops | gone after {:.1} ms",
            delay.as_millis(),
            began.elapsed().as_secs_f64() * 1e3,
        );
        slow::delay(Duration::ZERO);
    }
}

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::provider::Provider;
use ferrite_core::activity::ExecutionEvent;
use ferrite_core::ToolResult;

use crate::fixture::{self, Built};
use crate::window::{self, Served, ServerProcess, Window};
use crate::{median, Sample};

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

#[derive(Clone, Copy, PartialEq)]
pub enum Transcript {
    /// 100 Reads and 100 long answer paragraphs, interleaved.
    Heavy,
    /// One short answer before the streamed one.
    Easy,
    /// `LONG_ANSWER` bytes of prose already in the streamed answer.
    LongAnswer,
}

const LONG_ANSWER: usize = 40_000;

const DELTAS: usize = 120;

const STREAMED_ID: &str = "msg-streaming";

const AGENT_PACE: Duration = Duration::from_millis(25);

const LONG_STEP_MS: f64 = 4.0;

pub fn stream(transcript: Transcript, parked: usize) -> Sample {
    let dir = fixture::scratch("stream");
    let store = dir.join("threads");
    if parked > 0 {
        let kept = fixture::parked_threads(parked);
        fixture::copy_dir(&kept.join("threads"), &store);
    }
    let checkout = fixture::checkout();
    let mut served = Served::start(&store);
    let machine = served.core.first_machine();
    let key = served
        .core
        .open(machine, Provider::Claude, WorkspaceChoice::Main { checkout: checkout.clone() })
        .expect("open the streaming Thread");
    let thread = key.thread();
    served.await_session(thread);
    let _ = served.core.send(key, "Walk the reconcile path and report.".into());
    let feeds = served.feeds.clone();
    let mut window = Window::open(served.core);
    window.run_for(Duration::from_millis(500));
    let mut events = Vec::new();
    match transcript {
        Transcript::Heavy => {
            let files = fixture::checkout_files();
            for block in 0..100 {
                let id = format!("toolu_seed_{block}");
                events.push(fixture::main_content(
                    &format!("{id}-use"),
                    ExecutionEvent::ToolStarted {
                        id: id.clone(),
                        name: "Read".into(),
                        input: serde_json::json!({
                            "file_path": checkout.join(&files[block % files.len()]).to_string_lossy()
                        }),
                    },
                ));
                events.push(fixture::main_content(
                    &format!("{id}-result"),
                    ExecutionEvent::ToolCompleted {
                        id,
                        output: format!("{}\n", "   1\tpub fn reconcile() {}".repeat(60)),
                        is_error: false,
                        result: ToolResult::Opaque,
                    },
                ));
                let paragraph = format!("{}\n\n", fixture::answer_paragraph(block));
                for delta in fixture::deltas(&paragraph, 400) {
                    events.push(fixture::main_content(
                        &format!("msg-seed-{block}"),
                        ExecutionEvent::TextDelta { text: delta },
                    ));
                }
            }
        }
        Transcript::Easy => events.push(fixture::main_content(
            "msg-seed",
            ExecutionEvent::TextDelta {
                text: "Looking at the reconcile path now.\n\n".into(),
            },
        )),
        Transcript::LongAnswer => {
            let mut prose = String::new();
            for paragraph in 0.. {
                if prose.len() >= LONG_ANSWER {
                    break;
                }
                prose.push_str(&fixture::answer_paragraph(paragraph));
                prose.push_str("\n\n");
            }
            for text in fixture::deltas(&prose, 400) {
                events.push(fixture::main_content(STREAMED_ID, ExecutionEvent::TextDelta { text }));
            }
        }
    }
    events.push(fixture::main_content(
        STREAMED_ID,
        ExecutionEvent::TextDelta {
            text: "SEEDEND streaming".into(),
        },
    ));
    for event in events {
        Served::feed(&feeds, thread, event);
    }
    let mut errors = 0;
    if !wait_for(&mut window, "SEEDEND", Duration::from_secs(120)) {
        eprintln!("bench: the seeded transcript was never drawn");
        errors += 1;
    }
    let (settled, settle_longest) = settle(&mut window);
    window.shot("stream-seeded");

    let (mut carried, mut waited, mut latency, mut idle) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut steps, mut probes) = (Duration::ZERO, Duration::ZERO);
    let measured = Instant::now();
    for delta in 0..DELTAS {
        let word = format!("w{delta:04}");
        let sent = Instant::now();
        let text = format!(" {word}");
        Served::feed(&feeds, thread, fixture::main_content(STREAMED_ID, ExecutionEvent::TextDelta { text }));
        let mut busy = Duration::ZERO;
        loop {
            let step = window.step();
            busy += step.busy();
            steps += step.busy();
            let probe = Instant::now();
            let shown = window.answer_shows(&word);
            probes += probe.elapsed();
            if shown {
                carried.push(ms(step.busy()));
                waited.push(ms(busy));
                latency.push(ms(sent.elapsed()));
                break;
            }
            idle.push(ms(step.busy()));
            if sent.elapsed() > Duration::from_secs(10) {
                errors += 1;
                break;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        while sent.elapsed() < AGENT_PACE {
            let step = window.step();
            steps += step.busy();
            idle.push(ms(step.busy()));
            std::thread::sleep(Duration::from_micros(500));
        }
    }
    let wall = measured.elapsed();
    let mut sample = Sample::default();
    if !carried.is_empty() {
        sample.set("carried_step_ms", median(&carried));
        sample.set("carried_step_p90_ms", percentile(&carried, 0.9));
        sample.set("carried_step_max_ms", carried.iter().copied().fold(0.0, f64::max));
        sample.set("send_to_drawn_busy_ms", median(&waited));
        sample.set("send_to_drawn_wall_ms", median(&latency));
    }
    if !idle.is_empty() {
        sample.set("idle_step_ms", median(&idle));
        sample.set("idle_step_max_ms", idle.iter().copied().fold(0.0, f64::max));
        let long: Vec<f64> = idle.iter().copied().filter(|step| *step > LONG_STEP_MS).collect();
        sample.set("idle_long_steps_per_s", long.len() as f64 / wall.as_secs_f64());
        sample.set("idle_long_step_ms", if long.is_empty() { 0.0 } else { median(&long) });
    }
    sample.set("window_ms_per_delta", ms(steps) / DELTAS as f64);
    sample.set("settle_ms", ms(settled));
    sample.set("settle_longest_step_ms", ms(settle_longest));
    sample.set("window_busy_share", steps.as_secs_f64() / wall.as_secs_f64());
    sample.set("probe_ms_per_delta", ms(probes) / DELTAS as f64);
    sample.errors = errors;
    sample.work = format!(
        "{} of {DELTAS} deltas drawn, {} idle steps, transcript {}, {parked} parked Threads",
        carried.len(),
        idle.len(),
        match transcript {
            Transcript::Heavy => "200 Blocks",
            Transcript::Easy => "2 Blocks",
            Transcript::LongAnswer => "one answer of over 40 KB",
        },
    );
    sample
}

const LETTERS: usize = 200;

const TYPED: &str = "the row that moved is the only one the window should draw again ";

/// A fast typist's.
const TYPING_PACE: Duration = Duration::from_millis(60);

const PROMPT: &str = "focused-prompt-editor";

/// Types into the prompt box of the one Thread in `kept`. A letter that
/// never shows ends the run with a panic, so no number is reported for it.
pub fn typing(kept: PathBuf) -> Sample {
    let built = Built::load(&kept);
    let (thread, marker, log_bytes) = built.threads[0].clone();
    let store = fixture::scratch("typing").join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let _server = ServerProcess::start(&store);
    window_welcome(&store, Instant::now()).expect("the Server never answered");
    let mut core = window::attach(&store);
    let key = ferrite_core::ThreadKey::new(core.first_machine(), thread);
    core.revive_and_wait(key).expect("revive the Thread");
    core.focus_thread(key);
    let mut window = Window::open(core);
    assert!(
        wait_for(&mut window, &marker, Duration::from_secs(120)),
        "the reply's last line was never drawn"
    );
    assert!(window.click(PROMPT), "the prompt box does not hold the keyboard");
    settle(&mut window);
    window.shot("typing-before");

    let (mut to_frame, mut grew, mut busy) = (Vec::new(), Vec::new(), Duration::ZERO);
    let mut height = window.height(PROMPT);
    let mut typed = String::new();
    let drawn_before = window.draws();
    for letter in TYPED.chars().cycle().take(LETTERS) {
        typed.push(letter);
        let name = if letter == ' ' { "space".to_string() } else { letter.to_string() };
        let key = gpui::Keystroke::parse(&name).expect("a letter is a key");
        let pressed = Instant::now();
        busy += window.key_down(&key);
        loop {
            let drawn = pressed.elapsed();
            if window.text(PROMPT).concat().contains(&typed) {
                to_frame.push(ms(drawn));
                let now = window.height(PROMPT);
                if std::mem::replace(&mut height, now) != now {
                    grew.push(ms(drawn));
                }
                break;
            }
            assert!(
                drawn < Duration::from_secs(10),
                "letter {} never showed: the prompt box holds {:?}",
                typed.len(),
                window.text(PROMPT)
            );
            busy += window.step().busy();
        }
        busy += window.key_up(&key);
        loop {
            busy += window.step().busy();
            if pressed.elapsed() >= TYPING_PACE {
                break;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }
    let draws = window.draws() - drawn_before;
    window.shot("typing-after");
    assert!(!grew.is_empty(), "the prompt box never grew a line");
    let mut sample = Sample::default();
    sample.set("key_to_frame_ms", median(&to_frame));
    sample.set("key_to_frame_p95_ms", percentile(&to_frame, 0.95));
    sample.set("key_to_frame_max_ms", to_frame.iter().copied().fold(0.0, f64::max));
    sample.set("first_key_to_frame_ms", to_frame[0]);
    sample.set("grown_key_to_frame_ms", median(&grew));
    sample.set("window_ms_per_letter", ms(busy) / LETTERS as f64);
    sample.set("draws_per_letter", draws as f64 / LETTERS as f64);
    sample.work = format!(
        "{} of {LETTERS} letters drawn, {} of them on a new line of the prompt box, log {log_bytes} bytes",
        to_frame.len(),
        grew.len()
    );
    sample
}

fn percentile(values: &[f64], at: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    sorted[((sorted.len() - 1) as f64 * at).round() as usize]
}

fn settle(window: &mut Window) -> (Duration, Duration) {
    let started = Instant::now();
    let mut quiet_since = Instant::now();
    let mut longest = Duration::ZERO;
    while quiet_since.elapsed() < Duration::from_millis(1_500)
        && started.elapsed() < Duration::from_secs(120)
    {
        let step = window.step().busy();
        longest = longest.max(step);
        if step > Duration::from_millis(50) {
            quiet_since = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    (started.elapsed(), longest)
}

fn wait_for(window: &mut Window, words: &str, patience: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < patience {
        window.step();
        if window.answer_shows(words) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    false
}

#[derive(Clone, Copy, PartialEq)]
pub enum Before {
    /// Another client had the Server revive the Thread, which holds it for
    /// 60 s: the click finds it in memory.
    Revived,
    /// The Server has listed the Thread as parked and read no more of it.
    Parked,
}

pub fn switch(kept: PathBuf, before: Before) -> Sample {
    let built = Built::load(&kept);
    let (long, marker, log_bytes) = built.threads[0].clone();
    let dir = fixture::scratch("switch");
    let store = dir.join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let checkout = fixture::checkout();
    let server = ServerProcess::start(&store);
    let (_, witness) = window_welcome(&store, Instant::now()).expect("the Server never answered");
    if before == Before::Revived {
        let mut other = window::attach(&store);
        let key = ferrite_core::ThreadKey::new(other.first_machine(), long);
        other.revive_and_wait(key).expect("revive the long Thread");
    }
    let mut core = window::attach(&store);
    let machine = core.first_machine();
    let shown = core
        .open(machine, Provider::Claude, WorkspaceChoice::Main { checkout })
        .expect("open the shown Thread");
    core.focus_thread(shown);
    let mut window = Window::open(core);
    window.run_for(Duration::from_millis(1_500));
    if before == Before::Parked {
        window.click("nav-shelf-parked");
        window.run_for(Duration::from_millis(1_000));
    }
    let mut sample = Sample::default();
    if window.answer_shows(&marker) {
        eprintln!("bench: the long Thread was drawn before the switch");
        sample.errors += 1;
    }
    window.shot("switch-before");
    let selector = format!("nav-thread-{long}");
    let opened = (before == Before::Parked).then(|| std::thread::spawn(move || first_open(witness, long)));
    sample.set("server_before_ws_mb", server.working_set_mb("WorkingSet64"));
    let started = Instant::now();
    if !window.click(&selector) {
        eprintln!("bench: nothing drawn as {selector}");
        sample.errors += 1;
        return sample;
    }
    let mut busy = Duration::ZERO;
    let mut steps = 0;
    let mut longest = Duration::ZERO;
    let drawn = loop {
        let step = window.step();
        busy += step.busy();
        longest = longest.max(step.busy());
        steps += 1;
        if window.answer_shows(&marker) {
            break true;
        }
        if started.elapsed() > Duration::from_secs(60) {
            break false;
        }
        std::thread::sleep(Duration::from_micros(500));
    };
    let ready = started.elapsed();
    window.shot("switch-after");
    if drawn {
        sample.set("click_to_drawn_ms", ms(ready));
        sample.set("window_busy_ms", ms(busy));
        sample.set("longest_step_ms", ms(longest));
        sample.set("server_peak_ws_mb", server.working_set_mb("PeakWorkingSet64"));
        if let Some(opened) = opened {
            match opened.join().expect("the witness").and_then(|at| at.checked_duration_since(started)) {
                Some(load) => sample.set("server_load_ms", ms(load)),
                None => {
                    eprintln!("bench: the Server did not open the long Thread after the click");
                    sample.errors += 1;
                }
            }
        }
    } else {
        eprintln!("bench: the long Thread's last answer was never drawn");
        sample.errors += 1;
    }
    sample.work = format!(
        "log {log_bytes} bytes, last answer {marker} drawn: {drawn}, {steps} window steps"
    );
    sample
}

/// When the Server first tells `witness` of `thread` as an open Thread: its
/// log is read and replayed by then.
fn first_open(witness: ferrite_core::link::Attached, thread: ferrite_core::ThreadId) -> Option<Instant> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match witness.client.messages.recv_timeout(left).ok()? {
            ferrite_core::protocol::ServerMessage::Thread { state, .. } if state.thread == thread => {
                return Some(Instant::now());
            }
            _ => {}
        }
    }
}

pub fn server_start(kept: PathBuf) -> Sample {
    let built = Built::load(&kept);
    let threads = built.threads.len();
    let log_bytes: u64 = built.threads.iter().map(|(_, _, bytes)| bytes).sum();
    let mut sample = Sample::default();

    let dir = fixture::scratch("server");
    let store = dir.join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let ferrited = std::env::current_exe()
        .expect("the bench's own path")
        .with_file_name("ferrited.exe");
    assert!(ferrited.exists(), "build ferrited first: {}", ferrited.display());
    let started = Instant::now();
    let mut child = Command::new(&ferrited)
        .arg("server")
        .env("FERRITE_STORE", &store)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start ferrited");
    let api = {
        let store = store.clone();
        std::thread::spawn(move || api_first_answer(&store, started))
    };
    let welcomed = window_welcome(&store, started);
    let answered = api.join().expect("the API caller");
    match welcomed {
        Some((at, mut attached)) => {
            sample.set("spawn_to_welcome_ms", ms(at));
            let _ = attached.client.send(&ferrite_core::protocol::ClientMessage::Command(
                ferrite_core::protocol::Command {
                    id: 1,
                    op: ferrite_core::protocol::Op::Stop {
                        when: ferrite_core::protocol::When::Now,
                    },
                },
            ));
        }
        None => sample.errors += 1,
    }
    let listed = match answered {
        Some((at, listed)) => {
            sample.set("spawn_to_api_answer_ms", ms(at));
            listed
        }
        None => {
            sample.errors += 1;
            0
        }
    };
    if listed != threads {
        eprintln!("bench: thread.list named {listed} Threads, not {threads}");
        sample.errors += 1;
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().ok().flatten().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            sample.errors += 1;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let parts = fixture::scratch("server-parts");
    let store = parts.join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let open = Instant::now();
    let opened = ferrite_engine::store::Store::open(&store).expect("open the Store");
    let reopen = opened.open_threads().unwrap_or_default();
    sample.set("inproc_store_open_ms", ms(open.elapsed()));
    let made = Instant::now();
    let mut engine = ferrite_engine::engine::Engine::try_new(
        opened,
        Box::new(fixture::Scripted::fed(fixture::Feeds::default())),
    )
    .expect("an Engine");
    sample.set("inproc_engine_new_ms", ms(made.elapsed()));
    let revived = Instant::now();
    engine.set_watched(Default::default());
    let mut each = Vec::new();
    for thread in &reopen {
        let one = Instant::now();
        if engine.revive_unwatched(*thread).is_err() {
            sample.errors += 1;
        }
        drop(engine.take_messages());
        each.push(ms(one.elapsed()));
    }
    sample.set("inproc_revive_all_ms", ms(revived.elapsed()));
    if !each.is_empty() {
        sample.set("inproc_revive_each_ms", median(&each));
    }
    sample.work = format!(
        "{} open Threads, {:.1} MB of logs, ferrited listed {listed}, {} revived in process",
        threads,
        log_bytes as f64 / 1e6,
        reopen.len()
    );
    sample
}

fn window_welcome(
    store: &Path,
    started: Instant,
) -> Option<(Duration, ferrite_core::link::Attached)> {
    let address = ferrite_core::link::address(store);
    while started.elapsed() < Duration::from_secs(120) {
        let hello = ferrite_core::protocol::ClientMessage::Hello {
            generation: ferrite_core::protocol::GENERATION,
            client: ferrite_core::protocol::Peer {
                name: "ferrite-bench".into(),
                version: "0".into(),
            },
            capabilities: Vec::new(),
        };
        if let Ok(attached) = ferrite_core::link::Client::attach(&address, hello) {
            return Some((started.elapsed(), attached));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    None
}

fn api_first_answer(store: &Path, started: Instant) -> Option<(Duration, usize)> {
    use std::io::{BufRead, Write};
    let address = ferrite_core::link::api_address(store);
    let request = serde_json::json!({ "id": "bench", "method": "thread.list", "params": {} });
    while started.elapsed() < Duration::from_secs(120) {
        let Ok(stream) = ferrite_core::link::connect(&address) else {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        let mut writer = ferrite_core::link::TryClone::try_clone(&stream).ok()?;
        if writer.write_all(format!("{request}\n").as_bytes()).is_err() {
            continue;
        }
        let mut line = String::new();
        if std::io::BufReader::new(stream).read_line(&mut line).is_err() || line.is_empty() {
            continue;
        }
        let at = started.elapsed();
        let answer: serde_json::Value = serde_json::from_str(&line).ok()?;
        let listed = answer["result"]["threads"]
            .as_array()
            .or_else(|| answer["result"].as_array())
            .map_or(0, Vec::len);
        if answer.get("error").is_some() {
            eprintln!("bench: the API refused: {line}");
            return None;
        }
        return Some((at, listed));
    }
    None
}

fn repo(files: usize) -> PathBuf {
    fixture::kept(&format!("repo-{files}"), |dir| {
        for file in 0..files {
            let path = dir.join(format!("src/m{:04}/f{:03}.rs", file / 100, file % 100));
            if file % 100 == 0 {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            }
            std::fs::write(&path, format!("pub fn f{file}() -> usize {{ {file} }}\n")).unwrap();
        }
        std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
        fixture::git(dir, &["init", "-q"]);
        fixture::git(dir, &["add", "-A"]);
        fixture::git(
            dir,
            &["-c", "user.name=bench", "-c", "user.email=bench@localhost", "commit", "-qm", "seed"],
        );
    })
}

pub fn stamp(files: usize) -> Sample {
    let dir = repo(files);
    ferrite_core::git_read::checkout_stamp(&dir, &[]);
    let mut sample = Sample::default();
    let started = Instant::now();
    let stamp = ferrite_core::git_read::checkout_stamp(&dir, &[]);
    sample.set("stamp_ms", ms(started.elapsed()));
    let started = Instant::now();
    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .status();
    sample.set("git_status_ms_for_scale", ms(started.elapsed()));
    if stamp.is_none() || !status.is_ok_and(|status| status.success()) {
        sample.errors += 1;
    }
    let file = dir.join("src/m0000/f000.rs");
    let then = std::fs::metadata(&file).and_then(|meta| meta.modified()).unwrap();
    let handle = std::fs::File::options().write(true).open(&file).unwrap();
    handle.set_modified(then - Duration::from_secs(3_600)).unwrap();
    if ferrite_core::git_read::checkout_stamp(&dir, &[]) == stamp {
        eprintln!("bench: the stamp did not move with a file");
        sample.errors += 1;
    }
    handle.set_modified(then).unwrap();
    sample.work = format!("{files} tracked files walked per stamp");
    sample
}

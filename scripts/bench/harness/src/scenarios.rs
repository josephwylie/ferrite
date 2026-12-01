//! Each metric's run: what it builds, what it times, what it counts.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::provider::Provider;
use ferrite_core::activity::ExecutionEvent;
use ferrite_core::ToolResult;

use crate::fixture::{self, Built, Planned};
use crate::window::{self, Served, Window};
use crate::{median, Sample};

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

/// One run of `metric`'s `case`, in this process.
pub fn run(metric: &str, case: &str) -> Sample {
    match (metric, case) {
        ("stream-delta", "heavy") => stream(Transcript::Heavy, 0),
        ("stream-delta", "easy") => stream(Transcript::Easy, 0),
        ("nav-parked", "parked500") => stream(Transcript::Easy, 500),
        ("nav-parked", "parked0") => stream(Transcript::Easy, 0),
        ("switch", "4mb") => switch(4_000_000),
        ("switch", "50kb") => switch(50_000),
        ("server-start", "n20") => server_start(20),
        ("server-start", "n1") => server_start(1),
        _ => panic!("no case {case} for {metric}"),
    }
}

/// `runs` of each of `cases`, alternating, in this process.
pub fn alternate<'a>(metric: &str, cases: &[&'a str], runs: usize) -> Vec<(&'a str, Sample)> {
    match metric {
        "stamp" => stamp(cases, runs),
        _ => panic!("{metric} runs in its own processes"),
    }
}

// ---------------------------------------------------------------- streaming

#[derive(Clone, Copy, PartialEq)]
enum Transcript {
    /// 200 Blocks: 100 Reads of the checkout's files and 100 long answer
    /// paragraphs between them, each with ~24 inline code spans, ~9 of
    /// them paths in the checkout.
    Heavy,
    /// A prompt and one short answer.
    Easy,
}

/// How many deltas a run streams and times.
const DELTAS: usize = 120;

/// The message block the timed deltas stream into.
const STREAM: &str = "msg-streaming";

/// Suspects 1 and 4. A Thread streams one word at a time into the focused
/// Pane, after `transcript` and with `parked` parked Threads in its
/// Server. For each delta: the cost of the window step that drew it (the
/// pump applying it, the Panes synced, the frame drawn), every window step
/// from its send until it was drawn, and the wall time from the agent's
/// send to the frame that drew it. Also the cost of steps that drew no
/// delta (animation frames, empty pumps).
fn stream(transcript: Transcript, parked: usize) -> Sample {
    let dir = fixture::scratch("stream");
    let store = dir.join("threads");
    if parked > 0 {
        let kept = fixture::kept(&format!("parked-{parked}"), |dir| {
            let plans: Vec<Planned> = (0..parked)
                .map(|_| Planned {
                    log_bytes: 8_000,
                    parked: true,
                })
                .collect();
            fixture::build_store(dir, &plans);
        });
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
    // A turn runs, as it does while an agent streams.
    let _ = served.core.send(key, "Walk the reconcile path and report.".into());
    let feeds = served.feeds.clone();
    let mut window = Window::open(served.core);
    window.run_for(Duration::from_millis(500));
    let mut events = Vec::new();
    if transcript == Transcript::Heavy {
        let files = fixture::checkout_files();
        for block in 0..100 {
            let id = format!("toolu_seed_{block}");
            events.push(fixture::main(
                &format!("{id}-use"),
                ExecutionEvent::ToolStarted {
                    id: id.clone(),
                    name: "Read".into(),
                    input: serde_json::json!({
                        "file_path": checkout.join(&files[block % files.len()]).to_string_lossy()
                    }),
                },
            ));
            events.push(fixture::main(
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
                events.push(fixture::main(
                    &format!("msg-seed-{block}"),
                    ExecutionEvent::TextDelta { text: delta },
                ));
            }
        }
    } else {
        events.push(fixture::main(
            "msg-seed",
            ExecutionEvent::TextDelta {
                text: "Looking at the reconcile path now.\n\n".into(),
            },
        ));
    }
    events.push(fixture::main(
        STREAM,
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
    // What a window does once as it starts (with many parked Threads, a
    // `git` per Thread for its branch: `facts::Lookups`) runs here, on the
    // test scheduler's one thread; it is timed apart and kept out of the
    // deltas' numbers.
    let (settled, settle_longest) = settle(&mut window);
    window.shot("stream-seeded");

    let (mut carried, mut waited, mut latency, mut idle) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut steps, mut probes) = (Duration::ZERO, Duration::ZERO);
    let measured = Instant::now();
    for delta in 0..DELTAS {
        let word = format!("w{delta:04}");
        let sent = Instant::now();
        let text = format!(" {word}");
        Served::feed(&feeds, thread, fixture::main(STREAM, ExecutionEvent::TextDelta { text }));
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
        // An agent's pace: the next word ~25 ms after this one.
        while sent.elapsed() < Duration::from_millis(25) {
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
        // Steps that drew no delta yet cost a frame's worth or more.
        let long: Vec<f64> = idle.iter().copied().filter(|step| *step > 4.0).collect();
        sample.set("idle_long_steps_per_s", long.len() as f64 / wall.as_secs_f64());
        sample.set("idle_long_step_ms", if long.is_empty() { 0.0 } else { median(&long) });
    }
    // Everything the window thread did while the deltas streamed, per
    // delta, and as a share of the wall time: what a stream costs it.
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
        if transcript == Transcript::Heavy { "200 Blocks" } else { "2 Blocks" },
    );
    sample
}

fn percentile(values: &[f64], at: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    sorted[((sorted.len() - 1) as f64 * at).round() as usize]
}

/// Step the window until 1.5 s pass with no step over 50 ms: how long that
/// took, and its longest step.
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

/// Step the window until its newest answer shows `words`.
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

// ---------------------------------------------------------------- switch

/// Suspect 2. An open Thread with `bytes` of log, not drawn by the window,
/// is clicked in the nav: from the click to the first frame that draws its
/// last answer, and the window's own busy time in between.
fn switch(bytes: u64) -> Sample {
    let kept = fixture::kept(&format!("history-{bytes}"), |dir| {
        fixture::build_store(
            dir,
            &[Planned {
                log_bytes: bytes,
                parked: true,
            }],
        );
    });
    let built = Built::load(&kept);
    let (long, marker, log_bytes) = built.threads[0].clone();
    let dir = fixture::scratch("switch");
    let store = dir.join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let checkout = fixture::checkout();
    let feeds = window::serve(&store);
    // Open on the Server as a launch leaves a Thread (`revive_launch`):
    // revived by another client, so the window has never watched it.
    {
        let mut other = window::attach(&store);
        let key = ferrite_core::ThreadKey::new(other.first_machine(), long);
        other.revive_and_wait(key).expect("revive the long Thread");
    }
    let mut served = Served {
        core: window::attach(&store),
        feeds,
    };
    let machine = served.core.first_machine();
    let shown = served
        .core
        .open(machine, Provider::Claude, WorkspaceChoice::Main { checkout })
        .expect("open the shown Thread");
    served.await_session(shown.thread());
    served.core.focus_thread(shown);
    let mut window = Window::open(served.core);
    window.run_for(Duration::from_millis(1_500));
    let mut sample = Sample::default();
    if window.answer_shows(&marker) {
        eprintln!("bench: the long Thread was drawn before the switch");
        sample.errors += 1;
    }
    window.shot("switch-before");
    let selector = format!("nav-thread-{long}");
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
    } else {
        eprintln!("bench: the long Thread's last answer was never drawn");
        sample.errors += 1;
    }
    sample.work = format!(
        "log {log_bytes} bytes, last answer {marker} drawn: {drawn}, {steps} window steps"
    );
    sample
}

// ---------------------------------------------------------------- server start

/// Suspect 3. `ferrited server` (this build's, beside the bench) started on
/// a Store holding `threads` open Threads with ~2 MB logs: from the spawn
/// to the first window welcome and to the first API answer. Then the same
/// start in this process, timed in parts: the Store opened, the Engine
/// made, each Thread revived.
fn server_start(threads: usize) -> Sample {
    let kept = fixture::kept(&format!("open-{threads}"), |dir| {
        let plans: Vec<Planned> = (0..threads)
            .map(|_| Planned {
                log_bytes: 2_000_000,
                parked: false,
            })
            .collect();
        fixture::build_store(dir, &plans);
    });
    let built = Built::load(&kept);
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
            // Our own child, by its handle: never anything by name.
            let _ = child.kill();
            sample.errors += 1;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // The same start in this process, in parts.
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

/// Connect as a window does until the Server welcomes it.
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

/// Ask the API for its Threads until it answers: when, and how many.
fn api_first_answer(store: &Path, started: Instant) -> Option<(Duration, usize)> {
    use std::io::{BufRead, Write};
    let address = ferrite_engine::api::address(store);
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

// ---------------------------------------------------------------- stamp

/// A checkout of `files` small tracked files, 100 to a folder, committed.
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

/// Suspect 5. One `checkout_stamp` of each checkout per run, alternating,
/// on a warm file cache (the cadence keeps it warm). Each case also checks
/// that the stamp reads the work tree: a file's time moved back moves it.
fn stamp<'a>(cases: &[&'a str], runs: usize) -> Vec<(&'a str, Sample)> {
    let repos: Vec<(&str, PathBuf, usize)> = cases
        .iter()
        .map(|case| {
            let files = if *case == "files100k" { 100_000 } else { 10 };
            (*case, repo(files), files)
        })
        .collect();
    let mut out = Vec::new();
    for (_, dir, _) in &repos {
        // Warm the cache as the cadence does: once before timing.
        ferrite_core::git_read::checkout_stamp(dir, &[]);
    }
    for _ in 0..runs {
        for (case, dir, files) in &repos {
            let mut sample = Sample::default();
            let started = Instant::now();
            let stamp = ferrite_core::git_read::checkout_stamp(dir, &[]);
            sample.set("stamp_ms", ms(started.elapsed()));
            let started = Instant::now();
            let status = Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(dir)
                .stdout(Stdio::null())
                .status();
            sample.set("git_status_ms_for_scale", ms(started.elapsed()));
            if stamp.is_none() || !status.is_ok_and(|status| status.success()) {
                sample.errors += 1;
            }
            // The walk reads the files: one moved back moves the stamp.
            let file = dir.join("src/m0000/f000.rs");
            let then = std::fs::metadata(&file).and_then(|meta| meta.modified()).unwrap();
            let handle = std::fs::File::options().write(true).open(&file).unwrap();
            handle.set_modified(then - Duration::from_secs(3_600)).unwrap();
            if ferrite_core::git_read::checkout_stamp(dir, &[]) == stamp {
                eprintln!("bench: the stamp did not move with a file");
                sample.errors += 1;
            }
            handle.set_modified(then).unwrap();
            sample.work = format!("{files} tracked files walked per stamp");
            out.push((*case, sample));
        }
    }
    out
}


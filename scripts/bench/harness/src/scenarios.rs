use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::provider::Provider;
use ferrite_core::activity::ExecutionEvent;
use ferrite_core::git_read::git_spawns_on_this_thread;
use ferrite_core::{SessionEvent, ThreadId, ToolResult};

use crate::fixture::{self, Built, Feeds};
use crate::window::{self, Pointer, Served, ServerProcess, Window};
use crate::{median, threads, Sample};

pub fn ms(duration: Duration) -> f64 {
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
    /// One paragraph: a file chip, then this many bytes of prose and inline
    /// code already in the streamed answer.
    Tail(usize),
    /// The same paragraph without the file chip, some of its code of several
    /// words.
    Plain(usize),
    /// An open code block of one line this long, with no place for a word to
    /// break, which the words streamed go on.
    Unbroken(usize),
    /// `LONG_ANSWER` bytes of paragraphs with inline code and no file chip.
    LongPlain,
}

const LONG_ANSWER: usize = 40_000;

const DELTAS: usize = 120;

const STREAMED_ID: &str = "msg-streaming";

const AGENT_PACE: Duration = Duration::from_millis(25);

const LONG_STEP_MS: f64 = 4.0;

/// A window on a Thread whose agent has said `transcript` and goes on.
struct Streaming {
    window: Window,
    feeds: Feeds,
    thread: ThreadId,
    errors: u64,
    settled: Duration,
    settle_longest: Duration,
    settle_git_starts: u64,
}

fn seed(transcript: Transcript, parked: usize) -> Streaming {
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
    let git_before = git_spawns_on_this_thread();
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
        Transcript::Tail(bytes) | Transcript::Plain(bytes) => {
            let (moved, handed) = match transcript {
                Transcript::Tail(_) => (format!("`{}`", fixture::checkout_files()[0]), "Vec<Block>"),
                _ => ("the pane".to_string(), "cargo check --workspace --all-targets"),
            };
            let mut text = format!("The change in {moved} moves one row.");
            let mut call = 0;
            while text.len() < bytes {
                text.push_str(&format!(
                    " Then `reconcile_{call}` hands `{handed}` over once, and `sync_members` reads it only when the row moved."
                ));
                call += 1;
            }
            text.push(' ');
            events.push(fixture::main_content(STREAMED_ID, ExecutionEvent::TextDelta { text }));
        }
        Transcript::Unbroken(bytes) => {
            let mut text = String::from("The row as the model gives it:\n\n```json\n[0.0123");
            for number in 0.. {
                if text.len() >= bytes {
                    break;
                }
                text.push_str(&format!(",-0.{:04}", number * 7919 % 10_000));
            }
            text.push(',');
            events.push(fixture::main_content(STREAMED_ID, ExecutionEvent::TextDelta { text }));
        }
        Transcript::LongAnswer | Transcript::LongPlain => {
            let mut prose = String::new();
            for paragraph in 0.. {
                if prose.len() >= LONG_ANSWER {
                    break;
                }
                prose.push_str(&match transcript {
                    Transcript::LongPlain => format!(
                        "Then `reconcile_{paragraph}` hands `Vec<Block>` over once, and `sync_members` reads it only when the row moved. "
                    )
                    .repeat(8),
                    _ => fixture::answer_paragraph(paragraph),
                });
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
            text: match transcript {
                Transcript::Unbroken(_) => "SEEDEND".into(),
                _ => "SEEDEND streaming".into(),
            },
        },
    ));
    // `pump-disk stream` counts from here.
    ferrite_core::disk::slow::take();
    for event in events {
        Served::feed(&feeds, thread, event);
    }
    let mut errors = 0;
    if !wait_for(&mut window, "SEEDEND", Duration::from_secs(120)) {
        eprintln!("bench: the seeded transcript was never drawn");
        errors += 1;
    }
    let (settled, settle_longest) = settle(&mut window);
    let settle_git_starts = git_spawns_on_this_thread() - git_before;
    window.shot("stream-seeded");
    Streaming { window, feeds, thread, errors, settled, settle_longest, settle_git_starts }
}

pub fn stream(transcript: Transcript, parked: usize) -> Sample {
    let Streaming {
        mut window,
        feeds,
        thread,
        mut errors,
        settled,
        settle_longest,
        settle_git_starts,
    } = seed(transcript, parked);
    let (mut carried, mut waited, mut latency, mut idle) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut steps, mut probes) = (Duration::ZERO, Duration::ZERO);
    let drawn_before = window.draws();
    let measured = Instant::now();
    for delta in 0..DELTAS {
        let word = format!("w{delta:04}");
        let sent = Instant::now();
        let text = match transcript {
            Transcript::Tail(_) | Transcript::Plain(_) if delta % 4 == 0 => format!(" `{word}`"),
            Transcript::Unbroken(_) => format!(",{word}"),
            _ => format!(" {word}"),
        };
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
    sample.set("draws_per_delta", (window.draws() - drawn_before) as f64 / DELTAS as f64);
    window.shot("stream-end");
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
    sample.set("settle_git_starts", settle_git_starts as f64);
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
            Transcript::Tail(_) => "one paragraph, its file chip first",
            Transcript::Plain(_) => "one paragraph, no file chip",
            Transcript::Unbroken(_) => "one unbroken line of code",
            Transcript::LongPlain => "one answer of over 40 KB, no file chip",
        },
    );
    sample
}

const DRAGGED_FRAMES: usize = 120;

/// How far the edge moves from one frame to the next.
const DRAG_STEP: f32 = 4.;

/// Drags the Panel's edge under `transcript`, and times the frames that gave
/// its column another width.
pub fn resize(transcript: Transcript) -> Sample {
    let Streaming { mut window, errors, .. } = seed(transcript, 0);
    let column = |window: &mut Window| f32::from(window.bounds("transcript-answer").expect("the answer").size.width);
    let mut pointer = window.bounds("panel-edge").expect("the Panel's edge").center();
    window.pointer(Pointer::Down, pointer);
    window.shot("resize-before");
    let mut frames = Vec::new();
    let mut width = column(&mut window);
    for frame in 0..DRAGGED_FRAMES {
        // 24 px in and out again, over and over: further in the Pane has its
        // least width.
        let step = if frame / 6 % 2 == 0 { -DRAG_STEP } else { DRAG_STEP };
        pointer.x += gpui::px(step);
        let busy = window.pointer(Pointer::Drag, pointer) + window.step().busy();
        let now = column(&mut window);
        // The edge skips some of the moves outward and catches up on the next.
        if std::mem::replace(&mut width, now) != now {
            frames.push(ms(busy));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    window.shot("resize-after");
    window.pointer(Pointer::Up, pointer);
    assert!(frames.len() > DRAGGED_FRAMES / 2, "only {} moves moved the edge", frames.len());
    let mut sample = Sample::default();
    sample.set("frame_ms", median(&frames));
    sample.set("frame_p90_ms", percentile(&frames, 0.9));
    sample.set("frame_max_ms", frames.iter().copied().fold(0.0, f64::max));
    sample.errors = errors;
    sample.work = format!("{} of {DRAGGED_FRAMES} moves gave the column a new width", frames.len());
    sample
}

const LETTERS: usize = 200;

const TYPED: &str = "the row that moved is the only one the window should draw again ";

/// A fast typist's.
const TYPING_PACE: Duration = Duration::from_millis(60);

/// Paces watched with nothing typed: what the window draws on its own.
const STILL: usize = 50;

const PROMPT: &str = "focused-prompt-editor";

const OTHER_PROMPT: &str = "prompt-editor";

const SIDE_CHAT: &str = "side-chat";

/// A side chat open in the Panel, its first question asked.
pub struct SideChat {
    pub agent: Agent,
    pub typed_in: Composer,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Agent {
    /// It has answered, in `SIDE_REPLY` lines.
    Idle,
    /// Its answer goes on while the letters are typed.
    Streaming,
}

const SIDE_REPLY: usize = 30;

/// The side chat's agent, as it answers.
struct Speaker {
    feeds: Feeds,
    fork: ThreadId,
    answer: Box<dyn Iterator<Item = SessionEvent>>,
    said: Instant,
}

impl Speaker {
    fn say(&mut self) {
        if self.said.elapsed() >= AGENT_PACE {
            self.said = Instant::now();
            Served::feed(&self.feeds, self.fork, self.answer.next().expect("it never ends"));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Composer {
    Thread,
    SideChat,
}

/// Opens the side chat as the operator does and asks it a question; its agent
/// if that goes on answering.
fn open_side_chat(window: &mut Window, feeds: &Feeds, thread: ThreadId, agent: Agent) -> Option<Speaker> {
    let patience = Duration::from_secs(30);
    assert!(window.click("panel-plus"), "no Panel");
    window.run_for(Duration::from_millis(500));
    window.press("s");
    // The fork's own prompt box, in place of the one it starts under.
    assert!(
        wait_until(window, patience, |window| prompt_of(window, Composer::SideChat).is_some()),
        "the side chat never started"
    );
    focus(window, thread, Composer::SideChat);
    window.press("q");
    window.press("enter");
    let forked = |feeds: &Feeds| feeds.lock().unwrap().keys().copied().find(|fed| *fed != thread);
    assert!(wait_until(window, patience, |_| forked(feeds).is_some()), "the side chat's agent never started");
    let fork = forked(feeds)?;
    let mut speaker = Speaker {
        feeds: feeds.clone(),
        fork,
        answer: Box::new(fixture::endless_answer()),
        said: Instant::now(),
    };
    let first: Vec<SessionEvent> = match agent {
        Agent::Idle => fixture::reply_turn(SIDE_REPLY),
        Agent::Streaming => speaker.answer.by_ref().take(20).collect(),
    };
    for event in first {
        Served::feed(feeds, fork, event);
    }
    // A word near the start of either answer.
    let answered = wait_until(window, patience, |window| window.text(SIDE_CHAT).concat().contains("keeps"));
    assert!(answered, "the side chat's answer was never drawn");
    (agent == Agent::Streaming).then_some(speaker)
}

/// The prompt box of `composer`, by where the last frame drew it.
fn prompt_of(window: &mut Window, composer: Composer) -> Option<&'static str> {
    let side_chat = window.bounds(SIDE_CHAT);
    [PROMPT, OTHER_PROMPT].into_iter().find(|prompt| {
        let Some(at) = window.bounds(prompt) else {
            return false;
        };
        let inside = side_chat.is_some_and(|side_chat| side_chat.contains(&at.center()));
        inside == (composer == Composer::SideChat)
    })
}

/// A press on a chat gives its prompt box the keyboard.
fn focus(window: &mut Window, thread: ThreadId, composer: Composer) {
    let pressed = match composer {
        Composer::Thread => format!("view-thread-{thread}"),
        Composer::SideChat => prompt_of(window, composer).expect("the side chat's prompt box").into(),
    };
    window.click(&pressed);
    window.run_for(Duration::from_millis(100));
    assert_eq!(prompt_of(window, composer), Some(PROMPT), "the prompt box does not hold the keyboard");
}

pub fn typing_beside(agent: Agent, typed_in: Composer) -> Sample {
    typing(fixture::long_reply(), Some(SideChat { agent, typed_in }))
}

/// Types under the reply of the one Thread in `kept`, or in the side chat.
/// A letter that never shows in the prompt box it is typed into ends the run
/// with a panic, so no number is reported for it; so does a frame without the
/// side chat it should show.
pub fn typing(kept: PathBuf, beside: Option<SideChat>) -> Sample {
    let built = Built::load(&kept);
    let (thread, marker, log_bytes) = built.threads[0].clone();
    let store = fixture::scratch("typing").join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let Served { mut core, feeds } = Served::start(&store);
    let key = ferrite_core::ThreadKey::new(core.first_machine(), thread);
    core.revive_and_wait(key).expect("revive the Thread");
    core.focus_thread(key);
    let mut window = Window::open(core);
    assert!(
        wait_for(&mut window, &marker, Duration::from_secs(120)),
        "the reply's last line was never drawn"
    );
    let mut speaker =
        beside.as_ref().and_then(|side_chat| open_side_chat(&mut window, &feeds, thread, side_chat.agent));
    let typed_in = beside.as_ref().map_or(Composer::Thread, |side_chat| side_chat.typed_in);
    settle(&mut window);
    let still = window.draws();
    let mut still_busy = Duration::ZERO;
    for _ in 0..STILL {
        still_busy += pace(&mut window, Instant::now(), &mut speaker);
    }
    let still = window.draws() - still;
    focus(&mut window, thread, typed_in);
    settle(&mut window);
    window.shot("typing-before");

    let (mut to_frame, mut grew, mut busy) = (Vec::new(), Vec::new(), Duration::ZERO);
    let mut height = window.bounds(PROMPT).map(|at| at.size.height);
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
                let now = window.bounds(PROMPT).map(|at| at.size.height);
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
        assert_eq!(prompt_of(&mut window, typed_in), Some(PROMPT), "the letter went to the other prompt box");
        assert_eq!(window.bounds(SIDE_CHAT).is_some(), beside.is_some(), "the side chat left the frame");
        busy += window.key_up(&key);
        busy += pace(&mut window, pressed, &mut speaker);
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
    sample.set("still_draws_per_pace", still as f64 / STILL as f64);
    sample.set("still_window_ms_per_pace", ms(still_busy) / STILL as f64);
    sample.work = format!(
        "{} of {LETTERS} letters drawn in the {} prompt box, {} of them on a new line of it, side chat {}, log {log_bytes} bytes",
        to_frame.len(),
        match typed_in {
            Composer::Thread => "Thread's",
            Composer::SideChat => "side chat's",
        },
        grew.len(),
        match beside.map(|side_chat| side_chat.agent) {
            None => "closed",
            Some(Agent::Idle) => "idle",
            Some(Agent::Streaming) => "streaming",
        },
    );
    sample
}

/// The window's work until `TYPING_PACE` after `since`, `speaker` answering.
fn pace(window: &mut Window, since: Instant, speaker: &mut Option<Speaker>) -> Duration {
    let mut busy = Duration::ZERO;
    loop {
        if let Some(speaker) = speaker {
            speaker.say();
        }
        busy += window.step().busy();
        if since.elapsed() >= TYPING_PACE {
            return busy;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
}

pub fn percentile(values: &[f64], at: f64) -> f64 {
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

pub fn wait_for(window: &mut Window, words: &str, patience: Duration) -> bool {
    wait_until(window, patience, |window| window.answer_shows(words))
}

fn wait_until(window: &mut Window, patience: Duration, mut met: impl FnMut(&mut Window) -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < patience {
        window.step();
        if met(window) {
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
    /// The Server has listed the Thread as parked and read no more of it. One
    /// before it left the index beside the log.
    Parked,
    /// The same, and there is no index.
    Unindexed,
    /// The same, and the Server began to make it `SWEPT_FOR` ago.
    Indexing,
}

/// Less than a sweep of `delegating_history` takes.
const SWEPT_FOR: Duration = Duration::from_millis(300);

/// A window beside `kept`'s long Thread, which it does not show yet.
pub struct Beside {
    pub window: Window,
    pub server: ServerProcess,
    witness: ferrite_core::link::Attached,
    pub long: ThreadId,
    /// The words that end its last answer, and that answer's turn.
    pub marker: String,
    pub log_bytes: u64,
    pub store: PathBuf,
}

pub fn beside(kept: &Path, before: Before) -> Beside {
    let built = Built::load(kept);
    let (long, marker, log_bytes) = built.threads[0].clone();
    let dir = fixture::scratch("switch");
    let store = dir.join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    if before == Before::Parked {
        fixture::index(&store);
    }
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
    if before != Before::Revived {
        window.click("nav-shelf-parked");
        window.run_for(Duration::from_millis(1_000));
    }
    Beside { window, server, witness, long, marker, log_bytes, store }
}

/// What a click took until what it asks for was drawn.
struct Click {
    drawn: Option<Duration>,
    busy: Duration,
    longest: Duration,
    steps: usize,
}

impl Click {
    /// Click `selector` and step the window until `met`. `None`: it draws no
    /// such thing.
    fn on(window: &mut Window, selector: &str, mut met: impl FnMut(&mut Window) -> bool) -> Option<Self> {
        let started = Instant::now();
        if !window.click(selector) {
            eprintln!("bench: nothing drawn as {selector}");
            return None;
        }
        let mut click = Self { drawn: None, busy: Duration::ZERO, longest: Duration::ZERO, steps: 0 };
        while started.elapsed() < Duration::from_secs(60) {
            let step = window.step();
            click.busy += step.busy();
            click.longest = click.longest.max(step.busy());
            click.steps += 1;
            if met(window) {
                click.drawn = Some(started.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        Some(click)
    }

    fn report(&self, sample: &mut Sample) {
        let Some(drawn) = self.drawn else {
            eprintln!("bench: what was clicked was never drawn");
            sample.errors += 1;
            return;
        };
        sample.set("click_to_drawn_ms", ms(drawn));
        sample.set("window_busy_ms", ms(self.busy));
        sample.set("longest_step_ms", ms(self.longest));
    }
}

pub fn switch(kept: PathBuf, before: Before) -> Sample {
    let Beside { mut window, mut server, witness, long, marker, log_bytes, store } = beside(&kept, before);
    let mut sample = Sample::default();
    if window.answer_shows(&marker) {
        eprintln!("bench: the long Thread was drawn before the switch");
        sample.errors += 1;
    }
    window.shot("switch-before");
    let this = std::process::id();
    if before == Before::Indexing {
        server.index_logs();
        window.run_for(SWEPT_FOR);
        if store.join(long.to_string()).join("log.index").exists() {
            eprintln!("bench: the index was made before the click");
            sample.errors += 1;
        }
    }
    let opened = (before != Before::Revived).then(|| {
        let load = threads::Load::of(server.id());
        std::thread::spawn(move || (first_open(witness, long), load.busiest_ms()))
    });
    sample.set("server_before_ws_mb", server.working_set_mb("WorkingSet64"));
    sample.set("window_before_ws_mb", window::working_set_mb(this, "WorkingSet64"));
    let started = Instant::now();
    let selector = format!("nav-thread-{long}");
    let Some(click) = Click::on(&mut window, &selector, |window| window.answer_shows(&marker)) else {
        sample.errors += 1;
        return sample;
    };
    window.shot("switch-after");
    click.report(&mut sample);
    if click.drawn.is_some() {
        sample.set("window_after_ws_mb", window::working_set_mb(this, "WorkingSet64"));
        sample.set("server_peak_ws_mb", server.working_set_mb("PeakWorkingSet64"));
        if let Some(opened) = opened {
            let (at, busiest) = opened.join().expect("the witness");
            match at.and_then(|at| at.checked_duration_since(started)) {
                Some(load) => {
                    sample.set("server_load_ms", ms(load));
                    sample.set("server_load_thread_cpu_ms", busiest);
                }
                None => {
                    eprintln!("bench: the Server did not open the long Thread after the click");
                    sample.errors += 1;
                }
            }
        }
    }
    sample.work = format!(
        "log {log_bytes} bytes, last answer {marker} drawn: {}, {} window steps",
        click.drawn.is_some(),
        click.steps
    );
    sample
}

/// The long Thread shows; a click on the row of the Subagent its last turn
/// had opens that one, which finished long ago.
pub fn open_subagent(kept: PathBuf) -> Sample {
    let Beside { mut window, server: _server, long, marker, log_bytes, .. } = beside(&kept, Before::Revived);
    let mut sample = Sample::default();
    let turn = fixture::turn_of(&marker);
    let call = fixture::agent_call(turn, 0);
    let row = format!("agent-row-{call}");
    let shown = Click::on(&mut window, &format!("nav-thread-{long}"), |window| window.answer_shows(&marker));
    window.run_for(Duration::from_millis(500));
    let mut open = |selector: &str| window.scroll_to(selector) && window.click(selector);
    let found = shown.is_some()
        && open("turn-fold-words")
        && open(&format!("agent-step-{call}"))
        && window.scroll_to(&row);
    if !found {
        eprintln!("bench: no row of the last turn's Subagent");
        window.shot("subagent-lost");
        sample.errors += 1;
        return sample;
    }
    window.shot("subagent-before");
    let report = fixture::report(turn, 0);
    let words = report.split('`').next().expect("the report's first words");
    let opened = |window: &mut Window| window.bounds(&row).is_none() && window.answer_shows(words);
    let Some(click) = Click::on(&mut window, &row, opened) else {
        sample.errors += 1;
        return sample;
    };
    window.shot("subagent-after");
    click.report(&mut sample);
    sample.work = format!(
        "log {log_bytes} bytes, Subagent {row}'s report drawn: {}, {} window steps",
        click.drawn.is_some(),
        click.steps
    );
    sample
}

/// A window's end of the link, which reads a line only when told to.
struct Line {
    server: std::io::BufReader<ferrite_core::link::Stream>,
    /// What the messages that carried deltas came to.
    bytes: usize,
    messages: usize,
    /// The deltas' own words.
    said: String,
}

impl Line {
    fn watching(store: &Path, thread: ThreadId) -> Self {
        use std::io::Write;
        let mut stream = ferrite_core::link::connect(&ferrite_core::link::address(store)).expect("reach the Server");
        let watch = ferrite_core::protocol::ClientMessage::Watch { thread, resume: None };
        for message in [hello(), watch] {
            stream.write_all(&ferrite_core::protocol::encode(&message)).expect("speak to the Server");
        }
        Self { server: std::io::BufReader::new(stream), bytes: 0, messages: 0, said: String::new() }
    }

    fn read(&mut self) -> serde_json::Value {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut self.server, &mut line).expect("hear the Server");
        let message: serde_json::Value = serde_json::from_str(&line).expect("a message is JSON");
        let first = message.pointer("/input/record/observation/event/text");
        let more = message["then"].as_array().into_iter().flatten().map(|more| &more[2]);
        let words: String = first.into_iter().chain(more).filter_map(|words| words.as_str()).collect();
        if !words.is_empty() {
            self.bytes += line.len();
            self.messages += 1;
            self.said.push_str(&words);
        }
        message
    }
}

/// 1,000 deltas of one answer as a window that watches the Thread is sent
/// them: it hears each before the next is said, or, `behind`, none before all
/// are, so that those that wait for it are sent as one.
pub fn link_bytes(behind: bool) -> Sample {
    const DELTAS: usize = 1_000;
    let store = fixture::scratch("link").join("threads");
    let mut served = Served::start(&store);
    let machine = served.core.first_machine();
    let checkout = fixture::checkout();
    let key = served
        .core
        .open(machine, Provider::Claude, WorkspaceChoice::Main { checkout })
        .expect("open the streaming Thread");
    let thread = key.thread();
    served.await_session(thread);
    let mut line = Line::watching(&store, thread);
    while line.read()["type"] != "opening" {}

    let text: String = (0..20).map(fixture::answer_paragraph).collect();
    let deltas = fixture::deltas(&text, 5);
    let mut said = 0;
    for text in &deltas[..DELTAS] {
        said += text.len();
        let event = ExecutionEvent::TextDelta { text: text.clone() };
        Served::feed(&served.feeds, thread, fixture::main_content(STREAMED_ID, event));
        while !behind && line.said.len() < said {
            line.read();
        }
        if behind {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    while line.said.len() < said {
        line.read();
    }
    let mut sample = Sample::default();
    if line.said != deltas[..DELTAS].concat() {
        eprintln!("bench: the link carried other words");
        sample.errors += 1;
    }
    sample.set("link_bytes", line.bytes as f64);
    sample.set("messages", line.messages as f64);
    sample.work = format!("{DELTAS} deltas of 5 letters");
    sample
}

/// How soon after the last a key of a search is typed.
const SEARCH_PACE: Duration = Duration::from_millis(120);

/// Step `window` until `done` or a minute passes: how long that took, and
/// the longest step.
fn until(window: &mut Window, mut done: impl FnMut(&mut Window) -> bool) -> Option<(Duration, Duration)> {
    let (started, mut longest) = (Instant::now(), Duration::ZERO);
    while started.elapsed() < Duration::from_secs(60) {
        longest = longest.max(window.step().busy());
        if done(window) {
            return Some((started.elapsed(), longest));
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    None
}

pub fn search(kept: PathBuf) -> Sample {
    let built = Built::load(&kept);
    let log_bytes: u64 = built.threads.iter().map(|(_, _, bytes)| bytes).sum();
    let (long, ..) = *built.threads.last().unwrap();
    let store = fixture::scratch("search").join("threads");
    fixture::copy_dir(&kept.join("threads"), &store);
    let server = ServerProcess::start(&store);
    window_welcome(&store, Instant::now()).expect("the Server never answered");
    let mut core = window::attach(&store);
    let shown = core
        .open(core.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: fixture::checkout() })
        .expect("open the shown Thread");
    core.focus_thread(shown);
    let mut other = window::attach(&store);
    let mut window = Window::open(core);
    window.run_for(Duration::from_millis(1_500));
    let mut sample = Sample::default();
    sample.set("server_before_ws_mb", server.working_set_mb("WorkingSet64"));
    // What only the long Thread's middle says.
    let words = fixture::marker(100).to_lowercase();
    let lists = |window: &mut Window| !window.text("palette-section-messages").is_empty();

    window.press(if cfg!(target_os = "macos") { "cmd-k" } else { "ctrl-k" });
    window.run_for(Duration::from_millis(300));
    window.press(&words[..1]);
    window.press(&words[1..2]);
    let Some((first, mut longest)) = until(&mut window, lists) else {
        eprintln!("bench: the first search listed nothing");
        sample.errors += 1;
        return sample;
    };
    sample.set("first_answer_ms", ms(first));
    sample.set("first_longest_step_ms", ms(longest));
    window.shot("search-first");

    // Each later key, as a window typing sees it and as another client's ask
    // of the same words does.
    let mut answers = Vec::new();
    for at in 2..words.len() {
        window.press(&words[at..=at]);
        let typed = Instant::now();
        while typed.elapsed() < SEARCH_PACE {
            longest = longest.max(window.step().busy());
            std::thread::sleep(Duration::from_micros(500));
        }
        let asked = Instant::now();
        let request = ferrite_core::search::Request::Find { query: words[..=at].into() };
        let mut ask = other.search(other.first_machine(), request);
        ferrite_core::doorbell::until("a search was never answered", || {
            other.pump();
            ask.answer().is_some_and(|answer| {
                answer.expect("an answer");
                true
            })
        });
        answers.push(ms(asked.elapsed()));
    }
    sample.set("later_answer_ms", crate::median(&answers));
    sample.set("later_worst_answer_ms", answers.iter().copied().fold(0., f64::max));
    sample.set("typing_longest_step_ms", ms(longest));
    window.shot("search-typed");
    sample.set("server_after_ws_mb", server.working_set_mb("WorkingSet64"));

    window.press("enter");
    // The marked answer has another under it, so the whole Pane is read, once
    // the palette, which says the words too, is off it.
    let (pane, marker) = (format!("pane-body-{long}"), fixture::marker(100));
    let landed = until(&mut window, |window| {
        window.text("palette").is_empty() && window.text(&pane).iter().any(|line| line.contains(&marker))
    });
    match landed {
        Some((landed, longest)) => {
            sample.set("jump_ms", ms(landed));
            sample.set("jump_longest_step_ms", ms(longest));
        }
        None => sample.errors += 1,
    }
    window.run_for(Duration::from_millis(500));
    window.shot("search-landed");
    sample.work = format!("{} Threads, {log_bytes} bytes, {} keys, went to {words} in Thread {long}", built.threads.len(), words.len());
    sample
}

/// When the Server first tells `witness` of `thread` as an open Thread: its
/// log is read and replayed by then.
fn first_open(witness: ferrite_core::link::Attached, thread: ThreadId) -> Option<Instant> {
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
    fixture::index(&store);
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
    fixture::index(&store);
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
    let (revived, busy) = (Instant::now(), threads::own_ms());
    engine.set_watched(Default::default());
    let mut each = Vec::new();
    for thread in &reopen {
        let one = Instant::now();
        let read = engine.reopen_later(*thread).and_then(ferrite_engine::engine::Reopen::read);
        if read.map(|read| engine.take_unwatched(read)).is_err() {
            sample.errors += 1;
        }
        drop(engine.take_messages());
        each.push(ms(one.elapsed()));
    }
    sample.set("inproc_revive_all_ms", ms(revived.elapsed()));
    sample.set("inproc_revive_cpu_ms", threads::own_ms() - busy);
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

fn hello() -> ferrite_core::protocol::ClientMessage {
    ferrite_core::protocol::ClientMessage::Hello {
        generation: ferrite_core::protocol::GENERATION,
        client: ferrite_core::protocol::Peer {
            name: "ferrite-bench".into(),
            version: "0".into(),
        },
        capabilities: Vec::new(),
        history: None,
    }
}

fn window_welcome(
    store: &Path,
    started: Instant,
) -> Option<(Duration, ferrite_core::link::Attached)> {
    let address = ferrite_core::link::address(store);
    while started.elapsed() < Duration::from_secs(120) {
        if let Ok(attached) = ferrite_core::link::Client::attach(&address, hello()) {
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

const IDLE: Duration = Duration::from_secs(10);

const LONG_IDLE_STEP: Duration = Duration::from_millis(50);

pub fn idle(files: usize) -> Sample {
    let checkout = repo(files);
    let mut served = Served::start(&fixture::scratch("idle").join("threads"));
    let machine = served.core.first_machine();
    let key = served
        .core
        .open(machine, Provider::Claude, WorkspaceChoice::Main { checkout: checkout.clone() })
        .expect("open the idle Thread");
    served.await_session(key.thread());
    let _ = served.core.send(key, "Wait.".into());
    let mut window = Window::open(served.core);
    window.run_for(Duration::from_millis(500));
    let mut sample = Sample::default();
    if !window.click("details-toggle") {
        eprintln!("bench: no control opens the details card");
        sample.errors += 1;
    }
    let edited = checkout.join("bench-edit.txt");
    let _ = std::fs::remove_file(&edited);
    settle(&mut window);
    window.run_for(Duration::from_secs(5));

    let git_before = git_spawns_on_this_thread();
    let (mut busy, mut longest, mut long) = (Duration::ZERO, Duration::ZERO, 0);
    let started = Instant::now();
    while started.elapsed() < IDLE {
        let step = window.step().busy();
        busy += step;
        longest = longest.max(step);
        long += u32::from(step > LONG_IDLE_STEP);
        std::thread::sleep(Duration::from_millis(1));
    }
    sample.set("idle_busy_ms", ms(busy));
    sample.set("idle_longest_step_ms", ms(longest));
    sample.set("idle_steps_over_50ms", f64::from(long));
    sample.set("idle_git_starts", (git_spawns_on_this_thread() - git_before) as f64);

    let before = window.text("details-changes");
    std::fs::write(&edited, "one\ntwo\n").unwrap();
    let wrote = Instant::now();
    while window.text("details-changes") == before && wrote.elapsed() < Duration::from_secs(30) {
        window.step();
        std::thread::sleep(Duration::from_millis(1));
    }
    let after = window.text("details-changes");
    if before.is_empty() || after == before {
        eprintln!("bench: the card's Changes went from {before:?} to {after:?} on an edit");
        sample.errors += 1;
    }
    sample.set("edit_to_drawn_ms", ms(wrote.elapsed()));
    window.shot("idle-edited");
    std::fs::remove_file(&edited).unwrap();
    sample.work = format!("{IDLE:?} idle on {files} tracked files, then {before:?} became {after:?}");
    sample
}

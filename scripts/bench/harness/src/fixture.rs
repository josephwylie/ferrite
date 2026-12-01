//! What every scenario stands on: Sessions the bench feeds by hand, a
//! synthetic checkout whose files the turns name, realistic turns, and
//! Stores built from them by the production Engine. Built fixtures are kept
//! under the bench's temporary folder and copied for each run, so a run
//! never writes to one another run reads.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::doorbell::Sender;
use ferrite_core::provider::Provider;
use ferrite_core::activity::{ActivityEvent, ExecutionEvent};
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_core::{DecisionAnswer, Hunk, SessionEvent, ThreadId, ToolResult, TurnOutcome};
use ferrite_engine::engine::{Engine, SpawnRequest, Spawner};
use ferrite_engine::providers::Session;
use ferrite_engine::store::Store;

/// The bench's own folder: fixtures it keeps, and each run's scratch.
pub fn root() -> PathBuf {
    std::env::temp_dir().join("ferrite-bench")
}

/// A fresh, empty folder for one run.
pub fn scratch(name: &str) -> PathBuf {
    let dir = root().join("runs").join(format!("{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("make the run's folder");
    dir
}

/// Drop what the run in process `pid` left: its scratch folders and its
/// default Store. Asked once that process has exited, as Windows holds a
/// file open until then.
pub fn forget(pid: u32) {
    let _ = std::fs::remove_dir_all(root().join("default-store").join(pid.to_string()));
    let prefix = format!("{pid}-");
    for entry in std::fs::read_dir(root().join("runs")).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A fixture kept between runs: built by `build` into `name` once, and
/// rebuilt only when it never finished.
pub fn kept(name: &str, build: impl FnOnce(&Path)) -> PathBuf {
    let dir = root().join("fixtures").join(name);
    if dir.join(".complete").exists() {
        return dir;
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("make the fixture's folder");
    let started = Instant::now();
    eprintln!("bench: building fixture {name} (once)");
    build(&dir);
    std::fs::write(dir.join(".complete"), "").expect("mark the fixture complete");
    eprintln!("bench: fixture {name} built in {:.1?}", started.elapsed());
    dir
}

/// Copy a kept Store into a run's own folder.
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("make the copy's folder");
    for entry in std::fs::read_dir(from).expect("read the fixture") {
        let entry = entry.expect("read a fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_name() == ".complete" {
            continue;
        }
        if entry.file_type().expect("a fixture entry's kind").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy a fixture file");
        }
    }
}

/// Every Session the bench's spawner made, by Thread: what a scenario
/// sends its events down.
pub type Feeds = Arc<Mutex<HashMap<ThreadId, Sender<SessionEvent>>>>;

/// The Sessions' agent: `Replying` plays a realistic turn for every prompt
/// (what fixtures are built with); `Fed` says nothing on its own, and the
/// scenario feeds it (what a measurement streams through).
#[derive(Clone)]
pub struct Scripted {
    pub feeds: Feeds,
    replying: Option<PathBuf>,
}

impl Scripted {
    pub fn fed(feeds: Feeds) -> Self {
        Self {
            feeds,
            replying: None,
        }
    }

    pub fn replying(feeds: Feeds, checkout: &Path) -> Self {
        Self {
            feeds,
            replying: Some(checkout.to_path_buf()),
        }
    }
}

impl Spawner for Scripted {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let (tx, rx) = ferrite_core::doorbell::channel();
        let _ = tx.send(SessionEvent::Init {
            session_id: format!("bench-session-{}", request.thread),
            model: "claude-bench".into(),
        });
        self.feeds.lock().unwrap().insert(request.thread, tx.clone());
        Ok(Box::new(Fed {
            rx,
            tx,
            replying: self.replying.clone(),
            turns: 0,
        }))
    }
}

struct Fed {
    rx: Receiver<SessionEvent>,
    tx: Sender<SessionEvent>,
    replying: Option<PathBuf>,
    turns: usize,
}

impl Session for Fed {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.rx
    }

    fn send(&mut self, _text: &str) -> io::Result<()> {
        if let Some(checkout) = &self.replying {
            for event in turn(self.turns, checkout) {
                let _ = self.tx.send(event);
            }
            self.turns += 1;
        }
        Ok(())
    }

    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn respond_to_decision(&mut self, _id: &str, _answer: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }
}

/// The synthetic checkout's files, relative: what turns read, edit and
/// name in their prose. A real Rust workspace's shape.
pub fn checkout_files() -> Vec<String> {
    let crates = ["core", "engine", "client", "server", "pane", "cockpit", "nav", "ui"];
    let modules = [
        "lib", "transcript", "activity", "store", "protocol", "render", "rows", "links", "nav",
        "stamp",
    ];
    let mut files = Vec::new();
    for krate in crates {
        for module in modules {
            files.push(format!("crates/ferrite-{krate}/src/{module}.rs"));
        }
    }
    files
}

/// Lines of plausible Rust, for the checkout's files and a Read's output.
fn rust_lines(seed: usize, lines: usize) -> Vec<String> {
    (0..lines)
        .map(|line| match (seed + line) % 6 {
            0 => format!("/// What row {line} of block {seed} draws, and when it moves."),
            1 => format!("pub fn reconcile_{line}(blocks: &[Block], at: usize) -> Option<RowId> {{"),
            2 => format!("    let window = &blocks[at.saturating_sub({line})..];"),
            3 => "    window.iter().rev().find(|block| block.is_answer()).map(Block::row)".into(),
            4 => "}".into(),
            _ => String::new(),
        })
        .collect()
}

/// A git repository holding `checkout_files`, committed: a Thread's
/// workspace, whose files the turns' prose names.
pub fn build_checkout(dir: &Path) {
    for (index, file) in checkout_files().iter().enumerate() {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, rust_lines(index, 60).join("\n")).unwrap();
    }
    std::fs::write(dir.join(".gitignore"), "target/\n").unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["add", "-A"]);
    git(
        dir,
        &["-c", "user.name=bench", "-c", "user.email=bench@localhost", "commit", "-qm", "seed"],
    );
}

pub fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

/// The checkout every Store fixture's Threads work in.
pub fn checkout() -> PathBuf {
    kept("checkout", build_checkout)
}

/// One answer paragraph as an agent writes them when it reports on code:
/// long, with many inline code spans, most of them paths in the checkout
/// (`known` on disk), some identifiers, one file-like name that is not.
pub fn answer_paragraph(seed: usize) -> String {
    let files = checkout_files();
    let mut text = String::new();
    for clause in 0..12 {
        let file = &files[(seed * 7 + clause * 3) % files.len()];
        let line = 10 + (seed * 13 + clause * 31) % 400;
        let words = match clause % 4 {
            0 => format!("The change in `{file}:{line}` keeps `reconcile` from rebuilding the window"),
            1 => format!("so `rendered_window` in `{file}` hands `Vec<Block>` over once"),
            2 => format!("and `sync_members` reads `{file}:{line}` only when the row moved"),
            _ => "while `notes/plan.md` and `TranscriptBody::blocks` stay as they were".to_string(),
        };
        text.push_str(&words);
        text.push_str(if clause % 3 == 2 { ". " } else { "; " });
    }
    text.trim_end().to_string()
}

/// An answer's Markdown: a heading, paragraphs, bullets and a fence.
fn answer(seed: usize, marker: &str) -> String {
    let files = checkout_files();
    let mut text = format!("## Step {seed}: what moved\n\n");
    text.push_str(&answer_paragraph(seed));
    text.push_str("\n\n");
    for bullet in 0..4 {
        let file = &files[(seed + bullet * 5) % files.len()];
        text.push_str(&format!(
            "- `{file}`: the `TargetContext` now resolves `{file}:{}` once per row\n",
            20 + bullet
        ));
    }
    text.push_str("\n```rust\n");
    text.push_str(&rust_lines(seed, 8).join("\n"));
    text.push_str("\n```\n\n");
    text.push_str(&answer_paragraph(seed + 1));
    text.push_str(&format!(" {marker}\n\n"));
    text
}

/// What the turn's answer ends with: how a window shows it drew the turn.
pub fn marker(turn: usize) -> String {
    format!("MARK{turn:05}")
}

/// `text` in deltas of about `size` bytes, cut on char boundaries.
pub fn deltas(text: &str, size: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut cut = size.min(rest.len());
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        out.push(rest[..cut].to_string());
        rest = &rest[cut..];
    }
    out
}

/// `event` as Claude's Session hands it over: Main's content, under the
/// id of the message block it came in (`providers::claude::activity`).
pub fn main(id: &str, event: ExecutionEvent) -> SessionEvent {
    SessionEvent::Activity(ActivityEvent::MainContent {
        id: Some(id.to_string()),
        event,
    })
}

fn phase(phase: Phase) -> SessionEvent {
    SessionEvent::Progress {
        event: ProgressEvent::Phase {
            phase,
            detail: String::new(),
        },
    }
}

/// A tool call and its result, as Main's content.
fn tool(
    events: &mut Vec<SessionEvent>,
    id: String,
    name: &str,
    input: serde_json::Value,
    output: String,
    result: ToolResult,
) {
    events.push(main(
        &format!("{id}-use"),
        ExecutionEvent::ToolStarted {
            id: id.clone(),
            name: name.into(),
            input,
        },
    ));
    events.push(phase(Phase::Working));
    events.push(main(
        &format!("{id}-result"),
        ExecutionEvent::ToolCompleted {
            id,
            output,
            is_error: false,
            result,
        },
    ));
}

/// One realistic Claude turn, in the shape Claude's Session emits it (the
/// Activity's Main content, deltas logged one by one, progress between):
/// streamed thinking, six Reads, three Bash runs, an Edit with its diff,
/// and a streamed Markdown answer naming the checkout's files. Its record
/// count and bytes per record are near a real Claude log's.
pub fn turn(n: usize, checkout: &Path) -> Vec<SessionEvent> {
    let files = checkout_files();
    let mut events = vec![phase(Phase::Thinking)];
    let thinking = format!(
        "**Tracing the reconcile** I should read the transcript glue first, then the pane's rows, \
         and check whether turn {n} needs the path context rebuilt. {}",
        "The window keeps two hundred blocks and every delta lands on the newest one, so the cost \
         of each delta should be what it adds and nothing more. "
            .repeat(30)
    );
    for (at, delta) in deltas(&thinking, 120).into_iter().enumerate() {
        events.push(main(&format!("msg-{n}-thinking"), ExecutionEvent::ThinkingDelta { text: delta }));
        if at % 2 == 1 {
            events.push(phase(Phase::Thinking));
        }
    }
    events.push(SessionEvent::ContentBoundary);
    for read in 0..6 {
        let file = &files[(n * 6 + read) % files.len()];
        let output = rust_lines(n + read, 40)
            .iter()
            .enumerate()
            .map(|(at, line)| format!("{:>6}\t{line}", at + 1))
            .collect::<Vec<_>>()
            .join("\n");
        tool(
            &mut events,
            format!("toolu_read_{n}_{read}"),
            "Read",
            serde_json::json!({ "file_path": checkout.join(file).to_string_lossy() }),
            output,
            ToolResult::Opaque,
        );
    }
    for run in 0..3 {
        let stdout = (0..90)
            .map(|test| format!("        PASS [   0.{test:03}s] ferrite-pane transcript::tests::row_{n}_{run}_{test}"))
            .collect::<Vec<_>>()
            .join("\n");
        tool(
            &mut events,
            format!("toolu_bash_{n}_{run}"),
            "Bash",
            serde_json::json!({
                "command": "cargo nextest run -p ferrite-pane transcript",
                "description": "Run the transcript tests",
            }),
            stdout.clone(),
            ToolResult::Command {
                stdout,
                stderr: String::new(),
                exit_code: Some(0),
                duration_ms: Some(4_200),
            },
        );
    }
    let file = &files[(n * 5) % files.len()];
    tool(
        &mut events,
        format!("toolu_edit_{n}"),
        "Edit",
        serde_json::json!({
            "file_path": checkout.join(file).to_string_lossy(),
            "old_string": "let window = &blocks[at..];",
            "new_string": "let window = &blocks[at.saturating_sub(1)..];",
        }),
        format!("The file {file} has been updated."),
        ToolResult::FileEdit {
            path: checkout.join(file).to_string_lossy().into_owned(),
            hunks: vec![Hunk {
                old_start: 12,
                old_lines: 3,
                new_start: 12,
                new_lines: 3,
                lines: vec![
                    " pub fn reconcile(blocks: &[Block], at: usize) -> Option<RowId> {".into(),
                    "-    let window = &blocks[at..];".into(),
                    "+    let window = &blocks[at.saturating_sub(1)..];".into(),
                    "     window.iter().rev().find(|block| block.is_answer()).map(Block::row)".into(),
                ],
                section: None,
            }],
        },
    );
    events.push(SessionEvent::ContentBoundary);
    events.push(phase(Phase::Answering));
    for (at, delta) in deltas(&answer(n, &marker(n)), 70).into_iter().enumerate() {
        events.push(main(&format!("msg-{n}-text"), ExecutionEvent::TextDelta { text: delta }));
        if at % 2 == 1 {
            events.push(phase(Phase::Answering));
        }
    }
    events.push(SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: Some(0.05),
    });
    events
}

/// Pump `engine` until it has gone quiet: what was fed is applied.
fn settle(engine: &mut Engine) {
    let started = Instant::now();
    let mut quiet = 0;
    while quiet < 4 && started.elapsed() < Duration::from_secs(30) {
        if engine.pump().is_empty() {
            quiet += 1;
            std::thread::sleep(Duration::from_millis(2));
        } else {
            quiet = 0;
        }
    }
}

/// A Thread a Store fixture holds: how much log it has, and whether it is
/// left parked or open.
pub struct Planned {
    pub log_bytes: u64,
    pub parked: bool,
}

/// What a built Store holds: each Thread and its last turn's marker.
pub struct Built {
    pub threads: Vec<(ThreadId, String, u64)>,
}

impl Built {
    pub fn save(&self, dir: &Path) {
        let lines: Vec<String> = self
            .threads
            .iter()
            .map(|(thread, marker, bytes)| format!("{thread} {marker} {bytes}"))
            .collect();
        std::fs::write(dir.join("manifest.txt"), lines.join("\n")).unwrap();
    }

    pub fn load(dir: &Path) -> Self {
        let text = std::fs::read_to_string(dir.join("manifest.txt")).expect("the fixture's manifest");
        let threads = text
            .lines()
            .map(|line| {
                let mut words = line.split(' ');
                let thread = ThreadId::new(words.next().unwrap().parse().unwrap());
                let marker = words.next().unwrap().to_string();
                let bytes = words.next().unwrap().parse().unwrap();
                (thread, marker, bytes)
            })
            .collect();
        Self { threads }
    }
}

fn log_len(store: &Path, thread: ThreadId) -> u64 {
    std::fs::metadata(store.join(thread.to_string()).join("log.jsonl"))
        .map(|meta| meta.len())
        .unwrap_or(0)
}

/// A Store at `dir/threads` holding `plans`' Threads, each fed realistic
/// turns by the production Engine until its log is at least as long as
/// planned. Its manifest is saved beside it.
pub fn build_store(dir: &Path, plans: &[Planned]) {
    let store_dir = dir.join("threads");
    let checkout = checkout();
    let feeds = Feeds::default();
    let store = Store::open(&store_dir).expect("open the fixture's Store");
    let mut engine = Engine::try_new(store, Box::new(Scripted::replying(feeds, &checkout)))
        .expect("an Engine on the fixture's Store");
    let mut built = Built { threads: Vec::new() };
    for (index, plan) in plans.iter().enumerate() {
        let thread = engine
            .open(Provider::Claude, WorkspaceChoice::Main { checkout: checkout.clone() })
            .expect("open a fixture Thread");
        settle(&mut engine);
        let mut turns = 0;
        loop {
            let _ = engine.send(thread, format!("Carry on with step {turns} of the reconcile work."));
            settle(&mut engine);
            turns += 1;
            if log_len(&store_dir, thread) >= plan.log_bytes {
                break;
            }
        }
        if plan.parked {
            engine.park(thread).expect("park a fixture Thread");
            settle(&mut engine);
        }
        built
            .threads
            .push((thread, marker(turns - 1), log_len(&store_dir, thread)));
        if index % 50 == 49 {
            eprintln!("bench: {} of {} Threads built", index + 1, plans.len());
        }
    }
    drop(engine);
    for (thread, _, bytes) in &mut built.threads {
        *bytes = log_len(&store_dir, *thread);
    }
    built.save(dir);
}

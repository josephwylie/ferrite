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
use ferrite_core::thread_log::SCHEMA_VERSION;
use ferrite_core::activity::{
    ActivityEvent, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject, TranscriptCoverage,
};
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_core::{
    ControlKind, DecisionAnswer, Hunk, QueueEvent, QueuedPrompt, SessionEvent, ThreadId, ToolResult, TurnOutcome, UsageDetails, UsageScope,
};
use ferrite_engine::engine::{Engine, SpawnRequest, Spawner};
use ferrite_engine::providers::{ForkAck, ForkRequest, Forked, Session};
use ferrite_engine::store::Store;

pub fn root() -> PathBuf {
    std::env::temp_dir().join("ferrite-bench")
}

pub fn scratch(name: &str) -> PathBuf {
    let dir = root().join("runs").join(format!("{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("make the run's folder");
    dir
}

/// Removes the folders of process `pid`. Windows will not delete a file a live
/// process holds open, so call it again once `pid` has exited.
pub fn forget(pid: u32) {
    let _ = std::fs::remove_dir_all(root().join("default-store").join(pid.to_string()));
    let prefix = format!("{pid}-");
    for entry in std::fs::read_dir(root().join("runs")).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Forgets this process's own folders, after a run that panicked too.
pub struct ForgetOnDrop;

impl Drop for ForgetOnDrop {
    fn drop(&mut self) {
        forget(std::process::id());
    }
}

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

/// `kept`, for a fixture that holds a Store. Opening a log of an earlier
/// schema upgrades it, which a run would time, so each schema has its own.
fn kept_store(name: &str, build: impl FnOnce(&Path)) -> PathBuf {
    kept(&format!("log-schema-{SCHEMA_VERSION}/{name}"), build)
}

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

/// Leave beside each log in `store` the index a Server that ran there does. It
/// takes a process of its own: one keeps a Store it opened until it ends.
pub fn index(store: &Path) {
    let bench = std::env::current_exe().expect("the bench's own path");
    let indexed = Command::new(bench).arg("index").arg(store).status();
    assert!(indexed.expect("start the indexing").success(), "index {}", store.display());
}

/// The process body of `index`.
pub fn index_here(store: &Path) {
    let store = Store::open(store).expect("open the Store");
    store.index_logs().join().expect("index its logs");
}

pub type Feeds = Arc<Mutex<HashMap<ThreadId, Sender<SessionEvent>>>>;

/// What the agent says in turn `n`, working in the checkout at `path`.
pub type Script = fn(n: usize, path: &Path) -> Vec<SessionEvent>;

#[derive(Clone)]
pub struct Scripted {
    pub feeds: Feeds,
    replying: Option<(Script, PathBuf)>,
}

impl Scripted {
    pub fn fed(feeds: Feeds) -> Self {
        Self {
            feeds,
            replying: None,
        }
    }

    pub fn replying(feeds: Feeds, script: Script, checkout: &Path) -> Self {
        Self {
            feeds,
            replying: Some((script, checkout.to_path_buf())),
        }
    }
}

impl Spawner for Scripted {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let thread = request.thread.expect("the bench starts a Session only for a Thread");
        let (tx, rx) = ferrite_core::doorbell::channel();
        let _ = tx.send(SessionEvent::Init {
            session_id: format!("bench-session-{thread}"),
            model: "claude-bench".into(),
        });
        self.feeds.lock().unwrap().insert(thread, tx.clone());
        Ok(Box::new(Fed {
            rx,
            tx,
            replying: self.replying.clone(),
            turns: 0,
        }))
    }
}

/// When each prompt was handed to its agent.
pub static HANDED: Mutex<Vec<Instant>> = Mutex::new(Vec::new());

struct Fed {
    rx: Receiver<SessionEvent>,
    tx: Sender<SessionEvent>,
    replying: Option<(Script, PathBuf)>,
    turns: usize,
}

impl Session for Fed {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.rx
    }

    fn send(&mut self, _text: &str) -> io::Result<()> {
        HANDED.lock().unwrap().push(Instant::now());
        if let Some((script, checkout)) = &self.replying {
            for event in script(self.turns, checkout) {
                let _ = self.tx.send(event);
            }
            self.turns += 1;
        }
        Ok(())
    }

    /// Claude's does: a Thread whose agent cannot has no side chat.
    fn supports_control(&self, kind: ControlKind) -> bool {
        kind == ControlKind::Rewind
    }

    fn fork(&mut self, _request: ForkRequest) -> io::Result<ForkAck> {
        let (answer, ack) = ferrite_core::doorbell::sync_channel(1);
        let _ = answer.send(Ok(Forked::Fresh));
        Ok(ack)
    }

    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn respond_to_decision(&mut self, _id: &str, _answer: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }

    /// Takes it into the running turn at once.
    fn enqueue(&mut self, client_id: &str, text: &str) -> io::Result<()> {
        HANDED.lock().unwrap().push(Instant::now());
        let taken = QueueEvent::Accepted(QueuedPrompt {
            id: format!("native-{client_id}"),
            client_id: client_id.into(),
            text: text.into(),
        });
        let started = QueueEvent::Started {
            historical: false,
            client_id: client_id.into(),
            text: Some(text.into()),
        };
        for event in [taken, started] {
            let _ = self.tx.send(SessionEvent::Queue(event));
        }
        Ok(())
    }
}

/// An answer that never ends, a few letters an event. Each paragraph is a
/// message of its own, so no event costs more for the ones before it.
pub fn endless_answer() -> impl Iterator<Item = SessionEvent> {
    (0..).flat_map(|n| {
        let words = deltas(&answer_paragraph(n), 8).into_iter();
        let words = words.map(move |text| main_content(&format!("msg-endless-{n}"), ExecutionEvent::TextDelta { text }));
        words.chain([SessionEvent::ContentBoundary])
    })
}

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

pub fn checkout() -> PathBuf {
    kept("checkout", build_checkout)
}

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

pub fn marker(turn: usize) -> String {
    format!("MARK{turn:05}")
}

/// The turn that `marker` ends.
pub fn turn_of(marker: &str) -> usize {
    marker.trim_start_matches("MARK").parse().expect("a marker")
}

/// The call that starts Subagent `child` of a `delegating_turn`.
pub fn agent_call(turn: usize, child: usize) -> String {
    format!("toolu_agent_{turn}_{child}")
}

/// What that Subagent says last.
pub fn report(turn: usize, child: usize) -> String {
    answer_paragraph(turn + child + 1)
}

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

pub fn main_content(id: &str, event: ExecutionEvent) -> SessionEvent {
    SessionEvent::Activity(ActivityEvent::MainContent {
        id: Some(id.to_string()),
        event,
    })
}

/// Main, or the Subagent an event belongs to.
type Owner<'a> = Option<&'a AgentKey>;

fn content(owner: Owner, id: &str, event: ExecutionEvent) -> SessionEvent {
    match owner {
        None => main_content(id, event),
        Some(key) => SessionEvent::Activity(ActivityEvent::Content {
            key: key.clone(),
            id: Some(id.to_string()),
            event,
        }),
    }
}

fn phase(owner: Owner, phase: Phase) -> SessionEvent {
    let event = ProgressEvent::Phase {
        phase,
        detail: String::new(),
    };
    match owner {
        None => SessionEvent::Progress { event },
        Some(key) => SessionEvent::Activity(ActivityEvent::Content {
            key: key.clone(),
            id: None,
            event: ExecutionEvent::Progress { event },
        }),
    }
}

struct Call {
    id: String,
    name: &'static str,
    input: serde_json::Value,
}

fn start(events: &mut Vec<SessionEvent>, owner: Owner, call: &Call) {
    events.push(content(
        owner,
        &format!("{}-use", call.id),
        ExecutionEvent::ToolStarted {
            id: call.id.clone(),
            name: call.name.into(),
            input: call.input.clone(),
        },
    ));
    events.push(phase(owner, Phase::Working));
}

fn complete(
    events: &mut Vec<SessionEvent>,
    owner: Owner,
    call: Call,
    output: String,
    result: ToolResult,
) {
    events.push(content(
        owner,
        &format!("{}-result", call.id),
        ExecutionEvent::ToolCompleted {
            id: call.id,
            output,
            is_error: false,
            result,
        },
    ));
}

/// Reads file `at` of the checkout, as call `toolu_read_{call}`.
fn read(events: &mut Vec<SessionEvent>, owner: Owner, call: &str, at: usize, lines: usize, checkout: &Path) {
    let files = checkout_files();
    let call = Call {
        id: format!("toolu_read_{call}"),
        name: "Read",
        input: serde_json::json!({
            "file_path": checkout.join(&files[at % files.len()]).to_string_lossy()
        }),
    };
    let output = rust_lines(lines, 40)
        .iter()
        .enumerate()
        .map(|(at, line)| format!("{:>6}\t{line}", at + 1))
        .collect::<Vec<_>>()
        .join("\n");
    start(events, owner, &call);
    complete(events, owner, call, output, ToolResult::Opaque);
}

/// One round of tool calls, their ids ending in `round`: six Reads, three
/// test runs and an Edit, about 60 KB of log.
fn work(events: &mut Vec<SessionEvent>, owner: Owner, round: &str, n: usize, checkout: &Path) {
    for at in 0..6 {
        read(events, owner, &format!("{round}_{at}"), n * 6 + at, n + at, checkout);
    }
    for run in 0..3 {
        let stdout = (0..90)
            .map(|test| format!("        PASS [   0.{test:03}s] ferrite-pane transcript::tests::row_{round}_{run}_{test}"))
            .collect::<Vec<_>>()
            .join("\n");
        let call = Call {
            id: format!("toolu_bash_{round}_{run}"),
            name: "Bash",
            input: serde_json::json!({
                "command": "cargo nextest run -p ferrite-pane transcript",
                "description": "Run the transcript tests",
            }),
        };
        start(events, owner, &call);
        let result = ToolResult::Command {
            stdout: stdout.clone(),
            stderr: String::new(),
            exit_code: Some(0),
            duration_ms: Some(4_200),
        };
        complete(events, owner, call, stdout, result);
    }
    let files = checkout_files();
    let file = &files[(n * 5) % files.len()];
    let path = checkout.join(file).to_string_lossy().into_owned();
    let call = Call {
        id: format!("toolu_edit_{round}"),
        name: "Edit",
        input: serde_json::json!({
            "file_path": path,
            "old_string": "let window = &blocks[at..];",
            "new_string": "let window = &blocks[at.saturating_sub(1)..];",
        }),
    };
    start(events, owner, &call);
    let result = ToolResult::FileEdit {
        path,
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
    };
    complete(events, owner, call, format!("The file {file} has been updated."), result);
}

fn thinking(n: usize) -> String {
    format!(
        "**Tracing the reconcile** I should read the transcript glue first, then the pane's rows, \
         and check whether turn {n} needs the path context rebuilt. {}",
        "The window keeps two hundred blocks and every delta lands on the newest one, so the cost \
         of each delta should be what it adds and nothing more. "
            .repeat(30)
    )
}

/// Main streams a message, `size` bytes a delta, with a phase after every
/// other one.
fn stream(
    events: &mut Vec<SessionEvent>,
    id: &str,
    text: &str,
    size: usize,
    during: Phase,
    delta: fn(String) -> ExecutionEvent,
) {
    for (at, text) in deltas(text, size).into_iter().enumerate() {
        events.push(main_content(id, delta(text)));
        if at % 2 == 1 {
            events.push(phase(None, during));
        }
    }
}

/// Main's last answer in turn `n`, and the turn's end.
fn finish(events: &mut Vec<SessionEvent>, n: usize, size: usize) {
    conclude(events, n, &answer(n, &marker(n)), size);
}

fn conclude(events: &mut Vec<SessionEvent>, n: usize, text: &str, size: usize) {
    events.push(SessionEvent::ContentBoundary);
    events.push(phase(None, Phase::Answering));
    stream(events, &format!("msg-{n}-text"), text, size, Phase::Answering, |text| {
        ExecutionEvent::TextDelta { text }
    });
    events.push(SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: Some(0.05),
    });
}

/// `SECTION_LINES` lines of ordinary Markdown. Every line names its section:
/// lines that repeat would share one cached text layout.
fn reply_section(n: usize) -> String {
    let files = checkout_files();
    let file = &files[n % files.len()];
    let mut lines = vec![
        format!("## Part {n}: what the window keeps"),
        String::new(),
        format!(
            "Part {n} starts from what the operator sees. A row that did not change should stand as it \
             was, and a row that did should cost what it adds. The rule lives in `{file}`, and the \
             rest of the window reads it from there."
        ),
        String::new(),
    ];
    for (at, point) in [
        "keep the row's height until its width changes",
        "read the path once, when the row is made",
        "leave the **selection** alone while words arrive",
        "say which rows moved, and only those",
        "measure again when the font changes",
    ]
    .into_iter()
    .enumerate()
    {
        lines.push(format!("- Step {n}.{at}: {point}"));
    }
    lines.extend([
        String::new(),
        format!(
            "With part {n} in place the next one is smaller. The list asks each row for its height, and \
             a row off screen answers from memory. Nothing else in the window has to know."
        ),
        String::new(),
        "```rust".into(),
    ]);
    lines.extend(rust_lines(0, 7).into_iter().map(|line| format!("{line} // {n}")));
    lines.extend([
        "```".into(),
        String::new(),
        format!("1. Run part {n} on its own and read what it draws."),
        format!("2. Compare it with part {} before it goes further.", n + 1),
        format!("3. Keep the numbers of part {n} beside the change."),
        String::new(),
        format!("> Part {n} is done when the count of drawn rows stops moving."),
        String::new(),
        format!("That leaves one question for part {n}, which the next part answers."),
        String::new(),
    ]);
    assert_eq!(lines.len(), SECTION_LINES);
    lines.join("\n") + "\n"
}

const SECTION_LINES: usize = 30;

/// One finished reply of `lines` lines, `marker(0)` its last word.
pub fn reply_turn(lines: usize) -> Vec<SessionEvent> {
    let mut text: String = (0..lines / SECTION_LINES).map(reply_section).collect();
    text.truncate(text.trim_end().len());
    text.push_str(&format!(" {}\n\n", marker(0)));
    let mut events = Vec::new();
    conclude(&mut events, 0, &text, 400);
    events
}

const LONG_ANSWER: usize = 64 * 1024;

fn long_answer_turn(n: usize, _: &Path) -> Vec<SessionEvent> {
    let mut text = String::new();
    for section in n * 100.. {
        if text.len() >= LONG_ANSWER {
            break;
        }
        text.push_str(&reply_section(section));
    }
    text.push_str(&format!("The step ends. {}\n\n", marker(n)));
    let mut events = Vec::new();
    conclude(&mut events, n, &text, 400);
    events
}

/// A turn whose tool calls are all Main's, about 77 KB of log.
pub fn solo_turn(n: usize, checkout: &Path) -> Vec<SessionEvent> {
    let mut events = vec![phase(None, Phase::Thinking)];
    let id = format!("msg-{n}-thinking");
    stream(&mut events, &id, &thinking(n), 120, Phase::Thinking, |text| {
        ExecutionEvent::ThinkingDelta { text }
    });
    events.push(SessionEvent::ContentBoundary);
    work(&mut events, None, &n.to_string(), n, checkout);
    finish(&mut events, n, 70);
    events
}

/// A turn that hands its work to one or two Subagents, about 1.1 MB of log
/// and nine tenths of it theirs. Main's deltas are short, as Claude's are.
fn delegating_turn(n: usize, checkout: &Path) -> Vec<SessionEvent> {
    let mut events = vec![phase(None, Phase::Thinking)];
    for step in 0..3 {
        let id = format!("msg-{n}-thinking-{step}");
        stream(&mut events, &id, &thinking(n), 45, Phase::Thinking, |text| {
            ExecutionEvent::ThinkingDelta { text }
        });
        events.push(SessionEvent::ContentBoundary);
        read(&mut events, None, &format!("{n}_{step}"), n + step, n + step, checkout);
    }
    for child in 0..1 + n % 2 {
        delegate(&mut events, n, child, checkout);
    }
    finish(&mut events, n, 45);
    events
}

/// Most Subagents are short and a few very long.
const ROUNDS: [usize; 6] = [5, 3, 8, 5, 30, 6];

fn delegate(events: &mut Vec<SessionEvent>, n: usize, child: usize, checkout: &Path) {
    let brief = answer_paragraph(n + child);
    let call = Call {
        id: agent_call(n, child),
        name: "Agent",
        input: serde_json::json!({
            "description": format!("Trace step {n}.{child}"),
            "prompt": brief,
            "subagent_type": "general-purpose",
        }),
    };
    start(events, None, &call);
    let key = AgentKey::new(Provider::Claude, "bench", &call.id);
    let owner = Some(&key);
    events.push(SessionEvent::Activity(ActivityEvent::Discovered(AgentInfo {
        parent: Some(Subject::Main),
        description: Some(format!("Trace step {n}.{child}")),
        kind: Some("general-purpose".into()),
        coverage: TranscriptCoverage::Live,
        ..AgentInfo::new(key.clone())
    })));
    let status = |state| {
        SessionEvent::Activity(ActivityEvent::Status {
            key: key.clone(),
            state,
        })
    };
    events.push(status(AgentStatus::Working));
    events.push(content(owner, &format!("{}-prompt", call.id), ExecutionEvent::Prompt { text: brief }));
    for round in 0..ROUNDS[(n * 2 + child) % ROUNDS.len()] {
        let name = format!("{n}_{child}_{round}");
        for thought in 0..4 {
            let text = answer_paragraph(n + round + thought);
            let id = format!("msg-{name}-thinking-{thought}");
            events.push(content(owner, &id, ExecutionEvent::Thinking { text }));
        }
        work(events, owner, &name, n + round, checkout);
        for message in 0..12 {
            usage(events, owner, &format!("msg-{name}-usage-{message}"), (round * 12 + message) as u64);
        }
    }
    let report = report(n, child);
    let id = format!("{}-report", call.id);
    events.push(content(owner, &id, ExecutionEvent::Text { text: report.clone() }));
    events.push(status(AgentStatus::Idle));
    complete(events, None, call, report, ToolResult::Opaque);
}

fn usage(events: &mut Vec<SessionEvent>, owner: Owner, id: &str, message: u64) {
    let (input_tokens, output_tokens) = (2_000 + message, 400 + message);
    let cached_input_tokens = 20_000 + 900 * message;
    events.push(content(
        owner,
        id,
        ExecutionEvent::TokenUsage {
            total_tokens: input_tokens + cached_input_tokens + output_tokens,
            input_tokens,
            cached_input_tokens,
            output_tokens,
            reasoning_output_tokens: 0,
            context_window: Some(200_000),
        },
    ));
    let details = UsageDetails {
        scope: UsageScope::Message,
        input_tokens,
        cached_input_tokens,
        output_tokens,
        reasoning_output_tokens: 0,
    };
    events.push(content(owner, id, ExecutionEvent::UsageDetails { details }));
}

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

pub struct Planned {
    pub log_bytes: u64,
    pub parked: bool,
}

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

pub fn build_store(dir: &Path, script: Script, plans: &[Planned]) {
    let store_dir = dir.join("threads");
    let checkout = checkout();
    let feeds = Feeds::default();
    let store = Store::open(&store_dir).expect("open the fixture's Store");
    let mut engine = Engine::try_new(store.clone(), Box::new(Scripted::replying(feeds, script, &checkout)))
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
            store.settle_all();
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

/// One parked Thread with a log of `log_bytes`, all of it Main's.
pub fn history(log_bytes: u64) -> PathBuf {
    kept_store(&format!("history-{log_bytes}"), |dir| {
        build_store(dir, solo_turn, &[Planned { log_bytes, parked: true }]);
    })
}

/// One parked Thread that holds one finished reply of 3,000 lines.
pub fn long_reply() -> PathBuf {
    kept_store("forkable-reply-3000", |dir| {
        build_store(dir, |_, _| reply_turn(3_000), &[Planned { log_bytes: 0, parked: true }]);
    })
}

/// `long_reply`, its reply 30 lines long.
pub fn short_reply() -> PathBuf {
    kept_store("forkable-reply-30", |dir| {
        build_store(dir, |_, _| reply_turn(30), &[Planned { log_bytes: 0, parked: true }]);
    })
}

/// One parked Thread of 40 turns, each answered at 64 KB.
pub fn long_answers() -> PathBuf {
    kept_store("long-answers", |dir| {
        build_store(dir, long_answer_turn, &[Planned { log_bytes: 40 * LONG_ANSWER as u64, parked: true }]);
    })
}

/// `threads` open Threads with 2 MB logs, all of them Main's.
pub fn open_threads(threads: usize) -> PathBuf {
    kept_store(&format!("open-{threads}"), |dir| {
        let plan = || Planned { log_bytes: 2_000_000, parked: false };
        build_store(dir, solo_turn, &std::iter::repeat_with(plan).take(threads).collect::<Vec<_>>());
    })
}

pub fn parked_threads(threads: usize) -> PathBuf {
    kept_store(&format!("parked-{threads}"), |dir| {
        let plan = || Planned { log_bytes: 8_000, parked: true };
        build_store(dir, solo_turn, &std::iter::repeat_with(plan).take(threads).collect::<Vec<_>>());
    })
}

/// One parked Thread shaped like a long orchestrating one: 180 MB of log,
/// nine tenths of it Subagent content. Main says too little for any mark to
/// name a replay base, so a revive reads the whole log.
pub fn delegating_history() -> PathBuf {
    kept_store("delegating-180mb", |dir| {
        build_store(dir, delegating_turn, &[Planned { log_bytes: 180_000_000, parked: true }]);
        let (thread, ..) = Built::load(dir).threads[0];
        let log = std::fs::read(dir.join("threads").join(thread.to_string()).join("log.jsonl"))
            .expect("read the built log");
        let (mut marks, mut bases, mut subagents) = (0, 0, 0);
        for line in log.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
            let record: serde_json::Value = serde_json::from_slice(line).expect("a record");
            if record["type"] == "mark" {
                marks += 1;
                bases += usize::from(!record["base"].is_null());
            }
            if record["observation"]["kind"] == "content" {
                subagents += line.len();
            }
        }
        let share = subagents as f64 / log.len() as f64;
        eprintln!("bench: {marks} marks, {bases} name a base, {share:.2} of the bytes are Subagent content");
        assert!(marks > 0 && bases == 0 && (0.85..0.95).contains(&share), "the log has another shape");
    })
}

/// `delegating_history`'s Thread after 200 of 1.1 MB, all parked.
pub fn many_histories() -> PathBuf {
    kept_store("many-400mb", |dir| {
        let plan = || Planned { log_bytes: 1_050_000, parked: true };
        build_store(dir, solo_turn, &std::iter::repeat_with(plan).take(200).collect::<Vec<_>>());
        let long = delegating_history();
        let (thread, marker, bytes) = Built::load(&long).threads.remove(0);
        let mut built = Built::load(dir);
        let after = ThreadId::new(built.threads.iter().map(|(thread, ..)| thread.get()).max().unwrap() + 1);
        copy_dir(&long.join("threads").join(thread.to_string()), &dir.join("threads").join(after.to_string()));
        built.threads.push((after, marker, bytes));
        built.save(dir);
    })
}

/// `delegating_history`, its Thread open.
pub fn open_delegating_history() -> PathBuf {
    kept_store("delegating-180mb-open", |dir| {
        copy_dir(&delegating_history(), dir);
        let store = Store::open(&dir.join("threads")).expect("open the fixture's Store");
        for (thread, ..) in Built::load(dir).threads {
            store.mark_open(thread).expect("mark the Thread open");
        }
    })
}

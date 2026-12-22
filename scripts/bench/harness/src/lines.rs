//! `provider-lines`: a provider CLI's lines, taken in as the Session's
//! reader thread takes them, up to the events the Session sends.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

use ferrite_engine::providers::line_probe::LineProbe;
use serde_json::Value;

use crate::{median, Sample};

/// The system's allocator, counting what each thread asks of it.
pub struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

// SAFETY: every call is the system allocator's own.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(pointer, layout, size) }
    }
}

const CLAUDE: &str =
    include_str!("../../../../crates/ferrite-engine/tests/fixtures/claude-tool-2.1.243.jsonl");
const CLAUDE_READ: &str =
    include_str!("../../../../crates/ferrite-engine/tests/fixtures/claude-edit-2.1.243.jsonl");
const CODEX: &str =
    include_str!("../../../../crates/ferrite-engine/tests/fixtures/codex-tool-0.149.1.jsonl");

const DELTAS: usize = 4_000;
/// Bytes of text in each tool result of a round: most fit a screen or a
/// file, one is a whole log.
const RESULTS: [usize; 5] = [16_000, 64_000, 64_000, 256_000, 1_500_000];
const ROUNDS: usize = 12;

/// Lines in the order the CLI prints them, each with whether it is timed.
/// A timed line yields one event.
#[derive(Default)]
struct Script(Vec<(String, bool)>);

impl Script {
    fn first(&mut self, line: &Value) {
        self.0.push((line.to_string(), false));
    }

    fn timed(&mut self, line: &Value) {
        self.0.push((line.to_string(), true));
    }
}

/// The capture's first line holding every one of `marks`.
fn captured(capture: &str, marks: &[&str]) -> Value {
    let line = capture
        .lines()
        .find(|line| marks.iter().all(|mark| line.contains(mark)))
        .unwrap_or_else(|| panic!("no captured line holds {marks:?}"));
    serde_json::from_str(line).expect("a captured line is JSON")
}

fn uuid(serial: usize) -> Value {
    format!("92cd40f0-fcfa-4e38-9cae-{serial:012x}").into()
}

fn word(serial: usize) -> String {
    const WORDS: [&str; 8] = [
        " the", " reader", " takes", " each `line`", " once,", "\n\n", " \"quoted\"", " café",
    ];
    WORDS[serial % WORDS.len()].to_string()
}

/// About `bytes` of source code.
fn source(bytes: usize) -> String {
    let mut text = String::with_capacity(bytes + 100);
    let mut line = 0;
    while text.len() < bytes {
        line += 1;
        text.push_str(&format!(
            "    let field_{line} = frame.get(\"field_{line}\").and_then(Value::as_str)?;\n"
        ));
    }
    text
}

fn result_sizes() -> impl Iterator<Item = (usize, usize)> {
    (0..ROUNDS).flat_map(|_| RESULTS).enumerate()
}

fn claude_stream() -> Script {
    let mut script = Script::default();
    script.first(&captured(CLAUDE, &["\"subtype\":\"init\""]));
    script.first(&captured(CLAUDE, &["message_start"]));
    let mut start = captured(CLAUDE, &["content_block_start", "\"type\":\"text\""]);
    start["event"]["index"] = 0.into();
    script.first(&start);
    let mut delta = captured(CLAUDE, &["text_delta"]);
    delta["event"]["index"] = 0.into();
    for serial in 0..DELTAS {
        delta["event"]["delta"]["text"] = word(serial).into();
        delta["uuid"] = uuid(serial);
        script.timed(&delta);
    }
    script
}

fn claude_tool() -> Script {
    let mut script = Script::default();
    script.first(&captured(CLAUDE, &["\"subtype\":\"init\""]));
    let mut call = captured(CLAUDE, &["\"type\":\"assistant\"", "\"type\":\"tool_use\""]);
    let mut bash = captured(CLAUDE, &["\"tool_use_result\":{\"stdout\""]);
    let mut read = captured(CLAUDE_READ, &["\"tool_use_result\":{\"type\":\"text\""]);
    read["session_id"] = bash["session_id"].clone();
    for (serial, bytes) in result_sizes() {
        let id = Value::from(format!("toolu_01Eh3mraD1AysgBy{serial:08}"));
        call["message"]["content"][0]["id"] = id.clone();
        call["uuid"] = uuid(2 * serial);
        script.first(&call);
        let text = source(bytes);
        let result = if serial % 2 == 0 {
            bash["message"]["content"][0]["content"] = text.as_str().into();
            bash["tool_use_result"]["stdout"] = text.into();
            &mut bash
        } else {
            let numbered: String = text
                .lines()
                .enumerate()
                .map(|(at, line)| format!("{}\t{line}\n", at + 1))
                .collect();
            read["message"]["content"][0]["content"] = numbered.into();
            read["tool_use_result"]["file"]["content"] = text.into();
            &mut read
        };
        result["message"]["content"][0]["tool_use_id"] = id;
        result["uuid"] = uuid(2 * serial + 1);
        script.timed(result);
    }
    script
}

/// The handshake's answers, the thread and its turn.
fn codex_turn() -> Script {
    let mut script = Script::default();
    for marks in ["{\"id\":1,", "{\"id\":2,", "\"thread/started\"", "\"turn/started\""] {
        script.first(&captured(CODEX, &[marks]));
    }
    script
}

fn codex_stream() -> Script {
    let mut script = codex_turn();
    script.first(&captured(CODEX, &["item/started", "\"type\":\"agentMessage\""]));
    let mut delta = captured(CODEX, &["item/agentMessage/delta"]);
    for serial in 0..DELTAS {
        delta["params"]["delta"] = word(serial).into();
        script.timed(&delta);
    }
    script
}

fn codex_tool() -> Script {
    let mut script = codex_turn();
    let mut call = captured(CODEX, &["item/started", "\"type\":\"commandExecution\""]);
    let mut result = captured(CODEX, &["item/completed", "\"type\":\"commandExecution\""]);
    for (serial, bytes) in result_sizes() {
        let id = Value::from(format!("call_JRUDpR7T12Faa8tS{serial:08}"));
        call["params"]["item"]["id"] = id.clone();
        script.first(&call);
        result["params"]["item"]["id"] = id;
        result["params"]["item"]["aggregatedOutput"] = source(bytes).into();
        script.timed(&result);
    }
    script
}

fn run(mut probe: LineProbe, script: Script) -> Sample {
    let mut sample = Sample::default();
    let mut micros = Vec::new();
    let (mut bytes, mut allocations, mut sent) = (0, 0, 0);
    let mut digest = DefaultHasher::new();
    for (line, timed) in &script.0 {
        let allocated = ALLOCATIONS.get();
        let start = Instant::now();
        let open = probe.take(line);
        let took = start.elapsed();
        let allocated = ALLOCATIONS.get() - allocated;
        let events = probe.events();
        format!("{events:?}").hash(&mut digest);
        sample.errors += u64::from(!open);
        if *timed {
            micros.push(took.as_secs_f64() * 1e6);
            bytes += line.len();
            allocations += allocated;
            sent += events.len();
            sample.errors += u64::from(events.len() != 1);
        }
    }
    let lines = micros.len() as f64;
    let total: f64 = micros.iter().sum();
    micros.sort_by(f64::total_cmp);
    sample.set("us_per_line_median", median(&micros));
    sample.set("us_per_line_p99", micros[(micros.len() * 99).div_ceil(100) - 1]);
    sample.set("us_per_line_mean", total / lines);
    sample.set("mb_per_s", bytes as f64 / total);
    sample.set("allocations_per_line", allocations as f64 / lines);
    sample.work = format!(
        "{lines} lines, {:.1} MB, {sent} events, all events' digest {:016x}",
        bytes as f64 / 1e6,
        digest.finish()
    );
    sample
}

pub fn claude(tool: bool) -> Sample {
    let script = if tool { claude_tool() } else { claude_stream() };
    run(LineProbe::claude().expect("open a Claude reader"), script)
}

pub fn codex(tool: bool) -> Sample {
    let script = if tool { codex_tool() } else { codex_stream() };
    run(LineProbe::codex().expect("open a Codex reader"), script)
}

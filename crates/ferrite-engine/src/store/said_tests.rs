//! Search across past Threads: what counts as said, in what order it is
//! listed, and a log that moved between two searches.

use std::sync::{mpsc, Arc, Mutex};

use ferrite_core::activity::{Activity, ActivityEvent, ActivityInput, AgentKey, ExecutionEvent, Subject};
use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::prompt_queue::Admission;
use ferrite_core::protocol::WireRecord;
use ferrite_core::search::{Hit, Passage, Reply, Request, Who};
use ferrite_core::thread_log::{Handed, LogRecord};
use ferrite_core::transcript::Body;
use ferrite_core::DecisionAnswer;

use super::compat_tests::{plant, scratch};
use super::*;
use crate::engine::{Engine, SpawnRequest, Spawner};
use crate::providers::Session;

const HEADER: &str = r#"{"schema":20,"provider":"claude"}"#;

fn log(inputs: &[Input]) -> String {
    let lines = inputs.iter().map(|input| {
        serde_json::to_string(&LogRecord::of(input, None).expect("a line the log keeps")).unwrap()
    });
    std::iter::once(HEADER.to_owned()).chain(lines).map(|line| line + "\n").collect()
}

fn prompt(text: &str) -> Input {
    Input::Prompt(text.into())
}

fn sent(at: &str, id: &str) -> Input {
    Input::PromptObservation { sent_at: at.into(), prompt_id: Some(id.into()) }
}

fn text(text: &str) -> Input {
    Input::Event(SessionEvent::TextDelta { text: text.into() })
}

fn clock(at: &str) -> Input {
    Input::ClockObservation { at: at.into() }
}

fn rewind(prompt: &str, dropped: u64) -> Input {
    Input::Rewind { prompt: prompt.into(), dropped }
}

fn main(id: &str, event: ExecutionEvent) -> Input {
    Input::Event(SessionEvent::Activity(ActivityEvent::MainContent { id: Some(id.into()), event }))
}

fn delta(id: &str, text: &str) -> Input {
    main(id, ExecutionEvent::TextDelta { text: text.into() })
}

fn subagent(text: &str) -> Input {
    Input::Event(SessionEvent::Activity(ActivityEvent::Content {
        key: AgentKey::from_stored("child".into()),
        id: None,
        event: ExecutionEvent::TextDelta { text: text.into() },
    }))
}

fn tool(id: &str) -> [Input; 2] {
    [
        Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "grep needle" }),
        }),
        Input::Event(SessionEvent::ToolCompleted {
            id: id.into(),
            output: "needle".into(),
            is_error: false,
            result: Default::default(),
        }),
    ]
}

struct Searched {
    dir: PathBuf,
    store: Store,
    said: Said,
}

impl Searched {
    fn new(name: &str, logs: &[(u64, String)]) -> Self {
        let dir = scratch(name);
        for (thread, log) in logs {
            plant(&dir, *thread, log);
        }
        let store = Store::open(&dir).unwrap();
        Self { dir, store, said: Said::default() }
    }

    fn ask(&self, query: &str) -> (Vec<Hit>, usize) {
        match self.said.answer(&self.store, &Request::Find { query: query.into() }).unwrap() {
            Reply::Found(found) => (found.hits, found.total),
            reply => panic!("{reply:?}"),
        }
    }

    fn lines(&self, query: &str) -> Vec<String> {
        self.ask(query).0.into_iter().map(|hit| hit.line).collect()
    }

    fn around(&self, hit: &Hit) -> Option<Passage> {
        match self.said.answer(&self.store, &Request::Around { thread: hit.thread, at: hit.at }).unwrap() {
            Reply::Around { passage } => passage,
            reply => panic!("{reply:?}"),
        }
    }
}

impl Drop for Searched {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn one(name: &str, inputs: &[Input]) -> Searched {
    Searched::new(name, &[(1, log(inputs))])
}

/// What a line replays as.
fn replayed(record: &WireRecord) -> ActivityInput {
    let WireRecord::Known(record) = record else { panic!("an unknown line") };
    match record.input().expect("a line that shows") {
        Input::Event(SessionEvent::Activity(event)) => ActivityInput::ReplayEvent(event),
        input => ActivityInput::Replay(input),
    }
}

/// The prompts and the answers' paragraphs a transcript draws of `records`.
fn drawn(records: &[WireRecord]) -> Vec<String> {
    let mut activity = Activity::default();
    for record in records {
        activity.apply(replayed(record));
    }
    let blocks = activity.view().subject(&Subject::Main).unwrap().transcript().blocks();
    let said = blocks.iter().filter_map(|block| match &block.body {
        Body::Prompt(text) => Some(text),
        _ => block.markdown.as_ref(),
    });
    said.map(|text| text.trim().to_owned()).collect()
}

#[test]
fn pieces_on_several_lines_are_one_message() {
    let searched = one(
        "said-pieces",
        &[
            prompt("go"),
            delta("a", "keep the po"),
            subagent("port port port"),
            Input::Event(SessionEvent::TokenUsage {
                total_tokens: 1,
                input_tokens: 1,
                cached_input_tokens: 0,
                output_tokens: 0,
                reasoning_output_tokens: 0,
                context_window: None,
            }),
            delta("a", "rt forward open"),
        ],
    );
    let (hits, total) = searched.ask("port forward");
    assert_eq!((hits[0].line.as_str(), hits[0].who, total), ("keep the port forward open", Who::Agent, 1));
}

#[test]
fn work_between_two_answers_parts_them() {
    let [started, completed] = tool("t");
    let searched = one("said-parts", &[prompt("go"), text("the port"), started, completed, text("forward")]);
    assert!(searched.lines("port forward").is_empty());
    assert_eq!(searched.lines("port"), ["the port"]);
}

#[test]
fn only_what_the_operator_and_main_said_is_searched() {
    let [started, completed] = tool("t");
    let searched = one(
        "said-only",
        &[
            prompt("a needle asked"),
            Input::Event(SessionEvent::ThinkingDelta { text: "needle thought".into() }),
            subagent("needle by a child"),
            started,
            completed,
            Input::Wake(ferrite_core::wake::Wake {
                text: "needle woken".into(),
                summary: "needle".into(),
                outcome: ferrite_core::wake::Outcome::Completed,
                source: Default::default(),
            }),
            text("a needle found"),
        ],
    );
    let mut lines = searched.lines("needle");
    lines.sort();
    assert_eq!(lines, ["a needle asked", "a needle found"]);
}

#[test]
fn a_factorys_own_thread_is_not_the_operators() {
    let owned = log(&[prompt("needle")]).replacen(
        r#""claude""#,
        r#""claude","owner":{"task":"t-1"}"#,
        1,
    );
    let searched = Searched::new("said-owned", &[(1, owned), (2, log(&[prompt("another needle")]))]);
    assert_eq!(searched.lines("needle"), ["another needle"]);
}

#[test]
fn together_comes_first_then_newest() {
    let said = |at: &str, words: &str| log(&[prompt(words), sent(at, "p")]);
    let searched = Searched::new(
        "said-order",
        &[
            (1, said("2026-01-01T10:00:00Z", "red fox, old")),
            (2, said("2026-03-01T10:00:00Z", "red fox, new")),
            (3, said("2026-06-01T10:00:00Z", "a fox that is red")),
            (4, said("7:31 pm", "red fox, no time")),
        ],
    );
    assert_eq!(
        searched.lines("red fox"),
        ["red fox, new", "red fox, old", "red fox, no time", "a fox that is red"]
    );
}

#[test]
fn a_thread_lists_three_and_the_count_says_all() {
    let many: Vec<_> = (0..5).map(|n| prompt(&format!("needle {n}"))).collect();
    let mut logs = vec![(1, log(&many))];
    logs.extend((2..60).map(|thread| (thread, log(&[prompt("needle")]))));
    let searched = Searched::new("said-caps", &logs);
    let (hits, total) = searched.ask("needle");
    assert_eq!(hits.iter().filter(|hit| hit.thread == ThreadId::new(1)).count(), 3);
    assert_eq!((hits.len(), total), (30, 63));
}

#[test]
fn a_file_sent_along_goes_by_its_name() {
    let file = std::env::temp_dir().join("attachments").join("map.png");
    let sent = ferrite_core::prompt_files::compose("Look at the treasure", &[file]);
    let searched = one("said-attached", &[prompt(&sent)]);
    assert_eq!(searched.lines("treasure"), ["Look at the treasure map.png"]);
    assert_eq!(searched.lines("map.png").len(), 1);
    assert!(searched.lines("attachments").is_empty());
}

/// Words that stand only in the markup show the markup.
#[test]
fn an_answers_line_reads_as_it_does_on_screen() {
    let answer = "## Plan\n\n- the **harbour** `gate` in [the plan](notes/plan.md)\n\n| when | who |\n| --- | --- |\n| dawn | keeper |\n\n```rust\nfn tide() {}\n```\n";
    let searched = one("said-plain", &[prompt("go"), text(answer)]);
    let whole = "Plan the harbour gate in the plan when who dawn keeper fn tide() {}";
    assert_eq!(searched.lines("harbour gate"), [whole]);
    assert_eq!(searched.lines("keeper").len(), 1);
    assert!(searched.lines("notes/plan.md")[0].contains("(notes/plan.md)"));
}

#[test]
fn a_forks_copy_is_listed_once() {
    let copied = [prompt("needle"), sent("2026-01-01T10:00:00Z", "p")];
    let searched = Searched::new("said-fork", &[(1, log(&copied)), (2, log(&copied))]);
    let (hits, total) = searched.ask("needle");
    assert_eq!((hits[0].thread, hits.len(), total), (ThreadId::new(1), 1, 1));
}

/// Everything that can take words back or tell them again, against what a
/// transcript draws of the same lines.
#[test]
fn what_is_said_is_what_a_transcript_draws() {
    let [started, completed] = tool("t");
    let inputs = [
        prompt("first"),
        sent("2026-01-01T10:00:00Z", "p1"),
        delta("a", "alpha "),
        delta("a", "beta"),
        delta("b", "gamma"),
        prompt("rewound"),
        sent("2026-01-01T10:01:00Z", "p2"),
        delta("c", "gone"),
        prompt("rewound too"),
        sent("2026-01-01T10:02:00Z", "p3"),
        rewind("p2", 2),
        prompt("edited"),
        sent("2026-01-01T10:03:00Z", "p4"),
        delta("d", "half an ans"),
        started,
        main("d", ExecutionEvent::TextSnapshot { text: "half an answer, whole".into() }),
        completed,
        delta("e", "taken back"),
        main("x", ExecutionEvent::Retract { ids: vec!["e".into()] }),
        delta("e", "late words of it"),
        main("f", ExecutionEvent::Text { text: "told once".into() }),
        main("f", ExecutionEvent::Text { text: "told once".into() }),
    ];
    let searched = one("said-fold", &inputs);
    let _ = searched.ask("anything");
    let kept = searched.said.messages(ThreadId::new(1));
    let records: Vec<_> =
        inputs.iter().map(|input| WireRecord::Known(Box::new(LogRecord::of(input, None).unwrap()))).collect();
    assert_eq!(kept, drawn(&records));
    assert_eq!(
        kept,
        ["first", "alpha beta", "gamma", "edited", "half an answer, whole", "told once"]
    );
}

#[test]
fn a_reset_starts_over() {
    let reset = Input::Event(SessionEvent::ConversationReset { session_id: "s".into() });
    let searched = one("said-reset", &[prompt("needle before"), reset, prompt("needle after")]);
    assert_eq!(searched.lines("needle"), ["needle after"]);
}

#[test]
fn an_answer_takes_its_time_from_the_minute_it_was_given_in() {
    let searched = one("said-clock", &[clock("2026-01-01T10:00:00Z"), text("needle")]);
    assert_eq!(searched.ask("needle").0[0].said_ms, Some(1767261600000));
}

#[test]
fn an_answer_with_no_time_of_its_own_takes_its_prompts() {
    let searched = one("said-undated", &[prompt("go"), sent("2026-01-01T10:00:00Z", "p"), text("needle")]);
    assert_eq!(searched.ask("needle").0[0].said_ms, Some(1767261600000));
}

#[test]
fn a_log_that_grew_is_read_on() {
    let start = log(&[prompt(&"go ".repeat(100_000)), delta("a", "the port for")]);
    let searched = Searched::new("said-grew", &[(1, start.clone())]);
    assert!(searched.lines("port forward").is_empty());
    let more = log(&[delta("a", "ward"), prompt("thanks")]);
    plant(&searched.dir, 1, &(start.clone() + more.strip_prefix(HEADER).unwrap().trim_start()));
    let read = searched.store.bytes_read();
    assert_eq!(searched.lines("port forward"), ["the port forward"]);
    assert_eq!(searched.lines("thanks"), ["thanks"]);
    assert!(searched.store.bytes_read() - read < 50_000, "not from the start");
}

#[test]
fn a_log_that_shrank_is_read_again() {
    let searched = one("said-shrank", &[prompt("needle one"), prompt("needle two")]);
    assert_eq!(searched.lines("needle").len(), 2);
    plant(&searched.dir, 1, &log(&[prompt("needle three")]));
    assert_eq!(searched.lines("needle"), ["needle three"]);
}

#[test]
fn a_log_rewritten_to_the_same_length_is_read_again() {
    let searched = one("said-rewritten", &[prompt("needle one")]);
    assert_eq!(searched.lines("needle"), ["needle one"]);
    // Whatever the clock's grain, this write is a later one.
    std::thread::sleep(std::time::Duration::from_millis(20));
    plant(&searched.dir, 1, &log(&[prompt("needle two")]));
    assert_eq!(searched.lines("needle"), ["needle two"]);
}

#[test]
fn a_last_line_with_no_newline_is_not_there_yet() {
    let whole = log(&[prompt("needle one"), prompt("needle two")]);
    let searched = Searched::new("said-half", &[(1, whole[..whole.len() - 1].to_owned())]);
    assert_eq!(searched.lines("needle"), ["needle one"]);
    plant(&searched.dir, 1, &whole);
    assert_eq!(searched.lines("needle").len(), 2);
}

#[test]
fn a_deleted_threads_words_go_with_it() {
    let searched = one("said-deleted", &[prompt("needle")]);
    assert_eq!(searched.lines("needle").len(), 1);
    searched.store.delete(ThreadId::new(1)).unwrap();
    assert!(searched.lines("needle").is_empty());
}

#[test]
fn a_passage_holds_the_message_and_its_neighbours_but_no_subagent() {
    let mut inputs = vec![];
    for turn in 0..200 {
        inputs.push(prompt(&format!("question {turn} ")));
        inputs.push(sent("2026-01-01T10:00:00Z", &format!("p{turn}")));
        inputs.push(subagent("chatter"));
        inputs.extend(tool(&format!("t{turn}")));
        inputs.push(text(&format!("answer {turn} ")));
    }
    let searched = one("said-passage", &inputs);
    let hit = &searched.ask("answer 100 ").0[0];
    let passage = searched.around(hit).expect("still said");
    assert!(passage.earlier && passage.later);
    let said = drawn(&passage.records);
    assert_eq!(said.first().map(String::as_str), Some("question 91"));
    assert_eq!(said.last().map(String::as_str), Some("answer 110"));
    assert_eq!(drawn(&passage.records[passage.message.clone()]), ["answer 100"]);
    let children = passage.records.iter().any(|record| format!("{record:?}").contains("chatter"));
    assert!(!children);

    let first = &searched.ask("question 0 ").0[0];
    let passage = searched.around(first).unwrap();
    assert!(!passage.earlier && passage.later);
    assert_eq!(passage.message.start, 0);
}

#[test]
fn a_passage_is_cut_by_size_where_a_message_begins() {
    let long = "word ".repeat(60 * 1024);
    let inputs = [prompt("one"), text(&long), prompt("two"), text(&long), prompt("needle"), text(&long), text("x")];
    let searched = one("said-passage-size", &inputs);
    let passage = searched.around(&searched.ask("needle").0[0]).unwrap();
    assert!(passage.earlier);
    assert_eq!(drawn(&passage.records)[0], "two");
}

#[test]
fn a_message_a_rewind_took_is_said_to_be_gone() {
    let start = log(&[prompt("needle"), sent("2026-01-01T10:00:00Z", "p1")]);
    let searched = Searched::new("said-gone", &[(1, start.clone())]);
    let hit = searched.ask("needle").0.remove(0);
    let more = log(&[rewind("p1", 1)]);
    plant(&searched.dir, 1, &(start + more.strip_prefix(HEADER).unwrap().trim_start()));
    assert_eq!(searched.around(&hit), None);
}

#[test]
fn what_was_read_is_let_go_when_nobody_searches() {
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let searched = one("said-expire", &[prompt("needle")]);
    let _ = searched.ask("needle");
    clock.advance(std::time::Duration::from_secs(9 * 60));
    searched.said.expire();
    assert_eq!(searched.said.messages(ThreadId::new(1)), ["needle"]);
    clock.advance(std::time::Duration::from_secs(60));
    searched.said.expire();
    assert!(searched.said.messages(ThreadId::new(1)).is_empty());
}

/// A prompt is said once an agent has it, whatever the log held of it before.
#[test]
fn a_prompt_is_found_once_when_an_agent_has_it() {
    let dir = scratch("said-held");
    let store = Store::open(&dir).unwrap();
    let main = WorkspaceBinding::Main { checkout: "/fixture/repo".into() };
    let (_, mut writer) = store.create(Provider::Claude, None, main).unwrap();
    let searched = Searched { dir, store, said: Said::default() };
    let to = || Handed { provider: Provider::Claude, session: None };
    let text = |text: &str| SessionEvent::TextDelta { text: text.into() };

    writer.record_prompt("go");
    writer.record_event(&text("the harbour "), None);
    for id in ["read", "dropped", "waits"] {
        writer.hold_prompt(id, &format!("needle {id}"), Vec::new(), None).unwrap();
    }
    writer.hand_prompt("read", to()).unwrap();
    writer.hand_prompt("dropped", to()).unwrap();
    writer.let_go_prompts(vec!["dropped".into()], Some(to()));
    writer.let_go_prompts(vec!["dropped".into()], None);
    writer.record_event(&text("gate"), None);
    writer.write_now().unwrap();
    assert!(searched.lines("needle").is_empty(), "no agent has one yet");
    assert_eq!(searched.lines("harbour gate"), ["the harbour gate"], "they do not part an answer");

    writer.record_sent("read", "needle read");
    writer.write_now().unwrap();
    let (hits, total) = searched.ask("needle");
    assert_eq!((hits[0].line.as_str(), hits.len(), total), ("needle read", 1, 1));
    let passage = searched.around(&hits[0]).expect("still said");
    assert_eq!(drawn(&passage.records[passage.message.clone()]), ["needle read"]);
    assert_eq!(drawn(&passage.records), ["go", "the harbour gate", "needle read"]);
}

/// Starts agents that say nothing, and keeps what each was sent.
#[derive(Clone, Default)]
struct Listeners(Arc<Mutex<Vec<String>>>);

struct Listener {
    heard: Listeners,
    events: mpsc::Receiver<SessionEvent>,
    _open: mpsc::Sender<SessionEvent>,
}

impl Spawner for Listeners {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let (_open, events) = mpsc::channel();
        Ok(Box::new(Listener { heard: self.clone(), events, _open }))
    }
}

impl Session for Listener {
    fn events(&self) -> &mpsc::Receiver<SessionEvent> {
        &self.events
    }
    fn send(&mut self, text: &str) -> io::Result<()> {
        self.heard.0.lock().unwrap().push(text.into());
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn respond_to_decision(&mut self, _: &str, _: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }
}

/// A Thread parked before its agent had the prompt has said nothing: the
/// prompt is the Composer's again, and is said once it is sent from there.
#[test]
fn a_prompt_parked_before_an_agent_had_it_is_found_once_one_does() {
    let searched = Searched::new("said-parked", &[]);
    let agents = Listeners::default();
    let heard = || agents.0.lock().unwrap().clone();
    let mut engine = Engine::try_new(searched.store.clone(), Box::new(agents.clone())).unwrap();
    let main = WorkspaceChoice::Main { checkout: searched.dir.clone() };
    let thread = engine.saved(io::Error::other, |engine| engine.open(Provider::Claude, main)).unwrap();
    let revive = |engine: &mut Engine| {
        engine.saved(|why| why, |engine| engine.revive(thread, None).map_err(|error| error.to_string())).unwrap();
    };

    // Both before the Engine hears that the disk has the prompt.
    let parked = engine.saved(io::Error::other, |engine| {
        assert_eq!(engine.send_as(thread, "needle".into(), None), Admission::Held);
        engine.park(thread)
    });
    parked.unwrap();
    assert_eq!(heard(), Vec::<String>::new());
    assert_eq!(searched.ask("needle"), (Vec::new(), 0), "no agent has it");

    revive(&mut engine);
    let mut back = None;
    ferrite_core::doorbell::until("the Composer never had it again", || {
        engine.pump();
        back = engine.take_retrieved_prompt(thread);
        back.is_some()
    });
    assert_eq!(engine.send(thread, back.unwrap().0), Admission::Delivered);
    assert_eq!(heard(), ["needle"]);
    engine.park(thread).unwrap();
    // A revive waits for the park to be on the disk.
    revive(&mut engine);
    let (hits, total) = searched.ask("needle");
    assert_eq!((hits.len(), total), (1, 1));
    assert_eq!((hits[0].thread, hits[0].line.as_str()), (thread, "needle"));
}

/// Going to a message opens its Thread, which upgrades an older log under
/// the hit: a longer header, and what `queue.json` held at its end. Every
/// prompt here is as long as the header grows by, so each one's old place
/// is where another begins now.
#[test]
fn a_hit_from_before_an_upgrade_is_the_same_message_after_it() {
    let turns = |grown: usize| {
        let line = log(&[prompt("")]).len() - HEADER.len() - 1;
        let said = |n| prompt(&format!("needle {n} {}", "x".repeat(grown - line - "needle 0 ".len())));
        (0..5).map(said).collect::<Vec<_>>()
    };
    let upgraded_by = |name: &str, inputs: &[Input]| {
        let searched = one(name, inputs);
        let queue = r#"{"pending":{},"after_turn":[{"id":"q","text":"needle queued"}]}"#;
        fs::write(searched.dir.join("1").join("queue.json"), queue).unwrap();
        let hits = searched.ask("needle").0;
        drop(searched.store.writer(ThreadId::new(1)).unwrap());
        let bytes = fs::read(searched.dir.join("1").join("log.jsonl")).unwrap();
        let header = bytes.iter().position(|byte| *byte == b'\n').unwrap();
        (searched, hits, header - HEADER.len())
    };
    let (_, _, grown) = upgraded_by("said-upgrade-measured", &[prompt("go")]);
    let (searched, hits, again) = upgraded_by("said-upgrade", &turns(grown));
    assert_eq!((again, hits.len()), (grown, 3));

    for hit in &hits {
        let passage = searched.around(hit).expect("still said");
        let said = drawn(&passage.records[passage.message.clone()]);
        assert_eq!(said, [hit.line.as_str()]);
    }
    assert_eq!(searched.ask("needle"), (hits, 5), "and it is named as before");
}

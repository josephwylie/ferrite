//! What a `Reader` asks, what `LogPages` answers, and what becomes of an
//! answer that comes at another time than it was asked for.

use std::sync::mpsc;
use std::time::Duration;

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentKey, ExecutionEvent, Live,
    Reader, Subject,
};
use ferrite_core::clock::ThreadFixture;
use ferrite_core::disk::slow;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::page::{Answer, Older, Question};
use ferrite_core::transcript::{BlockId, Body, Input};
use ferrite_core::{SessionEvent, ThreadId};

use super::check::Report;
use super::lived::as_heard;
use super::tests::read;
use super::{Cuts, LogPages};
use crate::store::compat_tests::scratch;
use crate::store::{LogFile, LogRead, Store, ThreadWriter};

/// A Thread the Engine holds, its log, and a Reader of it.
struct Thread {
    store: Store,
    id: ThreadId,
    writer: ThreadWriter,
    whole: Activity,
    history: LogPages,
    reader: Reader,
}

impl Thread {
    /// One of `turns` turns, read in pages of `page` bytes. Nothing it hears
    /// after reaches the disk by itself.
    fn of(turns: usize, page: u64) -> Self {
        let dir = scratch("asks");
        let store = Store::with_flush_interval(&dir, Duration::from_secs(3600)).unwrap();
        let checkout = "/fixture/repo".into();
        let binding = ferrite_core::checkout::WorkspaceBinding::Main { checkout };
        let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        let mut whole = Activity::new(ActivityLimits::NONE);
        for turn in 0..turns {
            for input in [Input::Prompt(format!("ask {turn}")), says("answer", turn)] {
                writer.record_input(&input).unwrap();
                whole.apply(ActivityInput::Replay(input));
            }
        }
        let cuts = Cuts { page, piece: 1 };
        let mut history = store.log_pages_cut(id, &writer, cuts);
        let reader = Reader::open(history.opening(None).unwrap());
        let mut thread = Self {
            store,
            id,
            writer,
            whole,
            history,
            reader,
        };
        thread.take(ActivityInput::connect(1));
        thread
    }

    fn take(&mut self, input: ActivityInput) {
        let applied = self.whole.apply(input.clone());
        let heard = self.writer.next_line().log(input, &applied);
        self.reader.hear(heard);
    }

    fn hear(&mut self, input: Input) {
        self.take(as_heard(input));
    }

    fn answer(&mut self, question: &Question) -> Answer {
        self.history.answer(question, self.writer.end()).unwrap()
    }

    fn serve(&mut self) {
        self.history.serve(&mut self.reader).unwrap();
    }

    /// Hold what the Reader shows of all it shows to a reload of the log.
    fn reloads(&mut self) {
        self.writer.write_now().unwrap();
        self.reader.colour();
        self.whole.apply(ActivityInput::DrainHighlights);
        let cuts = Cuts { page: 1, piece: 1 };
        let reloaded = read(&self.store, self.id, cuts).reload().unwrap();
        let mut report = Report::default();
        for subject in self.reader.shown() {
            report.reloads(&reloaded, &self.reader, subject);
        }
        let first = report.differences.first();
        assert!(first.is_none(), "{first:#?}");
    }

    /// Look at the row at `at` of Main, and at no other.
    fn look(&mut self, at: usize) -> BlockId {
        let row = self.names(&Subject::Main)[at];
        self.reader.look(&Subject::Main, row..=row);
        row
    }

    fn names(&self, subject: &Subject) -> Vec<BlockId> {
        let rows = self.reader.rows(subject).into_iter();
        rows.map(|(row, _)| row).collect()
    }

    /// What the rows of `subject` that are here say.
    fn says(&self, subject: &Subject) -> Vec<String> {
        let rows = self.reader.rows(subject).into_iter();
        let bodies = rows.filter_map(|(_, block)| Some(&block?.body));
        bodies
            .map(|body| match body {
                Body::Prompt(text) => text.clone(),
                Body::Paragraph { spans } => spans.iter().map(|span| &span.text[..]).collect(),
                other => format!("{other:?}"),
            })
            .collect()
    }
}

fn says(item: &str, nth: usize) -> Input {
    let text = format!("{item} {nth}");
    let event = ExecutionEvent::TextDelta { text: text.clone() };
    let id = Some(text);
    Input::Event(SessionEvent::Activity(ActivityEvent::MainContent {
        id,
        event,
    }))
}

fn started(call: &str) -> Input {
    Input::Event(SessionEvent::ToolStarted {
        id: call.into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "true" }),
    })
}

fn settled(call: &str) -> Input {
    Input::Event(SessionEvent::ToolCompleted {
        id: call.into(),
        output: "out".into(),
        is_error: false,
        result: Default::default(),
    })
}

/// Its item `item` says something else than it did.
fn told_anew(item: &str) -> Input {
    Input::Event(SessionEvent::Activity(ActivityEvent::MainContent {
        id: Some(item.into()),
        event: ExecutionEvent::TextSnapshot {
            text: "otherwise".into(),
        },
    }))
}

/// Its turn, if any, is over, as a reload has it.
fn at_rest() -> Input {
    Input::Event(SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    })
}

fn agent() -> Subject {
    Subject::Subagent(AgentKey::new(Provider::Claude, "root", "agent"))
}

fn agent_says(text: &str) -> Input {
    let id = Some("words".into());
    agent_does(id, ExecutionEvent::TextDelta { text: text.into() })
}

fn agent_does(id: Option<String>, event: ExecutionEvent) -> Input {
    let Subject::Subagent(key) = agent() else {
        unreachable!()
    };
    Input::Event(SessionEvent::Activity(ActivityEvent::Content { key, id, event }))
}

#[test]
fn a_scroll_back_while_an_answer_is_on_its_way_is_answered_after_it() {
    let mut thread = Thread::of(20, 1);
    thread.look(0);
    let question = thread.reader.ask().expect("it lacks the page above");
    let answer = thread.answer(&question);
    let had = thread.names(&Subject::Main).len();
    thread.look(0);
    assert!(thread.reader.ask().is_none(), "one question at a time");
    thread.reader.take(answer).expect("the latest one's");
    thread.serve();
    assert!(thread.names(&Subject::Main).len() > had);
}

#[test]
fn an_answer_to_an_older_question_is_dropped() {
    let mut thread = Thread::of(3, 1);
    thread.hear(agent_says("part"));
    thread.reader.show(&agent());
    let question = thread.reader.ask().unwrap();
    let old = thread.answer(&question);
    thread.reader.hide(&agent());
    thread.reader.show(&agent());
    let question = thread.reader.ask().expect("a question of its own");
    let new = thread.answer(&question);
    assert!(thread.reader.take(old).is_none());
    assert_eq!(thread.says(&agent()), [""; 0]);
    assert!(thread.reader.take(new.clone()).is_some());
    assert_eq!(thread.says(&agent()), ["part"]);
    assert!(thread.reader.take(new).is_none(), "it came twice");
    assert_eq!(thread.says(&agent()), ["part"]);
}

#[test]
fn a_line_that_reaches_back_past_the_page_on_its_way_is_asked_about() {
    let _still = ThreadFixture::install(chrono::Local::now());
    let mut thread = Thread::of(1, 1);
    let edits = vec![ferrite_core::FileEdit {
        path: "src/lib.rs".into(),
        hunks: Vec::new(),
    }];
    let id = String::from("call");
    let starts = ExecutionEvent::ToolStarted {
        id: id.clone(),
        name: "Edit".into(),
        input: serde_json::json!({}),
    };
    let ends = ExecutionEvent::ToolCompleted {
        id: id.clone(),
        output: String::new(),
        is_error: false,
        result: Default::default(),
    };
    thread.hear(agent_does(None, starts));
    thread.reader.show(&agent());
    thread.serve();
    thread.hear(agent_does(None, ends));
    let text = "go on".into();
    thread.hear(agent_does(None, ExecutionEvent::Prompt { text }));
    // The page it holds has the call. The one its other name has it ask for
    // starts after that.
    let Subject::Subagent(from) = agent() else {
        unreachable!()
    };
    let to = AgentKey::new(Provider::Claude, "root", "another");
    thread.hear(Input::Event(SessionEvent::Activity(ActivityEvent::Alias { from, to })));
    let question = thread.reader.ask().unwrap();
    let answer = thread.answer(&question);
    thread.hear(agent_does(None, ExecutionEvent::FileChanges { id, edits }));
    thread.reader.take(answer).unwrap();
    thread.serve();
    thread.reloads();
}

#[test]
fn a_busy_subagent_shows_on_the_first_answer() {
    let mut thread = Thread::of(1, 1);
    thread.hear(agent_says("one "));
    thread.writer.write_now().unwrap();
    slow::crash_after(Some(0));
    thread.hear(agent_says("two "));
    thread.hear(agent_says("three"));
    let on_disk = std::fs::read_to_string(thread.store.log_path(thread.id)).unwrap();
    assert!(!on_disk.contains("three"), "still with the writer");
    thread.reader.show(&agent());
    let question = thread.reader.ask().unwrap();
    let answer = thread.answer(&question);
    assert!(thread.reader.take(answer).is_some());
    assert_eq!(thread.says(&agent()), ["one two three"]);
    thread.hear(agent_says(", four"));
    assert_eq!(thread.says(&agent()), ["one two three, four"]);
    slow::crash_after(None);
}

#[test]
fn a_newest_page_that_grows_long_keeps_the_rows_above_a_viewport_in_it() {
    grows_long(|reader| reader.grow_to(4));
}

#[test]
fn so_does_one_whose_few_rows_say_much() {
    grows_long(|reader| reader.weigh_to(40));
}

fn grows_long(bound: impl FnOnce(&mut Reader)) {
    let mut thread = Thread::of(1, 1);
    bound(&mut thread.reader);
    let first = thread.look(0);
    for nth in 0..20 {
        thread.hear(Input::Prompt(format!("more {nth}")));
        thread.hear(says("live", nth));
        thread.serve();
        let rows = thread.reader.rows(&Subject::Main);
        let at = rows.iter().position(|(row, _)| *row == first);
        let at = at.expect("the row it looks at stays");
        assert!(rows[at].1.is_some(), "and is drawn after turn {nth}");
        assert_eq!(rows.len() - at, 2 * (nth + 2), "with all after it");
    }
    let pages = thread.reader.starts(&Subject::Main).len();
    assert!(pages > 5, "it was cut into {pages}");
}

#[test]
fn pages_far_from_the_window_are_let_go_and_come_back() {
    let main = &Subject::Main;
    let mut thread = Thread::of(100, 1);
    let here = |thread: &Thread| thread.says(main).len();
    let mut most = 0;
    while !thread.reader.starts_the_log(main) {
        thread.look(0);
        thread.serve();
        most = most.max(here(&thread));
    }
    let names = thread.names(main);
    assert_eq!(names.len(), 200);
    assert!(most < 10, "{most} rows were here at once");
    for at in (0..names.len()).chain((0..names.len()).rev()) {
        thread.look(at);
        thread.serve();
        assert_eq!(thread.names(main), names, "every row keeps its place");
        let row = thread.reader.rows(main)[at].1.expect("it is looked at");
        let whole = thread.whole.view().main().transcript();
        assert_eq!(row.body, whole.blocks()[at].body);
        assert!(here(&thread) < 10);
    }
}

#[test]
fn a_page_that_changes_far_from_the_window_sends_the_names_of_its_rows() {
    let main = &Subject::Main;
    let _still = ThreadFixture::install(chrono::Local::now());
    let mut thread = Thread::of(1, 1);
    thread.hear(started("long ago"));
    for turn in 1..20 {
        thread.hear(Input::Prompt(format!("ask {turn}")));
        thread.hear(says("answer", turn));
    }
    let live = Live::of(&thread.whole, thread.writer.end());
    thread.reader = Reader::open(thread.history.opening(Some(live)).unwrap());
    while !thread.reader.starts_the_log(main) {
        thread.look(0);
        thread.serve();
    }
    let last = thread.names(main).len() - 1;
    thread.look(last);
    thread.serve();
    thread.hear(settled("long ago"));
    assert!(thread.reader.ask().is_none(), "it holds that call itself");
    thread.reader.unanswered();
    let question = thread.reader.ask().unwrap();
    let answer = thread.answer(&question);
    let older = answer.lacked.iter().flat_map(|lacked| &lacked.older);
    let sent: Vec<_> = older
        .filter(|older| !matches!(older, Older::Held(_)))
        .map(|older| matches!(older, Older::Named(..)))
        .collect();
    assert_eq!(sent, [true], "whether each it sent was names alone");
    thread.reader.take(answer).unwrap();
    thread.look(2);
    thread.serve();
    thread.hear(at_rest());
    thread.reloads();
}

/// As the app has it: the log is read on another thread, and nobody waits.
#[test]
fn a_worker_answers_while_its_thread_goes_on() {
    let mut thread = Thread::of(40, 1);
    thread.hear(agent_says("words"));
    let cuts = Cuts { page: 1, piece: 1 };
    let mut pages = thread.store.log_pages_cut(thread.id, &thread.writer, cuts);
    let (asks, asked) = mpsc::channel::<(Question, _)>();
    let (answers, answered) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        for (question, end) in asked {
            answers.send(pages.answer(&question, end).unwrap()).unwrap();
        }
    });
    let (mut waits, mut taken) = (0, 0);
    // An answer to a window that looks elsewhere by now is dropped.
    let mut nth = 0;
    while nth < 2000 || taken == 0 {
        match nth % 500 {
            0 => drop(thread.look(0)),
            100 => thread.reader.show(&agent()),
            400 => thread.reader.hide(&agent()),
            _ => {}
        }
        match nth % 3 {
            0 => thread.hear(says("live", nth)),
            1 => thread.hear(says("live", nth - 1)),
            _ => thread.hear(agent_says(" and more")),
        }
        // On a busy computer none came in time so far, and a Thread that gets
        // ever longer has ever slower answers: from here on it waits for each.
        let late = (nth >= 2000 && waits > 0).then(|| answered.recv().unwrap());
        for answer in late.into_iter().chain(answered.try_iter()) {
            waits -= 1;
            taken += usize::from(thread.reader.take(answer).is_some());
        }
        if let Some(question) = thread.reader.ask() {
            waits += 1;
            asks.send((question, thread.writer.end())).unwrap();
        }
        nth += 1;
    }
    thread.reader.show(&agent());
    loop {
        if let Some(question) = thread.reader.ask() {
            waits += 1;
            asks.send((question, thread.writer.end())).unwrap();
        }
        if waits == 0 {
            break;
        }
        waits -= 1;
        thread.reader.take(answered.recv().unwrap());
    }
    drop(asks);
    worker.join().unwrap();
    thread.reloads();
}

/// What a turn of an agent that works says, in lines of its log.
fn works(nth: usize) -> Vec<Input> {
    let call = format!("call {nth}");
    let mut turn = vec![Input::Prompt(format!("do {nth}"))];
    turn.extend((0..20).map(|_| says("words", nth)));
    turn.push(started(&call));
    turn.extend((0..6).map(|_| {
        Input::Event(SessionEvent::ToolOutputDelta {
            id: call.clone(),
            text: "out".into(),
        })
    }));
    turn.push(settled(&call));
    turn.push(at_rest());
    turn
}

#[test]
fn a_window_that_watches_asks_nothing_and_its_scrolling_writes_nothing() {
    let _still = ThreadFixture::install(chrono::Local::now());
    let mut thread = Thread::of(200, 4_000);
    let mut asked = 0;
    let mut watch = |thread: &mut Thread, lines: &mut dyn Iterator<Item = Input>| {
        for line in lines {
            thread.hear(line);
            while let Some(question) = thread.reader.ask() {
                asked += 1;
                let answer = thread.answer(&question);
                thread.reader.take(answer);
            }
        }
    };
    watch(&mut thread, &mut (0..1000).map(|_| says("one long answer", 0)));
    watch(&mut thread, &mut (0..34).flat_map(works));
    assert_eq!(asked, 0);

    let on_disk = |thread: &Thread| {
        let log = std::fs::metadata(thread.store.log_path(thread.id)).unwrap();
        (log.len(), thread.store.syncs(), thread.store.journal())
    };
    thread.store.settle_all();
    thread.hear(says("held", 0));
    let before = on_disk(&thread);
    let mut pages = 0;
    while !thread.reader.starts_the_log(&Subject::Main) {
        thread.look(0);
        thread.serve();
        pages += 1;
    }
    assert!(pages > 3, "{pages} pages");
    assert_eq!(on_disk(&thread), before);
    thread.reloads();
}

/// An index that a failed read left with half a line would answer wrongly
/// ever after.
#[test]
fn a_log_that_could_not_be_read_is_read_anew() {
    let mut thread = Thread::of(20, 1);
    thread.writer.write_now().unwrap();
    // It changes a row of long ago, whose lines are read again for it.
    thread.hear(told_anew("answer 3"));
    let question = thread.reader.ask().expect("the row is on no page here");
    let path = thread.store.log_path(thread.id);
    let file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    let unreadable = Some(LogRead { file: file.into(), failed: false.into(), opened: LogFile::at(&path) });
    let log = std::mem::replace(&mut thread.history.index.log.file, unreadable);
    let end = thread.writer.end();
    assert!(thread.history.answer(&question, end).is_err());
    thread.history.index.log.file = log;
    thread.reader.unanswered();
    while !thread.reader.starts_the_log(&Subject::Main) {
        thread.serve();
        thread.look(0);
    }
    thread.hear(at_rest());
    thread.serve();
    thread.reloads();
}

/// A Subagent whose turn was cut short waits to hear how long it took, which
/// is of that turn's end and of nothing it thought before.
#[test]
fn a_subagent_cut_short_opens_the_thread_without_what_it_thought() {
    let mut thread = Thread::of(1, u64::MAX);
    thread.hear(agent_does(None, ExecutionEvent::ThinkingDelta { text: "word ".repeat(20_000) }));
    thread.hear(agent_says("so"));
    let cut_short = ExecutionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Interrupted,
        cost_usd: None,
    };
    thread.hear(agent_does(None, cut_short));

    let live = Live::of(&thread.whole, thread.writer.end());
    let opening = thread.history.opening(Some(live)).unwrap();
    let long = serde_json::to_vec(&opening).unwrap().len();
    assert!(long < 10_000, "{long} bytes");

    thread.reader = Reader::open(opening);
    let Subject::Subagent(key) = agent() else { unreachable!() };
    thread.hear(Input::Event(SessionEvent::Activity(ActivityEvent::CompletionObservation {
        subject: Subject::Subagent(key),
        elapsed_ms: 7_000,
        completed_at: "7:41 pm".into(),
        input_tokens: None,
        output_tokens: None,
    })));
    let agent = thread.reader.view().subject(&agent()).unwrap();
    let ends: Vec<_> = agent.rows().into_iter().filter_map(|row| row.worked_ms()).collect();
    assert_eq!(ends, [7_000]);
    assert!(!agent.rows().iter().any(|row| row.completed()), "it is the one cut short");
}

#[test]
fn a_prompt_whose_row_was_let_go_of_was_sent_all_the_same() {
    let mut thread = Thread::of(3, 1);
    thread.hear(Input::Prompt("once".into()));
    let observed = Input::PromptObservation { sent_at: "7:31 pm".into(), prompt_id: Some("sent-1".into()) };
    thread.hear(observed);
    for turn in 3..9 {
        thread.hear(Input::Prompt(format!("ask {turn}")));
        thread.hear(says("answer", turn));
    }
    let opened = Reader::open(thread.history.opening(None).unwrap());
    let rows = opened.rows(&Subject::Main).len();
    assert!(rows < 4, "its page has the last rows alone, not {rows}");
    assert!(opened.view().sent_prompt("sent-1"));
    assert!(!opened.view().sent_prompt("sent-2"));
}

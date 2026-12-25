//! What a `Reader` asks, what `LogPages` answers, and what becomes of an
//! answer that comes at another time than it was asked for.

use std::sync::mpsc;
use std::time::Duration;

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentKey, ExecutionEvent, Live, Look,
    Reader, Subject, DRAWN,
};
use ferrite_core::clock::ThreadFixture;
use ferrite_core::disk::slow;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::page::{Answer, Place, Question};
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
        let reader = Reader::open(history.opening(None).unwrap()).drawing(1);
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
            let _ = report.reloads(&reloaded, &self.reader, subject);
        }
        let first = report.differences.first();
        assert!(first.is_none(), "{first:#?}");
    }

    /// Look at the row at `at` of Main, and at no other.
    fn look(&mut self, at: usize) -> BlockId {
        let row = self.names(&Subject::Main)[at];
        self.reader.look(&Subject::Main, Look::Rows(row..=row));
        row
    }

    /// Scroll Main back until its first row is here. Answers how many times it
    /// had to look.
    fn to_the_start(&mut self) -> usize {
        for looks in 0..1000 {
            self.serve();
            if self.reader.starts_the_log(&Subject::Main) {
                return looks;
            }
            self.look(0);
        }
        panic!("its first row never comes")
    }

    fn names(&self, subject: &Subject) -> Vec<BlockId> {
        self.reader.rows(subject).iter().map(|row| row.id).collect()
    }

    /// What the rows of `subject` that are here say.
    fn says(&self, subject: &Subject) -> Vec<String> {
        let rows = self.reader.rows(subject).into_iter();
        rows.map(|row| &row.body)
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
    thread.serve();
    let first = thread.look(0);
    let question = thread.reader.ask().expect("it lacks the page above");
    let answer = thread.answer(&question);
    thread.look(0);
    assert!(thread.reader.ask().is_none(), "one question at a time");
    thread.reader.take(answer).expect("the latest one's");
    thread.serve();
    assert!(thread.names(&Subject::Main)[0] < first);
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
        let names = thread.names(&Subject::Main);
        assert!(names.contains(&first), "the row it looks at went after turn {nth}");
        let drawn = thread.reader.drawn(&Subject::Main).expect("it is here");
        assert!(drawn.rows().count() >= 2, "with one after it");
    }
    let newest = thread.reader.starts(&Subject::Main)[0];
    assert!(first.line() < newest, "it was cut, and starts at {newest:?}");
}

/// The app's own numbers: a window that goes through a long history holds a
/// few hundred rows around those it shows and asks for no page twice on its
/// way, and one that turns back asks for nothing.
#[test]
fn a_window_holds_the_rows_around_it_and_no_more() {
    let main = &Subject::Main;
    let mut thread = Thread::of(2000, 2_000);
    thread.reader = Reader::open(thread.history.opening(None).unwrap()).drawing(DRAWN);
    let all: Vec<_> = thread.whole.view().main().transcript().blocks().iter().map(|row| row.body.clone()).collect();
    let mut most = 0;
    let mut asks = 0;
    let mut go = |thread: &mut Thread, up: bool| {
        let mut seen = Vec::new();
        let mut at: Option<BlockId> = None;
        loop {
            while let Some(question) = thread.reader.ask() {
                asks += 1;
                let answer = thread.answer(&question);
                thread.reader.take(answer).expect("in its turn");
            }
            most = most.max(thread.names(main).len());
            let drawn = thread.reader.drawn(main).expect("rows");
            let rows: Vec<_> = drawn.rows().map(|row| (row.id, row.body.clone())).collect();
            let next = match (up, at) {
                (true, Some(at)) => rows.iter().rposition(|(row, _)| *row < at),
                (true, None) => rows.len().checked_sub(1),
                (false, Some(at)) => rows.iter().position(|(row, _)| *row > at),
                (false, None) => Some(0),
            };
            let Some(next) = next else {
                assert!(if up { drawn.starts } else { drawn.ends });
                return seen;
            };
            let (row, body) = rows[next].clone();
            seen.push(body);
            at = Some(row);
            thread.reader.look(main, Look::Rows(row..=row));
        }
    };
    let mut up = go(&mut thread, true);
    up.reverse();
    assert!(up == all, "every row goes by on the way up");
    assert!(go(&mut thread, false) == all, "and on the way down");
    let pages = thread.history.index.tracks.main.pieces.iter().map(|piece| piece.bytes()).sum::<u64>() / 2_000;
    assert!(most < 2 * KEPT + 2 * DRAWN, "{most} rows were here at once");
    assert!(asks < 3 * pages as usize, "{asks} questions for {pages} pages, up and down");

    let names = thread.history.reload().unwrap();
    let names: Vec<_> = names.view().main().transcript().blocks().iter().map(|row| row.id).collect();
    let on_the_way = names.len() - 5 * DRAWN..names.len() - DRAWN;
    for row in names[on_the_way.clone()].iter().rev() {
        thread.reader.look(main, Look::Rows(*row..=*row));
        thread.serve();
    }
    for row in &names[on_the_way][..2 * DRAWN] {
        thread.reader.look(main, Look::Rows(*row..=*row));
        assert!(thread.reader.ask().is_none(), "it turned back and asks");
    }
}

/// How many rows a window that holds enough has on either side.
const KEPT: usize = 4 * DRAWN;

/// A jump goes to a row whose page is not here. What was drawn stays until
/// that comes, and then the rows around it are drawn, none missing between
/// them and the live end once the window goes back down.
#[test]
fn a_jump_draws_what_it_did_until_the_page_it_goes_to_comes() {
    let main = &Subject::Main;
    let mut thread = Thread::of(200, 1);
    let reloaded = thread.history.reload().unwrap();
    let all: Vec<_> = reloaded.view().main().transcript().blocks().iter().map(|row| row.id).collect();
    thread.serve();
    let drawn = |thread: &Thread| {
        let drawn = thread.reader.drawn(main).expect("it draws something");
        (drawn.rows().map(|row| row.id).collect::<Vec<_>>(), drawn.starts, drawn.ends)
    };
    let before = drawn(&thread);
    assert!(before.2 && !before.1);
    thread.reader.look(main, Look::To(all[100]));
    assert!(thread.reader.is_landing(main));
    assert_eq!(drawn(&thread), before);
    // The reader scrolls instead, and goes there no more.
    let shows = before.0[0];
    thread.reader.look(main, Look::Rows(shows..=shows));
    assert!(!thread.reader.is_landing(main));
    let before = drawn(&thread);
    thread.reader.look(main, Look::To(all[100]));
    assert_eq!(drawn(&thread), before);
    thread.serve();
    assert!(!thread.reader.is_landing(main));
    let (rows, starts, ends) = drawn(&thread);
    assert!(rows.contains(&all[99]) && rows.contains(&all[100]) && rows.contains(&all[101]), "{rows:?}");
    assert!(!starts && !ends);

    thread.reader.look(main, Look::To(BlockId::first(Place::at(0))));
    thread.serve();
    let (rows, starts, _) = drawn(&thread);
    assert_eq!((rows[0], starts), (all[0], true));

    // It wants the end again before the page it went to comes.
    thread.reader.look(main, Look::To(all[100]));
    let question = thread.reader.ask().unwrap();
    let answer = thread.answer(&question);
    assert!(thread.reader.look(main, Look::End));
    assert!(thread.reader.take(answer).is_none());
    let (rows, _, ends) = drawn(&thread);
    assert_eq!((rows.last(), ends), (all.last(), true));
}

/// A window that was opened anew still draws the rows it did, and scrolls in
/// them before any is here: it reads the page they are on, and none between
/// that and the live end.
#[test]
fn a_window_that_scrolls_in_rows_not_here_yet_is_given_those() {
    let main = &Subject::Main;
    let mut thread = Thread::of(200, 1);
    let all: Vec<_> = thread.history.reload().unwrap().view().main().transcript().blocks().iter().map(|row| row.id).collect();
    thread.serve();
    thread.reader.look(main, Look::Rows(all[100]..=all[102]));
    assert!(thread.reader.drawn(main).is_none(), "what it drew stands");
    let question = thread.reader.ask().unwrap();
    let answer = thread.answer(&question);
    thread.reader.take(answer).unwrap();
    let drawn: Vec<_> = thread.reader.drawn(main).unwrap().rows().map(|row| row.id).collect();
    assert!(drawn.contains(&all[100]), "{drawn:?}");
    thread.serve();
    assert!(thread.names(main).len() < 20);
}

/// A window that goes on scrolling in them before the answer comes asks one
/// question after another, and has what it scrolled to in the end.
#[test]
fn a_window_that_scrolls_on_before_the_answer_waits_for_it() {
    let main = &Subject::Main;
    let mut thread = Thread::of(200, 1);
    let all: Vec<_> = thread.history.reload().unwrap().view().main().transcript().blocks().iter().map(|row| row.id).collect();
    thread.serve();
    thread.reader.look(main, Look::Rows(all[100]..=all[102]));
    let question = thread.reader.ask().unwrap();
    for at in (40..100).rev() {
        thread.reader.look(main, Look::Rows(all[at]..=all[at + 2]));
        assert!(thread.reader.ask().is_none(), "at {at} it asks while an answer is on its way");
    }
    let answer = thread.answer(&question);
    assert!(thread.reader.take(answer).is_some());
    thread.serve();
    let drawn: Vec<_> = thread.reader.drawn(main).unwrap().rows().map(|row| row.id).collect();
    assert!(drawn.contains(&all[40]), "{drawn:?}");
    thread.reloads();
}

/// A call of long ago ends while the window looks elsewhere: its row is right
/// once the window goes there.
#[test]
fn a_row_that_changes_far_from_the_window_is_as_it_is_now_when_it_goes_there() {
    let main = &Subject::Main;
    let _still = ThreadFixture::install(chrono::Local::now());
    let mut thread = Thread::of(1, 1);
    thread.hear(started("long ago"));
    for turn in 1..20 {
        thread.hear(Input::Prompt(format!("ask {turn}")));
        thread.hear(says("answer", turn));
    }
    let live = Live::of(&thread.whole, thread.writer.end());
    thread.reader = Reader::open(thread.history.opening(Some(live)).unwrap()).drawing(1);
    thread.to_the_start();
    thread.reader.look(main, Look::End);
    thread.serve();
    thread.hear(settled("long ago"));
    assert!(thread.reader.ask().is_none(), "it holds that call itself");
    thread.to_the_start();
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
            200 => drop(thread.reader.look(&Subject::Main, Look::End)),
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
    let looks = thread.to_the_start();
    assert!(looks > 3, "{looks} looks");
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
    thread.to_the_start();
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

/// A turn of a few rows that each say a megabyte: what it holds of them is
/// enough at some time, and it asks for no more.
#[test]
fn rows_as_long_as_books_are_not_asked_for_again_and_again() {
    let mut thread = Thread::of(1, 256 * 1024);
    thread.reader.draw(DRAWN, 2 * 1024 * 1024);
    thread.hear(Input::Prompt("say a lot".into()));
    for at in 0..6 {
        thread.hear(Input::Event(SessionEvent::TextDelta { text: format!("{}\n\n", "w".repeat(1 << 20)) }));
        thread.hear(started(&format!("call-{at}")));
        thread.hear(settled(&format!("call-{at}")));
        serves_in_time(&mut thread);
    }
    let outcome = ferrite_core::TurnOutcome::Error("no".into());
    thread.hear(Input::Event(SessionEvent::TurnEnded { outcome, cost_usd: None }));
    serves_in_time(&mut thread);
}

fn serves_in_time(thread: &mut Thread) {
    for _ in 0..20 {
        let Some(question) = thread.reader.ask() else { return };
        let answer = thread.answer(&question);
        thread.reader.take(answer).expect("it came in its turn");
    }
    panic!("it asks for ever");
}

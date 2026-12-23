//! What a `Reader` asks, what `LogPages` answers, and what becomes of an
//! answer that comes at another time than it was asked for.

use std::time::Duration;

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentKey, ExecutionEvent, Reader,
    Subject,
};
use ferrite_core::provider::Provider;
use ferrite_core::transcript::{BlockId, Body, Input};
use ferrite_core::{SessionEvent, ThreadId};

use super::lived::as_heard;
use super::{Cuts, LogPages};
use crate::store::compat_tests::scratch;
use crate::store::{Store, ThreadWriter};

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
        let mut history = store.log_pages_cut(id, &writer, cuts).unwrap();
        let reader = Reader::open(history.opening().unwrap());
        let mut thread = Self {
            store,
            id,
            writer,
            whole,
            history,
            reader,
        };
        thread.take(ActivityInput::Connect { generation: 1 });
        thread
    }

    fn take(&mut self, input: ActivityInput) {
        let applied = self.whole.apply(input.clone());
        let (place, written) = self.writer.log(&input, &applied);
        written.unwrap();
        self.reader.hear(place, input);
    }

    fn hear(&mut self, input: Input) {
        self.take(as_heard(input));
    }

    fn serve(&mut self) {
        self.history.serve(&mut self.reader).unwrap();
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

fn agent() -> Subject {
    Subject::Subagent(AgentKey::new(Provider::Claude, "root", "agent"))
}

fn agent_says(text: &str) -> Input {
    let Subject::Subagent(key) = agent() else {
        unreachable!()
    };
    Input::Event(SessionEvent::Activity(ActivityEvent::Content {
        key,
        id: Some("words".into()),
        event: ExecutionEvent::TextDelta { text: text.into() },
    }))
}

#[test]
fn a_scroll_back_while_an_answer_is_on_its_way_is_answered_after_it() {
    let mut thread = Thread::of(20, 1);
    thread.hear(says("live", 0));
    let question = thread.reader.ask().expect("it heard a line");
    let answer = thread.history.answer(&question).unwrap();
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
    let old = thread.history.answer(&question).unwrap();
    thread.reader.hide(&agent());
    thread.reader.show(&agent());
    let question = thread.reader.ask().expect("a question of its own");
    let new = thread.history.answer(&question).unwrap();
    assert!(thread.reader.take(old).is_none());
    assert_eq!(thread.says(&agent()), [""; 0]);
    assert!(thread.reader.take(new.clone()).is_some());
    assert_eq!(thread.says(&agent()), ["part"]);
    assert!(thread.reader.take(new).is_none(), "it came twice");
    assert_eq!(thread.says(&agent()), ["part"]);
}

#[test]
fn a_busy_subagent_shows_on_the_first_answer() {
    let mut thread = Thread::of(1, 1);
    thread.hear(agent_says("one "));
    thread.writer.flush().unwrap();
    thread.hear(agent_says("two "));
    thread.hear(agent_says("three"));
    let on_disk = std::fs::read_to_string(thread.store.log_path(thread.id)).unwrap();
    assert!(!on_disk.contains("three"), "still with the writer");
    thread.reader.show(&agent());
    let question = thread.reader.ask().unwrap();
    let answer = thread.history.answer(&question).unwrap();
    assert!(thread.reader.take(answer).is_some());
    assert_eq!(thread.says(&agent()), ["one two three"]);
    thread.hear(agent_says(", four"));
    assert_eq!(thread.says(&agent()), ["one two three, four"]);
}

#[test]
fn a_newest_page_that_grows_long_keeps_the_rows_above_a_viewport_in_it() {
    let mut thread = Thread::of(1, 1);
    thread.reader.grow_to(4);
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

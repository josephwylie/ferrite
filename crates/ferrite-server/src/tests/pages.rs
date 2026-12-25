//! A window that reads a Thread by its pages, over a real link: whatever the
//! Thread heard meanwhile, and whatever became of the link, it shows the last
//! rows of one replay of the whole log (ADR 0061).

use super::*;
use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityLimits, AgentInfo, AgentKey, ExecutionEvent, Look, Subject,
    TranscriptCoverage, DRAWN,
};
use ferrite_core::disk::slow;
use ferrite_core::thread_log::SCHEMA_VERSION;
use ferrite_core::{ToolResult, TurnOutcome};

/// What a long Subagent says far from its end, and last.
const FAR_BACK: &str = "text 100.";
const LAST: &str = "text 999.";

struct Scene {
    harness: Harness,
    window: Window,
    thread: ThreadId,
    provider: doorbell::Sender<SessionEvent>,
}

impl Scene {
    fn new(name: &str) -> Self {
        let harness = start(name);
        let mut window = attach(&harness.address);
        let (thread, provider) = open(&mut window, &harness);
        Self { harness, window, thread, provider }
    }

    /// `calls` of a tool, each with 8 KB of output and a word after it: a
    /// newest page holds fewer of these rows than a window draws.
    fn works(&self, calls: std::ops::Range<usize>) {
        for call in calls {
            let id = format!("call-{call}");
            let (name, input) = ("Bash".into(), serde_json::json!({ "command": "ls" }));
            self.says(SessionEvent::ToolStarted { id: id.clone(), name, input });
            let (output, result) = (format!("{call} ").repeat(2_000), ToolResult::Opaque);
            self.says(SessionEvent::ToolCompleted { id, output, is_error: false, result });
            self.says(text(&format!("after {call}\n\n")));
        }
    }

    /// A turn of as many calls, which its log has by now.
    fn worked(&mut self, calls: usize) {
        self.works(0..calls);
        self.says(turn_ended());
        let thread = self.thread;
        self.window.until(|window| window.digest(thread).is_some_and(|digest| digest.outcome.is_some()));
    }

    fn says(&self, event: SessionEvent) {
        self.provider.send(event).unwrap();
    }

    fn child(&self, event: ExecutionEvent) {
        let id = Some(format!("{event:?}"));
        self.says(SessionEvent::Activity(ActivityEvent::Content { key: child(), id, event }));
    }

    /// A window that read a long Subagent back from `LAST` to `FAR_BACK`.
    fn read_far_back(name: &str) -> (Self, Subject) {
        let mut scene = Self::new(name);
        let mut info = AgentInfo::new(child());
        info.parent = Some(Subject::Main);
        info.coverage = TranscriptCoverage::Live;
        scene.says(SessionEvent::Activity(ActivityEvent::Discovered(info)));
        let subject = Subject::Subagent(child());
        let thread = scene.thread;
        for said in 0..10 * DRAWN {
            scene.child(ExecutionEvent::Text { text: format!("text {said}.\n\n") });
        }
        scene.window.watch(thread);
        scene.window.until(|window| {
            let view = window.mirrors.view(thread);
            view.is_some_and(|view| view.activity().subject(&subject).is_some())
        });
        scene.window.mirrors.show(thread, &subject);
        scene.window.say();
        scene.window.until(|window| heard(window, thread, &subject, LAST));
        while !heard(&scene.window, thread, &subject, FAR_BACK) {
            let first = |window: &Window| {
                let view = window.mirrors.view(thread).unwrap();
                let drawn = view.drawn(&subject).unwrap();
                let id = drawn.rows().next().unwrap().id;
                id
            };
            let was = first(&scene.window);
            scene.window.mirrors.look(thread, &subject, Look::Rows(was..=was));
            scene.window.say();
            scene.window.until(|window| first(window) != was);
        }
        assert!(!heard(&scene.window, thread, &subject, LAST));
        (scene, subject)
    }

    /// End the turn, and hold what the window shows of `subject` to a replay.
    fn shows_the_log(mut self, subject: &Subject) -> Window {
        self.says(text("THE END\n\n"));
        self.says(turn_ended());
        let thread = self.thread;
        self.window.until(|window| {
            let main = rows(window, thread, &Subject::Main);
            let ended = main.last_chunk().is_some_and(|[words, end]| {
                words.contains("THE END") && end.starts_with("TurnEnd(")
            });
            let drawn = window.mirrors.view(thread).unwrap().drawn(subject).unwrap();
            ended && (drawn.starts || drawn.rows().count() >= 2 * DRAWN)
        });
        let store = Store::open(self.harness.dir.join("threads")).unwrap();
        store.settle_all();
        let mut whole = Activity::new(ActivityLimits::NONE);
        for input in store.load(thread).unwrap().activity_inputs() {
            whole.apply(input);
        }
        let whole = whole.view().subject(subject).unwrap().transcript().blocks();
        let shown = rows(&self.window, thread, subject);
        let from = whole.len() - shown.len();
        let whole: Vec<_> = whole[from..].iter().map(|row| format!("{:?}", row.body)).collect();
        assert_eq!(shown, whole);
        self.window
    }
}

fn turn_ended() -> SessionEvent {
    SessionEvent::TurnEnded { outcome: TurnOutcome::Completed, cost_usd: None }
}

fn child() -> AgentKey {
    AgentKey::new(Provider::Claude, "root", "child")
}

fn rows(window: &Window, thread: ThreadId, subject: &Subject) -> Vec<String> {
    let view = window.mirrors.view(thread).unwrap();
    let drawn = view.drawn(subject).unwrap_or_default();
    drawn.rows().map(|row| format!("{:?}", row.body)).collect()
}

fn heard(window: &Window, thread: ThreadId, subject: &Subject, words: &str) -> bool {
    rows(window, thread, subject).iter().any(|row| row.contains(words))
}

/// Its newest page has fewer rows than it draws, so it asks for the page
/// before, and goes on hearing while that is read.
#[test]
fn an_older_page_comes_while_lines_do() {
    let mut scene = Scene::new("page-older");
    scene.worked(300);
    scene.window.watch(scene.thread);
    let thread = scene.thread;
    scene.window.until(|window| window.openings == 1);
    assert!(rows(&scene.window, thread, &Subject::Main).len() < 2 * DRAWN, "it has to ask");
    scene.works(300..310);
    let window = scene.shows_the_log(&Subject::Main);
    assert!(window.answers > 0, "a page came");
    assert_eq!(window.openings, 1);
}

/// What a Thread says while its opening is made waits behind that, and the
/// words of one paragraph go as one message that keeps each line's place.
#[test]
fn deltas_sent_as_one_are_the_lines_they_were() {
    let mut scene = Scene::new("page-joined");
    scene.worked(300);
    scene.window.watch(scene.thread);
    for word in 0..1_000 {
        scene.says(text(&format!("word {word} ")));
        if word % 10 == 9 {
            scene.says(text("\n\n"));
        }
    }
    let window = scene.shows_the_log(&Subject::Main);
    assert!(window.joined > 0, "no message said more than one line");
    assert_eq!(window.openings, 1);
}

/// The link goes while the page it asked for is read: on the next one it goes
/// on from the line it had, and asks again.
#[test]
fn a_link_lost_before_an_answer_goes_on_where_it_was() {
    let mut scene = Scene::new("page-reconnect");
    scene.worked(300);
    scene.window.watch(scene.thread);
    scene.window.until(|window| window.openings == 1);
    assert_eq!(scene.window.answers, 0, "it asked and left");
    let left = std::mem::replace(&mut scene.window, attach(&scene.harness.address));
    scene.works(300..310);
    scene.window.go_on(left);
    let window = scene.shows_the_log(&Subject::Main);
    assert_eq!(window.openings, 0, "the lines it missed came from the ring");
    assert!(window.answers > 0);
}

/// A line that never came leaves no hole: the window is opened again.
#[test]
fn a_line_that_is_lost_opens_the_thread_again() {
    let mut scene = Scene::new("page-lost");
    scene.says(text("BEFORE\n\n"));
    scene.window.watch(scene.thread);
    let thread = scene.thread;
    scene.window.until(|window| heard(window, thread, &Subject::Main, "BEFORE"));
    scene.window.loses = true;
    scene.says(text("THE LOST LINE\n\n"));
    scene.window.until(|window| !window.loses);
    let window = scene.shows_the_log(&Subject::Main);
    assert_eq!(window.openings, 2);
    assert!(heard(&window, thread, &Subject::Main, "THE LOST LINE"));
}

/// A Thread the window stops watching while its opening crosses shows nothing,
/// and one that closes then stays closed. Asked for again it opens.
#[test]
fn an_opening_that_crosses_a_window_that_left_shows_nothing() {
    let mut scene = Scene::new("page-left");
    scene.worked(1);
    let thread = scene.thread;
    scene.window.watch(thread);
    scene.window.mirrors.watch_only(&[]);
    scene.window.command(1, Op::Composing { thread, unsent: false });
    let view = scene.window.mirrors.view(thread).unwrap();
    assert!(!view.history_loaded() && view.drawn(&Subject::Main).unwrap().rows().next().is_none());

    scene.window.watch(thread);
    scene.window.command(2, Op::Park { thread });
    scene.window.until(|window| window.mirrors.view(thread).is_none());
    scene.window.command(3, Op::Revive { thread });
    scene.window.watch(thread);
    scene.window.until(|window| heard(window, thread, &Subject::Main, "after 0"));
}

/// A page asked for while the log's last line is not on disk waits for that,
/// as an opening does: it could say what the disk then refuses.
#[test]
fn a_page_waits_for_what_is_not_saved_yet() {
    const PROMPT: &str = "0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12";
    let mut scene = Scene::new("page-unsaved");
    let thread = scene.thread;
    scene.worked(300);
    let sent = Op::Send { thread, text: "not this".into(), prompt_id: Some(PROMPT.into()) };
    scene.window.command(1, sent);
    scene.says(turn_ended());

    let mut late = attach(&scene.harness.address);
    late.watched.push(thread);
    late.mirrors.watch_only(&late.watched);
    late.say();
    while late.openings == 0 {
        let message = late.client.messages.recv_timeout(PATIENCE).unwrap();
        late.receive(message);
    }
    // Its question is made and not sent. A cut is written meanwhile.
    let delay = Duration::from_secs(2);
    slow::delay(delay);
    let cut = Op::Rewind { thread, prompt: PROMPT.into(), files: false, edit: false };
    scene.window.command(2, cut);
    let asked = Instant::now();
    late.say();
    late.until(|window| window.answers > 0);
    assert!(asked.elapsed() > delay / 2, "it was answered after {:?}", asked.elapsed());
    slow::delay(Duration::ZERO);
}

/// A Subagent is read from its own newest page once it shows, and goes on
/// from there.
#[test]
fn a_subagent_shows_while_it_talks() {
    let mut scene = Scene::new("page-subagent");
    let mut info = AgentInfo::new(child());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    scene.says(SessionEvent::Activity(ActivityEvent::Discovered(info)));
    let subject = Subject::Subagent(child());
    let thread = scene.thread;
    let words = |from: usize| format!("{from} {}\n\n", "words ".repeat(1_000));
    scene.window.watch(thread);
    for said in 0..50 {
        scene.child(ExecutionEvent::Text { text: words(said) });
    }
    scene.window.until(|window| {
        let view = window.mirrors.view(thread);
        view.is_some_and(|view| view.activity().subject(&subject).is_some())
    });
    assert!(rows(&scene.window, thread, &subject).is_empty(), "nobody shows it");
    scene.window.mirrors.show(thread, &subject);
    scene.window.say();
    for said in 50..100 {
        scene.child(ExecutionEvent::Text { text: words(said) });
    }
    scene.window.until(|window| heard(window, thread, &subject, "99 words"));
    let window = scene.shows_the_log(&subject);
    assert!(heard(&window, thread, &subject, "0 words"));
}

/// A Thread left and shown again shows its Subagent where the window read it
/// last, not at its end.
#[test]
fn a_subagent_read_far_back_shows_there_again() {
    let (mut scene, subject) = Scene::read_far_back("page-subagent-again");
    let thread = scene.thread;
    scene.window.unwatch();
    scene.window.watch(thread);
    scene.window.until(|window| window.openings == 2);
    scene.window.until(|window| heard(window, thread, &subject, FAR_BACK));
    assert!(!heard(&scene.window, thread, &subject, LAST));
}

/// A Server that was started again is on a boot of its own, and opens its
/// Threads one by one while windows attach. The rows have the names they had,
/// so the window reads on where it was.
#[test]
fn a_server_started_again_leaves_the_window_where_it_read() {
    let (mut scene, subject) = Scene::read_far_back("page-another-boot");
    let thread = scene.thread;
    let mut left = std::mem::replace(&mut scene.window, attach(&scene.harness.address));
    scene.window.boot_id = "another boot".into();
    scene.window.command(1, Op::Park { thread });
    // It watches no Thread that is not open.
    left.watched.clear();
    scene.window.go_on(left);
    scene.window.command(2, Op::Revive { thread });
    scene.window.until(|window| window.mirrors.view(thread).is_some());
    scene.window.watch(thread);
    scene.window.until(|window| window.openings == 1);
    scene.window.until(|window| heard(window, thread, &subject, FAR_BACK));
    assert!(!heard(&scene.window, thread, &subject, LAST));
}

/// What began when, and how long it took, is what the Server says, by a
/// window that watched it and one that came later on a computer whose clock is
/// an hour from this one's.
#[test]
fn times_are_the_servers_whatever_a_windows_clock_says() {
    use ferrite_core::activity::ToolTiming;
    let mut scene = Scene::new("page-clocks");
    scene.window.watch(scene.thread);
    let start = |id: &str| SessionEvent::ToolStarted {
        id: id.into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "ls" }),
    };
    scene.says(start("done"));
    std::thread::sleep(Duration::from_millis(30));
    let (output, result) = ("ok".into(), ToolResult::Opaque);
    scene.says(SessionEvent::ToolCompleted { id: "done".into(), output, is_error: false, result });
    scene.says(start("runs"));

    let mut later = attach(&scene.harness.address);
    later.boot += Duration::from_secs(3600);
    let thread = scene.thread;
    let times = |window: &mut Window| {
        window.until(|window| rows(window, thread, &Subject::Main).len() == 2);
        let view = window.mirrors.view(thread).unwrap();
        ["done", "runs"].map(|call| match view.timing(&Subject::Main, call) {
            Some(ToolTiming::Done(took)) => took.as_millis(),
            Some(ToolTiming::Running(since)) => since.duration_since(window.boot).as_millis(),
            None => panic!("{call} was not measured"),
        })
    };
    let watched = times(&mut scene.window);
    later.watch(thread);
    assert_eq!(times(&mut later), watched);
    assert!((20..5_000).contains(&watched[0]), "{watched:?}");
}

/// What a call of a Subagent would change is known while no Pane shows its
/// rows, for the card that asks to allow it.
#[test]
fn a_call_that_runs_is_known_on_a_page_that_does_not_show() {
    let mut scene = Scene::new("page-gated");
    let mut info = AgentInfo::new(child());
    info.parent = Some(Subject::Main);
    info.coverage = TranscriptCoverage::Live;
    scene.says(SessionEvent::Activity(ActivityEvent::Discovered(info)));
    let edits = |scene: &Scene, call: &str| {
        let (id, name, input) = (call.to_string(), "Edit".into(), serde_json::json!({}));
        scene.child(ExecutionEvent::ToolStarted { id, name, input });
        let edits = vec![ferrite_core::FileEdit { path: format!("{call}.rs"), hunks: Vec::new() }];
        scene.child(ExecutionEvent::FileChanges { id: call.into(), edits });
    };
    let subject = Subject::Subagent(child());
    let thread = scene.thread;
    let asks = |window: &Window, call: &str| {
        let view = window.mirrors.view(thread);
        let subject = view.and_then(|view| view.activity().subject(&subject));
        let call = subject.and_then(|subject| subject.transcript().call(|id| id == call));
        call.is_some_and(|call| !call.diffs.is_empty())
    };
    edits(&scene, "before");
    scene.window.watch(thread);
    scene.window.until(|window| asks(window, "before"));
    edits(&scene, "after");
    scene.window.until(|window| asks(window, "after"));
    assert!(rows(&scene.window, thread, &subject).is_empty(), "nobody shows it");
}

/// A line that cannot be read hides what is above it, and the window knows.
#[test]
fn a_damaged_log_says_that_its_history_is_not_all_here() {
    let mut scene = Scene::new("page-damaged");
    scene.worked(300);
    scene.window.watch(scene.thread);
    let thread = scene.thread;
    scene.window.until(|window| window.answers > 0);
    let store = Store::open(scene.harness.dir.join("threads")).unwrap();
    store.settle_all();
    // Its second half goes, under an index that knew all of it.
    let log = store.dir().join(thread.to_string()).join("log.jsonl");
    let whole = std::fs::metadata(&log).unwrap().len();
    std::fs::OpenOptions::new().write(true).open(&log).unwrap().set_len(whole / 2).unwrap();
    let mut window = attach(&scene.harness.address);
    window.watch(thread);
    window.until(|window| window.mirrors.view(thread).is_some_and(|view| view.history_unread().is_some()));
}

/// A window that writes a Thread's history another way is let go before it is
/// shown anything; what only sends commands is not.
#[test]
fn a_window_of_another_version_is_refused_before_it_sees_anything() {
    let harness = start("page-version");
    let says = |history, capabilities| {
        let client = Peer { name: "ferrite".into(), version: "0".into() };
        let hello = ClientMessage::Hello { generation: 1, client, capabilities, history };
        Client::attach(&harness.address, hello)
    };
    // The second counted each place from the start of the log's file, and the
    // third asks for older pages otherwise.
    let others = [(0, 1), (1, SCHEMA_VERSION), (2, SCHEMA_VERSION)];
    let others = others.map(|(pages, log)| Some(serde_json::from_value(serde_json::json!({ "pages": pages, "log": log })).unwrap()));
    for history in [None].into_iter().chain(others) {
        let refused = says(history, vec![Capability::ParkedThreads]).err().expect("it is let go");
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        assert!(refused.to_string().contains("different versions"), "{refused}");
    }
    assert!(says(None, Vec::new()).is_ok());
    assert!(says(Some(HistoryShape::OURS), vec![Capability::ParkedThreads]).is_ok());
}

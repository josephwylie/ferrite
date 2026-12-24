//! A Thread reads the same once it is reloaded from its log as it did live.

use super::*;
use crate::thread_log::LogRecord;
use crate::transcript::{Body, ToolState};

/// A Thread heard live, and the log it leaves.
struct Lived {
    live: Activity,
    log: Vec<LogRecord>,
}

impl Lived {
    fn new() -> Self {
        Self::keeping(ActivityLimits::default())
    }

    fn keeping(limits: ActivityLimits) -> Self {
        let mut live = Activity::new(limits);
        live.apply(ActivityInput::connect(1));
        Self {
            live,
            log: Vec::new(),
        }
    }

    fn hear(&mut self, input: Input) {
        let at = Instant::now();
        let line = LogRecord::of(&input, None).expect("a line of a log");
        let told = match input {
            Input::Event(SessionEvent::Activity(event)) => {
                self.live.apply(ActivityInput::Observe {
                    generation: 1,
                    event,
                    at,
                })
            }
            input => self.live.apply(ActivityInput::Main { input, at }),
        };
        if !told.rejected {
            self.log.push(line);
        }
    }

    fn event(&mut self, event: SessionEvent) {
        self.hear(Input::Event(event));
    }

    fn activity(&mut self, event: ActivityEvent) {
        self.event(SessionEvent::Activity(event));
    }

    fn says(&mut self, key: &AgentKey, event: ExecutionEvent) {
        self.activity(ActivityEvent::Content {
            key: key.clone(),
            id: None,
            event,
        });
    }

    fn stands(&mut self, key: &AgentKey, state: AgentStatus) {
        self.activity(ActivityEvent::Status {
            key: key.clone(),
            state,
        });
    }

    fn joins(&mut self, from: &AgentKey, to: &AgentKey) {
        self.activity(ActivityEvent::Alias {
            from: from.clone(),
            to: to.clone(),
        });
    }

    /// Its rows were let go, and it is opened: they come back off the log, as
    /// `store::activity::project_agent` reads them.
    fn opens(&mut self, key: &AgentKey) {
        let subject = Subject::Subagent(key.clone());
        self.live.apply(ActivityInput::Retain(subject));
        for line in &self.log {
            let Some(Input::Event(SessionEvent::Activity(event))) = line.input() else {
                continue;
            };
            let event = match event {
                ActivityEvent::Content { event, .. } => event,
                ActivityEvent::Status { state, .. } => match state.turn_outcome() {
                    Some(outcome) => ExecutionEvent::TurnEnded { outcome, cost_usd: None },
                    None => continue,
                },
                _ => continue,
            };
            self.live.apply(ActivityInput::ReplayEvent(ActivityEvent::HistoryContent {
                key: key.clone(),
                id: None,
                event,
            }));
        }
    }

    /// The Thread in a window that attaches now: its log, then a `Connect`
    /// and what runs, each as it crosses the wire (`Engine::history`).
    fn attached(&self) -> Self {
        use crate::protocol::{incoming, outgoing, Outgoing};
        let mut live = self.reloaded();
        let now = self.live.view().now(Instant::now());
        for input in [ActivityInput::connect(1)].into_iter().chain(now) {
            let Outgoing::Input(wire) = outgoing(&input, None) else {
                panic!("{input:?} crosses as an input");
            };
            live.apply(incoming(&wire, 1, Instant::now()).unwrap());
        }
        Self { live, log: self.log.clone() }
    }

    fn reloaded(&self) -> Activity {
        let mut reloaded = Activity::new(self.live.limits);
        for line in &self.log {
            reloaded.apply(ActivityInput::Replay(line.input().unwrap()));
        }
        reloaded
    }

    /// What `subject` shows, live and reloaded alike.
    #[track_caller]
    fn rows(&self, subject: &Subject) -> Vec<(Body, bool)> {
        let [live, reloaded] = [&self.live, &self.reloaded()].map(|activity| -> Vec<_> {
            let subject = activity.view().subject(subject).expect("a known Subject");
            let blocks = subject.transcript().blocks().iter();
            blocks.map(|block| (block.body.clone(), block.steer)).collect()
        });
        assert_eq!(reloaded, live, "reloaded, then live");
        live
    }

    /// Each prompt `subject` shows, and whether it joined a running turn.
    #[track_caller]
    fn prompts(&self, subject: &Subject) -> Vec<(String, bool)> {
        let rows = self.rows(subject).into_iter();
        rows.filter_map(|(body, steer)| match body {
            Body::Prompt(text) => Some((text, steer)),
            _ => None,
        })
        .collect()
    }

    /// How the call `call` starts stands, and what it printed.
    #[track_caller]
    fn call(&self, subject: &Subject) -> (ToolState, Option<String>) {
        let rows = self.rows(subject).into_iter();
        let mut calls = rows.filter_map(|(body, _)| match body {
            Body::Tool(tool) => Some((tool.state, tool.output.map(|output| output.text))),
            _ => None,
        });
        calls.next().expect("a call's row")
    }
}

fn agent(id: &str) -> AgentKey {
    AgentKey::new(Provider::Claude, "root", id)
}

fn introduced(key: &AgentKey) -> ActivityEvent {
    ActivityEvent::Discovered(AgentInfo {
        parent: Some(Subject::Main),
        description: Some("build it".into()),
        ..AgentInfo::new(key.clone())
    })
}

fn prompt(text: &str) -> ExecutionEvent {
    ExecutionEvent::Prompt { text: text.into() }
}

fn call() -> ExecutionEvent {
    ExecutionEvent::ToolStarted {
        id: "call".into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "make" }),
    }
}

fn prints(text: &str) -> ExecutionEvent {
    ExecutionEvent::ToolOutputDelta {
        id: "call".into(),
        text: text.into(),
    }
}

/// What Main says under the item `id`.
fn says(id: &str, event: ExecutionEvent) -> SessionEvent {
    let id = Some(id.into());
    SessionEvent::Activity(ActivityEvent::MainContent { id, event })
}

fn background_end() -> ActivityEvent {
    ActivityEvent::BackgroundTurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    }
}

fn stamp() -> Input {
    Input::CompletionObservation {
        elapsed_ms: 5_000,
        completed_at: "2026-12-23T09:05:00+00:00".into(),
        input_tokens: None,
        output_tokens: None,
        account: None,
    }
}

fn asked(prompts: &[(&str, bool)]) -> Vec<(String, bool)> {
    let prompts = prompts.iter();
    prompts.map(|(text, steer)| (text.to_string(), *steer)).collect()
}

/// The Session crashed in the middle of Main's turn and a Subagent's. What
/// each is told next begins a new turn: nothing is left for it to steer.
#[test]
fn a_prompt_after_a_crash_begins_a_turn() {
    let (mut thread, a) = (Lived::new(), agent("a"));
    let subject = Subject::Subagent(a.clone());
    thread.hear(Input::Prompt("build it".into()));
    thread.activity(introduced(&a));
    thread.says(&a, prompt("compile"));
    thread.says(&a, call());
    thread.event(SessionEvent::Closed {
        reason: "the agent exited".into(),
    });
    assert_eq!(thread.call(&subject).0, ToolState::Unavailable);

    thread.live.apply(ActivityInput::connect(1));
    thread.hear(Input::Prompt("go on".into()));
    thread.says(&a, prompt("again"));
    assert_eq!(
        thread.prompts(&Subject::Main),
        asked(&[("build it", false), ("go on", false)])
    );
    assert_eq!(
        thread.prompts(&subject),
        asked(&[("compile", false), ("again", false)])
    );
}

/// The agent works on its own when the operator's prompt goes out. That
/// work's end is not the end of the operator's turn, which runs on: its call
/// prints on, a second prompt steers it, and a reload before its end says it
/// was interrupted.
#[test]
fn a_background_turn_that_ends_leaves_the_operators_turn_running() {
    let mut thread = Lived::new();
    let words = |text: &str| ExecutionEvent::Text { text: text.into() };
    thread.event(says("woken", words("the build is done")));
    thread.hear(Input::Prompt("run the tests".into()));
    thread.event(says("call", call()));
    thread.activity(background_end());
    thread.hear(stamp());

    let mut reopened = thread.reloaded();
    reopened.apply(ActivityInput::Main {
        input: Input::Revived,
        at: Instant::now(),
    });
    let last = reopened.main.transcript.blocks().last().unwrap();
    assert!(
        matches!(&last.body, Body::TurnEnd(end) if end.outcome == TurnOutcome::Interrupted),
        "{:?}",
        last.body
    );
    assert!(!reopened.view().main_operator_turn());

    thread.event(says("prints", prints("1 passed\n")));
    let running = (ToolState::Running, Some("1 passed\n".into()));
    assert_eq!(thread.call(&Subject::Main), running);
    thread.hear(Input::Prompt("only the slow ones".into()));
    let prompts = asked(&[("run the tests", false), ("only the slow ones", true)]);
    assert_eq!(thread.prompts(&Subject::Main), prompts);

    // Drawn again from its records it reads the same.
    let shown = thread.rows(&Subject::Main);
    thread.event(says("unsaid", words("never mind")));
    let ids = vec!["unsaid".into()];
    thread.event(says("retract", ExecutionEvent::Retract { ids }));
    assert_eq!(thread.rows(&Subject::Main), shown);
}

/// Word that something ended, of a Subagent nothing introduced, shows no
/// Subagent. One that is introduced later starts with nothing said of it.
#[test]
fn a_status_alone_introduces_no_subagent() {
    let (mut thread, a) = (Lived::new(), agent("a"));
    let known = |thread: &Lived| {
        [&thread.live, &thread.reloaded()].map(|activity| activity.view().invocations().count())
    };
    thread.stands(&a, AgentStatus::Failed);
    assert_eq!(known(&thread), [0, 0]);

    thread.activity(introduced(&a));
    assert_eq!(known(&thread), [1, 1]);
    assert_eq!(thread.rows(&Subject::Subagent(a)), []);
}

/// Three names of one Subagent join, two at a time. The second join changes
/// nothing the first one settled, and loses nothing printed since.
#[test]
fn a_second_join_leaves_what_the_first_did() {
    let [a, b, c] = ["a", "b", "c"].map(agent);
    let subject = Subject::Subagent(a.clone());
    let begun = || {
        let mut thread = Lived::new();
        for key in [&a, &b, &c] {
            thread.activity(introduced(key));
        }
        thread.says(&a, prompt("build it"));
        thread.says(&a, call());
        thread.stands(&c, AgentStatus::Idle);
        thread
    };

    let mut stopped = begun();
    stopped.stands(&b, AgentStatus::Interrupted);
    stopped.joins(&b, &a);
    assert_eq!(stopped.call(&subject).0, ToolState::Stopped);
    stopped.joins(&c, &a);
    assert_eq!(stopped.call(&subject).0, ToolState::Stopped);

    let mut printing = begun();
    printing.joins(&b, &a);
    printing.says(&a, prints("compiling\n"));
    let printed = Some("compiling\n".to_string());
    assert_eq!(printing.call(&subject), (ToolState::Running, printed.clone()));
    printing.joins(&c, &a);
    assert_eq!(printing.call(&subject), (ToolState::Unavailable, printed));
}

/// Joined names stand as the one heard from last does, whichever of the two
/// the join keeps: a prompt into its running turn is a steer.
#[test]
fn a_prompt_after_a_join_steers_the_turn_that_runs() {
    let [a, b] = ["a", "b"].map(agent);
    for (from, to) in [(&a, &b), (&b, &a)] {
        let mut thread = Lived::new();
        thread.activity(introduced(&a));
        thread.activity(introduced(&b));
        thread.says(&a, prompt("build it"));
        // The other name's end is not the end of this turn.
        thread.stands(&b, AgentStatus::Idle);
        thread.says(&a, ExecutionEvent::TextDelta { text: "on it".into() });
        thread.joins(from, to);
        thread.says(to, prompt("quickly"));
        assert_eq!(
            thread.prompts(&Subject::Subagent(a.clone())),
            asked(&[("build it", false), ("quickly", true)]),
            "{from:?} is {to:?}"
        );
    }
}

/// A background turn's end stands between the operator's prompt and what its
/// turn says. The prompt falls away and the rest is drawn again: a second
/// prompt still steers the turn.
#[test]
fn a_prompt_steers_a_turn_whose_own_prompt_fell_away() {
    let mut thread = Lived::keeping(ActivityLimits {
        content_bytes_per_subject: 300,
        ..ActivityLimits::default()
    });
    thread.hear(Input::Prompt("a".repeat(200)));
    thread.activity(background_end());
    thread.hear(stamp());
    let text = "b".repeat(150);
    thread.event(says("words", ExecutionEvent::TextDelta { text }));
    let text = "c".repeat(150);
    thread.event(says("words", ExecutionEvent::TextSnapshot { text }));
    let rows = thread.rows(&Subject::Main);
    assert!(matches!(rows[0].0, Body::TurnEnd(_)), "{rows:?}");

    thread.hear(Input::Prompt("and".into()));
    assert_eq!(thread.prompts(&Subject::Main), asked(&[("and", true)]));
}

/// A Subagent whose rows were let go is opened. Resumed after it finished,
/// its next prompt begins a turn. While it still runs, that prompt steers it.
#[test]
fn a_prompt_to_an_opened_subagent_begins_a_turn_only_once_it_finished() {
    let a = agent("a");
    let subject = Subject::Subagent(a.clone());
    let begun = || {
        let mut thread = Lived::new();
        thread.activity(introduced(&a));
        thread.says(&a, prompt("compile"));
        thread.says(&a, ExecutionEvent::Text { text: "on it".into() });
        thread
    };
    let let_go = |thread: &mut Lived| {
        thread.live.apply(ActivityInput::Evict(subject.clone()));
    };

    for finished_first in [true, false] {
        let mut resumed = begun();
        if finished_first {
            resumed.stands(&a, AgentStatus::Idle);
            let_go(&mut resumed);
        } else {
            let_go(&mut resumed);
            resumed.stands(&a, AgentStatus::Idle);
        }
        resumed.opens(&a);
        resumed.stands(&a, AgentStatus::Working);
        resumed.says(&a, prompt("again"));
        assert_eq!(
            resumed.prompts(&subject),
            asked(&[("compile", false), ("again", false)]),
            "finished first: {finished_first}"
        );
    }

    let mut running = begun();
    let_go(&mut running);
    running.opens(&a);
    running.says(&a, prompt("quickly"));
    assert_eq!(
        running.prompts(&subject),
        asked(&[("compile", false), ("quickly", true)])
    );
}

/// A window attaches while the operator's turn and a Subagent's run. A
/// background turn that then ends leaves the operator's running there too,
/// and the next prompt to each is a steer.
#[test]
fn a_window_that_attaches_mid_turn_reads_as_the_others_do() {
    let (mut thread, a) = (Lived::new(), agent("a"));
    let words = |text: &str| ExecutionEvent::Text { text: text.into() };
    thread.hear(Input::Prompt("run the tests".into()));
    thread.event(says("words", words("on it")));
    thread.activity(introduced(&a));
    thread.says(&a, prompt("compile"));
    thread.stands(&a, AgentStatus::Working);

    for mut thread in [thread.attached(), thread] {
        thread.activity(background_end());
        assert!(thread.live.view().main_operator_turn());
        thread.hear(Input::Prompt("only the slow ones".into()));
        thread.says(&a, prompt("quickly"));
        assert_eq!(
            thread.prompts(&Subject::Main),
            asked(&[("run the tests", false), ("only the slow ones", true)])
        );
        assert_eq!(
            thread.prompts(&Subject::Subagent(a.clone())),
            asked(&[("compile", false), ("quickly", true)])
        );
        thread.event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        });
        assert!(!thread.live.view().main_operator_turn());
    }
}

fn delta(text: &str) -> ExecutionEvent {
    ExecutionEvent::TextDelta { text: text.into() }
}

/// What Main says, a row each, and its Markdown.
#[track_caller]
fn said(thread: &Lived) -> Vec<String> {
    thread.rows(&Subject::Main);
    let subject = thread.live.view().subject(&Subject::Main).unwrap();
    let blocks = subject.transcript().blocks().iter();
    blocks.filter_map(|block| block.markdown.clone()).collect()
}

/// The blank lines after a paragraph are its own until something else is said,
/// so a cut leaves it the row they land on. They never land on one before.
#[test]
fn blank_lines_go_to_the_paragraph_they_follow_and_no_other() {
    let mut thread = Lived::new();
    let unfinished = |thread: &Lived| {
        let main = thread.live.view().subject(&Subject::Main).unwrap();
        main.transcript().unfinished()
    };
    thread.event(says("one", delta("- Built.\n\n")));
    assert!(unfinished(&thread));
    thread.event(says("one", delta("\n")));
    assert_eq!(said(&thread), ["- Built.\n\n\n"]);
    thread.event(SessionEvent::ContentBoundary);
    assert!(!unfinished(&thread));
    thread.event(says("one", delta("\n\n")));
    assert_eq!(said(&thread), ["- Built.\n\n\n"]);
}

/// A line of no item between two is not what parts them, nor what joins them.
#[test]
fn what_a_call_leaves_between_two_items_does_not_join_them() {
    let mut thread = Lived::new();
    thread.event(says("one", delta("Built.")));
    thread.event(SessionEvent::FileChanges { id: "gone".into(), edits: Vec::new() });
    thread.event(says("two", delta("Tested.")));
    assert_eq!(said(&thread), ["Built.", "Tested."]);
}

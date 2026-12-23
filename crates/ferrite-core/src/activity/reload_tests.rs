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
        let mut live = Activity::default();
        live.apply(ActivityInput::Connect { generation: 1 });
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

    fn reloaded(&self) -> Activity {
        let mut reloaded = Activity::default();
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

    thread.live.apply(ActivityInput::Connect { generation: 1 });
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

//! What a Thread that is opened again knows of a log it reads the end of.

use super::compat_tests::scratch;
use super::*;
use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, AgentInfo, AgentKey, AgentStatus,
    ExecutionEvent, Reader, Subject,
};
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::progress::{
    BackgroundTask, Phase, PlanStep, PlanTask, ProgressEvent, StepStatus, TaskStatus,
};
use ferrite_core::TurnOutcome;

pub(crate) struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn text(&mut self, max: u64) -> String {
        let words = [
            "log", "mark", "base", "turn", "carry", "retain", "café", "naïve", "\n", "**bold**",
        ];
        (0..1 + self.below(max / 4))
            .map(|_| words[self.below(words.len() as u64) as usize])
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// A seeded long Thread written through the store: turns of text and
/// tools, usage cards, progress, model and session changes, child agents
/// with aliases, queued prompts, resets, parks and a provider switch.
pub(super) fn write_thread(store: &Store, seed: u64, turns: usize) -> ThreadId {
    let binding = WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    };
    let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
    let mut rng = Rng(seed);
    let mut children: Vec<AgentKey> = Vec::new();
    let mut session = 0;
    let event = |writer: &mut ThreadWriter, event: SessionEvent| {
        let duration = matches!(event, SessionEvent::ToolCompleted { .. })
            .then(|| std::time::Duration::from_millis(1234));
        writer.record_event(&event, duration);
    };
    event(
        &mut writer,
        SessionEvent::Init {
            session_id: "s-0".into(),
            model: "m-0".into(),
        },
    );
    let switch_at = seed.is_multiple_of(3).then_some(turns / 2);
    for turn in 0..turns {
        writer.record_prompt(&format!("turn {turn} {}", rng.text(40)));
        for step in 0..1 + rng.below(6) {
            let tool = format!("t-{turn}-{step}");
            match rng.below(16) {
                0..=3 => event(
                    &mut writer,
                    SessionEvent::TextDelta {
                        text: rng.text(400),
                    },
                ),
                4 => event(
                    &mut writer,
                    SessionEvent::ThinkingDelta {
                        text: rng.text(200),
                    },
                ),
                5 => {
                    event(
                        &mut writer,
                        SessionEvent::ToolStarted {
                            id: tool.clone(),
                            name: "Bash".into(),
                            input: serde_json::json!({ "command": rng.text(20) }),
                        },
                    );
                    event(
                        &mut writer,
                        SessionEvent::ToolOutputDelta {
                            id: tool.clone(),
                            text: rng.text(100),
                        },
                    );
                    event(
                        &mut writer,
                        SessionEvent::ToolCompleted {
                            id: tool,
                            output: rng.text(100),
                            is_error: rng.below(5) == 0,
                            result: ferrite_core::ToolResult::Opaque,
                        },
                    );
                }
                6 => event(
                    &mut writer,
                    match rng.below(4) {
                        0 => SessionEvent::TokenUsage {
                            total_tokens: rng.next(),
                            input_tokens: rng.below(1000),
                            cached_input_tokens: rng.below(1000),
                            output_tokens: rng.below(1000),
                            reasoning_output_tokens: rng.below(100),
                            context_window: Some(200_000),
                        },
                        1 => SessionEvent::ContextUsage {
                            total_tokens: rng.below(100_000),
                            context_window: Some(200_000),
                        },
                        2 => SessionEvent::UsageDetails {
                            details: ferrite_core::UsageDetails {
                                scope: ferrite_core::UsageScope::Turn,
                                input_tokens: rng.below(1000),
                                cached_input_tokens: 0,
                                output_tokens: rng.below(1000),
                                reasoning_output_tokens: 0,
                            },
                        },
                        _ => SessionEvent::ContextDetails {
                            details: ferrite_core::ContextDetails {
                                is_auto_compact_enabled: Some(true),
                                categories: vec![],
                                ..Default::default()
                            },
                        },
                    },
                ),
                7 => event(
                    &mut writer,
                    SessionEvent::Progress {
                        event: match rng.below(8) {
                            0 => ProgressEvent::Plan {
                                steps: vec![PlanStep {
                                    text: rng.text(20),
                                    status: StepStatus::InProgress,
                                }],
                                explanation: String::new(),
                            },
                            1 => ProgressEvent::Task {
                                id: format!("task-{}", rng.below(4)),
                                subject: rng.text(12),
                                status: Some(StepStatus::Completed),
                                deleted: false,
                            },
                            2 => ProgressEvent::TasksSnapshot {
                                tasks: vec![PlanTask {
                                    id: "task-0".into(),
                                    text: rng.text(12),
                                    status: StepStatus::Pending,
                                }],
                            },
                            3 => ProgressEvent::Background {
                                id: format!("bg-{}", rng.below(3)),
                                label: rng.text(12),
                                status: TaskStatus::Working,
                                detail: String::new(),
                            },
                            4 => ProgressEvent::BackgroundSnapshot {
                                tasks: vec![BackgroundTask {
                                    id: "bg-0".into(),
                                    label: rng.text(12),
                                    status: TaskStatus::Completed,
                                    detail: String::new(),
                                }],
                            },
                            5 => ProgressEvent::PlanSteps(ferrite_core::progress::Steps {
                                done: vec![],
                                start: None,
                                advance: true,
                            }),
                            6 => ProgressEvent::PlanSettled,
                            _ => ProgressEvent::Phase {
                                phase: Phase::Thinking,
                                detail: String::new(),
                            },
                        },
                    },
                ),
                8 | 9 => {
                    let activity = if children.len() < 6 && rng.below(3) == 0 {
                        let key = AgentKey::new(
                            Provider::Claude,
                            "root",
                            &format!("agent-{}", children.len()),
                        );
                        children.push(key.clone());
                        let mut info = AgentInfo::new(key);
                        info.parent = Some(Subject::Main);
                        info.name = Some(rng.text(8));
                        ActivityEvent::Discovered(info)
                    } else if let Some(key) =
                        children.get(rng.below(children.len().max(1) as u64) as usize)
                    {
                        match rng.below(3) {
                            0 => ActivityEvent::Status {
                                key: key.clone(),
                                state: [AgentStatus::Working, AgentStatus::Idle]
                                    [rng.below(2) as usize],
                            },
                            1 => ActivityEvent::Alias {
                                from: AgentKey::new(
                                    Provider::Claude,
                                    "root",
                                    &format!("toolu-{turn}-{step}"),
                                ),
                                to: key.clone(),
                            },
                            _ => ActivityEvent::Content {
                                key: key.clone(),
                                id: Some(format!("c-{turn}-{step}")),
                                event: ExecutionEvent::Text {
                                    text: rng.text(200),
                                },
                            },
                        }
                    } else {
                        continue;
                    };
                    event(&mut writer, SessionEvent::Activity(activity));
                }
                10 => event(
                    &mut writer,
                    SessionEvent::ModelChanged {
                        model: format!("m-{}", rng.below(5)),
                    },
                ),
                11 => drop(writer.record_prompt(&format!("queued {turn}"))),
                12 => event(
                    &mut writer,
                    SessionEvent::RunState {
                        state: ferrite_core::RunState::Running,
                    },
                ),
                13 => event(
                    &mut writer,
                    SessionEvent::TurnDiff {
                        turn_id: format!("turn-{turn}"),
                        diff: rng.text(60),
                    },
                ),
                _ => event(
                    &mut writer,
                    SessionEvent::TextDelta {
                        text: rng.text(100),
                    },
                ),
            }
        }
        event(
            &mut writer,
            SessionEvent::TurnEnded {
                outcome: [
                    ferrite_core::TurnOutcome::Completed,
                    ferrite_core::TurnOutcome::Interrupted,
                ][rng.below(2) as usize]
                    .clone(),
                cost_usd: Some(0.01),
            },
        );
        writer.note_subagents(children.len());
        match rng.below(30) {
            0 => event(
                &mut writer,
                SessionEvent::ConversationReset {
                    session_id: format!("reset-{turn}"),
                },
            ),
            1 | 2 => {
                session += 1;
                event(
                    &mut writer,
                    SessionEvent::Init {
                        session_id: format!("s-{session}"),
                        model: format!("m-{session}"),
                    },
                );
            }
            3..=6 => writer.write_fully().unwrap(),
            _ => {}
        }
        if switch_at == Some(turn) {
            store
                .hand_over(id, Provider::Codex, Some("gpt".into()), &mut writer)
                .unwrap();
        }
    }
    writer.write_fully().unwrap();
    id
}

/// A Subagent that was let go of, and a turn that ended in the background, are
/// no rows: what opens the Thread says them however long ago they were.
#[test]
fn a_thread_that_opens_knows_what_ended_long_before_its_newest_page() {
    let store = Store::open(scratch("revive-ended")).unwrap();
    let checkout = "/fixture/repo".into();
    let main = WorkspaceBinding::Main { checkout };
    let (id, mut writer) = store.create(Provider::Claude, None, main).unwrap();
    let key = AgentKey::new(Provider::Claude, "root", "child");
    let child = AgentInfo {
        parent: Some(Subject::Main),
        ..AgentInfo::new(key.clone())
    };
    let ended = ActivityEvent::BackgroundTurnEnded {
        outcome: TurnOutcome::Interrupted,
        cost_usd: None,
    };
    for turn in 0..60 {
        writer.record_prompt(&format!("turn {turn}"));
        let completed = SessionEvent::TurnEnded { outcome: TurnOutcome::Completed, cost_usd: None };
        writer.record_event(&completed, None);
    }
    for event in [ActivityEvent::Discovered(child), ActivityEvent::Detached { key }, ended] {
        writer.record_event(&SessionEvent::Activity(event), None);
    }
    // A turn that runs on, over more than a page.
    writer.record_prompt("go on");
    for call in 0..60 {
        let id = format!("call-{call}");
        let input = serde_json::json!({ "command": "x".repeat(1000) });
        writer.record_event(&SessionEvent::ToolStarted { id, name: "Bash".into(), input }, None);
    }
    for _ in 0..60 {
        let text = "word ".repeat(2000);
        writer.record_event(&SessionEvent::TextDelta { text }, None);
    }
    writer.write_fully().unwrap();
    drop(writer);

    let mut whole = Activity::default();
    for input in store.load(id).unwrap().activity_inputs() {
        whole.apply(input);
    }
    let mut pages = store.log_pages(id, &store.writer(id).unwrap());
    let opened = Reader::open(pages.opening(None).unwrap());
    assert!(!opened.starts_the_log(&Subject::Main), "its newest page is not all of it");
    let ends = |view: ferrite_core::activity::ActivityView| {
        (view.children().len(), view.main().last_outcome().cloned())
    };
    assert_eq!(ends(opened.view()), (0, Some(TurnOutcome::Interrupted)));
    assert_eq!(ends(opened.view()), ends(whole.view()));
}

/// A log that ends inside a turn — the Server crashed, was killed, or
/// restarted "now" — revives as an interrupted turn, and the log is left
/// as the provider said it: no outcome is written for it.
#[test]
fn a_log_ending_mid_turn_revives_as_interrupted() {
    let dir = scratch("revive-mid-turn");
    let store = Store::open(&dir).unwrap();
    let binding = WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    };
    let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
    writer.record_prompt("cut off");
    writer.record_event(
        &SessionEvent::TextDelta {
            text: "half a thou".into(),
        },
        None,
    );
    writer.write_fully().unwrap();
    drop(writer);
    let log = dir.join(id.to_string()).join("log.jsonl");
    let before = fs::read(&log).unwrap();

    let writer = store.writer(id).unwrap();
    let mut reader = Reader::open(store.log_pages(id, &writer).opening(None).unwrap());
    reader.hear(Heard::unlogged(ActivityInput::Main {
        input: ferrite_core::transcript::Input::Revived,
        at: ferrite_core::clock::instant(),
    }));

    let main = reader.view().main().transcript();
    assert_eq!(main.turn_outcome(), Some(&ferrite_core::TurnOutcome::Interrupted));
    assert_eq!(main.status(), ferrite_core::transcript::Status::Idle);
    assert!(main.blocks().iter().any(|block| matches!(
        &block.body,
        ferrite_core::transcript::Body::TurnEnd(end) if end.outcome == ferrite_core::TurnOutcome::Interrupted
    )));
    assert_eq!(fs::read(&log).unwrap(), before, "the revive wrote nothing");
    let _ = fs::remove_dir_all(&dir);
}

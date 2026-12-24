//! A window told of a log from a base on shows what a full replay shows
//! (ADR 0009): the same Main transcript and runtime, the same children (those
//! known from before the base evicted, their content left on disk).

use super::compat_tests::{render_activity, scratch};
use super::*;
use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentInfo, AgentKey, AgentStatus,
    ExecutionEvent, Reader, Subject,
};
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::thread_log::page::Place;
use ferrite_core::TurnOutcome;
use ferrite_core::progress::{
    BackgroundTask, Phase, PlanStep, PlanTask, ProgressEvent, StepStatus, TaskStatus,
};

/// A small world: a window of 4 KB, so a few hundred KB of log is long.
fn limits() -> ActivityLimits {
    ActivityLimits {
        max_children: 3,
        blocks_per_subject: 40,
        content_bytes_per_subject: 4096,
        dedup_ids_per_subject: 256,
    }
}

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

fn replayed(inputs: Vec<ActivityInput>) -> Activity {
    let mut activity = Activity::new(limits());
    activity.apply(ActivityInput::disconnect());
    for input in inputs {
        activity.apply(input);
    }
    activity
}

/// What an operator sees of an Activity, children known from before the
/// base reduced to what their eviction keeps: identity and status.
fn seen(activity: &Activity, evicted: &[&str]) -> String {
    let mut out = String::new();
    // A tool's time shows only on its block: timings of blocks long since
    // trimmed are invisible, and only a full replay restores them.
    let visible: Vec<String> = activity
        .view()
        .main()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            ferrite_core::transcript::Body::Tool(tool) => Some(format!("{}=", tool.call)),
            _ => None,
        })
        .collect();
    for line in render_activity(activity).lines() {
        if line.starts_with("child ") {
            break;
        }
        if line.starts_with("timings=") {
            let mut timings: Vec<String> = activity
                .view()
                .main()
                .tool_timings()
                .iter()
                .map(|(id, timing)| format!("{id}={timing:?}"))
                .filter(|timing| visible.iter().any(|call| timing.starts_with(call.as_str())))
                .collect();
            timings.sort();
            out.push_str(&format!("visible timings={timings:?}\n"));
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    for child in activity.view().children() {
        let key = child.key().as_str();
        out.push_str(&format!(
            "child {key} {:?} status={:?}\n",
            child.info(),
            child.status()
        ));
        if !evicted.contains(&key) {
            out.push_str(&format!(
                "  coverage={:?} retained={}\n",
                child.coverage(),
                child.retained()
            ));
            for block in child.transcript().blocks() {
                out.push_str(&format!("    {:?}\n", block.body));
            }
        }
    }
    out
}

/// What a window that opens is told of a log: some of its lines, from a base
/// on, or all of them where there is none.
fn told(store: &Store, id: ThreadId) -> Vec<ActivityInput> {
    let mut pages = store.log_pages(id, &store.writer(id).unwrap());
    let mut replay = pages.replay(Place::LAST).unwrap();
    let mut inputs = Vec::new();
    while !replay.is_over() {
        inputs.extend(pages.replay_on(&mut replay).unwrap());
    }
    inputs
}

/// Whose content is left for the window to ask for.
fn evicted(inputs: &[ActivityInput]) -> Vec<String> {
    let evicted = inputs.iter().filter_map(|input| match input {
        ActivityInput::Evict(Subject::Subagent(key)) => Some(key.as_str().to_owned()),
        _ => None,
    });
    evicted.collect()
}

/// The property: for seeded long Threads, what a window is told and a full
/// replay show the same Thread, and the window is told far less.
#[test]
fn a_window_told_from_a_base_shows_what_a_full_replay_shows() {
    windows_told_from_a_base_show_what_full_replays_show(6);
}

/// The same property over four times the seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn a_window_told_from_a_base_shows_what_a_full_replay_shows_across_many_seeds() {
    windows_told_from_a_base_show_what_full_replays_show(24);
}

fn windows_told_from_a_base_show_what_full_replays_show(seeds: u64) {
    let mut bounded = 0;
    for seed in 0..seeds {
        let dir = scratch(&format!("revive-equivalence-{seed}"));
        let store = Store::open(&dir).unwrap().scaled(16 * 1024, limits());
        let id = write_thread(&store, seed, 300 + (seed as usize % 5) * 100);

        let full = store.load(id).unwrap().activity_inputs();
        let told = told(&store, id);
        bounded += usize::from(told.len() < full.len() / 2);

        let evicted = evicted(&told);
        let evicted: Vec<&str> = evicted.iter().map(String::as_str).collect();
        let expected = seen(&replayed(full), &evicted);
        let actual = seen(&replayed(told), &evicted);
        if expected != actual {
            let diverged = expected
                .lines()
                .zip(actual.lines())
                .position(|(a, b)| a != b);
            panic!(
                "seed {seed}: the window shows a different Thread at line {diverged:?}\n\
                 --- full\n{expected}\n--- told\n{actual}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
    // Five in six: a short seeded Thread may fit its window whole.
    assert!(
        bounded * 6 >= seeds as usize * 5,
        "only {bounded} of {seeds} windows were told less than half the log"
    );
}

/// A Subagent that was let go of, and a turn that ended in the background, are
/// no rows: the window is told of them however long ago they were.
#[test]
fn a_window_told_from_a_base_knows_what_ended_long_before_it() {
    let store = Store::open(scratch("revive-ended")).unwrap().scaled(16 * 1024, limits());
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
    // The base: a turn that runs on.
    writer.record_prompt("go on");
    for _ in 0..20 {
        let text = "word ".repeat(200);
        writer.record_event(&SessionEvent::TextDelta { text }, None);
    }
    writer.write_fully().unwrap();
    drop(writer);

    let full = store.load(id).unwrap().activity_inputs();
    let told = told(&store, id);
    assert!(told.len() < full.len() / 2, "it is told from a base on");
    let ends = |inputs| {
        let activity = replayed(inputs);
        let view = activity.view();
        (view.children().len(), view.main().last_outcome().cloned())
    };
    let knows = ends(told);
    assert_eq!(knows, (0, Some(TurnOutcome::Interrupted)));
    assert_eq!(knows, ends(full));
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

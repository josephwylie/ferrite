use super::*;
use ferrite_core::activity::{
    ActivityEvent, ActivityInput, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject,
    TranscriptCoverage,
};
use ferrite_core::{Decision, ToolResult, TurnOutcome};
use super::log::write_on;
use std::time::Duration;

fn store() -> (Store, ThreadId, ThreadWriter) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ferrite-store-activity-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let store = Store::open(dir).unwrap();
    let (id, writer) = store
        .create(
            Provider::Claude,
            None,
            ferrite_core::checkout::WorkspaceBinding::Main {
                checkout: PathBuf::from("/fixture"),
            },
        )
        .unwrap();
    (store, id, writer)
}

fn key(native: &str) -> AgentKey {
    AgentKey::new(Provider::Claude, "root", native)
}

fn content(agent: &str, id: Option<&str>, event: ExecutionEvent) -> ActivityEvent {
    ActivityEvent::Content {
        key: key(agent),
        id: id.map(str::to_owned),
        event,
    }
}

fn record(writer: &mut ThreadWriter, event: &ActivityEvent) {
    writer.record_event(&SessionEvent::Activity(event.clone()), None);
}

fn replay_events(snapshot: &ThreadSnapshot) -> Vec<ActivityEvent> {
    snapshot
        .activity_inputs()
        .into_iter()
        .filter_map(|input| match input {
            ActivityInput::ReplayEvent(event) => Some(event),
            _ => None,
        })
        .collect()
}

#[test]
fn attributed_facts_round_trip_with_native_identity_and_complete_payloads() {
    let (store, thread, mut writer) = store();
    let mut info = AgentInfo::new(key("child"));
    info.parent = Some(Subject::Subagent(key("parent")));
    info.name = Some("SDK name".into());
    info.description = Some("research".into());
    info.kind = Some("Explore".into());
    info.coverage = TranscriptCoverage::Partial;
    let mut expected = vec![ActivityEvent::Discovered(info)];
    for state in [
        AgentStatus::Unknown,
        AgentStatus::Pending,
        AgentStatus::Working,
        AgentStatus::Waiting,
        AgentStatus::Idle,
        AgentStatus::Paused,
        AgentStatus::Interrupted,
        AgentStatus::Failed,
        AgentStatus::Shutdown,
        AgentStatus::NotFound,
        AgentStatus::NotLoaded,
    ] {
        expected.push(ActivityEvent::Status {
            key: key("child"),
            state,
        });
    }
    for (index, execution) in [
        ExecutionEvent::TextDelta {
            text: "first".into(),
        },
        ExecutionEvent::ThinkingDelta {
            text: "thinking".into(),
        },
        ExecutionEvent::ReasoningSummaryDelta {
            text: "summary".into(),
            summary_index: 2,
        },
        ExecutionEvent::Text {
            text: "complete frame".into(),
        },
        ExecutionEvent::Thinking {
            text: "complete thought".into(),
        },
        ExecutionEvent::TextSnapshot {
            text: "authoritative item".into(),
        },
        ExecutionEvent::ThinkingSnapshot {
            text: "authoritative thought".into(),
        },
        ExecutionEvent::Prompt {
            text: "child input".into(),
        },
        ExecutionEvent::Notice {
            text: "provider notice".into(),
        },
        ExecutionEvent::ToolStarted {
            id: "tool".into(),
            name: "Bash".into(),
            input: serde_json::json!({"command":"printf fixture"}),
        },
        ExecutionEvent::ToolCompleted {
            id: "tool".into(),
            output: "fixture".into(),
            is_error: false,
            result: ToolResult::Command {
                stdout: "fixture".into(),
                stderr: String::new(),
                exit_code: None,
                duration_ms: None,
            },
        },
        ExecutionEvent::TurnEnded {
            outcome: TurnOutcome::Interrupted,
            cost_usd: Some(0.12),
        },
        ExecutionEvent::TokenUsage {
            total_tokens: 12,
            input_tokens: 6,
            cached_input_tokens: 2,
            output_tokens: 4,
            reasoning_output_tokens: 1,
            context_window: Some(200_000),
        },
    ]
    .into_iter()
    .enumerate()
    {
        expected.push(content(
            "child",
            Some(&format!("turn:item:frame-{index}")),
            execution,
        ));
    }
    expected.extend([
        ActivityEvent::HistoryContent {
            key: key("child"),
            id: Some("history-frame".into()),
            event: ExecutionEvent::TextSnapshot {
                text: "older item".into(),
            },
        },
        ActivityEvent::Coverage {
            key: key("child"),
            coverage: TranscriptCoverage::Unavailable,
        },
        ActivityEvent::Detached { key: key("child") },
        ActivityEvent::Alias {
            from: key("provisional"),
            to: key("child"),
        },
        ActivityEvent::MainContent {
            id: Some("main-item".into()),
            event: ExecutionEvent::TextSnapshot {
                text: "main text".into(),
            },
        },
        ActivityEvent::BackgroundTurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
    ]);
    for event in &expected {
        record(&mut writer, event);
    }
    writer.write_now().unwrap();
    let snapshot = store.load(thread).unwrap();
    assert_eq!(replay_events(&snapshot), expected);
    let bytes = fs::read_to_string(store.log_path(thread)).unwrap();
    assert!(bytes.starts_with(&format!("{{\"schema\":{SCHEMA_VERSION},")));
    assert!(bytes.contains("\"type\":\"activity\""));
    assert_eq!(
        snapshot.inputs().len(),
        1,
        "only autonomous Main completion is legacy Main input"
    );
}

#[test]
fn chronology_and_tool_durations_remain_scoped_across_main_and_children() {
    let (store, thread, mut writer) = store();
    writer.record_prompt("operator prompt");
    writer.record_event(
        &SessionEvent::ToolCompleted {
            id: "same-tool".into(),
            output: "main".into(),
            is_error: false,
            result: ToolResult::Opaque,
        },
        Some(Duration::from_millis(11)),
    );
    for (agent, ms) in [("alpha", 22), ("beta", 33)] {
        let event = content(
            agent,
            Some("same-item"),
            ExecutionEvent::ToolCompleted {
                id: "same-tool".into(),
                output: agent.into(),
                is_error: false,
                result: ToolResult::Opaque,
            },
        );
        writer.record_event(
            &SessionEvent::Activity(event),
            Some(Duration::from_millis(ms)),
        );
    }
    writer.write_now().unwrap();
    let snapshot = store.load(thread).unwrap();
    let inputs = snapshot.activity_inputs();
    assert!(
        matches!(&inputs[0], ActivityInput::Replay(Input::Prompt(prompt)) if prompt == "operator prompt")
    );
    assert!(
        matches!(&inputs[1], ActivityInput::Replay(Input::Event(SessionEvent::ToolCompleted { output, .. })) if output == "main")
    );
    assert!(
        matches!(&inputs[2], ActivityInput::ReplayEvent(ActivityEvent::Content { key: observed, .. }) if observed == &key("alpha"))
    );
    assert!(
        matches!(&inputs[3], ActivityInput::ReplayEvent(ActivityEvent::Content { key: observed, .. }) if observed == &key("beta"))
    );
    let timings: std::collections::BTreeMap<_, _> = inputs
        .into_iter()
        .filter_map(|input| match input {
            ActivityInput::RestoreTimings { subject, timings } => Some((subject, timings)),
            _ => None,
        })
        .collect();
    for (subject, ms) in [
        (Subject::Main, 11),
        (Subject::Subagent(key("alpha")), 22),
        (Subject::Subagent(key("beta")), 33),
    ] {
        assert_eq!(timings[&subject]["same-tool"], Duration::from_millis(ms));
    }
    assert_eq!(
        snapshot.tool_durations(),
        vec![("same-tool".into(), Duration::from_millis(11))]
    );
    assert_eq!(snapshot.prompt_texts(), vec!["operator prompt"]);
}

#[test]
fn pending_decisions_and_cancellations_never_enter_the_log_or_replay() {
    let (store, thread, mut writer) = store();
    for subject in [
        None,
        Some(Subject::Main),
        Some(Subject::Subagent(key("child"))),
    ] {
        record(
            &mut writer,
            &ActivityEvent::Decision {
                subject,
                decision: Decision {
                    delivery: Default::default(),
                    kind: Default::default(),
                    policy: Default::default(),
                    id: "live-only-request-secret".into(),
                    tool_use_id: "call".into(),
                    tool_name: "Bash".into(),
                    description: "approve".into(),
                    input: serde_json::json!({"command":"fixture"}),
                    suggestions: vec![],
                },
            },
        );
    }
    record(
        &mut writer,
        &ActivityEvent::DecisionCancelled {
            id: "live-only-request-secret".into(),
        },
    );
    record(
        &mut writer,
        &ActivityEvent::Status {
            key: key("child"),
            state: AgentStatus::Working,
        },
    );
    writer.write_now().unwrap();
    assert!(!fs::read_to_string(store.log_path(thread))
        .unwrap()
        .contains("live-only-request-secret"));
    assert_eq!(
        replay_events(&store.load(thread).unwrap()),
        vec![ActivityEvent::Status {
            key: key("child"),
            state: AgentStatus::Working
        }]
    );
}

#[test]
fn child_completion_flushes_after_main_idle_without_cross_actor_coalescing() {
    let (store, thread, mut writer) = store();
    writer.record_event(
        &SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
        None,
    );
    writer.write_now().unwrap();
    let idle_size = fs::metadata(store.log_path(thread)).unwrap().len();
    let facts = [
        content(
            "alpha",
            Some("same-item"),
            ExecutionEvent::TextDelta { text: "a".into() },
        ),
        content(
            "beta",
            Some("same-item"),
            ExecutionEvent::TextDelta { text: "b".into() },
        ),
        content(
            "alpha",
            Some("other-item"),
            ExecutionEvent::TextDelta { text: "c".into() },
        ),
    ];
    for fact in &facts {
        record(&mut writer, fact);
    }
    assert_eq!(
        fs::metadata(store.log_path(thread)).unwrap().len(),
        idle_size
    );
    record(
        &mut writer,
        &ActivityEvent::Status {
            key: key("alpha"),
            state: AgentStatus::Idle,
        },
    );
    let snapshot = store.load(thread).unwrap();
    assert_eq!(&replay_events(&snapshot)[..3], &facts);
    assert_eq!(writer.end().offset(), fs::metadata(store.log_path(thread)).unwrap().len());
}

#[test]
fn handover_excludes_child_prompts_and_text_and_reconciles_main_item_snapshots() {
    let (store, thread, mut writer) = store();
    writer.record_event(
        &SessionEvent::Init {
            session_id: "main-root".into(),
            model: "model".into(),
        },
        None,
    );
    writer.record_prompt("operator prompt");
    for execution in [
        ExecutionEvent::TextDelta { text: "par".into() },
        ExecutionEvent::TextDelta {
            text: "tial".into(),
        },
        ExecutionEvent::TextSnapshot {
            text: "intermediate".into(),
        },
        ExecutionEvent::TextSnapshot {
            text: "final".into(),
        },
        ExecutionEvent::TextSnapshot {
            text: "final".into(),
        },
    ] {
        record(
            &mut writer,
            &ActivityEvent::MainContent {
                id: Some("main-item".into()),
                event: execution,
            },
        );
    }
    record(
        &mut writer,
        &content(
            "child",
            Some("prompt-frame"),
            ExecutionEvent::Prompt {
                text: "child prompt".into(),
            },
        ),
    );
    record(
        &mut writer,
        &content(
            "child",
            Some("main-item"),
            ExecutionEvent::Text {
                text: "child answer".into(),
            },
        ),
    );
    writer.write_now().unwrap();
    assert_eq!(
        store.load(thread).unwrap().resume_target(),
        Some("main-root")
    );
    writer.record_handover(Provider::Claude, Provider::Codex, None);
    record(
        &mut writer,
        &content(
            "child",
            None,
            ExecutionEvent::Prompt {
                text: "late child".into(),
            },
        ),
    );
    record(
        &mut writer,
        &content(
            "child",
            None,
            ExecutionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
        ),
    );
    let snapshot = store.load(thread).unwrap();
    assert_eq!(snapshot.resume_target(), None);
    assert_eq!(snapshot.prompt_texts(), vec!["operator prompt"]);
    let handover = snapshot.last_handover().unwrap();
    assert_eq!(
        handover.exchanges,
        vec![("operator prompt".into(), "final".into())]
    );
    assert!(
        !handover.delivered,
        "child prompt cannot consume Main Handover"
    );
    assert!(!snapshot
        .inputs()
        .iter()
        .any(|input| matches!(input, Input::Event(SessionEvent::Activity(_)))));
}

#[test]
fn schema_eight_upgrade_retains_main_history_before_new_attributed_facts() {
    let (store, thread, writer) = store();
    drop(writer);
    store.settle_all();
    let old = concat!(
        "{\"schema\":8,\"provider\":\"claude\",\"effort\":\"high\"}\n",
        "{\"type\":\"init\",\"session_id\":\"old-main\",\"model\":\"model\"}\n",
        "{\"type\":\"prompt\",\"text\":\"old prompt\"}\n",
        "{\"type\":\"text\",\"text\":\"old answer\"}\n",
        "{\"type\":\"turn_ended\",\"outcome\":\"completed\",\"cost_usd\":null}\n"
    );
    fs::write(store.log_path(thread), old).unwrap();
    let before = store.load(thread).unwrap();
    assert!(replay_events(&before).is_empty());
    let mut writer = store.writer(thread).unwrap();
    let event = content(
        "child",
        Some("uuid"),
        ExecutionEvent::Text {
            text: "new child".into(),
        },
    );
    record(&mut writer, &event);
    writer.write_now().unwrap();
    let after = store.load(thread).unwrap();
    assert_eq!(after.inputs(), before.inputs());
    assert_eq!(after.resume_target(), Some("old-main"));
    assert_eq!(after.effort().as_deref(), Some("high"));
    assert_eq!(replay_events(&after), vec![event]);
    assert!(fs::read_to_string(store.log_path(thread))
        .unwrap()
        .starts_with(&format!("{{\"schema\":{SCHEMA_VERSION},")));
}

#[derive(Default)]
struct FaultySink {
    bytes: Vec<u8>,
    fail_after: Option<usize>,
}
impl Write for FaultySink {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if self.fail_after == Some(0) {
            return Err(io::Error::other("injected write failure"));
        }
        let written = self
            .fail_after
            .map_or(input.len(), |left| input.len().min(left));
        self.bytes.extend_from_slice(&input[..written]);
        if let Some(left) = &mut self.fail_after {
            *left -= written;
        }
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_write_that_failed_halfway_goes_on_from_there() {
    let mut sink = FaultySink {
        fail_after: Some(7),
        ..Default::default()
    };
    let mut landed = 0;
    assert!(write_on(&mut sink, b"the first line\n", &mut landed).is_err());
    assert_eq!(landed, 7);
    sink.fail_after = None;
    write_on(&mut sink, b"the first line\na later one\n", &mut landed).unwrap();
    assert_eq!(
        String::from_utf8(sink.bytes).unwrap(),
        "the first line\na later one\n"
    );
    assert_eq!(landed, 0);
}

#[test]
fn a_line_that_could_not_be_written_stays_and_lands_where_it_was_said_to() {
    let (store, thread, mut writer) = store();
    let first = writer.record_event(
        &SessionEvent::TextDelta {
            text: "first".into(),
        },
        None,
    );
    writer.break_writes();
    assert!(writer.write_now().is_err());
    assert!(writer.failure().is_some());
    let second = writer.record_event(
        &SessionEvent::TextDelta {
            text: "second".into(),
        },
        None,
    );
    assert!(writer.write_now().is_err());
    let log = OpenOptions::new()
        .append(true)
        .open(store.log_path(thread))
        .unwrap();
    writer.disk(|disk| disk.file = log);
    writer.write_now().unwrap();
    assert_eq!(
        store.load(thread).unwrap().inputs(),
        vec![
            Input::Event(SessionEvent::TextDelta {
                text: "first".into()
            }),
            Input::Event(SessionEvent::TextDelta {
                text: "second".into()
            }),
        ]
    );
    let log = fs::read_to_string(store.log_path(thread)).unwrap();
    for (place, text) in [(first, "first"), (second, "second")] {
        let line = &log[place.unwrap().offset() as usize..];
        assert!(line.lines().next().unwrap().contains(text), "{text} in {line}");
    }
}

#[test]
fn durable_replay_cannot_make_working_history_or_approvals_current() {
    let (store, thread, mut writer) = store();
    let mut info = AgentInfo::new(key("child"));
    info.parent = Some(Subject::Main);
    record(&mut writer, &ActivityEvent::Discovered(info));
    record(
        &mut writer,
        &ActivityEvent::Status {
            key: key("child"),
            state: AgentStatus::Working,
        },
    );
    record(
        &mut writer,
        &content(
            "child",
            Some("call"),
            ExecutionEvent::ToolStarted {
                id: "call".into(),
                name: "Bash".into(),
                input: serde_json::json!({"command":"fixture"}),
            },
        ),
    );
    writer.write_now().unwrap();
    let mut activity = ferrite_core::activity::Activity::default();
    for input in store.load(thread).unwrap().activity_inputs() {
        let update = activity.apply(input);
        assert!(!update.main_turn_ended);
        assert!(update.accepted.is_empty());
    }
    let subject = Subject::Subagent(key("child"));
    let child = activity.view().subject(&subject).unwrap();
    assert!(!child.fresh());
    assert!(!child.busy());
    assert!(!child.transcript().blocks().is_empty());
    assert!(activity.view().pending_decisions().is_empty());
    assert!(activity.view().main().transcript().blocks().is_empty());
}

#[test]
fn replay_timings_use_latest_completion_after_alias_resolution() {
    let (store, thread, mut writer) = store();
    for (agent, ms) in [("z-provisional", 31), ("a-canonical", 57)] {
        writer.record_event(
            &SessionEvent::Activity(content(
                agent,
                Some("call"),
                ExecutionEvent::ToolCompleted {
                    id: "reused-call".into(),
                    output: "done".into(),
                    is_error: false,
                    result: ToolResult::Opaque,
                },
            )),
            Some(Duration::from_millis(ms)),
        );
    }
    record(
        &mut writer,
        &ActivityEvent::Alias {
            from: key("z-provisional"),
            to: key("a-canonical"),
        },
    );
    writer.write_now().unwrap();
    let restorations: Vec<_> = store
        .load(thread)
        .unwrap()
        .activity_inputs()
        .into_iter()
        .filter_map(|input| match input {
            ActivityInput::RestoreTimings { subject, timings } => Some((subject, timings)),
            _ => None,
        })
        .collect();
    assert_eq!(restorations.len(), 1);
    assert_eq!(restorations[0].0, Subject::Subagent(key("a-canonical")));
    assert_eq!(restorations[0].1["reused-call"], Duration::from_millis(57));
}

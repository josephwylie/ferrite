//! Claude Sessions driven against stub CLIs: no network, no real `claude`.
//!
//! The stubs are shell scripts, so these are Unix-only; the parser and version
//! pin they exercise are covered platform-independently by unit tests.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::Value;

use ferrite_engine::providers::{
    ClaudeCapabilities, ClaudeConfig, ClaudeSession, ClaudeSpawnError, SettingAck,
};
use ferrite_core::{
    activity::{Activity, ActivityInput, ExecutionEvent},
    transcript::{Body, Input},
};
use ferrite_core::{Decision, DecisionAnswer, RateLimitWindow, SessionEvent, TurnOutcome};

const VERSION_CASE: &str = "case \"$1\" in --version) echo '2.1.243 (Claude Code)'; exit 0;; esac";

/// What every stub has to do before it can pretend to be the CLI: answer
/// `--version`, then answer spawn's initialize control request the way a real
/// CLI does. A stub that stayed silent would make its test wait out the
/// handshake timeout — and would be lying about the protocol. Stubs that are
/// *about* the handshake build on `VERSION_CASE` instead and answer it
/// themselves.
///
/// Right after the handshake the Session polls `mcp_status` for its MCP
/// prompts (request ids `ferrite_mcp_…`); a stub reading the pipe
/// positionally takes its lines with `take`, which skips those, and
/// `read_lines` drops them from what a stub recorded.
const PRELUDE: &str = concat!(
    "case \"$1\" in --version) echo '2.1.243 (Claude Code)'; exit 0;; esac\n",
    "take() { while IFS= read -r line; do case \"$line\" in *'\"request_id\":\"ferrite_mcp_'*) continue;; esac; return 0; done; return 1; }\n",
    r#"echo '{"type":"control_response","response":{"subtype":"success","request_id":"req_1","response":{}}}'"#,
);

/// A started CLI after its own version answer: it answers the handshake
/// and stays up, so a test about the version reaches a Session.
const LIVE: &str = concat!(
    r#"echo '{"type":"control_response","response":{"subtype":"success","request_id":"req_1","response":{}}}'"#,
    "\nexec cat > /dev/null",
);

fn fixture(name: &str) -> PathBuf {
    // Cargo runs a crate's tests in the crate's own directory.
    std::path::absolute(format!("tests/fixtures/claude-{name}.jsonl")).unwrap()
}

/// An executable stub `claude` in a per-process temp dir.
fn stub(name: &str, script: &str) -> String {
    let dir = std::env::temp_dir().join(format!("ferrite-claude-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

fn config(program: String) -> ClaudeConfig {
    ClaudeConfig {
        program,
        ..Default::default()
    }
}

/// Events up to and including the first turn end or close, or whatever
/// arrived before the deadline.
fn drain(events: &Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut drained = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else {
            return drained;
        };
        let last = matches!(
            event,
            SessionEvent::TurnEnded { .. } | SessionEvent::Closed { .. }
        );
        drained.push(event);
        if last {
            return drained;
        }
    }
}

/// The whole path for one committed capture: real process, real pipes, real
/// reader thread. Every fixture earns its keep here, not only in the parser's
/// own tests.
fn replay(name: &str) -> Vec<SessionEvent> {
    let program = stub(
        &format!("claude-replay-{name}"),
        &format!(
            "{PRELUDE}\ncat '{}'\nexec cat > /dev/null",
            fixture(name).display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    drain(session.events())
}

fn fold(events: &[SessionEvent]) -> Activity {
    let mut activity = Activity::default();
    activity.apply(ActivityInput::Connect { generation: 1 });
    for event in events.iter().cloned() {
        let at = Instant::now();
        activity.apply(match event {
            SessionEvent::Activity(event) => ActivityInput::Observe {
                generation: 1,
                event,
                at,
            },
            event => ActivityInput::Main {
                input: Input::Event(event),
                at,
            },
        });
    }
    activity
}

fn prose(events: &[SessionEvent]) -> String {
    fold(events)
        .view()
        .main()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            Body::Paragraph { spans } | Body::Heading { spans, .. } | Body::Bullet { spans } => {
                Some(
                    spans
                        .iter()
                        .map(|span| span.text.as_str())
                        .collect::<String>(),
                )
            }
            _ => None,
        })
        .collect()
}

/// A setting change's answer, once the CLI gives it.
fn answer(ack: std::io::Result<SettingAck>) -> std::io::Result<()> {
    ack?.recv_timeout(Duration::from_secs(5))
        .expect("the CLI answered the setting change")
}

fn spawn_failure(program: String) -> ClaudeSpawnError {
    match ClaudeSession::spawn(config(program)) {
        Err(e) => e,
        Ok(_) => panic!("expected spawn to fail"),
    }
}

#[test]
fn a_missing_cli_is_named_in_the_error() {
    let program = "/nonexistent/ferrite/claude".to_string();
    match spawn_failure(program.clone()) {
        ClaudeSpawnError::CliNotFound { program: named } => assert_eq!(named, program),
        other => panic!("expected CliNotFound, got {other:?}"),
    }
}

#[test]
fn a_cli_below_the_pin_is_refused_before_any_session() {
    match spawn_failure(stub("claude-old", "echo '2.1.223 (Claude Code)'")) {
        ClaudeSpawnError::CliVersionUnmet { found, required } => {
            assert_eq!(found, "2.1.223");
            assert_eq!(required, "2.1.224");
        }
        other => panic!("expected CliVersionUnmet, got {other:?}"),
    }
}

/// The floor is inclusive: the exact pinned release is the one Ferrite is
/// developed against and must spawn.
#[test]
fn a_cli_exactly_at_the_pin_is_accepted() {
    let program = stub(
        "claude-at-pin",
        &format!("case \"$1\" in --version) echo '2.1.224 (Claude Code)'; exit 0;; esac\n{LIVE}"),
    );
    ClaudeSession::spawn(config(program)).expect("the pinned version must spawn");
}

/// The ceiling is soft: a new major is untested, not refused, so an
/// operator who upgrades the CLI for newer models is never locked out.
#[test]
fn a_cli_at_the_next_major_still_spawns() {
    let program = stub(
        "claude-future",
        &format!("case \"$1\" in --version) echo '3.0.0 (Claude Code)'; exit 0;; esac\n{LIVE}"),
    );
    ClaudeSession::spawn(config(program)).expect("an untested major must still spawn");
}

/// A Session's CLI runs at the agents' class, and so does what it starts:
/// the operator's acts wait on the Server, never behind an agent's build
/// (ADR 0034).
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn what_a_session_starts_runs_below_the_server() {
    let report = std::env::temp_dir().join(format!("ferrite-claude-class-{}", std::process::id()));
    let _ = fs::remove_file(&report);
    let class = if cfg!(target_os = "macos") {
        "ps -o pri= -p $$"
    } else {
        "nice"
    };
    let program = stub(
        "claude-class",
        &format!(
            "{VERSION_CASE}\n/bin/sh -c '{class}' > '{0}.part' && mv '{0}.part' '{0}'\nexit 0",
            report.display()
        ),
    );
    // The stub exits without a handshake, so the start fails; what it
    // reported on the way is the point.
    let _ = ClaudeSession::spawn(config(program));
    let deadline = Instant::now() + Duration::from_secs(10);
    let reported = loop {
        if let Ok(reported) = fs::read_to_string(&report) {
            break reported;
        }
        assert!(Instant::now() < deadline, "the stub never reported");
        std::thread::sleep(Duration::from_millis(20));
    };
    let reported: i32 = reported.trim().parse().unwrap();
    if cfg!(target_os = "macos") {
        // UTILITY's ceiling.
        assert!(reported <= 20, "priority {reported}");
    } else {
        // SAFETY: getpriority has no preconditions.
        let ours = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        assert_eq!(reported, (ours + 10).min(19), "against {ours}");
    }
}

/// The whole 2.x line is inside the tested window.
#[test]
fn the_last_release_below_the_next_major_is_accepted() {
    let program = stub(
        "claude-late-two",
        &format!("case \"$1\" in --version) echo '2.99.99 (Claude Code)'; exit 0;; esac\n{LIVE}"),
    );
    ClaudeSession::spawn(config(program)).expect("2.x must keep spawning");
}

#[test]
fn an_unreadable_version_banner_is_its_own_error() {
    match spawn_failure(stub("claude-mute", "echo 'Claude Code'")) {
        ClaudeSpawnError::VersionCheckFailed { detail } => assert!(
            detail.contains("Claude Code"),
            "detail should quote what the CLI printed: {detail}"
        ),
        other => panic!("expected VersionCheckFailed, got {other:?}"),
    }
}

#[test]
fn a_failing_version_check_is_not_mistaken_for_an_old_cli() {
    match spawn_failure(stub("claude-broken", "exit 7")) {
        ClaudeSpawnError::VersionCheckFailed { detail } => assert!(
            detail.contains("exit status: 7"),
            "detail should carry the status: {detail}"
        ),
        other => panic!("expected VersionCheckFailed, got {other:?}"),
    }
}

/// The whole path: real process, real pipes, real reader thread — the same
/// stream the committed 2.1.243 capture describes.
#[test]
fn the_reader_thread_delivers_the_captured_stream() {
    let program = stub(
        "claude-stream",
        &format!(
            "{PRELUDE}\ncat '{}'\nexec sleep 30",
            fixture("hello-2.1.243").display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    let all = drain(session.events());
    // Every assistant line and the result carry a token count beside their
    // event; the ring reads those, the stream below is the rest.
    let usages = all
        .iter()
        .filter(|event| matches!(event, SessionEvent::TokenUsage { .. }))
        .count();
    assert_eq!(usages, 3, "two messages and the result: {all:?}");
    assert!(
        all.iter().any(|event| matches!(
            event,
            SessionEvent::TokenUsage {
                context_window: Some(200_000),
                ..
            }
        )),
        "the result's count lands before the turn ends: {all:?}"
    );
    let inits: Vec<_> = all
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Init { session_id, model } => Some((session_id, model)),
            _ => None,
        })
        .collect();
    assert_eq!(inits.len(), 1);
    assert!(!inits[0].0.is_empty());
    assert_eq!(inits[0].1, "claude-haiku-4-5-20251001");

    assert_eq!(prose(&all), "hello ferrite");
    let activity = fold(&all);
    let thinking: Vec<_> = activity
        .view()
        .main()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            Body::Thinking(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thinking, ["The user is asking me to say exactly \"hello ferrite\". This is a straightforward request to output a specific string. I should just output that exactly as requested."]);

    assert!(all.iter().any(|event| {
        matches!(
            event,
            SessionEvent::RateLimits {
                five_hour: Some(RateLimitWindow {
                    used_fraction: 0.52,
                    resets_at: Some(1_787_635_800),
                }),
                weekly: Some(RateLimitWindow {
                    used_fraction: 0.08,
                    resets_at: Some(1_788_174_000),
                }),
            }
        )
    }));
    assert_eq!(
        all.last(),
        Some(&SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: Some(0.03798),
        })
    );

    // The stub is still alive and holding the pipe: dropping must kill it
    // rather than wait for it.
    let dropped_at = Instant::now();
    drop(session);
    assert!(
        dropped_at.elapsed() < Duration::from_secs(5),
        "drop hung for {:?}",
        dropped_at.elapsed()
    );
}

/// A tool call, whole: the CLI settles the input, runs the tool, reports what
/// it produced. Replayed from the committed `tool` capture.
#[test]
fn a_tool_call_arrives_as_a_start_and_a_completion() {
    let events = replay("tool-2.1.243");

    let activity = fold(&events);
    let started: Vec<_> = activity
        .view()
        .main()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            Body::Tool(tool) => Some((
                &tool.call,
                &tool.name,
                &tool.structured_preview,
                &tool.output,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "expected one tool start: {events:?}");
    let (id, name, _result, output) = started[0];
    assert_eq!(name, "Bash");
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
            event: ExecutionEvent::ToolStarted { id: started, input, .. }, ..
        }) if started == id && input["command"] == "echo ferrite-tool-ok"
    )));
    assert_eq!(
        output.as_ref().map(|output| output.text.as_str()),
        Some("ferrite-tool-ok")
    );
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
            event: ExecutionEvent::ToolCompleted { id: completed, output, is_error: false, result: ferrite_core::ToolResult::Command { stdout, stderr, exit_code: None, duration_ms: None }, .. },
            ..
        }) if completed == id && output == "ferrite-tool-ok" && stdout == "ferrite-tool-ok" && stderr.is_empty()
    )));
}

/// A Decision: the CLI stops and asks whether a tool may run. Replayed from
/// the committed `permission-allow` capture, which recorded the real
/// `can_use_tool` control request.
#[test]
fn a_permission_request_arrives_as_a_decision_naming_its_tool_call() {
    let events = replay("permission-allow-2.1.243");

    let decisions: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::DecisionRequested { .. }))
        .collect();
    assert_eq!(decisions.len(), 1, "expected one Decision: {events:?}");
    let SessionEvent::DecisionRequested {
        decision:
            Decision {
                id,
                tool_use_id,
                tool_name,
                description,
                input,
                suggestions,
                ..
            },
    } = decisions[0]
    else {
        unreachable!()
    };

    assert!(!id.is_empty(), "a Decision must be answerable");
    assert_eq!(tool_name, "Write");
    assert_eq!(description, "ferrite-perm.txt · Write");
    assert_eq!(input["content"], "ok");
    assert_eq!(suggestions[0].value["mode"], "acceptEdits");

    // The Decision names the tool card it blocks, so a Pane can render it in
    // place instead of as a free-floating prompt.
    assert!(
        events.iter().any(|event| matches!(
            event,
            SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
                event: ExecutionEvent::ToolStarted { id, name, input: started_input },
                ..
            }) if id == tool_use_id && name == "Write" && started_input == input
        )),
        "no ToolStarted for {tool_use_id}: {events:?}"
    );
}

/// Answering a Decision has to put the exact bytes on the wire that the real
/// CLI accepted, so the assertion is the recorded host side of the capture
/// itself: whatever `respond_to_decision` writes must match what the live
/// probe proved works (allow → the tool ran; deny → the turn survived).
fn answering(fixture_name: &str, answer: impl Fn(&SessionEvent) -> DecisionAnswer) -> Value {
    let log = log_path(&format!("{fixture_name}-answer.log"));
    let _ = fs::remove_file(&log);
    let program = stub(
        &format!("claude-decides-{fixture_name}"),
        &format!(
            "{PRELUDE}\ncat '{}'\ncat >> '{}'",
            fixture(fixture_name).display(),
            log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match session.events().recv_timeout(left) {
            Ok(event @ SessionEvent::DecisionRequested { .. }) => {
                let SessionEvent::DecisionRequested {
                    decision: Decision { id, .. },
                } = &event
                else {
                    unreachable!()
                };
                session.respond_to_decision(id, answer(&event)).unwrap();
                break;
            }
            Ok(_) => {}
            Err(e) => panic!("no Decision arrived: {e}"),
        }
    }

    // Line one is spawn's own initialize request; the answer follows it.
    let written = read_lines(&log, 2);
    drop(session);
    serde_json::from_str(&written[1]).expect("one JSON object per line")
}

/// What the recording sent back for the same Decision.
fn recorded_answer(fixture_name: &str) -> Value {
    fs::read_to_string(fixture(&format!("{fixture_name}.host")))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|line| line["type"] == "control_response")
        .expect("the capture answered a Decision")
}

#[test]
fn allowing_a_decision_writes_what_the_cli_accepted() {
    let sent = answering("permission-allow-2.1.243", |event| {
        let SessionEvent::DecisionRequested {
            decision: Decision { input, .. },
        } = event
        else {
            unreachable!()
        };
        DecisionAnswer::Allow {
            input: input.clone(),
        }
    });
    assert_eq!(sent, recorded_answer("permission-allow-2.1.243"));
}

/// "Always" is a claim about the future: the capture behind this test answered
/// one Write with the CLI's own suggestion adopted, and the second Write in
/// that same turn was never gated. The bytes below are what bought that.
#[test]
fn adopting_a_standing_answer_writes_the_permission_change_the_cli_honoured() {
    let sent = answering("permission-always-2.1.243", |event| {
        let SessionEvent::DecisionRequested { decision } = event else {
            unreachable!()
        };
        DecisionAnswer::AllowAlways {
            input: decision.input.clone(),
            suggestion: decision.suggestions.first().unwrap().value.clone(),
        }
    });
    assert_eq!(sent, recorded_answer("permission-always-2.1.243"));
}

#[test]
fn denying_a_decision_carries_the_operator_s_reason_to_the_model() {
    let sent = answering("permission-deny-interrupt-2.1.318", |_| DecisionAnswer::Deny {
        message: "Ferrite operator denied this tool".into(),
    });
    assert_eq!(sent, recorded_answer("permission-deny-interrupt-2.1.318"));
}

/// A failed turn has to say what failed. Replayed from the committed `error`
/// capture, where the CLI could not reach the API: `subtype` says "success"
/// even so, and only `terminal_reason` classifies it.
#[test]
fn a_failed_turn_ends_with_the_reason_the_cli_gave() {
    let events = replay("error-2.1.243");
    assert_eq!(
        events.last(),
        Some(&SessionEvent::TurnEnded {
            outcome: TurnOutcome::Error("api_error: Not logged in · Please run /login".into()),
            cost_usd: Some(0.0),
        }),
        "stream: {events:?}"
    );
}

/// Feature detection happens at initialize, so a Session knows what the CLI
/// can do before the operator is offered anything. Replayed from the committed
/// `initialize` capture — the real control response, verbatim.
#[test]
fn spawn_completes_the_capability_handshake() {
    let program = stub(
        "claude-handshakes",
        &format!(
            "{VERSION_CASE}\ncat '{}'\nexec cat > /dev/null",
            fixture("initialize-2.1.243").display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    let capabilities = session.capabilities();

    assert_eq!(capabilities.permission_mode, "bypassPermissions");
    assert!(
        capabilities.models.iter().any(|model| model == "haiku"),
        "models: {:?}",
        capabilities.models
    );
}

/// #23: the same handshake announces the CLI's slash menu on the event
/// stream, so the cockpit can fold it for the Composer's `/` popover — the
/// wire is the only source, never a static list.
#[test]
fn the_handshake_announces_the_command_menu_on_the_event_stream() {
    let program = stub(
        "claude-menu",
        &format!(
            "{VERSION_CASE}\ncat '{}'\nexec cat > /dev/null",
            fixture("initialize-2.1.243").display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();

    let announced = session
        .events()
        .recv_timeout(Duration::from_secs(10))
        .expect("the menu is announced");
    let SessionEvent::Commands { commands } = announced else {
        panic!("expected the command menu first, got {announced:?}");
    };
    assert_eq!(commands.len(), 47, "the capture's own count");
    assert!(
        commands.iter().any(|command| command.name == "compact"),
        "the built-ins ride the same list"
    );

    // The permission mode rides the same handshake — the meta row's chip.
    let announced = session
        .events()
        .recv_timeout(Duration::from_secs(10))
        .expect("the mode is announced");
    assert_eq!(
        announced,
        SessionEvent::PermissionMode {
            mode: "bypassPermissions".into(),
        },
        "the capture's own mode, verbatim"
    );

    // And so does the model list — the provider picker's rows (#25).
    let announced = session
        .events()
        .recv_timeout(Duration::from_secs(10))
        .expect("the models are announced");
    let SessionEvent::Models { models } = announced else {
        panic!("expected the model list third, got {announced:?}");
    };
    assert!(
        models.iter().any(|model| model == "haiku"),
        "the capture's own values ride the list: {models:?}"
    );
}

/// Resume is spawn with history: the resume target rides argv (`--resume
/// <session_id>`, asserted — a session that quietly started fresh would
/// replay this fixture identically otherwise), the resumed CLI announces the
/// *same* session id in its init line (probed on 2.1.243), and the model
/// answers from a conversation this process never had. Replayed from the
/// committed `resume` capture.
#[test]
fn a_resumed_session_answers_from_the_previous_process_history() {
    let resumed = fs::read_to_string(fixture("resume-2.1.243"))
        .unwrap()
        .lines()
        .find_map(|line| {
            let value: Value = serde_json::from_str(line).ok()?;
            if value.get("type")?.as_str()? != "system" || value.get("subtype")?.as_str()? != "init"
            {
                return None;
            }
            Some(value["session_id"].as_str()?.to_string())
        })
        .expect("the capture announces the resumed session");

    let log = log_path("resume-argv.log");
    let program = stub(
        "claude-replay-resume",
        &format!(
            "{PRELUDE}\necho \"$@\" > '{}'\ncat '{}'\nexec cat > /dev/null",
            log.display(),
            fixture("resume-2.1.243").display()
        ),
    );
    let session = ClaudeSession::spawn(ClaudeConfig {
        program,
        resume: Some(resumed.clone()),
        ..Default::default()
    })
    .unwrap();
    let events = drain(session.events());

    // What Ferrite asked of the CLI: the pinned argv plus exactly the resume.
    let recorded = read_lines(&log, 1);
    assert_eq!(
        recorded[0],
        format!(
            "-p --input-format stream-json --output-format stream-json \
             --include-partial-messages --forward-subagent-text --verbose --permission-prompt-tool stdio \
             --thinking=adaptive --thinking-display=summarized --settings {{\"showThinkingSummaries\":true}} --prompt-suggestions false \
             --resume {resumed} --allowedTools mcp__ferrite__next_steps"
        )
    );

    assert!(
        events.iter().any(|e| matches!(
            e,
            SessionEvent::Init { session_id, .. } if *session_id == resumed
        )),
        "the Session did not announce the resumed session: {events:?}"
    );
    assert_eq!(prose(&events), "ferrite-resume-ok");
    drop(session);
}

/// A CLI that answers nothing still yields a Session: an unknown capability is
/// reported as unknown, never guessed, and never a failure to spawn.
#[test]
fn a_silent_cli_leaves_its_capabilities_empty_rather_than_assumed() {
    let program = stub(
        "claude-mum",
        &format!("{VERSION_CASE}\nexec cat > /dev/null"),
    );
    let session = ClaudeSession::spawn(ClaudeConfig {
        handshake_timeout: Duration::from_millis(200),
        ..config(program)
    })
    .unwrap();
    assert_eq!(session.capabilities(), &ClaudeCapabilities::default());
}

#[test]
fn stdout_eof_closes_the_session_with_the_exit_status() {
    let program = stub("claude-quits", &format!("{PRELUDE}\nexit 0"));
    let session = ClaudeSession::spawn(config(program)).unwrap();
    match drain(session.events()).as_slice() {
        [SessionEvent::Closed { reason }] => {
            assert!(reason.contains("exit status: 0"), "reason: {reason}")
        }
        other => panic!("expected a lone Closed, got {other:?}"),
    }
}

#[test]
fn an_abnormal_exit_explains_itself_with_stderr() {
    let program = stub(
        "claude-crashes",
        &format!("{PRELUDE}\necho 'fatal: no auth token' >&2\nexit 3"),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    match drain(session.events()).as_slice() {
        [SessionEvent::Closed { reason }] => {
            assert!(reason.contains("exit status: 3"), "reason: {reason}");
            assert!(reason.contains("fatal: no auth token"), "reason: {reason}");
        }
        other => panic!("expected a lone Closed, got {other:?}"),
    }
}

/// A CLI that refuses its arguments exits before its handshake: the start
/// fails with what it said, not the broken pipe it left.
#[test]
fn a_cli_that_exits_at_start_explains_itself_with_stderr() {
    let program = stub(
        "claude-refuses",
        &format!("{VERSION_CASE}\necho 'Error: Session ID 4a76 is already in use.' >&2\nexit 1"),
    );
    let Err(error) = ClaudeSession::spawn(config(program)) else {
        panic!("expected the start to fail")
    };
    let said = error.to_string();
    assert!(said.contains("exit status: 1"), "{said}");
    assert!(
        said.contains("Session ID 4a76 is already in use."),
        "{said}"
    );
}

/// A rewind resumed at an entry names the turn it means to drop, so the
/// CLI refuses a cut that would take anything else with it (HD79).
#[test]
fn a_rewind_resume_names_the_turn_it_drops() {
    let log = log_path("argv-drops.log");
    let program = stub(
        "claude-resumes",
        &format!(
            "{PRELUDE}\necho \"$@\" > '{}'\ncat >/dev/null",
            log.display()
        ),
    );
    let session = ClaudeSession::spawn(ClaudeConfig {
        resume: Some("sess".into()),
        resume_at: Some("a1".into()),
        resume_drops: Some("p2".into()),
        ..config(program)
    })
    .unwrap();
    let argv = read_lines(&log, 1).remove(0);
    drop(session);
    assert!(
        argv.contains("--resume sess --resume-session-at a1 --resume-drops-turn p2"),
        "{argv}"
    );
}

/// What the CLI is asked to be, and what it is told — recorded so a change to
/// either is deliberate.
#[test]
fn the_session_speaks_the_pinned_command_line_and_protocol() {
    let log = log_path("argv.log");
    let program = stub(
        "claude-echoes",
        &format!(
            "{PRELUDE}\necho \"$@\" > '{}'\ntake\necho \"$line\" >> '{}'\ncat >> '{}'",
            log.display(),
            log.display(),
            log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(ClaudeConfig {
        program,
        cwd: Some(std::env::temp_dir()),
        additional_directories: vec![std::path::PathBuf::from("/extra/project")],
        model: Some("haiku".into()),
        effort: Some("high".into()),
        prompt_suggestions: false,
        name: Some("CI flake".into()),
        permission_mode: Some("default".into()),
        resume: None,
        resume_at: None,
        resume_drops: None,
        fork: false,
        visuals: None,
        browser: None,
        env: Vec::new(),
        launcher: Vec::new(),
        args: vec!["--dangerously-skip-permissions".into()],
        ..Default::default()
    })
    .unwrap();
    session.send("hi").unwrap();
    session.interrupt().unwrap();
    session.interrupt().unwrap();
    // A live rename is a native control request on the same Session.
    ferrite_engine::providers::Session::set_name(&mut session, "renamed").unwrap();

    let recorded = read_lines(&log, 6);
    drop(session);
    let sent: Vec<serde_json::Value> = recorded[1..]
        .iter()
        .map(|line| serde_json::from_str(line).expect("every line is one JSON object"))
        .collect();

    // `--permission-prompt-tool stdio` is what makes the CLI ask over the
    // control protocol rather than deciding alone: without it a Decision never
    // reaches the operator, so it is not optional for a cockpit.
    assert_eq!(
        recorded[0],
        "-p --input-format stream-json --output-format stream-json \
         --include-partial-messages --forward-subagent-text --verbose --permission-prompt-tool stdio \
         --thinking=adaptive --thinking-display=summarized --effort=high --settings {\"showThinkingSummaries\":true} --prompt-suggestions false \
         --model haiku --permission-mode default --name CI flake --add-dir /extra/project \
         --allowedTools mcp__ferrite__next_steps --dangerously-skip-permissions"
    );
    assert_eq!(sent.len(), 5);
    // Feature detection comes first, before a word of the Thread. Declaring
    // per-task stops keeps an interrupt from killing background agents.
    assert_eq!(
        sent[0],
        serde_json::json!({
            "type": "control_request",
            "request_id": "req_1",
            "request": {"subtype": "initialize", "perTaskStopAffordance": true, "agentProgressSummaries": true, "sdkMcpServers": ["ferrite"]},
        })
    );
    // The effort rode argv, so the Thread's words come next.
    assert_eq!(
        sent[1],
        serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": "hi"}]},
        })
    );
    assert_eq!(
        sent[2],
        serde_json::json!({
            "type": "control_request",
            "request_id": "req_2",
            "request": {"subtype": "interrupt"},
        })
    );
    assert_eq!(sent[3]["request_id"], "req_3");
    assert_eq!(
        sent[4],
        serde_json::json!({"type":"control_request", "request_id":"req_4", "request":{"subtype":"rename_session","title":"renamed"}})
    );
}

/// A skill named mid-prompt reaches the model as the terminal's note, learned
/// from the handshake's menu and sent ahead of the prompt so a leading
/// `/name` still dispatches.
#[test]
fn a_skill_named_mid_prompt_is_noted_ahead_of_the_prompt() {
    let log = log_path("skill-mention.log");
    let program = stub(
        "claude-skill-mention",
        &format!(
            r#"{VERSION_CASE}
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"req_1","response":{{"commands":[{{"name":"grill","description":""}}]}}}}}}'
while IFS= read -r line; do
  case "$line" in *'"type":"user"'*) printf '%s\n' "$line" > '{}'; exec cat > /dev/null;; esac
done"#,
            log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();
    session.send("do we need /grill").unwrap();
    let sent: Value = serde_json::from_str(&read_lines(&log, 1)[0]).unwrap();
    drop(session);

    let content = sent["message"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert!(content[0]["text"]
        .as_str()
        .unwrap()
        .starts_with("The user's message contains /grill, which is the name of a skill."));
    assert_eq!(
        content[1],
        serde_json::json!({"type":"text","text":"do we need /grill"})
    );
}

/// A prompt led by one skill of several notes every one of them after the
/// prompt, so the CLI expands none and the Skill tool loads them all.
#[test]
fn a_leading_skill_among_others_is_noted_after_the_prompt() {
    let log = log_path("skill-mention-leading.log");
    let program = stub(
        "claude-skill-mention-leading",
        &format!(
            r#"{VERSION_CASE}
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"req_1","response":{{"commands":[{{"name":"grill","description":""}},{{"name":"review","description":""}}]}}}}}}'
while IFS= read -r line; do
  case "$line" in *'"type":"user"'*) printf '%s\n' "$line" > '{}'; exec cat > /dev/null;; esac
done"#,
            log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();
    session.send("/grill then /review").unwrap();
    let sent: Value = serde_json::from_str(&read_lines(&log, 1)[0]).unwrap();
    drop(session);

    let content = sent["message"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(
        content[0],
        serde_json::json!({"type":"text","text":"/grill then /review"})
    );
    for (note, name) in content[1..].iter().zip(["grill", "review"]) {
        assert!(note["text"].as_str().unwrap().starts_with(&format!(
            "The user's message contains /{name}, which is the name of a skill."
        )));
    }
}

/// Ferrite must not smuggle in a model or a permission posture the operator
/// did not choose: with no override the CLI keeps its own configuration.
#[test]
fn no_model_or_permission_mode_is_passed_when_the_config_names_none() {
    let log = log_path("argv-default.log");
    let program = stub(
        "claude-echoes-default",
        &format!(
            "{PRELUDE}\necho \"$@\" > '{}'\nexec cat > /dev/null",
            log.display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    let recorded = read_lines(&log, 1);
    drop(session);
    assert_eq!(
        recorded[0],
        "-p --input-format stream-json --output-format stream-json \
         --include-partial-messages --forward-subagent-text --verbose --permission-prompt-tool stdio \
         --thinking=adaptive --thinking-display=summarized --settings {\"showThinkingSummaries\":true} --prompt-suggestions false \
         --allowedTools mcp__ferrite__next_steps"
    );
}

/// A Session whose replies no operator reads (a subagent's, a delegated
/// Thread's) is not offered `next_steps`, so nothing of Ferrite's is
/// pre-allowed.
#[test]
fn a_session_no_operator_reads_pre_allows_no_next_steps() {
    let log = log_path("argv-unread.log");
    let program = stub(
        "claude-echoes-unread",
        &format!(
            "{PRELUDE}\necho \"$@\" > '{}'\nexec cat > /dev/null",
            log.display()
        ),
    );
    let session = ClaudeSession::spawn(ClaudeConfig {
        operator_reads: false,
        ..config(program)
    })
    .unwrap();
    let recorded = read_lines(&log, 1);
    drop(session);
    assert_eq!(
        recorded[0],
        "-p --input-format stream-json --output-format stream-json \
         --include-partial-messages --forward-subagent-text --verbose --permission-prompt-tool stdio \
         --thinking=adaptive --thinking-display=summarized --settings {\"showThinkingSummaries\":true} --prompt-suggestions false"
    );
}

/// A Thread's own arguments (`thread.start --args`, a `--settings` file
/// here) reach the CLI last, after Ferrite's own flags, with its own
/// environment (`--env`).
#[test]
fn a_threads_args_reach_the_cli_after_ferrites_flags() {
    let log = log_path("argv-thread-args.log");
    let program = stub(
        "claude-echoes-thread-args",
        &format!(
            "{PRELUDE}\necho \"$@ | $TOOL_SOCKET $TOOL_BIN\" > '{}'\nexec cat > /dev/null",
            log.display()
        ),
    );
    let session = ClaudeSession::spawn(ClaudeConfig {
        program,
        env: vec![
            ("TOOL_SOCKET".into(), "/store/tool.sock".into()),
            ("TOOL_BIN".into(), "/f/tool".into()),
        ],
        args: vec!["--settings".into(), "/d/tasks/app/1/claude.json".into()],
        ..Default::default()
    })
    .unwrap();
    let recorded = read_lines(&log, 1);
    drop(session);
    assert_eq!(
        recorded[0],
        "-p --input-format stream-json --output-format stream-json \
         --include-partial-messages --forward-subagent-text --verbose --permission-prompt-tool stdio \
         --thinking=adaptive --thinking-display=summarized --settings {\"showThinkingSummaries\":true} --prompt-suggestions false \
         --allowedTools mcp__ferrite__next_steps --settings /d/tasks/app/1/claude.json | /store/tool.sock /f/tool"
    );
}

/// What Ferrite tells a Session beyond the operator's words rides the
/// handshake as the CLI's appended system prompt, whole, so none of it is a
/// message to show and none of it is an argument: Windows refuses to start a
/// `.cmd` CLI with a line break in one.
#[test]
fn a_sessions_instructions_ride_the_handshake_and_never_the_arguments() {
    let log = log_path("handshake-instructions.log");
    let program = stub(
        "claude-echoes-instructions",
        &format!(
            "{PRELUDE}\necho \"$@\" > '{log}'\nhead -n 1 >> '{log}'\nexec cat > /dev/null",
            log = log.display()
        ),
    );
    let told = "You are the Coordinator\n\nWatch the PR";
    let session = ClaudeSession::spawn(ClaudeConfig {
        program,
        instructions: Some(told.into()),
        ..Default::default()
    })
    .unwrap();
    let recorded = read_lines(&log, 2);
    drop(session);
    assert!(!recorded[0].contains("Coordinator"), "{}", recorded[0]);
    let handshake: serde_json::Value = serde_json::from_str(&recorded[1]).unwrap();
    assert_eq!(handshake["request"]["subtype"], "initialize");
    assert_eq!(handshake["request"]["appendSystemPrompt"], told);
}

#[test]
fn effort_changes_clear_the_override_without_replacing_the_process() {
    let log = log_path("live-effort.log");
    let _ = fs::remove_file(&log);
    let program = stub(
        "claude-live-effort",
        &format!(
            r#"{PRELUDE}
take
echo "$line" >> '{log}'
for id in req_2 req_3 req_4; do
    take
    echo "$line" >> '{log}'
    echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"'"$id"'","response":{{}}}}}}'
done
cat >> '{log}'"#,
            log = log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();
    let pid = session.pid();
    answer(session.set_effort(Some("max"))).unwrap();
    answer(session.set_effort(Some("low"))).unwrap();
    answer(session.set_effort(None)).unwrap();
    session.send("next").unwrap();
    assert_eq!(session.pid(), pid);
    let recorded = read_lines(&log, 5);
    let sent: Vec<Value> = recorded
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for (request, effort) in sent[1..4].iter().zip([
        serde_json::json!("max"),
        serde_json::json!("low"),
        Value::Null,
    ]) {
        assert_eq!(request["type"], "control_request");
        assert_eq!(request["request"]["subtype"], "apply_flag_settings");
        assert_eq!(request["request"]["settings"]["effortLevel"], effort);
    }
    assert_eq!(sent[4]["type"], "user");
}

#[test]
fn a_rejected_effort_is_reported_and_the_session_can_still_send() {
    let log = log_path("rejected-effort.log");
    let _ = fs::remove_file(&log);
    let program = stub(
        "claude-rejected-effort",
        &format!(
            r#"{PRELUDE}
take
echo "$line" >> '{log}'
take
echo "$line" >> '{log}'
echo '{{"type":"control_response","response":{{"subtype":"error","request_id":"req_2","error":"unsupported effort"}}}}'
cat >> '{log}'"#,
            log = log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();
    let error = answer(session.set_effort(Some("max"))).unwrap_err();
    assert!(error.to_string().contains("unsupported effort"));
    session.send("still here").unwrap();
    let recorded = read_lines(&log, 3);
    let user: Value = serde_json::from_str(&recorded[2]).unwrap();
    assert_eq!(user["type"], "user");
}

/// The UI thread both drains the event channel and changes settings, so a
/// setting change must never wait on the reader. Here the reader parks on a
/// full channel while delivering a control's answer: the change is asked at
/// once, its answer waits behind the channel, and lands, accepted, once the
/// channel drains — with nothing the CLI said lost.
#[test]
fn a_setting_change_while_the_reader_is_parked_is_answered_once_it_drains() {
    // Channel capacity: the reader parks on whichever event comes next.
    const CAPACITY: usize = 1024;
    // Several answered controls straddle the full mark, so the reader parks
    // inside control handling even if spawn announced a few events first.
    const CONTROLS: usize = 8;
    const DELTAS: usize = CAPACITY - CONTROLS / 2;

    let payload = log_path("parked-reader.jsonl");
    let mut lines = String::new();
    for n in 0..DELTAS {
        lines.push_str(&format!(
            r#"{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"{n} "}}}}}}"#
        ));
        lines.push('\n');
    }
    // req_2 … req_9 are the controls below; req_1 was the handshake, which
    // the stub reads first along with them.
    for n in 0..CONTROLS {
        lines.push_str(&format!(
            r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"req_{}","response":{{"mcpServers":[]}}}}}}"#,
            n + 2
        ));
        lines.push('\n');
    }
    fs::write(&payload, &lines).unwrap();
    let log = log_path("parked-reader.log");
    let _ = fs::remove_file(&log);
    let program = stub(
        "claude-parked-reader",
        &format!(
            r#"{PRELUDE}
for n in 0 1 2 3 4 5 6 7 8; do take; done
cat '{payload}'
take
echo "$line" >> '{log}'
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"req_10","response":{{}}}}}}'
cat >> '{log}'"#,
            payload = payload.display(),
            log = log.display()
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();
    for _ in 0..CONTROLS {
        session
            .control(ferrite_core::SessionControl::RefreshMcp)
            .unwrap();
    }
    // Long enough for the reader to fill the channel and park on it.
    std::thread::sleep(Duration::from_millis(300));

    let asked = Instant::now();
    let ack = session.set_effort(Some("max")).unwrap();
    assert!(
        asked.elapsed() < Duration::from_millis(500),
        "the setting change waited on the parked reader"
    );
    // Behind the full channel: not answered, so it must not look applied.
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        ack.try_recv().is_err(),
        "an unacknowledged change was answered"
    );

    let mut deltas = 0;
    let mut answers = 0;
    while answers < CONTROLS {
        match session.events().recv_timeout(Duration::from_secs(5)) {
            Ok(SessionEvent::TextDelta { .. }) => deltas += 1,
            Ok(SessionEvent::McpServers { .. }) => answers += 1,
            Ok(_) => {}
            Err(error) => {
                panic!("events stopped after {deltas} deltas, {answers} answers: {error}")
            }
        }
    }
    assert_eq!(deltas, DELTAS, "the parked reader lost events");
    ack.recv_timeout(Duration::from_secs(5))
        .expect("the change was answered once the channel drained")
        .expect("the CLI accepted it");
    session.send("still here").unwrap();
    let recorded = read_lines(&log, 2);
    let setting: Value = serde_json::from_str(&recorded[0]).unwrap();
    assert_eq!(setting["request"]["subtype"], "apply_flag_settings");
    let user: Value = serde_json::from_str(&recorded[1]).unwrap();
    assert_eq!(user["type"], "user");
}

/// The Thread's workspace binding is exactly the CLI's working directory —
/// the agent has to be editing that checkout and no other.
#[test]
fn the_cli_runs_in_the_configured_workspace() {
    let workspace = std::env::temp_dir().join(format!("ferrite-workspace-{}", std::process::id()));
    fs::create_dir_all(&workspace).unwrap();
    let log = log_path("cwd.log");
    let program = stub(
        "claude-pwd",
        &format!(
            "{PRELUDE}\npwd -P > '{}'\nexec cat > /dev/null",
            log.display()
        ),
    );
    let session = ClaudeSession::spawn(ClaudeConfig {
        program,
        cwd: Some(workspace.clone()),
        ..Default::default()
    })
    .unwrap();
    let recorded = read_lines(&log, 1);
    drop(session);
    assert_eq!(
        recorded[0],
        dunce::canonicalize(&workspace).unwrap().display().to_string()
    );
}

/// A crash is explained by the end of stderr, not all of it: a chatty CLI must
/// not grow a Session's memory for as long as it runs.
#[test]
fn only_the_tail_of_a_noisy_stderr_is_kept() {
    let program = stub(
        "claude-noisy",
        &format!(
            "{PRELUDE}\ni=1\nwhile [ $i -le 100 ]; do echo \"noise $i\" >&2; i=$((i+1)); done\nexit 3"
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    match drain(session.events()).as_slice() {
        [SessionEvent::Closed { reason }] => {
            let tail = reason
                .split_once("stderr: ")
                .unwrap_or_else(|| panic!("no stderr tail in reason: {reason}"))
                .1;
            assert_eq!(tail.lines().count(), 20, "unbounded stderr: {tail}");
            assert!(tail.contains("noise 100"), "newest line missing: {tail}");
            assert!(tail.contains("noise 81"), "tail is the wrong 20: {tail}");
            assert!(!tail.contains("noise 80"), "kept too much: {tail}");
        }
        other => panic!("expected a lone Closed, got {other:?}"),
    }
}

/// One mangled byte costs one line, never the Session: the CLI's stream is not
/// guaranteed to be well-formed UTF-8 and Ferrite keeps reading regardless.
#[test]
fn a_line_of_invalid_utf8_does_not_end_the_session() {
    let payload = log_path("mangled.jsonl");
    let mut bytes = vec![0xff, 0xfe, b'\n'];
    bytes.extend_from_slice(
        br#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"still here"}}}"#,
    );
    bytes.push(b'\n');
    bytes.extend_from_slice(br#"{"type":"result","is_error":false,"terminal_reason":"completed"}"#);
    bytes.push(b'\n');
    fs::write(&payload, &bytes).unwrap();

    let program = stub(
        "claude-mangles",
        &format!(
            "{PRELUDE}\ncat '{}'\nexec cat > /dev/null",
            payload.display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    let events = drain(session.events());
    assert_eq!(
        events,
        vec![
            SessionEvent::TextDelta {
                text: "still here".into()
            },
            SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
        ]
    );
}

/// A Session that outruns its reader must stall the CLI, not lose its output:
/// the channel is bounded, so a slow frame is backpressure and never a hole in
/// the transcript.
#[test]
fn a_slow_consumer_stalls_the_cli_instead_of_losing_events() {
    const DELTAS: usize = 3000;

    let payload = log_path("flood.jsonl");
    let mut lines = String::new();
    for n in 0..DELTAS {
        lines.push_str(&format!(
            r#"{{"type":"stream_event","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"{n} "}}}}}}"#
        ));
        lines.push('\n');
    }
    lines.push_str(r#"{"type":"result","is_error":false,"terminal_reason":"completed"}"#);
    lines.push('\n');
    fs::write(&payload, &lines).unwrap();

    let program = stub(
        "claude-floods",
        &format!(
            "{PRELUDE}\ncat '{}'\nexec cat > /dev/null",
            payload.display()
        ),
    );
    let session = ClaudeSession::spawn(config(program)).unwrap();
    // Long enough for the reader to fill the channel and park on it.
    std::thread::sleep(Duration::from_millis(300));

    let events = drain(session.events());
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let expected: String = (0..DELTAS).map(|n| format!("{n} ")).collect();
    assert_eq!(text.len(), expected.len(), "text was truncated");
    assert_eq!(text, expected, "deltas arrived out of order or with holes");
    assert!(matches!(
        events.last(),
        Some(SessionEvent::TurnEnded { .. })
    ));
}

fn log_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-claude-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Wait for the stub to have written `wanted` lines; the CLI end of a pipe
/// gets there when it gets there.
/// The stub's record of the pipe, less the Session's own MCP settle
/// traffic (`ferrite_mcp_…` request ids), which rides the same pipe right
/// after the handshake and is not what these tests are about.
fn read_lines(path: &std::path::Path, wanted: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let lines: Vec<String> = fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.contains("\"request_id\":\"ferrite_mcp_"))
            .map(str::to_string)
            .collect();
        if lines.len() >= wanted {
            return lines;
        }
        assert!(
            Instant::now() < deadline,
            "stub logged only {lines:?} of {wanted} lines"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn native_queue_admission_and_cancellation_use_the_existing_session_pipe() {
    use ferrite_core::QueueEvent;
    let frames: Vec<Value> =
        include_str!("../fixtures/claude-native-queue-cancel-2.1.263.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let cancelled = frames
        .iter()
        .find(|frame| frame["state"] == "cancelled")
        .unwrap();
    let id = cancelled["command_uuid"].as_str().unwrap();
    let queued = frames
        .iter()
        .find(|frame| frame["state"] == "queued" && frame["command_uuid"] == id)
        .unwrap();
    let log =
        std::env::temp_dir().join(format!("ferrite-claude-native-{}.log", std::process::id()));
    let program = stub(
        "native-queue",
        &format!(
            r#"{PRELUDE}
take
printf '%s\n' "$line" > '{}'
echo '{{"type":"system","subtype":"init","session_id":"native","model":"stub","capabilities":["msg_lifecycle_v1"]}}'
take
printf '%s\n' "$line" >> '{}'
echo '{}'
take
printf '%s\n' "$line" >> '{}'
echo '{}'
echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"req_2","response":{{"cancelled":true}}}}}}'
exec cat > /dev/null"#,
            log.display(),
            log.display(),
            queued,
            log.display(),
            cancelled
        ),
    );
    let mut session = ClaudeSession::spawn(config(program)).unwrap();
    while !matches!(
        session
            .events()
            .recv_timeout(Duration::from_secs(5))
            .unwrap(),
        SessionEvent::Init { .. }
    ) {}
    session.enqueue(id, "operator input").unwrap();
    assert!(matches!(
        session
            .events()
            .recv_timeout(Duration::from_secs(5))
            .unwrap(),
        SessionEvent::Queue(QueueEvent::Accepted(_))
    ));
    session.cancel_queued(id).unwrap();
    loop {
        if let SessionEvent::Queue(QueueEvent::Cancelled { cancelled, .. }) = session
            .events()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
        {
            assert!(cancelled);
            break;
        }
    }
    let lines: Vec<Value> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines[1]["uuid"], id);
    assert_eq!(lines[1]["isAsync"], true);
    assert_eq!(lines[2]["request"]["message_uuid"], id);
    assert_eq!(lines[2]["request"]["subtype"], "cancel_async_message");
}

#[test]
fn native_followups_arrive_after_result_through_the_session_adapter() {
    let script = format!(
        r#"{PRELUDE}
previous=''
for arg in "$@"; do
  if [ "$previous" = '--prompt-suggestions' ]; then enabled="$arg"; fi
  previous="$arg"
done
while IFS= read -r line; do
  case "$line" in
    *'"type":"user"'*)
      echo '{{"type":"system","subtype":"init","session_id":"native-main"}}'
      echo '{{"type":"result","subtype":"success","is_error":false,"session_id":"native-main","total_cost_usd":0}}'
      if [ "$enabled" = true ]; then
        sleep 0.05
        echo '{{"type":"prompt_suggestion","suggestion":"write the tests","uuid":"native-1","session_id":"native-main"}}'
      fi
      ;;
  esac
done
"#
    );
    let mut session = ClaudeSession::spawn(ClaudeConfig {
        program: stub("native-followups", &script),
        prompt_suggestions: true,
        ..Default::default()
    })
    .unwrap();
    session.send("Show the function").unwrap();
    let events = drain(session.events());
    assert!(events
        .iter()
        .any(|event| matches!(event, SessionEvent::TurnEnded { .. })));
    let deadline = Instant::now() + Duration::from_secs(5);
    let text = loop {
        if let Some(text) = session.take_suggestion() {
            break text;
        }
        assert!(Instant::now() < deadline, "native suggestion never arrived");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(text, "write the tests");
    assert_eq!(session.take_suggestion(), None);
    session.set_suggestions_enabled(false).unwrap();
    session.send("Continue").unwrap();
    drain(session.events());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(session.take_suggestion(), None);
}

/// A server still pending when the settle gives up — or one toggled on
/// later — shows up in the next turn's `system:init` `slash_commands`, and
/// a prompt named there that the menu lacks fetches the menu again.
#[test]
fn a_turn_head_naming_an_unknown_mcp_prompt_refreshes_the_menu() {
    let script = format!(
        r#"{PRELUDE}
while IFS= read -r line; do
  case "$line" in
    *'"request_id":"ferrite_mcp_status_'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
      printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"%s","response":{{"mcpServers":[{{"name":"reui","status":"pending"}}]}}}}}}\n' "$id";;
    *'"request_id":"ferrite_mcp_init_'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
      printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"%s","response":{{"commands":[{{"name":"reui:improve (MCP)","description":"Refine ReUI UI"}}]}}}}}}\n' "$id";;
    *'"type":"user"'*)
      echo '{{"type":"system","subtype":"init","session_id":"s","model":"stub","mcp_servers":[{{"name":"reui","status":"connected"}}],"slash_commands":["compact","mcp__reui__improve"]}}'
      echo '{{"type":"result","subtype":"success","is_error":false,"session_id":"s","total_cost_usd":0}}';;
  esac
done
"#
    );
    let mut session = ClaudeSession::spawn(config(stub("claude-menu-init", &script))).unwrap();
    session.send("hi").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let commands = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match session.events().recv_timeout(left) {
            Ok(SessionEvent::Commands { commands }) => break commands,
            Ok(_) => {}
            Err(e) => panic!("the menu was never refreshed: {e}"),
        }
    };
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "mcp__reui__improve");
    assert_eq!(
        commands[0].description,
        "reui:improve (MCP) · Refine ReUI UI"
    );
}

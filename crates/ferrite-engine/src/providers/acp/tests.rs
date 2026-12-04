use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ferrite_core::provider::Provider;
use ferrite_core::{DecisionAnswer, SessionEvent, ToolResult, TurnOutcome};
use serde_json::{json, Value};

use super::update::{notification_events, permission_decision, permission_result, response_outcome};
use super::*;

fn events_of(line: &str) -> Vec<SessionEvent> {
    notification_events(&serde_json::from_str(line).unwrap())
}

/// Every event the Session sends within `wait`, or until `until` holds for one.
fn drain(session: &AcpSession, wait: Duration, mut until: impl FnMut(&SessionEvent) -> bool) -> Vec<SessionEvent> {
    let deadline = Instant::now() + wait;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        if let Ok(event) = session.events().recv_timeout(Duration::from_millis(50)) {
            let done = until(&event);
            seen.push(event);
            if done {
                break;
            }
        }
    }
    seen
}

#[test]
fn text_and_thought_chunks_are_text_and_thinking() {
    let chunk = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"pong"}}}}"#;
    assert!(matches!(&events_of(chunk)[..], [SessionEvent::TextDelta { text }] if text == "pong"));
    let thought = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"looking"}}}}"#;
    assert!(matches!(&events_of(thought)[..], [SessionEvent::ThinkingDelta { text }] if text == "looking"));
    let unknown = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"session_info_update","title":"hi"}}}"#;
    assert!(events_of(unknown).is_empty());
}

#[test]
fn a_tool_call_is_named_and_keyed_as_the_transcript_draws_it() {
    let started = |update: Value| match &notification_events(&json!({
        "jsonrpc": "2.0", "method": "session/update", "params": {"update": update},
    }))[..]
    {
        [SessionEvent::ToolStarted { name, input, .. }, ..] => (name.clone(), input.clone()),
        other => panic!("{other:?}"),
    };
    let (name, input) = started(json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "kind": "execute", "title": "ls -la", "status": "pending"}));
    assert_eq!((name.as_str(), &input["command"]), ("Bash", &json!("ls -la")));
    let (name, input) = started(json!({"sessionUpdate": "tool_call", "toolCallId": "c2", "kind": "read", "title": "main.rs", "locations": [{"path": "/w/main.rs"}]}));
    assert_eq!((name.as_str(), &input["file_path"]), ("Read", &json!("/w/main.rs")));
    let (name, input) = started(json!({"sessionUpdate": "tool_call", "toolCallId": "c3", "kind": "edit", "title": "Edit", "content": [{"type": "diff", "path": "/w/a.rs", "oldText": "old", "newText": "new"}]}));
    assert_eq!(name, "Edit");
    assert_eq!((&input["file_path"], &input["old_string"], &input["new_string"]), (&json!("/w/a.rs"), &json!("old"), &json!("new")));
    let (name, input) = started(json!({"sessionUpdate": "tool_call", "toolCallId": "c4", "kind": "edit", "title": "Write", "content": [{"type": "diff", "path": "/w/b.rs", "oldText": null, "newText": "fresh"}]}));
    assert_eq!((name.as_str(), &input["content"]), ("Write", &json!("fresh")));
    let (name, _) = started(json!({"sessionUpdate": "tool_call", "toolCallId": "c5", "kind": "other", "title": "fetch", "_meta": {"gemini-cli": {"mcp": {"server_name": "docs", "tool_name": "search"}}}}));
    assert_eq!(name, "mcp__docs__search");
}

/// The raw input an agent sends wins over what is read off the call.
#[test]
fn raw_input_keys_are_kept() {
    let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call","toolCallId":"c","title":"Run","kind":"execute","rawInput":{"command":"cargo test","timeout":5}}}}"#;
    match &events_of(line)[0] {
        SessionEvent::ToolStarted { name, input, .. } => {
            assert_eq!(name, "Bash");
            assert_eq!(input["command"], "cargo test");
            assert_eq!(input["timeout"], 5);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_diff_update_is_a_file_edit() {
    let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"call_2","status":"completed","content":[{"type":"diff","path":"src/main.rs","oldText":"fn old() {}","newText":"fn new() {}"}]}}}"#;
    let events = events_of(line);
    assert!(matches!(&events[0], SessionEvent::FileChanges { id, edits } if id == "call_2" && edits[0].path == "src/main.rs"));
    match &events[1] {
        SessionEvent::ToolCompleted { result: ToolResult::FileEdits { edits }, is_error: false, .. } => {
            assert!(edits[0].hunks[0].lines.iter().any(|line| line == "-fn old() {}"));
            assert!(edits[0].hunks[0].lines.iter().any(|line| line == "+fn new() {}"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_command_result_keeps_stdout_and_the_exit_code() {
    let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"call_3","status":"completed","rawOutput":{"stdout":"ok\n","stderr":"","exitCode":0}}}}"#;
    match &events_of(line)[..] {
        [SessionEvent::ToolCompleted { result: ToolResult::Command { stdout, exit_code, .. }, .. }] => {
            assert_eq!(stdout, "ok\n");
            assert_eq!(*exit_code, Some(0));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_unfinished_update_ends_nothing() {
    let line = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"tool_call_update","toolCallId":"c","status":"in_progress"}}}"#;
    assert!(events_of(line).is_empty());
}

#[test]
fn a_plan_and_usage_are_progress_and_context() {
    let plan = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"plan","entries":[{"content":"Read","status":"completed","priority":"high"},{"content":"Fix","status":"in_progress","priority":"high"}]}}}"#;
    match &events_of(plan)[..] {
        [SessionEvent::Progress { event: ferrite_core::progress::ProgressEvent::Plan { steps, .. } }] => {
            assert_eq!(steps.len(), 2);
            assert_eq!(steps[1].text, "Fix");
        }
        other => panic!("{other:?}"),
    }
    let usage = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"usage_update","used":1200,"size":1000000}}}"#;
    assert!(matches!(
        &events_of(usage)[..],
        [SessionEvent::ContextUsage { total_tokens: 1200, context_window: Some(1_000_000) }]
    ));
}

/// The error `grok 1.0.100` returned for `session/prompt` with a bad API key.
#[test]
fn a_prompt_error_ends_the_turn_with_the_api_message() {
    let line = r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32603,"message":"Internal error","data":{"message":"API error (status 400 Bad Request): invalid-argument: Incorrect API key provided.","http_status":400}}}"#;
    let TurnOutcome::Error(message) = response_outcome(&serde_json::from_str(line).unwrap()) else {
        panic!("not an error");
    };
    assert!(message.contains("Incorrect API key"), "{message}");
}

#[test]
fn a_prompt_result_names_its_stop_reason() {
    let outcome = |line: &str| response_outcome(&serde_json::from_str(line).unwrap());
    assert_eq!(outcome(r#"{"id":4,"result":{"stopReason":"end_turn"}}"#), TurnOutcome::Completed);
    assert_eq!(outcome(r#"{"id":4,"result":{"stopReason":"cancelled"}}"#), TurnOutcome::Interrupted);
    assert_eq!(outcome(r#"{"id":4,"result":{"stopReason":"refusal"}}"#), TurnOutcome::Error("refusal".into()));
}

#[test]
fn a_permission_request_is_a_decision_on_the_named_tool() {
    let params = json!({
        "sessionId": "s",
        "toolCall": {"toolCallId": "c9", "kind": "execute", "title": "rm -rf build"},
        "options": [
            {"optionId": "proceed_once", "kind": "allow_once", "name": "Allow"},
            {"optionId": "proceed_always", "kind": "allow_always", "name": "Always allow"},
            {"optionId": "cancel", "kind": "reject_once", "name": "Reject"},
        ],
    });
    let decision = permission_decision("7", &params);
    assert_eq!(decision.tool_name, "Bash");
    assert_eq!(decision.input["command"], "rm -rf build");
    assert_eq!(decision.tool_use_id, "c9");
    assert_eq!(decision.suggestions.len(), 3);
    let options = params["options"].as_array().unwrap();
    let chosen = |answer| permission_result(options, &answer)["outcome"].clone();
    assert_eq!(chosen(DecisionAnswer::Allow { input: Value::Null })["optionId"], "proceed_once");
    assert_eq!(chosen(DecisionAnswer::AllowAlways { input: Value::Null, suggestion: Value::Null })["optionId"], "proceed_always");
    assert_eq!(chosen(DecisionAnswer::Deny { message: "no".into() })["optionId"], "cancel");
    assert_eq!(chosen(DecisionAnswer::Cancel)["outcome"], "cancelled");
}

#[test]
fn version_lines_from_each_cli_and_the_registry_parse() {
    assert_eq!(parse_version("grok 1.0.100 (a43f92cc35ed)\n"), Some(("1.0.100".into(), [1, 0, 100])));
    assert_eq!(parse_version("0.72.0\n"), Some(("0.72.0".into(), [0, 72, 0])));
    assert_eq!(parse_version("grok"), None);
}

#[test]
fn a_missing_cli_is_a_named_error() {
    let error = match AcpSession::spawn(AcpConfig {
        program: "/no/such/acp-cli-ferrite".into(),
        ..AcpConfig::new(Provider::Grok)
    }) {
        Err(error) => error,
        Ok(_) => panic!("a missing CLI spawned"),
    };
    assert!(matches!(error, AcpSpawnError::CliNotFound { .. }), "{error}");
    assert!(error.to_string().contains("/no/such/acp-cli-ferrite"));
}

/// A stub ACP agent: answers the handshake, replays `history` as updates on
/// `session/load`, and answers each `session/prompt` with `pong`. It writes
/// every request it was sent to `requests.jsonl` beside itself.
#[cfg(unix)]
fn stub(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let program = dir.join("agent");
    std::fs::write(
        &program,
        r#"#!/usr/bin/env python3
import json, os, sys
if "--version" in sys.argv[1:]:
    print("stub 1.2.3", flush=True)
    raise SystemExit(0)
log = open(os.path.join(os.path.dirname(sys.argv[0]), "requests.jsonl"), "a")
def send(message):
    print(json.dumps(message), flush=True)
def update(update):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-kept", "update": update}})
for line in sys.stdin:
    message = json.loads(line)
    log.write(line); log.flush()
    method, rpc_id = message.get("method"), message.get("id")
    reply = lambda result: send({"jsonrpc": "2.0", "id": rpc_id, "result": result})
    if method == "initialize":
        reply({"protocolVersion": 1, "_meta": {"modelState": {"currentModelId": "m1", "availableModels": [{"modelId": "m1", "name": "M1"}]}}})
    elif method == "session/new":
        reply({"sessionId": "sess-kept", "modes": {"currentModeId": "default"}})
    elif method == "session/load":
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "history"}})
        reply({})
    elif method == "session/prompt":
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "pong"}})
        reply({"stopReason": "end_turn"})
"#,
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

#[cfg(unix)]
fn requests(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("requests.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// One process answers two prompts. A second process would not see the
/// second `session/prompt` on the same stdin.
#[cfg(unix)]
#[test]
fn one_process_answers_two_prompts() {
    let dir = std::env::temp_dir().join(format!("ferrite-acp-two-{}", std::process::id()));
    let mut session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        cwd: Some(dir.clone()),
        instructions: Some("be brief".into()),
        ..AcpConfig::new(Provider::Grok)
    })
    .unwrap();
    let pid = session.pid();
    let opened = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::PermissionMode { .. }));
    assert!(opened.iter().any(|event| matches!(event, SessionEvent::Init { session_id, model } if session_id == "sess-kept" && model == "m1")));
    session.send("one").unwrap();
    session.send("two").unwrap();
    let mut ends = 0;
    let turns = drain(&session, Duration::from_secs(3), |event| {
        if matches!(event, SessionEvent::TurnEnded { .. }) {
            ends += 1;
        }
        ends == 2
    });
    let texts = turns.iter().filter(|event| matches!(event, SessionEvent::TextDelta { text } if text == "pong")).count();
    assert_eq!(texts, 2, "{turns:?}");
    assert!(turns.iter().all(|event| !matches!(event, SessionEvent::TurnEnded { outcome, .. } if *outcome != TurnOutcome::Completed)));
    assert_eq!(session.pid(), pid);
    let sent = requests(&dir);
    let new = sent.iter().find(|request| request["method"] == "session/new").unwrap();
    assert_eq!(new["params"]["_meta"]["rules"], "be brief", "Grok takes instructions on session/new");
    let prompts: Vec<_> = sent.iter().filter(|request| request["method"] == "session/prompt").collect();
    assert_eq!(prompts[0]["params"]["prompt"], json!([{"type": "text", "text": "one"}]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `session/load` replays the conversation as updates; the Thread already
/// holds it, so none of it is shown again.
#[cfg(unix)]
#[test]
fn a_resumed_session_shows_no_replayed_history() {
    let dir = std::env::temp_dir().join(format!("ferrite-acp-load-{}", std::process::id()));
    let mut session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        cwd: Some(dir.clone()),
        resume: Some("sess-kept".into()),
        ..AcpConfig::new(Provider::Grok)
    })
    .unwrap();
    session.send("again").unwrap();
    let seen = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::TurnEnded { .. }));
    let texts: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["pong"]);
    assert_eq!(requests(&dir).iter().filter(|request| request["method"] == "session/load").count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn grok_keeps_the_mode_it_started_in() {
    let dir = std::env::temp_dir().join(format!("ferrite-acp-mode-{}", std::process::id()));
    let mut session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        ..AcpConfig::new(Provider::Grok)
    })
    .unwrap();
    assert!(!session.supports_control(ferrite_core::ControlKind::SetPermissionMode));
    assert!(session
        .control(ferrite_core::SessionControl::SetPermissionMode { mode: "plan".into() })
        .is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

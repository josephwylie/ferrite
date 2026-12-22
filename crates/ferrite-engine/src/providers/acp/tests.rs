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
    let (name, _) = started(json!({"sessionUpdate": "tool_call", "toolCallId": "c5", "kind": "other", "title": "Browse", "name": "browser_subagent"}));
    assert_eq!(name, "browser_subagent");
    let (name, input) = started(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "c6",
        "kind": "other",
        "title": "Run invoke_subagent",
        "name": "invoke_subagent",
        "rawInput": {"Role": "File Reader", "TypeName": "research", "Prompt": "Read hello.txt"}
    }));
    assert_eq!(name, ferrite_core::transcript::tools::AGENT);
    assert_eq!(input["description"], "File Reader");
    let (name, input) = started(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "c7",
        "kind": "other",
        "title": "Run spawn_subagent",
        "toolName": "spawn_subagent",
        "rawInput": {"role": "Reviewer", "prompt": "Audit diff"}
    }));
    assert_eq!(name, ferrite_core::transcript::tools::AGENT);
    assert_eq!(input["description"], "Reviewer");
}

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
    assert_eq!(parse_version("1.5.23\n"), Some(("1.5.23".into(), [1, 5, 23])));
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
/// `session/load`, and answers each `session/prompt` with `pong`. A prompt
/// that names `refused` asks to run a command instead; once answered, it
/// reports that call, fails a parallel one and ends the turn, saying
/// something only when the prompt starts `answer`. It writes every request
/// it was sent to `requests.jsonl` beside itself.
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
if sys.argv[1:3] == ["usage", "--json"]:
    print(json.dumps({"status": "SUCCESS", "command": {"name": "usage", "data": {"groups": [{"name": "Gemini Models", "buckets": [{"window": "5h", "remaining_fraction": 0.75, "reset_time": "2026-12-04T08:10:35Z"}, {"window": "weekly", "remaining_fraction": 0.94, "reset_time": "2026-12-11T03:10:35Z"}]}]}}}), flush=True)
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
        reply({
            "sessionId": "sess-kept",
            "models": {"currentModelId": "neon-high", "availableModels": [
                {"modelId": "neon-high", "name": "Neon (High)"},
                {"modelId": "neon-low", "name": "Neon (Low)"},
                {"modelId": "orchestrator", "name": "Orchestrator"},
            ]},
            "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}, {"id": "auto"}, {"id": "plan"}]},
            "configOptions": [{"id": "model", "currentValue": "neon"}],
        })
    elif method == "session/load":
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "history"}})
        update({"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "tdd", "description": "Test first"}]})
        reply({})
    elif method == "session/prompt" and "refused" in message["params"]["prompt"][0]["text"]:
        asked = (rpc_id, message["params"]["prompt"][0]["text"])
        update({"sessionUpdate": "tool_call", "toolCallId": "gated", "kind": "execute", "title": "rm -rf build", "status": "pending"})
        send({"jsonrpc": "2.0", "id": "ask", "method": "session/request_permission", "params": {
            "sessionId": "sess-kept",
            "toolCall": {"toolCallId": "gated", "kind": "execute", "title": "rm -rf build"},
            "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}, {"optionId": "deny", "name": "Deny", "kind": "reject_once"}],
        }})
    elif method is None and rpc_id == "ask":
        prompt_id, text = asked
        update({"sessionUpdate": "tool_call_update", "toolCallId": "gated", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "The user denied this command."}}]})
        update({"sessionUpdate": "tool_call", "toolCallId": "parallel", "kind": "execute", "title": "ls", "status": "failed", "rawOutput": {"output": ""}})
        if text.startswith("answer"):
            update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "The command was refused."}})
        send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}})
    elif method == "session/prompt":
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "pong"}})
        reply({"stopReason": "end_turn"})
    elif method == "session/set_mode" and message["params"]["modeId"] == "plan":
        send({"jsonrpc": "2.0", "id": rpc_id, "error": {"code": -32602, "message": "Plan mode is off in this folder."}})
    elif method in ("session/set_mode", "session/set_model", "session/set_config_option"):
        reply({})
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
    assert!(opened.iter().any(|event| matches!(event, SessionEvent::Init { session_id, model } if session_id == "sess-kept" && model == "neon")));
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
    assert!(
        seen.iter().any(|event| matches!(event, SessionEvent::Commands { commands } if commands.iter().any(|c| c.name == "tdd" && c.is_skill()))),
        "available_commands_update during session/load is kept"
    );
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

/// agy takes Ferrite's instructions on `session/new`, and its model,
/// effort and mode by calls on the new session.
#[cfg(unix)]
#[test]
fn agy_is_tuned_on_its_new_session_and_changes_mode_live() {
    let dir = std::env::temp_dir().join(format!("ferrite-acp-agy-{}", std::process::id()));
    let mut session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        model: Some("neon".into()),
        effort: Some("low".into()),
        permission_mode: Some("auto".into()),
        instructions: Some("be brief".into()),
        ..AcpConfig::new(Provider::Gemini)
    })
    .unwrap();
    let opened = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::PermissionMode { .. }));
    assert!(opened.iter().any(|event| matches!(event, SessionEvent::Init { model, .. } if model == "neon")));
    assert!(opened.iter().any(|event| matches!(
        event,
        SessionEvent::Models { models } if models.iter().map(|model| model.value.as_str()).eq(["neon", "orchestrator"])
            && models[0].efforts == ["low", "high"]
    )));
    assert!(matches!(opened.last(), Some(SessionEvent::PermissionMode { mode }) if mode == "auto"));
    session.send("one").unwrap();
    assert!(session.supports_control(ferrite_core::ControlKind::SetPermissionMode));
    let offered: Vec<String> = session.permission_modes().into_iter().map(|m| m.value).collect();
    assert_eq!(
        offered,
        ["default", "auto", "plan"],
        "a session started without --dangerously-skip-permissions never offers it live"
    );
    session
        .control(ferrite_core::SessionControl::SetPermissionMode { mode: "default".into() })
        .unwrap();
    let seen = drain(&session, Duration::from_secs(3), |event| {
        matches!(event, SessionEvent::PermissionMode { mode } if mode == "default")
    });
    assert!(seen.iter().any(|event| matches!(event, SessionEvent::PermissionMode { mode } if mode == "default")));
    session
        .control(ferrite_core::SessionControl::SetPermissionMode { mode: "plan".into() })
        .unwrap();
    let refused = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::ControlRefused { .. }));
    assert!(
        refused.iter().all(|event| !matches!(event, SessionEvent::PermissionMode { .. })),
        "a refused mode is not announced"
    );
    assert!(matches!(refused.last(), Some(SessionEvent::ControlRefused { message, .. }) if message.contains("Plan mode is off")));
    session
        .control(ferrite_core::SessionControl::SetPermissionMode { mode: "dangerously-skip-permissions".into() })
        .unwrap();
    let refused = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::ControlRefused { .. }));
    assert!(matches!(refused.last(), Some(SessionEvent::ControlRefused { message, .. }) if message.contains("only when a session starts")));
    session.set_effort(Some("high")).unwrap().recv().unwrap().unwrap();
    drop(session);
    let sent = requests(&dir);
    let calls: Vec<(&str, &Value)> = sent
        .iter()
        .map(|request| (request["method"].as_str().unwrap_or(""), &request["params"]))
        .collect();
    let new = calls.iter().find(|(method, _)| *method == "session/new").unwrap().1;
    assert_eq!(new["_meta"], json!({"antigravity": {"systemPrompt": {"append": "be brief"}}}));
    let tuned: Vec<(&str, Value)> = calls
        .iter()
        .filter(|(method, _)| method.starts_with("session/set_"))
        .map(|(method, params)| {
            let value = ["modelId", "value", "modeId"].iter().find_map(|key| params.get(*key)).cloned();
            (*method, value.unwrap_or_default())
        })
        .collect();
    assert_eq!(
        tuned,
        [
            ("session/set_model", json!("neon")),
            ("session/set_config_option", json!("low")),
            ("session/set_mode", json!("auto")),
            ("session/set_mode", json!("default")),
            ("session/set_mode", json!("plan")),
            ("session/set_config_option", json!("high")),
        ]
    );
    let prompt = calls.iter().find(|(method, _)| *method == "session/prompt").unwrap().1;
    assert_eq!(prompt["prompt"], json!([{"type": "text", "text": "one"}]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn agy_skips_an_effort_its_model_lacks_and_keeps_a_flag_mode() {
    let dir = std::env::temp_dir().join(format!("ferrite-acp-agy-flag-{}", std::process::id()));
    let mut session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        model: Some("orchestrator".into()),
        effort: Some("high".into()),
        permission_mode: Some("dangerously-skip-permissions".into()),
        ..AcpConfig::new(Provider::Gemini)
    })
    .unwrap();
    let opened = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::PermissionMode { .. }));
    assert!(matches!(opened.last(), Some(SessionEvent::PermissionMode { mode }) if mode == "dangerously-skip-permissions"));
    assert!(
        !session.supports_control(ferrite_core::ControlKind::SetPermissionMode),
        "a session started in a flag-only mode cannot switch modes live"
    );
    assert_eq!(
        session.permission_modes().into_iter().map(|m| m.value).collect::<Vec<_>>(),
        ["dangerously-skip-permissions"]
    );
    session
        .control(ferrite_core::SessionControl::SetPermissionMode { mode: "default".into() })
        .unwrap();
    let refused = drain(&session, Duration::from_secs(3), |event| matches!(event, SessionEvent::ControlRefused { .. }));
    assert!(matches!(refused.last(), Some(SessionEvent::ControlRefused { .. })));
    drop(session);
    let methods: Vec<String> = requests(&dir)
        .iter()
        .filter_map(|request| request["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(methods, ["initialize", "session/new", "session/set_model"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A captured turn replayed through a Session: what the thread draws from
/// it, and what Ferrite answers its permission requests with.
#[cfg(unix)]
fn replayed_turn(fixture: &str) -> (Vec<SessionEvent>, Vec<Value>) {
    use std::os::unix::fs::PermissionsExt;
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let dir = std::env::temp_dir().join(format!("ferrite-acp-replay-{}-{fixture}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("agy");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 1.5.23; exit 0; }}\nexec python3 {} {} {}\n",
            fixtures.join("replay_acp.py").display(),
            fixtures.join(fixture).display(),
            dir.join("requests.jsonl").display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut session = AcpSession::spawn(AcpConfig {
        program: program.display().to_string(),
        ..AcpConfig::new(Provider::Gemini)
    })
    .unwrap();
    session.send("read notes.txt, run ls -1, then make it say hello world").unwrap();
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let Ok(event) = session.events().recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        if let SessionEvent::DecisionRequested { decision } = &event {
            session.respond_to_decision(&decision.id, DecisionAnswer::Allow { input: Value::Null }).unwrap();
        }
        let ended = matches!(event, SessionEvent::TurnEnded { .. });
        seen.push(event);
        if ended {
            break;
        }
    }
    drop(session);
    let sent = requests(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    (seen, sent)
}

/// `agy acp` 1.5.23, captured signed in (`capture_acp.py`): a read, a
/// command and an edit, the last two asked for and allowed.
#[cfg(unix)]
#[test]
fn an_agy_turn_draws_its_thinking_tools_permissions_and_edit() {
    let (seen, sent) = replayed_turn("agy-turn-1.5.23.jsonl");
    assert!(seen.iter().any(|event| matches!(event, SessionEvent::Init { model, .. } if model == "gemini-4-neon")));
    assert!(seen.iter().any(|event| matches!(
        event,
        SessionEvent::Models { models } if models[0].value == "gemini-4-neon"
            && models[0].efforts == ["low", "medium", "high", "xhigh"]
            && models[0].default_effort.as_deref() == Some("high")
    )));
    assert!(seen.iter().any(|event| matches!(event, SessionEvent::PermissionMode { mode } if mode == "default")));
    assert!(seen.iter().any(|event| matches!(event, SessionEvent::ThinkingDelta { text } if text.starts_with("Requested operations"))));
    let started: Vec<(&str, &Value)> = seen
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolStarted { name, input, .. } => Some((name.as_str(), input)),
            _ => None,
        })
        .collect();
    assert_eq!(started.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["Read", "Bash", "Edit"]);
    assert_eq!(started[0].1["file_path"], "/workspace/notes.txt");
    assert_eq!(started[1].1["command"], "ls -1");
    assert_eq!(started[2].1["file_path"], "/workspace/notes.txt");
    let decisions: Vec<(&str, &Value)> = seen
        .iter()
        .filter_map(|event| match event {
            SessionEvent::DecisionRequested { decision } => Some((decision.tool_name.as_str(), &decision.input)),
            _ => None,
        })
        .collect();
    assert_eq!(decisions.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["Bash", "Edit"]);
    assert_eq!(
        (&decisions[1].1["old_string"], &decisions[1].1["new_string"]),
        (&json!("hello"), &json!("hello world"))
    );
    assert!(seen.iter().any(|event| matches!(
        event,
        SessionEvent::ToolCompleted { result: ToolResult::Command { stdout, exit_code: Some(0), .. }, .. }
            if stdout.ends_with("Command output:\nnotes.txt\r\n")
    )));
    assert!(seen.iter().any(|event| matches!(
        event,
        SessionEvent::FileChanges { id, edits }
            if id == "call_2203903479156872752" && edits[0].path == "/workspace/notes.txt"
    )));
    assert!(seen.iter().any(|event| matches!(event, SessionEvent::ContextUsage { total_tokens: 13116, .. })));
    assert!(matches!(seen.last(), Some(SessionEvent::TurnEnded { outcome: TurnOutcome::Completed, .. })));
    let answers: Vec<(&Value, &Value)> = sent
        .iter()
        .filter(|sent| sent.get("method").is_none())
        .map(|sent| (&sent["id"], &sent["result"]["outcome"]["optionId"]))
        .collect();
    assert_eq!(answers, [(&json!("1"), &json!("allow")), (&json!("2"), &json!("allow"))]);
}

/// `agy acp` stops its whole run when Ferrite refuses a call, failing a
/// parallel call it reports late, and still ends the prompt with `end_turn`.
/// A turn that ends there was cut short; one that goes on to say something
/// completed.
#[cfg(unix)]
#[test]
fn a_turn_that_stops_on_a_refusal_is_interrupted() {
    let dir = std::env::temp_dir().join(format!("ferrite-acp-refused-{}", std::process::id()));
    let mut session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        ..AcpConfig::new(Provider::Gemini)
    })
    .unwrap();
    let mut refused_turn = |prompt: &str| {
        session.send(prompt).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match session.events().recv_timeout(Duration::from_millis(50)) {
                Ok(SessionEvent::DecisionRequested { decision }) => session
                    .respond_to_decision(&decision.id, DecisionAnswer::Deny { message: "no".into() })
                    .unwrap(),
                Ok(SessionEvent::TurnEnded { outcome, .. }) => return Some(outcome),
                _ => {}
            }
        }
        None
    };
    assert_eq!(refused_turn("stop when refused"), Some(TurnOutcome::Interrupted));
    assert_eq!(refused_turn("answer when refused"), Some(TurnOutcome::Completed));
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn queued_prompts_drain_in_order_and_can_be_cancelled() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("ferrite-acp-queue-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gate = dir.join("release");
    let program = dir.join("agent");
    std::fs::write(
        &program,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time
if "--version" in sys.argv[1:]:
    print("stub 1.2.3", flush=True)
    raise SystemExit(0)
if sys.argv[1:3] == ["usage", "--json"]:
    raise SystemExit(0)
log = open(os.path.join(os.path.dirname(sys.argv[0]), "requests.jsonl"), "a")
def send(m):
    print(json.dumps(m), flush=True)
for line in sys.stdin:
    m = json.loads(line)
    log.write(line); log.flush()
    method, rpc_id = m.get("method"), m.get("id")
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": rpc_id, "result": {{"protocolVersion": 1}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": rpc_id, "result": {{"sessionId": "s1", "modes": {{"currentModeId": "default", "availableModes": [{{"id": "default"}}]}}}}}})
    elif method == "session/prompt":
        text = m["params"]["prompt"][0]["text"]
        if text == "first":
            while not os.path.exists({:?}):
                time.sleep(0.01)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": "s1", "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "echo:" + text}}}}}}}})
        send({{"jsonrpc": "2.0", "id": rpc_id, "result": {{"stopReason": "end_turn"}}}})
"#,
            gate.display().to_string()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut session = AcpSession::spawn(AcpConfig {
        program: program.display().to_string(),
        ..AcpConfig::new(Provider::Grok)
    })
    .unwrap();
    assert!(!session.steers());
    let _ = drain(&session, Duration::from_secs(3), |event| {
        matches!(event, SessionEvent::PermissionMode { .. })
    });

    session.send("first").unwrap();
    session.enqueue("q-2", "second").unwrap();
    session.enqueue("q-3", "third").unwrap();
    session.cancel_queued("q-2").unwrap();

    let pre = drain(&session, Duration::from_secs(3), |event| {
        matches!(
            event,
            SessionEvent::Queue(ferrite_core::QueueEvent::Cancelled { id, cancelled: true, .. })
                if id == "q-2"
        )
    });
    assert!(pre.iter().any(|event| matches!(
        event,
        SessionEvent::Queue(ferrite_core::QueueEvent::Accepted(item)) if item.client_id == "q-3"
    )));

    std::fs::write(&gate, "go").unwrap();
    let mut ends = 0;
    let post = drain(&session, Duration::from_secs(5), |event| {
        if matches!(event, SessionEvent::TurnEnded { .. }) {
            ends += 1;
        }
        ends == 2
    });
    assert!(post.iter().any(|event| matches!(
        event,
        SessionEvent::Queue(ferrite_core::QueueEvent::Started { client_id, .. })
            if client_id == "q-3"
    )));
    let replies: Vec<&str> = post
        .iter()
        .filter_map(|event| match event {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies, ["echo:first", "echo:third"]);
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn agy_mid_turn_enqueue_steers_natively_and_suppresses_handoff_turn_end() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("ferrite-acp-steer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gate = dir.join("finish");
    let program = dir.join("agent");
    // Mirrors real `agy acp` 1.5.25 steering wire behavior: a second
    // `session/prompt` sent mid-turn immediately resolves the superseded
    // prompt id with `end_turn` while open tools and later text continue under
    // the new prompt id; `session/cancel` resolves the active steering id with
    // `cancelled`.
    std::fs::write(
        &program,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys, threading, time
if "--version" in sys.argv[1:]:
    print("1.5.25", flush=True)
    raise SystemExit(0)
if sys.argv[1:3] == ["usage", "--json"]:
    raise SystemExit(0)
lock = threading.Lock()
state = {{"active_id": None, "steers": [], "cancelled": False}}
gate = {gate:?}
def send(m):
    with lock:
        print(json.dumps(m), flush=True)
def run_turn(initial_id, text):
    send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": "s1", "update": {{"sessionUpdate": "tool_call", "toolCallId": "tc-1", "name": "run_command", "kind": "execute", "title": "sleep 3", "status": "in_progress"}}}}}})
    while not os.path.exists(gate) and not state["cancelled"]:
        time.sleep(0.01)
    with lock:
        owner = state["active_id"]
        steers = list(state["steers"])
        cancelled = state["cancelled"]
        state["active_id"] = None
        state["steers"].clear()
        state["cancelled"] = False
    send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": "s1", "update": {{"sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "name": "run_command", "kind": "execute", "title": "sleep 3", "status": "completed", "rawOutput": {{"output": "ok", "exit_code": 0}}}}}}}})
    if cancelled:
        send({{"jsonrpc": "2.0", "id": owner, "result": {{"stopReason": "cancelled"}}}})
    else:
        reply = "+".join([text] + steers)
        send({{"jsonrpc": "2.0", "method": "session/update", "params": {{"sessionId": "s1", "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": reply}}}}}}}})
        send({{"jsonrpc": "2.0", "id": owner, "result": {{"stopReason": "end_turn"}}}})
for line in sys.stdin:
    m = json.loads(line)
    method, rpc_id = m.get("method"), m.get("id")
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": rpc_id, "result": {{"protocolVersion": 1}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": rpc_id, "result": {{"sessionId": "s1", "modes": {{"currentModeId": "default", "availableModes": [{{"id": "default"}}]}}}}}})
    elif method == "session/prompt":
        text = m["params"]["prompt"][0]["text"]
        with lock:
            prev = state["active_id"]
            state["active_id"] = rpc_id
            if prev is not None:
                state["steers"].append(text)
        if prev is not None:
            send({{"jsonrpc": "2.0", "id": prev, "result": {{"stopReason": "end_turn"}}}})
        else:
            threading.Thread(target=run_turn, args=(rpc_id, text), daemon=True).start()
    elif method == "session/cancel":
        with lock:
            state["cancelled"] = True
"#,
            gate = gate.display().to_string()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut session = AcpSession::spawn(AcpConfig {
        program: program.display().to_string(),
        ..AcpConfig::new(Provider::Gemini)
    })
    .unwrap();
    assert!(session.steers());
    let _ = drain(&session, Duration::from_secs(3), |event| {
        matches!(event, SessionEvent::PermissionMode { .. })
    });

    // Turn 1: two mid-turn steers supersede prior prompt RPCs without ending
    // the turn early; tool completion and final text arrive before one TurnEnded.
    session.send("start").unwrap();
    let _ = drain(&session, Duration::from_secs(3), |event| {
        matches!(event, SessionEvent::ToolStarted { id, .. } if id == "tc-1")
    });
    session.enqueue("s-1", "apple").unwrap();
    session.enqueue("s-2", "mango").unwrap();

    let mid = drain(&session, Duration::from_millis(250), |_| false);
    assert!(
        !mid.iter().any(|event| matches!(event, SessionEvent::TurnEnded { .. })),
        "superseded prompt handoffs must not end the active turn: {mid:?}"
    );
    assert!(mid.iter().any(|event| matches!(
        event,
        SessionEvent::Queue(ferrite_core::QueueEvent::Started { client_id, .. })
            if client_id == "s-1"
    )));
    assert!(mid.iter().any(|event| matches!(
        event,
        SessionEvent::Queue(ferrite_core::QueueEvent::Started { client_id, .. })
            if client_id == "s-2"
    )));

    std::fs::write(&gate, "go").unwrap();
    let post = drain(&session, Duration::from_secs(5), |event| {
        matches!(event, SessionEvent::TurnEnded { .. })
    });
    let ended: Vec<_> = post
        .iter()
        .filter(|event| matches!(event, SessionEvent::TurnEnded { .. }))
        .collect();
    assert_eq!(ended.len(), 1);
    assert!(matches!(
        ended[0],
        SessionEvent::TurnEnded { outcome: TurnOutcome::Completed, .. }
    ));
    assert!(post.iter().any(|event| matches!(
        event,
        SessionEvent::ToolCompleted { id, .. } if id == "tc-1"
    )));
    assert!(post.iter().any(|event| matches!(
        event,
        SessionEvent::TextDelta { text } if text == "start+apple+mango"
    )));

    // Turn 2: steer + interrupt cancels cleanly with a single Interrupted TurnEnded.
    let _ = std::fs::remove_file(&gate);
    session.send("long").unwrap();
    let _ = drain(&session, Duration::from_secs(3), |event| {
        matches!(event, SessionEvent::ToolStarted { id, .. } if id == "tc-1")
    });
    session.enqueue("s-3", "grape").unwrap();
    let _ = drain(&session, Duration::from_millis(150), |_| false);
    session.interrupt().unwrap();
    let cancelled = drain(&session, Duration::from_secs(5), |event| {
        matches!(event, SessionEvent::TurnEnded { .. })
    });
    assert!(matches!(
        cancelled.last(),
        Some(SessionEvent::TurnEnded { outcome: TurnOutcome::Interrupted, .. })
    ));

    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn agy_session_reports_plan_rate_limits_from_usage_cli() {
    use ferrite_core::LimitWindow;
    let dir = std::env::temp_dir().join(format!("ferrite-acp-limits-{}", std::process::id()));
    let session = AcpSession::spawn(AcpConfig {
        program: stub(&dir).display().to_string(),
        ..AcpConfig::new(Provider::Gemini)
    })
    .unwrap();
    let seen = drain(&session, Duration::from_secs(3), |event| {
        matches!(event, SessionEvent::RateLimits(_))
    });
    assert!(seen.iter().any(|event| matches!(
        event,
        SessionEvent::RateLimits(limits)
            if limits.get(&LimitWindow::five_hour()).is_some_and(|five| (five.used_fraction - 0.25).abs() < 0.01)
                && limits.get(&LimitWindow::weekly()).is_some_and(|week| (week.used_fraction - 0.06).abs() < 0.01)
    )));
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn real_agy_subagent_fixture_populates_activity_and_invocations() {
    use crate::providers::antigravity::subagents::BrainScanner;
    use ferrite_core::activity::{Activity, ActivityInput, AgentStatus};

    let brain = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/subagents/antigravity");
    let root = "dacaf294-bd60-45f4-9e16-b3dcabe67b43";
    let child = "55cb13b4-8a35-405b-b2bc-59972eaf752f";

    let mut router = activity::Router::new(Provider::Gemini, true);
    router.identify_root(root);

    let mut act = Activity::default();
    let at = Instant::now();
    act.apply(ActivityInput::Connect { generation: 1 });

    let apply = |act: &mut Activity, events: Vec<SessionEvent>| {
        for ev in events {
            match ev {
                SessionEvent::Activity(ae) => {
                    act.apply(ActivityInput::Observe {
                        generation: 1,
                        event: ae,
                        at,
                    });
                }
                other => {
                    act.apply(ActivityInput::Main {
                        input: ferrite_core::transcript::Input::Event(other),
                        at,
                    });
                }
            }
        }
    };

    apply(
        &mut act,
        router.observe_notification(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": root,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call_5389696304771759584",
                    "name": "invoke_subagent",
                    "kind": "other",
                    "title": "Run invoke_subagent",
                    "status": "in_progress",
                    "rawInput": {
                        "Model": "flash_lite",
                        "Prompt": "Read hello.txt using read_file and reply with its exact contents.",
                        "Role": "File Reader",
                        "TypeName": "research"
                    }
                }
            }
        })),
    );
    apply(
        &mut act,
        router.observe_notification(&json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": root,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call_5389696304771759584",
                    "name": "invoke_subagent",
                    "kind": "other",
                    "status": "completed"
                }
            }
        })),
    );

    let mut scanner = BrainScanner::new(brain, root.to_string(), false);
    for ext in scanner.poll() {
        apply(&mut act, router.reconcile_external(ext));
    }

    let view = act.view();
    assert_eq!(view.children().len(), 1);
    let agent = &view.children()[0];
    assert_eq!(agent.info().name.as_deref(), Some("File Reader"));
    assert_eq!(agent.info().kind.as_deref(), Some("research"));
    assert_eq!(agent.status(), AgentStatus::Idle);
    assert_eq!(agent.ran().map(|r| r.took.as_millis()), Some(1000));

    let invocations: Vec<String> = view.invocations().map(|(id, _)| id).collect();
    assert!(invocations.contains(&"call_5389696304771759584".to_string()));
    assert!(invocations.contains(&child.to_string()));

    let main_tools: Vec<&str> = view
        .main()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|b| match &b.body {
            ferrite_core::transcript::Body::Tool(t) => Some(t.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(main_tools, ["Agent"]);
}

#[test]
fn parallel_and_reused_agy_subagents_correlate_and_resume_cleanly() {
    use crate::providers::antigravity::subagents::BrainScanner;
    use ferrite_core::activity::{Activity, ActivityInput, AgentStatus};

    let brain_buf = std::env::temp_dir().join(format!("ferrite-acp-parallel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&brain_buf);
    std::fs::create_dir_all(&brain_buf).unwrap();
    let brain = brain_buf.as_path();
    let root = "root-parallel";

    let write = |rel: &str, body: &str| {
        let p = brain.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    };

    write(
        "root-parallel/.system_generated/subagents/child-a.json",
        r#"{"conversationId":"child-a","subagentDescriptor":{"typeName":"research","role":"Alpha"},"state":"SUBAGENT_STATE_ALIVE","spawnStepIndex":2}"#,
    );
    write(
        "root-parallel/.system_generated/subagents/child-b.json",
        r#"{"conversationId":"child-b","subagentDescriptor":{"typeName":"research","role":"Beta"},"state":"SUBAGENT_STATE_ALIVE","spawnStepIndex":3}"#,
    );
    write(
        "child-a/.system_generated/logs/transcript.jsonl",
        "{\"step_index\":0,\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-12-06T03:00:00Z\",\"content\":\"[Message] sender=root-parallel content=Task A\"}\n{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-06T03:00:02Z\",\"content\":\"Done A\"}\n",
    );
    write(
        "child-b/.system_generated/logs/transcript.jsonl",
        "{\"step_index\":0,\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-12-06T03:00:00Z\",\"content\":\"[Message] sender=root-parallel content=Task B\"}\n{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"status\":\"RUNNING\",\"created_at\":\"2026-12-06T03:00:01Z\",\"thinking\":\"Still working\"}\n",
    );

    let mut router = activity::Router::new(Provider::Gemini, true);
    router.identify_root(root);
    let mut act = Activity::default();
    let at = Instant::now();
    act.apply(ActivityInput::Connect { generation: 1 });
    let apply = |act: &mut Activity, events: Vec<SessionEvent>| {
        for ev in events {
            match ev {
                SessionEvent::Activity(ae) => {
                    act.apply(ActivityInput::Observe { generation: 1, event: ae, at });
                }
                other => {
                    act.apply(ActivityInput::Main {
                        input: ferrite_core::transcript::Input::Event(other),
                        at,
                    });
                }
            }
        }
    };

    for (call_id, role) in [("tc-a", "Alpha"), ("tc-b", "Beta")] {
        apply(
            &mut act,
            router.observe_notification(&json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": root,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": call_id,
                        "name": "invoke_subagent",
                        "kind": "other",
                        "status": "in_progress",
                        "rawInput": { "Role": role, "TypeName": "research" }
                    }
                }
            })),
        );
    }

    let mut scanner = BrainScanner::new(brain.to_path_buf(), root.to_string(), false);
    for ext in scanner.poll() {
        apply(&mut act, router.reconcile_external(ext));
    }

    let view = act.view();
    assert_eq!(view.children().len(), 2);
    let alpha = view.children().into_iter().find(|a| a.info().name.as_deref() == Some("Alpha")).unwrap();
    let beta = view.children().into_iter().find(|a| a.info().name.as_deref() == Some("Beta")).unwrap();
    assert_eq!(alpha.status(), AgentStatus::Idle);
    assert_eq!(beta.status(), AgentStatus::Working);

    write(
        "child-a/.system_generated/logs/transcript.jsonl",
        "{\"step_index\":0,\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-12-06T03:00:00Z\",\"content\":\"[Message] sender=root-parallel content=Task A\"}\n{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-06T03:00:02Z\",\"content\":\"Done A\"}\n{\"step_index\":2,\"type\":\"SYSTEM_MESSAGE\",\"status\":\"DONE\",\"created_at\":\"2026-12-06T03:00:05Z\",\"content\":\"[Message] sender=root-parallel content=Follow up\"}\n",
    );
    for ext in scanner.poll() {
        apply(&mut act, router.reconcile_external(ext));
    }
    let alpha = act.view().children().into_iter().find(|a| a.info().name.as_deref() == Some("Alpha")).unwrap();
    assert_eq!(alpha.status(), AgentStatus::Working);
    let _ = std::fs::remove_dir_all(&brain_buf);
}

#[test]
fn ferrite_mcp_tools_normalize_and_match_auto_approval_in_acp() {
    use super::update::is_offered_ferrite_mcp_tool;

    let call = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_mcp_1",
        "name": "mcp_ferrite_spawn_subagent",
        "kind": "other",
        "title": "Run mcp_ferrite_spawn_subagent",
        "rawInput": {
            "provider": "codex",
            "title": "Rust Auditor",
            "task": "Review parser.rs",
            "toolSummary": "Spawn Rust Auditor"
        }
    });
    let events = notification_events(&json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": { "update": call }
    }));
    match &events[..] {
        [SessionEvent::ToolStarted { id, name, input }] => {
            assert_eq!(id, "call_mcp_1");
            assert_eq!(name, "mcp__ferrite__spawn_subagent");
            assert!(ferrite_core::transcript::tools::starts_subagent(name));
            assert_eq!(input["title"], "Rust Auditor");
            assert_eq!(input["provider"], "codex");
        }
        other => panic!("{other:?}"),
    }

    let offered = vec!["spawn_subagent".to_string(), "spawn_thread".to_string()];
    assert!(is_offered_ferrite_mcp_tool(&call, &offered));
    assert!(is_offered_ferrite_mcp_tool(
        &json!({ "name": "mcp__ferrite__spawn_thread" }),
        &offered
    ));
    assert!(!is_offered_ferrite_mcp_tool(
        &json!({ "name": "mcp_ferrite_unknown_tool" }),
        &offered
    ));
    assert!(!is_offered_ferrite_mcp_tool(
        &json!({ "name": "run_command" }),
        &offered
    ));
}

//! What ACP messages mean as Ferrite's session events: the `session/update`
//! notifications, a `session/prompt` result, and a
//! `session/request_permission` request.
//!
//! ACP names a tool call by `kind` (`read`, `edit`, `delete`, `move`,
//! `search`, `execute`, `think`, `fetch`, `switch_mode`, `other`) and a
//! free-text `title`, and only some agents send `rawInput`. The transcript
//! draws a tool by Claude's names and input keys (`Bash` with `command`,
//! `Read` with `file_path`, `Edit` …), so each call is named and given those
//! keys here, from its kind, its `locations` and its diff content.

use ferrite_core::file_change::text_change_hunks;
use ferrite_core::progress::{PlanStep, ProgressEvent, StepStatus};
use ferrite_core::{
    Decision, DecisionAnswer, DecisionChoice, DecisionDelivery, DecisionKind, DecisionPolicy,
    FileEdit, ModelInfo, SessionCommand, SessionEvent, ToolResult, TurnOutcome,
};
use serde_json::{json, Map, Value};

/// The events one `session/update` (or Grok's `_x.ai/session/prompt_complete`)
/// notification carries. Any other notification carries none.
pub fn notification_events(value: &Value) -> Vec<SessionEvent> {
    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
    let params = value.get("params").unwrap_or(&Value::Null);
    if method == "_x.ai/session/prompt_complete" {
        return vec![SessionEvent::TurnEnded {
            outcome: stop_outcome(
                params.get("stopReason").and_then(Value::as_str).unwrap_or("end_turn"),
                params.get("agentResult").and_then(Value::as_str),
            ),
            cost_usd: None,
        }];
    }
    if method != "session/update" {
        return Vec::new();
    }
    let Some(update) = params.get("update") else {
        return Vec::new();
    };
    match update.get("sessionUpdate").and_then(Value::as_str).unwrap_or("") {
        "agent_message_chunk" => text(update)
            .map(|text| SessionEvent::TextDelta { text })
            .into_iter()
            .collect(),
        "agent_thought_chunk" => text(update)
            .map(|text| SessionEvent::ThinkingDelta { text })
            .into_iter()
            .collect(),
        "tool_call" => tool_call(update),
        "tool_call_update" => tool_call_update(update),
        "plan" => plan(update).into_iter().collect(),
        "usage_update" => usage(update).into_iter().collect(),
        "current_mode_update" => update
            .get("currentModeId")
            .and_then(Value::as_str)
            .map(|mode| SessionEvent::PermissionMode { mode: mode.into() })
            .into_iter()
            .collect(),
        "available_commands_update" => {
            let commands = commands(update.get("availableCommands"));
            if commands.is_empty() {
                Vec::new()
            } else {
                vec![SessionEvent::Commands { commands }]
            }
        }
        _ => Vec::new(),
    }
}

/// How a `session/prompt` response ended its turn.
pub fn response_outcome(value: &Value) -> TurnOutcome {
    if let Some(error) = value.get("error") {
        return TurnOutcome::Error(rpc_error_message(error));
    }
    stop_outcome(
        value
            .pointer("/result/stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn"),
        value.pointer("/result/agentResult").and_then(Value::as_str),
    )
}

fn stop_outcome(reason: &str, detail: Option<&str>) -> TurnOutcome {
    match reason {
        "end_turn" | "max_tokens" | "max_turn_requests" => TurnOutcome::Completed,
        "cancelled" => TurnOutcome::Interrupted,
        _ => TurnOutcome::Error(detail.filter(|detail| !detail.is_empty()).unwrap_or(reason).into()),
    }
}

fn text(update: &Value) -> Option<String> {
    update
        .pointer("/content/text")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// A tool call as the transcript draws one: Claude's name for its kind and
/// the input keys that name draws by, over whatever `rawInput` the agent
/// sent.
pub fn tool_identity(call: &Value) -> (String, Value) {
    let title = call.get("title").and_then(Value::as_str).unwrap_or("");
    let path = first_path(call);
    let diff = diffs(call).next();
    let mut input = match call.get("rawInput") {
        Some(Value::Object(raw)) => raw.clone(),
        _ => Map::new(),
    };
    let mut set = |key: &str, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            input.entry(key).or_insert_with(|| json!(value));
        }
    };
    let name = match call.get("kind").and_then(Value::as_str).unwrap_or("other") {
        "execute" => {
            let command = raw_str(call, "command").unwrap_or(title).to_string();
            set("command", Some(&command));
            "Bash".to_string()
        }
        "read" => {
            set("file_path", path);
            "Read".to_string()
        }
        "edit" => match diff {
            Some(diff) if diff.old.is_none() => {
                set("file_path", Some(diff.path));
                set("content", Some(diff.new));
                "Write".to_string()
            }
            Some(diff) => {
                set("file_path", Some(diff.path));
                set("old_string", diff.old);
                set("new_string", Some(diff.new));
                "Edit".to_string()
            }
            None => {
                set("file_path", path);
                "Edit".to_string()
            }
        },
        "search" => {
            set("pattern", raw_str(call, "pattern").or(raw_str(call, "query")).or(Some(title)));
            set("path", path);
            "Grep".to_string()
        }
        "fetch" => {
            set("url", raw_str(call, "url").or(Some(title)));
            "WebFetch".to_string()
        }
        _ => {
            set("description", Some(title));
            mcp_name(call).unwrap_or_else(|| {
                call.get("toolName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(if title.is_empty() { "tool" } else { title })
                    .to_string()
            })
        }
    };
    (name, Value::Object(input))
}

fn raw_str<'a>(call: &'a Value, key: &str) -> Option<&'a str> {
    call.pointer(&format!("/rawInput/{key}")).and_then(Value::as_str)
}

fn first_path(call: &Value) -> Option<&str> {
    call.pointer("/locations/0/path")
        .and_then(Value::as_str)
        .or_else(|| raw_str(call, "path"))
        .or_else(|| raw_str(call, "file_path"))
}

/// Gemini names an MCP tool's server and tool in `_meta` (0.72.0).
fn mcp_name(call: &Value) -> Option<String> {
    let mcp = call.pointer("/_meta/gemini-cli/mcp")?;
    Some(format!(
        "mcp__{}__{}",
        mcp.get("server_name")?.as_str()?,
        mcp.get("tool_name")?.as_str()?
    ))
}

struct Diff<'a> {
    path: &'a str,
    /// `None` for a file the edit creates.
    old: Option<&'a str>,
    new: &'a str,
}

fn diffs(call: &Value) -> impl Iterator<Item = Diff<'_>> {
    call.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("diff"))
        .filter_map(|block| {
            Some(Diff {
                path: block.get("path").and_then(Value::as_str)?,
                old: block.get("oldText").and_then(Value::as_str).filter(|old| !old.is_empty()),
                new: block.get("newText").and_then(Value::as_str).unwrap_or(""),
            })
        })
}

fn file_edits(call: &Value) -> Vec<FileEdit> {
    diffs(call)
        .map(|diff| FileEdit {
            path: diff.path.to_string(),
            hunks: text_change_hunks(diff.old, diff.new),
        })
        .filter(|edit| !edit.hunks.is_empty())
        .collect()
}

/// The text of a call's `content` blocks, one after another.
fn content_text(call: &Value) -> String {
    call.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.pointer("/content/text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_call(update: &Value) -> Vec<SessionEvent> {
    let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
        return Vec::new();
    };
    let (name, input) = tool_identity(update);
    let mut events = vec![SessionEvent::ToolStarted {
        id: id.into(),
        name,
        input,
    }];
    events.extend(tool_call_update(update));
    events
}

/// A call's update, once its status is final: its result, and the files a
/// diff in it changed.
fn tool_call_update(update: &Value) -> Vec<SessionEvent> {
    let status = update.get("status").and_then(Value::as_str).unwrap_or("");
    if !matches!(status, "completed" | "failed") {
        return Vec::new();
    }
    let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
        return Vec::new();
    };
    let edits = file_edits(update);
    let raw = update.get("rawOutput");
    let text = content_text(update);
    let output = match raw {
        Some(Value::String(raw)) => raw.clone(),
        Some(Value::Null) | None => text.clone(),
        Some(raw) => raw.to_string(),
    };
    let result = if !edits.is_empty() {
        ToolResult::FileEdits {
            edits: edits.clone(),
        }
    } else if let Some(stdout) = raw.and_then(|raw| raw.get("stdout")).and_then(Value::as_str) {
        let raw = raw.unwrap_or(&Value::Null);
        ToolResult::Command {
            stdout: stdout.into(),
            stderr: raw.get("stderr").and_then(Value::as_str).unwrap_or("").into(),
            exit_code: raw.get("exitCode").and_then(Value::as_i64),
            duration_ms: raw.get("durationMs").and_then(Value::as_u64),
        }
    } else if update.get("kind").and_then(Value::as_str) == Some("execute") {
        ToolResult::Command {
            stdout: text,
            stderr: String::new(),
            exit_code: None,
            duration_ms: None,
        }
    } else {
        ToolResult::Opaque
    };
    let mut events = Vec::new();
    if !edits.is_empty() {
        events.push(SessionEvent::FileChanges { id: id.into(), edits });
    }
    events.push(SessionEvent::ToolCompleted {
        id: id.into(),
        output,
        is_error: status == "failed",
        result,
    });
    events
}

fn plan(update: &Value) -> Option<SessionEvent> {
    let steps = update
        .get("entries")?
        .as_array()?
        .iter()
        .filter_map(|entry| {
            Some(PlanStep {
                text: entry.get("content")?.as_str()?.into(),
                status: match entry.get("status").and_then(Value::as_str) {
                    Some("completed") => StepStatus::Completed,
                    Some("in_progress") => StepStatus::InProgress,
                    _ => StepStatus::Pending,
                },
            })
        })
        .collect();
    Some(SessionEvent::Progress {
        event: ProgressEvent::Plan {
            explanation: String::new(),
            steps,
        },
    })
}

/// ACP's `usage_update`: the context window's `used` and `size`.
fn usage(update: &Value) -> Option<SessionEvent> {
    Some(SessionEvent::ContextUsage {
        total_tokens: update.get("used")?.as_u64()?,
        context_window: update.get("size").and_then(Value::as_u64),
    })
}

pub fn commands(value: Option<&Value>) -> Vec<SessionCommand> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|command| {
            Some(SessionCommand {
                name: command.get("name")?.as_str()?.into(),
                description: command
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
                path: None,
                source: None,
            })
        })
        .collect()
}

/// The models a handshake offers: ACP's `models.availableModels` on a
/// session, or Grok's `_meta.modelState` on `initialize`, whose rows carry
/// their reasoning efforts.
pub fn models(result: &Value) -> Vec<ModelInfo> {
    let rows = result
        .pointer("/models/availableModels")
        .or_else(|| result.pointer("/_meta/modelState/availableModels"))
        .and_then(Value::as_array);
    model_rows(rows.map(Vec::as_slice).unwrap_or_default())
}

/// ACP's model rows: `modelId`, `name`, `description`, and Grok's
/// `_meta.reasoningEfforts`.
pub fn model_rows(rows: &[Value]) -> Vec<ModelInfo> {
    rows.iter()
        .filter_map(|row| {
            let value = row.get("modelId")?.as_str()?.to_string();
            let efforts = row
                .pointer("/_meta/reasoningEfforts")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            Some(ModelInfo {
                display: row.get("name").and_then(Value::as_str).unwrap_or(&value).into(),
                detail: row.get("description").and_then(Value::as_str).unwrap_or("").into(),
                resolved: None,
                efforts: efforts
                    .iter()
                    .filter_map(|effort| effort.get("value")?.as_str().map(str::to_string))
                    .collect(),
                default_effort: efforts
                    .iter()
                    .find(|effort| effort.get("default").and_then(Value::as_bool) == Some(true))
                    .and_then(|effort| effort.get("value")?.as_str().map(str::to_string)),
                value,
            })
        })
        .collect()
}

/// A `session/request_permission` as a Decision: its options are its
/// choices, and the call it asks about is named as its tool row is.
pub fn permission_decision(id: &str, params: &Value) -> Decision {
    let call = params.get("toolCall").unwrap_or(&Value::Null);
    let (tool_name, input) = tool_identity(call);
    let suggestions = params
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let option_id = option.get("optionId")?.as_str()?;
            Some(DecisionChoice {
                label: option.get("name").and_then(Value::as_str).unwrap_or(option_id).into(),
                value: json!(option_id),
                standing: option.get("kind").and_then(Value::as_str) == Some("allow_always"),
            })
        })
        .collect();
    Decision {
        delivery: DecisionDelivery::Blocking,
        kind: DecisionKind::Approval,
        policy: DecisionPolicy {
            allow: true,
            deny: true,
            prefer_deny: false,
            interaction_required: false,
        },
        id: id.into(),
        tool_use_id: call.get("toolCallId").and_then(Value::as_str).unwrap_or("").into(),
        tool_name,
        description: call.get("title").and_then(Value::as_str).unwrap_or("").into(),
        input,
        suggestions,
    }
}

/// The answer to a `session/request_permission`: the option `answer`
/// picks by its ACP kind, or a cancel.
pub fn permission_result(options: &[Value], answer: &DecisionAnswer) -> Value {
    let kind = |kind: &str| {
        options.iter().find_map(|option| {
            (option.get("kind").and_then(Value::as_str) == Some(kind))
                .then(|| option.get("optionId")?.as_str().map(str::to_string))
                .flatten()
        })
    };
    let chosen = match answer {
        DecisionAnswer::Choose { value } => value.as_str().map(str::to_string),
        DecisionAnswer::AllowAlways { .. } => kind("allow_always").or_else(|| kind("allow_once")),
        DecisionAnswer::Allow { .. } => kind("allow_once"),
        DecisionAnswer::Deny { .. } => kind("reject_once"),
        DecisionAnswer::Cancel | DecisionAnswer::Questions { .. } | DecisionAnswer::Form { .. } => None,
    };
    match chosen {
        Some(option_id) => json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// A JSON-RPC error's message, with its `data` when that says more.
pub fn rpc_error_message(error: &Value) -> String {
    let message = error.get("message").and_then(Value::as_str).unwrap_or("the CLI failed");
    let detail = error.get("data").and_then(|data| {
        data.get("message")
            .and_then(Value::as_str)
            .or_else(|| data.as_str())
    });
    match detail {
        Some(detail) if !detail.is_empty() && detail != message => format!("{message}: {detail}"),
        _ => message.into(),
    }
}

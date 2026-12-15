//! Ferrite's local and remote cross-provider spawning tools, offered to every
//! Thread across all providers:
//!
//! - `spawn_subagent` (+ `subagent_status`, `subagent_stop`): runs a child
//!   Session owned by the calling Thread (`Subject::Subagent` in Lineage and
//!   transcript, never a standalone sidebar Thread), on any provider and
//!   optionally on a saved remote machine.
//! - `spawn_thread`: explicitly opens a brand-new standalone Thread in
//!   Ferrite's sidebar (local or remote).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferrite_core::endpoint::Served;
use ferrite_core::provider::Provider;
use ferrite_core::runtime_mode::RuntimeMode;
use ferrite_core::ThreadId;
use serde_json::{json, Value};

use super::super::schema::{
    MachineListParams, SubagentParams, SubagentSendParams, SubagentStartParams, ThreadParams,
    ThreadStartParams,
};
use super::super::Method;
use super::{Answer, Definition, Refusal, Restarting};

pub(super) const NAMES: [&str; 5] = [
    "spawn_subagent",
    "subagent_send",
    "subagent_status",
    "subagent_stop",
    "spawn_thread",
];

const LOCAL_INSTRUCTIONS: &str = "## Ferrite subagents and threads

- Use `spawn_subagent` when spawning a subagent from another provider (`claude`, `codex`, `gemini`, `grok`). It runs inside this Thread's Lineage and transcript without creating a new sidebar Thread, and runs asynchronously by default (completion wakes this Thread; use `subagent_send` for follow-up messages or mid-turn steers).
- Use `spawn_thread` only when a brand-new standalone Thread in Ferrite's sidebar is wanted.
- Never shell out to `ferrite thread start` when spawning a subagent: call `spawn_subagent`.
- A model starting `@` (`@gpu/qwen3-coder`) runs on a model server the user hosts: pass it with provider `claude`, from a Thread of any provider. `ferrite provider list` lists them. It is slow, and its start may wait for its server to start or for a free slot: start it async and wait for its wake.";

const LINKED_INSTRUCTIONS: &str = "## Ferrite subagents and threads

- Use `spawn_subagent` when spawning a subagent from another provider (`claude`, `codex`, `gemini`, `grok`). It runs inside this Thread's Lineage and transcript without creating a new sidebar Thread, and runs asynchronously by default (completion wakes this Thread; use `subagent_send` for follow-up messages or mid-turn steers).
- Use `spawn_thread` only when a brand-new standalone Thread in Ferrite's sidebar is wanted.
- Never shell out to `ferrite thread start` when spawning a subagent: call `spawn_subagent`.
- A model starting `@` (`@gpu/qwen3-coder`) runs on a model server the user hosts: pass it with provider `claude`, from a Thread of any provider. `ferrite provider list` lists them. It is slow, and its start may wait for its server to start or for a free slot: start it async and wait for its wake.
- Pass `machine` to `spawn_subagent` or `spawn_thread` to run on a saved remote machine.";

pub(super) fn instructions(linked_machines: bool) -> &'static str {
    if linked_machines {
        LINKED_INSTRUCTIONS
    } else {
        LOCAL_INSTRUCTIONS
    }
}

const PROVIDERS: [&str; 4] = ["claude", "codex", "gemini", "grok"];
const ROLES: [&str; 6] = [
    "implementation",
    "research",
    "review",
    "design",
    "test",
    "general",
];

const DEFAULT_WAIT: Duration = Duration::from_secs(120);
const MAX_WAIT: Duration = Duration::from_secs(300);
const POLL_INTERVAL: Duration = Duration::from_millis(300);

pub(super) fn definitions(linked_machines: bool) -> Vec<Definition> {
    let mut subagent_props = serde_json::Map::from_iter([
        (
            "task".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 120_000,
                "description": "Self-contained instructions for the subagent."
            }),
        ),
        (
            "provider".into(),
            json!({
                "type": "string",
                "enum": PROVIDERS,
                "description": "Target provider. Omit to inherit this Thread's provider."
            }),
        ),
        (
            "model".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional model id for the chosen provider. One starting `@` is self-hosted, on provider `claude`."
            }),
        ),
        (
            "effort".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional reasoning effort."
            }),
        ),
        (
            "title".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 512,
                "description": "Short label shown in the transcript step row and Lineage popover."
            }),
        ),
        (
            "role".into(),
            json!({
                "type": "string",
                "enum": ROLES,
                "description": "Optional role for the subagent."
            }),
        ),
        (
            "checkout".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional working directory path."
            }),
        ),
        (
            "mode".into(),
            json!({
                "type": "string",
                "enum": ["async", "wait"],
                "description": "Default 'async': return immediately so this Thread stays responsive; completion wakes this Thread. Use 'wait' to block up to `timeoutMs` and return the final summary directly (without cancelling on timeout or pending approval)."
            }),
        ),
        (
            "timeoutMs".into(),
            json!({
                "type": "number",
                "description": "With mode 'wait': wait limit in ms (default 120000, max 300000). Timing out does not cancel the subagent."
            }),
        ),
        (
            "runtimeMode".into(),
            json!({
                "type": "string",
                "enum": ["inherit", "approval-required", "auto-accept-edits", "auto", "full-access"],
                "description": "Optional permission cap, never broader than this Thread's."
            }),
        ),
    ]);
    let mut thread_props = serde_json::Map::from_iter([
        (
            "prompt".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional initial prompt to send to the new Thread."
            }),
        ),
        (
            "title".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "maxLength": 512,
                "description": "Title for the new Thread in the sidebar."
            }),
        ),
        (
            "provider".into(),
            json!({
                "type": "string",
                "enum": PROVIDERS,
                "description": "Target provider for the new Thread."
            }),
        ),
        (
            "model".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional model id. One starting `@` is self-hosted, on provider `claude`."
            }),
        ),
        (
            "effort".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional reasoning effort."
            }),
        ),
        (
            "cwd".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Working directory. Defaults to this Thread's directory locally."
            }),
        ),
        (
            "worktree".into(),
            json!({
                "type": "boolean",
                "description": "Start the new Thread in a fresh git worktree."
            }),
        ),
        (
            "branch".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Branch name when `worktree` is true."
            }),
        ),
        (
            "base".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Base git ref when `worktree` is true."
            }),
        ),
        (
            "project".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Project id."
            }),
        ),
        (
            "focus".into(),
            json!({
                "type": "boolean",
                "description": "Focus the new Thread in Ferrite's window (default false)."
            }),
        ),
        (
            "runtimeMode".into(),
            json!({
                "type": "string",
                "enum": ["inherit", "approval-required", "auto-accept-edits", "auto", "full-access"],
                "description": "Optional permission cap, never broader than this Thread's."
            }),
        ),
    ]);
    if linked_machines {
        subagent_props.insert(
            "machine".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Saved remote machine name or id to run the subagent on without creating a Thread there. Omit for local execution."
            }),
        );
        subagent_props.insert(
            "project".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "With `machine`: project id on the remote machine."
            }),
        );
        thread_props.insert(
            "machine".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Saved remote machine name or id to open the new Thread on."
            }),
        );
    }
    let subagent_desc = if linked_machines {
        "Spawn a subagent owned by this Thread (same or another provider: claude, codex, gemini, grok; locally or on a saved remote machine via `machine`). Appears in this Thread's transcript and Lineage without creating a new Thread in the sidebar. Use `spawn_thread` instead when a standalone sidebar Thread is wanted."
    } else {
        "Spawn a subagent owned by this Thread (same or another provider: claude, codex, gemini, grok). Appears in this Thread's transcript and Lineage without creating a new Thread in the sidebar. Use `spawn_thread` instead when a standalone sidebar Thread is wanted."
    };
    let thread_desc = if linked_machines {
        "Spawn a brand-new standalone Ferrite Thread that appears in the sidebar (locally or on a saved remote machine via `machine`). Use this only when a separate persistent Thread is wanted; use `spawn_subagent` for a subagent inside the current Thread."
    } else {
        "Spawn a brand-new standalone Ferrite Thread that appears in the sidebar. Use this only when a separate persistent Thread is wanted; use `spawn_subagent` for a subagent inside the current Thread."
    };
    let mut defs = vec![
        Definition {
            name: "spawn_subagent".into(),
            description: subagent_desc.into(),
            input_schema: json!({
                "type": "object",
                "properties": Value::Object(subagent_props),
                "required": ["task"]
            }),
        },
        Definition {
            name: "subagent_send".into(),
            description: "Send a follow-up message (or mid-turn steer if still running) to a live subagent started with `spawn_subagent`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "subagentId": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Subagent id returned by `spawn_subagent` (e.g. 'sub-1')."
                    },
                    "message": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 120_000,
                        "description": "Follow-up instructions or steering message for the subagent."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["async", "wait"],
                        "description": "Default 'async': return immediately and wake this Thread when the subagent's turn finishes. Use 'wait' to block up to `timeoutMs` for the reply."
                    },
                    "timeoutMs": {
                        "type": "number",
                        "description": "With mode 'wait': wait limit in ms (default 120000, max 300000). Timing out does not cancel the subagent."
                    }
                },
                "required": ["subagentId", "message"]
            }),
        },
        Definition {
            name: "subagent_status".into(),
            description: "Read the status and final summary of a subagent started with `spawn_subagent`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "subagentId": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Subagent id returned by `spawn_subagent` (e.g. 'sub-1')."
                    }
                },
                "required": ["subagentId"]
            }),
        },
        Definition {
            name: "subagent_stop".into(),
            description: "Stop a running subagent started with `spawn_subagent` without interrupting this Thread.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "subagentId": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Subagent id returned by `spawn_subagent` (e.g. 'sub-1')."
                    }
                },
                "required": ["subagentId"]
            }),
        },
        Definition {
            name: "spawn_thread".into(),
            description: thread_desc.into(),
            input_schema: json!({
                "type": "object",
                "properties": Value::Object(thread_props)
            }),
        },
    ];
    for def in &mut defs {
        super::close(&mut def.input_schema);
    }
    defs
}

pub(super) fn call(
    tool: &str,
    arguments: &Value,
    thread: ThreadId,
    call_id: Option<&str>,
    restarting: &Restarting,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Answer {
    let result = match tool {
        "spawn_subagent" => spawn_subagent(arguments, call_id, restarting, ask),
        "subagent_send" => subagent_send(arguments, restarting, ask),
        "subagent_status" => subagent_status(arguments, ask),
        "subagent_stop" => subagent_stop(arguments, ask),
        "spawn_thread" => spawn_thread(arguments, thread, ask),
        _ => Err(Refusal::failed(format!("Ferrite offers no tool {tool}"))),
    };
    match result {
        Ok(value) => Answer {
            text: value.to_string(),
            is_error: false,
        },
        Err(refusal) => Answer {
            text: json!({ "code": refusal.code, "message": refusal.message }).to_string(),
            is_error: true,
        },
    }
}

fn spawn_subagent(
    arguments: &Value,
    call_id: Option<&str>,
    restarting: &Restarting,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let task = arguments["task"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| invalid("Pass task: what the subagent should do."))?
        .to_string();
    let provider = parse_provider(&arguments["provider"])?;
    let model = opt_str(&arguments["model"]);
    served_on(provider, model.as_deref())?;
    let mode_cap = parse_runtime_mode(&arguments["runtimeMode"])?;
    let machine = resolve_remote_machine(&arguments["machine"], ask)?;
    let wait_mode = arguments["mode"].as_str() == Some("wait");
    let async_mode = !wait_mode;
    let wait_budget = wait_mode.then(|| {
        let ms = arguments["timeoutMs"]
            .as_f64()
            .map_or(DEFAULT_WAIT.as_millis() as f64, |v| v.max(1.0));
        Duration::from_millis(ms as u64).min(MAX_WAIT)
    });

    let started = ask(Method::SubagentStart(SubagentStartParams {
        thread: None,
        task,
        provider,
        model,
        effort: opt_str(&arguments["effort"]),
        title: opt_str(&arguments["title"]),
        role: opt_str(&arguments["role"]),
        machine,
        project: opt_str(&arguments["project"]),
        checkout: opt_str(&arguments["checkout"]).map(PathBuf::from),
        mode: mode_cap,
        call_id: call_id.filter(|id| !id.is_empty()).map(str::to_string),
        notify: async_mode,
    }))?;
    let info = &started["subagent"];
    let Some(budget) = wait_budget else {
        return Ok(format_subagent(info, false));
    };
    let subagent_id = info["id"]
        .as_str()
        .ok_or_else(|| Refusal::failed("subagent.start returned no subagent id"))?
        .to_string();
    wait_subagent(&subagent_id, budget, restarting, ask)
}

fn wait_subagent(
    subagent_id: &str,
    budget: Duration,
    restarting: &Restarting,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let deadline = Instant::now() + budget;
    loop {
        let read = ask(Method::SubagentGet(SubagentParams {
            thread: None,
            subagent: subagent_id.to_string(),
            notify: false,
        }))?;
        let info = &read["subagent"];
        if is_terminal(info) {
            return Ok(format_subagent(info, false));
        }
        if info["has_pending_decision"].as_bool() == Some(true) {
            let ack = ask(Method::SubagentGet(SubagentParams {
                thread: None,
                subagent: subagent_id.to_string(),
                notify: true,
            }))?;
            let latest = &ack["subagent"];
            return Ok(format_subagent(latest, false));
        }
        let left = restarting.left(deadline);
        if left.is_zero() {
            let ack = ask(Method::SubagentGet(SubagentParams {
                thread: None,
                subagent: subagent_id.to_string(),
                notify: true,
            }))?;
            let latest = &ack["subagent"];
            let timed_out = !is_terminal(latest);
            return Ok(format_subagent(latest, timed_out));
        }
        std::thread::sleep(left.min(POLL_INTERVAL));
    }
}

fn subagent_send(
    arguments: &Value,
    restarting: &Restarting,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let id = opt_str(&arguments["subagentId"])
        .ok_or_else(|| invalid("Pass subagentId returned by spawn_subagent."))?;
    let message = arguments["message"]
        .as_str()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| invalid("Pass message: what to send to the subagent."))?
        .to_string();
    let wait_mode = arguments["mode"].as_str() == Some("wait");
    let wait_budget = wait_mode.then(|| {
        let ms = arguments["timeoutMs"]
            .as_f64()
            .map_or(DEFAULT_WAIT.as_millis() as f64, |v| v.max(1.0));
        Duration::from_millis(ms as u64).min(MAX_WAIT)
    });
    let sent = ask(Method::SubagentSend(SubagentSendParams {
        thread: None,
        subagent: id.clone(),
        message,
        notify: !wait_mode,
    }))?;
    let info = &sent["subagent"];
    let Some(budget) = wait_budget else {
        return Ok(format_subagent(info, false));
    };
    wait_subagent(&id, budget, restarting, ask)
}

fn subagent_status(
    arguments: &Value,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let id = opt_str(&arguments["subagentId"])
        .ok_or_else(|| invalid("Pass subagentId returned by spawn_subagent."))?;
    let read = ask(Method::SubagentGet(SubagentParams {
        thread: None,
        subagent: id,
        notify: false,
    }))?;
    Ok(format_subagent(&read["subagent"], false))
}

fn subagent_stop(
    arguments: &Value,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let id = opt_str(&arguments["subagentId"])
        .ok_or_else(|| invalid("Pass subagentId returned by spawn_subagent."))?;
    let stopped = ask(Method::SubagentStop(SubagentParams {
        thread: None,
        subagent: id,
        notify: false,
    }))?;
    Ok(format_subagent(&stopped["subagent"], false))
}

fn spawn_thread(
    arguments: &Value,
    caller_thread: ThreadId,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let provider = parse_provider(&arguments["provider"])?;
    let mode = parse_runtime_mode(&arguments["runtimeMode"])?;
    let machine = resolve_remote_machine(&arguments["machine"], ask)?;
    let model = opt_str(&arguments["model"]);
    let effort = opt_str(&arguments["effort"]);

    let opt_cwd = opt_str(&arguments["cwd"]);
    let need_cwd = opt_cwd.is_none() && machine.is_none();
    let need_provider = provider.is_none() && (model.is_some() || effort.is_some());
    let caller_info = if need_cwd || need_provider {
        Some(ask(Method::ThreadGet(ThreadParams {
            thread: caller_thread,
        }))?)
    } else {
        None
    };

    let cwd = match opt_cwd {
        Some(dir) => PathBuf::from(dir),
        None if machine.is_some() => PathBuf::new(),
        None => caller_info
            .as_ref()
            .and_then(|current| {
                current["thread"]["cwd"]
                    .as_str()
                    .or_else(|| current["thread"]["worktree"].as_str())
                    .map(PathBuf::from)
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from(".")),
    };

    let effective_provider = match provider {
        Some(p) => Some(p),
        None if need_provider => caller_info
            .as_ref()
            .and_then(|current| serde_json::from_value::<Provider>(current["thread"]["provider"].clone()).ok()),
        None => None,
    };
    served_on(effective_provider, model.as_deref())?;
    let args = provider_cli_args(effective_provider, model.as_deref(), effort.as_deref());

    let started = ask(Method::ThreadStart(ThreadStartParams {
        cwd,
        provider,
        worktree: arguments["worktree"].as_bool().unwrap_or(false),
        title: opt_str(&arguments["title"]),
        focus: arguments["focus"].as_bool().unwrap_or(false),
        args,
        branch: opt_str(&arguments["branch"]),
        base: opt_str(&arguments["base"]),
        project: opt_str(&arguments["project"]),
        machine: machine.clone(),
        ready: false,
        timeout_ms: None,
        resume: None,
        env: BTreeMap::new(),
        launcher: Vec::new(),
        owner: None,
        request: None,
        prompt: opt_str(&arguments["prompt"]),
        mode,
        delegated_from: None,
    }))?;
    let thread = &started["thread"];
    Ok(json!({
        "threadId": thread["thread"],
        "title": thread["title"],
        "provider": thread["provider"],
        "machine": machine,
        "cwd": thread["cwd"],
        "worktree": thread["worktree"],
        "branch": thread["branch"],
    }))
}

fn provider_cli_args(
    provider: Option<Provider>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    match provider {
        Some(Provider::Codex) => {
            if let Some(model) = model {
                args.extend(["-m".into(), model.to_string()]);
            }
            if let Some(effort) = effort {
                args.extend(["-c".into(), format!("model_reasoning_effort={effort}")]);
            }
        }
        Some(Provider::Claude | Provider::Grok | Provider::Gemini) | None => {
            if let Some(model) = model {
                args.extend(["--model".into(), model.to_string()]);
            }
            if let Some(effort) = effort {
                args.extend(["--effort".into(), effort.to_string()]);
            }
        }
    }
    args
}

fn resolve_remote_machine(
    value: &Value,
    ask: &dyn Fn(Method) -> Result<Value, Refusal>,
) -> Result<Option<String>, Refusal> {
    let Some(named) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if named.eq_ignore_ascii_case("local") {
        return Ok(None);
    }
    if let Ok(here) = ask(Method::MachineList(MachineListParams::default())) {
        if here["server_id"].as_str() == Some(named) {
            return Ok(None);
        }
    }
    Ok(Some(named.to_string()))
}

fn format_subagent(info: &Value, wait_timed_out: bool) -> Value {
    let ended = is_terminal(info);
    let waiting = info["has_pending_decision"].as_bool() == Some(true);
    let next = if ended {
        Value::Null
    } else if waiting {
        json!("Subagent is waiting on user approval or input. End your turn so the user can answer.")
    } else if wait_timed_out {
        json!("Wait timed out; subagent is still running and will wake this Thread when it finishes.")
    } else {
        json!("Subagent is running; completion will wake this Thread. Do not poll in a loop.")
    };
    let mut out = json!({
        "subagentId": info["id"],
        "parentThreadId": info["parent"],
        "provider": info["provider"],
        "model": info["model"],
        "machine": info["machine"],
        "title": info["title"],
        "status": info["status"],
        "summary": info["summary"],
        "error": info["error"],
        "hasPendingDecision": waiting,
        "canMessage": info["can_message"].as_bool().unwrap_or(false),
        "elapsedMs": info["elapsed_ms"],
        "waitTimedOut": wait_timed_out,
    });
    if !next.is_null() {
        out["next"] = next;
    }
    out
}

fn is_terminal(info: &Value) -> bool {
    matches!(
        info["status"].as_str(),
        Some("completed" | "failed" | "interrupted")
    )
}

fn parse_provider(value: &Value) -> Result<Option<Provider>, Refusal> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) => serde_json::from_value::<Provider>(json!(s))
            .map(Some)
            .map_err(|_| invalid(format!("Unknown provider '{s}'. Use claude, codex, gemini, or grok."))),
        other => Err(invalid(format!("Expected provider string, got {other}."))),
    }
}

fn parse_runtime_mode(value: &Value) -> Result<Option<RuntimeMode>, Refusal> {
    match value.as_str() {
        None | Some("inherit") => Ok(None),
        Some("approval-required") => Ok(Some(RuntimeMode::ApprovalRequired)),
        Some("auto-accept-edits") => Ok(Some(RuntimeMode::AutoAcceptEdits)),
        Some("auto") => Ok(Some(RuntimeMode::Auto)),
        Some("full-access") => Ok(Some(RuntimeMode::FullAccess)),
        Some(other) => Err(invalid(format!("Unknown runtimeMode '{other}'."))),
    }
}

fn opt_str(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A self-hosted model runs on Claude alone: on another provider it is
/// refused here, before anything starts. One whose provider is inherited
/// is the Server's to refuse.
fn served_on(provider: Option<Provider>, model: Option<&str>) -> Result<(), Refusal> {
    match (provider, model) {
        (Some(provider), Some(model)) => Served::parse(provider, model).map(drop).map_err(invalid),
        _ => Ok(()),
    }
}

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal {
        code: "invalid_request".into(),
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn definitions_close_schemas_and_expose_both_spawning_tools() {
        let local_defs = definitions(false);
        let names: Vec<&str> = local_defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "spawn_subagent",
                "subagent_send",
                "subagent_status",
                "subagent_stop",
                "spawn_thread",
            ]
        );
        for def in &local_defs {
            assert_eq!(def.input_schema["additionalProperties"], json!(false), "{}", def.name);
        }
        assert!(local_defs[0].input_schema["properties"].get("machine").is_none());
        assert!(local_defs[4].input_schema["properties"].get("machine").is_none());
        let linked_defs = definitions(true);
        assert!(linked_defs[0].input_schema["properties"].get("machine").is_some());
        assert!(linked_defs[4].input_schema["properties"].get("machine").is_some());
    }

    #[test]
    fn spawn_subagent_defaults_to_async_and_forwards_remote_provider_and_call_id() {
        let seen = RefCell::new(Vec::new());
        let ask = |method: Method| -> Result<Value, Refusal> {
            seen.borrow_mut().push(method.clone());
            match method {
                Method::MachineList(_) => Ok(json!({ "server_id": "local-srv", "machines": [] })),
                Method::SubagentStart(params) => {
                    assert_eq!(params.provider, Some(Provider::Codex));
                    assert_eq!(params.machine.as_deref(), Some("build-box"));
                    assert_eq!(params.call_id.as_deref(), Some("toolu_99"));
                    assert!(params.notify, "default mode must be async with wake notify");
                    Ok(json!({
                        "subagent": {
                            "id": "sub-1",
                            "parent": 7,
                            "provider": "codex",
                            "machine": "build-box",
                            "title": "Build check on build-box",
                            "status": "working",
                            "has_pending_decision": false,
                            "can_message": true,
                            "elapsed_ms": 12
                        }
                    }))
                }
                other => panic!("unexpected method {other:?}"),
            }
        };

        let answer = call(
            "spawn_subagent",
            &json!({
                "task": "Run cargo check",
                "provider": "codex",
                "machine": "build-box",
                "title": "Build check"
            }),
            ThreadId::new(7),
            Some("toolu_99"),
            &Default::default(),
            &ask,
        );
        assert!(!answer.is_error, "{}", answer.text);
        let parsed: Value = serde_json::from_str(&answer.text).unwrap();
        assert_eq!(parsed["subagentId"], "sub-1");
        assert_eq!(parsed["status"], "working");
        assert_eq!(parsed["machine"], "build-box");
        assert!(parsed["next"].as_str().unwrap().contains("wake"));
    }

    #[test]
    fn subagent_send_defaults_to_async_and_supports_wait_mode() {
        let ask_async = |method: Method| -> Result<Value, Refusal> {
            match method {
                Method::SubagentSend(params) => {
                    assert_eq!(params.subagent, "sub-1");
                    assert_eq!(params.message, "Also run clippy");
                    assert!(params.notify);
                    Ok(json!({
                        "subagent": {
                            "id": "sub-1",
                            "parent": 7,
                            "provider": "gemini",
                            "title": "Check",
                            "status": "working",
                            "has_pending_decision": false,
                            "can_message": true,
                            "elapsed_ms": 5
                        }
                    }))
                }
                other => panic!("unexpected method {other:?}"),
            }
        };
        let async_ans = call(
            "subagent_send",
            &json!({ "subagentId": "sub-1", "message": "Also run clippy" }),
            ThreadId::new(7),
            None,
            &Default::default(),
            &ask_async,
        );
        assert!(!async_ans.is_error, "{}", async_ans.text);
        let parsed: Value = serde_json::from_str(&async_ans.text).unwrap();
        assert_eq!(parsed["status"], "working");
        assert!(parsed["next"].as_str().unwrap().contains("wake"));

        let ask_wait = |method: Method| -> Result<Value, Refusal> {
            match method {
                Method::SubagentSend(params) => {
                    assert!(!params.notify);
                    Ok(json!({
                        "subagent": {
                            "id": "sub-1",
                            "parent": 7,
                            "provider": "gemini",
                            "title": "Check",
                            "status": "working",
                            "has_pending_decision": false,
                            "can_message": true,
                            "elapsed_ms": 5
                        }
                    }))
                }
                Method::SubagentGet(_) => Ok(json!({
                    "subagent": {
                        "id": "sub-1",
                        "parent": 7,
                        "provider": "gemini",
                        "title": "Check",
                        "status": "completed",
                        "summary": "Clippy clean.",
                        "has_pending_decision": false,
                        "can_message": true,
                        "elapsed_ms": 20
                    }
                })),
                other => panic!("unexpected method {other:?}"),
            }
        };
        let wait_ans = call(
            "subagent_send",
            &json!({ "subagentId": "sub-1", "message": "Also run clippy", "mode": "wait", "timeoutMs": 500 }),
            ThreadId::new(7),
            None,
            &Default::default(),
            &ask_wait,
        );
        assert!(!wait_ans.is_error, "{}", wait_ans.text);
        let parsed: Value = serde_json::from_str(&wait_ans.text).unwrap();
        assert_eq!(parsed["status"], "completed");
        assert_eq!(parsed["summary"], "Clippy clean.");
    }

    #[test]
    fn spawn_subagent_wait_returns_when_decision_pending_or_completed() {
        let polls = RefCell::new(0usize);
        let notified = RefCell::new(false);
        let ask = |method: Method| -> Result<Value, Refusal> {
            match method {
                Method::SubagentStart(params) => {
                    assert!(!params.notify);
                    Ok(json!({ "subagent": { "id": "sub-2", "parent": 3, "provider": "claude", "title": "Check", "status": "working", "has_pending_decision": false, "elapsed_ms": 1 } }))
                }
                Method::SubagentGet(params) => {
                    if params.notify {
                        *notified.borrow_mut() = true;
                    }
                    let mut count = polls.borrow_mut();
                    *count += 1;
                    Ok(json!({
                        "subagent": {
                            "id": "sub-2",
                            "parent": 3,
                            "provider": "claude",
                            "title": "Check",
                            "status": "waiting",
                            "has_pending_decision": true,
                            "elapsed_ms": 50
                        }
                    }))
                }
                other => panic!("unexpected {other:?}"),
            }
        };

        let answer = call(
            "spawn_subagent",
            &json!({ "task": "Edit file", "provider": "claude", "mode": "wait", "timeoutMs": 500 }),
            ThreadId::new(3),
            None,
            &Default::default(),
            &ask,
        );
        assert!(!answer.is_error, "{}", answer.text);
        assert!(*notified.borrow(), "must register async wake when yielding for approval");
        let parsed: Value = serde_json::from_str(&answer.text).unwrap();
        assert_eq!(parsed["hasPendingDecision"], true);
        assert!(parsed["next"].as_str().unwrap().contains("approval"));
    }

    #[test]
    fn spawn_thread_inherits_local_cwd_and_maps_provider_args() {
        let ask = |method: Method| -> Result<Value, Refusal> {
            match method {
                Method::ThreadGet(params) => {
                    assert_eq!(params.thread, ThreadId::new(5));
                    Ok(json!({ "thread": { "thread": 5, "cwd": "/repo/app", "provider": "claude" } }))
                }
                Method::ThreadStart(params) => {
                    assert_eq!(params.cwd, PathBuf::from("/repo/app"));
                    assert_eq!(params.provider, Some(Provider::Codex));
                    assert_eq!(params.args, ["-m", "gpt-5.4", "-c", "model_reasoning_effort=high"]);
                    assert_eq!(params.prompt.as_deref(), Some("Investigate test"));
                    assert_eq!(params.machine, None);
                    Ok(json!({
                        "thread": {
                            "thread": 9,
                            "title": "Separate Thread",
                            "provider": "codex",
                            "cwd": "/repo/app"
                        }
                    }))
                }
                other => panic!("unexpected {other:?}"),
            }
        };

        let answer = call(
            "spawn_thread",
            &json!({
                "provider": "codex",
                "model": "gpt-5.4",
                "effort": "high",
                "title": "Separate Thread",
                "prompt": "Investigate test"
            }),
            ThreadId::new(5),
            None,
            &Default::default(),
            &ask,
        );
        assert!(!answer.is_error, "{}", answer.text);
        let parsed: Value = serde_json::from_str(&answer.text).unwrap();
        assert_eq!(parsed["threadId"], 9);
        assert_eq!(parsed["provider"], "codex");
    }

    #[test]
    fn spawn_subagent_rejects_unknown_provider_and_blank_task() {
        let ask = |_: Method| -> Result<Value, Refusal> { unreachable!() };
        let bad_task = call("spawn_subagent", &json!({ "task": "   " }), ThreadId::new(1), None, &Default::default(), &ask);
        assert!(bad_task.is_error);
        let bad_provider = call(
            "spawn_subagent",
            &json!({ "task": "hi", "provider": "bogus" }),
            ThreadId::new(1),
            None,
            &Default::default(),
            &ask,
        );
        assert!(bad_provider.is_error);
    }

    /// A self-hosted model on another provider than Claude is refused in
    /// words before anything is asked; on Claude it is passed on whole,
    /// as the Thread's model, with the effort asked for.
    #[test]
    fn a_self_hosted_model_runs_on_claude_alone() {
        let refused = |tool: &str| {
            let ask = |_: Method| -> Result<Value, Refusal> { unreachable!() };
            let arguments =
                json!({ "task": "hi", "prompt": "hi", "cwd": "/repo", "provider": "codex", "model": "@gpu/qwen3-coder" });
            let answer = call(tool, &arguments, ThreadId::new(1), None, &Default::default(), &ask);
            assert!(answer.is_error, "{tool}");
            serde_json::from_str::<Value>(&answer.text).unwrap()["message"].clone()
        };
        for tool in ["spawn_subagent", "spawn_thread"] {
            assert_eq!(refused(tool), "@gpu/qwen3-coder is a self-hosted model, which runs on Claude, not on Codex.");
        }

        let ask = |method: Method| -> Result<Value, Refusal> {
            match method {
                Method::ThreadStart(params) => {
                    assert_eq!(params.args, ["--model", "@gpu/qwen3-coder", "--effort", "max"]);
                    Ok(json!({ "thread": { "thread": 9, "provider": "claude" } }))
                }
                Method::SubagentStart(params) => {
                    assert_eq!((params.model.as_deref(), params.effort.as_deref()), (Some("@gpu/qwen3-coder"), Some("max")));
                    Ok(json!({ "subagent": { "id": "sub-1", "parent": 1, "provider": "claude", "title": "hi", "status": "working", "has_pending_decision": false, "elapsed_ms": 1 } }))
                }
                other => panic!("unexpected {other:?}"),
            }
        };
        let arguments = json!({ "task": "hi", "provider": "claude", "model": "@gpu/qwen3-coder", "effort": "max", "cwd": "/repo" });
        for tool in ["spawn_thread", "spawn_subagent"] {
            let answer = call(tool, &arguments, ThreadId::new(1), None, &Default::default(), &ask);
            assert!(!answer.is_error, "{tool}: {}", answer.text);
        }
    }
}

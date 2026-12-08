//! Stdio MCP server (`ferrite mcp` / `ferrited mcp`) bridging ACP agents
//! (`agy acp`, `grok agent stdio`) to Ferrite's [`super::tools::ThreadTools`]
//! over `FERRITE_SOCKET`.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use ferrite_core::link;
use ferrite_core::ThreadId;
use serde_json::{json, Value};

use super::client::{self, Unanswered};
use super::schema::{ToolsCallParams, ToolsListParams};
use super::{Method, Request};

const PROTOCOL_VERSION: &str = "2025-11-25";

/// Run the stdio MCP JSON-RPC 2.0 server until EOF on stdin.
pub fn run(store: &Path) -> i32 {
    let socket = std::env::var_os("FERRITE_SOCKET")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| link::api_address(store));
    let thread = std::env::var("FERRITE_THREAD_ID")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(ThreadId::new);

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {}
            Err(_) => return 1,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(reply) = handle_message(&socket, thread, &message) {
            let Ok(encoded) = serde_json::to_vec(&reply) else {
                continue;
            };
            if writer.write_all(&encoded).is_err()
                || writer.write_all(b"\n").is_err()
                || writer.flush().is_err()
            {
                return 1;
            }
        }
    }
}

fn handle_message(socket: &Path, thread: Option<ThreadId>, message: &Value) -> Option<Value> {
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    if method.starts_with("notifications/") {
        return None;
    }
    let id = message.get("id")?.clone();

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": message
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": ferrite_core::visual::SERVER,
                "version": env!("CARGO_PKG_VERSION"),
            },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => match ask_server(socket, thread, Method::ToolsList(ToolsListParams { thread })) {
            Ok(value) => Ok(json!({ "tools": value["tools"] })),
            Err(err) => Err((-32000, err)),
        },
        "tools/call" => {
            let tool = message
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut arguments = message
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            // ACP runtimes (e.g. `agy acp` 1.5.25) inject `toolSummary` into
            // MCP tool arguments; strip it before strict schema validation.
            if let Some(map) = arguments.as_object_mut() {
                map.remove("toolSummary");
            }
            let call_id = message
                .pointer("/params/_meta/claudecode/toolUseId")
                .or_else(|| message.pointer("/params/_meta/toolCallId"))
                .and_then(Value::as_str)
                .map(str::to_string);
            match ask_server(
                socket,
                thread,
                Method::ToolsCall(ToolsCallParams {
                    thread,
                    tool,
                    arguments,
                    call_id,
                    main: true,
                }),
            ) {
                Ok(value) => {
                    let text = value["text"].as_str().unwrap_or("").to_string();
                    let is_error = value["is_error"].as_bool().unwrap_or(false);
                    Ok(json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": is_error,
                    }))
                }
                Err(err) => Ok(json!({
                    "content": [{ "type": "text", "text": err }],
                    "isError": true,
                })),
            }
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    };

    Some(match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, msg)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": msg },
        }),
    })
}

/// Ask the Server at `socket`, through a restart's gap (`client`).
fn ask_server(socket: &Path, caller: Option<ThreadId>, method: Method) -> Result<Value, String> {
    let request = Request {
        id: "1".into(),
        method,
        caller,
    };
    let answer = client::ask(socket, &request).map_err(|unanswered| match unanswered {
        Unanswered::Unreached(err) => format!("Ferrite server unavailable: {err}"),
        Unanswered::Lost(err) => format!(
            "the connection to Ferrite ended before an answer ({err}); the call may still have been carried out"
        ),
    })?;
    let value: Value = serde_json::from_slice(&answer.line)
        .map_err(|err| format!("invalid server response: {err}"))?;
    if let Some(error) = value.get("error") {
        let code = error["code"].as_str().unwrap_or("failed");
        let message = error["message"].as_str().unwrap_or("request refused");
        return Err(format!("Refused ({code}): {message}"));
    }
    Ok(value["result"].clone())
}

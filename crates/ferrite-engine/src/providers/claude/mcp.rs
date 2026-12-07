//! Ferrite's in-band MCP server: how a Claude Session is offered `next_steps`
//! (when an operator reads its replies), `show_visual` (at the operator's
//! level), the browser, and the Thread's own tools (`api::tools`: the PR
//! watch, and an owned Thread's Factory tools), with no server process of
//! its own.
//!
//! The CLI's SDK MCP transport, as the Agent SDK speaks it (verified against
//! 2.1.292, fixture `claude-show-visual-2.1.292`): the initialize control
//! request names the server (`sdkMcpServers: ["ferrite"]`), and the CLI then
//! tunnels JSON-RPC to it as `control_request {subtype: "mcp_message",
//! server_name, message}`, each answered by a `control_response` whose body
//! is `{mcp_response: <JSON-RPC response>}`. The model sees the tool as
//! `mcp__ferrite__show_visual`; its calls carry the streamed `tool_use` id in
//! `_meta["claudecode/toolUseId"]`.
//!
//! Its tools are never an operator Decision: spawn pre-allows them
//! (`--allowedTools`), and a permission request for one that comes anyway
//! is allowed here, before the Decision decoder could see it.
//!
//! A freeze carries what the server knows (`State`), and refuses while an
//! answer worked out off the reader is still owed (`Owed`): written after
//! the hand-over, it would land on a pipe this Session no longer owns.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ferrite_core::visual::{self, Visuals};

use super::lock;

/// What the server answers `initialize` with when the CLI names no version.
const PROTOCOL_VERSION: &str = "2025-11-25";

pub(super) struct Server {
    /// Whether an operator reads the Session's replies, and so whether
    /// `next_steps` is offered.
    operator_reads: bool,
    visuals: Option<Visuals>,
    browser: Option<ferrite_core::browser::ThreadClient>,
    api_tools: Option<crate::api::tools::ThreadTools>,
    stdin: Arc<Mutex<std::process::ChildStdin>>,
    /// The answers worked out off the reader and not yet written.
    owed: Arc<AtomicUsize>,
    /// The `tool_use` ids the stream named a subagent's, so a tool call
    /// from one is known for what it is.
    subagent_calls: Mutex<HashSet<String>>,
}

/// What the server knows, as a hand-off carries it.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct State {
    subagent_calls: HashSet<String>,
}

impl Server {
    /// `visuals` is `None` (or Off) for a Session that offers no visual.
    pub(super) fn new(
        operator_reads: bool,
        visuals: Option<Visuals>,
        browser: Option<ferrite_core::browser::ThreadClient>,
        api_tools: Option<crate::api::tools::ThreadTools>,
        stdin: Arc<Mutex<std::process::ChildStdin>>,
        owed: Arc<AtomicUsize>,
        state: State,
    ) -> Self {
        Self {
            operator_reads,
            visuals,
            browser,
            api_tools,
            stdin,
            owed,
            subagent_calls: Mutex::new(state.subagent_calls),
        }
    }

    /// What the server knows, for a hand-off.
    pub(super) fn into_state(self) -> State {
        State {
            subagent_calls: self
                .subagent_calls
                .into_inner()
                .unwrap_or_else(|e| e.into_inner()),
        }
    }

    /// Whether this Session offers `show_visual`: what spawn declares.
    pub(super) fn offered(visuals: Option<&Visuals>) -> bool {
        visuals.and_then(Visuals::definition).is_some()
    }

    /// Handle `value` if it is addressed to the server (or is a permission
    /// request for its tool). Returns whether it was — and so whether every
    /// other reader of the line must not see it.
    pub(super) fn observe(&self, value: &Value) -> bool {
        if value["type"] != "control_request" {
            return false;
        }
        let request = &value["request"];
        let Some(request_id) = value["request_id"].as_str() else {
            return false;
        };
        match request["subtype"].as_str() {
            Some("mcp_message") if request["server_name"] == visual::SERVER => {
                self.message(request_id, &request["message"]);
                true
            }
            Some("can_use_tool")
                if request["tool_name"] == visual::CLAUDE_NAME
                    || request["tool_name"] == ferrite_core::next_steps::CLAUDE_NAME
                    || request["tool_name"] == ferrite_core::browser::tools::CLAUDE_NAME
                    || self.offers_api_tool(&request["tool_name"]) =>
            {
                respond(
                    &self.stdin,
                    request_id,
                    json!({"behavior": "allow", "updatedInput": request["input"]}),
                );
                true
            }
            _ => false,
        }
    }

    /// Whether a tool, as Claude names it, is one of the Thread's Factory
    /// tools.
    fn offers_api_tool(&self, claude_name: &Value) -> bool {
        let tool = claude_name
            .as_str()
            .and_then(|name| name.strip_prefix(CLAUDE_PREFIX));
        tool.zip(self.api_tools.as_ref())
            .is_some_and(|(tool, tools)| tools.offers(tool))
    }

    /// Note the `tool_use` ids a subagent's message names. Every line passes
    /// through here, consumed or not.
    pub(super) fn note_subagent_calls(&self, value: &Value) {
        let main = matches!(value.get("parent_tool_use_id"), None | Some(Value::Null));
        if main || value["type"] != "assistant" {
            return;
        }
        let uses = value["message"]["content"].as_array().into_iter().flatten();
        lock(&self.subagent_calls).extend(
            uses.filter(|block| block["type"] == "tool_use")
                .filter_map(|block| block["id"].as_str().map(str::to_owned)),
        );
    }

    fn message(&self, request_id: &str, message: &Value) {
        let id = message.get("id").cloned();
        let method = message["method"].as_str().unwrap_or_default();
        let name = message["params"]["name"].as_str().unwrap_or_default();
        if let Some(tools) = self.api_tools.as_ref().filter(|tools| tools.offers(name)) {
            if method == "tools/call" {
                let stdin = Arc::clone(&self.stdin);
                let request_id = request_id.to_owned();
                let owed = Owed::new(&self.owed);
                let cid = call_id(message);
                let main = !lock(&self.subagent_calls).remove(cid);
                tools.call_with_id(
                    name,
                    &message["params"]["arguments"],
                    main,
                    (!cid.is_empty()).then_some(cid),
                    move |answer| {
                        respond_mcp(
                            &stdin,
                            &request_id,
                            id,
                            Ok(json!({
                                "content": [{"type": "text", "text": answer.text}],
                                "isError": answer.is_error,
                            })),
                        );
                        drop(owed);
                    },
                );
                return;
            }
        }
        let definition = self.visuals.as_ref().and_then(Visuals::definition);
        let result = match (method, &definition) {
            ("initialize", _) => Ok(json!({
                "protocolVersion": message["params"]["protocolVersion"]
                    .as_str()
                    .unwrap_or(PROTOCOL_VERSION),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": visual::SERVER, "version": env!("CARGO_PKG_VERSION")},
            })),
            // Load up front: by default the CLI defers MCP tools behind
            // ToolSearch, and an agent that must search for a tool first
            // rarely reaches for it unprompted.
            ("tools/list", _) => {
                let ours = self.operator_reads.then(|| {
                    (
                        ferrite_core::next_steps::TOOL.to_owned(),
                        ferrite_core::next_steps::DESCRIPTION.to_owned(),
                        ferrite_core::next_steps::input_schema(),
                    )
                });
                let visual = definition.iter().map(|definition| {
                    (
                        definition.name.to_owned(),
                        definition.description.clone(),
                        definition.input_schema.clone(),
                    )
                });
                let browser = self.browser.as_ref().map(|_| {
                    let definition = ferrite_core::browser::tools::definition();
                    (
                        definition.name.to_owned(),
                        definition.description,
                        definition.input_schema,
                    )
                });
                let api_tools = self
                    .api_tools
                    .iter()
                    .flat_map(|tools| tools.definitions())
                    .map(|definition| {
                        (
                            definition.name,
                            definition.description,
                            definition.input_schema,
                        )
                    });
                let tools: Vec<Value> = ours
                    .into_iter()
                    .chain(visual)
                    .chain(browser)
                    .chain(api_tools)
                    .map(|(name, description, schema)| {
                        json!({
                            "name": name,
                            "description": description,
                            "inputSchema": schema,
                            "_meta": {"anthropic/alwaysLoad": true},
                        })
                    })
                    .collect();
                Ok(json!({ "tools": tools }))
            }
            // The box is drawn from the call's input; the answer only says so.
            ("tools/call", _)
                if self.operator_reads && message["params"]["name"] == ferrite_core::next_steps::TOOL =>
            {
                Ok(json!({
                    "content": [{"type": "text", "text": ferrite_core::next_steps::ANSWER}],
                    "isError": false,
                }))
            }
            ("tools/call", Some(_)) if message["params"]["name"] == visual::TOOL => {
                let call = call_id(message).to_owned();
                let stdin = Arc::clone(&self.stdin);
                let request_id = request_id.to_owned();
                let owed = Owed::new(&self.owed);
                let visuals = self.visuals.as_ref().expect("a definition needs visuals");
                visual::answer(
                    visuals,
                    &call,
                    &message["params"]["arguments"],
                    move |answer| {
                        let mut content = vec![json!({"type": "text", "text": answer.text})];
                        if let Some(png) = answer.png_base64() {
                            content.push(
                                json!({"type": "image", "data": png, "mimeType": "image/png"}),
                            );
                        }
                        respond_mcp(
                            &stdin,
                            &request_id,
                            id,
                            Ok(json!({"content": content, "isError": answer.is_error})),
                        );
                        drop(owed);
                    },
                );
                return;
            }
            ("tools/call", _) if message["params"]["name"] == ferrite_core::browser::tools::TOOL => {
                let stdin = Arc::clone(&self.stdin);
                let request_id = request_id.to_owned();
                let owed = Owed::new(&self.owed);
                let respond = move |answer: ferrite_core::browser::tools::Answer| {
                    let mut content = vec![json!({"type": "text", "text": answer.text})];
                    if let Some(png) = answer.png_base64() {
                        content
                            .push(json!({"type": "image", "data": png, "mimeType": "image/png"}));
                    }
                    respond_mcp(
                        &stdin,
                        &request_id,
                        id,
                        Ok(json!({"content": content, "isError": answer.is_error})),
                    );
                    drop(owed);
                };
                match &self.browser {
                    Some(browser) => ferrite_core::browser::tools::answer(
                        browser,
                        &message["params"]["arguments"],
                        respond,
                    ),
                    None => respond(ferrite_core::browser::tools::Answer::unavailable()),
                }
                return;
            }
            ("tools/call", _) => Err((-32602, "unknown tool")),
            ("ping", _) => Ok(json!({})),
            // `notifications/initialized` and the like: no answer is owed,
            // but the transport still expects a control response — the SDK
            // sends this empty one.
            (method, _) if method.starts_with("notifications/") => {
                respond(
                    &self.stdin,
                    request_id,
                    json!({"mcp_response": {"jsonrpc": "2.0", "id": 0, "result": {}}}),
                );
                return;
            }
            _ => Err((-32601, "method not found")),
        };
        respond_mcp(&self.stdin, request_id, id, result);
    }
}

/// One answer owed to the CLI, counted from its call until it is written
/// (or the work that would write it is dropped).
struct Owed(Arc<AtomicUsize>);

impl Owed {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Owed {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What Claude calls a tool of Ferrite's server: `mcp__ferrite__<tool>`.
const CLAUDE_PREFIX: &str = "mcp__ferrite__";

pub(super) fn claude_name(tool: &str) -> String {
    format!("{CLAUDE_PREFIX}{tool}")
}

/// The streamed `tool_use` id a call carries, which its receipt quotes.
fn call_id(message: &Value) -> &str {
    message["params"]["_meta"]["claudecode/toolUseId"]
        .as_str()
        .unwrap_or_default()
}

fn respond_mcp(
    stdin: &Mutex<std::process::ChildStdin>,
    request_id: &str,
    id: Option<Value>,
    result: Result<Value, (i64, &str)>,
) {
    let mut message = json!({"jsonrpc": "2.0", "id": id.unwrap_or(Value::Null)});
    match result {
        Ok(result) => message["result"] = result,
        Err((code, text)) => message["error"] = json!({"code": code, "message": text}),
    }
    respond(stdin, request_id, json!({"mcp_response": message}));
}

/// A write that fails means the CLI is gone; the reader is already turning
/// that into the Session's close.
fn respond(stdin: &Mutex<std::process::ChildStdin>, request_id: &str, body: Value) {
    let _ = super::write_stdin_line(
        stdin,
        &json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": body},
        }),
    );
}

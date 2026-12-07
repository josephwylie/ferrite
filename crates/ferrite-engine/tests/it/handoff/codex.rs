//! Codex's part: the app-server's JSON-RPC, in and out, as scripted.

use std::path::Path;

use serde_json::{json, Value};

use ferrite_core::doorbell;
use ferrite_engine::providers::handoff::SessionHandoff;
use ferrite_engine::providers::{CodexConfig, CodexSession, Session};

use super::{Adapter, Pipe, COUNT, SCENARIO, WAIT};

pub(super) struct Codex;

impl Adapter for Codex {
    const CLI: &'static str = "codex";
    const VERSION: &'static str = "codex-cli 0.149.1";

    fn spawn(scenario: &str, cli: &Path) -> Box<dyn Session> {
        Box::new(
            CodexSession::spawn(CodexConfig {
                program: cli.display().to_string(),
                env: vec![(SCENARIO.into(), scenario.into())],
                ..Default::default()
            })
            .unwrap(),
        )
    }

    fn thaw(handoff: SessionHandoff) -> Box<dyn Session> {
        Box::new(CodexSession::thaw(CodexConfig::default(), handoff.into_cli().unwrap()).unwrap())
    }

    fn play(scenario: &str) {
        let mut server = Server::new();
        match scenario {
            "turn" => server.turn(),
            "count" => server.count(),
            "echo" => server.echo(),
            "held" => server.held(),
            _ => {}
        }
        // An app-server lives as long as its stdin.
        while server.next().is_some() {}
    }
}

shared_cases!(Codex);

/// A freeze while a file search waits on its answer is refused
/// (`refused_while_waiting`).
#[test]
fn a_freeze_refused_for_a_file_search_in_flight_leaves_the_session_running() {
    super::refused_while_waiting::<Codex, _>(
        |session| {
            let (reply, answer) = doorbell::sync_channel(1);
            session.search_files("f", reply).unwrap();
            answer
        },
        |answer| assert!(answer.recv_timeout(WAIT).unwrap().is_ok()),
    );
}

const THREAD: &str = "thread-1";

/// The app-server: JSON-RPC lines both ways, on one thread.
struct Server {
    pipe: Pipe,
    /// The turn running, or the one that ran last.
    turn: String,
    turns: u32,
}

impl Server {
    fn new() -> Self {
        Self {
            pipe: Pipe::new(),
            turn: String::new(),
            turns: 0,
        }
    }

    /// Ferrite's next line, answering on the way the handshake and what
    /// Ferrite asks right after it: the model menu and the queue.
    fn next(&mut self) -> Option<Value> {
        loop {
            let request = self.pipe.read()?;
            let result = match request["method"].as_str() {
                Some("initialized") => continue,
                Some("initialize") => json!({"userAgent": "stand-in"}),
                Some("skills/list" | "model/list") => json!({"data": []}),
                Some("thread/start") => json!({"thread": {"id": THREAD}, "model": "gpt-test",
                    "modelProvider": "openai", "approvalPolicy": "on-request",
                    "sandbox": {"type": "readOnly"}}),
                Some("thread/queue/list") => json!({"data": [], "nextCursor": null}),
                _ => return Some(request),
            };
            self.answer(&request, result);
        }
    }

    /// A turn that stops with everything a hand-off must carry
    /// outstanding, and goes on as Ferrite answers: a command open and its
    /// approval asked, a message streaming, a steer taken, and half of the
    /// next line written. The steer plays in the same turn.
    fn turn(&mut self) {
        let Some(start) = self.next() else {
            return;
        };
        self.begin(&start);
        self.item("started", command("inProgress", Value::Null));
        self.pipe.say(&json!({"method": "item/commandExecution/requestApproval", "id": 0,
            "params": {"threadId": THREAD, "turnId": self.turn, "itemId": "call_1",
                "reason": "write f.txt", "command": "printf ok > f.txt", "cwd": "/w",
                "availableDecisions": ["accept", "cancel"]}}));
        self.item("started", message("msg_1", ""));
        self.pipe.say(&self.delta("msg_1", "Waiting "));
        let Some(steer) = self.next() else {
            return;
        };
        self.answer(&steer, json!({"turnId": self.turn}));
        let Some(answer) = self.pipe.split_around_read(&self.delta("msg_1", "for you.")) else {
            return;
        };
        self.item("completed", message("msg_1", "Waiting for you."));
        let allowed = answer["id"] == 0 && answer["result"]["decision"] == "accept";
        let output = if allowed {
            "Wrote f.txt".to_owned()
        } else {
            format!("unexpected answer: {answer}")
        };
        self.notify("serverRequest/resolved", json!({"threadId": THREAD, "requestId": 0}));
        self.item("completed", command("completed", json!(output)));
        let steered = json!({"type": "userMessage", "id": "user_2",
            "clientId": steer["params"]["clientUserMessageId"],
            "content": steer["params"]["input"]});
        self.item("started", steered.clone());
        self.item("completed", steered);
        self.reply("msg_2", "Done.");
        self.end();
    }

    /// Numbered deltas as fast as the pipe takes them, then the end once
    /// Ferrite writes again.
    fn count(&mut self) {
        let Some(start) = self.next() else {
            return;
        };
        self.begin(&start);
        self.item("started", message("msg_1", ""));
        for n in 1..=COUNT {
            self.pipe.say(&self.delta("msg_1", &format!("{n},")));
        }
        if self.next().is_none() {
            return;
        }
        self.pipe.say(&self.delta("msg_1", "end"));
        let whole = (1..=COUNT).map(|n| format!("{n},")).collect::<String>() + "end";
        self.item("completed", message("msg_1", &whole));
        self.end();
    }

    /// Each prompt answered with its own words, a turn apiece.
    fn echo(&mut self) {
        while let Some(start) = self.next() {
            if start["method"] != "turn/start" {
                continue;
            }
            self.begin(&start);
            let text = start["params"]["input"][0]["text"].as_str().unwrap_or_default().to_owned();
            self.reply(&format!("msg_{}", self.turn), &text);
            self.end();
        }
    }

    /// A request answered only once the next prompt comes.
    fn held(&mut self) {
        let Some(held) = self.next() else {
            return;
        };
        let Some(start) = self.next() else {
            return;
        };
        self.answer(&held, json!({"files": []}));
        self.begin(&start);
        self.reply("msg_1", "ok");
        self.end();
    }

    /// The turn `start` asks for, begun.
    fn begin(&mut self, start: &Value) {
        self.turns += 1;
        self.turn = format!("turn-{}", self.turns);
        let turn = json!({"id": self.turn, "items": [], "status": "inProgress"});
        self.answer(start, json!({"turn": turn}));
        self.notify("turn/started", json!({"threadId": THREAD, "turn": turn}));
    }

    fn end(&mut self) {
        let turn = json!({"id": self.turn, "items": [], "status": "completed"});
        self.notify("turn/completed", json!({"threadId": THREAD, "turn": turn}));
    }

    /// One agent message, streamed whole.
    fn reply(&mut self, id: &str, text: &str) {
        self.item("started", message(id, ""));
        self.pipe.say(&self.delta(id, text));
        self.item("completed", message(id, text));
    }

    fn item(&mut self, phase: &str, item: Value) {
        let params = json!({"item": item, "threadId": THREAD, "turnId": self.turn});
        self.notify(&format!("item/{phase}"), params);
    }

    fn delta(&self, item: &str, text: &str) -> Value {
        json!({"method": "item/agentMessage/delta", "params": {"threadId": THREAD,
            "turnId": self.turn, "itemId": item, "delta": text}})
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.pipe.say(&json!({"method": method, "params": params}));
    }

    fn answer(&mut self, request: &Value, result: Value) {
        self.pipe.say(&json!({"id": request["id"], "result": result}));
    }
}

fn message(id: &str, text: &str) -> Value {
    json!({"type": "agentMessage", "id": id, "text": text, "phase": "final_answer"})
}

/// The command the `turn` script's approval is for, with its output once
/// it has run.
fn command(status: &str, output: Value) -> Value {
    json!({"type": "commandExecution", "id": "call_1", "command": "printf ok > f.txt",
        "cwd": "/w", "status": status, "commandActions": [], "aggregatedOutput": output,
        "exitCode": if output.is_null() { Value::Null } else { json!(0) }})
}

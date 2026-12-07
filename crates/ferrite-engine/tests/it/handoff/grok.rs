//! Grok's part, for ACP: `grok agent stdio`'s JSON-RPC, in and out, as
//! scripted.

use std::path::Path;

use serde_json::{json, Value};

use ferrite_core::provider::Provider;
use ferrite_core::{DecisionAnswer, SessionEvent, TurnOutcome};
use ferrite_engine::providers::handoff::SessionHandoff;
use ferrite_engine::providers::{AcpConfig, AcpSession, Session};

use super::{until, Adapter, Pipe, COUNT, SCENARIO, WAIT};

pub(super) struct Grok;

impl Adapter for Grok {
    const CLI: &'static str = "grok";
    const VERSION: &'static str = "grok 1.0.100 (stand-in)";

    fn spawn(scenario: &str, cli: &Path) -> Box<dyn Session> {
        Box::new(
            AcpSession::spawn(AcpConfig {
                program: cli.display().to_string(),
                env: vec![(SCENARIO.into(), scenario.into())],
                ..AcpConfig::new(Provider::Grok)
            })
            .unwrap(),
        )
    }

    fn thaw(handoff: SessionHandoff) -> Box<dyn Session> {
        Box::new(
            AcpSession::thaw(AcpConfig::new(Provider::Grok), handoff.into_cli().unwrap()).unwrap(),
        )
    }

    fn play(scenario: &str) {
        let mut agent = Agent { pipe: Pipe::new() };
        match scenario {
            "turn" => agent.turn(),
            "count" => agent.count(),
            "echo" => agent.echo(),
            "held" => agent.held(),
            "refused" => agent.refused(),
            _ => {}
        }
        // An agent lives as long as its stdin.
        while agent.next().is_some() {}
    }
}

shared_cases!(Grok);

/// A freeze while a setting change waits on the CLI's answer is refused
/// (`refused_while_waiting`).
#[test]
fn a_freeze_refused_for_a_setting_in_flight_leaves_the_session_running() {
    super::refused_while_waiting::<Grok, _>(
        |session| session.set_effort(Some("high")).unwrap(),
        |ack| assert!(ack.recv_timeout(WAIT).unwrap().is_ok()),
    );
}

/// A refusal crosses a restart: a permission asked before one and refused
/// after it still names the call it gated, and a refusal standing across
/// another still ends its turn interrupted, as a turn the agent ends with
/// nothing more said after Ferrite refused it does.
#[test]
fn a_refusal_crosses_a_restart_and_still_ends_its_turn_interrupted() {
    let mut session = Grok::spawn("refused", &super::stand_in::<Grok>());
    let mut seen = Vec::new();
    session.send("clean the build").unwrap();
    let SessionEvent::DecisionRequested { decision } = until(session.events(), &mut seen, |event| {
        matches!(event, SessionEvent::DecisionRequested { .. })
    }) else {
        unreachable!()
    };
    session = Grok::thaw(session.freeze().unwrap());
    session
        .respond_to_decision(&decision.id, DecisionAnswer::Deny { message: "no".into() })
        .unwrap();
    until(session.events(), &mut seen, |event| {
        matches!(event, SessionEvent::ToolCompleted { .. })
    });
    session = Grok::thaw(session.freeze().unwrap());
    session.send("go on").unwrap();
    let ended = until(session.events(), &mut seen, super::is_turn_end);
    assert!(
        matches!(ended, SessionEvent::TurnEnded { outcome: TurnOutcome::Interrupted, .. }),
        "{seen:#?}"
    );
}

const SESSION: &str = "s1";

/// The agent: JSON-RPC lines both ways, on one session.
struct Agent {
    pipe: Pipe,
}

impl Agent {
    /// Ferrite's next line, answering the handshake on the way.
    fn next(&mut self) -> Option<Value> {
        loop {
            let request = self.pipe.read()?;
            let result = match request["method"].as_str() {
                Some("initialize") => json!({"protocolVersion": 1}),
                Some("session/new") => json!({"sessionId": SESSION}),
                _ => return Some(request),
            };
            self.answer(&request, result);
        }
    }

    /// A turn that stops with everything a hand-off must carry
    /// outstanding, and goes on as Ferrite answers: a Write call open and
    /// its permission asked, text streaming, and half of the next line
    /// written. The prompt Ferrite queued meanwhile, held by Ferrite
    /// itself, plays in a turn of its own after.
    fn turn(&mut self) {
        let Some(prompt) = self.next() else {
            return;
        };
        let call = json!({"toolCallId": "call_1", "kind": "edit", "title": "Write f.txt",
            "status": "pending", "rawInput": {"file_path": "/w/f.txt", "content": "ok"}});
        let mut started = call.clone();
        started["sessionUpdate"] = json!("tool_call");
        self.update(started);
        self.pipe.say(&json!({"jsonrpc": "2.0", "id": "perm-1",
            "method": "session/request_permission", "params": {"sessionId": SESSION,
                "toolCall": call, "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}}));
        self.update(chunk("Waiting "));
        let Some(answer) = self.pipe.split_around_read(&notification(chunk("for you."))) else {
            return;
        };
        let allowed = answer["id"] == "perm-1"
            && answer["result"]["outcome"]["optionId"] == "allow";
        let output = if allowed {
            "Wrote f.txt".to_owned()
        } else {
            format!("unexpected answer: {answer}")
        };
        self.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "call_1",
            "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": output}}]}));
        self.update(chunk(" Done."));
        self.answer(&prompt, ended());
        let Some(queued) = self.next() else {
            return;
        };
        self.update(chunk(prompted(&queued)));
        self.answer(&queued, ended());
    }

    /// Numbered chunks as fast as the pipe takes them, then the end once
    /// Ferrite writes again: a second prompt, both answered.
    fn count(&mut self) {
        let Some(prompt) = self.next() else {
            return;
        };
        for n in 1..=COUNT {
            self.update(chunk(&format!("{n},")));
        }
        let Some(next) = self.next() else {
            return;
        };
        self.update(chunk("end"));
        self.answer(&prompt, ended());
        self.answer(&next, ended());
    }

    /// Each prompt answered with its own words, a turn apiece.
    fn echo(&mut self) {
        while let Some(prompt) = self.next() {
            if prompt["method"] != "session/prompt" {
                continue;
            }
            self.update(chunk(prompted(&prompt)));
            self.answer(&prompt, ended());
        }
    }

    /// A request answered only once the next prompt comes.
    fn held(&mut self) {
        let Some(held) = self.next() else {
            return;
        };
        let Some(prompt) = self.next() else {
            return;
        };
        self.answer(&held, json!({}));
        self.update(chunk("ok"));
        self.answer(&prompt, ended());
    }

    /// A command whose permission is asked; once answered, the call
    /// reported denied, and then, once Ferrite writes again, the turn ended
    /// with nothing said, the prompt that wrote answered too.
    fn refused(&mut self) {
        let Some(prompt) = self.next() else {
            return;
        };
        let call = json!({"toolCallId": "call_1", "kind": "execute", "title": "rm -rf build"});
        let mut started = call.clone();
        started["sessionUpdate"] = json!("tool_call");
        started["status"] = json!("pending");
        self.update(started);
        self.pipe.say(&json!({"jsonrpc": "2.0", "id": "perm-1",
            "method": "session/request_permission", "params": {"sessionId": SESSION,
                "toolCall": call, "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}}));
        if self.next().is_none() {
            return;
        }
        self.update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "call_1",
            "status": "completed", "content": [{"type": "content",
                "content": {"type": "text", "text": "The user denied this command."}}]}));
        let Some(next) = self.next() else {
            return;
        };
        self.answer(&prompt, ended());
        self.answer(&next, ended());
    }

    fn update(&mut self, update: Value) {
        self.pipe.say(&notification(update));
    }

    fn answer(&mut self, request: &Value, result: Value) {
        self.pipe.say(&json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
    }
}

/// The `session/update` carrying `update`.
fn notification(update: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": SESSION, "update": update}})
}

fn chunk(text: &str) -> Value {
    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
}

fn ended() -> Value {
    json!({"stopReason": "end_turn"})
}

/// What a `session/prompt` asks.
fn prompted(prompt: &Value) -> &str {
    prompt["params"]["prompt"][0]["text"].as_str().unwrap_or_default()
}

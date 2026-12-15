//! Claude's part: the CLI's stream-json, in and out, as scripted.

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use ferrite_core::endpoint::{Address, GivenBack};
use ferrite_engine::providers::handoff::SessionHandoff;
use ferrite_engine::providers::{ClaudeConfig, ClaudeSession, Session};
use ferrite_engine::spawner::Place;

use super::{Adapter, Pipe, COUNT, OUT, PACE, PACED, SCENARIO, WAIT};

pub(super) struct Claude;

impl Adapter for Claude {
    const CLI: &'static str = "claude";
    const VERSION: &'static str = "2.1.243 (Claude Code)";

    fn spawn(scenario: &str, cli: &Path) -> Box<dyn Session> {
        Box::new(
            ClaudeSession::spawn(ClaudeConfig {
                program: cli.display().to_string(),
                env: vec![(SCENARIO.into(), scenario.into())],
                ..Default::default()
            })
            .unwrap(),
        )
    }

    fn thaw(handoff: SessionHandoff) -> Box<dyn Session> {
        Box::new(ClaudeSession::thaw(ClaudeConfig::default(), handoff.into_cli().unwrap()).unwrap())
    }

    fn play(scenario: &str) {
        let mut cli = Cli::new();
        match scenario {
            "turn" => cli.turn(),
            "count" => cli.count(),
            "echo" => cli.echo(),
            "held" => cli.held(),
            "paced" => cli.paced(),
            _ => {}
        }
        // A CLI lives as long as its stdin.
        while cli.next().is_some() {}
    }
}

shared_cases!(Claude);

/// A freeze while a setting change waits on the CLI's answer is refused
/// (`refused_while_waiting`).
#[test]
fn a_freeze_refused_for_a_setting_in_flight_leaves_the_session_running() {
    super::refused_while_waiting::<Claude, _>(
        |session| session.set_effort(Some("high")).unwrap(),
        |ack| assert!(ack.recv_timeout(WAIT).unwrap().is_ok()),
    );
}

/// A Session holding a place on its self-hosted server is never handed
/// over, however its freeze is asked for: it runs on, its place held.
#[test]
fn a_session_holding_a_place_is_never_frozen() {
    let mut session = ClaudeSession::spawn(ClaudeConfig {
        program: super::stand_in::<Claude>().display().to_string(),
        env: vec![(SCENARIO.into(), "echo".into())],
        ..Default::default()
    })
    .unwrap();
    session.hold(Some(Box::new(Held::new())));
    let Err(refused) = session.freeze() else {
        panic!("a Session holding a place was handed over");
    };
    assert_eq!(refused.kind(), std::io::ErrorKind::Unsupported, "{refused}");
    session.send("still here").unwrap();
    let mut seen = Vec::new();
    super::until(session.events(), &mut seen, super::is_turn_end);
    assert_eq!(super::spoken(&seen), "still here");
}

/// A Session ended for a park gives its place back as parked
/// (`Session::end`), so its home rests a server it leaves unused at once.
#[test]
fn a_parked_session_gives_back_its_place_as_parked() {
    let mut session = ClaudeSession::spawn(ClaudeConfig {
        program: super::stand_in::<Claude>().display().to_string(),
        env: vec![(SCENARIO.into(), "echo".into())],
        ..Default::default()
    })
    .unwrap();
    let held = Held::new();
    let given = Arc::clone(&held.given);
    session.hold(Some(Box::new(held)));
    let session: Box<dyn Session> = Box::new(session);
    session.end(GivenBack::Parked);
    assert_eq!(*given.lock().unwrap(), Some(GivenBack::Parked));
}

/// A place on a server nothing reaches, and why it was given back.
struct Held {
    address: Address,
    given: Arc<Mutex<Option<GivenBack>>>,
}

impl Held {
    fn new() -> Self {
        Self {
            address: Address::parse("http://127.0.0.1:9").unwrap(),
            given: Arc::default(),
        }
    }
}

impl Place for Held {
    fn address(&self) -> &Address {
        &self.address
    }

    fn wanted(&self) -> bool {
        false
    }

    fn give_back(self: Box<Self>, why: GivenBack) {
        *self.given.lock().unwrap() = Some(why);
    }
}

/// The CLI: stream-json lines both ways.
struct Cli {
    pipe: Pipe,
    serial: u32,
}

impl Cli {
    fn new() -> Self {
        Self {
            pipe: Pipe::new(),
            serial: 0,
        }
    }

    /// Ferrite's next line, answering the handshake and letting the MCP
    /// settle's polls lie on the way.
    fn next(&mut self) -> Option<Value> {
        loop {
            let value = self.pipe.read()?;
            if value["type"] == "control_request" {
                match value["request"]["subtype"].as_str() {
                    Some("initialize") => {
                        let request = value["request_id"].clone();
                        self.say(json!({"type":"control_response","response":
                            {"subtype":"success","request_id":request,"response":{}}}));
                        continue;
                    }
                    Some("mcp_status") => continue,
                    _ => {}
                }
            }
            return Some(value);
        }
    }

    /// A turn that stops with everything a hand-off must carry
    /// outstanding, and goes on as Ferrite answers: a Write call open
    /// and its permission asked, a text block streaming, a prompt
    /// queued, and half of the next line written.
    fn turn(&mut self) {
        if self.next().is_none() {
            return;
        }
        self.init();
        self.stream(json!({"type":"message_start","message":message("msg_1")}));
        self.stream(json!({"type":"content_block_start","index":0,"content_block":
            {"type":"tool_use","id":"toolu_1","name":"Write","input":{}}}));
        self.snapshot(
            "msg_1",
            json!({"type":"tool_use","id":"toolu_1","name":"Write","input":write_input()}),
        );
        self.stream(json!({"type":"content_block_stop","index":0}));
        self.say(json!({"type":"control_request","request_id":"perm-1","request":{
            "subtype":"can_use_tool","tool_name":"Write","display_name":"Write",
            "input":write_input(),"description":"f.txt","tool_use_id":"toolu_1"}}));
        self.stream(json!({"type":"content_block_start","index":1,"content_block":
            {"type":"text","text":""}}));
        self.stream(text_delta(1, "Waiting "));
        let Some(queued) = self.next() else {
            return;
        };
        let id = queued["uuid"].as_str().unwrap_or_default().to_owned();
        self.lifecycle(&id, "queued");
        let line = self.stream_event(text_delta(1, "for you."));
        let Some(answer) = self.pipe.split_around_read(&line) else {
            return;
        };
        let response = &answer["response"];
        let allowed = answer["type"] == "control_response"
            && response["request_id"] == "perm-1"
            && response["response"]["behavior"] == "allow"
            && response["response"]["updatedInput"] == write_input();
        self.snapshot("msg_1", json!({"type":"text","text":"Waiting for you."}));
        self.stream(json!({"type":"content_block_stop","index":1}));
        self.stream(json!({"type":"message_stop"}));
        let result = if allowed {
            "Wrote f.txt".to_owned()
        } else {
            format!("unexpected answer: {answer}")
        };
        let uuid = self.uuid();
        self.say(json!({"type":"user","message":{"role":"user","content":[
            {"tool_use_id":"toolu_1","type":"tool_result","content":result}]},
            "parent_tool_use_id":null,"session_id":"s1","uuid":uuid}));
        self.lifecycle(&id, "started");
        self.reply("msg_2", "Done.");
        self.result("Done.");
        self.lifecycle(&id, "completed");
    }

    /// Numbered deltas as fast as the pipe takes them, then the end
    /// once Ferrite writes again.
    fn count(&mut self) {
        if self.next().is_none() {
            return;
        }
        self.init();
        self.stream(json!({"type":"message_start","message":message("msg_1")}));
        self.stream(json!({"type":"content_block_start","index":0,"content_block":
            {"type":"text","text":""}}));
        for n in 1..=COUNT {
            self.stream(text_delta(0, &format!("{n},")));
        }
        if self.next().is_none() {
            return;
        }
        self.stream(text_delta(0, "end"));
        self.stream(json!({"type":"content_block_stop","index":0}));
        self.stream(json!({"type":"message_stop"}));
        self.result("");
    }

    /// Each prompt answered with its own words, a turn apiece.
    fn echo(&mut self) {
        while let Some(value) = self.next() {
            if value["type"] != "user" {
                continue;
            }
            let content = &value["message"]["content"];
            let text = content
                .as_str()
                .or(content[0]["text"].as_str())
                .unwrap_or_default()
                .to_owned();
            let message = format!("msg_{}", self.uuid());
            self.init();
            self.reply(&message, &text);
            self.result(&text);
        }
    }

    /// `PACED` numbered deltas, one every `PACE`, then each prompt after
    /// answered `echo: ` and its words. Its pid goes to `OUT` as the turn
    /// starts: a restarted Server must keep this very process.
    fn paced(&mut self) {
        loop {
            match self.next() {
                Some(value) if value["type"] == "user" => break,
                Some(_) => {}
                None => return,
            }
        }
        if let Some(out) = std::env::var_os(OUT) {
            std::fs::write(out, std::process::id().to_string()).unwrap();
        }
        self.init();
        self.stream(json!({"type":"message_start","message":message("msg_1")}));
        self.stream(json!({"type":"content_block_start","index":0,"content_block":
            {"type":"text","text":""}}));
        for n in 1..=PACED {
            self.stream(text_delta(0, &format!("{n},")));
            std::thread::sleep(PACE);
        }
        self.stream(json!({"type":"content_block_stop","index":0}));
        self.stream(json!({"type":"message_stop"}));
        self.result("counted");
        while let Some(value) = self.next() {
            if value["type"] != "user" {
                continue;
            }
            let content = &value["message"]["content"];
            let text = content.as_str().or(content[0]["text"].as_str()).unwrap_or_default();
            let answer = format!("echo: {text}");
            let message = format!("msg_{}", self.uuid());
            self.reply(&message, &answer);
            self.result(&answer);
        }
    }

    /// A setting change answered only once the next prompt comes.
    fn held(&mut self) {
        let Some(setting) = self.next() else {
            return;
        };
        if self.next().is_none() {
            return;
        }
        self.say(json!({"type":"control_response","response":
            {"subtype":"success","request_id":setting["request_id"],"response":{}}}));
        self.init();
        self.reply("msg_1", "ok");
        self.result("ok");
    }

    fn init(&mut self) {
        let uuid = self.uuid();
        self.say(json!({"type":"system","subtype":"init","cwd":"/w","session_id":"s1",
            "tools":["Write"],"mcp_servers":[],"model":"claude-test",
            "permissionMode":"default","slash_commands":[],
            "capabilities":["msg_lifecycle_v1"],"uuid":uuid}));
    }

    /// One streamed message holding one text block.
    fn reply(&mut self, message_id: &str, text: &str) {
        self.stream(json!({"type":"message_start","message":message(message_id)}));
        self.stream(json!({"type":"content_block_start","index":0,"content_block":
            {"type":"text","text":""}}));
        self.stream(text_delta(0, text));
        self.snapshot(message_id, json!({"type":"text","text":text}));
        self.stream(json!({"type":"content_block_stop","index":0}));
        self.stream(json!({"type":"message_stop"}));
    }

    fn result(&mut self, text: &str) {
        let uuid = self.uuid();
        self.say(json!({"type":"result","subtype":"success","is_error":false,
            "duration_ms":10,"duration_api_ms":5,"num_turns":1,"result":text,
            "stop_reason":"end_turn","session_id":"s1","total_cost_usd":0.0,
            "usage":{"input_tokens":1,"output_tokens":1},"uuid":uuid}));
    }

    fn lifecycle(&mut self, id: &str, state: &str) {
        let uuid = self.uuid();
        self.say(json!({"type":"command_lifecycle","command_uuid":id,"state":state,
            "session_id":"s1","uuid":uuid}));
    }

    fn snapshot(&mut self, message_id: &str, block: Value) {
        let uuid = self.uuid();
        let mut message = message(message_id);
        message["content"] = json!([block]);
        self.say(json!({"type":"assistant","session_id":"s1","parent_tool_use_id":null,
            "uuid":uuid,"message":message}));
    }

    fn stream(&mut self, event: Value) {
        let line = self.stream_event(event);
        self.say(line);
    }

    fn stream_event(&mut self, event: Value) -> Value {
        let uuid = self.uuid();
        json!({"type":"stream_event","event":event,"session_id":"s1",
            "parent_tool_use_id":null,"uuid":uuid})
    }

    fn say(&mut self, value: Value) {
        self.pipe.say(&value);
    }

    fn uuid(&mut self) -> String {
        self.serial += 1;
        format!("uuid-{}", self.serial)
    }
}

fn message(id: &str) -> Value {
    json!({"model":"claude-test","id":id,"type":"message","role":"assistant",
        "content":[],"usage":{"input_tokens":1,"output_tokens":1}})
}

fn text_delta(index: u64, text: &str) -> Value {
    json!({"type":"content_block_delta","index":index,
        "delta":{"type":"text_delta","text":text}})
}

fn write_input() -> Value {
    json!({"file_path":"/w/f.txt","content":"ok"})
}

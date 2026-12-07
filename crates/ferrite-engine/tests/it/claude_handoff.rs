//! A Claude Session handed over mid-turn (`Session::freeze`,
//! `ClaudeSession::thaw`), against a stand-in CLI: this test program
//! itself, linked under the CLI's name, playing a scripted turn line by
//! line. Before any test starts, a constructor sends a run of this program
//! under that name, or in a role of the cross-process hand-over, to its
//! part instead.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use ferrite_core::activity::{ActivityEvent, ExecutionEvent};
use ferrite_core::{DecisionAnswer, QueueEvent, SessionEvent};
use ferrite_engine::providers::handoff::{SessionHandoff, Transferred};
use ferrite_engine::providers::{ClaudeConfig, ClaudeSession};

/// Which script the stand-in plays.
const SCENARIO: &str = "FERRITE_HANDOFF_SCENARIO";
/// Which side of a cross-process hand-over a run of this program plays.
const ROLE: &str = "FERRITE_HANDOFF_ROLE";
/// Where the roles find the stand-in, and where they write what they saw.
const CLI: &str = "FERRITE_HANDOFF_CLI";
const OUT: &str = "FERRITE_HANDOFF_OUT";
/// Unix: the hand-off, where the successor `exec`ed into finds it.
#[cfg(unix)]
const HANDOFF: &str = "FERRITE_HANDOFF";

/// The numbered deltas the `count` script streams.
const COUNT: usize = 5000;
/// How many of them the old Server takes before it freezes.
const TAKEN_BEFORE_FREEZE: usize = 500;

const WAIT: Duration = Duration::from_secs(20);

#[ctor::ctor(unsafe)]
fn dispatch() {
    let exe = std::env::current_exe().ok();
    if exe.as_deref().and_then(Path::file_stem).and_then(|stem| stem.to_str()) == Some("claude") {
        stand_in::run();
        std::process::exit(0);
    }
    match std::env::var(ROLE).as_deref() {
        Ok("old") => roles::old(),
        Ok("successor") => roles::successor(),
        _ => return,
    }
    std::process::exit(0);
}

/// A turn frozen mid-flight and thawed in this same process — a streamed
/// text block open, a Write call open, its permission asked, a prompt
/// queued, half a line in the pipe — runs on as one never frozen: the same
/// events, from the same CLI process, its permission answered whole.
#[test]
fn a_turn_frozen_and_thawed_in_place_runs_on_as_if_never_frozen() {
    let straight = play_turn(false);
    let handed = play_turn(true);
    let (before, after) = handed.pids;
    assert!(before.is_some());
    assert_eq!(after, before, "the same CLI process");
    let said = format!("{:?}", handed.events);
    assert!(said.contains("Wrote f.txt"), "the permission's answer: {said}");
    assert!(
        handed
            .events
            .iter()
            .any(|event| matches!(event, SessionEvent::Queue(QueueEvent::Started { .. }))),
        "the queued prompt starts: {said}"
    );
    assert_eq!(handed.events, straight.events);
}

/// The old Server freezes a Session mid-stream, transfers it to its
/// successor and exits; the successor adopts it and reads on with nothing
/// lost or repeated, and writes to the CLI. Windows duplicates the handles
/// into a successor process; Unix `exec`s into it.
#[test]
fn a_session_crosses_into_the_next_server_process_without_a_gap() {
    let out = scratch("cross");
    let run = Command::new(std::env::current_exe().unwrap())
        .env(ROLE, "old")
        .env(CLI, stand_in())
        .env(OUT, &out)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "the old Server failed: {said}");
    let (old_pid, old) = read_record(&out.join("old.json"), &said);
    let (new_pid, new) = read_record(&out.join("new.json"), &said);
    assert_eq!(new_pid, old_pid, "the same CLI process");
    assert!(old.matches(',').count() >= TAKEN_BEFORE_FREEZE);
    assert!(new.ends_with(",end"), "the successor read on to the end");
    let expected = (1..=COUNT).map(|n| format!("{n},")).collect::<String>() + "end";
    let whole = old.clone() + &new;
    let parted = whole
        .bytes()
        .zip(expected.bytes())
        .position(|(got, want)| got != want);
    assert!(
        whole == expected,
        "{} bytes for {} expected; first difference at {parted:?}, the old Server's part ending {:?}",
        whole.len(),
        expected.len(),
        &old[old.len().saturating_sub(40)..]
    );
}

/// Dropping a frozen Session ends nothing: its CLI runs on, and a Session
/// thawed from the hand-off talks to it. Dropping that one ends the CLI.
#[test]
fn a_frozen_session_dropped_ends_nothing_and_a_thawed_one_ends_its_cli() {
    let mut session = ClaudeSession::spawn(config("echo", &stand_in())).unwrap();
    let pid = session.pid().unwrap();
    session.send("one").unwrap();
    until(session.events(), &mut Vec::new(), is_turn_end);
    let handoff = session.freeze().unwrap();
    drop(session);
    assert!(!ended_within(pid, Duration::from_millis(500)), "the CLI runs on");

    let mut thawed = ClaudeSession::thaw(ClaudeConfig::default(), handoff).unwrap();
    thawed.send("two").unwrap();
    let mut seen = Vec::new();
    until(thawed.events(), &mut seen, is_turn_end);
    assert_eq!(spoken(&seen), "two");
    drop(thawed);
    assert!(ended_within(pid, WAIT), "the thawed Session's drop ends its CLI");
}

/// A freeze while a setting change waits on the CLI's answer is refused
/// (`WouldBlock`), and the Session runs on as if never asked: the answer
/// arrives, and the next turn plays out.
#[test]
fn a_freeze_refused_for_a_setting_in_flight_leaves_the_session_running() {
    let mut session = ClaudeSession::spawn(config("setting", &stand_in())).unwrap();
    let ack = session.set_effort(Some("high")).unwrap();
    let refused = session.freeze().unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::WouldBlock, "{refused}");
    session.send("go").unwrap();
    assert!(ack.recv_timeout(WAIT).unwrap().is_ok());
    let mut seen = Vec::new();
    until(session.events(), &mut seen, is_turn_end);
    assert_eq!(spoken(&seen), "ok");
}

/// What one run of the `turn` script produced, and the CLI's pid before
/// and after the point a hand-over would be.
struct Played {
    events: Vec<SessionEvent>,
    pids: (Option<u32>, Option<u32>),
}

/// The `turn` script, driven to its end; frozen and thawed in place at
/// its most outstanding moment when `hand_over`.
fn play_turn(hand_over: bool) -> Played {
    let mut session = ClaudeSession::spawn(config("turn", &stand_in())).unwrap();
    let before = session.pid();
    let mut seen = Vec::new();
    session.send("write f.txt").unwrap();
    let SessionEvent::DecisionRequested { decision } = until(session.events(), &mut seen, |event| {
        matches!(event, SessionEvent::DecisionRequested { .. })
    }) else {
        unreachable!()
    };
    until(session.events(), &mut seen, |event| spoken_in(event) == Some("Waiting "));
    session.enqueue("q-1", "also this").unwrap();
    until(session.events(), &mut seen, |event| {
        matches!(event, SessionEvent::Queue(QueueEvent::Accepted(_)))
    });
    if hand_over {
        let handoff = session.freeze().unwrap();
        // What the Session produced before the freeze, and nothing after.
        seen.extend(session.events().try_iter());
        assert_eq!(session.events().try_recv(), Err(TryRecvError::Disconnected));
        let thawed = ClaudeSession::thaw(ClaudeConfig::default(), handoff).unwrap();
        // The frozen Session goes, and takes nothing with it.
        drop(std::mem::replace(&mut session, thawed));
    }
    let after = session.pid();
    session
        .respond_to_decision(
            &decision.id,
            DecisionAnswer::Allow {
                input: decision.input.clone(),
            },
        )
        .unwrap();
    until(session.events(), &mut seen, is_turn_end);
    Played {
        events: seen,
        pids: (before, after),
    }
}

/// The stand-in CLI: this test program, linked under the CLI's name.
fn stand_in() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let dir = scratch("cli");
        let path = dir.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        let exe = std::env::current_exe().unwrap();
        if std::fs::hard_link(&exe, &path).is_err() {
            std::fs::copy(&exe, &path).unwrap();
        }
        path
    })
    .clone()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-handoff-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(scenario: &str, cli: &Path) -> ClaudeConfig {
    ClaudeConfig {
        program: cli.display().to_string(),
        env: vec![(SCENARIO.into(), scenario.into())],
        ..Default::default()
    }
}

/// Events into `seen` until `stop` matches one, which is answered.
fn until(
    events: &Receiver<SessionEvent>,
    seen: &mut Vec<SessionEvent>,
    stop: impl Fn(&SessionEvent) -> bool,
) -> SessionEvent {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(left) {
            Ok(event) => {
                seen.push(event.clone());
                if stop(&event) {
                    return event;
                }
            }
            Err(error) => panic!("{error:?}, having seen {seen:#?}"),
        }
    }
}

fn is_turn_end(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::TurnEnded { .. })
}

/// The text Main streamed in `event`.
fn spoken_in(event: &SessionEvent) -> Option<&str> {
    match event {
        SessionEvent::Activity(ActivityEvent::MainContent {
            event: ExecutionEvent::TextDelta { text },
            ..
        })
        | SessionEvent::TextDelta { text } => Some(text),
        _ => None,
    }
}

fn spoken(events: &[SessionEvent]) -> String {
    events.iter().filter_map(spoken_in).collect()
}

fn record(path: &Path, pid: Option<u32>, text: &str) {
    std::fs::write(path, json!({"pid": pid, "text": text}).to_string()).unwrap();
}

fn read_record(path: &Path, said: &str) -> (Option<u32>, String) {
    let record = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{}: {error}; the roles said: {said}", path.display()));
    let record: Value = serde_json::from_str(&record).unwrap();
    let pid = record["pid"].as_u64().map(|pid| pid as u32);
    (pid, record["text"].as_str().unwrap().to_owned())
}

/// Whether process `pid` has ended, waiting up to `within`.
#[cfg(windows)]
fn ended_within(pid: u32, within: Duration) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: plain calls on a handle opened here and closed before return.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return true;
        }
        let ended = WaitForSingleObject(process, within.as_millis() as u32) == WAIT_OBJECT_0;
        CloseHandle(process);
        ended
    }
}

/// Whether process `pid` has ended, waiting up to `within`. The Session
/// reaps its CLI as it ends it, so an ended one names no process.
#[cfg(unix)]
fn ended_within(pid: u32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        // SAFETY: signal 0 only asks whether the pid names a process.
        if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A run that outlives its test is ended: nothing here waits forever.
fn watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(120));
        eprintln!("ferrite-handoff: gave up waiting");
        std::process::exit(3);
    });
}

/// The two Servers of a restart, each a run of this program.
mod roles {
    use super::*;

    /// The Server before the restart: a Session streaming, frozen, handed
    /// to its successor, and then gone.
    pub(super) fn old() {
        watchdog();
        let cli = PathBuf::from(std::env::var_os(CLI).expect("the stand-in"));
        let out = PathBuf::from(std::env::var_os(OUT).expect("an output folder"));
        let mut session = ClaudeSession::spawn(config("count", &cli)).expect("spawn");
        session.send("count").expect("send");
        let mut text = String::new();
        while text.matches(',').count() < TAKEN_BEFORE_FREEZE {
            let event = session.events().recv_timeout(WAIT).expect("deltas");
            text.push_str(spoken_in(&event).unwrap_or_default());
        }
        hand_over(&mut session, &mut text, &out);
    }

    /// Windows: the successor is a process of its own, started first so
    /// the handles can be duplicated into it. It learns this one has gone
    /// as its stdin closes, which only this process's exit does.
    #[cfg(windows)]
    fn hand_over(session: &mut ClaudeSession, text: &mut String, out: &Path) {
        use std::os::windows::io::AsHandle;
        let mut successor = Command::new(std::env::current_exe().unwrap())
            .env(ROLE, "successor")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("the successor");
        let handoff = session.freeze().expect("freeze");
        text.extend(session.events().try_iter().filter_map(|e| spoken_in(&e).map(str::to_owned)));
        let transferred = handoff.transfer(successor.as_handle()).expect("transfer");
        let mut stdin = successor.stdin.take().unwrap();
        writeln!(stdin, "{}", serde_json::to_string(&transferred).unwrap()).unwrap();
        record(&out.join("old.json"), session.pid(), text);
        // Gone without a destructor, as a Server that restarts is.
        std::process::exit(0);
    }

    /// Unix: the successor is this very process, `exec`ed: the pipes stay
    /// open across it, and the CLI stays this process's child.
    #[cfg(unix)]
    fn hand_over(session: &mut ClaudeSession, text: &mut String, out: &Path) {
        use std::os::unix::process::CommandExt;
        let handoff = session.freeze().expect("freeze");
        text.extend(session.events().try_iter().filter_map(|e| spoken_in(&e).map(str::to_owned)));
        record(&out.join("old.json"), session.pid(), text);
        handoff.keep_across_exec().expect("keep the pipes");
        let transferred = serde_json::to_string(&handoff.transfer()).unwrap();
        let error = Command::new(std::env::current_exe().unwrap())
            .env(ROLE, "successor")
            .env(HANDOFF, transferred)
            .exec();
        panic!("exec: {error}");
    }

    /// The Server after the restart: it adopts the Session, writes to the
    /// CLI, and reads the turn to its end.
    pub(super) fn successor() {
        watchdog();
        let out = PathBuf::from(std::env::var_os(OUT).expect("an output folder"));
        let transferred: SessionHandoff<Transferred> =
            serde_json::from_str(&received()).expect("a hand-off");
        // SAFETY: the predecessor transferred these handles into this
        // process for this hand-off, and nothing else here holds them.
        let handoff = unsafe { transferred.adopt() }.expect("adopt");
        let mut session = ClaudeSession::thaw(ClaudeConfig::default(), handoff).expect("thaw");
        session.send("finish").expect("a write to the CLI");
        let mut seen = Vec::new();
        until(session.events(), &mut seen, is_turn_end);
        record(&out.join("new.json"), session.pid(), &spoken(&seen));
    }

    /// The hand-off, once its sender has gone.
    #[cfg(windows)]
    fn received() -> String {
        let mut stdin = io::stdin().lock();
        let mut line = String::new();
        stdin.read_line(&mut line).expect("the hand-off");
        io::copy(&mut stdin, &mut io::sink()).expect("the predecessor's exit");
        line
    }

    #[cfg(unix)]
    fn received() -> String {
        std::env::var(HANDOFF).expect("the hand-off")
    }
}

/// The CLI's part: stream-json in and out, as scripted.
mod stand_in {
    use super::*;

    pub(super) fn run() {
        if std::env::args().nth(1).as_deref() == Some("--version") {
            println!("2.1.243 (Claude Code)");
            return;
        }
        watchdog();
        let mut cli = Cli::new();
        match std::env::var(SCENARIO).as_deref() {
            Ok("turn") => cli.turn(),
            Ok("count") => cli.count(),
            Ok("echo") => cli.echo(),
            Ok("setting") => cli.setting(),
            _ => {}
        }
        // A CLI lives as long as its stdin.
        while cli.next().is_some() {}
    }

    struct Cli {
        input: io::Lines<io::StdinLock<'static>>,
        output: io::StdoutLock<'static>,
        serial: u32,
    }

    impl Cli {
        fn new() -> Self {
            Self {
                input: io::stdin().lock().lines(),
                output: io::stdout().lock(),
                serial: 0,
            }
        }

        /// Ferrite's next line, answering the handshake and letting the MCP
        /// settle's polls lie on the way.
        fn next(&mut self) -> Option<Value> {
            loop {
                let line = self.input.next()?.ok()?;
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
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
            let line = self.stream_line(text_delta(1, "for you."));
            let (head, tail) = line.split_at(line.len() / 2);
            self.write(head);
            let Some(answer) = self.next() else {
                return;
            };
            self.write(&format!("{tail}\n"));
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

        /// A setting change answered only once the next prompt comes.
        fn setting(&mut self) {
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
            let line = self.stream_line(event);
            self.write(&format!("{line}\n"));
        }

        /// One `stream_event` line, without its newline.
        fn stream_line(&mut self, event: Value) -> String {
            let uuid = self.uuid();
            json!({"type":"stream_event","event":event,"session_id":"s1",
                "parent_tool_use_id":null,"uuid":uuid})
            .to_string()
        }

        fn say(&mut self, value: Value) {
            self.write(&format!("{value}\n"));
        }

        /// Written through at once, a part line included. Ferrite gone, the
        /// write fails, and the stdin that went with it ends the script.
        fn write(&mut self, text: &str) {
            let _ = self.output.write_all(text.as_bytes());
            let _ = self.output.flush();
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
}

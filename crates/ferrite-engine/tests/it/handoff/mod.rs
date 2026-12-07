//! Sessions handed over mid-turn (`Session::freeze`, then the adapter's
//! `thaw`), against stand-in CLIs: this test program itself, linked under
//! a CLI's name, playing a scripted turn line by line. Before any test
//! starts, a constructor sends a run of this program under such a name to
//! that CLI's part, or in a role of the cross-process hand-over to that
//! role. Every adapter answers the same cases; only its stand-in's script
//! and what it waits on are its own.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use ferrite_core::activity::{ActivityEvent, ExecutionEvent};
use ferrite_core::{DecisionAnswer, QueueEvent, SessionEvent};
use ferrite_engine::providers::handoff::{SessionHandoff, Transferred};
use ferrite_engine::providers::Session;

/// The cases every adapter answers, as tests of its own module.
macro_rules! shared_cases {
    ($adapter:ty) => {
        /// A turn frozen mid-flight and thawed in this same process runs on
        /// as one never frozen (`runs_on_as_if_never_frozen`).
        #[test]
        fn a_turn_frozen_and_thawed_in_place_runs_on_as_if_never_frozen() {
            super::runs_on_as_if_never_frozen::<$adapter>();
        }

        /// A Session crosses into the next Server process without a gap
        /// (`crosses_without_a_gap`).
        #[test]
        fn a_session_crosses_into_the_next_server_process_without_a_gap() {
            super::crosses_without_a_gap::<$adapter>();
        }

        /// Dropping a frozen Session ends nothing; dropping a thawed one
        /// ends its CLI (`only_a_thawed_drop_ends_the_cli`).
        #[test]
        fn a_frozen_session_dropped_ends_nothing_and_a_thawed_one_ends_its_cli() {
            super::only_a_thawed_drop_ends_the_cli::<$adapter>();
        }
    };
}

mod claude;
mod codex;
mod grok;

/// Which script the stand-in plays.
const SCENARIO: &str = "FERRITE_HANDOFF_SCENARIO";
/// Which side of a cross-process hand-over a run of this program plays,
/// and for which adapter, by its CLI's name.
const ROLE: &str = "FERRITE_HANDOFF_ROLE";
const ADAPTER: &str = "FERRITE_HANDOFF_ADAPTER";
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
/// The numbered deltas the `paced` script streams, and how far apart: a
/// turn long enough for a real Server to restart in the middle of.
const PACED: usize = 100;
const PACE: Duration = Duration::from_millis(50);

const WAIT: Duration = Duration::from_secs(20);

/// One adapter under the shared cases: its Session on the stand-in, a
/// hand-off of one thawed, and the stand-in's part.
trait Adapter {
    /// The CLI's name, which the stand-in is linked under.
    const CLI: &'static str;
    /// What the stand-in answers `--version` with.
    const VERSION: &'static str;
    fn spawn(scenario: &str, cli: &Path) -> Box<dyn Session>;
    fn thaw(handoff: SessionHandoff) -> Box<dyn Session>;
    /// The stand-in's part in `scenario`, on its stdin and stdout:
    ///
    /// - `turn`: a tool call open, its permission asked, text streaming
    ///   and half of its next line written, until the permission is
    ///   answered; the prompt Ferrite queued meanwhile plays out after.
    /// - `count`: `COUNT` numbered deltas, then `end` once Ferrite writes
    ///   again.
    /// - `echo`: each prompt answered with its own words, a turn apiece.
    /// - `held`: the first request answered only once a prompt comes,
    ///   which is answered `ok`.
    /// - `paced` (Claude's alone): `PACED` numbered deltas `PACE` apart,
    ///   its pid written to `OUT` first, then each prompt answered
    ///   `echo: ` and its words; for `ferrited`'s restart proof.
    fn play(scenario: &str);
}

#[ctor::ctor(unsafe)]
fn dispatch() {
    if act::<claude::Claude>() || act::<codex::Codex>() || act::<grok::Grok>() {
        std::process::exit(0);
    }
}

/// Play `A`'s part if this run is one: its stand-in CLI, or a role in
/// handing one of its Sessions over.
fn act<A: Adapter>() -> bool {
    let exe = std::env::current_exe().ok();
    if exe.as_deref().and_then(Path::file_stem).and_then(|stem| stem.to_str()) == Some(A::CLI) {
        if std::env::args().nth(1).as_deref() == Some("--version") {
            println!("{}", A::VERSION);
        } else {
            watchdog();
            A::play(&std::env::var(SCENARIO).unwrap_or_default());
        }
        return true;
    }
    if std::env::var(ADAPTER).as_deref() != Ok(A::CLI) {
        return false;
    }
    match std::env::var(ROLE).as_deref() {
        Ok("old") => roles::old::<A>(),
        Ok("successor") => roles::successor::<A>(),
        _ => return false,
    }
    true
}

/// A turn frozen mid-flight and thawed in this same process — text
/// streaming, a tool call open, its permission asked, a prompt queued or
/// steering, half a line in the pipe — runs on as one never frozen: the
/// same events, from the same CLI process, its permission answered whole.
fn runs_on_as_if_never_frozen<A: Adapter>() {
    let straight = play_turn::<A>(false);
    let handed = play_turn::<A>(true);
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

/// What one run of the `turn` script produced, and the CLI's pid before
/// and after the point a hand-over would be.
struct Played {
    events: Vec<SessionEvent>,
    pids: (Option<u32>, Option<u32>),
}

/// The `turn` script, driven to its end; frozen and thawed in place at
/// its most outstanding moment when `hand_over`.
fn play_turn<A: Adapter>(hand_over: bool) -> Played {
    let mut session = A::spawn("turn", &stand_in::<A>());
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
        // The frozen Session goes, and takes nothing with it.
        drop(std::mem::replace(&mut session, A::thaw(handoff)));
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
    // The turn the queued prompt plays in, the first one's or its own,
    // ends last.
    let mut started = false;
    until(session.events(), &mut seen, |event| {
        started |= matches!(event, SessionEvent::Queue(QueueEvent::Started { .. }));
        started && is_turn_end(event)
    });
    Played {
        events: seen,
        pids: (before, after),
    }
}

/// The old Server freezes a Session mid-stream, transfers it to its
/// successor and exits; the successor adopts it and reads on with nothing
/// lost or repeated, and writes to the CLI. Windows duplicates the handles
/// into a successor process; Unix `exec`s into it.
fn crosses_without_a_gap<A: Adapter>() {
    let out = scratch(&format!("cross-{}", A::CLI));
    let run = Command::new(std::env::current_exe().unwrap())
        .env(ROLE, "old")
        .env(ADAPTER, A::CLI)
        .env(CLI, stand_in::<A>())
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
fn only_a_thawed_drop_ends_the_cli<A: Adapter>() {
    let mut session = A::spawn("echo", &stand_in::<A>());
    let pid = session.pid().unwrap();
    session.send("one").unwrap();
    until(session.events(), &mut Vec::new(), is_turn_end);
    let handoff = session.freeze().unwrap();
    drop(session);
    assert!(!ended_within(pid, Duration::from_millis(500)), "the CLI runs on");

    let mut thawed = A::thaw(handoff);
    thawed.send("two").unwrap();
    let mut seen = Vec::new();
    until(thawed.events(), &mut seen, is_turn_end);
    assert_eq!(spoken(&seen), "two");
    drop(thawed);
    assert!(ended_within(pid, WAIT), "the thawed Session's drop ends its CLI");
}

/// A freeze while `ask`'s request waits on the CLI's answer, which only
/// this process could take, is refused (`WouldBlock`), and the Session
/// runs on as if never frozen: the answer arrives (`answered`), and the
/// next turn plays out.
fn refused_while_waiting<A: Adapter, W>(
    ask: impl FnOnce(&mut dyn Session) -> W,
    answered: impl FnOnce(W),
) {
    let mut session = A::spawn("held", &stand_in::<A>());
    let waiting = ask(session.as_mut());
    let refused = session.freeze().unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::WouldBlock, "{refused}");
    session.send("go").unwrap();
    answered(waiting);
    let mut seen = Vec::new();
    until(session.events(), &mut seen, is_turn_end);
    assert_eq!(spoken(&seen), "ok");
}

/// `A`'s stand-in: this test program, linked under its CLI's name.
fn stand_in<A: Adapter>() -> PathBuf {
    static LINKING: Mutex<()> = Mutex::new(());
    let _linking = LINKING.lock().unwrap_or_else(PoisonError::into_inner);
    let path = scratch("cli").join(format!("{}{}", A::CLI, std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        let exe = std::env::current_exe().unwrap();
        if std::fs::hard_link(&exe, &path).is_err() {
            std::fs::copy(&exe, &path).unwrap();
        }
    }
    path
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-handoff-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Events into `seen` until `stop` matches one, which is answered.
fn until(
    events: &Receiver<SessionEvent>,
    seen: &mut Vec<SessionEvent>,
    mut stop: impl FnMut(&SessionEvent) -> bool,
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

/// A stand-in's side of its pipes: Ferrite's JSON lines in, its own out.
struct Pipe {
    input: io::Lines<io::StdinLock<'static>>,
    output: io::StdoutLock<'static>,
}

impl Pipe {
    fn new() -> Self {
        Self {
            input: io::stdin().lock().lines(),
            output: io::stdout().lock(),
        }
    }

    /// Ferrite's next JSON line; `None` once Ferrite has gone.
    fn read(&mut self) -> Option<Value> {
        loop {
            let line = self.input.next()?.ok()?;
            if let Ok(value) = serde_json::from_str(&line) {
                return Some(value);
            }
        }
    }

    fn say(&mut self, value: &Value) {
        self.write(&format!("{value}\n"));
    }

    /// `line` in two halves, Ferrite's next line read between them: what a
    /// freeze meanwhile finds is half a line in the pipe.
    fn split_around_read(&mut self, line: &Value) -> Option<Value> {
        let line = line.to_string();
        let (head, tail) = line.split_at(line.len() / 2);
        self.write(head);
        let read = self.read();
        self.write(&format!("{tail}\n"));
        read
    }

    /// Written through at once, a part line included. Ferrite gone, the
    /// write fails, and the stdin that went with it ends the script.
    fn write(&mut self, text: &str) {
        let _ = self.output.write_all(text.as_bytes());
        let _ = self.output.flush();
    }
}

/// The two Servers of a restart, each a run of this program.
mod roles {
    use super::*;

    /// The Server before the restart: a Session streaming, frozen, handed
    /// to its successor, and then gone.
    pub(super) fn old<A: Adapter>() {
        watchdog();
        let cli = PathBuf::from(std::env::var_os(CLI).expect("the stand-in"));
        let out = PathBuf::from(std::env::var_os(OUT).expect("an output folder"));
        let mut session = A::spawn("count", &cli);
        session.send("count").expect("send");
        let mut text = String::new();
        while text.matches(',').count() < TAKEN_BEFORE_FREEZE {
            let event = session.events().recv_timeout(WAIT).expect("deltas");
            text.push_str(spoken_in(&event).unwrap_or_default());
        }
        hand_over(session.as_mut(), &mut text, &out);
    }

    /// Windows: the successor is a process of its own, started first so
    /// the handles can be duplicated into it. It learns this one has gone
    /// as its stdin closes, which only this process's exit does.
    #[cfg(windows)]
    fn hand_over(session: &mut dyn Session, text: &mut String, out: &Path) {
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
    fn hand_over(session: &mut dyn Session, text: &mut String, out: &Path) {
        use std::os::unix::process::CommandExt;
        let handoff = session.freeze().expect("freeze");
        text.extend(session.events().try_iter().filter_map(|e| spoken_in(&e).map(str::to_owned)));
        record(&out.join("old.json"), session.pid(), text);
        handoff.keep_across_exec(true).expect("keep the pipes");
        let transferred = serde_json::to_string(&handoff.transfer()).unwrap();
        let error = Command::new(std::env::current_exe().unwrap())
            .env(ROLE, "successor")
            .env(HANDOFF, transferred)
            .exec();
        panic!("exec: {error}");
    }

    /// The Server after the restart: it adopts the Session, writes to the
    /// CLI, and reads the turn to its end.
    pub(super) fn successor<A: Adapter>() {
        watchdog();
        let out = PathBuf::from(std::env::var_os(OUT).expect("an output folder"));
        let transferred: SessionHandoff<Transferred> =
            serde_json::from_str(&received()).expect("a hand-off");
        // SAFETY: the predecessor transferred these handles into this
        // process for this hand-off, and nothing else here holds them.
        let handoff = unsafe { transferred.adopt() }.expect("adopt");
        let mut session = A::thaw(handoff);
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

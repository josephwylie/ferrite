//! A real `ferrited server` restarted hands its boot to the Server that
//! replaces it (ADR 0054), and `ferrited restart` sees that through.
//!
//! The two proofs mid-turn are ignored: they need the engine's stand-in CLI
//! (`tests/it/handoff`, its `paced` script) at `FERRITE_PROOF_STANDIN`,
//! linked as `claude` into a folder that is all `PATH` holds, with every
//! home a fresh folder, so no other Claude is found. On Windows they need a
//! process outside any job too: inside nextest's, the stand-in's turn never
//! starts (`scripts/restart-proof.ps1` runs them so).
//!
//! The rest need no CLI: `ferrited restart`'s exit codes, against a real
//! Server and against a scripted one (`Fake`) for what a real one does not
//! do on demand. On Windows, nextest runs each test in a job that does not
//! let a process break away from it: a restart there starts its successor
//! inside that job.

#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use ferrite_core::link::{self, Attached, Client, TryClone};
use ferrite_core::protocol::{
    ClientMessage, Command as Cmd, Done, Op, Peer, Resume, ServerMessage, When, WireChoice,
};
use ferrite_core::provider::Provider;
use ferrite_core::ThreadId;

const PATIENCE: Duration = Duration::from_secs(30);
/// How far the stand-in's `paced` script counts.
const PACED: usize = 100;

/// `ferrited` as built beside this test: the runner says where.
fn built_ferrited() -> PathBuf {
    std::env::var_os("CARGO_BIN_EXE_ferrited").unwrap().into()
}

#[test]
#[ignore = "run by scripts/restart-proof.ps1, with the stand-in CLI"]
fn a_restarted_server_hands_its_running_turn_to_its_successor() {
    let proof = Proof::new("turn");
    let server = proof.server(built_ferrited());
    let old_pid = server.id();
    let mut window = proof.window();
    println!("server pid {old_pid}: boot {}, instance {}", window.boot_id, window.instance);
    let (thread, cli_pid) = proof.counting(&mut window);
    let before = window.counted();
    println!("before the restart: CLI pid {cli_pid}, counted to {before}, seq {}", window.seq);

    window.command(Op::Restart { when: When::Now });
    window.until_let_go();
    assert!(window.restarting, "the window heard it restart");
    // The turn runs on until it is frozen, and what was sent before then
    // reaches the window after the ask.
    let held = window.counted();
    let api = link::api_address(&proof.store);
    let mark = ferrite_core::server::restart::mark(&api);
    #[cfg(windows)]
    {
        let mut server = server;
        let exited = wait(&mut server, PATIENCE).expect("the old Server exits");
        println!("old server {old_pid} exited: {exited}");
    }
    println!("the window held up to {held}; the restart's mark stands: {}", mark.exists());

    // The agents' CLI, asked in the gap, waits for the successor.
    let listed = serde_json::from_value(serde_json::json!({"id": "1", "method": "thread.list", "params": {}}))
        .unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = ferrite_engine::api::cli::call(&listed, &api, &mut out, &mut err);
    println!("`ferrite thread list` in the gap: status {status}");
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&err));
    assert!(!mark.exists(), "the successor listens, and took the mark away");

    let mut back = proof.window();
    println!("after the restart: boot {}, instance {}", back.boot_id, back.instance);
    assert_eq!(back.boot_id, window.boot_id, "the same boot");
    assert_ne!(back.instance, window.instance, "another instance");
    assert!(alive(cli_pid), "the CLI {cli_pid} still runs");

    back.watch(
        thread,
        Some(Resume {
            boot_id: window.boot_id.clone(),
            after: window.seq,
        }),
    );
    back.until(|back| back.counted() == PACED && back.said_kind("turn_ended"));
    let first = back.numbers().into_iter().min().unwrap();
    println!(
        "after the restart: counted on from {first} to {}, with {} openings, and the turn ended",
        back.counted(),
        back.openings
    );
    assert_eq!(first, held + 1, "no delta lost or repeated");
    assert_eq!(back.openings, 0, "resumed from the ring");

    back.command(Op::Send {
        thread,
        text: "after the restart".into(),
        prompt_id: None,
    });
    back.until(|back| back.said("echo: after the restart"));
    println!("a prompt sent after the restart was answered by CLI {cli_pid}");
    assert!(alive(cli_pid), "the same CLI answered");

    back.command(Op::Stop { when: When::Now });
    back.until_let_go();
    let deadline = Instant::now() + PATIENCE;
    while alive(cli_pid) {
        assert!(Instant::now() < deadline, "the CLI ends with the Server");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("stopped: the CLI ended with the Server");
    println!("--- the Servers' log\n{}", proof.log());
}

/// `ferrited restart` mid-turn exits 0 once the successor answers: the same
/// boot on another instance, the turn still running there.
#[test]
#[ignore = "run by scripts/restart-proof.ps1, with the stand-in CLI"]
fn ferrited_restart_mid_turn_exits_0_once_the_successor_runs_the_turn_on() {
    let proof = Proof::new("command-turn");
    let _server = proof.server(built_ferrited());
    let mut window = proof.window();
    let (thread, cli_pid) = proof.counting(&mut window);

    let restarted = proof.restart(&[]);
    println!("`ferrited restart`: {}", said(&restarted));
    assert_eq!(restarted.status.code(), Some(0), "{}", said(&restarted));

    let mut back = proof.window();
    assert_eq!(back.boot_id, window.boot_id, "the same boot");
    assert_ne!(back.instance, window.instance, "another instance");
    assert!(alive(cli_pid), "the CLI {cli_pid} still runs");
    back.watch(thread, None);
    back.until(|back| back.said_kind("turn_ended"));
    assert_eq!(back.counted(), PACED, "the turn ran on to its end");
    println!("the turn ran on to {PACED} after the restart, on CLI {cli_pid}");
}

/// Against a Server that hands over: 0 once another instance of the same
/// boot answers, asked now or once idle.
#[test]
fn ferrited_restart_exits_0_once_another_instance_of_the_boot_answers() {
    let proof = Proof::new("command");
    let _server = proof.server(built_ferrited());
    let before = proof.window();

    let now = proof.restart(&[]);
    assert_eq!(now.status.code(), Some(0), "{}", said(&now));
    let after_now = proof.window();
    assert_eq!(after_now.boot_id, before.boot_id, "the same boot");
    assert_ne!(after_now.instance, before.instance, "another instance");

    let idle = proof.restart(&["--when", "idle"]);
    assert_eq!(idle.status.code(), Some(0), "{}", said(&idle));
    assert!(said(&idle).contains("idle"), "{}", said(&idle));
    let after_idle = proof.window();
    assert_eq!(after_idle.boot_id, before.boot_id);
    assert_ne!(after_idle.instance, after_now.instance);
}

/// A second request while one is under way is harmless: both see a
/// successor of the same boot through.
#[test]
fn two_restarts_asked_at_once_both_exit_0_on_the_same_boot() {
    let proof = Proof::new("twice");
    let _server = proof.server(built_ferrited());
    let before = proof.window();
    let ask = || {
        proof
            .ferrited(built_ferrited())
            .arg("restart")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (first, second) = (ask(), ask());
    for done in [first.wait_with_output().unwrap(), second.wait_with_output().unwrap()] {
        assert_eq!(done.status.code(), Some(0), "{}", said(&done));
    }
    let after = proof.window();
    assert_eq!(after.boot_id, before.boot_id, "the same boot");
    assert_ne!(after.instance, before.instance);
}

/// A request that meets another restart's gap sees that restart through
/// and asks for none: each restart ends every Thread it cannot freeze.
#[test]
fn a_restart_asked_in_another_restarts_gap_asks_nothing_and_exits_0() {
    let proof = Proof::new("fake-gap");
    proof.mark_restarting("b-1", "i-1");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.refuse();
        fake.welcome("b-1", Some("i-2"));
        assert_eq!(fake.restart_asked(), None, "the successor is asked nothing");
    });
    let done = proof.restart_within(Duration::from_secs(1), &[]);
    assert_eq!(done.status.code(), Some(0), "{}", said(&done));
    fake.join();
}

/// In the gap, the process the mark names answering again is a restart
/// that failed: 1.
#[test]
fn the_restarting_server_answering_after_its_gap_exits_1() {
    let proof = Proof::new("fake-gap-failed");
    proof.mark_restarting("b-1", "i-1");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.refuse();
        fake.welcome("b-1", Some("i-1"));
        assert_eq!(fake.restart_asked(), None, "it is asked nothing");
    });
    let done = proof.restart_within(Duration::from_secs(1), &[]);
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("The same server is still running"), "{}", said(&done));
    fake.join();
}

/// With no Server it fails, and starts none.
#[test]
fn ferrited_restart_without_a_server_exits_1_and_starts_none() {
    let proof = Proof::new("none");
    let done = proof.restart(&[]);
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("no Ferrite server answers"), "{}", said(&done));
    assert!(link::connect(&link::address(&proof.store)).is_err(), "none started");
}

#[test]
fn ferrited_restart_misused_exits_2() {
    let proof = Proof::new("usage");
    for args in [&["--when", "later"][..], &["--when"], &["now"]] {
        let done = proof.restart(args);
        assert_eq!(done.status.code(), Some(2), "{args:?}: {}", said(&done));
        assert!(said(&done).contains("usage: ferrited restart"), "{}", said(&done));
    }
}

/// A Server whose executable is gone refuses, and says so.
#[test]
fn a_server_whose_executable_is_gone_refuses_and_ferrited_restart_exits_1() {
    let proof = Proof::new("gone");
    let copy = proof.copy_of_ferrited();
    let _server = proof.server(&copy);
    let before = proof.window();
    std::fs::rename(&copy, copy.with_extension("moved")).unwrap();

    let done = proof.restart(&[]);
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("this server's executable is gone"), "{}", said(&done));
    let after = proof.window();
    assert_eq!(after.instance, before.instance, "the same Server carries on");
}

/// An update replaces the executable under a running Server, as `cargo
/// install` does, by renaming the new one over it. The restart runs the
/// new one: on Linux the running image's own path then reads `… (deleted)`,
/// and a restart into that would be refused as gone.
#[cfg(unix)]
#[test]
fn a_server_whose_executable_an_update_replaced_restarts_into_the_new_one() {
    let proof = Proof::new("replaced");
    let copy = proof.copy_of_ferrited();
    let _server = proof.server(&copy);
    let before = proof.window();
    let update = copy.with_extension("new");
    std::fs::copy(built_ferrited(), &update).unwrap();
    std::fs::rename(&update, &copy).unwrap();

    let done = proof.restart(&[]);
    assert_eq!(done.status.code(), Some(0), "{}", said(&done));
    let after = proof.window();
    assert_eq!(after.boot_id, before.boot_id);
    assert_ne!(after.instance, before.instance);
}

/// A restart whose successor cannot start does not happen: on Windows the
/// Server says so before it lets its clients go; on Unix its `exec` fails
/// after, and the same instance answers again. Either way, 1.
#[test]
fn a_restart_that_does_not_happen_exits_1() {
    let proof = Proof::new("broken");
    let copy = proof.copy_of_ferrited();
    let _server = proof.server(&copy);
    let before = proof.window();
    std::fs::rename(&copy, copy.with_extension("moved")).unwrap();
    std::fs::write(&copy, "not a program").unwrap();

    let done = proof.restart(&[]);
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("did not restart"), "{}", said(&done));
    if cfg!(unix) {
        assert!(said(&done).contains("The same server is still running"), "{}", said(&done));
    }
    let after = proof.window();
    assert_eq!(after.instance, before.instance, "the same Server carries on");
}

/// A Server that refuses the restart: 1, with its reason.
#[test]
fn a_refused_restart_exits_1_with_the_servers_reason() {
    let proof = Proof::new("fake-refused");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.welcome("b-1", Some("i-1"));
        let id = fake.restart_asked().expect("asked");
        fake.say(serde_json::json!({"type": "reply", "id": id,
            "error": {"code": "failed", "message": "this server's executable is gone"}}));
        fake.until_closed();
    });
    let done = proof.restart(&[]);
    fake.join();
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("this server's executable is gone"), "{}", said(&done));
}

/// `Ferrite did not restart`, said while the client waits: 1, with why.
#[test]
fn a_restart_the_server_says_did_not_happen_exits_1() {
    let proof = Proof::new("fake-notice");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.welcome("b-1", Some("i-1"));
        let id = fake.restart_asked().expect("asked");
        fake.say(serde_json::json!({"type": "reply", "id": id}));
        fake.say(serde_json::json!({"type": "notification", "title": "Ferrite did not restart",
            "body": "the new server exited before it took over", "important": true}));
        fake.until_closed();
    });
    let done = proof.restart(&[]);
    fake.join();
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("the new server exited before it took over"), "{}", said(&done));
}

/// Let go for the restart, the client reaches the same instance again: 1.
#[test]
fn the_same_instance_after_the_restart_exits_1() {
    let proof = Proof::new("fake-same");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.welcome("b-1", Some("i-1"));
        let id = fake.restart_asked().expect("asked");
        fake.say(serde_json::json!({"type": "reply", "id": id}));
        fake.say(serde_json::json!({"type": "restarting", "when": "now"}));
        fake.let_go();
        fake.welcome("b-1", Some("i-1"));
        fake.until_closed();
    });
    let done = proof.restart(&[]);
    fake.join();
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("The same server is still running"), "{}", said(&done));
}

/// A connection that drops while the restart waits for idle is no sign,
/// and starts no clock: the restart that comes long after is seen through.
#[test]
fn a_reconnect_while_the_restart_waits_for_idle_starts_no_timeout() {
    let proof = Proof::new("fake-reconnect");
    let timeout = Duration::from_secs(1);
    let fake = Fake::serve(&proof.store, move |fake| {
        fake.welcome("b-1", Some("i-1"));
        let id = fake.restart_asked().expect("asked");
        fake.say(serde_json::json!({"type": "reply", "id": id}));
        fake.let_go();
        fake.welcome("b-1", Some("i-1"));
        std::thread::sleep(3 * timeout);
        fake.say(serde_json::json!({"type": "restarting", "when": "idle"}));
        fake.let_go();
        fake.welcome("b-1", Some("i-2"));
        fake.until_closed();
    });
    let done = proof.restart_within(timeout, &["--when", "idle"]);
    assert_eq!(done.status.code(), Some(0), "{}", said(&done));
    fake.join();
}

/// Let go for the restart, nothing answers within the timeout: 1.
#[test]
fn no_successor_in_time_exits_1() {
    let proof = Proof::new("fake-gone");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.welcome("b-1", Some("i-1"));
        let id = fake.restart_asked().expect("asked");
        fake.say(serde_json::json!({"type": "reply", "id": id}));
        fake.say(serde_json::json!({"type": "restarting", "when": "now"}));
        fake.stop_listening();
    });
    let asked = Instant::now();
    let done = proof.restart_within(Duration::from_secs(1), &[]);
    fake.join();
    assert_eq!(done.status.code(), Some(1), "{}", said(&done));
    assert!(said(&done).contains("Not back after 1 s"), "{}", said(&done));
    assert!(asked.elapsed() >= Duration::from_secs(1));
}

/// A Server from before restarts handed over names no instance and ends
/// every agent's turn when it restarts: `--when now` is refused before it
/// is asked, and `--when idle` sees a new boot through.
#[test]
fn a_server_that_does_not_hand_over_is_restarted_only_once_idle() {
    let proof = Proof::new("fake-old");
    let fake = Fake::serve(&proof.store, |fake| {
        fake.welcome("b-1", None);
        assert_eq!(fake.restart_asked(), None, "`now` is never asked");
        fake.welcome("b-1", None);
        let id = fake.restart_asked().expect("asked");
        fake.say(serde_json::json!({"type": "reply", "id": id}));
        fake.say(serde_json::json!({"type": "restarting", "when": "idle"}));
        fake.let_go();
        fake.welcome("b-2", None);
        fake.until_closed();
    });
    let now = proof.restart(&["--when", "now"]);
    assert_eq!(now.status.code(), Some(1), "{}", said(&now));
    assert!(said(&now).contains("--when idle"), "{}", said(&now));
    let idle = proof.restart(&["--when", "idle"]);
    fake.join();
    assert_eq!(idle.status.code(), Some(0), "{}", said(&idle));
}

/// One proof's folders: a Store, a home and a `bin` that is all `PATH`
/// holds. Whatever Server listens for the Store is stopped when it ends,
/// passed or not: a Server started detached outlives the test otherwise.
struct Proof {
    root: PathBuf,
    store: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

impl Proof {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("restart-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let proof = Self {
            store: root.join("ferrite").join("threads"),
            home: root.join("home"),
            bin: root.join("bin"),
            root,
        };
        for dir in [&proof.store, &proof.home, &proof.bin] {
            std::fs::create_dir_all(dir).unwrap();
        }
        proof
    }

    /// `executable server`, once it answers.
    fn server(&self, executable: impl AsRef<Path>) -> std::process::Child {
        let server = self.ferrited(executable).arg("server").spawn().unwrap();
        drop(self.window());
        server
    }

    /// The mark a Server sets as it restarts, naming it.
    fn mark_restarting(&self, boot_id: &str, instance: &str) {
        let restarting = ferrite_core::server::restart::Process {
            boot_id: boot_id.into(),
            instance: Some(instance.into()),
        };
        let api = link::api_address(&self.store);
        ferrite_core::server::restart::set_mark(&api, &restarting).unwrap();
    }

    /// `ferrited restart args…`, run to its end.
    fn restart(&self, args: &[&str]) -> Output {
        self.ferrited(built_ferrited()).arg("restart").args(args).output().unwrap()
    }

    /// [`Proof::restart`], `timeout` in place of its 30 s.
    fn restart_within(&self, timeout: Duration, args: &[&str]) -> Output {
        self.ferrited(built_ferrited())
            .arg("restart")
            .args(args)
            .env("FERRITE_RESTART_TIMEOUT_MS", timeout.as_millis().to_string())
            .output()
            .unwrap()
    }

    fn ferrited(&self, executable: impl AsRef<Path>) -> Command {
        let mut command = Command::new(executable.as_ref());
        command
            .env("FERRITE_STORE", &self.store)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", self.home.join("AppData").join("Roaming"))
            .env("LOCALAPPDATA", self.home.join("AppData").join("Local"))
            .env("PATH", self.path())
            .env("FERRITE_HANDOFF_SCENARIO", "paced")
            .env("FERRITE_HANDOFF_OUT", self.root.join("cli.pid"))
            // A terminal's launch: the login shell is not asked.
            .env("TERM", "dumb");
        command
    }

    fn path(&self) -> std::ffi::OsString {
        #[cfg(windows)]
        let system = {
            let root = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
            vec![root.join("System32"), root]
        };
        #[cfg(unix)]
        let system = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
        std::env::join_paths(std::iter::once(self.bin.clone()).chain(system)).unwrap()
    }

    /// `ferrited` copied into the proof's folder, to start a Server from
    /// an executable the test may move.
    fn copy_of_ferrited(&self) -> PathBuf {
        let copy = self
            .root
            .join("install")
            .join(format!("ferrited{}", std::env::consts::EXE_SUFFIX));
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::copy(built_ferrited(), &copy).unwrap();
        copy
    }

    fn window(&self) -> Window {
        Window::attach_within(&link::address(&self.store), PATIENCE).expect("a Server")
    }

    /// A Thread on the stand-in counting, five deltas in: it and the
    /// CLI's pid.
    fn counting(&self, window: &mut Window) -> (ThreadId, u32) {
        let standin = PathBuf::from(std::env::var_os("FERRITE_PROOF_STANDIN").expect("FERRITE_PROOF_STANDIN"));
        let cli = self.bin.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        std::fs::hard_link(&standin, &cli)
            .or_else(|_| std::fs::copy(&standin, &cli).map(drop))
            .unwrap();
        let work = self.root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let thread = window.open(&work);
        window.watch(thread, None);
        window.command(Op::Send { thread, text: "count".into(), prompt_id: None });
        window.until(|window| window.counted() >= 5);
        let pid = std::fs::read_to_string(self.root.join("cli.pid")).unwrap();
        (thread, pid.trim().parse().unwrap())
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("ferrite").join("logs").join("server.log"))
            .unwrap_or_default()
    }
}

impl Drop for Proof {
    fn drop(&mut self) {
        if let Some(mut window) = Window::attach_within(&link::address(&self.store), Duration::from_secs(1)) {
            window.command(Op::Stop { when: When::Now });
        }
    }
}

/// What a finished `ferrited` said, stdout and stderr.
fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A Server that says only what its script says, one client at a time, at
/// the Store's address.
struct Fake {
    store: PathBuf,
    listener: Option<link::Listener>,
    client: Option<(BufReader<link::Stream>, link::Stream)>,
}

impl Fake {
    fn serve(store: &Path, script: impl FnOnce(&mut Fake) + Send + 'static) -> Script {
        let listener = link::listen(&link::address(store)).unwrap();
        let mut fake = Fake {
            store: store.to_path_buf(),
            listener: Some(listener),
            client: None,
        };
        Script {
            address: link::address(store),
            thread: std::thread::spawn(move || script(&mut fake)),
        }
    }

    /// Take the next client and welcome it as the process `instance` of
    /// `boot_id`.
    fn welcome(&mut self, boot_id: &str, instance: Option<&str>) {
        let stream = self.listener.as_ref().expect("listening").accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut hello = String::new();
        lines.read_line(&mut hello).unwrap();
        assert!(hello.contains("\"hello\""), "{hello}");
        self.client = Some((lines, stream));
        let mut welcome = serde_json::json!({"type": "welcome", "generation": 1,
            "server": {"version": "0.9.0", "executable": "/bin/ferrited"},
            "boot_id": boot_id, "capabilities": []});
        if let Some(instance) = instance {
            welcome["instance"] = instance.into();
        }
        self.say(welcome);
        self.say(serde_json::json!({"type": "snapshot", "boot_id": boot_id, "revision": 0,
            "threads": [], "roster": {"open": [], "parked": []}, "decisions": []}));
    }

    /// Take the next client and close it unwelcomed, as a Server in the
    /// middle of its restart does.
    fn refuse(&mut self) {
        drop(self.listener.as_ref().expect("listening").accept().unwrap());
    }

    /// The id of the `restart` the client asks; `None` when it closes
    /// without.
    fn restart_asked(&mut self) -> Option<u64> {
        let (lines, _) = self.client.as_mut().expect("a client");
        let mut line = String::new();
        if lines.read_line(&mut line).unwrap_or(0) == 0 {
            self.client = None;
            return None;
        }
        let command: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(command["op"], "restart", "{line}");
        command["id"].as_u64()
    }

    fn say(&mut self, message: serde_json::Value) {
        let (_, stream) = self.client.as_mut().expect("a client");
        stream.write_all(format!("{message}\n").as_bytes()).unwrap();
    }

    /// Close this client's connection, as a Server lets it go.
    fn let_go(&mut self) {
        if let Some((_, stream)) = self.client.take() {
            let _ = stream.shutdown();
        }
    }

    /// Let the client go and listen no more.
    fn stop_listening(&mut self) {
        self.let_go();
        self.listener = None;
        let _ = std::fs::remove_file(link::address(&self.store));
    }

    fn until_closed(&mut self) {
        if let Some((lines, _)) = self.client.as_mut() {
            let mut rest = String::new();
            while lines.read_line(&mut rest).unwrap_or(0) > 0 {}
        }
        self.client = None;
    }
}

/// A `Fake` playing its script.
struct Script {
    address: PathBuf,
    thread: std::thread::JoinHandle<()>,
}

impl Script {
    /// Wait for the script's end, failing where it failed. A script still
    /// waiting for a client that will never come is answered by one that
    /// says nothing, which fails it.
    fn join(self) {
        if !self.thread.is_finished() {
            drop(link::connect(&self.address));
        }
        if let Err(failed) = self.thread.join() {
            std::panic::resume_unwind(failed);
        }
    }
}

/// A window over the protocol alone: what it was told of one Thread.
struct Window {
    client: Client,
    boot_id: String,
    instance: String,
    next: u64,
    /// The last `seq` it holds, to resume after.
    seq: u64,
    /// Every input it was sent, as the wire spells it.
    inputs: Vec<String>,
    openings: usize,
    restarting: bool,
}

impl Window {
    fn attach_within(address: &Path, patience: Duration) -> Option<Self> {
        let deadline = Instant::now() + patience;
        let Attached {
            client,
            welcome,
            snapshot,
            ..
        } = loop {
            let hello = ClientMessage::Hello {
                generation: 1,
                client: Peer {
                    name: "restart-proof".into(),
                    version: "0".into(),
                },
                capabilities: Vec::new(),
                history: None,
            };
            match Client::attach_within(address, hello, Duration::from_secs(5)) {
                Ok(attached) => break attached,
                Err(_) if Instant::now() >= deadline => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        let ServerMessage::Welcome { instance, .. } = welcome else {
            panic!("not a welcome: {welcome:?}");
        };
        Some(Self {
            client,
            boot_id: snapshot.boot_id,
            instance: instance.expect("a Server that names its instance"),
            next: 0,
            seq: 0,
            inputs: Vec::new(),
            openings: 0,
            restarting: false,
        })
    }

    fn receive(&mut self, message: ServerMessage) -> Option<ServerMessage> {
        match &message {
            ServerMessage::Input { heard, .. } => {
                self.seq = heard.last();
                self.inputs.push(serde_json::to_string(&message).unwrap());
            }
            ServerMessage::Opening { seq, .. } => {
                self.openings += 1;
                self.seq = *seq;
            }
            ServerMessage::Restarting { .. } => self.restarting = true,
            ServerMessage::Reply { .. } => return Some(message),
            _ => {}
        }
        None
    }

    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            let last = &self.inputs[self.inputs.len().saturating_sub(3)..];
            assert!(!left.is_zero(), "timed out; the last inputs: {last:#?}");
            match self.client.messages.recv_timeout(left) {
                Ok(message) => drop(self.receive(message)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => panic!("the Server went"),
            }
        }
    }

    /// Take what arrives until the Server lets this window go.
    fn until_let_go(&mut self) {
        while let Ok(message) = self.client.messages.recv_timeout(PATIENCE) {
            self.receive(message);
        }
    }

    fn command(&mut self, op: Op) -> Option<Done> {
        self.next += 1;
        let id = self.next;
        self.client
            .send(&ClientMessage::Command(Cmd { id, op }))
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self.client.messages.recv_timeout(left).expect("a reply");
            if let Some(ServerMessage::Reply { id: got, ok, error }) = self.receive(message) {
                if got == id {
                    assert!(error.is_none(), "{error:?}");
                    return ok;
                }
            }
        }
    }

    fn open(&mut self, checkout: &Path) -> ThreadId {
        let opened = self.command(Op::Open {
            provider: Provider::Claude,
            workspace: WireChoice::Main {
                checkout: checkout.to_path_buf(),
            },
        });
        let Some(Done::Thread { thread }) = opened else {
            panic!("not opened: {opened:?}");
        };
        thread
    }

    fn watch(&mut self, thread: ThreadId, resume: Option<Resume>) {
        self.client
            .send(&ClientMessage::Watch { thread, resume })
            .unwrap();
    }

    fn said(&self, text: &str) -> bool {
        let quoted = serde_json::to_string(text).unwrap();
        self.inputs.iter().any(|input| input.contains(&quoted))
    }

    fn said_kind(&self, kind: &str) -> bool {
        self.inputs.iter().any(|input| input.contains(kind))
    }

    /// Every number the stand-in counted that this window was sent.
    fn numbers(&self) -> Vec<usize> {
        let mut numbers = Vec::new();
        for input in &self.inputs {
            for piece in input.split('"') {
                if let Some(number) = piece.strip_suffix(',').and_then(|n| n.parse().ok()) {
                    numbers.push(number);
                }
            }
        }
        numbers
    }

    fn counted(&self) -> usize {
        self.numbers().into_iter().max().unwrap_or(0)
    }
}

#[cfg(windows)]
fn wait(child: &mut std::process::Child, patience: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + patience;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: a handle opened only to wait on, and closed after.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return false;
        }
        let running = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
        CloseHandle(process);
        running
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

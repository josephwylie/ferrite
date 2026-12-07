//! A real `ferrited server` restarted in the middle of a turn hands it to
//! the Server that replaces it: another process on the same boot, the
//! agent's CLI the same process throughout, the rest of the turn arriving
//! after the restart and the next prompt answered there.
//!
//! The CLI is the engine's stand-in (`tests/it/handoff`, its `paced`
//! script), linked as `claude` into a folder that is all `PATH` holds, with
//! every home a fresh folder, so no other Claude is found. Ignored: it
//! needs the stand-in at `FERRITE_PROOF_STANDIN` and, on Windows, a process
//! outside any job, since a Server starts its successor breaking away from
//! its own (`scripts/restart-proof.ps1` runs it so). Windows alone: on
//! Unix the successor is the same process, `exec`ed.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use ferrite_core::link::{self, Attached, Client};
use ferrite_core::protocol::{
    ClientMessage, Command as Cmd, Done, Op, Peer, Resume, ServerMessage, When, WireChoice,
};
use ferrite_core::provider::Provider;
use ferrite_core::ThreadId;

const PATIENCE: Duration = Duration::from_secs(30);
/// How far the stand-in's `paced` script counts.
const PACED: usize = 100;

/// Whatever Server listens at its address is stopped when the proof ends,
/// passed or not: a Server started detached outlives the proof otherwise.
struct Stop(PathBuf);

impl Drop for Stop {
    fn drop(&mut self) {
        if let Some(mut window) = Window::attach_within(&self.0, Duration::from_secs(1)) {
            window.command(Op::Stop { when: When::Now });
        }
    }
}

#[test]
#[ignore = "run by scripts/restart-proof.ps1, with the stand-in CLI"]
fn a_restarted_server_hands_its_running_turn_to_its_successor() {
    let standin = PathBuf::from(std::env::var_os("FERRITE_PROOF_STANDIN").expect("FERRITE_PROOF_STANDIN"));
    let root = std::env::temp_dir().join(format!("ferrite-restart-proof-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = root.join("ferrite").join("threads");
    let home = root.join("home");
    let bin = root.join("bin");
    let work = root.join("work");
    for dir in [&store, &home, &bin, &work] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let cli = bin.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::hard_link(&standin, &cli)
        .or_else(|_| std::fs::copy(&standin, &cli).map(drop))
        .unwrap();
    let cli_pid_file = root.join("cli.pid");

    let mut server = ferrited(&store, &home, &bin, &cli_pid_file).spawn().unwrap();
    let old_pid = server.id();
    let address = link::address(&store);
    let _stop = Stop(address.clone());
    let mut window = Window::attach(&address);
    println!("server pid {old_pid}: boot {}, instance {}", window.boot_id, window.instance);

    let thread = window.open(&work);
    window.watch(thread, None);
    window.command(Op::Send { thread, text: "count".into() });
    window.until(|window| window.counted() >= 5);
    let cli_pid: u32 = std::fs::read_to_string(&cli_pid_file).unwrap().trim().parse().unwrap();
    let before = window.counted();
    println!("before the restart: CLI pid {cli_pid}, counted to {before}, seq {}", window.seq);

    window.command(Op::Restart { when: When::Now });
    window.until_let_go();
    assert!(window.restarting, "the window heard it restart");
    // The turn runs on until it is frozen, and what was sent before then
    // reaches the window after the ask.
    let held = window.counted();
    let exited = wait(&mut server, PATIENCE).expect("the old Server exits");
    let api = ferrite_engine::api::address(&store);
    let mark = ferrite_engine::api::restart_mark(&api);
    println!(
        "old server {old_pid} exited: {exited}; the window held up to {held}; the restart's mark stands: {}",
        mark.exists()
    );

    // The agents' CLI, asked in the gap, waits for the successor.
    let listed = serde_json::from_value(serde_json::json!({"id": "1", "method": "thread.list", "params": {}}))
        .unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = ferrite_engine::api::cli::call(&listed, &api, &mut out, &mut err);
    println!("`ferrite thread list` in the gap: status {status}");
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&err));
    assert!(!mark.exists(), "the successor listens, and took the mark away");

    let mut back = Window::attach(&address);
    let new_pid = u32::from_str_radix(back.instance.split('-').next().unwrap(), 16).unwrap();
    println!("server pid {new_pid}: boot {}, instance {}", back.boot_id, back.instance);
    assert_ne!(new_pid, old_pid, "another Server process");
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
        "after the restart: counted on from {first} to {}, with {} history messages, and the turn ended",
        back.counted(),
        back.histories
    );
    assert_eq!(first, held + 1, "no delta lost or repeated");
    assert_eq!(back.histories, 0, "resumed from the ring");

    back.command(Op::Send {
        thread,
        text: "after the restart".into(),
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
    let log = std::fs::read_to_string(root.join("ferrite").join("logs").join("server.log"))
        .unwrap_or_default();
    println!("--- the Servers' log\n{log}");
    let _ = std::fs::remove_dir_all(&root);
}

fn ferrited(store: &Path, home: &Path, bin: &Path, cli_pid: &Path) -> Command {
    let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
    let path = std::env::join_paths([bin.to_path_buf(), system.join("System32"), system]).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ferrited"));
    command
        .arg("server")
        .env("FERRITE_STORE", store)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home.join("AppData").join("Roaming"))
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env("PATH", path)
        .env("FERRITE_HANDOFF_SCENARIO", "paced")
        .env("FERRITE_HANDOFF_OUT", cli_pid)
        // A terminal's launch: the login shell is not asked.
        .env("TERM", "dumb");
    command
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
    histories: usize,
    restarting: bool,
}

impl Window {
    fn attach(address: &Path) -> Self {
        Self::attach_within(address, PATIENCE).expect("a Server")
    }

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
            };
            match Client::attach(address, hello) {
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
            histories: 0,
            restarting: false,
        })
    }

    fn receive(&mut self, message: ServerMessage) -> Option<ServerMessage> {
        match &message {
            ServerMessage::Input { seq, .. } => {
                self.seq = *seq;
                self.inputs.push(serde_json::to_string(&message).unwrap());
            }
            ServerMessage::History { .. } => self.histories += 1,
            ServerMessage::HistoryEnd { seq, .. } => {
                self.histories += 1;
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

    /// Whether an input of `kind` arrived.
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

/// Whether process `pid` runs.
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

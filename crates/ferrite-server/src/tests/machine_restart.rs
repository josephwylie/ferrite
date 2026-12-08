//! A window restarts a machine's Server (ADR 0026, ADR 0054) as it
//! restarts this computer's, through the bridge: the Server hands its boot
//! to its successor, the window reaches the successor through the bridge,
//! and the turn running there runs on.

use super::restart::{serve_successor, Relaunched};
use super::*;
use ferrite_client::cockpit::{ServerRestart, ServerState};

/// The far end of `ssh box ferrited bridge`, to the Server listening at
/// `address` when the window dials: a machine's successor listens where
/// its Server did, which in one process is another address. Every byte the
/// Server says is kept in `heard`.
fn ssh_to(address: Arc<Mutex<PathBuf>>, heard: Arc<Mutex<Vec<u8>>>) -> ferrite_core::machine::Dial {
    struct Said(link::Stream, Arc<Mutex<Vec<u8>>>);
    impl io::Read for Said {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let read = self.0.read(buf)?;
            self.1.lock().unwrap().extend_from_slice(&buf[..read]);
            Ok(read)
        }
    }
    struct Upload(link::Stream);
    impl io::Write for Upload {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    impl Drop for Upload {
        fn drop(&mut self) {
            let _ = link::TryClone::shutdown(&self.0);
        }
    }
    Box::new(move || {
        let stream = link::connect(&address.lock().unwrap())?;
        Ok(ferrite_core::machine::Tunnel {
            from: Box::new(Said(link::TryClone::try_clone(&stream)?, Arc::clone(&heard))),
            to: Box::new(Upload(stream)),
            ended: Box::new(|| None),
        })
    })
}

/// The `welcome`s among what the Server said: each one's boot and the
/// Server process it names.
fn welcomes(heard: &Mutex<Vec<u8>>) -> Vec<(String, Option<String>)> {
    heard
        .lock()
        .unwrap()
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|message| message["type"] == "welcome")
        .map(|welcome| {
            (
                welcome["boot_id"].as_str().unwrap_or_default().to_string(),
                welcome["instance"].as_str().map(str::to_string),
            )
        })
        .collect()
}

/// Mid-turn on box, the window restarts box's Server by the per-machine
/// path Settings › Connections takes. The window's welcome from the
/// successor carries the same boot and another instance; the turn runs
/// on, what its provider said while no Server read it arrives, and the
/// window never read box as gone.
#[test]
fn a_machines_restart_from_the_window_hands_its_running_turn_over() {
    let dir = scratch("machine-restart");
    let harness = serve_in(dir.clone(), None);
    let address = Arc::new(Mutex::new(harness.address.clone()));
    let heard = Arc::default();
    let bridge = ferrite_core::machine::Bridge::new(
        "box",
        dir.join("box").join("bridge.sock"),
        ssh_to(Arc::clone(&address), Arc::clone(&heard)),
    );
    let mut window = ferrite_client::cockpit::Cockpit::attach(ferrite_client::cockpit::Attach {
        store: dir.join("desktop"),
        server: ferrite_client::cockpit::Endpoint::Machine(Arc::new(bridge)),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: peer(),
        renderer: None,
        browser: false,
        driven: false,
    });
    let machine = window.first_machine();
    pump_until(&mut window, |window| {
        matches!(window.server(machine), Some(ServerState::Attached { .. }))
    });
    let thread = window
        .open(
            machine,
            Provider::Claude,
            ferrite_core::checkout::WorkspaceChoice::Main {
                checkout: dir.clone(),
            },
        )
        .unwrap();
    window.draws_transcripts([thread]);
    let provider = harness.sessions.recv_timeout(PATIENCE).unwrap();
    let _ = window.send(thread, "go".into());
    told_prompts(&harness, 1);
    provider.send(text("BEFORE-RESTART ")).unwrap();
    pump_until(&mut window, |window| shows(window, thread, "BEFORE-RESTART"));
    assert!(window.thread(thread).unwrap().working(), "the turn runs");

    window.restart_server(machine, When::Now).unwrap();
    *address.lock().unwrap() = link::address(&dir.join("next"));
    let Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    // The provider runs on while no Server reads it.
    provider.send(text("AFTER-RESTART ")).unwrap();
    let successor = serve_successor(harness, taken, &dir.join("next"));

    let deadline = Instant::now() + PATIENCE;
    while !matches!(window.server_restart(machine), Some(ServerRestart::Restarted { .. })) {
        assert!(
            Instant::now() < deadline,
            "the restart was never seen through: {:?}",
            window.server_restart(machine)
        );
        window.pump();
        assert!(
            !matches!(window.server(machine), Some(ServerState::Detached { .. })),
            "box is never read as gone"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let welcomes = welcomes(&heard);
    let [(boot, before), (back_on, after)] = &welcomes[..] else {
        panic!("one welcome from each Server process: {welcomes:?}");
    };
    assert_eq!(back_on, boot, "the same boot");
    assert!(before.is_some(), "the Server names its process");
    assert_ne!(after, before, "another Server process");
    pump_until(&mut window, |window| shows(window, thread, "AFTER-RESTART"));
    assert!(window.thread(thread).unwrap().working(), "the turn still runs");

    window.stop_server(machine, When::Now).unwrap();
    assert_eq!(successor.server.join().unwrap(), 0);
}

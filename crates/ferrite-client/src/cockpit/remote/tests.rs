//! A window's link against a Server played by the test.

use super::*;
use std::sync::mpsc;

use ferrite_engine::connection::{Connection, Heard};
use ferrite_core::protocol::{SharedRoster, When, WireChoice};
use ferrite_core::provider::Provider;
use ferrite_core::ThreadKey;

/// A Server that welcomes every window and answers no command: it hands
/// each one to the test, and lets the window go at the `drop_at`th.
fn server_answering_nothing(store: &std::path::Path, drop_at: usize) -> Receiver<Op> {
    server_answering(store, drop_at, |_| None)
}

/// A Server that welcomes every window and hands each command to the
/// test, replying what `reply` makes of it; it lets the window go at the
/// `drop_at`th.
fn server_answering(
    store: &std::path::Path,
    drop_at: usize,
    reply: fn(&Op) -> Option<Result<Done, WireError>>,
) -> Receiver<Op> {
    server_welcoming(store, drop_at, reply, |_| {
        Some(protocol::welcome(1, server_info(), "b-1".into(), 0, server_id(), 0, "i-1".into(), 0))
    })
}

fn server_id() -> ferrite_core::server::ServerId {
    ferrite_core::server::ServerId::new("s-1")
}

fn server_info() -> ServerInfo {
    ServerInfo {
        version: "0.9.0".into(),
        executable: "/bin/ferrite".into(),
    }
}

/// [`server_answering`], welcoming its `n`th connection (from 1) with
/// what `welcome` makes of `n`, or with today's welcome when it makes
/// nothing.
fn server_welcoming(
    store: &std::path::Path,
    drop_at: usize,
    reply: fn(&Op) -> Option<Result<Done, WireError>>,
    welcome: fn(usize) -> Option<ServerMessage>,
) -> Receiver<Op> {
    std::fs::create_dir_all(store).unwrap();
    let listener = link::listen(&link::address(store)).unwrap();
    let (took, taken) = mpsc::channel();
    std::thread::spawn(move || {
        let (heard, hear) = mpsc::channel();
        // The window probes the socket before it attaches: serve every
        // connection, and play the Server to the one that says hello.
        std::thread::spawn(move || {
            for id in 1.. {
                let Ok(stream) = listener.accept() else {
                    return;
                };
                if Connection::serve(id, stream, heard.clone(), ferrite_core::link::LAGGED_BYTES).is_err()
                {
                    return;
                }
            }
        });
        let mut connections = BTreeMap::new();
        let mut commands = 0;
        let mut welcomed = 0;
        for heard in hear {
            match heard {
                Heard::Joined(id, connection) => {
                    connections.insert(id, connection);
                }
                Heard::Message(id, ClientMessage::Hello { .. }) => {
                    let connection = &connections[&id];
                    welcomed += 1;
                    let welcome = welcome(welcomed).unwrap_or_else(|| {
                        protocol::welcome(1, server_info(), "b-1".into(), 0, server_id(), 0, "i-1".into(), 0)
                    });
                    connection.send(welcome).unwrap();
                    connection
                        .send(ServerMessage::Snapshot(Snapshot {
                            boot_id: "b-1".into(),
                            revision: 1,
                            threads: Vec::new(),
                            roster: SharedRoster::default(),
                            decisions: Vec::new(),
                            groups: None,
                            registry: None,
                            notices: None,
                            providers: None,
                            parked: None,
                            digests: None,
                            factory: None,
                        }))
                        .unwrap();
                }
                Heard::Message(id, ClientMessage::Command(command)) => {
                    commands += 1;
                    if commands == drop_at {
                        connections.remove(&id);
                    }
                    if let (Some(connection), Some(answer)) =
                        (connections.get(&id), reply(&command.op))
                    {
                        let (ok, error) = match answer {
                            Ok(done) => (Some(done), None),
                            Err(error) => (None, Some(error)),
                        };
                        let id = command.id;
                        connection
                            .send(ServerMessage::Reply { id, ok, error })
                            .unwrap();
                    }
                    if took.send(command.op).is_err() {
                        return;
                    }
                }
                _ => {}
            }
        }
    });
    taken
}

/// How a window watched the Thread `server_restarting` serves, on its
/// `n`th welcomed connection (from 1).
type Watched = (usize, Option<Resume>);

/// A Server that restarts when asked, welcoming its `n`th connection (from
/// 1) on the boot and with the instance `reached` makes of `n`; or, with
/// `not_restarted`, that says the restart did not happen, and why. Its one
/// open Thread, 1, streams "before" as its history and "after" to a window
/// that resumes it; how each connection watched it goes to the test.
fn server_restarting(
    store: &std::path::Path,
    reached: fn(usize) -> (&'static str, Option<&'static str>),
    not_restarted: Option<&'static str>,
) -> Receiver<Watched> {
    std::fs::create_dir_all(store).unwrap();
    let listener = link::listen(&link::address(store)).unwrap();
    let (told, watched) = mpsc::channel();
    std::thread::spawn(move || {
        let (heard, hear) = mpsc::channel();
        std::thread::spawn(move || {
            for id in 1.. {
                let Ok(stream) = listener.accept() else {
                    return;
                };
                if Connection::serve(id, stream, heard.clone(), ferrite_core::link::LAGGED_BYTES).is_err()
                {
                    return;
                }
            }
        });
        let mut connections = BTreeMap::new();
        let mut welcomed = BTreeMap::new();
        for heard in hear {
            match heard {
                Heard::Joined(id, connection) => {
                    connections.insert(id, connection);
                }
                Heard::Message(id, ClientMessage::Hello { .. }) => {
                    let n = welcomed.len() + 1;
                    welcomed.insert(id, n);
                    let (boot_id, instance) = reached(n);
                    let connection = &connections[&id];
                    let mut welcome =
                        protocol::welcome(1, server_info(), boot_id.into(), 0, server_id(), 0, String::new(), 0);
                    if let ServerMessage::Welcome { instance: sent, .. } = &mut welcome {
                        *sent = instance.map(Into::into);
                    }
                    connection.send(welcome).unwrap();
                    connection
                        .send(ServerMessage::Snapshot(one_thread_open(boot_id)))
                        .unwrap();
                }
                Heard::Message(id, ClientMessage::Watch { thread, resume }) => {
                    let connection = &connections[&id];
                    let stream = match &resume {
                        None => vec![
                            ServerMessage::History {
                                thread,
                                after: 0,
                                inputs: vec![said("before")],
                            },
                            ServerMessage::HistoryEnd {
                                thread,
                                seq: 1,
                                live: Vec::new(),
                            },
                        ],
                        Some(resume) => vec![ServerMessage::Input {
                            thread,
                            seq: resume.after + 1,
                            at_ms: 0,
                            input: said("after"),
                        }],
                    };
                    for message in stream {
                        connection.send(message).unwrap();
                    }
                    if told.send((welcomed[&id], resume)).is_err() {
                        return;
                    }
                }
                Heard::Message(id, ClientMessage::Command(command)) => {
                    let connection = &connections[&id];
                    connection
                        .send(ServerMessage::Reply {
                            id: command.id,
                            ok: None,
                            error: None,
                        })
                        .unwrap();
                    if let (Op::Restart { .. }, Some(reason)) = (&command.op, not_restarted) {
                        connection
                            .send(ServerMessage::Notification {
                                title: protocol::NOT_RESTARTED.into(),
                                body: Some(reason.into()),
                                sound: protocol::WireSound::None,
                                important: true,
                            })
                            .unwrap();
                    } else if let Op::Restart { when } = command.op {
                        connection.send(ServerMessage::Restarting { when }).unwrap();
                        let connection = connections.remove(&id).unwrap();
                        connection.finish(Instant::now() + Duration::from_secs(5));
                    }
                }
                _ => {}
            }
        }
    });
    watched
}

/// A snapshot of a Server on `boot_id` with Thread 1 open.
fn one_thread_open(boot_id: &str) -> Snapshot {
    let state = serde_json::from_value(serde_json::json!({
        "thread": 1,
        "generation": 1,
        "provider": "claude",
        "first_prompt_sent": true,
        "has_prompt_history": true,
        "starting": false,
        "working": true,
        "tuning": false,
        "native_queue_pending": false,
    }))
    .unwrap();
    Snapshot {
        boot_id: boot_id.into(),
        revision: 1,
        threads: vec![state],
        roster: SharedRoster {
            open: vec![ThreadId::new(1)],
            parked: Vec::new(),
        },
        decisions: Vec::new(),
        groups: None,
        registry: None,
        notices: None,
        providers: None,
        parked: None,
        digests: None,
        factory: None,
    }
}

/// An agent's words, as a Server streams them.
fn said(text: &str) -> protocol::WireInput {
    let input = ferrite_core::activity::ActivityInput::Main {
        input: ferrite_core::transcript::Input::Event(ferrite_core::SessionEvent::TextDelta {
            text: format!("{text}\n\n"),
        }),
        at: Instant::now(),
    };
    match protocol::outgoing(&input, None) {
        protocol::Outgoing::Input(input) => input,
        _ => unreachable!("a text delta crosses as an input"),
    }
}

/// A window on the Server for `store`, and the Thread it serves.
fn window_on(store: &std::path::Path) -> (super::super::Cockpit, ThreadKey) {
    let window = super::super::Cockpit::attach(Attach {
        store: store.to_path_buf(),
        server: Endpoint::Local {
            executable: "/bin/false".into(),
        },
        saved_as: ferrite_core::MachineKey(None),
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    let thread = window
        .resolve(&ferrite_core::SavedThread {
            machine: ferrite_core::MachineKey(None),
            thread: ThreadId::new(1),
        })
        .unwrap();
    (window, thread)
}

/// Whether the window's mirror of `thread` shows `text`.
fn shows(window: &super::super::Cockpit, thread: ThreadKey, text: &str) -> bool {
    window.thread(thread).is_some_and(|view| {
        view.transcript()
            .blocks()
            .iter()
            .any(|block| format!("{:?}", block.body).contains(text))
    })
}

/// Pump the window until `done`, answering every state of its Server it
/// read meanwhile.
fn pump_until(
    window: &mut super::super::Cockpit,
    done: impl Fn(&super::super::Cockpit) -> bool,
) -> Vec<ServerState> {
    let machine = window.first_machine();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut read = Vec::new();
    while !done(window) {
        assert!(Instant::now() < deadline, "timed out");
        window.pump();
        let state = window.server(machine).unwrap();
        if read.last() != Some(&state) {
            read.push(state);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    read
}

/// The window restarts the Server it is attached to, and pumps until it
/// has heard how the restart went.
fn restart(window: &mut super::super::Cockpit) -> Vec<ServerState> {
    let machine = window.first_machine();
    window.restart_server(machine, When::Now).unwrap();
    assert_eq!(window.server_restart(machine), Some(&ServerRestart::Restarting));
    pump_until(window, |window| {
        window.server_restart(machine) != Some(&ServerRestart::Restarting)
    })
}

fn remote(store: &std::path::Path) -> Remote {
    let mut remote = Remote::new(Attach {
        store: store.to_path_buf(),
        server: Endpoint::Local {
            executable: "/bin/false".into(),
        },
        saved_as: ferrite_core::MachineKey(None),
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    remote.attach_now();
    remote
}

/// Poll the window until `done`.
fn poll_until(remote: &mut Remote, done: impl Fn(&Remote) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(remote) {
        assert!(Instant::now() < deadline, "timed out: {:?}", remote.state());
        remote.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let store = std::env::temp_dir().join(format!("fr-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    store
}

#[test]
fn unrelated_messages_do_not_extend_a_commands_reply_deadline() {
    let store = scratch("reply-deadline");
    let taken = server_answering_nothing(&store, 0);
    let mut remote = remote(&store);
    let id = remote.next_request + 1;
    let (send, messages) = mpsc::channel();
    remote.attachment.as_mut().unwrap().client.messages = messages;
    let traffic = std::thread::spawn(move || {
        let until = Instant::now() + REPLY_WAIT + Duration::from_millis(500);
        while Instant::now() < until {
            send.send(ServerMessage::Focus {
                thread: ThreadId::new(99),
                fork_of: None,
            })
            .unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        send.send(ServerMessage::Reply {
            id,
            ok: None,
            error: None,
        })
        .unwrap();
    });

    let result = remote.execute(Op::SettingsChanged);
    traffic.join().unwrap();

    assert!(
        matches!(result, Err(WireError { code: ErrorCode::Unconfirmed, .. })),
        "unrelated traffic must not keep a command waiting: {result:?}"
    );
    assert!(remote.poll().iter().any(|arrival| matches!(
        arrival,
        Arrival::Message(ServerMessage::Focus { thread, .. }) if *thread == ThreadId::new(99)
    )));
    assert!(matches!(taken.try_recv(), Ok(Op::SettingsChanged)));
    assert!(taken.try_recv().is_err(), "a timed out command was resent");
    let _ = std::fs::remove_dir_all(&store);
}

/// A first send in flight when an act finds the Server gone is settled
/// at the next poll: its Draft hears it may not have started, and is no
/// longer starting, so it can be sent again.
#[test]
fn a_first_send_the_connection_took_with_it_is_settled() {
    let store = scratch("gone");
    let _taken = server_answering_nothing(&store, 2);
    let mut remote = remote(&store);
    let draft = DraftId::new(1);
    remote
        .bootstrap(
            draft,
            "go",
            Op::Bootstrap {
                provider: Provider::Codex,
                model: None,
                effort: None,
                permission_mode: None,
                workspace: WireChoice::Main {
                    checkout: store.clone(),
                },
                prompt: "go".into(),
                group: None,
                new_group_with: None,
            },
        )
        .unwrap();
    assert!(remote.draft_starting(draft));

    assert!(remote.execute(Op::SettingsChanged).is_err());
    let settled: Vec<_> = remote
        .poll()
        .into_iter()
        .filter_map(|arrival| match arrival {
            Arrival::Started(started) => Some(started),
            _ => None,
        })
        .collect();

    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].draft, Some(draft));
    assert!(settled[0].result.is_err());
    assert!(!remote.draft_starting(draft));
    let _ = std::fs::remove_dir_all(&store);
}

/// An answer in flight when the connection goes may have arrived: the
/// window says so, attaches again, and never sends it again — the
/// snapshot says whether the Decision is still pending.
#[test]
fn an_answer_in_flight_across_a_disconnect_is_not_resent() {
    let store = scratch("answer");
    let taken = server_answering_nothing(&store, 1);
    let mut remote = remote(&store);

    let answered = remote.execute(Op::Answer {
        thread: ThreadId::new(1),
        handle: protocol::WireHandle {
            generation: 1,
            serial: 1,
            request_id: "perm_01".into(),
        },
        answer: protocol::WireAnswer::Allow {
            input: serde_json::json!({}),
        },
    });
    let error = answered.unwrap_err();
    assert!(error.message.contains("may not have arrived"), "{error:?}");
    assert!(matches!(
        taken.recv_timeout(Duration::from_secs(5)),
        Ok(Op::Answer { .. })
    ));

    poll_until(&mut remote, |remote| remote.attachment.is_none());
    poll_until(&mut remote, |remote| remote.attachment.is_some());
    remote.poll();
    assert!(
        taken.recv_timeout(Duration::from_millis(300)).is_err(),
        "the answer was sent again"
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A Server from before `Capability::ForkOf` is not taken to name a
/// fork's owner, and a reconnect to one that does (restarted into a
/// newer build) is.
#[test]
fn whether_the_server_names_fork_owners_is_learned_on_every_attach() {
    let store = scratch("fork-of");
    let taken = server_welcoming(&store, 1, |_| None, |n| {
        (n == 1).then(|| ServerMessage::Welcome {
            generation: 1,
            server: server_info(),
            boot_id: "b-1".into(),
            capabilities: vec![protocol::Capability::BrowserDispatch],
            error: None,
            uptime_ms: Some(0),
            server_id: None,
            now_ms: None,
            instance: None,
            instance_uptime_ms: None,
        })
    });
    let mut remote = remote(&store);
    assert!(matches!(remote.state(), ServerState::Attached { .. }));
    assert!(!remote.names_fork_owners(), "an older Server does not say it");

    let _ = remote.execute(Op::Interrupt {
        thread: ThreadId::new(1),
    });
    assert!(taken.recv_timeout(Duration::from_secs(5)).is_ok());
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert!(!remote.names_fork_owners(), "nor does a window with no Server");
    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert!(remote.names_fork_owners(), "the newer Server says it");
    let _ = std::fs::remove_dir_all(&store);
}

/// A machine that needs a sign-in is not asked again on its own — each ask
/// is a refused login on it — and is asked as soon as the operator has
/// signed in.
#[test]
fn a_machine_waiting_for_a_sign_in_is_not_asked_again_until_then() {
    let store = scratch("sign-in");
    let dials = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&dials);
    let bridge = Arc::new(Bridge::new(
        "box",
        store.join("bridge.sock"),
        Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(machine::Tunnel {
                from: Box::new(io::empty()),
                to: Box::new(io::sink()),
                ended: Box::new(|| Some(Failure::SignIn)),
            })
        }),
    ));
    let mut remote = Remote::new(Attach {
        store: store.clone(),
        server: Endpoint::Machine(Arc::clone(&bridge)),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    let attention = |remote: &Remote| {
        matches!(
            remote.state(),
            ServerState::Detached {
                attention: Some(Failure::SignIn),
                ..
            }
        )
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !attention(&remote) {
        assert!(Instant::now() < deadline, "timed out");
        remote.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 1);

    std::thread::sleep(RETRY_FIRST * 4);
    remote.poll();
    assert_eq!(
        dials.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "not asked again on its own"
    );

    bridge.signed_in();
    while dials.load(std::sync::atomic::Ordering::SeqCst) < 2 {
        assert!(Instant::now() < deadline, "timed out");
        remote.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A Server from before `review_read` answers it `unsupported`: the window
/// asks its `review_diff` instead and reads the diff's hunks as the files'
/// sides. A last turn or a run of commits it cannot read is refused, never
/// asked as something less.
#[test]
fn a_review_falls_back_to_review_diff_on_an_older_server() {
    use ferrite_reviewr::ferrite::Read;
    use ferrite_reviewr::model::CommitPick;
    let store = scratch("older-review");
    let taken = server_answering(&store, 0, |op| match op {
        Op::ReviewDiff { .. } => Some(Ok(Done::Diff {
            text: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -2 +2 @@\n-one\n+two\n"
                .into(),
        })),
        _ => Some(Err(WireError {
            code: ErrorCode::Unsupported,
            message: "this server does not know that".into(),
        })),
    });
    let mut remote = remote(&store);
    let read = |remote: &mut Remote, read: Read| {
        let answered = remote.review_diff(Path::new("/repo"), &read).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "never answered");
            remote.poll();
            if let Ok(files) = answered.try_recv() {
                return files;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    let files = read(&mut remote, Read::Uncommitted).unwrap();
    assert!(matches!(taken.recv().unwrap(), Op::ReviewRead { .. }));
    assert!(matches!(
        taken.recv().unwrap(),
        Op::ReviewDiff {
            scope: protocol::WireScope::Uncommitted,
            ..
        }
    ));
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file.path, "a.rs");
    assert_eq!(files[0].sides, Ok(("\none\n".into(), "\ntwo\n".into())));

    let run = Read::Commits(CommitPick {
        oldest: "1f2e3d4c".into(),
        newest: "9a31c76e".into(),
    });
    for refused in [run, Read::LastTurn] {
        let error = read(&mut remote, refused).unwrap_err();
        assert!(error.to_string().contains("too old"), "{error}");
        assert!(matches!(taken.recv().unwrap(), Op::ReviewRead { .. }));
    }
    assert!(
        taken.recv_timeout(Duration::from_millis(100)).is_err(),
        "a run or a last turn is never asked as a review_diff"
    );
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_pull_request_diff_sends_its_repository_and_number_without_local_fallback() {
    let store = scratch("numbered-pr-diff");
    let taken = server_answering(&store, 0, |op| match op {
        Op::ReviewPullRequestDiff { number: 7, .. } => Some(Ok(Done::Review { files: Vec::new() })),
        _ => Some(Err(WireError {
            code: ErrorCode::Unsupported,
            message: "unsupported".into(),
        })),
    });
    let mut remote = remote(&store);
    for number in [7, 8] {
        let answered = remote
            .review_pull_request_diff(Path::new("/requested/repo"), number)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            assert!(Instant::now() < deadline, "never answered");
            remote.poll();
            if let Ok(result) = answered.try_recv() {
                break result;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(result.is_ok(), number == 7);
        assert!(
            matches!(taken.recv().unwrap(), Op::ReviewPullRequestDiff { path, number: asked } if path == Path::new("/requested/repo") && asked == number)
        );
    }
    assert!(
        taken.recv_timeout(Duration::from_millis(100)).is_err(),
        "an unsupported PR read never asks for the local branch"
    );
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_command_the_server_does_not_know_reads_as_unsupported() {
    let error: io::Error = WireError {
        code: ErrorCode::Unsupported,
        message: "no such command".into(),
    }
    .into();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}

/// The window dates a Server's build from when its process started, not
/// from its boot: a Server that a restart handed a minute-old boot to
/// started a second ago, and `at_ms` still counts from the boot. A Server
/// from before restarts did started with its boot.
#[test]
fn a_servers_build_dates_from_its_process_and_its_clock_from_its_boot() {
    fn welcome(instance_uptime_ms: Option<u64>) -> ServerMessage {
        ServerMessage::Welcome {
            generation: 1,
            server: server_info(),
            boot_id: "b-1".into(),
            capabilities: Vec::new(),
            error: None,
            uptime_ms: Some(60_000),
            server_id: None,
            now_ms: None,
            instance: instance_uptime_ms.map(|_| "i-2".into()),
            instance_uptime_ms,
        }
    }
    let store = scratch("instance-start");
    let taken = server_welcoming(&store, 1, |_| None, |n| {
        Some(welcome([None, Some(1_000)][n - 1]))
    });
    let started = |remote: &Remote| match remote.state() {
        ServerState::Attached { since, .. } => since.elapsed(),
        state => panic!("not attached: {state:?}"),
    };
    let mut remote = remote(&store);
    assert!(started(&remote) >= Duration::from_secs(60), "an older Server started with its boot");

    let _ = remote.execute(Op::Interrupt {
        thread: ThreadId::new(1),
    });
    assert!(taken.recv_timeout(Duration::from_secs(5)).is_ok());
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert!(started(&remote) < Duration::from_secs(30), "its process is a second old");
    assert!(remote.boot().elapsed() >= Duration::from_secs(60), "its boot is a minute old");
    let _ = std::fs::remove_dir_all(&store);
}

/// A Server's clock outlives its link (F-A4): what it stamped still reads
/// on this computer's clock while the window is away from it.
#[test]
fn a_servers_clock_is_kept_after_its_link_goes() {
    let store = scratch("clock");
    // This Server's clock reads the epoch: it runs behind this one by today.
    let _taken = server_answering_nothing(&store, 1);
    let mut remote = remote(&store);
    let today = ferrite_core::clock::now().timestamp_millis();
    let reads_today = |remote: &Remote| (remote.clock().local_ms(0) - today).abs() < 60_000;
    assert!(reads_today(&remote), "{:?}", remote.clock());

    assert!(remote.execute(Op::SettingsChanged).is_err());
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert!(reads_today(&remote), "{:?}", remote.clock());
    let _ = std::fs::remove_dir_all(&store);
}

/// A retry asked for while an attach is under way is not answered by that
/// attach failing: it began before the ask, so the poll that reads its
/// failure attaches again at once, not at its backoff. Nothing polls the
/// window after that one: the machine is reached all the same.
#[test]
fn a_retry_asked_while_an_attach_runs_is_answered_once_it_fails() {
    let store = scratch("retry-mid-attach");
    let dials = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&dials);
    let bridge = Arc::new(Bridge::new(
        "box",
        store.join("bridge.sock"),
        Box::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(io::Error::new(io::ErrorKind::ConnectionRefused, "box is down"))
        }),
    ));
    let mut remote = Remote::new(Attach {
        store: store.clone(),
        server: Endpoint::Machine(bridge),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    let (attempt, attaching) = ferrite_core::doorbell::channel();
    remote.attaching = Some(attaching);

    remote.retry();
    let refused = io::Error::new(io::ErrorKind::ConnectionRefused, "box is down");
    attempt.send(Err(refused)).unwrap();
    remote.poll();

    let deadline = Instant::now() + Duration::from_secs(5);
    while dials.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the retry waited out the failed attach's backoff");
        std::thread::sleep(Duration::from_millis(5));
    }
    // The store is left: the Bridge, dropped after this, wakes its listener
    // through the socket in it, and on unix none is there once it is gone.
}

/// A restart that hands the boot on reads as no change at all: the window
/// never reads its Server as gone, keeps its mirror as drawn, reaches the
/// successor without waiting out the grace, reads the restart through on
/// the new instance, and resumes the Thread after the last input it
/// applied, with no history read again.
#[test]
fn a_restart_onto_the_same_boot_keeps_the_mirrors_and_resumes_each_thread() {
    let store = scratch("restart-same-boot");
    let watched = server_restarting(&store, |n| ("b-1", Some(["i-1", "i-2"][n - 1])), None);
    let (mut window, thread) = window_on(&store);
    pump_until(&mut window, |window| shows(window, thread, "before"));
    assert_eq!(watched.recv_timeout(Duration::from_secs(5)).unwrap(), (1, None));
    assert!(window.server_hands_over(window.first_machine()), "it names its instance");

    let asked = Instant::now();
    let read = restart(&mut window);
    assert!(asked.elapsed() < RESTART_GRACE, "tried at once: {:?}", asked.elapsed());
    assert_eq!(
        window.server_restart(window.first_machine()),
        Some(&ServerRestart::Restarted {
            version: "0.9.0".into()
        })
    );
    assert!(read.contains(&ServerState::Restarting), "{read:?}");
    assert!(
        read.iter()
            .all(|state| !matches!(state, ServerState::Detached { .. })),
        "never read as gone: {read:?}"
    );
    assert_eq!(
        watched.recv_timeout(Duration::from_secs(5)).unwrap(),
        (
            2,
            Some(Resume {
                boot_id: "b-1".into(),
                after: 1
            })
        ),
        "resumed after its last input, on the boot that counts it"
    );
    pump_until(&mut window, |window| shows(window, thread, "after"));
    assert!(shows(&window, thread, "before"), "the mirror as it was drawn");
    let _ = std::fs::remove_dir_all(&store);
}

/// A restart onto a new boot (one that could not hand its boot on, or a
/// Server started again after a crash) still starts every mirror over: no
/// `seq` of the boot it left is asked of the new one.
#[test]
fn a_restart_onto_a_new_boot_starts_every_mirror_over() {
    let store = scratch("restart-new-boot");
    let watched = server_restarting(&store, |n| (["b-1", "b-2"][n - 1], Some(["i-1", "i-2"][n - 1])), None);
    let (mut window, thread) = window_on(&store);
    pump_until(&mut window, |window| shows(window, thread, "before"));
    assert_eq!(watched.recv_timeout(Duration::from_secs(5)).unwrap(), (1, None));

    restart(&mut window);
    assert!(matches!(
        window.server_restart(window.first_machine()),
        Some(ServerRestart::Restarted { .. })
    ));
    assert_eq!(watched.recv_timeout(Duration::from_secs(5)).unwrap(), (2, None), "its history whole");
    pump_until(&mut window, |window| shows(window, thread, "before"));
    let _ = std::fs::remove_dir_all(&store);
}

/// A Server from before restarts handed the boot on says no instance: its
/// restart ends every Session, so the window does not take it to hand its
/// agents over. Back on the same boot, it is the same Server, and the
/// restart is not seen through.
#[test]
fn an_older_server_back_on_the_same_boot_has_not_restarted() {
    let store = scratch("restart-older");
    let watched = server_restarting(&store, |_| ("b-1", None), None);
    let (mut window, thread) = window_on(&store);
    pump_until(&mut window, |window| shows(window, thread, "before"));
    assert_eq!(watched.recv_timeout(Duration::from_secs(5)).unwrap(), (1, None));

    let machine = window.first_machine();
    assert!(!window.server_hands_over(machine), "it cannot hand its agents over");
    window.restart_server(machine, When::Now).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let again = loop {
        assert!(Instant::now() < deadline, "never attached again");
        window.pump();
        if let Ok(watch) = watched.try_recv() {
            break watch;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(matches!(again, (2, Some(_))), "{again:?}");
    window.pump();
    assert!(matches!(window.server(machine), Some(ServerState::Attached { .. })));
    assert_eq!(window.server_restart(machine), Some(&ServerRestart::Restarting));
    let _ = std::fs::remove_dir_all(&store);
}

/// A restart that lets the window go and is back at the same Server
/// process did not happen: it reads failed at once, not after 30 s.
#[test]
fn a_restart_back_at_the_same_server_reads_failed_at_once() {
    let store = scratch("restart-same-server");
    let watched = server_restarting(&store, |_| ("b-1", Some("i-1")), None);
    let (mut window, thread) = window_on(&store);
    pump_until(&mut window, |window| shows(window, thread, "before"));
    assert_eq!(watched.recv_timeout(Duration::from_secs(5)).unwrap(), (1, None));

    restart(&mut window);
    assert_eq!(
        window.server_restart(window.first_machine()),
        Some(&ServerRestart::Failed {
            reason: STILL_RUNNING.into()
        })
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A Server that says the restart did not happen fails it at once with
/// its reason, said once, by the restart, and not again as a notice.
#[test]
fn a_restart_the_server_says_did_not_happen_reads_failed_with_its_reason() {
    let store = scratch("restart-not-restarted");
    let watched = server_restarting(&store, |_| ("b-1", Some("i-1")), Some("no successor"));
    let (mut window, thread) = window_on(&store);
    pump_until(&mut window, |window| shows(window, thread, "before"));
    assert_eq!(watched.recv_timeout(Duration::from_secs(5)).unwrap(), (1, None));

    restart(&mut window);
    let machine = window.first_machine();
    assert_eq!(
        window.server_restart(machine),
        Some(&ServerRestart::Failed {
            reason: "no successor".into()
        })
    );
    assert!(matches!(window.server(machine), Some(ServerState::Attached { .. })));
    assert!(
        !window
            .take_asked()
            .iter()
            .any(|asked| matches!(asked, super::super::Asked::Notification { .. })),
        "not said again as a notice"
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A Server that welcomes its `n`th connection (from 1) as instance `i-n`
/// of boot `b-1`, and lets a window go once it tells it
/// `Op::SettingsChanged`, saying what `last` makes first: as it does when
/// it restarts or stops for someone else.
fn server_ending(store: &std::path::Path, last: fn() -> Option<ServerMessage>) {
    std::fs::create_dir_all(store).unwrap();
    let listener = link::listen(&link::address(store)).unwrap();
    std::thread::spawn(move || {
        let (heard, hear) = mpsc::channel();
        std::thread::spawn(move || {
            for id in 1.. {
                let Ok(stream) = listener.accept() else {
                    return;
                };
                if Connection::serve(id, stream, heard.clone(), ferrite_core::link::LAGGED_BYTES).is_err()
                {
                    return;
                }
            }
        });
        let mut connections = BTreeMap::new();
        let mut welcomed = 0;
        for heard in hear {
            match heard {
                Heard::Joined(id, connection) => {
                    connections.insert(id, connection);
                }
                Heard::Message(id, ClientMessage::Hello { .. }) => {
                    welcomed += 1;
                    let connection = &connections[&id];
                    connection
                        .send(protocol::welcome(
                            1,
                            server_info(),
                            "b-1".into(),
                            0,
                            server_id(),
                            0,
                            format!("i-{welcomed}"),
                            0,
                        ))
                        .unwrap();
                    connection
                        .send(ServerMessage::Snapshot(one_thread_open("b-1")))
                        .unwrap();
                }
                Heard::Message(
                    id,
                    ClientMessage::Command(Command {
                        op: Op::SettingsChanged,
                        ..
                    }),
                ) => {
                    if let Some(connection) = connections.remove(&id) {
                        if let Some(message) = last() {
                            connection.send(message).unwrap();
                        }
                        connection.finish(Instant::now() + Duration::from_secs(5));
                    }
                }
                _ => {}
            }
        }
    });
}

/// Wait until the window's connection takes nothing more: its Server has
/// closed it. What the Server said before stays unread.
fn until_closed(remote: &mut Remote) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let client = &mut remote.attachment.as_mut().unwrap().client;
    while client
        .send(&ClientMessage::Unwatch {
            thread: ThreadId::new(99),
        })
        .is_ok()
    {
        assert!(Instant::now() < deadline, "the connection never closed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A window whose send meets a connection its Server closed for a
/// restart hears the restart first: it reads restarting, never gone, and
/// sees the restart through on the Server that takes over.
#[test]
fn a_send_into_a_restart_reads_restarting_and_sees_it_through() {
    let store = scratch("send-into-restart");
    server_ending(&store, || Some(ServerMessage::Restarting { when: When::Now }));
    let mut remote = remote(&store);
    remote.tell(Op::SettingsChanged);
    until_closed(&mut remote);

    remote.tell(Op::SettingsChanged);
    assert!(
        !matches!(remote.state(), ServerState::Detached { .. }),
        "read as gone before the Server's last words: {:?}",
        remote.state()
    );
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert_eq!(remote.state(), ServerState::Restarting);
    assert_eq!(remote.restart(), Some(&ServerRestart::Restarting));

    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert_eq!(
        remote.restart(),
        Some(&ServerRestart::Restarted {
            version: "0.9.0".into()
        })
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// An act waiting for its reply when its Server closes for a restart
/// reads the restart, not a connection gone.
#[test]
fn an_act_a_restart_cut_off_reads_restarting() {
    let store = scratch("act-into-restart");
    server_ending(&store, || Some(ServerMessage::Restarting { when: When::Now }));
    let mut remote = remote(&store);

    assert!(remote.execute(Op::SettingsChanged).is_err());
    assert!(
        !matches!(remote.state(), ServerState::Detached { .. }),
        "read as gone before the Server's last words: {:?}",
        remote.state()
    );
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert_eq!(remote.state(), ServerState::Restarting);
    let _ = std::fs::remove_dir_all(&store);
}

/// A window whose send meets a connection its Server closed as it stopped
/// reads it stopped.
#[test]
fn a_send_into_a_stop_reads_stopped() {
    let store = scratch("send-into-stop");
    server_ending(&store, || Some(ServerMessage::Stopping));
    let mut remote = remote(&store);
    remote.tell(Op::SettingsChanged);
    until_closed(&mut remote);

    remote.tell(Op::SettingsChanged);
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert_eq!(
        remote.state(),
        ServerState::Detached {
            reason: "the Ferrite server stopped".into(),
            attention: None
        }
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A window whose send meets a connection that closed without a word
/// reads it gone.
#[test]
fn a_send_into_a_connection_closed_without_a_word_reads_gone() {
    let store = scratch("send-into-silence");
    server_ending(&store, || None);
    let mut remote = remote(&store);
    remote.tell(Op::SettingsChanged);
    until_closed(&mut remote);

    remote.tell(Op::SettingsChanged);
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert!(
        matches!(
            remote.state(),
            ServerState::Detached { reason, .. } if reason.starts_with("the Ferrite server went away")
        ),
        "{:?}",
        remote.state()
    );
    assert_eq!(remote.restart(), None);
    let _ = std::fs::remove_dir_all(&store);
}

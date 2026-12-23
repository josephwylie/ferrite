//! A window's link against a Server played by the test.

use super::*;
use std::sync::mpsc;

use ferrite_engine::connection::{Connection, Heard};
use ferrite_core::endpoint::Whose;
use ferrite_engine::store::Store;
use ferrite_core::MachineId;
use ferrite_core::protocol::{Resume, SharedRoster, WireChoice, WireHeard, WireOpening};
use ferrite_core::thread_log::page::Place;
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
                            ServerMessage::Opening { thread, seq: 0, opening: Box::new(nothing_said()) },
                            said(thread, 1, "before"),
                        ],
                        Some(resume) => vec![said(thread, resume.after + 1, "after")],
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

/// A snapshot of a Server on `boot_id` with Thread 1 open and Thread 2
/// parked, whose row it has not read yet.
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
            parked: vec![ThreadId::new(2)],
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

/// What opens a Thread of which nothing was heard.
fn nothing_said() -> WireOpening {
    let dir = scratch("nothing-said");
    let store = Store::open(&dir).unwrap();
    let main = ferrite_core::checkout::WorkspaceBinding::Main { checkout: "/repo".into() };
    let (id, writer) = store.create(Provider::Claude, None, main).unwrap();
    WireOpening::of(store.log_pages(id, &writer).opening(None).unwrap(), Instant::now())
}

/// An agent's words, as a Server streams them.
fn said(thread: ThreadId, seq: u64, text: &str) -> ServerMessage {
    let input = ferrite_core::activity::ActivityInput::Main {
        input: ferrite_core::transcript::Input::Event(ferrite_core::SessionEvent::TextDelta {
            text: format!("{text}\n\n"),
        }),
        at: Instant::now(),
    };
    let protocol::Outgoing::Input(input) = protocol::outgoing(&input, None) else {
        unreachable!("a text delta crosses as an input");
    };
    let place = Some(Place::at(10_000 * seq));
    ServerMessage::Input { thread, heard: WireHeard::new(seq, 0, place, input) }
}

/// A window on the Server for `store`, which draws the Thread it serves.
fn window_on(store: &std::path::Path) -> (super::super::Cockpit, ThreadKey) {
    let mut window = super::super::Cockpit::attach(Attach {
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
    window.draws_transcripts([thread]);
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

/// A window's first send of "go", in `checkout`.
fn first_send(checkout: &std::path::Path) -> Op {
    Op::Bootstrap {
        provider: Provider::Codex,
        model: None,
        effort: None,
        permission_mode: None,
        account: None,
        workspace: WireChoice::Main {
            checkout: checkout.to_path_buf(),
        },
        prompt: "go".into(),
        group: None,
        new_group_with: None,
    }
}

/// A first send still starting learns its Thread once the Server names
/// it, so its draft can show what the start waits on; its reply still
/// settles it.
#[test]
fn a_first_send_learns_its_thread_as_it_starts() {
    let store = scratch("starting-named");
    let _taken = server_answering_nothing(&store, 0);
    let mut remote = remote(&store);
    let request = remote.next_request + 1;
    let (send, messages) = mpsc::channel();
    remote.attachment.as_mut().unwrap().client.messages = messages;
    let draft = DraftId::new(1);
    remote.bootstrap(draft, "go", first_send(&store)).unwrap();
    assert_eq!(remote.draft_thread(draft), None, "not named yet");

    let thread = ThreadId::new(4);
    send.send(ServerMessage::Starting { request, thread }).unwrap();
    poll_until(&mut remote, |remote| remote.draft_thread(draft).is_some());
    assert_eq!(remote.draft_thread(draft), Some(thread));
    assert!(remote.draft_starting(draft));

    send.send(ServerMessage::Reply {
        id: request,
        ok: Some(Done::Thread { thread }),
        error: None,
    })
    .unwrap();
    poll_until(&mut remote, |remote| !remote.draft_starting(draft));
    assert_eq!(remote.draft_thread(draft), None);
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
    remote.bootstrap(draft, "go", first_send(&store)).unwrap();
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
/// fork's owner, nor one from before `Capability::BootstrapAccount` to
/// start a draft on its pin, and a reconnect to one that does (restarted
/// into a newer build) is.
#[test]
fn whether_the_server_names_fork_owners_is_learned_on_every_attach() {
    let store = scratch("fork-of");
    let taken = server_welcoming(&store, 1, |_| None, |n| {
        (n == 1).then(|| ServerMessage::Welcome {
            generation: 1,
            server: server_info(),
            boot_id: "b-1".into(),
            capabilities: vec![protocol::Capability::BrowserDispatch],
            history: Some(HistoryShape::OURS),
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
    assert!(!remote.starts_pinned(), "nor that it starts a draft on its pin");
    assert!(!remote.holds_endpoints(), "nor that it keeps self-hosted servers");
    assert!(!remote.gives_back(), "nor that it gives back what no agent read");

    let _ = remote.execute(Op::Interrupt {
        thread: ThreadId::new(1),
    });
    assert!(taken.recv_timeout(Duration::from_secs(5)).is_ok());
    poll_until(&mut remote, |remote| remote.attachment.is_none());
    assert!(!remote.names_fork_owners(), "nor does a window with no Server");
    assert!(remote.gives_back(), "with none, the next one may have the prompt");
    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert!(remote.names_fork_owners(), "the newer Server says it");
    assert!(remote.starts_pinned());
    assert!(remote.holds_endpoints());
    assert!(remote.gives_back());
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
            .review_pull_request_diff(Path::new("/requested/repo"), number, Some("https://github.com/me/r/pull/7"))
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
            matches!(taken.recv().unwrap(), Op::ReviewPullRequestDiff { path, number: asked, url: Some(url) } if path == Path::new("/requested/repo") && asked == number && url == "https://github.com/me/r/pull/7")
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
            history: Some(HistoryShape::OURS),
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

/// A Server names the Threads it parked before it has read their rows: a
/// window that has just attached takes none of them for a deleted one.
#[test]
fn a_parked_thread_whose_row_is_not_read_yet_is_known() {
    let store = scratch("parked-unread");
    let _watched = server_restarting(&store, |_| ("b-1", Some("i-1")), None);
    let (mut window, open) = window_on(&store);
    pump_until(&mut window, |window| window.thread(open).is_some());
    let parked = window
        .resolve(&ferrite_core::SavedThread {
            machine: ferrite_core::MachineKey(None),
            thread: ThreadId::new(2),
        })
        .unwrap();
    assert_eq!(window.known_threads(), [open, parked].into());
    assert_eq!(window.holds(parked), Some(true));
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

/// A Server that writes a Thread's history another way shows this window
/// nothing, however often it is tried. The window can still tell it to
/// restart, and attaches once it is this version's.
#[test]
fn a_server_of_another_version_shows_nothing_until_it_restarts() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    static RESTARTED: AtomicBool = AtomicBool::new(false);
    let store = scratch("other-version");
    let taken = server_welcoming(
        &store,
        usize::MAX,
        |op| {
            RESTARTED.store(matches!(op, Op::Restart { .. }), SeqCst);
            Some(Ok(Done::Text { text: String::new() }))
        },
        |_| {
            let mut welcome = protocol::welcome(1, server_info(), "b-1".into(), 0, server_id(), 0, "i-1".into(), 0);
            if let ServerMessage::Welcome { history, .. } = &mut welcome {
                *history = history.filter(|_| RESTARTED.load(SeqCst));
            }
            Some(welcome)
        },
    );
    let (mut window, _) = window_on(&store);
    let machine = window.first_machine();
    let refused = |window: &super::super::Cockpit| {
        let state = window.server(machine);
        matches!(state, Some(ServerState::Detached { attention: Some(Failure::OtherVersion), .. }))
    };
    pump_until(&mut window, refused);
    assert!(taken.try_recv().is_err(), "it asked for nothing");

    window.restart_server(machine, When::Now).unwrap();
    assert!(matches!(taken.recv_timeout(Duration::from_secs(5)), Ok(Op::Restart { when: When::Now })));
    pump_until(&mut window, |window| matches!(window.server(machine), Some(ServerState::Attached { .. })));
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
            reason: restart::STILL_RUNNING.into()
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

/// A Server that hands its boot on when asked to restart: it welcomes its
/// `n`th connection (from 1) on the boot and as the instance `reached`
/// makes of `n`, saying it takes a prompt by its id (`Capability::PromptIds`)
/// when `prompt_ids` says so of `n`. It replies to every command but one
/// that `unanswered` keeps from its first connection, and tells the test
/// each prompt and answer it takes, with the connection it came on. Asked
/// to restart, it says so and lets the window go.
fn server_handing_over(
    store: &std::path::Path,
    reached: fn(usize) -> (&'static str, &'static str),
    prompt_ids: fn(usize) -> bool,
    unanswered: fn(&Op) -> bool,
) -> Receiver<(usize, Op)> {
    std::fs::create_dir_all(store).unwrap();
    let listener = link::listen(&link::address(store)).unwrap();
    let (took, taken) = mpsc::channel();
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
                    let mut welcome = protocol::welcome(
                        1,
                        server_info(),
                        boot_id.into(),
                        0,
                        server_id(),
                        0,
                        instance.into(),
                        0,
                    );
                    if let ServerMessage::Welcome { capabilities, .. } = &mut welcome {
                        capabilities.retain(|capability| {
                            *capability != Capability::PromptIds || prompt_ids(n)
                        });
                    }
                    let connection = &connections[&id];
                    connection.send(welcome).unwrap();
                    connection
                        .send(ServerMessage::Snapshot(one_thread_open(boot_id)))
                        .unwrap();
                }
                Heard::Message(id, ClientMessage::Command(command)) => {
                    let n = welcomed[&id];
                    let connection = &connections[&id];
                    if !(n == 1 && unanswered(&command.op)) {
                        connection
                            .send(ServerMessage::Reply {
                                id: command.id,
                                ok: None,
                                error: None,
                            })
                            .unwrap();
                    }
                    if let Op::Restart { when } = command.op {
                        connection.send(ServerMessage::Restarting { when }).unwrap();
                        let connection = connections.remove(&id).unwrap();
                        connection.finish(Instant::now() + Duration::from_secs(5));
                    } else if kept(&command.op) && took.send((n, command.op)).is_err() {
                        return;
                    }
                }
                _ => {}
            }
        }
    });
    taken
}

/// The Server hands its boot on to instance `i-2` of `b-1`, taking
/// prompts by their ids on both sides.
fn handed_on(n: usize) -> (&'static str, &'static str) {
    ("b-1", ["i-1", "i-2"][n - 1])
}

fn every_server(_: usize) -> bool {
    true
}

fn answers_all(_: &Op) -> bool {
    false
}

/// A prompt to Thread 1, under `id`.
fn prompt(text: &str, id: &str) -> Op {
    Op::Send {
        thread: ThreadId::new(1),
        text: text.into(),
        prompt_id: Some(id.into()),
    }
}

/// An `Answer` whose result goes to the returned receiver.
fn answered() -> (Answer, Receiver<Result<Option<Done>, WireError>>) {
    let (answer, answered) = mpsc::channel();
    (
        Box::new(move |result| {
            let _ = answer.send(result);
        }),
        answered,
    )
}

/// Poll `remote` until the act whose answer goes to `answers` is
/// answered: a reply is read in `poll`.
fn answer_of(
    remote: &mut Remote,
    answers: &Receiver<Result<Option<Done>, WireError>>,
) -> Result<Option<Done>, WireError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(answer) = answers.try_recv() {
            return answer;
        }
        assert!(Instant::now() < deadline, "never answered: {:?}", remote.state());
        remote.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Restart the Server `remote` is attached to, and poll until it has let
/// the window go: no attach has begun yet.
fn restart_away(remote: &mut Remote) {
    remote.restarting();
    remote.execute(Op::Restart { when: When::Now }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while remote.attachment.is_some() {
        assert!(Instant::now() < deadline, "never let go");
        remote.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(remote.state(), ServerState::Restarting);
}

/// The prompts and answers the Server took within a moment, oldest first.
fn took(taken: &Receiver<(usize, Op)>) -> Vec<(usize, Op)> {
    std::iter::from_fn(|| taken.recv_timeout(Duration::from_millis(300)).ok()).collect()
}

/// A prompt sent while the Server is away for a restart is held, looking
/// sent (no answer yet), and reaches the Server that takes over the boot
/// once, which answers it as any send.
#[test]
fn a_prompt_sent_while_restarting_reaches_the_successor_once() {
    let store = scratch("hold-while-restarting");
    let taken = server_handing_over(&store, handed_on, every_server, answers_all);
    let mut remote = remote(&store);
    restart_away(&mut remote);

    let (answer, answers) = answered();
    remote.ask_act(prompt("go", "00000000-0000-4000-8000-000000000001"), answer);
    assert!(answers.try_recv().is_err(), "held, not answered: it reads sent");

    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert_eq!(answer_of(&mut remote, &answers), Ok(None));
    assert_eq!(
        took(&taken),
        vec![(2, prompt("go", "00000000-0000-4000-8000-000000000001"))],
        "the successor took it, once"
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A prompt the restart cut off before its reply may have reached the
/// Server it left: it goes to the successor again under the same id,
/// which takes a second as the first.
#[test]
fn a_prompt_the_restart_cut_off_goes_again_under_its_id() {
    let store = scratch("hold-cut-off");
    let taken = server_handing_over(&store, handed_on, every_server, |op| {
        matches!(op, Op::Send { .. })
    });
    let mut remote = remote(&store);
    let (answer, answers) = answered();
    remote.ask_act(prompt("go", "00000000-0000-4000-8000-000000000002"), answer);

    restart_away(&mut remote);
    assert!(answers.try_recv().is_err(), "held, not answered");
    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert_eq!(answer_of(&mut remote, &answers), Ok(None));
    assert_eq!(
        took(&taken),
        vec![
            (1, prompt("go", "00000000-0000-4000-8000-000000000002")),
            (2, prompt("go", "00000000-0000-4000-8000-000000000002")),
        ],
        "sent again under the id the successor knows it by"
    );
    let _ = std::fs::remove_dir_all(&store);
}

/// A Server that does not take a prompt by its id is never sent again one
/// it may have taken: it comes back as today, may or may not have arrived.
#[test]
fn a_cut_off_prompt_is_not_sent_again_to_a_server_without_prompt_ids() {
    let store = scratch("hold-cut-off-older");
    let taken = server_handing_over(&store, handed_on, |_| false, |op| {
        matches!(op, Op::Send { .. })
    });
    let mut remote = remote(&store);
    let (answer, answers) = answered();
    remote.ask_act(prompt("go", "00000000-0000-4000-8000-000000000003"), answer);

    restart_away(&mut remote);
    poll_until(&mut remote, |remote| remote.attachment.is_some());
    let error = answer_of(&mut remote, &answers).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unconfirmed, "{error:?}");
    assert_eq!(error.message, "the Ferrite server restarted; this may not have arrived");
    assert_eq!(took(&taken).len(), 1, "never sent twice");
    let _ = std::fs::remove_dir_all(&store);
}

/// What a restart held goes out in the order it was made, before what
/// the operator makes once the window is back.
#[test]
fn held_acts_go_out_in_order_before_what_follows() {
    let store = scratch("hold-order");
    let taken = server_handing_over(&store, handed_on, every_server, answers_all);
    let mut remote = remote(&store);
    restart_away(&mut remote);
    let first = prompt("first", "00000000-0000-4000-8000-000000000004");
    let second = Op::Queue {
        thread: ThreadId::new(1),
        text: "second".into(),
        prompt_id: Some("00000000-0000-4000-8000-000000000005".into()),
        follow_up: Default::default(),
    };
    let third = prompt("third", "00000000-0000-4000-8000-000000000006");
    for op in [first.clone(), second.clone()] {
        remote.ask_act(op, Box::new(|_| {}));
    }

    poll_until(&mut remote, |remote| remote.attachment.is_some());
    remote.ask_act(third.clone(), Box::new(|_| {}));
    assert_eq!(took(&taken), vec![(2, first), (2, second), (2, third)]);
    let _ = std::fs::remove_dir_all(&store);
}

/// A Decision answered while the Server restarts is answered on the
/// Server that takes over.
#[test]
fn a_held_answer_answers_the_decision_after_the_restart() {
    let store = scratch("hold-answer");
    let taken = server_handing_over(&store, handed_on, every_server, answers_all);
    let mut remote = remote(&store);
    restart_away(&mut remote);
    let allow = Op::Answer {
        thread: ThreadId::new(1),
        handle: protocol::WireHandle {
            generation: 1,
            serial: 1,
            request_id: "perm_01".into(),
        },
        answer: protocol::WireAnswer::Allow {
            input: serde_json::json!({}),
        },
    };
    let (answer, answers) = answered();
    remote.ask_act(allow.clone(), answer);

    poll_until(&mut remote, |remote| remote.attachment.is_some());
    assert_eq!(answer_of(&mut remote, &answers), Ok(None));
    assert_eq!(took(&taken), vec![(2, allow)]);
    let _ = std::fs::remove_dir_all(&store);
}

/// A restart that comes back as another boot did not carry its agents
/// over: what it held goes back, not sent, and says so.
#[test]
fn a_restart_onto_another_boot_gives_the_held_acts_back() {
    let store = scratch("hold-new-boot");
    let taken = server_handing_over(&store, |n| (["b-1", "b-2"][n - 1], ["i-1", "i-2"][n - 1]), every_server, answers_all);
    let mut remote = remote(&store);
    restart_away(&mut remote);
    let (answer, answers) = answered();
    remote.ask_act(prompt("go", "00000000-0000-4000-8000-000000000007"), answer);

    poll_until(&mut remote, |remote| remote.attachment.is_some());
    let error = answer_of(&mut remote, &answers).unwrap_err();
    assert_eq!(error.code, ErrorCode::Restarting, "{error:?}");
    assert_eq!(error.message, format!("{NEW_BOOT}; this was not sent"));
    assert!(took(&taken).is_empty(), "nothing went to the new boot");
    let _ = std::fs::remove_dir_all(&store);
}

/// A restart back at the same Server did not happen: what it held goes
/// back, not sent, with why.
#[test]
fn a_restart_that_failed_gives_the_held_acts_back() {
    let store = scratch("hold-failed");
    let taken = server_handing_over(&store, |_| ("b-1", "i-1"), every_server, answers_all);
    let mut remote = remote(&store);
    restart_away(&mut remote);
    let (answer, answers) = answered();
    remote.ask_act(prompt("go", "00000000-0000-4000-8000-000000000008"), answer);

    poll_until(&mut remote, |remote| remote.attachment.is_some());
    let error = answer_of(&mut remote, &answers).unwrap_err();
    assert_eq!(error.code, ErrorCode::Restarting, "{error:?}");
    assert_eq!(
        error.message,
        "Ferrite did not restart: The same server is still running; this was not sent"
    );
    assert!(took(&taken).is_empty());
    let _ = std::fs::remove_dir_all(&store);
}

/// A connection that closes with no restart holds nothing: a prompt in
/// flight may have arrived, says so, and is never sent again.
#[test]
fn a_prompt_in_flight_across_a_plain_disconnect_is_not_held() {
    let store = scratch("hold-plain-disconnect");
    let _taken = server_answering_nothing(&store, 1);
    let mut remote = remote(&store);
    let (answer, answers) = answered();
    remote.ask_act(prompt("go", "00000000-0000-4000-8000-000000000009"), answer);

    poll_until(&mut remote, |remote| remote.attachment.is_none());
    let error = answer_of(&mut remote, &answers).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unconfirmed, "{error:?}");
    assert_eq!(error.message, "the Ferrite server went away; this may not have arrived");
    let _ = std::fs::remove_dir_all(&store);
}

/// Words given back leave the Server with its reply, so a reply that is
/// late is still waited for: past `REPLY_WAIT`, giving it up would lose them.
#[test]
fn words_given_back_by_a_slow_server_still_arrive() {
    let slow: Answers = |op| {
        std::thread::sleep(Duration::from_millis(200));
        Some(Ok(match op {
            Op::TakeRecovered { .. } => Done::Recovered { text: "do it again".into(), prepend: false },
            _ => Done::Text { text: "do it again".into() },
        }))
    };
    let store = scratch("slow-give-back");
    let _taken = server_answering(&store, usize::MAX, slow);
    let mut remote = remote(&store);
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let thread = ThreadId::new(4);
    for op in [Op::TakeRecovered { thread }, Op::Unqueue { thread }] {
        let (answer, answered) = answered();
        remote.ask_act(op, answer);
        clock.advance(REPLY_WAIT * 2);
        let words = answer_of(&mut remote, &answered).expect("its words, however late");
        assert!(matches!(words, Some(Done::Recovered { text, .. } | Done::Text { text }) if text == "do it again"));
    }
    let _ = std::fs::remove_dir_all(store);
}

fn connected(op: &Op) -> bool {
    matches!(op, Op::Accounts { step: protocol::AccountsStep::Connect { .. } })
}

/// A Server's refusal to keep an Endpoint, `code` and all.
fn refused(op: &Op, code: ErrorCode, message: &str) -> Option<Result<Done, WireError>> {
    connected(op).then(|| {
        Err(WireError {
            code,
            message: message.into(),
        })
    })
}

type Answers = fn(&Op) -> Option<Result<Done, WireError>>;

/// A Server that did not reach `gpu`.
fn unreached(op: &Op) -> Option<Result<Done, WireError>> {
    refused(op, ErrorCode::Unreached, "gpu did not answer at http://127.0.0.1:8080: connection refused.")
}

/// A Server that reached `gpu` and keeps it.
fn keeps(op: &Op) -> Option<Result<Done, WireError>> {
    connected(op).then(|| {
        Ok(Done::Endpoint {
            endpoint: protocol::WireHeldEndpoint {
                id: ferrite_core::account::AccountId::new("gpu"),
                endpoint: protocol::WireEndpoint {
                    address: "http://127.0.0.1:8080".into(),
                    models: vec!["qwen4".into()],
                    context: None,
                    home: ferrite_core::server::ServerId::new("s-1"),
                },
                made_ms: 1,
                changed_ms: 1,
                hosting: None,
                reported: None,
                resting: None,
            },
        })
    })
}

/// A Server that says whose an address is as `whose`, and answers a
/// connect as `connect` does.
fn telling(op: &Op, whose: Whose, connect: Answers) -> Option<Result<Done, WireError>> {
    match op {
        Op::Accounts {
            step: protocol::AccountsStep::Whose { .. },
        } => Some(Ok(Done::Whose { whose })),
        _ => connect(op),
    }
}

fn elsewhere_unreached(op: &Op) -> Option<Result<Done, WireError>> {
    telling(op, Whose::Elsewhere, unreached)
}

fn elsewhere_keeps(op: &Op) -> Option<Result<Done, WireError>> {
    telling(op, Whose::Elsewhere, keeps)
}

/// An address on the network, TEST-NET-1: no computer's own, so each
/// machine is asked whose it is.
const ON_THE_NETWORK: &str = "http://192.0.2.1:8080";

/// How many times each of two machines was asked to keep an Endpoint, the
/// key with it, and whose its address is.
#[derive(Debug, PartialEq, Eq)]
struct Asked {
    kept: (usize, usize),
    whose: (usize, usize),
}

/// A window holding two machines, the first answering as `here` does and
/// the next as `there`: it, what each is asked, which each Server stops
/// serving once it is dropped, and where each keeps its files.
fn two_machines(name: &str, here: Answers, there: Answers) -> (super::super::Cockpit, [Receiver<Op>; 2], [std::path::PathBuf; 2]) {
    let here_store = scratch(&format!("{name}-here"));
    let there_store = scratch(&format!("{name}-there"));
    let asked_here = server_answering(&here_store, 0, here);
    let asked_there = server_answering(&there_store, 0, there);
    let (mut window, _) = window_on(&here_store);
    pump_until(&mut window, |window| matches!(window.server(window.first_machine()), Some(ServerState::Attached { .. })));
    let other = window.hold(Attach {
        store: there_store.clone(),
        server: Endpoint::Local {
            executable: "/bin/false".into(),
        },
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        renderer: None,
        browser: false,
        driven: false,
    });
    pump_until(&mut window, |window| matches!(window.server(other), Some(ServerState::Attached { .. })));
    (window, [asked_here, asked_there], [here_store, there_store])
}

/// What `answer` comes to, pumping `window` until it comes.
fn answered_by(window: &mut super::super::Cockpit, answer: &Receiver<io::Result<Done>>) -> io::Result<Done> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out");
        window.pump();
        if let Ok(kept) = answer.try_recv() {
            return kept;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// How many times each machine was asked to keep an Endpoint, and whose
/// its address is, by what `taken` hands over of each.
fn asked(taken: &[Receiver<Op>; 2]) -> Asked {
    let ops = |taken: &Receiver<Op>| std::iter::from_fn(|| taken.recv_timeout(Duration::from_millis(500)).ok()).collect::<Vec<_>>();
    let (here, there) = (ops(&taken[0]), ops(&taken[1]));
    let whose = |op: &&Op| matches!(op, Op::Accounts { step: protocol::AccountsStep::Whose { .. } });
    Asked {
        kept: (here.iter().filter(|op| connected(op)).count(), there.iter().filter(|op| connected(op)).count()),
        whose: (here.iter().filter(whose).count(), there.iter().filter(whose).count()),
    }
}

/// What a window that adds `gpu` at `address`, hosted as `hosting` says,
/// on two machines comes to, the first answering as `here` does and the
/// next as `there`: its answer, and what each was asked.
fn walk(name: &str, address: &str, hosting: Option<ferrite_core::endpoint::Hosting>, here: Answers, there: Answers) -> (io::Result<Done>, Asked) {
    let (mut window, taken, stores) = two_machines(name, here, there);
    let answer = window.connect_endpoint("gpu".into(), address.into(), None, None, hosting, None).unwrap();
    let kept = answered_by(&mut window, &answer);
    let counted = asked(&taken);
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
    (kept, counted)
}

/// A self-hosted server at an address no machine calls its own, which
/// this computer's Server did not reach, is asked of the next machine
/// that keeps Endpoints, which keeps it and is its home: the operator is
/// answered with that one's Endpoint, never this computer's refusal.
#[test]
fn an_endpoint_at_no_machines_address_is_kept_by_the_first_that_reaches_it() {
    let (kept, asked) = walk("endpoint-walk", ON_THE_NETWORK, None, elsewhere_unreached, elsewhere_keeps);
    let Ok(Done::Endpoint { endpoint }) = kept else {
        panic!("the next machine keeps it: {kept:?}");
    };
    assert_eq!(endpoint.id.as_str(), "gpu");
    assert_eq!(asked.kept, (1, 1), "each asked once, this computer first");
}

/// A server at another machine's own address is kept there, its home,
/// though this computer reaches it too: this computer is never asked to
/// keep it, nor given its key.
#[test]
fn an_endpoint_at_another_machines_own_address_is_kept_there() {
    fn mine_keeps(op: &Op) -> Option<Result<Done, WireError>> {
        telling(op, Whose::Here, keeps)
    }
    let (kept, asked) = walk("endpoint-walk-theirs", ON_THE_NETWORK, None, elsewhere_keeps, mine_keeps);
    assert!(matches!(kept, Ok(Done::Endpoint { .. })), "{kept:?}");
    assert_eq!(asked.kept, (0, 1), "only the machine whose address it is was asked");
}

/// A loopback address is every computer's own, so no machine is asked
/// whose it is, and this computer, asked first, keeps one it reaches, as
/// it always has.
#[test]
fn an_endpoint_at_loopback_is_kept_by_the_first_that_reaches_it() {
    let (kept, asked) = walk("endpoint-walk-loopback", "http://127.0.0.1:8080", None, elsewhere_keeps, elsewhere_keeps);
    assert!(matches!(kept, Ok(Done::Endpoint { .. })), "{kept:?}");
    assert_eq!(asked, Asked { kept: (1, 0), whose: (0, 0) }, "this computer keeps it, none asked whose");
}

/// An address that is none is refused in words before any machine is
/// asked anything.
#[test]
fn an_address_that_is_none_is_refused_with_nothing_asked() {
    let (mut window, taken, stores) = two_machines("endpoint-walk-none", elsewhere_keeps, elsewhere_keeps);
    let refusal = window.connect_endpoint("gpu".into(), "gpu box:8080".into(), None, None, None, None).unwrap_err();
    assert!(refusal.to_string().contains("is no address"), "{refusal}");
    assert_eq!(asked(&taken), Asked { kept: (0, 0), whose: (0, 0) });
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

/// Pump `window` until `machine` answers a `whose` asked now: each
/// answer it sent before that one has been heard.
fn heard_from(window: &mut super::super::Cockpit, machine: MachineId) {
    let whose = protocol::AccountsStep::Whose { address: ON_THE_NETWORK.into() };
    let answer = window.account_step(machine, whose).unwrap();
    answered_by(window, &answer).unwrap();
}

/// A server that never answers.
fn silent(_: &Op) -> Option<Result<Done, WireError>> {
    None
}

/// A machine that never says whose an address is, its link half-open or
/// a name lookup stalled there, holds the add only until `WHOSE_WAIT`
/// passes: then it claims nothing, and the machine that reaches the
/// server keeps it.
#[test]
fn a_machine_silent_on_whose_holds_the_add_only_so_long() {
    let (mut window, taken, stores) = two_machines("endpoint-walk-silent", elsewhere_keeps, silent);
    let here = window.first_machine();
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let answer = window.connect_endpoint("gpu".into(), ON_THE_NETWORK.into(), None, None, None, None).unwrap();
    heard_from(&mut window, here);
    assert!(answer.try_recv().is_err(), "this computer has said, the other not yet");

    clock.advance(crate::cockpit::account_sync::WHOSE_WAIT);
    let kept = answered_by(&mut window, &answer);
    assert!(matches!(kept, Ok(Done::Endpoint { .. })), "{kept:?}");
    assert_eq!(asked(&taken).kept, (1, 0), "this computer keeps it");
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

/// A machine that said the address is its own, and is gone before it is
/// asked to keep it, refuses the add in the words of why it could not be
/// asked, not as though no machine were connected.
#[test]
fn an_owner_gone_before_it_keeps_says_why() {
    fn mine_keeps(op: &Op) -> Option<Result<Done, WireError>> {
        telling(op, Whose::Here, keeps)
    }
    let (mut window, _taken, stores) = two_machines("endpoint-walk-owner-gone", mine_keeps, silent);
    let here = window.first_machine();
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let answer = window.connect_endpoint("gpu".into(), ON_THE_NETWORK.into(), None, None, None, None).unwrap();
    heard_from(&mut window, here);
    window.let_go(here);

    clock.advance(crate::cockpit::account_sync::WHOSE_WAIT);
    let refusal = answered_by(&mut window, &answer).unwrap_err().to_string();
    assert_eq!(refusal, "that Machine is turned off");
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

/// A server at a machine's own address that does not answer there is
/// refused in that machine's words, which name it; no other machine is
/// asked to keep it, though one would reach something there.
#[test]
fn an_endpoint_whose_own_machine_does_not_reach_it_is_kept_nowhere() {
    fn mine_unreached(op: &Op) -> Option<Result<Done, WireError>> {
        const SAID: &str = "gpu did not answer at http://100.118.49.43:8080: connection refused. That address is box's own, so gpu is added on box alone.";
        telling(op, Whose::Here, |op| refused(op, ErrorCode::Unreached, SAID))
    }
    let (kept, asked) = walk("endpoint-walk-theirs-off", ON_THE_NETWORK, None, elsewhere_keeps, mine_unreached);
    let refusal = kept.unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::HostUnreachable);
    assert!(refusal.to_string().ends_with("added on box alone."), "{refusal}");
    assert_eq!(asked.kept, (0, 1), "nothing is kept on this computer");
}

/// A refusal from the server this computer reached, a wrong key, ends
/// the walk: no other machine is asked, so none becomes the home of
/// another server at the same address, given this computer's key.
#[test]
fn a_server_that_refuses_is_asked_of_no_other_machine() {
    fn wrong_key(op: &Op) -> Option<Result<Done, WireError>> {
        telling(op, Whose::Elsewhere, |op| refused(op, ErrorCode::Failed, "gpu at http://127.0.0.1:8080 refused the key (401)."))
    }
    fn never(op: &Op) -> Option<Result<Done, WireError>> {
        telling(op, Whose::Elsewhere, |op| refused(op, ErrorCode::Failed, "the next machine was asked"))
    }
    let (kept, asked) = walk("endpoint-walk-refused", ON_THE_NETWORK, None, wrong_key, never);
    let refusal = kept.unwrap_err().to_string();
    assert!(refusal.contains("refused the key (401)"), "{refusal}");
    assert_eq!(asked.kept, (1, 0), "only this computer was asked");
}

/// A server no machine reached is refused in the first one's words; one
/// given a start command also hears that it must be running to be
/// added, since Ferrite starts it only once it is. A Server from before
/// `whose` claims no address, and is asked in turn.
#[test]
fn a_server_no_machine_reached_says_a_start_command_waits_for_its_add() {
    let started = ferrite_core::endpoint::Hosting::parse(None, Some("qwen4 start"), None, None).unwrap();
    fn older_unreached(op: &Op) -> Option<Result<Done, WireError>> {
        match op {
            Op::Accounts {
                step: protocol::AccountsStep::Whose { .. },
            } => Some(Err(WireError {
                code: ErrorCode::Unsupported,
                message: "this server does not know that accounts step".into(),
            })),
            _ => unreached(op),
        }
    }
    let (kept, asked) = walk("endpoint-walk-off", ON_THE_NETWORK, Some(started), elsewhere_unreached, older_unreached);
    let refusal = kept.unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::HostUnreachable);
    assert_eq!(
        refusal.to_string(),
        format!("gpu did not answer at http://127.0.0.1:8080: connection refused. {}", crate::cockpit::account_sync::UNREACHED_WITH_START)
    );
    assert_eq!(asked.kept, (1, 1), "each asked once");

    let (kept, _) = walk("endpoint-walk-off-plain", ON_THE_NETWORK, None, elsewhere_unreached, elsewhere_unreached);
    assert_eq!(kept.unwrap_err().to_string(), "gpu did not answer at http://127.0.0.1:8080: connection refused.", "no start command, nothing more");
}

/// A Server from before search refuses the ask, and holds up no other's
/// answer.
#[test]
fn a_search_asks_each_machine_and_an_older_server_refuses() {
    use ferrite_core::search::{Reply, Request};
    fn searches(op: &Op) -> Option<Result<Done, WireError>> {
        matches!(op, Op::Search { .. }).then(|| Ok(Done::Search { reply: Reply::Found(Default::default()) }))
    }
    fn older(op: &Op) -> Option<Result<Done, WireError>> {
        matches!(op, Op::Search { .. }).then(|| {
            Err(WireError {
                code: ErrorCode::Unsupported,
                message: "unsupported".into(),
            })
        })
    }
    let (mut window, _taken, stores) = two_machines("search-older", searches, older);
    let machines: Vec<_> = window.machines().collect();
    let mut answers = machines.into_iter().map(|machine| {
        let mut ask = window.search(machine, Request::Find { query: "port".into() });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "timed out");
            window.pump();
            if let Some(answer) = ask.answer() {
                return answer;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    assert_eq!(answers.next().unwrap().unwrap(), Reply::Found(Default::default()));
    assert_eq!(answers.next().unwrap().unwrap_err().kind(), io::ErrorKind::Unsupported);
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

/// A Server that found one model server listening on its computer, and
/// answers a connect as `connect` does.
fn finding(op: &Op, connect: Answers) -> Option<Result<Done, WireError>> {
    match op {
        Op::Accounts {
            step: protocol::AccountsStep::Find,
        } => Some(Ok(Done::ServersFound { servers: vec![found_here()] })),
        _ => connect(op),
    }
}

/// What every Server that finds one found.
fn found_here() -> ferrite_core::endpoint::Found {
    ferrite_core::endpoint::Found {
        address: ferrite_core::endpoint::Address::parse("http://127.0.0.1:8095").unwrap(),
        kind: Some(ferrite_core::endpoint::Kind::PolyStrata),
        models: vec![],
        context: None,
        slots: None,
        keyed: true,
        unloads: true,
    }
}

/// A Server from before finding.
fn older(op: &Op) -> Option<Result<Done, WireError>> {
    matches!(op, Op::Accounts { .. }).then(|| {
        Err(WireError {
            code: ErrorCode::Unsupported,
            message: "this server does not know that accounts step".into(),
        })
    })
}

/// What `answer` comes to, pumping `window` until it comes.
fn found_by(window: &mut super::super::Cockpit, answer: &Receiver<Vec<(MachineId, ferrite_core::endpoint::Found)>>) -> Vec<(MachineId, ferrite_core::endpoint::Found)> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out");
        window.pump();
        if let Ok(found) = answer.try_recv() {
            return found;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Every machine that keeps Endpoints is asked what it found, and each
/// server comes back with the machine it was found on, this computer's
/// first; a Server from before finding found none, and nothing is added.
#[test]
fn servers_found_on_each_machine_come_back_by_machine() {
    fn finds(op: &Op) -> Option<Result<Done, WireError>> {
        finding(op, elsewhere_keeps)
    }
    let (mut window, taken, stores) = two_machines("endpoint-find", finds, finds);
    let here = window.first_machine();
    let other = window.machines().find(|machine| *machine != here).unwrap();
    let answer = window.find_endpoints().unwrap();
    let found = found_by(&mut window, &answer);
    assert_eq!(found, [(here, found_here()), (other, found_here())]);
    assert_eq!(asked(&taken), Asked { kept: (0, 0), whose: (0, 0) }, "a find adds nothing");
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }

    let (mut window, _taken, stores) = two_machines("endpoint-find-older", finds, older);
    let here = window.first_machine();
    let answer = window.find_endpoints().unwrap();
    let found = found_by(&mut window, &answer);
    assert_eq!(found, [(here, found_here())], "the older Server found none");
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

/// A machine silent on a find holds it only until `WHOSE_WAIT` passes:
/// then it found none, and what the others found comes back.
#[test]
fn a_machine_silent_on_a_find_holds_it_only_so_long() {
    fn finds(op: &Op) -> Option<Result<Done, WireError>> {
        finding(op, elsewhere_keeps)
    }
    let (mut window, _taken, stores) = two_machines("endpoint-find-silent", finds, silent);
    let here = window.first_machine();
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    let answer = window.find_endpoints().unwrap();
    heard_from(&mut window, here);
    assert!(answer.try_recv().is_err(), "this computer has said, the other not yet");

    clock.advance(crate::cockpit::account_sync::WHOSE_WAIT);
    assert_eq!(found_by(&mut window, &answer), [(here, found_here())]);
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

/// A server added on the machine it was found on is kept there alone,
/// its home, with no machine asked whose its address is, though this
/// computer would have been asked first.
#[test]
fn a_server_added_on_its_machine_is_kept_there_alone() {
    let (mut window, taken, stores) = two_machines("endpoint-add-on", elsewhere_keeps, elsewhere_keeps);
    let here = window.first_machine();
    let other = window.machines().find(|machine| *machine != here).unwrap();
    let answer = window.connect_endpoint("gpu".into(), "http://127.0.0.1:8095".into(), None, None, None, Some(other)).unwrap();
    assert!(matches!(answered_by(&mut window, &answer), Ok(Done::Endpoint { .. })));
    assert_eq!(asked(&taken), Asked { kept: (0, 1), whose: (0, 0) });
    for store in stores {
        let _ = std::fs::remove_dir_all(store);
    }
}

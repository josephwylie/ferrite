//! The Server's connections: the outbox's joining, slots and lag cutoff, what
//! it waits for, the replay ring, and a window attaching end to end.

use super::*;
use ferrite_core::link::{address, listen, Client};
use ferrite_core::protocol::{
    Live, Peer, ServerInfo, SharedRoster, Snapshot, WireHeard, WireInput, WireRecord,
};
use ferrite_core::server::ServerId;
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;
use std::path::PathBuf;
use std::sync::mpsc;

fn scratch(name: &str) -> PathBuf {
    // Short: a socket path has a hard length limit.
    let dir = std::env::temp_dir().join(format!("fl-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn text(thread: u64, seq: u64, text: &str) -> ServerMessage {
    let said = Input::Event(SessionEvent::TextDelta { text: text.into() });
    let line = LogRecord::of(&said, None).unwrap();
    let input = WireInput::Record(WireRecord::Known(Box::new(line)));
    ServerMessage::Input {
        thread: ThreadId::new(thread),
        heard: WireHeard::new(seq, seq * 10, Some(Place::at(seq * 100)), input),
    }
}

/// An outbox, and what queues on it a message still to be made.
fn owing() -> (Connection, impl FnMut() -> Option<ServerMessage>) {
    let connection = Connection { shared: Default::default() };
    let shared = connection.shared.clone();
    (connection, move || shared.0.lock().unwrap().pop())
}

fn opened(thread: u64) -> ServerMessage {
    ServerMessage::Reset { thread: ThreadId::new(thread), seq: 0 }
}

fn roster(open: &[u64], revision: u64) -> ServerMessage {
    ServerMessage::Roster {
        revision,
        roster: SharedRoster {
            open: open.iter().map(|id| ThreadId::new(*id)).collect(),
            parked: Vec::new(),
        },
    }
}

/// Deltas waiting together become one input that says each of them, with the
/// `seq`, the time and the place it had: nothing is lost, only re-chunked.
#[test]
fn waiting_deltas_of_one_thread_join_without_loss() {
    let told = [
        text(1, 1, "Rea"),
        text(1, 2, "ding "),
        text(2, 1, "other"),
        text(2, 2, " thread"),
        text(1, 3, "the parser"),
        text(1, 5, "one was lost before"),
    ];
    let mut outbox = Outbox::default();
    for message in &told {
        outbox.push(message.clone()).unwrap();
    }
    let sent: Vec<_> = std::iter::from_fn(|| outbox.pop()).collect();
    assert_eq!(sent.len(), 4);
    let boot = Instant::now();
    let each = |messages: &[ServerMessage]| -> Vec<_> {
        let inputs = messages.iter().map(|message| match message {
            ServerMessage::Input { thread, heard } => (*thread, heard.clone()),
            _ => unreachable!("deltas alone were queued"),
        });
        let each = |(thread, heard): (ThreadId, WireHeard)| {
            let seqs = heard.seq..;
            let heard = heard.heard(0, boot).map(|heard| heard.expect("this build's"));
            seqs.zip(heard).map(move |(seq, heard)| (thread, seq, heard)).collect::<Vec<_>>()
        };
        inputs.flat_map(each).collect()
    };
    assert_eq!(each(&sent), each(&told));
}

/// A newer state supersedes the waiting one, but never overtakes what was
/// queued after that one: a roster that closes a Thread arrives after the
/// Thread's last inputs.
#[test]
fn a_state_message_supersedes_its_waiting_kind_without_overtaking() {
    let mut outbox = Outbox::default();
    outbox.push(roster(&[1], 1)).unwrap();
    outbox.push(text(1, 9, "last words")).unwrap();
    outbox.push(roster(&[], 2)).unwrap();

    assert_eq!(outbox.pop(), Some(text(1, 9, "last words")));
    assert_eq!(outbox.pop(), Some(roster(&[], 2)));
    assert_eq!(outbox.pop(), None);
}

#[test]
fn a_client_too_far_behind_is_lagged_and_nothing_more_is_queued() {
    let limit = 1 << 20;
    let mut outbox = Outbox::new(limit);
    let chunk = "x".repeat(32 << 10);
    let mut seq = 0;
    let lagged = loop {
        seq += 1;
        // Alternating Threads, so nothing merges.
        if let Err(lagged) = outbox.push(text(seq % 2, seq, &chunk)) {
            break lagged;
        }
        assert!(seq < 64, "never lagged");
    };
    assert_eq!(lagged, Lagged);
    assert!(seq as usize * chunk.len() >= limit);
    assert!(outbox.lagged());
    assert_eq!(outbox.pop(), None);
    assert_eq!(outbox.push(roster(&[1], 1)), Err(Lagged));
}

#[test]
fn the_ring_resumes_only_a_gap_it_still_holds() {
    let mut ring = Ring::default();
    for seq in 1..=3 {
        ring.push(seq, text(1, seq, "a"));
    }
    assert_eq!(ring.since(1), Some(vec![text(1, 2, "a"), text(1, 3, "a")]));
    assert_eq!(ring.since(3), Some(Vec::new()));
    assert_eq!(
        ring.since(0),
        Some(vec![text(1, 1, "a"), text(1, 2, "a"), text(1, 3, "a")])
    );
    assert_eq!(
        ring.since(7),
        None,
        "a seq from the future is another boot's"
    );

    let big = "y".repeat(RING_BYTES / 4);
    for seq in 4..=9 {
        ring.push(seq, text(1, seq, &big));
    }
    assert_eq!(
        ring.since(1),
        None,
        "evicted: the client rebuilds from history"
    );
    assert!(ring.since(8).is_some());
}

/// A client that last saw the Activity before a reset holds a Thread that
/// no longer exists: it rebuilds, however close its `seq`.
#[test]
fn the_ring_never_resumes_across_a_reset() {
    let mut ring = Ring::after(5);
    assert_eq!(ring.since(4), None, "saw only the old Activity");
    assert_eq!(ring.since(5), Some(Vec::new()), "saw the reset");
    ring.push(6, text(1, 6, "new"));
    assert_eq!(ring.since(4), None);
    assert_eq!(ring.since(5), Some(vec![text(1, 6, "new")]));
}

/// The handshake end to end over the socket: hello, welcome, snapshot,
/// then each side's messages in order.
#[test]
fn a_client_attaches_and_both_sides_hear_each_other() {
    let dir = scratch("attach");
    let path = address(&dir);
    let listener = listen(&path).unwrap();
    let (heard_tx, hear) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let stream = listener.accept().unwrap();
        let (joined, joining) = mpsc::channel();
        Connection::serve(7, stream, joined, LAGGED_BYTES).unwrap();
        let Ok(Heard::Joined(7, connection)) = joining.recv() else {
            panic!("joined first");
        };
        std::thread::spawn(move || {
            for heard in joining {
                let _ = heard_tx.send(heard);
            }
        });
        connection
            .send(protocol::welcome(
                1,
                ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/bin/ferrite".into(),
                },
                "b-1".into(),
                0,
                ServerId::new("s-1"),
                0,
                "i-1".into(),
                0,
            ))
            .unwrap();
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
        connection
    });
    let hello = ClientMessage::Hello {
        generation: 1,
        client: Peer {
            name: "test".into(),
            version: "0".into(),
        },
        capabilities: Vec::new(),
        history: None,
    };
    let mut attached = Client::attach(&path, hello.clone()).unwrap();
    assert_eq!(attached.snapshot.boot_id, "b-1");
    let connection = server.join().unwrap();
    assert!(matches!(hear.recv().unwrap(), Heard::Message(7, message) if message == hello));

    attached
        .client
        .send(&ClientMessage::Watch {
            thread: ThreadId::new(4),
            resume: Some(protocol::Resume {
                boot_id: "b-1".into(),
                after: 41,
            }),
        })
        .unwrap();
    assert!(matches!(
        hear.recv().unwrap(),
        Heard::Message(7, ClientMessage::Watch { resume: Some(resume), .. }) if resume.after == 41
    ));
    connection.send(text(4, 42, "again")).unwrap();
    assert_eq!(
        attached.client.messages.recv().unwrap(),
        text(4, 42, "again")
    );

    drop(attached);
    assert!(matches!(
        hear.recv_timeout(std::time::Duration::from_secs(10))
            .expect("dropping the client must disconnect its reader"),
        Heard::Gone(7)
    ));
    drop(connection);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_generation_is_the_attach_error() {
    let dir = scratch("refused");
    let path = address(&dir);
    let listener = listen(&path).unwrap();
    let server = std::thread::spawn(move || {
        let stream = listener.accept().unwrap();
        let (heard, hear) = mpsc::channel();
        Connection::serve(1, stream, heard, LAGGED_BYTES).unwrap();
        let Ok(Heard::Joined(_, connection)) = hear.recv() else {
            panic!("joined first");
        };
        connection
            .send(protocol::welcome(
                2,
                ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/bin/ferrite".into(),
                },
                "b".into(),
                0,
                ServerId::new("s-1"),
                0,
                "i-1".into(),
                0,
            ))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
    });
    let error = Client::attach(
        &path,
        ClientMessage::Hello {
            generation: 2,
            client: Peer {
                name: "t".into(),
                version: "0".into(),
            },
            capabilities: Vec::new(),
            history: None,
        },
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_live_input_never_merges() {
    let mut outbox = Outbox::default();
    let live = ServerMessage::Input {
        thread: ThreadId::new(1),
        heard: WireHeard::new(2, 2, None, WireInput::Live(Live::Disconnect)),
    };
    outbox.push(text(1, 1, "a")).unwrap();
    outbox.push(live.clone()).unwrap();
    outbox.push(text(1, 3, "b")).unwrap();
    let sent: Vec<_> = std::iter::from_fn(|| outbox.pop()).collect();
    assert_eq!(sent, vec![text(1, 1, "a"), live, text(1, 3, "b")]);
}

/// What opens a Thread keeps its place while it is made: what that Thread is
/// sent after it waits for it, and what any other is goes past.
#[test]
fn what_opens_a_thread_is_waited_for_by_that_thread_alone() {
    let (connection, mut pop) = owing();
    connection.send(text(1, 1, "before")).unwrap();
    let owed = connection.owe(ThreadId::new(1), None).unwrap();
    connection.send(text(1, 2, "after")).unwrap();
    connection.send(text(2, 1, "another Thread")).unwrap();
    assert_eq!(pop(), Some(text(1, 1, "before")));
    assert_eq!(pop(), Some(text(2, 1, "another Thread")));
    assert_eq!(pop(), None, "what opens it is still being made");
    owed.say(opened(1));
    assert_eq!(pop(), Some(opened(1)));
    assert_eq!(pop(), Some(text(1, 2, "after")));
    assert_eq!(pop(), None);
}

/// A window that opens a long Thread is not behind for that: the bytes of what
/// it is owed count toward no limit.
#[test]
fn what_is_owed_is_outside_the_lag_limit() {
    let outbox = Outbox::new(400);
    let connection = Connection { shared: Arc::new((Mutex::new(outbox), Condvar::new())) };
    let long = text(1, 1, &"word ".repeat(1_000));
    let owed = connection.owe(ThreadId::new(1), None).unwrap();
    owed.say(long.clone());
    connection.send(text(2, 1, "goes on")).unwrap();
    assert_eq!(connection.pop(), Some(long.clone()));
    assert_eq!(connection.send(long), Err(Lagged), "the limit is there");
}

/// An answer comes whenever it does: a stream does not wait for it.
#[test]
fn an_answer_holds_nothing_back() {
    let (connection, mut pop) = owing();
    let owed = connection.owe(ThreadId::new(1), Some(4)).unwrap();
    connection.send(text(1, 1, "streams on")).unwrap();
    assert_eq!(pop(), Some(text(1, 1, "streams on")));
    owed.say(opened(1));
    assert_eq!(pop(), Some(opened(1)));
}

/// A window that asks again has no use for what it asked before: whoever is
/// to read that is told so, and nothing of it is sent.
#[test]
fn a_question_takes_the_place_of_the_one_before() {
    let (connection, mut pop) = owing();
    let first = connection.owe(ThreadId::new(1), Some(4)).unwrap();
    let other = connection.owe(ThreadId::new(2), Some(5)).unwrap();
    let opening = connection.owe(ThreadId::new(1), None).unwrap();
    let second = connection.owe(ThreadId::new(1), Some(6)).unwrap();
    assert!(!first.is_wanted());
    assert!(other.is_wanted() && opening.is_wanted() && second.is_wanted());
    first.say(opened(1));
    assert_eq!(pop(), None);
    drop(connection);
    assert!(!second.is_wanted(), "nobody is there to send it to");
}

/// A read that never ends in an answer says so: a window waits for each.
#[test]
fn a_read_that_stopped_is_told() {
    let (connection, mut pop) = owing();
    drop(connection.owe(ThreadId::new(1), Some(4)).unwrap());
    let said = pop();
    assert!(
        matches!(said, Some(ServerMessage::Unread { number: Some(4), error: Some(_), .. })),
        "{said:?}"
    );
}

/// A connection the Server lets go ends its threads and closes its
/// stream, even while the client stays connected: a long-running Server
/// leaks neither a thread nor a descriptor per window.
#[cfg(unix)]
#[test]
fn a_connection_let_go_closes_its_stream() {
    let dir = scratch("dropped");
    let path = address(&dir);
    let listener = listen(&path).unwrap();
    let mut client = ferrite_core::link::connect(&path).unwrap();
    let (heard, hear) = mpsc::channel();
    Connection::serve(1, listener.accept().unwrap(), heard, LAGGED_BYTES).unwrap();
    let Ok(Heard::Joined(1, connection)) = hear.recv() else {
        panic!("joined first");
    };
    connection.send(roster(&[1], 1)).unwrap();
    drop(connection);
    let mut received = Vec::new();
    client.read_to_end(&mut received).unwrap();
    assert_eq!(received, protocol::encode(&roster(&[1], 1)));
    assert!(matches!(
        hear.recv_timeout(std::time::Duration::from_secs(5)),
        Ok(Heard::Gone(1))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

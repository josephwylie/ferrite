//! The Server's end of the link (ADR 0025): each window's connection, and
//! what the Server hears from them all.
//!
//! What a connection is sent waits in its [`Outbox`]: one ordered queue
//! that never drops. Adjacent deltas of one Thread join while they wait; a
//! state message (a Thread's state, the Roster, the registry …) supersedes
//! the one of its kind still waiting and joins the back; and a client that
//! falls more than [`LAGGED_BYTES`] behind is closed `lagged` and
//! reconnects. What is read off a log is waited for in its place ([`Owed`]):
//! what opens a Thread holds back what that Thread is sent after it, and
//! nothing else.
//! A reconnecting client resumes each Thread from the [`Ring`], the last
//! [`RING_BYTES`] of its inputs, or opens it again.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use ferrite_core::link::{send, Lines, Listener, TryClone, LAGGED_BYTES};
use ferrite_core::protocol::{self, ClientMessage, Done, ErrorCode, ServerMessage};
use ferrite_core::ThreadId;

mod due;
use due::Due;
pub use due::Owed;

/// How much of each open Thread's recent inputs a resume can replay.
pub const RING_BYTES: usize = 8 << 20;

// -------------------------------------------------------------- outbox

/// What a connection has yet to be sent.
pub struct Outbox {
    queue: VecDeque<Waiting>,
    bytes: usize,
    /// How far behind the client may fall: [`LAGGED_BYTES`], or a test's
    /// smaller limit.
    lag_bytes: usize,
    lagged: bool,
    /// The Server let the connection go: the writer stops.
    closed: bool,
    /// The writer thread has ended.
    finished: bool,
}

/// What waits to be sent.
enum Entry {
    Message(ServerMessage),
    Due(Due),
}

impl Entry {
    fn message(&self) -> Option<&ServerMessage> {
        match self {
            Entry::Message(message) => Some(message),
            Entry::Due(_) => None,
        }
    }
}

struct Waiting {
    entry: Entry,
    bytes: usize,
}

/// The connection fell more than its lag limit behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lagged;

/// What a state message replaces: the waiting one of the same kind.
#[derive(PartialEq)]
enum Slot {
    Thread(ThreadId),
    ToolDraft(ThreadId, String),
    Digest(ThreadId),
    Roster,
    Registry,
    Notices,
    Providers,
    Parked,
}

fn slot(message: &ServerMessage) -> Option<Slot> {
    Some(match message {
        ServerMessage::Thread { state, .. } => Slot::Thread(state.thread),
        ServerMessage::ToolDraft { thread, id, .. } => Slot::ToolDraft(*thread, id.clone()),
        ServerMessage::Digest { thread, .. } => Slot::Digest(*thread),
        ServerMessage::Roster { .. } => Slot::Roster,
        ServerMessage::Registry { .. } => Slot::Registry,
        ServerMessage::Notices { .. } => Slot::Notices,
        ServerMessage::Providers { .. } => Slot::Providers,
        ServerMessage::Parked { .. } => Slot::Parked,
        _ => return None,
    })
}

impl Default for Outbox {
    fn default() -> Self {
        Self::new(LAGGED_BYTES)
    }
}

impl Outbox {
    /// An empty outbox whose client is closed `lagged` past `lag_bytes`.
    pub fn new(lag_bytes: usize) -> Self {
        Self {
            queue: VecDeque::new(),
            bytes: 0,
            lag_bytes,
            lagged: false,
            closed: false,
            finished: false,
        }
    }

    /// Queue a message: a state message drops its waiting kind and joins
    /// the back, so it never overtakes what was queued before it; a delta
    /// joins the one before it; anything else waits its turn. `Err(Lagged)`
    /// once the client is too far behind: the connection then closes, and
    /// nothing more is queued.
    pub fn push(&mut self, message: ServerMessage) -> Result<(), Lagged> {
        if self.lagged {
            return Err(Lagged);
        }
        let bytes = protocol::encode(&message).len();
        if let Some(slot) = slot(&message) {
            if let Some(stale) = self
                .queue
                .iter()
                .position(|waiting| waiting.entry.message().and_then(self::slot).as_ref() == Some(&slot))
            {
                let stale = self.queue.remove(stale).expect("found just now");
                self.bytes -= stale.bytes;
            }
        }
        if let Some(Waiting {
            entry: Entry::Message(last),
            bytes: last_bytes,
        }) = self.queue.back_mut()
        {
            if let Some(more) = join(last, &message) {
                self.bytes += more;
                *last_bytes += more;
                return self.check();
            }
        }
        self.bytes += bytes;
        self.queue.push_back(Waiting {
            entry: Entry::Message(message),
            bytes,
        });
        self.check()
    }

    /// Queue a message still being made, outside the lag limit. It takes the
    /// place of one of its kind for `thread` that is not sent yet.
    fn owe(&mut self, due: Due) -> Result<(), Lagged> {
        if self.lagged {
            return Err(Lagged);
        }
        self.queue
            .retain(|waiting| !matches!(&waiting.entry, Entry::Due(before) if before.is_replaced_by(&due)));
        self.queue.push_back(Waiting { entry: Entry::Due(due), bytes: 0 });
        Ok(())
    }

    fn check(&mut self) -> Result<(), Lagged> {
        if self.bytes > self.lag_bytes {
            self.lagged = true;
            self.queue.clear();
            self.bytes = 0;
            return Err(Lagged);
        }
        Ok(())
    }

    /// The next message to send, if one can go now: the first that is made,
    /// and that waits for nothing its Thread is to be sent before it.
    pub fn pop(&mut self) -> Option<ServerMessage> {
        let mut held: Vec<ThreadId> = Vec::new();
        let next = self.queue.iter().position(|waiting| match &waiting.entry {
            Entry::Message(message) => streamed(message).is_none_or(|thread| !held.contains(&thread)),
            Entry::Due(due) => {
                let made = due.is_made();
                held.extend(due.opens().filter(|_| !made));
                made
            }
        })?;
        let Waiting { entry, bytes } = self.queue.remove(next).expect("found just now");
        self.bytes -= bytes;
        match entry {
            Entry::Message(message) => Some(message),
            Entry::Due(due) => due.take(),
        }
    }

    /// The Server lets the connection go: it is sent what is queued, and
    /// nothing that is still to be made.
    fn close(&mut self) {
        self.closed = true;
        self.queue.retain(|waiting| waiting.entry.message().is_some());
    }

    /// Whether nothing waits to be sent, made or not.
    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn lagged(&self) -> bool {
        self.lagged
    }
}

/// The Thread a message is of, when a window applies it to what opened that.
fn streamed(message: &ServerMessage) -> Option<ThreadId> {
    match message {
        ServerMessage::Input { thread, .. }
        | ServerMessage::ToolDraft { thread, .. }
        | ServerMessage::Reset { thread, .. } => Some(*thread),
        _ => None,
    }
}

/// Have `last` say `next` too when it is a delta that goes on from it: how
/// many bytes that takes.
fn join(last: &mut ServerMessage, next: &ServerMessage) -> Option<usize> {
    match (last, next) {
        (
            ServerMessage::Input { thread, heard },
            ServerMessage::Input { thread: of, heard: next },
        ) if thread == of => heard.join(next).map(|more| protocol::encode(more).len()),
        _ => None,
    }
}

// ---------------------------------------------------------------- ring

/// The last [`RING_BYTES`] of one Thread's inputs, by `seq`: what a
/// client reconnecting within this boot resumes from, carried to the
/// Server a restart hands the boot to.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ring {
    /// The `seq` the Thread's current Activity began at: a client behind
    /// it holds the Activity before, and must rebuild, not resume.
    floor: u64,
    entries: VecDeque<(u64, ServerMessage, usize)>,
    bytes: usize,
}

impl Ring {
    /// The ring of an Activity that began at `seq`.
    pub fn after(seq: u64) -> Self {
        Self {
            floor: seq,
            ..Self::default()
        }
    }

    pub fn push(&mut self, seq: u64, message: ServerMessage) {
        let bytes = protocol::encode(&message).len();
        self.entries.push_back((seq, message, bytes));
        self.bytes += bytes;
        while self.bytes > RING_BYTES {
            let Some((_, _, bytes)) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= bytes;
        }
    }

    /// Every input after `after`, or `None` when the ring no longer holds
    /// the one right after it, or `after` is from before the Activity began.
    pub fn since(&self, after: u64) -> Option<Vec<ServerMessage>> {
        if after < self.floor {
            return None;
        }
        let newest = self.entries.back().map_or(self.floor, |(seq, _, _)| *seq);
        if after >= newest {
            return (after == newest).then(Vec::new);
        }
        let oldest = self.entries.front().map(|(seq, _, _)| *seq)?;
        if oldest > after + 1 {
            return None;
        }
        Some(
            self.entries
                .iter()
                .filter(|(seq, _, _)| *seq > after)
                .map(|(_, message, _)| message.clone())
                .collect(),
        )
    }
}

// --------------------------------------------------------------- server

/// A client connection's number, for the replies and broadcasts that
/// name it.
pub type ClientId = u64;

/// What the Server hears from its connections, in arrival order.
pub enum Heard {
    /// A client connected: what to queue its messages on. Always heard
    /// before anything it says.
    Joined(ClientId, Connection),
    Message(ClientId, ClientMessage),
    /// The connection ended, or broke the protocol.
    Gone(ClientId),
    /// An automation API connection's (ADR 0027), on its own socket.
    Api(crate::api::Heard),
    /// A client's command answered off the pump: the reply to its command
    /// of that id, to send as soon as it is heard.
    Answered(ClientId, u64, Result<Option<Done>, protocol::WireError>),
    /// The listener stopped taking connections. The pump's own senders
    /// keep its channel open, so it hears this instead of the channel
    /// closing.
    Stopped,
    /// The doorbell rang (ADR 0041): something landed on a queue the pump
    /// reads, such as a Session's events.
    Rang,
}

/// One client's end on the Server: its outbox, drained by a writer
/// thread, and a reader thread that forwards what it says.
pub struct Connection {
    shared: Arc<(Mutex<Outbox>, Condvar)>,
}

#[cfg(any(test, feature = "test-support"))]
impl Connection {
    /// One with no stream: whoever holds it takes what is queued.
    pub fn unserved() -> Self {
        Self { shared: Default::default() }
    }

    /// The next message, if one can go now.
    pub fn pop(&self) -> Option<ServerMessage> {
        self.shared.0.lock().unwrap_or_else(|e| e.into_inner()).pop()
    }

    /// How many wait to be sent, made or not.
    pub fn waiting(&self) -> usize {
        self.shared.0.lock().unwrap_or_else(|e| e.into_inner()).queue.len()
    }
}

impl Connection {
    /// Serve a stream: the Connection is handed to `heard` (the pump's
    /// channel), then its reader thread hands over each message the client
    /// sends, and its writer thread sends what is queued on it. The client
    /// is closed `lagged` once it falls `lag_bytes` behind.
    pub fn serve<S>(
        id: ClientId,
        stream: S,
        heard: Sender<Heard>,
        lag_bytes: usize,
    ) -> io::Result<()>
    where
        S: Read + Write + Send + 'static + TryClone,
    {
        let shared = Arc::new((Mutex::new(Outbox::new(lag_bytes)), Condvar::new()));
        let mut writer = stream.try_clone()?;
        let outbox = Arc::clone(&shared);
        std::thread::Builder::new()
            .name(format!("ferrite-client-{id}-out"))
            .spawn(move || {
                ferrite_core::spawn::serve_the_operator();
                let (lock, ready) = &*outbox;
                loop {
                    let next = {
                        let mut waiting = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(next) = waiting.pop() {
                                break Some(next);
                            }
                            if waiting.lagged() {
                                break Some(lagged());
                            }
                            if waiting.closed && waiting.is_empty() {
                                break None;
                            }
                            waiting = ready.wait(waiting).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    // Whether to keep sending.
                    let sent = match next {
                        None => Ok(false),
                        Some(message) => {
                            let closing = matches!(
                                message,
                                ServerMessage::Welcome { error: Some(_), .. }
                            ) || matches!(&message, ServerMessage::Reply { error: Some(error), .. }
                                        if error.code == ErrorCode::Lagged);
                            send(&mut writer, &message).map(|()| !closing)
                        }
                    };
                    if !matches!(sent, Ok(true)) {
                        break;
                    }
                }
                let _ = writer.shutdown();
                let mut waiting = lock.lock().unwrap_or_else(|e| e.into_inner());
                // Nothing more is sent, so nothing more need be made.
                waiting.queue.clear();
                waiting.finished = true;
                drop(waiting);
                ready.notify_all();
            })?;
        if heard.send(Heard::Joined(id, Self { shared })).is_err() {
            return Ok(());
        }
        std::thread::Builder::new()
            .name(format!("ferrite-client-{id}-in"))
            .spawn(move || {
                ferrite_core::spawn::serve_the_operator();
                let mut lines = Lines::new(stream);
                while let Ok(Some(message)) = lines.next_message::<ClientMessage>() {
                    if heard.send(Heard::Message(id, message)).is_err() {
                        return;
                    }
                }
                let _ = heard.send(Heard::Gone(id));
            })?;
        Ok(())
    }

    /// Queue a message for this client. `Err(Lagged)`: it is too far
    /// behind, and its connection is closing.
    pub fn send(&self, message: ServerMessage) -> Result<(), Lagged> {
        self.queue(|outbox| outbox.push(message))
    }

    /// Queue what is still to be read of `thread`, by whoever holds what this
    /// gives: the answer to its window's question of that `number`, or with
    /// none, what opens it.
    pub fn owe(&self, thread: ThreadId, number: Option<u64>) -> Result<Owed, Lagged> {
        let (due, owed) = due::due(thread, number, self.shared.clone());
        self.queue(|outbox| outbox.owe(due))?;
        Ok(owed)
    }

    fn queue(&self, push: impl FnOnce(&mut Outbox) -> Result<(), Lagged>) -> Result<(), Lagged> {
        let (lock, ready) = &*self.shared;
        let pushed = push(&mut lock.lock().unwrap_or_else(|e| e.into_inner()));
        ready.notify_all();
        pushed
    }

    /// Let the client go, as dropping does, and wait until its writer has
    /// sent what was queued or `deadline` passes: a Server about to exit
    /// says its last words (`stopping`, `restarting`) first.
    pub fn finish(self, deadline: Instant) {
        let (lock, ready) = &*self.shared;
        let mut outbox = lock.lock().unwrap_or_else(|e| e.into_inner());
        outbox.close();
        ready.notify_all();
        while !outbox.finished {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            outbox = ready
                .wait_timeout(outbox, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// The Server let the client go: its writer thread sends what is already
/// queued (a lagged client's last word), then closes the stream and ends,
/// which ends the reader too.
impl Drop for Connection {
    fn drop(&mut self) {
        let (lock, ready) = &*self.shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).close();
        ready.notify_all();
    }
}

/// Serve every connection `listener` accepts, numbered from 1, for as
/// long as the pump listens, each lagged past `lag_bytes`
/// ([`LAGGED_BYTES`] but in tests).
pub fn accept_all(listener: Listener, heard: Sender<Heard>, lag_bytes: usize) -> io::Result<()> {
    std::thread::Builder::new()
        .name("ferrite-server-accept".into())
        .spawn(move || {
            for id in 1.. {
                match listener.accept() {
                    Ok(stream) => {
                        if let Err(error) = Connection::serve(id, stream, heard.clone(), lag_bytes)
                        {
                            ferrite_core::log!("server: a connection could not be served: {error}");
                        }
                    }
                    Err(error) => {
                        ferrite_core::log!("server: stopped accepting: {error}");
                        let _ = heard.send(Heard::Stopped);
                        return;
                    }
                }
            }
        })?;
    Ok(())
}

/// The last thing a lagged client hears: why it is being closed.
fn lagged() -> ServerMessage {
    ServerMessage::Reply {
        id: 0,
        ok: None,
        error: Some(protocol::WireError {
            code: ErrorCode::Lagged,
            message: "this window fell too far behind its server".into(),
        }),
    }
}

#[cfg(test)]
mod tests;

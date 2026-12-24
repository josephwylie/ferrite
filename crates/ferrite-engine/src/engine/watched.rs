//! The Threads windows watch: what each is told of the history it has none
//! of, and what is let go of once nobody watches.

use super::*;
use crate::store::{Replay, Unread};

/// How long a Thread read back from its log is held before it may be let
/// go again, so a Thread read often reads its log at most once a minute. A
/// revive counts as a read back: the window that revived a Thread watches
/// it next, and finds it still held.
pub(super) const HOLD_AT_LEAST: Duration = Duration::from_secs(60);

impl Engine {
    /// A Thread's history for a watcher that has none of it: as much of its
    /// log as its mirror holds, read off the pump thread up to a checkpoint
    /// taken now, then the live state the log never holds —
    /// the Session's connection, pending Decisions, MCP state, limits.
    /// Everything published so far is in it; inputs continue after `seq`.
    pub fn history(&mut self, thread: ThreadId) -> Option<History> {
        // Its watcher holds it from here, before the Server next says so.
        if let Some(watched) = &mut self.watched {
            watched.insert(thread);
        }
        self.hold(thread);
        let state = self.threads.get_mut(&thread)?;
        if let Some(saved) = state.activity.unsaved.take() {
            let _ = saved.wait();
        }
        self.publish();
        let state = self.threads.get_mut(&thread)?;
        let end = state.writer.end();
        state.activity.told_from = end;
        let live = state.activity.view().beside_the_log(ferrite_core::clock::instant());
        let live = live.iter().filter_map(|input| match protocol::outgoing(input, None) {
            Outgoing::Input(input) => Some(input),
            _ => None,
        });
        Some(History {
            thread,
            replay: state.desk.ask(move |pages| pages.replay(end)),
            desk: state.desk.clone(),
            live: live.collect(),
            seq: self
                .published
                .get(&thread)
                .map_or(0, |published| published.seq),
        })
    }

    /// What a Server's windows watch now. A Thread newly watched is held
    /// again; one nobody watches may be let go (`let_go_unused`).
    pub fn set_watched(&mut self, watched: BTreeSet<ThreadId>) {
        for &thread in &watched {
            self.hold(thread);
        }
        self.watched = Some(watched);
    }

    /// Let go of what was read of each log once nothing asks for it: it is
    /// read again when something does. One whose Thread works asks again and
    /// again, and goes on from what it has: that stays until it rests. And
    /// of the Activity of each Thread with no Session that no window watches,
    /// once at rest and its digest says so: that is all anyone reads of it
    /// until it is used (`hold`). Only while a Server says what its windows
    /// watch (`set_watched`).
    pub(super) fn let_go_unused(&mut self) {
        let Some(watched) = &self.watched else {
            return;
        };
        let now = ferrite_core::clock::instant();
        for (id, thread) in self.threads.walk_mut() {
            if !thread.at_rest() {
                continue;
            }
            thread.desk.let_go_unused(HOLD_AT_LEAST);
            if watched.contains(id) {
                continue;
            }
            let current = self
                .published
                .get(id)
                .is_some_and(|published| published.digest.is_some() && !published.digest_owed);
            if thread.held
                && current
                && thread.session.is_none()
                && thread.replacement.is_none()
                && thread.unread.is_none()
                && thread
                    .read_back_at
                    .is_none_or(|at| now.saturating_duration_since(at) >= HOLD_AT_LEAST)
            {
                thread.activity.be(Reader::starting(thread.writer.end()));
                thread.history.clear();
                thread.held = false;
                thread.state_changed = true;
            }
        }
    }
}

/// How much of a history one `history` message carries, encoded: a log of
/// any size crosses the link in pieces no reader refuses.
pub(super) const HISTORY_CHUNK: usize = 1 << 20;

/// A watched Thread rebuilt from its log (`history` … `history_end`),
/// read and sent off the pump thread (`Engine::history`), as much of it at a
/// time as one `history` carries.
pub struct History {
    thread: ThreadId,
    desk: Desk,
    replay: Receiver<Result<Replay, Unread>>,
    live: Vec<protocol::WireInput>,
    seq: u64,
}

impl History {
    /// The last `seq` this history covers: the Thread's inputs continue after it.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Read the log and hand `send` its `history` pieces, then
    /// `history_end`. A log that cannot be read leaves the history there:
    /// the watcher still gets the live state and what follows.
    pub fn send(self, send: &mut dyn FnMut(ServerMessage) -> io::Result<()>) -> io::Result<()> {
        let thread = self.thread;
        let mut chunks = Chunks { thread, after: 0, inputs: Vec::new(), bytes: 0 };
        chunks.push([ActivityInput::disconnect()], send)?;
        let mut replay = self.replay.recv().unwrap_or_else(|_| Err(stopped()));
        loop {
            match replay {
                Ok(on) if on.is_over() => break,
                Ok(mut on) => {
                    let read = self.desk.ask(move |pages| {
                        let inputs = pages.replay_on(&mut on)?;
                        Ok((inputs, on))
                    });
                    replay = match read.recv().unwrap_or_else(|_| Err(stopped())) {
                        Ok((inputs, on)) => {
                            chunks.push(inputs, send)?;
                            Ok(on)
                        }
                        Err(error) => Err(error),
                    };
                }
                Err(error) => {
                    ferrite_core::log!("thread {thread}: its history could not be read: {error}");
                    break;
                }
            }
        }
        chunks.send(send)?;
        send(ServerMessage::HistoryEnd {
            thread,
            seq: self.seq,
            live: self.live,
        })
    }
}

fn stopped() -> Unread {
    Unread::Disk(io::Error::other("its read stopped"))
}

/// A history cut into `history` messages of `HISTORY_CHUNK`.
struct Chunks {
    thread: ThreadId,
    /// How many inputs were sent before these.
    after: u64,
    inputs: Vec<protocol::WireInput>,
    bytes: usize,
}

type Send<'a> = &'a mut dyn FnMut(ServerMessage) -> io::Result<()>;

impl Chunks {
    fn push(&mut self, inputs: impl IntoIterator<Item = ActivityInput>, send: Send) -> io::Result<()> {
        for input in inputs {
            let Outgoing::Input(input) = protocol::outgoing(&input, None) else {
                continue;
            };
            self.bytes += protocol::encode(&input).len();
            self.inputs.push(input);
            if self.bytes >= HISTORY_CHUNK {
                self.send(send)?;
            }
        }
        Ok(())
    }

    /// Send what is left, or that there was nothing.
    fn send(&mut self, send: Send) -> io::Result<()> {
        if self.inputs.is_empty() && self.after > 0 {
            return Ok(());
        }
        let (after, inputs) = (self.after, std::mem::take(&mut self.inputs));
        self.after += inputs.len() as u64;
        self.bytes = 0;
        send(ServerMessage::History { thread: self.thread, after, inputs })
    }
}

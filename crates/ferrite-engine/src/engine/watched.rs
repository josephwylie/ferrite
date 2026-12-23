//! The Threads windows watch: what each is told of the history it has none
//! of, and what is let go of once nobody watches.

use super::*;

/// How long a Thread read back from its log is held before it may be let
/// go again, so a Thread read often reads its log at most once a minute. A
/// revive counts as a read back: the window that revived a Thread watches
/// it next, and finds it still held.
pub(super) const HOLD_AT_LEAST: Duration = Duration::from_secs(60);

impl Engine {
    /// A Thread's history for a watcher that has none of it: its log as a
    /// reopen would replay it, read later off the pump thread up to a
    /// checkpoint taken now, then the live state the log never holds —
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
        let log = self.store.log_at(thread, &mut state.writer);
        let state = &self.threads[&thread];
        let view = state.activity.view();
        let live = view.beside_the_log(ferrite_core::clock::instant());
        let live = live.iter().filter_map(|input| match protocol::outgoing(input, None) {
            Outgoing::Input(input) => Some(input),
            _ => None,
        });
        let live = live.collect();
        Some(History {
            thread,
            log,
            live,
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

    /// Let go of the Activity of each Thread with no Session that no window
    /// watches, once at rest and its digest says so: that is all anyone
    /// reads of it until it is used (`hold`). Only while a Server says what
    /// its windows watch (`set_watched`).
    pub(super) fn let_go_unused(&mut self) {
        let Some(watched) = &self.watched else {
            return;
        };
        let now = ferrite_core::clock::instant();
        for (id, thread) in self.threads.walk_mut() {
            let current = self
                .published
                .get(id)
                .is_some_and(|published| published.digest.is_some() && !published.digest_owed);
            if thread.held
                && current
                && !watched.contains(id)
                && thread.session.is_none()
                && thread.replacement.is_none()
                && thread.at_rest()
                && thread
                    .read_back_at
                    .is_none_or(|at| now.saturating_duration_since(at) >= HOLD_AT_LEAST)
            {
                thread.activity.forget();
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
/// read and sent off the pump thread (`Engine::history`).
pub struct History {
    thread: ThreadId,
    log: crate::store::LogAt,
    live: Vec<protocol::WireInput>,
    seq: u64,
}

impl History {
    /// The last `seq` this history covers: the Thread's inputs continue after it.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Read the log and hand `send` its `history` pieces, then
    /// `history_end`. A log that cannot be read leaves the history empty:
    /// the watcher still gets the live state and what follows.
    pub fn send(self, send: &mut dyn FnMut(ServerMessage) -> io::Result<()>) -> io::Result<()> {
        let thread = self.thread;
        let replay = match self.log.load() {
            Ok(replay) => replay.activity_inputs(),
            Err(error) => {
                ferrite_core::log!("thread {thread}: its history could not be read: {error:?}");
                Vec::new()
            }
        };
        let inputs = std::iter::once(ActivityInput::disconnect())
            .chain(replay)
            .filter_map(|input| match protocol::outgoing(&input, None) {
                Outgoing::Input(input) => Some(input),
                _ => None,
            });
        let mut chunk = Vec::new();
        let mut bytes = 0;
        let mut after = 0;
        for input in inputs {
            bytes += protocol::encode(&input).len();
            chunk.push(input);
            if bytes >= HISTORY_CHUNK {
                let inputs = std::mem::take(&mut chunk);
                let sent = inputs.len() as u64;
                send(ServerMessage::History {
                    thread,
                    after,
                    inputs,
                })?;
                after += sent;
                bytes = 0;
            }
        }
        if after == 0 || !chunk.is_empty() {
            send(ServerMessage::History {
                thread,
                after,
                inputs: chunk,
            })?;
        }
        send(ServerMessage::HistoryEnd {
            thread,
            seq: self.seq,
            live: self.live,
        })
    }
}

//! A message that waits its turn while it is still being made: what is read
//! off a Thread's log, which the pump does not wait for.

use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};

use ferrite_core::protocol::ServerMessage;
use ferrite_core::ThreadId;

use super::Outbox;

type Made = Mutex<Option<ServerMessage>>;

/// Its place in the queue. Once that goes, nobody waits for it.
pub(super) struct Due {
    thread: ThreadId,
    opens: bool,
    made: Arc<Made>,
}

/// Whoever holds this makes the message. Dropped before that, where its read
/// was never made or panicked, it says that the log was not read: a window
/// waits for each one it asked for.
pub struct Owed {
    made: Weak<Made>,
    says: Option<ServerMessage>,
    outbox: Arc<(Mutex<Outbox>, Condvar)>,
}

/// `number`: that of the question it answers, or none when it opens `thread`.
pub(super) fn due(
    thread: ThreadId,
    number: Option<u64>,
    outbox: Arc<(Mutex<Outbox>, Condvar)>,
) -> (Due, Owed) {
    let made = Arc::new(Made::default());
    let error = Some("its read stopped".into());
    let says = Some(ServerMessage::Unread { thread, number, error });
    let owed = Owed { made: Arc::downgrade(&made), says, outbox };
    (Due { thread, opens: number.is_none(), made }, owed)
}

impl Due {
    pub fn is_replaced_by(&self, next: &Self) -> bool {
        (self.thread, self.opens) == (next.thread, next.opens)
    }

    /// The Thread it opens: what that is sent after it waits for it.
    pub fn opens(&self) -> Option<ThreadId> {
        self.opens.then_some(self.thread)
    }

    pub fn is_made(&self) -> bool {
        lock(&self.made).is_some()
    }

    pub fn take(self) -> Option<ServerMessage> {
        lock(&self.made).take()
    }
}

impl Owed {
    /// Whether anyone waits for it still.
    pub fn is_wanted(&self) -> bool {
        self.made.strong_count() > 0
    }

    pub fn say(mut self, message: ServerMessage) {
        self.says = Some(message);
    }
}

impl Drop for Owed {
    fn drop(&mut self) {
        if let Some(made) = self.made.upgrade() {
            *lock(&made) = self.says.take();
        }
        let (outbox, ready) = &*self.outbox;
        drop(lock(outbox));
        ready.notify_all();
    }
}

fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

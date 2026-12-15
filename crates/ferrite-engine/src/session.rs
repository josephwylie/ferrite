//! Session ownership from nonblocking startup to cancellation. A starting
//! Session cannot accept prompts: only a ready provider adapter can deliver.
//! Dropping the owner cancels adoption, and any wait the start is in; the
//! worker drops any late process.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ferrite_core::digest::HELD_AT_REST;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::protocol::WireWait;

use crate::providers::Session;

/// What a start off its owner's thread shares with the owner: what it
/// waits on before its CLI can start, and whether it is still wanted.
#[derive(Default)]
pub struct Starting {
    waiting: Mutex<Option<WireWait>>,
    cancelled: AtomicBool,
}

impl Starting {
    /// It waits on `on`, or on nothing more: the owner's pump is woken to
    /// show it.
    pub fn wait(&self, on: Option<WireWait>) {
        *self.waiting.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = on;
        ferrite_core::doorbell::ring();
    }

    pub fn waiting(&self) -> Option<WireWait> {
        self.waiting.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// Set once its owner gave it up: a wait ends.
    pub fn cancelled(&self) -> &AtomicBool {
        &self.cancelled
    }
}

/// Cancels the start it shares when its owner drops it.
struct Owned(Arc<Starting>);

impl Drop for Owned {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }
}

enum State {
    Starting(Receiver<io::Result<Box<dyn Session + Send>>>),
    Ready(Box<dyn Session>),
    Failed,
}

pub struct SessionLifecycle {
    state: State,
    starting: Option<Owned>,
}

impl SessionLifecycle {
    pub fn ready(session: Box<dyn Session>) -> Self {
        Self {
            state: State::Ready(session),
            starting: None,
        }
    }

    /// Start a provider off the caller's thread, telling it what it shares
    /// with this owner. This worker never sends a prompt, forwards events,
    /// or owns Thread policy. It exits as soon as startup returns,
    /// including when the owner has already been dropped.
    pub fn background(
        spawn: impl FnOnce(&Starting) -> io::Result<Box<dyn Session + Send>> + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = ferrite_core::doorbell::channel();
        let starting = Arc::new(Starting::default());
        let shared = Arc::clone(&starting);
        std::thread::Builder::new()
            .name("ferrite-spawn".into())
            .spawn(move || {
                let _ = tx.send(spawn(&shared));
            })?;
        Ok(Self {
            state: State::Starting(rx),
            starting: Some(Owned(starting)),
        })
    }

    /// What its start waits on, while it starts.
    pub fn waiting(&self) -> Option<WireWait> {
        self.starting.as_ref().filter(|_| self.is_starting())?.0.waiting()
    }

    /// Poll once, without blocking. Errors include a panicked startup worker.
    /// Success means a provider is ready; false means startup is still pending.
    pub fn poll(&mut self) -> io::Result<bool> {
        let State::Starting(rx) = &self.state else {
            return match self.state {
                State::Ready(_) => Ok(true),
                _ => Err(io::Error::other("Session startup failed")),
            };
        };
        let result = match rx.try_recv() {
            Ok(result) => result.map(|session| session as Box<dyn Session>),
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("Session startup worker stopped"))
            }
        };
        self.state = State::Failed;
        self.state = State::Ready(result?);
        Ok(true)
    }

    pub fn is_starting(&self) -> bool {
        matches!(self.state, State::Starting(_))
    }

    pub fn session(&self) -> Option<&dyn Session> {
        match &self.state {
            State::Ready(session) => Some(session.as_ref()),
            _ => None,
        }
    }

    /// Whether the place its Session holds on a self-hosted server is
    /// wanted by another, or lost (ADR 0057): at rest, every Session holding
    /// one ends at once, a Thread's and each Subagent's alike.
    pub fn place_wanted(&self) -> bool {
        self.session().is_some_and(|session| session.wanted())
    }

    /// Whether its Session holds a place on a self-hosted server (ADR
    /// 0057): a Subagent's that does rests as a Thread's does, and ends.
    pub fn holds_place(&self) -> bool {
        self.session().is_some_and(|session| session.holds_place())
    }

    /// Whether its Session, at rest since `since`, has rested its span by
    /// `now`: `HELD_AT_REST` (ADR 0032), none once its place is wanted. The
    /// one rule each Session at rest ends by.
    pub fn rested(&self, since: Option<Instant>, now: Instant) -> bool {
        self.place_wanted() || since.is_some_and(|since| now.saturating_duration_since(since) >= HELD_AT_REST)
    }

    /// End it: a ready Session's place is given back as `why` says, one its
    /// start answered with since it was last polled too, and a start still
    /// under way is cancelled as a drop cancels it.
    pub fn end(mut self, why: GivenBack) {
        let _ = self.poll();
        if let State::Ready(session) = self.state {
            session.end(why);
        }
    }

    pub fn session_mut(&mut self) -> Option<&mut (dyn Session + 'static)> {
        match &mut self.state {
            State::Ready(session) => Some(session.as_mut()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A start shows what it waits on while it starts, and its owner
    /// giving it up, as Escape does, ends the wait.
    #[test]
    fn a_start_shows_its_wait_and_ends_it_when_given_up() {
        let (ended, end) = std::sync::mpsc::channel();
        let starting = SessionLifecycle::background(move |starting| {
            starting.wait(Some(WireWait::Place { ahead: 2 }));
            while !starting.cancelled().load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = ended.send(());
            Err(io::Error::other("The wait was cancelled."))
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while starting.waiting().is_none() {
            assert!(Instant::now() < deadline, "the wait never showed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(starting.waiting(), Some(WireWait::Place { ahead: 2 }));
        drop(starting);
        end.recv_timeout(Duration::from_secs(30)).expect("the wait ended");
    }

    /// A Session holding a place, noting why it was ended.
    struct Placed {
        events: std::sync::mpsc::Receiver<ferrite_core::SessionEvent>,
        ended: Arc<Mutex<Option<GivenBack>>>,
    }

    impl Session for Placed {
        fn events(&self) -> &std::sync::mpsc::Receiver<ferrite_core::SessionEvent> {
            &self.events
        }
        fn send(&mut self, _: &str) -> io::Result<()> {
            Ok(())
        }
        fn interrupt(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn respond_to_decision(&mut self, _: &str, _: ferrite_core::DecisionAnswer) -> io::Result<()> {
            Ok(())
        }
        fn end(self: Box<Self>, why: GivenBack) {
            *self.ended.lock().unwrap() = Some(why);
        }
    }

    /// A start that answered with its Session before its owner polled
    /// again ends that Session as its owner says, not as a drop would.
    #[test]
    fn a_start_answered_but_unpolled_ends_its_session_as_told() {
        let ended = Arc::new(Mutex::new(None));
        let (answer, answered) = std::sync::mpsc::channel();
        let session = Placed {
            events: std::sync::mpsc::channel().1,
            ended: Arc::clone(&ended),
        };
        answer.send(Ok(Box::new(session) as Box<dyn Session + Send>)).unwrap();
        let starting = SessionLifecycle {
            state: State::Starting(answered),
            starting: None,
        };
        starting.end(GivenBack::Parked);
        assert_eq!(*ended.lock().unwrap(), Some(GivenBack::Parked));
    }
}

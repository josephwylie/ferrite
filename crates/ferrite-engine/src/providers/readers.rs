//! The threads reading a provider's output, and how a freeze stops them
//! (`Session::freeze`): each at a line boundary of its pipe (`lines`), the
//! events sent meanwhile kept, in order, for whoever drains the Session.
//! Beside them, what every adapter's readers share: the CLI's stderr tail,
//! and the count of answers owed to the CLI from threads of their own.

use std::io;
use std::process::ChildStderr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use ferrite_core::doorbell::{self, SyncSender};

use super::lines::{Lines, Next, Parking};

/// How long a freeze waits for the readers to stop. One still going is
/// stuck in a write the CLI is not taking: that Session is ended, not
/// handed over.
const PARK_WITHIN: Duration = Duration::from_secs(5);

/// Enough stderr to explain a crash, bounded so a chatty CLI cannot grow
/// memory for the life of a Session.
const STDERR_TAIL_LINES: usize = 20;

/// The threads reading a CLI's stdout and its stderr. The stdout reader
/// answers itself once a freeze stops it, `None` once the CLI's output has
/// ended or the Session has gone.
pub(crate) struct Readers<R> {
    pub(crate) stdout: Reading<Option<R>>,
    pub(crate) stderr: Reading<Stderr>,
}

/// One reading thread: joined, it hands back what it holds.
pub(crate) struct Reading<T> {
    thread: JoinHandle<T>,
    parking: Arc<Parking>,
}

impl<T: Send + 'static> Reading<T> {
    /// Run `read` on a thread of its own, called `name` in crash reports,
    /// `parking` reset first, so a pipe it stopped is read again.
    pub(crate) fn start(
        name: &str,
        parking: Arc<Parking>,
        read: impl FnOnce() -> T + Send + 'static,
    ) -> Self {
        parking.resume();
        let thread = thread::Builder::new()
            .name(name.into())
            .spawn(read)
            .expect("a reader thread starts");
        Self { thread, parking }
    }
}

/// Stop a Session's readers for a freeze, as long as `carriable` says
/// nothing is in flight that only this process can deliver: before they
/// stop, and again after, since a tool call the reader took up before it
/// stopped may still be answering. The events sent until that second
/// answer, by a thread beside the readers too, come first on the
/// Session's new channel (`events`). Refused after they stopped, they
/// read again, through `start` with a sender on that channel, and the
/// Session runs on, as a refusal promises.
pub(crate) fn stop<R, V: Send + 'static>(
    readers: &mut Option<Readers<R>>,
    events: &mut Receiver<V>,
    capacity: usize,
    carriable: impl Fn() -> io::Result<()>,
    start: impl FnOnce(R, Stderr, SyncSender<V>) -> Readers<R>,
) -> io::Result<(R, Stderr)> {
    carriable()?;
    let stopping = readers.take().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "this Session's readers have ended")
    })?;
    let mut taken = Vec::new();
    let parked = stopping.park(events, &mut taken);
    let carried = carriable();
    taken.extend(events.try_iter());
    let (sender, refed) = refeed(taken, capacity);
    let stopped_on = std::mem::replace(events, refed);
    let (reader, stderr) = parked?;
    if let Err(refusal) = carried {
        *readers = Some(start(reader, stderr, sender.clone()));
        forward(stopped_on, sender);
        return Err(refusal);
    }
    Ok((reader, stderr))
}

/// Carry on to `to` what is still sent on `from`, the channel the readers
/// stopped on, by a thread beside them that holds a sender of its own (an
/// ACP CLI's usage poll): its event is the Session's still.
fn forward<V: Send + 'static>(from: Receiver<V>, to: SyncSender<V>) {
    let first = match from.try_recv() {
        Err(TryRecvError::Disconnected) => return,
        Err(TryRecvError::Empty) => None,
        Ok(event) => Some(event),
    };
    thread::spawn(move || {
        for event in first.into_iter().chain(from) {
            if to.send(event).is_err() {
                return;
            }
        }
    });
}

impl<R> Readers<R> {
    /// Stop both where they are, emptying `events` into `taken` meanwhile:
    /// a reader blocked on a full channel stops only once it has sent.
    /// Joined, they hand their state back. One not stopped in time is
    /// abandoned to the channel `taken` emptied, which nobody reads again,
    /// so the Session cannot go on (`TimedOut`).
    fn park<V>(self, events: &Receiver<V>, taken: &mut Vec<V>) -> io::Result<(R, Stderr)> {
        let parkings = [&self.stdout.parking, &self.stderr.parking];
        for parking in parkings {
            parking.ask();
        }
        let deadline = Instant::now() + PARK_WITHIN;
        loop {
            taken.extend(events.try_iter());
            if self.stdout.thread.is_finished() && self.stderr.thread.is_finished() {
                break;
            }
            if Instant::now() >= deadline {
                for parking in parkings {
                    parking.abandon();
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the CLI's output did not stop in time",
                ));
            }
            for parking in parkings {
                parking.nudge();
            }
            thread::sleep(Duration::from_millis(1));
        }
        taken.extend(events.try_iter());
        let panicked = |_| io::Error::other("a reader panicked");
        let stderr = self.stderr.thread.join().map_err(panicked)?;
        let reader = self.stdout.thread.join().map_err(panicked)?;
        let reader = reader
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "the CLI has closed"))?;
        Ok((reader, stderr))
    }
}

/// The events a freeze took off a Session's channel of `capacity`, first
/// on a new one; its sender for whoever sends after them.
fn refeed<V>(taken: Vec<V>, capacity: usize) -> (SyncSender<V>, Receiver<V>) {
    let (sender, events) = doorbell::sync_channel(capacity + taken.len());
    for event in taken {
        let _ = sender.send(event);
    }
    (sender, events)
}

/// A reader's side of a send: the receiver gone means the Session is.
pub(crate) struct Gone;

pub(crate) fn send<V>(sender: &SyncSender<V>, event: V) -> Result<(), Gone> {
    sender.send(event).map_err(|_| Gone)
}

/// The thread draining a CLI's stderr into its tail, and the part of a
/// line it had read when a freeze stopped it.
pub(crate) struct Stderr {
    lines: Lines<ChildStderr>,
    line: Vec<u8>,
    tail: Arc<Mutex<StderrTail>>,
}

impl Stderr {
    /// `unread` is read before the pipe: what a frozen drain had taken.
    pub(crate) fn new(
        pipe: ChildStderr,
        unread: Vec<u8>,
        tail: Arc<Mutex<StderrTail>>,
    ) -> io::Result<Self> {
        Ok(Self {
            lines: Lines::quiet(pipe, unread)?,
            line: Vec::new(),
            tail,
        })
    }

    pub(crate) fn start(self, name: &str) -> Reading<Stderr> {
        Reading::start(name, self.lines.parking(), move || self.run())
    }

    /// Read until the stream ends or a freeze stops it: either way the
    /// pipe comes back, for a hand-off to carry.
    fn run(mut self) -> Self {
        loop {
            match self.lines.next(&mut self.line) {
                Next::Line => {
                    let text = String::from_utf8_lossy(&self.line);
                    let mut tail = lock(&self.tail);
                    if tail.lines.len() == STDERR_TAIL_LINES {
                        tail.lines.remove(0);
                    }
                    tail.lines
                        .push(text.trim_end_matches(['\r', '\n']).to_owned());
                }
                Next::End => {
                    lock(&self.tail).finished = true;
                    return self;
                }
                Next::Parked => return self,
            }
        }
    }

    /// The pipe, and what was read from it and not yet made a line of.
    pub(crate) fn hand_over(self) -> (ChildStderr, Vec<u8>) {
        let unread = self.lines.unread(&self.line);
        (self.lines.into_pipe(), unread)
    }
}

/// The last of the CLI's stderr, and whether there is any more coming.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StderrTail {
    lines: Vec<String>,
    /// A thawed Session's stderr reader says so itself.
    #[serde(skip)]
    finished: bool,
}

/// The tail, once the drain has read to the end: it reaches EOF just after
/// the child exits, so a crash is not explained with its reason cut off.
/// Bounded, because a surviving grandchild can hold the inherited stderr
/// open indefinitely.
pub(crate) fn settled_stderr(tail: &Mutex<StderrTail>) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        let tail = lock(tail);
        if tail.finished || Instant::now() >= deadline {
            return tail.lines.clone();
        }
        drop(tail);
        thread::sleep(Duration::from_millis(5));
    }
}

/// The answers owed to the CLI from threads beside its reader: a Ferrite
/// tool's, worked out off the reader and written when done. A freeze
/// refuses while any is owed: written after the hand-over, it would land
/// on a pipe this Session no longer owns.
#[derive(Clone, Default)]
pub(crate) struct Owing(Arc<AtomicUsize>);

impl Owing {
    /// One answer owed, until the `Owed` is dropped: once it is written,
    /// or the work that would write it is.
    pub(crate) fn owe(&self) -> Owed {
        self.0.fetch_add(1, Ordering::SeqCst);
        Owed(Arc::clone(&self.0))
    }

    pub(crate) fn any(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }
}

/// One answer owed (`Owing::owe`).
pub(crate) struct Owed(Arc<AtomicUsize>);

impl Drop for Owed {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A panicking thread must not take the Session down with it: the data
/// behind this lock is a stderr tail, still usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

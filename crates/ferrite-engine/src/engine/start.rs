//! What a Thread starts from, new or reopened.

use super::*;

/// What a Thread starts from, before anything runs in it: a fresh Activity
/// at a new generation, and the queue and announcements its directory
/// keeps. Unlike a Thread it holds no Session, so a reopening makes it on
/// any thread (`Reopen::read`).
pub(super) struct Start {
    pub(super) generation: u64,
    pub(super) activity: Journaled,
    /// What it heard before it had its Thread's log, for that to say: where
    /// among all it applied, and what came of it.
    pub(super) owed: Vec<(usize, ActivityUpdate)>,
    pub(super) native_queue: queue::Queue,
    pub(super) announced: announced::Announced,
}

impl Start {
    /// A new Thread's, whose directory keeps nothing yet.
    pub(super) fn new(boot: Instant, store: &Store, thread: ThreadId, making: Receipt) -> Self {
        Self::with(
            Journaled::new(boot, store.activity_limits()),
            queue::Queue::new(queue_path(store, thread), making),
            announced::Announced::new(store, thread),
        )
    }

    /// What the directory of `thread` keeps, read from the disk.
    pub(super) fn read(boot: Instant, store: &Store, thread: ThreadId) -> Self {
        let mut start = Self::with(
            Journaled::new(boot, store.activity_limits()),
            queue::Queue::open(queue_path(store, thread)),
            announced::Announced::open(store, thread),
        );
        if let Some(notice) = start.native_queue.take_unreadable() {
            start.say(notice);
        }
        start
    }

    pub(super) fn with(activity: Journaled, native_queue: queue::Queue, announced: announced::Announced) -> Self {
        let generation = next_generation();
        let owed = Vec::new();
        let mut start = Self { generation, activity, owed, native_queue, announced };
        start.take(ActivityInput::connect(generation));
        start
    }

    /// Hear `input`, as `Thread::take` does.
    pub(super) fn take(&mut self, input: ActivityInput) {
        let applied = self.activity.apply_unlogged(input);
        self.owed.push((self.activity.applied.len() - 1, applied));
    }

    /// Have `log`, its Thread's, say what this heard.
    pub(super) fn settle(&mut self, log: &mut ThreadWriter) {
        for (at, applied) in self.owed.drain(..) {
            let told = &mut self.activity.applied[at];
            *told = log.log(told.input().clone(), &applied);
        }
    }

    /// Say `notice`, unless its Thread was told it already: what is still so
    /// at each reopening is said at the first.
    pub(super) fn say(&mut self, notice: String) {
        let rows = self.activity.view().main().rows();
        if !rows.iter().any(|row| row.notice() == Some(&notice)) {
            self.take(ActivityInput::Main {
                input: Input::Notice(notice),
                at: ferrite_core::clock::instant(),
            });
        }
    }
}

pub(super) fn queue_path(store: &Store, thread: ThreadId) -> PathBuf {
    store.dir().join(thread.to_string()).join("queue.json")
}

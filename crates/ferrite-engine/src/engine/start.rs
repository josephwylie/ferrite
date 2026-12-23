//! What a Thread starts from, new or reopened.

use super::*;

/// What a Thread starts from, before anything runs in it: its log and what
/// reads it, its Activity at a new generation, and the queue and
/// announcements its directory keeps. Unlike a Thread it holds no Session,
/// so a reopening makes it on any thread (`Reopen::read`).
pub(super) struct Start {
    pub(super) generation: u64,
    pub(super) activity: Journaled,
    pub(super) writer: ThreadWriter,
    pub(super) desk: Desk,
    pub(super) native_queue: queue::Queue,
    pub(super) announced: announced::Announced,
}

impl Start {
    /// A new Thread's, whose log says nothing yet and whose directory keeps
    /// nothing.
    pub(super) fn new(
        boot: Instant,
        store: &Store,
        thread: ThreadId,
        writer: ThreadWriter,
        making: Receipt,
    ) -> Self {
        let mut start = Self {
            generation: next_generation(),
            activity: Journaled::new(Reader::starting(writer.end()), boot),
            desk: Desk::new(store.log_pages(thread, &writer)),
            writer,
            native_queue: queue::Queue::new(queue_path(store, thread), making),
            announced: announced::Announced::new(store, thread),
        };
        start.take(ActivityInput::connect(start.generation));
        start
    }

    /// Hear `input`, as `Thread::take` does.
    pub(super) fn take(&mut self, input: ActivityInput) {
        self.activity.hear(input, &mut self.writer);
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

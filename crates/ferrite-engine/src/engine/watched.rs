//! The Threads windows watch: what each is told of the history it lacks, and
//! what is let go of once nobody watches.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::{mpsc, Mutex, PoisonError};

use ferrite_core::activity::Live;
use ferrite_core::protocol::WireOpening;
use ferrite_core::search::{Needle, Occurrences};
use ferrite_core::thread_log::page::{Page, Place, Question};
use ferrite_core::transcript::BlockId;

use super::*;
use crate::connection::Owed;
use crate::store::{LogPages, Unread};

/// How long a Thread read back from its log is held before it may be let
/// go again, so a Thread read often reads its log at most once a minute. A
/// revive counts as a read back: the window that revived a Thread watches
/// it next, and finds it still held.
pub(super) const HOLD_AT_LEAST: Duration = Duration::from_secs(60);

/// How many pages are searched at once.
const SEARCHERS: usize = 4;

/// Every row that says `needle` on the pages `before` gives, newest first: each
/// the one that ends where the last one it gave starts.
pub(crate) fn occurrences(
    mut before: impl FnMut(Option<Place>) -> Result<Option<Page>, String>,
    needle: &Needle,
) -> Result<Occurrences, String> {
    let (page, pages) = mpsc::sync_channel::<Page>(SEARCHERS);
    let pages = Mutex::new(pages);
    // By name: a page is read of the log as it is by then, and may start
    // earlier than the one before it ended.
    let rows = Mutex::new(BTreeMap::new());
    let search = || loop {
        let next = pages.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(page) = next else { return };
        let said = page.rows().0.into_iter().map(|row| (row.id, needle.count(&row)));
        let said: Vec<_> = said.filter(|(_, times)| *times > 0).collect();
        rows.lock().unwrap_or_else(PoisonError::into_inner).extend(said);
    };
    let read = std::thread::scope(|scope| {
        (0..SEARCHERS).for_each(|_| drop(scope.spawn(search)));
        let (mut read, mut start) = (None, None);
        // Goes at the end, and the searchers with it.
        let page = page;
        while let Some(next) = before(start)? {
            start = Some(next.span().start);
            read.get_or_insert(next.span().read);
            page.send(next).map_err(|_| "it could not be searched")?;
        }
        Ok::<_, String>(read)
    })?;
    let rows = rows.into_inner().unwrap_or_else(PoisonError::into_inner);
    Ok(Occurrences { read: read.unwrap_or(Place::at(0)), rows: rows.into_iter().collect() })
}

impl Engine {
    /// Have what opens `thread` made for a window that has nothing of it, off
    /// the pump: Main's newest page, who its Subagents are, and what runs. All
    /// that was published so far is in it, and its inputs go on after the `seq`
    /// this gives.
    pub fn open_for_window(&mut self, thread: ThreadId, owed: Owed) -> Option<u64> {
        // Its watcher holds it from here, before the Server next says so.
        if let Some(watched) = &mut self.watched {
            watched.insert(thread);
        }
        self.hold(thread);
        let state = self.threads.get_mut(&thread)?;
        if !state.activity.may_tell() {
            let _ = state.activity.unsaved.as_ref().map(Receipt::wait);
            state.activity.may_tell();
        }
        self.publish();
        let seq = self.published.get(&thread).map_or(0, |published| published.seq);
        let state = self.threads.get(&thread)?;
        let live = state.activity.live(state.writer.end());
        let boot = self.boot;
        drop(state.desk.ask(move |pages| {
            if owed.is_wanted() {
                owed.say(opening(pages, thread, seq, live, boot));
            }
        }));
        Some(seq)
    }

    /// Have what a window asks of the log of `thread` read, off the pump.
    pub fn answer_window(&self, thread: ThreadId, question: Question, owed: Owed) {
        let Some(state) = self.threads.get(&thread) else {
            return;
        };
        let end = state.writer.end();
        drop(state.desk.ask(move |pages| {
            if owed.is_wanted() {
                owed.say(answer(pages, thread, &question, end));
            }
        }));
    }

    /// Have the rows of `subject` that `names` spans read, off the pump. `told`
    /// makes the answer of the page they are on, or of why there is none.
    pub fn read_rows<T: Send + 'static>(
        &self,
        thread: ThreadId,
        subject: Subject,
        names: RangeInclusive<BlockId>,
        told: impl FnOnce(Result<Page, String>) -> T + Send + 'static,
    ) -> Receiver<T> {
        let Some(state) = self.threads.get(&thread) else {
            let (answer, answered) = ferrite_core::doorbell::channel();
            let _ = answer.send(told(Err("the thread is not open".into())));
            return answered;
        };
        let end = state.writer.end();
        state.desk.ask(move |pages| {
            told(match pages.rows_of(&subject, &names, end) {
                Ok(Some(page)) => Ok(page),
                Ok(None) => Err("its history no longer has it".into()),
                Err(why) => Err(why.to_string()),
            })
        })
    }

    /// Have every row of `subject` that says `needle` found for `window`, off
    /// the pump. `told` makes the answer, as that of `read_rows`. A later search
    /// of the same history takes the place of this one, which has no rows then,
    /// or no answer.
    pub fn find_within<T: Send + 'static>(
        &mut self,
        window: WindowId,
        thread: ThreadId,
        subject: Subject,
        needle: Needle,
        told: impl FnOnce(Result<Occurrences, String>) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (answer, answered) = ferrite_core::doorbell::channel();
        match self.threads.get(&thread) {
            Some(state) => {
                let (desk, end) = (state.desk.clone(), state.writer.end());
                self.finds.ask(window, (thread, subject.clone()), move |wanted| {
                    // Between what windows ask of the log.
                    let page = |before| {
                        if !wanted.is_so() {
                            return Err("another search took its place".into());
                        }
                        let subject = subject.clone();
                        let page = desk.ask(move |pages| pages.page_before(&subject, before, end)).recv();
                        page.map_err(|_| "its history was closed")?.map_err(|why| why.to_string())
                    };
                    drop(answer.send(told(occurrences(page, &needle))));
                });
            }
            None => drop(answer.send(told(Err("the thread is not open".into())))),
        }
        answered
    }

    /// What a Server's windows watch now. A Thread newly watched is held
    /// again; one nobody watches may be let go (`let_go_unused`).
    pub fn set_watched(&mut self, watched: BTreeSet<ThreadId>) {
        for &thread in &watched {
            self.hold(thread);
        }
        self.watched = Some(watched);
    }

    /// Have the index beside each log keep up with it, and let go of what was
    /// read of each log once nothing asks for it: it is read again when
    /// something does. One whose Thread works asks again and again, and goes on
    /// from what it has: that stays until it rests. And of the Activity of each
    /// Thread with no Session that no window watches, once at rest and its
    /// digest says so: that is all anyone reads of it until it is used
    /// (`hold`). Only while a Server says what its windows watch
    /// (`set_watched`).
    pub(super) fn let_go_unused(&mut self) {
        let Some(watched) = &self.watched else {
            return;
        };
        let now = ferrite_core::clock::instant();
        for (id, thread) in self.threads.walk_mut() {
            if let Some(written) = thread.writer.on_disk() {
                thread.desk.keep_up(written);
            }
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
                thread.held = false;
                thread.state_changed = true;
            }
        }
    }
}

/// What opens `thread` for a window: all that its inputs to `seq` left it at,
/// which is `live` beside its log.
pub(crate) fn opening(
    pages: &mut LogPages,
    thread: ThreadId,
    seq: u64,
    live: Live,
    boot: Instant,
) -> ServerMessage {
    match pages.opening(Some(live)) {
        Ok(opening) => {
            let opening = Box::new(WireOpening::of(opening, boot));
            ServerMessage::Opening { thread, seq, opening }
        }
        Err(why) => unread(thread, None, why),
    }
}

/// What a window asked of the log of `thread`, which ended at `end` then.
pub(crate) fn answer(
    pages: &mut LogPages,
    thread: ThreadId,
    question: &Question,
    end: Place,
) -> ServerMessage {
    match pages.answer(question, end) {
        Ok(answer) => ServerMessage::Answer { thread, answer: Box::new(answer) },
        Err(why) => unread(thread, Some(question.number()), why),
    }
}

/// Why a window is not told what it waits for. One that only came too late is
/// asked for again.
fn unread(thread: ThreadId, number: Option<u64>, why: Unread) -> ServerMessage {
    let error = match why {
        Unread::Passed => None,
        why => {
            ferrite_core::log!("thread {thread}: its history could not be read: {why}");
            Some(why.to_string())
        }
    };
    ServerMessage::Unread { thread, number, error }
}

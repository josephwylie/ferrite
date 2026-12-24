//! A Thread's Activity and what its windows are still to be told of it.

use std::sync::mpsc::TryRecvError;

use ferrite_core::activity::ActivityRuntime;
use ferrite_core::protocol::{instant_at, ms_since};
use ferrite_core::thread_log::page::{Answer, Place};
use ferrite_core::transcript::Block;

use super::*;
use crate::store::{NextLine, Unread};

/// How long a log that could not be read is left alone.
const UNREAD_FOR: Duration = Duration::from_secs(5);

/// A Thread's Activity, which holds the newest page of its log, and every
/// input it heard since the Engine last published: what its clients' mirrors
/// apply, in the same order. Each input's instant is put on the millisecond
/// grid of the Engine's boot, the precision the wire carries, so a mirror
/// applies exactly it.
pub(super) struct Journaled {
    reader: Reader,
    boot: Instant,
    pub(super) applied: Vec<Heard>,
    /// The Activity was replaced since the last publish: mirrors start over.
    pub(super) reset: bool,
    /// What must be on disk before any of `applied` is told.
    pub(super) unsaved: Option<Receipt>,
    /// Which of `applied` never was, should `unsaved` be refused.
    refusable: Option<Place>,
    /// The answer on its way to what `reader` asked.
    answer: Option<Receiver<Result<Answer, Unread>>>,
    /// Its log could not be read: when to ask again.
    ask_at: Option<Instant>,
    /// Where the history the last window was given ends (`Engine::history`).
    pub(super) told_from: Place,
}

impl Journaled {
    /// `reader`, of which nobody was told anything: whoever holds what it was
    /// before starts over.
    pub(super) fn new(reader: Reader, boot: Instant) -> Self {
        Self {
            reader,
            boot,
            applied: Vec::new(),
            reset: true,
            unsaved: None,
            refusable: None,
            answer: None,
            ask_at: None,
            told_from: Place::at(0),
        }
    }

    /// Tell nothing more until `saved` is over: a power cut must not take
    /// back what a window was told.
    pub(super) fn tell_after(&mut self, saved: Receipt) {
        self.unsaved = Some(saved);
    }

    /// Whether what it applied may be told by now.
    pub(super) fn may_tell(&mut self) -> bool {
        if let Some(saved) = self.unsaved.as_ref().and_then(Receipt::poll) {
            self.unsaved = None;
            if let Some(refused) = self.refusable.take().filter(|_| saved.is_err()) {
                self.applied.retain(|heard| heard.place() != Some(refused));
                self.reader.take_back();
            }
        }
        self.unsaved.is_none()
    }

    /// Hear `input` as it happens: `log`, its Thread's, says so.
    pub(super) fn hear(&mut self, input: ActivityInput, log: &mut ThreadWriter) -> ActivityUpdate {
        self.hear_as(input, log.next_line())
    }

    /// Hear `prompt`, which is the one held under `id`: an agent has it.
    pub(super) fn hear_sent(&mut self, id: &str, prompt: ActivityInput, log: &mut ThreadWriter) -> ActivityUpdate {
        self.hear_as(prompt, log.next_line().sends(id))
    }

    fn hear_as(&mut self, mut input: ActivityInput, line: NextLine) -> ActivityUpdate {
        if let ActivityInput::Main { at, .. }
        | ActivityInput::Observe { at, .. }
        | ActivityInput::Connect { at, .. }
        | ActivityInput::Disconnect { at }
        | ActivityInput::Answered { at, .. } = &mut input
        {
            *at = instant_at(ms_since(*at, self.boot), self.boot);
        }
        let end = line.place();
        let logged = |input, applied: &ActivityUpdate| line.log(input, applied);
        let (heard, update) = self.reader.happen(input, end, logged);
        self.tell(heard);
        update
    }

    /// Hear a change its log was handed, which the disk may refuse: `saved`
    /// says. Refused, nobody is told of it, and its row goes.
    pub(super) fn hear_committed(&mut self, heard: Heard, saved: Receipt) {
        self.reader.hear(heard.clone());
        self.refusable = heard.place();
        self.tell(heard);
        self.tell_after(saved);
    }

    /// Have its clients hear `heard`.
    pub(super) fn tell(&mut self, heard: Heard) {
        self.applied.push(heard);
    }

    /// Have the colours code got since last asked. Each mirror colours its
    /// own.
    pub(super) fn colour(&mut self) -> ActivityUpdate {
        self.reader.colour()
    }

    /// `Reader::set_watching` and `Reader::set_delegating`. Answers whether
    /// that moved.
    pub(super) fn set_server_holds(
        &mut self,
        watching: ferrite_core::pull_request::Watching,
        delegating: ferrite_core::delegate::Delegating,
    ) -> bool {
        self.reader.set_watching(watching) | self.reader.set_delegating(delegating)
    }

    /// `ThreadView::last_rows`.
    pub(super) fn last_rows(&self, enough: impl Fn(&[Block]) -> bool) -> Option<&[Block]> {
        let rows = self.view().main().transcript().blocks();
        (enough(rows) || self.reader.starts_the_log(&Subject::Main)).then_some(rows)
    }

    #[cfg(test)]
    pub(super) fn reader(&self) -> &Reader {
        &self.reader
    }

    pub(super) fn view(&self) -> ActivityView<'_> {
        self.reader.view()
    }

    /// What it is beside its log.
    pub(super) fn runtime(&self) -> ActivityRuntime {
        self.reader.runtime()
    }

    /// Whether what it lacks is being read, or is to be.
    pub(super) fn is_lacking(&self) -> bool {
        self.reader.is_lacking() && self.ask_at.is_none()
    }

    /// Have what it lacks of its log, which ends at `end`, read by `desk`,
    /// and take what was read.
    pub(super) fn read_on(&mut self, desk: &Desk, end: Place) {
        // What the disk refused by now is no part of it.
        self.may_tell();
        if let Some(answer) = &self.answer {
            let read = match answer.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(read) => read.map_err(|error| error.to_string()),
                Err(TryRecvError::Disconnected) => Err("its read stopped".into()),
            };
            self.answer = None;
            match read {
                Ok(answer) => drop(self.reader.take(answer)),
                Err(why) => {
                    ferrite_core::log!("what a Thread lacks of its log could not be read: {why}");
                    self.reader.unanswered();
                    self.ask_at = Some(ferrite_core::clock::instant() + UNREAD_FOR);
                }
            }
        }
        let waits = |at: Instant| ferrite_core::clock::instant() < at;
        if self.ask_at.is_some_and(waits) {
            return;
        }
        self.ask_at = None;
        if let Some(question) = self.reader.ask() {
            self.answer = Some(desk.ask(move |pages| pages.answer(&question, end)));
        }
    }

    /// Be `reader`, of a conversation that starts over: mirrors do too.
    pub(super) fn replace(&mut self, reader: Reader) {
        let (told_from, unsaved) = (self.told_from, self.unsaved.take());
        *self = Self { told_from, unsaved, ..Self::new(reader, self.boot) };
    }

    /// Be `reader`, which says what this did, or nothing of it: no mirror is
    /// told.
    pub(super) fn be(&mut self, reader: Reader) {
        self.replace(reader);
        self.reset = false;
    }
}

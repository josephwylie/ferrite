//! One Thread's open log. What its owner hands over waits in memory
//! (`Pending`), in the order it was handed over, and that is all the
//! owner's thread touches. The file (`Disk`) belongs to whichever thread
//! writes: the log's lane, or a quit, a panic, an import. Each takes the
//! file first and the oldest waiting entry second, so what is written is in
//! hand-over order whoever writes it, and none holds the file for a sync.
//! A line waits (`Waiting`) until it is in the file, so whoever reads the log
//! has all of it without asking the disk to write.

use super::documents::Document;
use super::lanes::{caught, BEHIND};
use super::open::{self, Open};
use super::receipt::{wait_all, Receipt, Settles};
use super::waiting::{Entry, Line, Next, Settled, Unwritten, Waiting};
use super::worker::lock;
use super::{Shared, Store, SyncLevel, Tail, OPEN_MARKER, OPEN_STATE_MARKER};
use ferrite_core::activity::{ActivityInput, ActivityUpdate};
use ferrite_core::disk::{once_let_go, pump};
use ferrite_core::thread_log::heard::{self, Heard};
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::{handover_notice, Facts, Handed, LogRecord, Record, Summary};
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime};

/// How long a panicking thread waits for another that is writing a log.
const RESCUE_WAIT: Duration = Duration::from_secs(2);

pub(super) struct Log {
    path: PathBuf,
    shared: Arc<Shared>,
    pending: Mutex<Pending>,
    /// `None` until a new Thread's log is made, and once a log is closed.
    disk: Mutex<Option<Disk>>,
    /// A thread is syncing it (`sync`).
    syncing: Arc<AtomicBool>,
}

/// What was handed over and is not on disk yet, and what the owner reads of
/// its log without asking the disk.
struct Pending {
    waiting: Waiting,
    /// Records accepted so far: whether a log has grown.
    accepted: u64,
    /// When the oldest record its lane was not told of was accepted.
    since: Option<Instant>,
    /// How many hold it to write: at none it is let go of, and followed
    /// until it is all on disk.
    owners: usize,
    flush_interval: Duration,
    /// How much may wait before the owner is `behind`.
    unwritten_limit: usize,
    facts: Known,
    /// Its file is open, or a change of a parked Thread queued its opening
    /// (`claim_opening`).
    opens: bool,
    /// A prompt was accepted since it is followed.
    prompted: bool,
    /// How many Subagents the Thread's Activity knows, for the next mark.
    subagents: Option<usize>,
    /// When the Thread was last written to (`ThreadWriter::written`).
    written: SystemTime,
    /// Why the last write failed, and the last sync, until one succeeds.
    unwritable: Option<String>,
    unsyncable: Option<String>,
    /// Why nothing more is ever written: the log was never made, or its
    /// Thread was deleted.
    closed: Option<String>,
}

type Amendment = Box<dyn FnOnce(&mut Facts) + Send>;

/// The Thread's facts, as far as anyone has read them.
enum Known {
    /// What was asked of them already is made of them once they are read.
    Unread(Vec<(Amendment, Settles)>),
    Read(Document<Facts>),
}

/// One Thread's log file.
pub(super) struct Disk {
    /// To append to, and to sync through while no sync has it. Both are
    /// open from their first use until they rest (`rests`).
    file: Option<Open>,
    synced_through: Option<Open>,
    /// When a write or a sync last ended.
    used: Instant,
    linger: Duration,
    /// A test has it opened for reading, so that every write fails.
    #[cfg(any(test, feature = "test-support"))]
    stuck: bool,
    /// How much of the lines that wait first a write that failed left in the
    /// log: the next goes on after it.
    landed: usize,
    full_sync_interval: Duration,
    fully_synced: Instant,
    path: PathBuf,
    /// The Thread's facts as this log now has them: what every mark
    /// restates.
    pub(super) facts: Facts,
    pub(super) len: u64,
    /// Where the lines the below knows of end: at `len` between writes.
    followed: u64,
    written: SystemTime,
    /// Where the newest mark starts, and how long it is.
    last_mark: Option<u64>,
    mark_len: usize,
    /// The subagents it says there are. More may be counted while it is
    /// written.
    mark_subagents: Option<u64>,
    /// Why nothing more may be appended: a failed commit could not be taken
    /// back off the log. Reopening the Thread repairs it.
    broken: Option<String>,
    /// The parked row's counts as of every record written; `None` while
    /// unknown (a log whose last mark predates them).
    pub(super) summary: Option<Summary>,
    mark_spacing: u64,
    /// How much of the log is synced behind a barrier, and through the
    /// drive's cache.
    synced: u64,
    full_synced: u64,
    /// Its owner let it go, or waits for all of it: it ends in a mark and a
    /// full sync.
    released: bool,
    finishing: Vec<Settles>,
    /// Who waits for a sync to cover the log this far.
    saving: Vec<(u64, Settles)>,
    /// The open marker a park removes, and the store's open-state marker.
    unmark: Option<(PathBuf, PathBuf)>,
    #[cfg(any(test, feature = "test-support"))]
    shared: Arc<Shared>,
}

/// Hands one Thread's records to its log. Nothing it does waits for the
/// disk but `write_now` and `write_fully`.
pub struct ThreadWriter {
    pub(super) log: Arc<Log>,
}

impl ThreadWriter {
    /// The log's next line. Nothing moves where it will stand while this is
    /// held.
    pub fn next_line(&mut self) -> NextLine<'_> {
        let pending = lock(&self.log.pending);
        NextLine { log: &self.log, pending, sent: None }
    }

    /// Where the next line will stand, and so where the log ends now.
    pub fn end(&self) -> Place {
        self.log.end()
    }

    /// Where what is on the disk of the log ends, once its file is there.
    pub(crate) fn on_disk(&self) -> Option<Place> {
        lock(&self.log.pending).waiting.written()
    }

    /// Accept one Session event, converted to the persisted schema, and
    /// answer where its line stands. `duration` is the wall clock a settled
    /// tool call took, where the caller measured one.
    pub fn record_event(
        &mut self,
        event: &SessionEvent,
        duration: Option<Duration>,
    ) -> Option<Place> {
        self.log.accept(Record::from_event(event, duration)?)
    }

    /// Accept what no Session said, as `record_event` does.
    pub fn record_input(&mut self, input: &Input) -> Option<Place> {
        self.log.accept(LogRecord::of(input, None)?.into())
    }

    /// Tell the log how many subagents the Thread's Activity knows, for the
    /// next mark: what a parked row shows without replaying the log.
    pub fn note_subagents(&mut self, count: usize) {
        lock(&self.log.pending).subagents = Some(count);
    }

    /// Accept one line the operator sent.
    pub fn record_prompt(&mut self, text: &str) -> Option<Place> {
        self.record_input(&Input::Prompt(text.into()))
    }

    /// Hold a prompt the operator sent, in place of the held ones `replaces`
    /// names, for `to` if it goes there at once. The receipt is settled once
    /// a power cut cannot lose it: no agent is handed it, and no window told
    /// it is taken, before that.
    pub fn hold_prompt(
        &mut self,
        id: &str,
        text: &str,
        replaces: Vec<String>,
        to: Option<Handed>,
    ) -> io::Result<Receipt> {
        self.log.commit(
            Record::PromptHeld {
                id: id.into(),
                text: text.into(),
                replaces,
                to,
            },
            Settled::Synced,
        )
    }

    /// Say that the prompt held under `id` goes to `to`: it is handed over
    /// once the receipt is settled, so no crash finds an agent with a prompt
    /// its log calls unread by any.
    pub fn hand_prompt(&mut self, id: &str, to: Handed) -> io::Result<Receipt> {
        self.log.commit(Record::PromptHanded { id: id.into(), to }, Settled::Synced)
    }

    /// Accept that an agent has the prompt held under `id`: it is history,
    /// and held no longer.
    #[cfg(test)]
    pub fn record_sent(&mut self, id: &str, text: &str) -> Option<Place> {
        self.log.accept(Record::Prompt {
            text: text.into(),
            id: Some(id.into()),
        })
    }

    /// Accept that the held prompts `ids` go to no agent, and that `from` may
    /// have them queued all the same. Nobody waits for it: lost, they come
    /// back to the Composer once more, and it is ahead of whatever the
    /// operator sends next.
    pub fn let_go_prompts(&mut self, ids: Vec<String>, from: Option<Handed>) {
        self.log.accept(Record::PromptsLetGo { ids, from });
    }

    /// Accept when the prompt just recorded was sent (`7:31 pm`), and the id
    /// it was sent under when its provider took one.
    pub fn record_prompt_observation(
        &mut self,
        sent_at: &str,
        prompt_id: Option<&str>,
    ) -> Option<Place> {
        self.record_input(&Input::PromptObservation {
            sent_at: sent_at.into(),
            prompt_id: prompt_id.map(str::to_string),
        })
    }

    /// Settled once all that was accepted is synced with a mark after it. A
    /// rewind waits for this, so that no reopen starts from a turn it
    /// dropped.
    pub fn ended(&mut self) -> Receipt {
        let (told, receipt) = Settles::pending();
        self.log.hand(Entry::Finish(told));
        receipt
    }

    pub fn record_resume_at(&mut self, point: &super::ResumePoint) -> io::Result<Receipt> {
        self.log.commit(point.record(), Settled::Written)
    }

    /// Record a provider switch after the first prompt the old way: a
    /// handover carrying no facts.
    #[cfg(test)]
    pub fn record_handover(
        &mut self,
        from: ferrite_core::provider::Provider,
        to: ferrite_core::provider::Provider,
        model: Option<String>,
    ) -> Option<Place> {
        self.log.accept(Record::Handover {
            from,
            to,
            model,
            facts: None,
        })
    }

    pub fn facts(&self) -> Facts {
        self.log.facts().expect("read before it is appended to")
    }

    /// Change the Thread's facts by `change` and hand over the result. The
    /// receipt of the change the facts now rest on, if they changed.
    pub fn amend(
        &mut self,
        change: impl FnOnce(&mut Facts) + Send + 'static,
    ) -> io::Result<Option<Receipt>> {
        self.log.amend(change)
    }

    /// Commit a provider switch: one line, carrying the facts it switches
    /// to, so the switch and its facts land together or not at all. Answers
    /// the Handover the next prompt owes, with `exchanges` read before it,
    /// and what the Thread hears of it once it is saved: its line says it.
    pub(crate) fn commit_handover(
        &mut self,
        provider: ferrite_core::provider::Provider,
        model: Option<String>,
        exchanges: Vec<(String, String)>,
    ) -> io::Result<(super::Handover, Heard, Receipt)> {
        let mut facts = self.facts();
        let from = facts.provider;
        facts.provider = provider;
        facts.model = model.clone();
        facts.effort = None;
        facts.pin = None;
        let notice = handover_notice(provider, model.as_deref());
        let record = Record::Handover {
            from,
            to: provider,
            model,
            facts: Some(facts.clone()),
        };
        let (place, receipt) = self.log.restate(facts, record)?;
        let handover = super::Handover {
            from,
            exchanges,
            delivered: false,
        };
        let input = ActivityInput::Main {
            input: Input::Notice(notice),
            at: ferrite_core::clock::instant(),
        };
        Ok((handover, Heard::new(place, input), receipt))
    }

    /// The change its facts rest on that is not on disk yet: no agent starts
    /// before it is.
    pub(crate) fn unsaved(&self) -> Option<Receipt> {
        lock(&self.log.pending).facts.read()?.unsaved().cloned()
    }

    /// Why the disk refused a change of the Thread's facts, if it did since
    /// this was last asked: `facts` says what they are now.
    pub fn withdrawn(&mut self) -> Option<String> {
        lock(&self.log.pending).facts.read()?.settle()
    }

    /// Have everything accepted written now, not at the next boundary.
    pub fn flush(&mut self) {
        self.log.wake();
    }

    /// The log, for whoever reads it while this writes it.
    pub(super) fn follow(&self) -> Weak<Log> {
        Arc::downgrade(&self.log)
    }

    /// Everything accepted, written by this thread, which waits for it.
    pub fn write_now(&mut self) -> io::Result<()> {
        self.log.write()
    }

    /// Everything accepted, written and synced through the drive's own cache
    /// by this thread, ending in a mark.
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_fully(&mut self) -> io::Result<()> {
        self.log.write_fully()
    }

    /// Where the log ends once all that was accepted so far is written, for
    /// a thread that waits for it to read the log up to there.
    pub(super) fn boundary(&mut self) -> mpsc::Receiver<io::Result<u64>> {
        let (through, reader) = mpsc::channel();
        self.log.hand(Entry::Boundary(through));
        reader
    }

    /// How many records the log has accepted: whether it has grown.
    pub fn accepted(&self) -> u64 {
        lock(&self.log.pending).accepted
    }

    /// Why the disk does not take this log, until it does: its owner holds
    /// the Session's events meanwhile, so nothing more is accepted than the
    /// disk can keep.
    pub fn failure(&self) -> Option<String> {
        let pending = lock(&self.log.pending);
        pending
            .closed
            .as_ref()
            .or(pending.unwritable.as_ref())
            .or(pending.unsyncable.as_ref())
            .cloned()
    }

    /// Whether so much waits for the disk that no more should be accepted.
    pub fn behind(&self) -> bool {
        lock(&self.log.pending).behind()
    }

    /// When the Thread was last written to, marks and amendments aside:
    /// the log's modification time (`Store::last_used`), known without
    /// asking the disk, which on Windows waits for a running sync.
    pub fn written(&self) -> SystemTime {
        lock(&self.log.pending).written
    }

    /// Fixtures only: the log was last written at `at`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_written(&self, at: SystemTime) {
        lock(&self.log.pending).written = at;
        let _ = self.log.with_disk(|disk| disk.written = at);
    }

    /// The Thread is parked: its open marker goes, and its log ends in a
    /// mark and a sync through the drive's cache. What fails is retried, and
    /// a revive waits for it (`Store::settle`).
    pub fn park(self) {
        self.log.release(true);
    }

    /// Done with the log, its Thread still parked: it ends in a mark and a
    /// sync through the drive's cache.
    pub fn close(self) {
        self.log.release(false);
    }

    /// The file, for tests that reach past the writer's interface.
    #[cfg(test)]
    pub(super) fn disk<R>(&self, read: impl FnOnce(&mut Disk) -> R) -> R {
        read(lock(&self.log.disk).as_mut().expect("the log is open"))
    }

    /// Its open file goes bad for good, as one on a share that went away: the
    /// log takes writes through another.
    #[cfg(test)]
    pub(super) fn lose_file(&self) {
        self.disk(|disk| disk.file = Some(File::open(&disk.path).unwrap().into()));
    }

    /// Make every later write fail, for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn break_writes(&self) {
        self.stick(true);
    }

    /// Have its disk take no more, or take all again.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn stick(&self, stuck: bool) {
        let mut disk = lock(&self.log.disk);
        let disk = disk.as_mut().expect("the log is open");
        (disk.file, disk.stuck) = (None, stuck);
    }
}

/// Where a log's next line will stand, for that line to be written there
/// (`ThreadWriter::next_line`).
pub struct NextLine<'a> {
    log: &'a Arc<Log>,
    pending: MutexGuard<'a, Pending>,
    /// The held prompt that the prompt it logs is.
    sent: Option<&'a str>,
}

impl<'a> NextLine<'a> {
    /// What it logs is that an agent has the prompt held under `id`: it is
    /// history, and held no longer.
    pub fn sends(self, id: &'a str) -> Self {
        Self { sent: Some(id), ..self }
    }

    pub fn place(&self) -> Place {
        self.pending.end()
    }

    /// Log what a Thread heard: `input`, and what its Activity made of it
    /// (`applied`). Answers what a `Reader` hears.
    pub fn log(mut self, input: ActivityInput, applied: &ActivityUpdate) -> Heard {
        let (mut place, mut due) = (None, false);
        for line in heard::lines(&input, applied) {
            let mut record = line.into();
            if let Record::Prompt { id, .. } = &mut record {
                *id = self.sent.map(str::to_owned);
            }
            place = Some(self.pending.end());
            due |= self.pending.accept(record);
        }
        drop(self.pending);
        if due {
            self.log.wake();
        }
        Heard::new(place, input)
    }
}

impl Drop for ThreadWriter {
    /// Its log is followed until all that was accepted is written and
    /// synced.
    fn drop(&mut self) {
        lock(&self.log.pending).owners -= 1;
        self.log.wake();
        self.log.shared.worker().hold(&self.log);
    }
}

impl Log {
    /// A log whose file is opened later (`open`). `facts` where they are
    /// known already.
    pub(super) fn unopened(store: &Store, path: PathBuf, facts: Option<Facts>) -> Arc<Self> {
        Arc::new(Self {
            path,
            shared: store.shared.clone(),
            pending: Mutex::new(Pending {
                waiting: Waiting::default(),
                accepted: 0,
                since: None,
                owners: 0,
                flush_interval: store.flush_interval,
                unwritten_limit: store.unwritten_limit,
                facts: match facts {
                    Some(facts) => Known::Read(Document::new(facts)),
                    None => Known::Unread(Vec::new()),
                },
                opens: false,
                prompted: false,
                subagents: None,
                written: SystemTime::now(),
                unwritable: None,
                unsyncable: None,
                closed: None,
            }),
            disk: Mutex::new(None),
            syncing: Arc::default(),
        })
    }

    /// Its file will be new, with a header before what is handed over from now
    /// on.
    pub(super) fn begins(&self) {
        lock(&self.pending).waiting.opens_at(Place::FIRST.offset());
    }

    pub(super) fn end(&self) -> Place {
        lock(&self.pending).end()
    }

    /// What of the log is not in its file yet.
    pub(super) fn unwritten(&self) -> Unwritten {
        let pending = lock(&self.pending);
        let unmade = !pending.opens && pending.waiting.end().is_some();
        Unwritten { unmade, ..pending.waiting.unwritten() }
    }

    /// Open its file by `open`, unless it is open and sound: whoever comes
    /// second waits for the first. Failed, the log is closed.
    pub(super) fn open_once<E: From<io::Error> + ToString>(
        self: &Arc<Self>,
        store: &Store,
        open: impl FnOnce() -> Result<Tail, E>,
    ) -> Result<(), E> {
        let mut disk = self.disk();
        if let Some(why) = self.closed() {
            return Err(io::Error::other(why).into());
        }
        if disk.as_ref().is_some_and(|disk| disk.broken.is_none()) {
            return Ok(());
        }
        let opened = open().map(|tail| self.place(&mut disk, store, tail));
        drop(disk);
        match opened {
            Ok(()) => self.wake(),
            Err(error) => {
                self.close(&error.to_string());
                return Err(error);
            }
        }
        Ok(())
    }

    pub(super) fn open(&self, store: &Store, tail: Tail) {
        self.place(&mut self.disk(), store, tail);
    }

    fn place(&self, disk: &mut Option<Disk>, store: &Store, tail: Tail) {
        {
            let mut pending = lock(&self.pending);
            if pending.accepted == 0 {
                pending.written = tail.written;
            }
            // What a log that broke still held goes into the repaired one.
            pending.waiting.opens_at(tail.len - tail.header + Place::FIRST.offset());
            pending.know(tail.facts.clone());
            pending.opens = true;
        }
        *disk = Some(Disk {
            file: None,
            synced_through: None,
            used: Instant::now(),
            linger: store.linger,
            #[cfg(any(test, feature = "test-support"))]
            stuck: false,
            landed: 0,
            full_sync_interval: store.full_sync_interval,
            fully_synced: Instant::now(),
            path: self.path.clone(),
            facts: tail.facts,
            len: tail.len,
            followed: tail.len,
            written: tail.written,
            last_mark: tail.last_mark,
            mark_len: tail.mark_len,
            mark_subagents: tail.summary.as_ref().and_then(|summary| summary.subagents),
            broken: None,
            summary: tail.summary,
            mark_spacing: store.mark_spacing,
            synced: tail.len,
            full_synced: tail.len,
            released: false,
            finishing: Vec::new(),
            saving: Vec::new(),
            unmark: None,
            #[cfg(any(test, feature = "test-support"))]
            shared: self.shared.clone(),
        });
    }

    /// The Thread's facts, as they were last changed, once they are read.
    pub(super) fn facts(&self) -> Option<Facts> {
        let mut pending = lock(&self.pending);
        pending.settle_unowned();
        pending.facts.read().map(|facts| Facts::clone(facts))
    }

    pub(super) fn prompted(&self) -> bool {
        lock(&self.pending).prompted
    }

    /// The facts are `read`, unless someone read them before.
    pub(super) fn know(self: &Arc<Self>, read: Facts) {
        lock(&self.pending).know(read);
        self.wake();
    }

    pub(super) fn owned(self: &Arc<Self>) -> ThreadWriter {
        lock(&self.pending).owners += 1;
        ThreadWriter { log: self.clone() }
    }

    pub(super) fn closed(&self) -> Option<String> {
        lock(&self.pending).closed.clone()
    }

    /// Change the facts by `change`, once they are read: the receipt of the
    /// change they then rest on, if that is not on disk.
    pub(super) fn amend(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Facts) + Send + 'static,
    ) -> io::Result<Option<Receipt>> {
        self.shared.writable()?;
        let saved = {
            let mut pending = lock(&self.pending);
            pending.takes_commit()?;
            pending.settle_unowned();
            pending.amend(Box::new(change))
        };
        self.wake();
        Ok(saved)
    }

    /// Hand over `record`, which leaves the facts as `facts`.
    fn restate(
        self: &Arc<Self>,
        facts: Facts,
        record: Record,
    ) -> io::Result<(Option<Place>, Receipt)> {
        self.shared.writable()?;
        let (told, receipt) = Settles::pending();
        let place = {
            let mut pending = lock(&self.pending);
            pending.takes_commit()?;
            let place = pending.waiting.end();
            pending.restate(facts, record, told);
            place
        };
        self.wake();
        Ok((place, receipt))
    }

    /// Its Thread is parked and its log on disk: nothing more of the park is
    /// left to do, and it is appended to again.
    pub(super) fn take_back(&self) {
        if let Some(disk) = self.disk().as_mut() {
            disk.released = false;
        }
    }

    /// Changed while nobody holds it: it ends again, and is followed until
    /// it has.
    pub(super) fn end_again(self: &Arc<Self>) {
        if lock(&self.pending).owners == 0 {
            self.release(false);
            self.shared.worker().hold(self);
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The file, held by whoever writes or syncs it for as long as that
    /// takes.
    fn disk(&self) -> MutexGuard<'_, Option<Disk>> {
        pump::waits();
        lock(&self.disk)
    }

    /// Read or change the file's side of an open log: refused once its
    /// Thread is deleted.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn with_disk<R>(&self, with: impl FnOnce(&mut Disk) -> R) -> io::Result<R> {
        let mut disk = self.disk();
        let disk = disk.as_mut().ok_or_else(|| {
            io::Error::other(self.closed().unwrap_or_else(|| "its log is not open".into()))
        })?;
        Ok(with(disk))
    }

    /// Whether the caller is to queue its file's opening: it is not open, and
    /// nobody was told so before. That the file is locked says nothing, as
    /// the worker locks it just to look.
    pub(super) fn claim_opening(&self) -> bool {
        !std::mem::replace(&mut lock(&self.pending).opens, true)
    }

    /// The opening it claimed could not be queued: the next change tries.
    pub(super) fn disclaim_opening(&self) {
        lock(&self.pending).opens = false;
    }

    /// Run `during` while its file is locked, as the worker locks it to look.
    #[cfg(test)]
    pub(super) fn looked_at<R>(&self, during: impl FnOnce() -> R) -> R {
        let looking = lock(&self.disk);
        assert!(looking.is_none(), "its file is open");
        during()
    }

    /// Nothing more is written: its file was never made, or goes. Whoever
    /// waits for it hears `why`. The file is closed: Windows removes no
    /// directory a handle is open in.
    pub(super) fn close(&self, why: &str) {
        let mut disk = self.disk();
        let mut pending = lock(&self.pending);
        pending.closed = Some(why.into());
        let waiting = pending.waiting.close();
        let unread = match &mut pending.facts {
            Known::Unread(asked) => std::mem::take(asked),
            Known::Read(_) => Vec::new(),
        };
        drop(pending);
        for (_, told) in unread {
            told.settle(Err(why.into()));
        }
        let waiting_for_it = disk.take().map(Disk::into_waiting).unwrap_or_default();
        drop(disk);
        for entry in waiting {
            entry.refuse(why);
        }
        for told in waiting_for_it {
            told.settle(Err(why.into()));
        }
    }

    /// `Pending::accept`, answering where the line stands: nowhere once the
    /// log is closed.
    fn accept(self: &Arc<Self>, record: Record) -> Option<Place> {
        let (place, due) = {
            let mut pending = lock(&self.pending);
            let place = pending.closed.is_none().then(|| pending.end());
            (place, pending.accept(record))
        };
        if due {
            self.wake();
        }
        place
    }

    fn commit(self: &Arc<Self>, record: Record, settled: Settled) -> io::Result<Receipt> {
        self.shared.writable()?;
        lock(&self.pending).takes_commit()?;
        let (told, receipt) = Settles::pending();
        self.hand(Entry::Commit {
            line: Line::refusable(record),
            after: Vec::new(),
            told,
            settled,
        });
        Ok(receipt)
    }

    fn hand(self: &Arc<Self>, entry: Entry) {
        let closed = {
            let mut pending = lock(&self.pending);
            match pending.closed.clone() {
                Some(why) => why,
                None => {
                    pending.waiting.push(entry);
                    drop(pending);
                    return self.wake();
                }
            }
        };
        entry.refuse(&closed);
    }

    pub(super) fn wake(self: &Arc<Self>) {
        {
            let mut pending = lock(&self.pending);
            pending.since = None;
            if pending.waiting.is_empty() && pending.unwritable.is_none() {
                return;
            }
        }
        if let Err(error) = self.shared.lanes.append(&self.shared, self) {
            lock(&self.pending).unwritable = Some(error.to_string());
        }
    }

    fn release(self: &Arc<Self>, parked: bool) {
        self.hand(Entry::Release { parked });
    }

    /// Write everything handed over, oldest first, and answer what waits for
    /// it. A write the disk refuses keeps the records for the next try and
    /// refuses every commit behind them.
    pub(super) fn write(&self) -> io::Result<()> {
        let written = self.write_to(self.disk().as_mut());
        if written.is_ok() {
            // Once the log is let go of: the worker passes over one that is
            // held, and would sync this only on its next sweep.
            self.shared.worker().poke();
        }
        written
    }

    fn write_to(&self, disk: Option<&mut Disk>) -> io::Result<()> {
        // Not made yet: its lane writes once it is.
        let Some(disk) = disk else {
            return Ok(());
        };
        // No commit may land later than whoever asked for it was told it did
        // not.
        let written = caught(|| self.write_entries(disk)).inspect_err(|error| self.refuse_commits(error));
        let mut pending = lock(&self.pending);
        heard(&mut pending.unwritable, &written);
        written
    }

    fn write_entries(&self, disk: &mut Disk) -> io::Result<()> {
        loop {
            #[cfg(any(test, feature = "test-support"))]
            self.shared.faults.panic_if(&self.shared.faults.panic_writer);
            let next = {
                let mut pending = lock(&self.pending);
                if let Some(count) = pending.subagents.take() {
                    disk.note_subagents(count);
                }
                pending.waiting.next()
            };
            match next {
                None => return Ok(()),
                Some(Next::Lines { bytes, count, quiet }) => self.append(disk, &bytes, count, quiet)?,
                Some(Next::Commit { bytes, after, quiet }) => {
                    self.try_commit(disk, &bytes, &after, quiet)
                },
                Some(Next::Other(entry)) => disk.settle(entry),
            }
        }
    }

    fn append(&self, disk: &mut Disk, bytes: &[u8], count: usize, quiet: bool) -> io::Result<()> {
        disk.append(bytes, quiet)?;
        let (lines, room) = {
            let mut pending = lock(&self.pending);
            let behind = pending.behind();
            let lines = pending.waiting.landed(count);
            (lines, behind && !pending.behind())
        };
        for line in &lines {
            disk.took(line);
        }
        if room {
            ferrite_core::doorbell::ring();
        }
        Ok(())
    }

    /// Append a change whoever handed it over waits for, or have a line that
    /// says nothing go there instead.
    fn try_commit(&self, disk: &mut Disk, bytes: &[u8], after: &[Receipt], quiet: bool) {
        let saved = wait_all(after)
            .and_then(|()| disk.commit(bytes, quiet).map_err(|error| error.to_string()));
        let told = {
            let mut pending = lock(&self.pending);
            match &saved {
                Ok(()) => pending.waiting.committed().and_then(|(line, told, settled)| {
                    disk.took(&line);
                    if settled == Settled::Synced {
                        disk.saving.push((disk.len, told));
                        return None;
                    }
                    Some(told)
                }),
                Err(_) => pending.waiting.refuse_first(),
            }
        };
        let Some(told) = told else {
            return;
        };
        #[cfg(any(test, feature = "test-support"))]
        ferrite_core::disk::slow::step();
        told.settle(saved);
    }

    /// Append a mark that vouches for all there is, which is synced. Not
    /// while lines wait: it would move them.
    fn mark(&self, disk: &mut Disk) -> io::Result<bool> {
        let mark = Line::of(disk.mark());
        if !lock(&self.pending).waiting.mark(mark) {
            return Ok(false);
        }
        self.write_to(Some(disk))?;
        Ok(true)
    }

    fn refuse_commits(&self, error: &io::Error) {
        let refused = lock(&self.pending).waiting.refuse_commits();
        for entry in refused {
            entry.refuse(&error.to_string());
        }
    }

    /// `write` on a panicking thread, which may hold the log itself.
    pub(super) fn rescue(&self) {
        let until = Instant::now() + RESCUE_WAIT;
        loop {
            if let Ok(mut disk) = self.disk.try_lock() {
                if self.pending.try_lock().is_ok() {
                    let _ = self.write_to(disk.as_mut());
                }
                return;
            }
            if Instant::now() >= until {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn write_fully(&self) -> io::Result<()> {
        self.write()?;
        let (told, _) = Settles::pending();
        self.with_disk(|disk| disk.finish(told))?;
        while self.sync_step()? {}
        Ok(())
    }

    /// The process quits: write what waits, or keep it beside the log for
    /// the next revive to report, and end the log in a mark (`Store::quit`).
    /// False for one whose file is not made yet.
    pub(super) fn quit(&self) -> bool {
        let written = self.write();
        let mut slot = self.disk();
        let Some(disk) = slot.as_mut() else {
            return false;
        };
        if written.is_ok() {
            disk.release();
            return true;
        }
        let lost = lock(&self.pending).waiting.lost(disk.landed);
        if disk.keep_pending(&lost) {
            lock(&self.pending).waiting.close();
        }
        true
    }

    /// Sync it on a thread of its own, unless one does already or nothing is
    /// due: a drive that is slow for one log delays no other.
    pub(super) fn sync(self: &Arc<Self>) {
        // Held by a writer, which pokes the worker again once it is done.
        let due = self.disk.try_lock().is_ok_and(|disk| {
            let pending = lock(&self.pending);
            let (clear, owned) = (pending.waiting.no_lines(), pending.owners > 0);
            disk.as_ref().is_some_and(|disk| disk.due(clear) || disk.rests(owned))
        });
        if !due || self.syncing.swap(true, Ordering::AcqRel) {
            return;
        }
        let log = self.clone();
        let spawned = std::thread::Builder::new()
            .name("ferrite-sync".into())
            .spawn(move || {
                let synced = loop {
                    match log.sync_step() {
                        Ok(true) => {}
                        ended => break ended.is_ok(),
                    }
                };
                let (worker, syncing) = (log.shared.worker(), log.syncing.clone());
                drop(log);
                syncing.store(false, Ordering::Release);
                // One that failed is tried again on the worker's sweep.
                if synced {
                    worker.poke();
                }
            });
        if spawned.is_err() {
            self.syncing.store(false, Ordering::Release);
        }
    }

    /// One step of its syncing; whether it has more to do at once. The file
    /// is let go while the drive works.
    fn sync_step(&self) -> io::Result<bool> {
        let stepped = caught(|| self.step());
        heard(&mut lock(&self.pending).unsyncable, &stepped);
        stepped
    }

    fn step(&self) -> io::Result<bool> {
        self.unmark()?;
        let (file, len, level) = {
            let mut slot = self.disk();
            let Some(disk) = slot.as_mut() else {
                return Ok(false);
            };
            match self.next_sync(disk)? {
                Some(next) => next,
                None => return Ok(false),
            }
        };
        self.shared.sync_in_worker(&file, level)?;
        let settled = {
            let mut slot = self.disk();
            let Some(disk) = slot.as_mut() else {
                return Ok(false);
            };
            disk.synced(len, level);
            (disk.synced_through, disk.used) = (Some(file), Instant::now());
            disk.settled()
        };
        for told in settled {
            #[cfg(any(test, feature = "test-support"))]
            ferrite_core::disk::slow::step();
            told.settle(Ok(()));
        }
        #[cfg(any(test, feature = "test-support"))]
        self.shared.journal("synced", len);
        Ok(true)
    }

    /// The syncs' next step: what to sync, how far, or nothing for now.
    fn next_sync(&self, disk: &mut Disk) -> io::Result<Option<(Open, u64, SyncLevel)>> {
        // A mark vouches for every line before it, so it follows their sync.
        if disk.wants_mark() {
            self.mark(disk)?;
        }
        let Some((len, level)) = disk.next_sync() else {
            if disk.rests(lock(&self.pending).owners > 0) {
                (disk.file, disk.synced_through) = (None, None);
            }
            return Ok(None);
        };
        Ok(Some((disk.sync_through()?, len, level)))
    }

    /// Parked: the operator's choice is durable first, and the next launch
    /// reopens nothing it should not.
    fn unmark(&self) -> io::Result<()> {
        pump::waits();
        let unmark = self.disk().as_ref().and_then(|disk| disk.unmark.clone());
        let Some((marker, state_marker)) = unmark else {
            return Ok(());
        };
        self.shared.place_marker(&state_marker)?;
        let _ = std::fs::remove_file(&marker);
        if let Some(disk) = self.disk().as_mut() {
            disk.unmark = None;
        }
        Ok(())
    }

    /// Whether a log its owner let go of is all on disk, with no file of it
    /// left to close.
    pub(super) fn finished(&self) -> bool {
        if self.syncing() {
            return false;
        }
        // Locked, it is being written.
        let Ok(slot) = self.disk.try_lock() else {
            return false;
        };
        let pending = lock(&self.pending);
        let written = pending.waiting.is_empty() && pending.unwritable.is_none();
        match slot.as_ref() {
            Some(disk) => written && disk.finished() && !disk.rests(pending.owners > 0),
            // Never opened, or closed.
            None => pending.waiting.is_empty() && !pending.asked(),
        }
    }

    pub(super) fn syncing(&self) -> bool {
        self.syncing.load(Ordering::Acquire)
    }

    /// Whether all it was handed is written, synced and marked.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn settled(&self) -> bool {
        self.disk()
            .as_ref()
            .is_none_or(|disk| disk.synced >= disk.len && !disk.mark_due())
    }

    /// Whether a park's marker is still there, or its mark is not: with why,
    /// if the disk refuses it.
    pub(super) fn parking(&self) -> Option<Option<String>> {
        let unparked = self.disk()
            .as_ref()
            .is_some_and(|disk| disk.released && (disk.unmark.is_some() || !disk.marked()));
        let pending = lock(&self.pending);
        (unparked || pending.waiting.releases(|_| true))
            .then(|| pending.unwritable.clone().or(pending.unsyncable.clone()))
    }

    /// Whether the open marker of a parked Thread is still to be removed.
    pub(super) fn marked_open(&self) -> bool {
        let removing = self.disk()
            .as_ref()
            .is_some_and(|disk| disk.unmark.is_some());
        removing || lock(&self.pending).waiting.releases(|parked| parked)
    }

    /// Have its lane try again what the disk refused, and write what no
    /// later record came to push out.
    pub(super) fn sweep(self: &Arc<Self>) {
        let due = {
            let mut pending = lock(&self.pending);
            let aged = pending.aged();
            if aged {
                pending.written = SystemTime::now();
            }
            aged || pending.unwritable.is_some()
        };
        if due {
            self.wake();
        }
    }
}

/// Keep why the disk last refused, and wake the owner when that moved.
fn heard<T>(refusal: &mut Option<String>, said: &io::Result<T>) {
    let now = said.as_ref().err().map(ToString::to_string);
    if *refusal != now {
        *refusal = now;
        ferrite_core::doorbell::ring();
    }
}

impl Pending {
    /// Refuse a commit where none can land, or too many wait already.
    fn takes_commit(&self) -> io::Result<()> {
        if let Some(why) = &self.closed {
            return Err(io::Error::other(why.clone()));
        }
        let waiting = self.waiting.commits();
        let unread = match &self.facts {
            Known::Unread(asked) => asked.len(),
            Known::Read(_) => 0,
        };
        if waiting + unread >= super::lanes::WAITING {
            return Err(io::Error::other(BEHIND));
        }
        Ok(())
    }

    fn asked(&self) -> bool {
        matches!(&self.facts, Known::Unread(asked) if !asked.is_empty())
    }

    fn know(&mut self, read: Facts) {
        let Known::Unread(asked) = &mut self.facts else {
            return;
        };
        let asked = std::mem::take(asked);
        self.facts = Known::Read(Document::new(read));
        for (change, told) in asked {
            self.make(change, told);
        }
    }

    fn amend(&mut self, change: Amendment) -> Option<Receipt> {
        let (told, receipt) = Settles::pending();
        if let Known::Unread(asked) = &mut self.facts {
            asked.push((change, told));
            return Some(receipt);
        }
        self.make(change, told);
        self.facts.read().and_then(|facts| facts.unsaved().cloned())
    }

    /// Make `change` of the facts read, `told` once it is on disk.
    fn make(&mut self, change: Amendment, told: Settles) {
        let now = Facts::clone(self.facts.read().expect("the caller read them"));
        let mut next = now.clone();
        change(&mut next);
        if next == now {
            return told.settle(Ok(()));
        }
        self.restate(next.clone(), Record::Facts { facts: next }, told);
    }

    fn restate(&mut self, facts: Facts, record: Record, told: Settles) {
        let receipt = told.receipt();
        let line = Line::refusable(record);
        let waiting = &mut self.waiting;
        self.facts
            .read()
            .expect("the caller read them")
            .change(facts, |after| {
                waiting.push(Entry::Commit { line, after, told, settled: Settled::Written });
                Ok(receipt)
            })
            .expect("it is only handed over");
    }

    /// Nobody owns the log to be told of a refusal (`withdrawn`): the facts
    /// go back to what it holds.
    fn settle_unowned(&mut self) {
        if self.owners == 0 {
            if let Some(facts) = self.facts.read() {
                facts.settle();
            }
        }
    }

    /// Whether its oldest record has waited as long as one may.
    fn aged(&self) -> bool {
        self.since.is_some_and(|since| since.elapsed() >= self.flush_interval)
    }

    /// Where the log ends, and its next line will stand.
    fn end(&self) -> Place {
        self.waiting.end().expect("its log was opened")
    }

    /// Take `record` as the log's next line, and answer whether it is to be
    /// written now. Where it stands is certain from here on, however often its
    /// write is tried. A closed log keeps nothing, and the next line stands
    /// after this one all the same.
    fn accept(&mut self, record: Record) -> bool {
        let boundary = record.is_boundary();
        let prompt = matches!(record, Record::Prompt { .. });
        let line = Line::of(record);
        if self.closed.is_some() {
            self.waiting.lose(&line);
            return false;
        }
        self.accepted += 1;
        self.prompted |= prompt;
        self.waiting.push(Entry::Record(line));
        self.since.get_or_insert_with(Instant::now);
        // Behind, the owner says no more until this is written.
        let due = boundary || self.aged() || self.behind();
        if due {
            self.written = SystemTime::now();
        }
        due
    }

    fn behind(&self) -> bool {
        self.waiting.len() >= self.unwritten_limit
    }
}

impl Known {
    fn read(&mut self) -> Option<&mut Document<Facts>> {
        match self {
            Known::Unread(_) => None,
            Known::Read(facts) => Some(facts),
        }
    }
}

/// Write `lines` at the end of `file`, but for the first `landed` bytes, which
/// it has: then none of the next are.
pub(super) fn write_on(file: &mut impl Write, lines: &[u8], landed: &mut usize) -> io::Result<()> {
    while *landed < lines.len() {
        match file.write(&lines[*landed..]) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(written) => *landed += written,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    *landed = 0;
    Ok(())
}

/// A file that takes half of the first write, and nothing after it, if it is
/// to `tear`.
#[cfg(any(test, feature = "test-support"))]
struct Torn<'a> {
    file: &'a mut File,
    tear: bool,
    wrote: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl Write for Torn<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.tear {
            return self.file.write(bytes);
        }
        if std::mem::replace(&mut self.wrote, true) {
            return Err(io::Error::other("injected failure half-way through a write"));
        }
        self.file.write(&bytes[..bytes.len().div_ceil(2)])
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Disk {
    /// The log, opened to append to unless it is.
    fn file(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            pump::waits();
            let mut how = OpenOptions::new();
            how.append(true);
            #[cfg(any(test, feature = "test-support"))]
            if self.stuck {
                how = OpenOptions::new();
                how.read(true);
            }
            self.file = Some(once_let_go(|| how.open(&self.path))?.into());
        }
        Ok(self.file.as_mut().expect("it was opened"))
    }

    fn open(&self) -> bool {
        self.file.is_some() || self.synced_through.is_some()
    }

    /// Whether its files are to be closed: they are open, a sync covers all
    /// that was written, and nobody used them for a while, or nobody will as
    /// the log ended or is not `owned`.
    fn rests(&self, owned: bool) -> bool {
        self.open()
            && self.synced >= self.len
            && (self.released || !owned || self.used.elapsed() >= open::lingers(self.linger))
    }

    /// The log, opened a second time to sync it. On Windows a write waits for
    /// all of a running sync through its own handle or a clone of it, and
    /// often for less through another. Opening the file waits for one too, so
    /// it is open to write to as well before the sync begins.
    fn sync_through(&mut self) -> io::Result<Open> {
        pump::waits();
        self.file()?;
        match self.synced_through.take() {
            Some(file) => Ok(file),
            None => OpenOptions::new().write(true).open(&self.path).map(Open::from),
        }
    }

    fn note_subagents(&mut self, count: usize) {
        if let Some(summary) = self.summary.as_mut() {
            summary.subagents = Some(count as u64);
        }
    }

    /// Carry out `entry`, everything before it written.
    fn settle(&mut self, entry: Entry) {
        match entry {
            Entry::Record(_) | Entry::Commit { .. } => unreachable!("a line is written"),
            Entry::Finish(told) => self.finish(told),
            Entry::Boundary(through) => {
                let _ = through.send(Ok(self.len));
            }
            Entry::Release { parked } => {
                if parked {
                    if let Some(thread) = self.path.parent() {
                        let store = thread.parent().unwrap_or(thread);
                        self.unmark = Some((thread.join(OPEN_MARKER), store.join(OPEN_STATE_MARKER)));
                    }
                }
                self.release();
            }
        }
    }

    /// Lines nobody waits for, written: in the page cache, where every reader
    /// sees them and a crash of Ferrite cannot lose them. Their syncs follow,
    /// behind a barrier at once and through the drive's cache within
    /// `FULL_SYNC_INTERVAL` (ADR 0009). A write that stops half-way is taken
    /// up there by the next, which begins with the same lines.
    fn append(&mut self, lines: &[u8], quiet: bool) -> io::Result<()> {
        self.usable()?;
        self.keeping_modified(quiet, |log| {
            let mut landed = log.landed;
            #[cfg(any(test, feature = "test-support"))]
            let tear = log.shared.faults.tear_flush.load(Ordering::Relaxed);
            let file = log.file()?;
            #[cfg(any(test, feature = "test-support"))]
            let _writing = ferrite_core::disk::slow::log(file);
            #[cfg(any(test, feature = "test-support"))]
            let file = &mut Torn { file, tear, wrote: false };
            let written = write_on(file, lines, &mut landed);
            log.landed = landed;
            written
        })?;
        self.len += lines.len() as u64;
        Ok(())
    }

    /// Follow `line`, which stands now where the lines followed so far end.
    fn took(&mut self, line: &Line) {
        let (at, record) = (self.followed, &line.record);
        self.followed += line.len() as u64;
        if let Some(summary) = self.summary.as_mut() {
            summary.observe(record);
        }
        if let Some(facts) = record.facts() {
            self.facts = facts.clone();
        }
        if let Record::Mark { summary, .. } = record {
            self.last_mark = Some(at);
            self.mark_len = line.len();
            self.mark_subagents = summary.as_ref().and_then(|summary| summary.subagents);
            #[cfg(any(test, feature = "test-support"))]
            self.shared.journal("mark", at);
        }
    }

    fn finish(&mut self, told: Settles) {
        self.finishing.push(told);
    }

    fn release(&mut self) {
        self.released = true;
    }

    /// Whether the log ends here: in a mark, then a sync through the drive's
    /// cache.
    fn ending(&self) -> bool {
        self.released || !self.finishing.is_empty()
    }

    /// Whether it is to have a mark, and all it would vouch for is synced.
    fn wants_mark(&self) -> bool {
        self.synced == self.len && (self.mark_due() || self.ending() && !self.marked())
    }

    pub(super) fn next_sync(&self) -> Option<(u64, SyncLevel)> {
        // An ended log has one full sync, after its mark: barrier first.
        let full_due = self.full_synced < self.len
            && (self.ending() && self.marked()
                || self.fully_synced.elapsed() >= self.full_sync_interval);
        let level = if full_due {
            SyncLevel::Full
        } else if self.synced < self.len {
            SyncLevel::Barrier
        } else {
            return None;
        };
        Some((self.len, level))
    }

    /// Whether a thread that syncs it has something to do. `clear`: no line
    /// waits, so a mark may go in.
    fn due(&self, clear: bool) -> bool {
        self.unmark.is_some()
            || self.synced < self.len
            || clear && self.wants_mark()
            || self.next_sync().is_some()
    }

    fn synced(&mut self, len: u64, level: SyncLevel) {
        self.synced = self.synced.max(len);
        if level == SyncLevel::Full {
            self.full_synced = self.full_synced.max(len);
            self.fully_synced = Instant::now();
        }
    }

    /// Whoever waits for what is synced now, and for the log to be ended
    /// once it is.
    fn settled(&mut self) -> Vec<Settles> {
        let covered = self.saving.partition_point(|(end, _)| *end <= self.synced);
        let mut settled: Vec<Settles> = self.saving.drain(..covered).map(|(_, told)| told).collect();
        if self.finished() {
            settled.append(&mut self.finishing);
        }
        settled
    }

    fn into_waiting(self) -> Vec<Settles> {
        let covered = self.saving.into_iter().map(|(_, told)| told);
        covered.chain(self.finishing).collect()
    }

    fn finished(&self) -> bool {
        self.unmark.is_none()
            && self.synced >= self.len
            && (!self.ending() || self.marked() && self.full_synced >= self.len)
    }

    /// Whether it ends in a mark that says all there is to say.
    fn marked(&self) -> bool {
        let subagents = self.summary.as_ref().and_then(|summary| summary.subagents);
        self.since_mark() == 0 && self.mark_subagents == subagents
    }

    /// Whether a mark is due: the bytes since the last one.
    fn mark_due(&self) -> bool {
        self.since_mark() >= self.mark_spacing.max(16 * self.mark_len as u64)
    }

    fn since_mark(&self) -> u64 {
        let marked = self.last_mark.map_or(0, |at| at + self.mark_len as u64);
        self.len.saturating_sub(marked)
    }

    /// What a mark says here.
    fn mark(&mut self) -> Record {
        Record::Mark {
            facts: self.facts.clone(),
            prev: self.last_mark,
            summary: self.summary.clone(),
        }
    }

    /// Run `write`, an append, and once done say when. A `quiet` one is of
    /// Ferrite's own (a mark, an amendment): it gives the log the time of the
    /// Thread's last real write, as a reader (the bell, the nav's ages,
    /// `Store::last_used`) takes its modification time for when the Thread
    /// was used. That time is the writer's own: on Windows, once a time is
    /// set through a handle, writes through it no longer move the file's.
    fn keeping_modified<R>(
        &mut self,
        quiet: bool,
        write: impl FnOnce(&mut Self) -> io::Result<R>,
    ) -> io::Result<R> {
        let result = write(self);
        if quiet {
            let written = self.written;
            let _ = self.file().and_then(|file| file.set_modified(written));
        } else if result.is_ok() {
            self.written = SystemTime::now();
        }
        self.used = Instant::now();
        if result.is_err() {
            // They may stay bad for good, as after their share went away.
            (self.file, self.synced_through) = (None, None);
        }
        result
    }

    /// Append one line whoever handed it over waits for. On failure it is
    /// taken back off the log, so a change reported as failed never lands
    /// later; if even that fails, nothing more is appended until the Thread
    /// is reopened (and repaired).
    fn commit(&mut self, line: &[u8], quiet: bool) -> io::Result<()> {
        self.keeping_modified(quiet, |log| log.append_now(line))
    }

    /// Write `bytes` at the end of the log now, or not at all.
    fn append_now(&mut self, bytes: &[u8]) -> io::Result<()> {
        pump::waits();
        self.usable()?;
        let before = self.len;
        #[cfg(any(test, feature = "test-support"))]
        let fails = self.shared.faults.fail_commit.load(Ordering::Relaxed);
        let file = self.file()?;
        #[cfg(any(test, feature = "test-support"))]
        let writing = ferrite_core::disk::slow::log(file);
        let written = (|| {
            file.write_all(bytes)?;
            #[cfg(any(test, feature = "test-support"))]
            if fails {
                return Err(io::Error::other("injected failure after the write"));
            }
            Ok(())
        })();
        #[cfg(any(test, feature = "test-support"))]
        drop(writing);
        if let Err(error) = written {
            let rolled_back = (|| {
                #[cfg(any(test, feature = "test-support"))]
                if self.shared.faults.fail_rollback.load(Ordering::Relaxed) {
                    return Err(io::Error::other("injected failure rolling back"));
                }
                // Not the append handle: Windows truncates only through a
                // handle opened for writing.
                let log = OpenOptions::new().write(true).open(&self.path)?;
                log.set_len(before)?;
                super::sync_file(&log, SyncLevel::Barrier)
            })();
            if let Err(rollback) = rolled_back {
                self.broken = Some(format!(
                    "{error}; taking it back off the log failed too: {rollback}"
                ));
            }
            return Err(error);
        }
        self.len = before + bytes.len() as u64;
        Ok(())
    }

    fn usable(&self) -> io::Result<()> {
        match &self.broken {
            Some(why) => Err(io::Error::other(format!(
                "history is closed until the Thread is reopened: {why}"
            ))),
            None => Ok(()),
        }
    }

    /// `lines`, which it cannot write, kept beside the log for the next revive
    /// to report (`Store::quit`): whether they are.
    fn keep_pending(&mut self, lines: &[u8]) -> bool {
        pump::waits();
        if lines.is_empty() {
            return true;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let kept = self
            .path
            .with_file_name(format!("log.pending-{}-{n}.jsonl", std::process::id()));
        std::fs::write(&kept, lines).is_ok()
    }
}

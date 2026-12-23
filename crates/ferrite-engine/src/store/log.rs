//! One Thread's open log. What its owner hands over waits in memory
//! (`Pending`), in the order it was handed over, and that is all the
//! owner's thread touches. The file (`Disk`) belongs to whichever thread
//! writes: the log's lane, or a quit, a panic, an import. Each takes the
//! file first and the oldest waiting entry second, so what is written is in
//! hand-over order whoever writes it, and none holds the file for a sync.

use super::base::Tracker;
use super::documents::Document;
use super::lanes::{caught, BEHIND};
use super::receipt::{wait_all, Receipt, Settles};
use super::worker::lock;
use super::{line, Shared, Store, SyncLevel, Tail, OPEN_MARKER, OPEN_STATE_MARKER};
use ferrite_core::disk::pump;
use ferrite_core::thread_log::activity::PersistedActivity;
use ferrite_core::thread_log::{Base, Facts, Handed, Record, Summary};
use ferrite_core::SessionEvent;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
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
    entries: VecDeque<Entry>,
    /// Records accepted so far: whether a log has grown.
    accepted: u64,
    unwritten: usize,
    /// When the oldest record its lane was not told of was accepted.
    since: Option<Instant>,
    /// How many hold it to write: at none it is let go of, and followed
    /// until it is all on disk.
    owners: usize,
    flush_interval: Duration,
    /// How large `unwritten` may grow before the owner is `behind`.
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

enum Entry {
    /// Shown already: written as soon as the disk takes it, however often
    /// that is tried.
    Record(Record, usize),
    /// Written whole or refused, once every one of `after` is on disk.
    Commit {
        record: Record,
        after: Vec<Receipt>,
        told: Settles,
        settled: Settled,
    },
    /// Settled once everything before it is synced through the drive's
    /// cache, with a mark after it.
    Finish(Settles),
    /// Told where the log ends once everything before it is written.
    Boundary(mpsc::Sender<io::Result<Through>>),
    /// The owner is done with the log, its Thread parked or not.
    Release { parked: bool },
}

/// When whoever waits for a commit hears that it is in the log.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settled {
    /// Once it is written, which a crash of Ferrite cannot undo.
    Written,
    /// Once a sync covers it, which a power cut cannot undo either. A sync
    /// that fails refuses nothing: the line may be on the drive, so it is
    /// tried until one covers it, however long that is. Whoever waits says
    /// how long it does (`Queue::settle`).
    Synced,
}

/// A log as it stood at a hand-over.
pub(super) struct Through {
    pub(super) len: u64,
    /// Where a replay may start.
    pub(super) base: Option<Base>,
    pub(super) facts: Facts,
}

/// One Thread's log file, and the records taken from `Pending` it does not
/// hold yet.
pub(super) struct Disk {
    pub(super) file: File,
    /// The same log, opened a second time for the syncs. On Windows a write
    /// waits for a running sync through its own handle or a clone of it;
    /// NTFS runs one through another handle beside it.
    synced_through: Arc<File>,
    pub(super) buffer: Vec<Record>,
    /// The size of `buffer`, as `Pending::unwritten` counts it.
    buffered: usize,
    /// An unsuccessful append retains both its records and exact byte offset.
    /// A retry writes only bytes not accepted yet.
    pending_flush: Option<PendingFlush>,
    full_sync_interval: Duration,
    fully_synced: Instant,
    path: PathBuf,
    /// The Thread's facts as this log now has them: what every mark
    /// restates.
    pub(super) facts: Facts,
    pub(super) len: u64,
    written: SystemTime,
    /// Where the newest mark starts, and how long it is.
    last_mark: Option<u64>,
    mark_len: usize,
    /// Why nothing more may be appended: a failed commit could not be taken
    /// back off the log. Reopening the Thread repairs it.
    broken: Option<String>,
    /// The parked row's counts as of every record written; `None` while
    /// unknown (a log whose last mark predates them).
    pub(super) summary: Option<Summary>,
    mark_spacing: u64,
    pub(super) tracker: Option<Tracker>,
    pub(super) inherited: Option<Base>,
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

/// What a live turn's end observed: its elapsed, the stamp's clock, its
/// token counts (`None` where the provider reported none), and the account
/// its Session ran on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionFacts {
    pub elapsed_ms: u64,
    pub completed_at: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub account: ferrite_core::account::Account,
}

impl ThreadWriter {
    /// Accept one Session event, converted to the persisted schema.
    /// `duration` is the wall clock a settled tool call took, where the
    /// caller measured one.
    pub fn record_event(&mut self, event: &SessionEvent, duration: Option<Duration>) {
        if let Some(record) = Record::from_event(event, duration) {
            self.log.accept(record);
        }
    }

    /// Persist the values observed at a live completion. These are Ferrite
    /// facts, separate from the provider event that ended the turn.
    pub fn record_completion(
        &mut self,
        subject: &ferrite_core::activity::Subject,
        observed: &CompletionFacts,
    ) {
        self.log.accept(match subject {
            ferrite_core::activity::Subject::Main => Record::CompletionObservation {
                elapsed_ms: observed.elapsed_ms,
                completed_at: observed.completed_at.clone(),
                input_tokens: observed.input_tokens,
                output_tokens: observed.output_tokens,
                account: Some(observed.account.clone()),
            },
            ferrite_core::activity::Subject::Subagent(_) => Record::Activity {
                observation: PersistedActivity::from_live(
                    &ferrite_core::activity::ActivityEvent::CompletionObservation {
                        subject: subject.clone(),
                        elapsed_ms: observed.elapsed_ms,
                        completed_at: observed.completed_at.clone(),
                        input_tokens: observed.input_tokens,
                        output_tokens: observed.output_tokens,
                    },
                    None,
                )
                .expect("completion observation is durable"),
            },
        });
    }

    /// Tell the log how many subagents the Thread's Activity knows, for the
    /// next mark: what a parked row shows without replaying the log.
    pub fn note_subagents(&mut self, count: usize) {
        lock(&self.log.pending).subagents = Some(count);
    }

    /// Accept one line the operator sent. Not a Session event: the prompt is
    /// Ferrite's own act, and no provider will ever echo it back.
    pub fn record_prompt(&mut self, text: &str) {
        self.log.accept(Record::Prompt { text: text.into(), id: None });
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
    pub fn record_sent(&mut self, id: &str, text: &str) {
        self.log.accept(Record::Prompt {
            text: text.into(),
            id: Some(id.into()),
        });
    }

    /// Accept that the held prompts `ids` go to no agent, and that `from` may
    /// have them queued all the same. Nobody waits for it: lost, they come
    /// back to the Composer once more, and it is ahead of whatever the
    /// operator sends next.
    pub fn let_go_prompts(&mut self, ids: Vec<String>, from: Option<Handed>) {
        self.log.accept(Record::PromptsLetGo { ids, from });
    }

    pub fn record_wake(&mut self, wake: &ferrite_core::wake::Wake) {
        self.log.accept(Record::Wake {
            text: wake.text.clone(),
            summary: wake.summary.clone(),
            outcome: wake.outcome,
            source: wake.source,
        });
    }

    /// Accept when the prompt just recorded was sent (`7:31 pm`), so replay
    /// draws the time it was sent, and the id it was sent under when its
    /// provider took one.
    pub fn record_prompt_observation(&mut self, sent_at: &str, prompt_id: Option<&str>) {
        self.log.accept(Record::PromptObservation {
            sent_at: sent_at.into(),
            prompt_id: prompt_id.map(str::to_string),
        });
    }

    /// Accept the wall clock's minute (`Record::Clock`), ahead of the event
    /// it heads.
    pub fn record_clock(&mut self, at: &str) {
        self.log.accept(Record::Clock { at: at.into() });
    }

    /// Record a rewind to before the prompt `prompt` names, which took
    /// `dropped` prompts. Its provider cut already, so it is kept until the
    /// disk takes it; the receipt is settled once it is synced with a mark
    /// after it, so no reopen starts a replay from a turn the rewind dropped.
    pub fn record_rewind(&mut self, prompt: &str, dropped: u64) -> Receipt {
        self.log.accept(Record::Rewind {
            prompt: prompt.into(),
            dropped,
        });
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
    ) {
        self.log.accept(Record::Handover {
            from,
            to,
            model,
            facts: None,
        });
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
    /// the Handover the next prompt owes, with `exchanges` read before it.
    pub(crate) fn commit_handover(
        &mut self,
        provider: ferrite_core::provider::Provider,
        model: Option<String>,
        exchanges: Vec<(String, String)>,
    ) -> io::Result<(super::Handover, Receipt)> {
        let mut facts = self.facts();
        let from = facts.provider;
        facts.provider = provider;
        facts.model = model.clone();
        facts.effort = None;
        facts.pin = None;
        let record = Record::Handover {
            from,
            to: provider,
            model,
            facts: Some(facts.clone()),
        };
        let receipt = self.log.restate(facts, record)?;
        let handover = super::Handover {
            from,
            exchanges,
            delivered: false,
        };
        Ok((handover, receipt))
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
    pub(super) fn boundary(&mut self) -> mpsc::Receiver<io::Result<Through>> {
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

    /// Make every later write fail, for a test: the descriptor becomes one
    /// opened for reading.
    #[cfg(any(test, feature = "test-support"))]
    pub fn break_writes(&self) {
        let mut disk = lock(&self.log.disk);
        let disk = disk.as_mut().expect("the log is open");
        disk.file = File::open(&disk.path).expect("the log opens for reading");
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
                entries: VecDeque::new(),
                accepted: 0,
                unwritten: 0,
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

    /// Open its file by `open`, unless it is open and sound: whoever comes
    /// second waits for the first. Failed, the log is closed.
    pub(super) fn open_once<E: From<io::Error> + ToString>(
        self: &Arc<Self>,
        store: &Store,
        open: impl FnOnce() -> Result<(File, Tail), E>,
    ) -> Result<(), E> {
        let mut disk = self.disk();
        if let Some(why) = self.closed() {
            return Err(io::Error::other(why).into());
        }
        if disk.as_ref().is_some_and(|disk| disk.broken.is_none()) {
            return Ok(());
        }
        let opened = open().and_then(|(file, tail)| Ok(self.place(&mut disk, store, file, tail)?));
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

    pub(super) fn open(&self, store: &Store, file: File, tail: Tail) -> io::Result<()> {
        self.place(&mut self.disk(), store, file, tail)
    }

    fn place(&self, disk: &mut Option<Disk>, store: &Store, file: File, tail: Tail) -> io::Result<()> {
        pump::waits();
        let synced_through = Arc::new(OpenOptions::new().write(true).open(&self.path)?);
        {
            let mut pending = lock(&self.pending);
            if pending.accepted == 0 {
                pending.written = tail.written;
            }
            pending.know(tail.facts.clone());
            pending.opens = true;
        }
        // What a log that broke still held goes into the repaired one.
        let (buffer, buffered) = disk
            .take()
            .map_or_else(Default::default, |broken| (broken.buffer, broken.buffered));
        *disk = Some(Disk {
            file,
            synced_through,
            buffer,
            buffered,
            pending_flush: None,
            full_sync_interval: store.full_sync_interval,
            fully_synced: Instant::now(),
            path: self.path.clone(),
            facts: tail.facts,
            len: tail.len,
            written: tail.written,
            last_mark: tail.last_mark,
            mark_len: tail.mark_len,
            broken: None,
            summary: tail.summary,
            mark_spacing: store.mark_spacing,
            tracker: tail.tracker,
            inherited: tail.base,
            synced: tail.len,
            full_synced: tail.len,
            released: false,
            finishing: Vec::new(),
            saving: Vec::new(),
            unmark: None,
            #[cfg(any(test, feature = "test-support"))]
            shared: self.shared.clone(),
        });
        Ok(())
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
    fn restate(self: &Arc<Self>, facts: Facts, record: Record) -> io::Result<Receipt> {
        self.shared.writable()?;
        let (told, receipt) = Settles::pending();
        {
            let mut pending = lock(&self.pending);
            pending.takes_commit()?;
            pending.restate(facts, record, told);
        }
        self.wake();
        Ok(receipt)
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
        pending.unwritten = 0;
        let waiting = std::mem::take(&mut pending.entries);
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

    fn accept(self: &Arc<Self>, record: Record) {
        let mut size = Size(0);
        let _ = serde_json::to_writer(&mut size, &record);
        let boundary = record.is_boundary();
        let due = {
            let mut pending = lock(&self.pending);
            if pending.closed.is_some() {
                return;
            }
            pending.accepted += 1;
            pending.prompted |= matches!(record, Record::Prompt { .. });
            pending.unwritten += size.0;
            let merged = match pending.entries.back_mut() {
                Some(Entry::Record(last, bytes)) => {
                    let merged = last.coalesce(&record);
                    *bytes += if merged { size.0 } else { 0 };
                    merged
                }
                _ => false,
            };
            if !merged {
                pending.entries.push_back(Entry::Record(record, size.0));
            }
            pending.since.get_or_insert_with(Instant::now);
            // Behind, the owner says no more until this is written.
            let due = boundary || pending.aged() || pending.behind();
            if due {
                pending.written = SystemTime::now();
            }
            due
        };
        if due {
            self.wake();
        }
    }

    fn commit(self: &Arc<Self>, record: Record, settled: Settled) -> io::Result<Receipt> {
        self.shared.writable()?;
        lock(&self.pending).takes_commit()?;
        let (told, receipt) = Settles::pending();
        self.hand(Entry::Commit { record, after: Vec::new(), told, settled });
        Ok(receipt)
    }

    fn hand(self: &Arc<Self>, entry: Entry) {
        let closed = {
            let mut pending = lock(&self.pending);
            match pending.closed.clone() {
                Some(why) => why,
                None => {
                    pending.entries.push_back(entry);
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
            if pending.entries.is_empty() && pending.unwritable.is_none() {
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
            let entry = {
                let mut pending = lock(&self.pending);
                if let Some(count) = pending.subagents.take() {
                    disk.note_subagents(count);
                }
                pending.entries.pop_front()
            };
            if let Some(Entry::Record(record, bytes)) = entry {
                disk.buffer.push(record);
                disk.buffered += bytes;
                continue;
            }
            if let Err(error) = self.flush(disk) {
                if let Some(entry) = entry {
                    lock(&self.pending).entries.push_front(entry);
                }
                return Err(error);
            }
            match entry {
                None => return Ok(()),
                Some(entry) => disk.settle(entry),
            }
        }
    }

    fn flush(&self, disk: &mut Disk) -> io::Result<()> {
        disk.flush()?;
        let mut pending = lock(&self.pending);
        let behind = pending.behind();
        pending.unwritten -= std::mem::take(&mut disk.buffered);
        if behind && !pending.behind() {
            ferrite_core::doorbell::ring();
        }
        Ok(())
    }

    fn refuse_commits(&self, error: &io::Error) {
        let refused: Vec<Entry> = {
            let mut pending = lock(&self.pending);
            let (refused, kept) = std::mem::take(&mut pending.entries)
                .into_iter()
                .partition(|entry| matches!(entry, Entry::Commit { .. } | Entry::Boundary(_)));
            pending.entries = kept;
            refused.into()
        };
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
        for entry in std::mem::take(&mut lock(&self.pending).entries) {
            if let Entry::Record(record, _) = entry {
                disk.buffer.push(record);
            }
        }
        disk.keep_pending();
        true
    }

    /// Sync it on a thread of its own, unless one does already or nothing is
    /// due: a drive that is slow for one log delays no other.
    pub(super) fn sync(self: &Arc<Self>) {
        // Held by a writer, which pokes the worker again once it is done.
        let due = self
            .disk
            .try_lock()
            .is_ok_and(|disk| disk.as_ref().is_some_and(Disk::due));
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
            match disk.next_sync()? {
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

    /// Whether a log its owner let go of is all on disk.
    pub(super) fn finished(&self) -> bool {
        if self.syncing() {
            return false;
        }
        // Locked, it is being written.
        let Ok(slot) = self.disk.try_lock() else {
            return false;
        };
        let pending = lock(&self.pending);
        let written = pending.entries.is_empty() && pending.unwritable.is_none();
        match slot.as_ref() {
            Some(disk) => written && disk.finished(),
            // Never opened, or closed.
            None => pending.entries.is_empty() && !pending.asked(),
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
        (unparked || pending.entries.iter().any(|entry| matches!(entry, Entry::Release { .. })))
            .then(|| pending.unwritable.clone().or(pending.unsyncable.clone()))
    }

    /// Whether the open marker of a parked Thread is still to be removed.
    pub(super) fn marked_open(&self) -> bool {
        let removing = self.disk()
            .as_ref()
            .is_some_and(|disk| disk.unmark.is_some());
        removing
            || lock(&self.pending)
                .entries
                .iter()
                .any(|entry| matches!(entry, Entry::Release { parked: true }))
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
        let waiting = self
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Commit { .. }))
            .count();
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
        let entries = &mut self.entries;
        self.facts
            .read()
            .expect("the caller read them")
            .change(facts, |after| {
                entries.push_back(Entry::Commit { record, after, told, settled: Settled::Written });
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

    fn behind(&self) -> bool {
        self.unwritten >= self.unwritten_limit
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

impl Entry {
    fn refuse(self, why: &str) {
        match self {
            Entry::Commit { told, .. } | Entry::Finish(told) => told.settle(Err(why.into())),
            Entry::Boundary(through) => {
                let _ = through.send(Err(io::Error::other(why.to_string())));
            }
            Entry::Record(..) | Entry::Release { .. } => {}
        }
    }
}

struct Size(usize);

impl Write for Size {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct PendingFlush {
    bytes: Vec<u8>,
    pub(super) written: usize,
    records: usize,
}

/// Append `buffer` to `file`, taking up after a write that stopped half-way.
pub(super) fn flush_records(
    file: &mut impl Write,
    buffer: &mut Vec<Record>,
    pending: &mut Option<PendingFlush>,
    encoded: &mut dyn FnMut(&Record, usize),
) -> io::Result<()> {
    while !buffer.is_empty() {
        if pending.is_none() {
            let mut bytes = Vec::new();
            for record in buffer.iter() {
                let line = line(record)?;
                encoded(record, line.len());
                bytes.extend_from_slice(line.as_bytes());
            }
            *pending = Some(PendingFlush {
                bytes,
                written: 0,
                records: buffer.len(),
            });
        }
        let append = pending.as_mut().expect("prepared above");
        while append.written < append.bytes.len() {
            match file.write(&append.bytes[append.written..]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(written) => append.written += written,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        buffer.drain(..append.records);
        *pending = None;
    }
    Ok(())
}

/// A file that takes half of the first write, and nothing after it.
#[cfg(any(test, feature = "test-support"))]
struct Torn<'a> {
    file: &'a mut File,
    wrote: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl Write for Torn<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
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
    fn note_subagents(&mut self, count: usize) {
        if let Some(summary) = self.summary.as_mut() {
            summary.subagents = Some(count as u64);
        }
    }

    /// Carry out `entry`, everything before it written.
    fn settle(&mut self, entry: Entry) {
        match entry {
            Entry::Record(..) => unreachable!("buffered before"),
            Entry::Commit {
                record,
                after,
                told,
                settled,
            } => {
                let saved = wait_all(&after)
                    .and_then(|()| self.commit(record).map_err(|error| error.to_string()));
                if settled == Settled::Synced && saved.is_ok() {
                    self.saving.push((self.len, told));
                    return;
                }
                #[cfg(any(test, feature = "test-support"))]
                ferrite_core::disk::slow::step();
                told.settle(saved);
            }
            Entry::Finish(told) => self.finish(told),
            Entry::Boundary(through) => {
                let _ = through.send(Ok(Through {
                    len: self.len,
                    base: self.tracker.as_mut().and_then(Tracker::base),
                    facts: self.facts.clone(),
                }));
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

    /// The buffer, written: in the page cache, where every reader sees it
    /// and a crash of Ferrite cannot lose it. Its syncs follow, behind a
    /// barrier at once and through the drive's cache within
    /// `FULL_SYNC_INTERVAL` (ADR 0009).
    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.usable()?;
        if self.buffer.is_empty() {
            return Ok(());
        }
        if self.vouches() && self.mark_due() {
            // Everything before is synced already: a mark may vouch for it
            // here, ahead of what this flush adds.
            self.mark()?;
        }
        // Each record as it is encoded, where it will start in the log.
        let mut at = self.len
            + self
                .pending_flush
                .as_ref()
                .map_or(0, |append| append.bytes.len() as u64);
        let (tracker, summary, inherited) = (&mut self.tracker, &mut self.summary, &mut self.inherited);
        #[cfg(any(test, feature = "test-support"))]
        let _writing = ferrite_core::disk::slow::log(&self.file);
        #[cfg(any(test, feature = "test-support"))]
        if self.shared.faults.tear_flush.load(Ordering::Relaxed) {
            let mut torn = Torn { file: &mut self.file, wrote: false };
            return flush_records(&mut torn, &mut self.buffer, &mut self.pending_flush, &mut |_, _| {});
        }
        flush_records(
            &mut self.file,
            &mut self.buffer,
            &mut self.pending_flush,
            &mut |record, len| {
                if let Some(tracker) = tracker.as_mut() {
                    tracker.observe(at, record);
                }
                if let Some(summary) = summary.as_mut() {
                    summary.observe(record);
                }
                if matches!(record, Record::Rewind { .. }) {
                    // A base a mark named may be a turn this dropped: none
                    // until the tracker finds one after it.
                    *inherited = None;
                }
                at += len as u64;
            },
        )?;
        self.len = at;
        self.written = SystemTime::now();
        Ok(())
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

    /// The syncs' next step: what to sync, how far, or nothing for now.
    pub(super) fn next_sync(&mut self) -> io::Result<Option<(Arc<File>, u64, SyncLevel)>> {
        if self.vouches() && (self.mark_due() || self.ending() && !self.marked()) {
            self.mark()?;
        }
        // An ended log has one full sync, after its mark: barrier first.
        let full_due = self.full_synced < self.len
            && (self.ending() && self.marked()
                || self.fully_synced.elapsed() >= self.full_sync_interval);
        let level = if full_due {
            SyncLevel::Full
        } else if self.synced < self.len {
            SyncLevel::Barrier
        } else {
            return Ok(None);
        };
        Ok(Some((self.synced_through.clone(), self.len, level)))
    }

    fn due(&self) -> bool {
        self.unmark.is_some()
            || self.synced < self.len
            || self.vouches() && self.mark_due()
            || self.ending() && !self.torn() && !(self.marked() && self.full_synced >= self.len)
            || self.full_synced < self.len && self.fully_synced.elapsed() >= self.full_sync_interval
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
        self.buffer.is_empty()
            && self.unmark.is_none()
            && self.synced >= self.len
            && (!self.ending() || self.marked() && self.full_synced >= self.len)
    }

    fn marked(&self) -> bool {
        self.since_mark() == 0
    }

    /// Whether a mark may go at the end of the log now: it vouches for every
    /// line before it, so each is whole and synced.
    fn vouches(&self) -> bool {
        self.synced == self.len && !self.torn()
    }

    /// Whether the log may end in half a record, which only the rest of it
    /// may follow.
    fn torn(&self) -> bool {
        self.pending_flush.is_some()
    }

    /// Whether a mark is due: the bytes since the last one.
    fn mark_due(&self) -> bool {
        self.since_mark() >= self.mark_spacing.max(16 * self.mark_len as u64)
    }

    fn since_mark(&self) -> u64 {
        let marked = self.last_mark.map_or(0, |at| at + self.mark_len as u64);
        self.len.saturating_sub(marked)
    }

    fn mark(&mut self) -> io::Result<()> {
        // A fresh base when one is far enough back; else the newest one a
        // mark named, still valid, only further back.
        if let Some(base) = self.tracker.as_mut().and_then(Tracker::base) {
            self.inherited = Some(base);
        }
        let mark = line(&Record::Mark {
            facts: self.facts.clone(),
            prev: self.last_mark,
            summary: self.summary.clone(),
            base: self.inherited.clone(),
        })?;
        let at = self.len;
        self.keeping_modified(|log| log.append_now(mark.as_bytes()))?;
        self.last_mark = Some(at);
        self.mark_len = mark.len();
        #[cfg(any(test, feature = "test-support"))]
        self.shared.journal("mark", at);
        Ok(())
    }

    /// Run `write`, an append of Ferrite's own (a mark, an amendment), and
    /// give the log the time of the Thread's last real write: a reader (the
    /// bell, the nav's ages, `Store::last_used`) takes its modification time
    /// for when the Thread was used. That time is the writer's own: on
    /// Windows, once a time is set through a handle, writes through it no
    /// longer move the file's.
    fn keeping_modified<R>(
        &mut self,
        write: impl FnOnce(&mut Self) -> io::Result<R>,
    ) -> io::Result<R> {
        let before = self.written;
        let result = write(self);
        self.written = before;
        let _ = self.file.set_modified(before);
        result
    }

    /// Append one record whoever handed it over waits for. On failure the
    /// line is taken back off the log, so a change reported as failed never
    /// lands later; if even that fails, nothing more is appended until the
    /// Thread is reopened (and repaired).
    pub(super) fn commit(&mut self, record: Record) -> io::Result<()> {
        let written = line(&record)?;
        let at = self.len;
        match &record {
            Record::Facts { .. } => self.keeping_modified(|log| log.append_now(written.as_bytes()))?,
            _ => self.append_now(written.as_bytes())?,
        }
        if let Some(tracker) = self.tracker.as_mut() {
            tracker.observe(at, &record);
        }
        if let Some(facts) = record.facts() {
            self.facts = facts.clone();
        }
        Ok(())
    }

    /// Write `bytes` at the end of the log now, or not at all.
    fn append_now(&mut self, bytes: &[u8]) -> io::Result<()> {
        pump::waits();
        self.usable()?;
        let before = self.len;
        #[cfg(any(test, feature = "test-support"))]
        let writing = ferrite_core::disk::slow::log(&self.file);
        let written = (|| {
            self.file.write_all(bytes)?;
            #[cfg(any(test, feature = "test-support"))]
            if self.shared.faults.fail_commit.load(Ordering::Relaxed) {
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
        self.written = SystemTime::now();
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

    /// What this log holds and cannot write, kept beside it for the next
    /// revive to report (`Store::quit`).
    fn keep_pending(&mut self) {
        pump::waits();
        let mut bytes = self
            .pending_flush
            .as_ref()
            .map(|append| append.bytes[append.written..].to_vec())
            .unwrap_or_default();
        let frozen = self
            .pending_flush
            .as_ref()
            .map_or(0, |append| append.records);
        for record in &self.buffer[frozen..] {
            if let Ok(line) = line(record) {
                bytes.extend_from_slice(line.as_bytes());
            }
        }
        if bytes.is_empty() {
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let kept = self
            .path
            .with_file_name(format!("log.pending-{}-{n}.jsonl", std::process::id()));
        if std::fs::write(&kept, bytes).is_ok() {
            self.pending_flush = None;
            self.buffer.clear();
        }
    }
}

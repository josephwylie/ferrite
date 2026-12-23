//! Event-sourced Thread log: what makes a Thread outlive every process.
//!
//! Files live under a directory the caller passes — one subdirectory per
//! Thread, one JSONL log inside, in `ferrite_core::thread_log`'s schema. Writers
//! buffer in memory and flush on boundary marks (a prompt, turn end, close) or a
//! timeout — a durable write per delta is impossible by interface shape.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::disk::pump::{self, Excuse};
use ferrite_core::disk::{rename_over, replace_file, sync_dir};
use ferrite_core::header::{LoadError, ThreadMeta, ThreadSummary};
use ferrite_core::project::ProjectId;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::activity::{Execution as PersistedExecution, PersistedActivity};
use ferrite_core::thread_log::{
    Base, Facts, Header, HeldPrompt, HeldPrompts, PersistedBinding, Record, Summary, SCHEMA_VERSION,
};
use ferrite_core::SessionEvent;
use ferrite_core::{transcript::Input, ThreadId};

mod activity;
mod base;
use base::Tracker;
mod documents;
pub use documents::{Document, Documents};
mod lanes;
pub use lanes::Change;
use lanes::Lanes;
mod log;
use log::Log;
pub use log::{CompletionFacts, ThreadWriter};
mod owing;
mod queue_file;
mod receipt;
pub use owing::Owing;
pub use receipt::{poll_all, wait_all, Receipt, Saved, Settles};
mod read_mark;
mod said;
pub use said::Said;
mod worker;
#[cfg(any(test, feature = "test-support"))]
pub use worker::lock as worker_lock;
use worker::Worker;
#[cfg(test)]
mod activity_tests;
#[cfg(test)]
pub(crate) mod compat_tests;
#[cfg(test)]
mod durability_tests;
#[cfg(test)]
mod held_tests;
#[cfg(test)]
mod revive_tests;
#[cfg(test)]
mod rewind_tests;
#[cfg(test)]
mod said_tests;

/// How far apart the store's marks sit, at least: what a peek or a reopen
/// reads back from the end of a log to find its facts.
const MARK_SPACING: u64 = 1024 * 1024;

/// How far `peek_first_prompt` reads before giving up: the first prompt
/// is normally the second line, and a log whose first prompt sits past
/// this much preamble is named by its number instead.
const FIRST_PROMPT_SCAN: usize = 64 * 1024;

/// How far back from a log's end `Store::last_activity` looks for a turn's
/// time before it settles for the file's modification time.
const ACTIVITY_SCAN: u64 = 512 * 1024;

/// Presence means the Thread had an open Pane when Ferrite last ran. Session
/// processes are deliberately not durable, but the operator's open/parked
/// choice is.
const OPEN_MARKER: &str = ".open";
const OPEN_STATE_MARKER: &str = ".open-state-v1";

/// The store's high-water mark: the id the next Thread takes. It only
/// rises, so a deleted Thread's id is never handed out again (ADR 0029).
const NEXT_ID: &str = "next-id";

/// The store's single-writer claim (ADR 0009): the process holding an
/// exclusive lock on this file is the only one that changes any log.
const CLAIM: &str = ".lock";

/// What a process that found the claim taken may still do, in its own words.
const READ_ONLY: &str = "another Ferrite has this store open, so this window can read \
     its Threads but not open, create or change them";

/// The ids a log's prompts were sent under, in order, as a replay meets
/// them: where a rewind cuts. It cuts at the *first* prompt sent under its
/// id — an older log can hold one prompt twice under the same id (its echo
/// taken for a queued prompt starting, fixed in a779f0e3), and the
/// rewind's own count then names only the echo. A prompt it cannot find
/// (no id kept) falls back to the count.
#[derive(Default)]
struct PromptIds(Vec<Option<String>>);

impl PromptIds {
    fn prompt(&mut self) {
        self.0.push(None);
    }

    /// The prompt just recorded was sent under `id`.
    fn observe(&mut self, id: &Option<String>) {
        if let Some(last) = self.0.last_mut().filter(|last| last.is_none()) {
            *last = id.clone();
        }
    }

    /// How many prompts stay after the rewind to `prompt`.
    fn cut(&mut self, prompt: &str, dropped: u64) -> usize {
        let keep = self
            .0
            .iter()
            .position(|id| id.as_deref() == Some(prompt))
            .unwrap_or_else(|| self.0.len().saturating_sub(dropped as usize));
        self.0.truncate(keep);
        keep
    }
}

/// How long a writer lets buffered records sit before an append makes them
/// durable anyway. Bounds what a crash can cost during a long-streaming turn;
/// short turns never reach it, flushing on their boundary instead.
const DEFAULT_FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

const UNWRITTEN_LIMIT: usize = 16 * 1024 * 1024;

/// The longest a written record waits for a full sync (ADR 0009). Barriers
/// at every boundary already survive a crash of Ferrite or the OS; this
/// bounds what a power cut can cost.
const FULL_SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// How far a sync reaches (ADR 0009).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncLevel {
    /// The log's writes so far reach the drive before any that follow:
    /// they survive a crash of Ferrite or the OS, and a power cut can lose
    /// only a suffix, never leave a hole. Cheap enough for every boundary.
    Barrier,
    /// The drive's own cache too (F_FULLFSYNC on macOS): the writes survive
    /// a power cut. Park, create, rewrite, and at least every 30 s.
    Full,
}

/// Sync one file to `level`. Plain `fsync` is never used on macOS: it does
/// not order writes, so a power cut could persist a later block without an
/// earlier one.
fn sync_file(file: &File, level: SyncLevel) -> io::Result<()> {
    pump::waits();
    match level {
        SyncLevel::Full => {
            #[cfg(any(test, feature = "test-support"))]
            let _disk = ferrite_core::disk::slow::sync(file);
            file.sync_data()
        }
        SyncLevel::Barrier => ferrite_core::disk::sync_ordered(file),
    }
}

/// A directory of Thread logs.
#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    flush_interval: std::time::Duration,
    /// How many bytes of a Thread's records may wait for the disk before
    /// the Session that says them is left to wait too.
    unwritten_limit: usize,
    full_sync_interval: std::time::Duration,
    /// How far apart marks sit, at least.
    mark_spacing: u64,
    /// What the Activity of a Thread read from this store retains: the
    /// default, or a test's small world. A replay base sits twice what it
    /// retains of Main before the end, so its window lies wholly after it.
    activity_limits: ferrite_core::activity::ActivityLimits,
    shared: std::sync::Arc<Shared>,
    documents: Documents,
    #[cfg(any(test, feature = "test-support"))]
    fail_create: bool,
    /// Held by a test: a large switch's exchanges are not read until it
    /// lets go, so the switch is seen pending however fast the read is.
    #[cfg(any(test, feature = "test-support"))]
    exchange_reads: Option<std::sync::Arc<std::sync::Mutex<()>>>,
}

/// What every handle this process opens on one store directory shares.
/// Two Ferrites on one store (a dev build beside the installed app) must
/// never both write: one could cut the other's records off a log or strand
/// its appends behind a rename. The first to open holds the claim; any other
/// reads and refuses to write.
struct Shared {
    /// Why this process may not write here, or `None` when it may.
    read_only: Option<String>,
    /// The derived summary cache (`Store::summary`), loaded on first use.
    summaries: std::sync::Mutex<Option<BTreeMap<u64, CachedSummary>>>,
    /// The id the next Thread takes, or why it could not be read.
    next_id: std::sync::Mutex<Result<u64, String>>,
    /// The Threads whose directories are here, or why they could not be
    /// listed. Read once: only the one that may write makes or deletes any.
    held: std::sync::Mutex<Result<std::collections::BTreeSet<ThreadId>, String>>,
    /// The Threads being deleted: listed no more, their files still going.
    going: std::sync::Mutex<std::collections::BTreeSet<ThreadId>>,
    /// Saves what is handed over, file by file.
    lanes: Lanes,
    requests: std::sync::Mutex<Requests>,
    /// Held while a marker is placed.
    placing: std::sync::Mutex<()>,
    /// The store's worker, started with its first writer.
    worker: std::sync::OnceLock<std::sync::Arc<Worker>>,
    /// What the worker synced and marked, in order, for tests.
    #[cfg(any(test, feature = "test-support"))]
    journal: std::sync::Mutex<Vec<(&'static str, u64)>>,
    /// Every byte read off a log, so tests can bound what a read costs.
    #[cfg(any(test, feature = "test-support"))]
    read_bytes: std::sync::atomic::AtomicU64,
    /// Syncs so far, barrier then full, so tests can see which one ran.
    #[cfg(any(test, feature = "test-support"))]
    syncs: [std::sync::atomic::AtomicU64; 2],
    #[cfg(any(test, feature = "test-support"))]
    faults: Faults,
}

/// Which Thread each keyed `thread.start` made (`Store::started_by`).
#[derive(Default)]
struct Requests {
    by_key: BTreeMap<String, ThreadId>,
    /// Whether the logs from before this process are among them.
    read: bool,
}

impl Shared {
    /// Every change to the store starts here: a read-only one refuses it.
    fn writable(&self) -> io::Result<()> {
        match &self.read_only {
            Some(reason) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                reason.clone(),
            )),
            None => Ok(()),
        }
    }

    /// Sync `file` to `level`, counted for tests.
    fn sync(&self, file: &File, level: SyncLevel) -> io::Result<()> {
        sync_file(file, level)?;
        self.synced(level);
        Ok(())
    }

    fn synced(&self, _level: SyncLevel) {
        #[cfg(any(test, feature = "test-support"))]
        self.syncs[_level as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Put an empty file at `path`, synced. One already there says all it
    /// can: nothing is written or synced for it. So one whose sync failed
    /// is taken away again, and nobody finds it before that is known.
    fn place_marker(&self, path: &Path) -> io::Result<()> {
        pump::waits();
        let _placing = worker::lock(&self.placing);
        match File::create_new(path) {
            Ok(marker) => self.sync_marker(&marker).inspect_err(|_| {
                let _ = fs::remove_file(path);
            }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn sync_marker(&self, marker: &File) -> io::Result<()> {
        self.sync(marker, SyncLevel::Barrier)?;
        #[cfg(any(test, feature = "test-support"))]
        if self.faults.fail_marker.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(io::Error::other("injected marker sync failure"));
        }
        Ok(())
    }

    /// The store's worker, started on first use.
    fn worker(self: &std::sync::Arc<Self>) -> std::sync::Arc<Worker> {
        self.worker
            .get_or_init(|| Worker::start(std::sync::Arc::downgrade(self)))
            .clone()
    }

    /// A sync the worker runs: where a test can slow or fail it.
    fn sync_in_worker(&self, file: &File, level: SyncLevel) -> io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let delay = *worker::lock(&self.faults.sync_delay);
            std::thread::sleep(delay);
            self.faults.panic_if(&self.faults.panic_sync);
            if self
                .faults
                .fail_sync
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(io::Error::other("injected sync failure"));
            }
        }
        self.sync(file, level)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn journal(&self, what: &'static str, at: u64) {
        worker::lock(&self.journal).push((what, at));
    }
}

/// Failures a test can switch on for every handle on one store.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct Faults {
    /// Fail replacing a log at this step.
    pub replace_fails_at: std::sync::Mutex<Option<ReplaceStep>>,
    /// Fail an amendment or handover after its line is written, before
    /// it is synced.
    pub fail_commit: std::sync::atomic::AtomicBool,
    /// And then fail taking it back off the log.
    pub fail_rollback: std::sync::atomic::AtomicBool,
    /// Write half of what a log is handed, and refuse the rest.
    pub tear_flush: std::sync::atomic::AtomicBool,
    /// Slow every sync the worker runs by this much.
    pub sync_delay: std::sync::Mutex<std::time::Duration>,
    /// Fail every sync the worker runs.
    pub fail_sync: std::sync::atomic::AtomicBool,
    /// Fail syncing a marker once it is made.
    pub fail_marker: std::sync::atomic::AtomicBool,
    /// Panic whoever writes a log.
    pub panic_writer: std::sync::atomic::AtomicBool,
    /// Panic whoever syncs one.
    pub panic_sync: std::sync::atomic::AtomicBool,
}

/// The steps of putting a rewritten log in place, for fault injection.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceStep {
    /// Mid-write of the new file: a crash leaves half of it behind.
    Write,
    /// Syncing the new file.
    Sync,
    /// Renaming it over the log.
    Rename,
    /// Making the rename durable.
    Durable,
}

#[cfg(any(test, feature = "test-support"))]
impl Faults {
    fn panic_if(&self, set: &std::sync::atomic::AtomicBool) {
        assert!(!set.load(std::sync::atomic::Ordering::Relaxed), "injected panic");
    }

    pub fn fail_replace_at(&self, step: Option<ReplaceStep>) {
        *self
            .replace_fails_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = step;
    }
}

/// One Thread's files where nothing can remove them until this drops:
/// deleting the Thread fails as it does while another program holds its
/// log. On Windows its log is held open unshared; on Unix its directory is
/// read-only.
#[cfg(any(test, feature = "test-support"))]
pub struct Pinned {
    #[cfg(windows)]
    _log: File,
    #[cfg(unix)]
    dir: PathBuf,
}

#[cfg(any(test, feature = "test-support"))]
impl Pinned {
    /// Pin `thread`'s files in the store at `store`.
    pub fn new(store: &Path, thread: ThreadId) -> io::Result<Self> {
        let dir = store.join(thread.to_string());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const SHARING_VIOLATION: i32 = 32;
            // The worker may still be finishing a park's mark: wait for it
            // to let go.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                match OpenOptions::new().read(true).share_mode(0).open(dir.join("log.jsonl")) {
                    Ok(_log) => return Ok(Self { _log }),
                    Err(error)
                        if error.raw_os_error() == Some(SHARING_VIOLATION)
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))?;
            Ok(Self { dir })
        }
    }
}

#[cfg(all(unix, any(test, feature = "test-support")))]
impl Drop for Pinned {
    fn drop(&mut self) {
        pump::waits();
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755));
    }
}

/// Take the claim on `dir` for this process, or say why another holds it.
/// A claim once taken is kept until the process exits: if it lapsed when
/// the last handle dropped, a reopen racing that drop (or a second Ferrite)
/// could find it taken, or take it, in between.
fn claim(dir: &Path, key: &DirKey) -> io::Result<Option<String>> {
    pump::waits();
    use std::sync::{Mutex, PoisonError};
    static CLAIMED: Mutex<BTreeMap<DirKey, File>> = Mutex::new(BTreeMap::new());
    let mut claimed = CLAIMED.lock().unwrap_or_else(PoisonError::into_inner);
    if claimed.contains_key(key) {
        return Ok(None);
    }
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(CLAIM))?;
    match lock.try_lock() {
        Ok(()) => {
            claimed.insert(key.to_owned(), lock);
            Ok(None)
        }
        Err(fs::TryLockError::WouldBlock) => Ok(Some(READ_ONLY.to_string())),
        // A filesystem without locks cannot hold the claim; this process
        // writes as Ferrite always did there.
        Err(fs::TryLockError::Error(error)) if error.kind() == io::ErrorKind::Unsupported => {
            Ok(None)
        }
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}

impl Shared {
    fn new(dir: &Path, read_only: Option<String>) -> Self {
        Self {
            read_only,
            summaries: std::sync::Mutex::new(None),
            next_id: std::sync::Mutex::new(next_id(dir).map_err(|error| error.to_string())),
            held: std::sync::Mutex::new(list(dir).map_err(|error| error.to_string())),
            going: Default::default(),
            requests: Default::default(),
            placing: Default::default(),
            lanes: Lanes::default(),
            worker: std::sync::OnceLock::new(),
            #[cfg(any(test, feature = "test-support"))]
            journal: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            read_bytes: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            syncs: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            faults: Faults::default(),
        }
    }

    /// The one `Shared` for `dir` in this process, keyed by what the
    /// directory is rather than how it is spelled.
    fn of(dir: &Path) -> io::Result<std::sync::Arc<Self>> {
        use std::sync::{Arc, PoisonError, Weak};
        let key = dir_key(dir)?;
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(shared) = open.get(&key).and_then(Weak::upgrade) {
            return Ok(shared);
        }
        open.retain(|_, shared| shared.strong_count() > 0);
        let shared = Arc::new(Self::new(dir, claim(dir, &key)?));
        open.insert(key, Arc::downgrade(&shared));
        Ok(shared)
    }
}

/// Every store this process has open, by what its directory is.
static OPEN: std::sync::Mutex<BTreeMap<DirKey, std::sync::Weak<Shared>>> =
    std::sync::Mutex::new(BTreeMap::new());

/// What a panic must not lose: every record any open store has accepted
/// and not yet written goes into its log now, on the panicking thread. A
/// log that thread is writing is left as it is. Install with
/// `install_panic_rescue`.
pub fn rescue_after_panic() {
    rescue(None);
}

/// `rescue_after_panic` before whatever panic hook was installed.
pub fn install_panic_rescue() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        rescue_after_panic();
        previous(info);
    }));
}

/// Write what every writer of the stores in `only` (all, for `None`) holds.
fn rescue(only: Option<&Path>) {
    let only = only.and_then(|dir| dir_key(dir).ok());
    let stores: Vec<_> = worker::lock(&OPEN)
        .iter()
        .filter(|(key, _)| only.as_ref().is_none_or(|only| only == *key))
        .filter_map(|(_, shared)| shared.upgrade())
        .collect();
    for shared in stores {
        let Some(worker) = shared.worker.get() else {
            continue;
        };
        let logs = worker.queue().logs();
        for log in logs {
            log.rescue();
        }
    }
}

#[cfg(unix)]
type DirKey = (u64, u64);

/// A directory's device and inode: the same for every path that names it.
#[cfg(unix)]
fn dir_key(dir: &Path) -> io::Result<DirKey> {
    pump::waits();
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(dir)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
type DirKey = PathBuf;

#[cfg(not(unix))]
fn dir_key(dir: &Path) -> io::Result<DirKey> {
    pump::waits();
    dunce::canonicalize(dir)
}

/// The Threads whose directories are in `dir`.
fn list(dir: &Path) -> io::Result<std::collections::BTreeSet<ThreadId>> {
    ferrite_core::disk::asks();
    let mut held = std::collections::BTreeSet::new();
    for entry in fs::read_dir(dir)? {
        if let Ok(number) = entry?.file_name().to_string_lossy().parse::<u64>() {
            held.insert(ThreadId::new(number));
        }
    }
    Ok(held)
}

/// The id the next Thread in `dir` takes: the high-water mark, or one past
/// the Threads it holds where that is higher.
fn next_id(dir: &Path) -> io::Result<u64> {
    pump::waits();
    let path = dir.join(NEXT_ID);
    let marked = match fs::read_to_string(&path) {
        Ok(text) => text.trim().parse::<u64>().map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: {error}", path.display()),
            )
        })?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 1,
        Err(error) => return Err(error),
    };
    let mut next = marked;
    for entry in fs::read_dir(dir)? {
        if let Ok(held) = entry?.file_name().to_string_lossy().parse::<u64>() {
            next = next.max(held + 1);
        }
    }
    Ok(next)
}

/// The derived summary cache beside the logs: counts for pre-13 logs that
/// would otherwise be replayed whole for every parked row.
const SUMMARIES: &str = "summaries.json";

/// One cached count, valid while its log is unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSummary {
    stamp: (u64, u128),
    summary: Summary,
}

/// What identifies a log's contents cheaply: its length and modification
/// time in nanoseconds.
fn log_stamp(path: &Path) -> Option<(u64, u128)> {
    pump::waits();
    let meta = fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), modified))
}

/// A name for a file written beside a log and renamed over it. Never a
/// shared name: two writers must not truncate each other's temp file.
fn temp_beside(path: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{name}.tmp-{}-{n}", std::process::id()))
}

/// A Thread's log as it stood when `Store::log_at` was asked, to be read on
/// another thread: what was accepted by then may still be on its way there.
pub struct LogAt {
    thread: ThreadId,
    store: Store,
    through: std::sync::mpsc::Receiver<io::Result<log::Through>>,
}

impl LogAt {
    /// All of it. Waits for the disk to have it.
    fn whole(self) -> Result<ThreadSnapshot, LoadError> {
        let len = written(&self.through)?.len;
        read_whole(self.thread, self.store.read_log(self.thread)?, len)
    }

    /// What a revive would read of the log: from its base when it can be
    /// trusted, else all of it. Waits for the disk to have it.
    pub fn load(self) -> Result<Replay, LoadError> {
        let LogAt {
            thread,
            store,
            through,
        } = self;
        let log::Through { len, base, facts } = written(&through)?;
        let mut file = store.read_log(thread)?;
        if let Some(base) = &base {
            if let Some((records, _, evict)) =
                read_from(file.try_clone()?, base, len, store.base_cost())?
            {
                return Ok(Replay {
                    snapshot: ThreadSnapshot::of(thread, facts, records),
                    evict,
                });
            }
            file.seek(io::SeekFrom::Start(0))?;
        }
        Ok(Replay {
            snapshot: read_whole(thread, file, len)?,
            evict: Vec::new(),
        })
    }
}

fn read_whole(thread: ThreadId, log: LogRead, len: u64) -> Result<ThreadSnapshot, LoadError> {
    let mut bytes = Vec::new();
    log.take(len).read_to_end(&mut bytes)?;
    Ok(parse(thread, &bytes)?.snapshot)
}

/// Wait until a log is written as far as `through` was asked for.
fn written(through: &std::sync::mpsc::Receiver<io::Result<log::Through>>) -> io::Result<log::Through> {
    pump::waits();
    through
        .recv()
        .unwrap_or_else(|_| Err(io::Error::other("its log was let go")))
}

/// The records a replay from `base` needs: the carried ones, read by
/// offset, then the log from the base to `end`. `None` when the base
/// cannot be trusted (an offset that is not a whole record), and the
/// caller reads the whole log instead.
#[allow(clippy::type_complexity)]
fn read_from(
    log: LogRead,
    base: &Base,
    end: u64,
    base_cost: u64,
) -> Result<Option<(Vec<Record>, Tracker, Vec<String>)>, LoadError> {
    use std::io::BufRead;
    // Small records mostly, read in log order: skip ahead within what
    // is buffered rather than seek and refill for each one.
    let mut file = io::BufReader::with_capacity(1024, log);
    let mut position = 0;
    let go_to = |file: &mut io::BufReader<LogRead>, position: u64, at: u64| {
        if at >= position && at - position <= file.buffer().len() as u64 {
            file.seek_relative((at - position) as i64)
        } else {
            file.seek(io::SeekFrom::Start(at)).map(|_| ())
        }
    };
    let mut tracker = Tracker::new(base_cost);
    let mut records = Vec::new();
    let mut evict = Vec::new();
    let mut line = Vec::new();
    for at in &base.carry {
        line.clear();
        go_to(&mut file, position, *at)?;
        position = *at + file.read_until(b'\n', &mut line)? as u64;
        let Ok(record) = serde_json::from_slice::<Record>(&line) else {
            return Ok(None);
        };
        if record.is_bookkeeping() || *at >= base.at {
            return Ok(None);
        }
        if let Record::Activity { observation } = &record {
            evict.extend(observation.children().map(str::to_string));
        }
        tracker.seed(*at, &record);
        records.push(record);
    }
    tracker.idle();
    go_to(&mut file, position, base.at)?;
    let mut at = base.at;
    while at < end {
        line.clear();
        let read = file.read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Record>(&line) else {
            return Ok(None);
        };
        if at == base.at && !matches!(record, Record::Prompt { .. }) {
            return Ok(None);
        }
        tracker.observe(at, &record);
        if !record.is_bookkeeping() {
            records.push(record);
        }
        at += read as u64;
    }
    evict.sort_unstable();
    evict.dedup();
    Ok(Some((records, tracker, evict)))
}

/// A log opened for reading. Every read of a log goes through one, so
/// tests can count what a peek or a revive actually pulls off the disk.
struct LogRead {
    file: File,
    #[cfg(any(test, feature = "test-support"))]
    shared: std::sync::Arc<Shared>,
}

impl LogRead {
    /// The same log, read again; the two share a position.
    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
            #[cfg(any(test, feature = "test-support"))]
            shared: self.shared.clone(),
        })
    }
}

impl Read for LogRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buf)?;
        #[cfg(any(test, feature = "test-support"))]
        self.shared
            .read_bytes
            .fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(read)
    }
}

impl Seek for LogRead {
    fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

/// A log's lines read from its end backwards (`Store::backwards`).
struct Backwards {
    file: LogRead,
    floor: u64,
    /// Where the bytes in `pending` begin in the file.
    start: u64,
    /// Bytes read but not yet yielded: the tail of an unfinished line.
    pending: Vec<u8>,
    done: bool,
}

impl Iterator for Backwards {
    type Item = (u64, Vec<u8>);

    fn next(&mut self) -> Option<Self::Item> {
        const CHUNK: u64 = 64 * 1024;
        if self.done {
            return None;
        }
        loop {
            if let Some(at) = self.pending.iter().rposition(|byte| *byte == b'\n') {
                let line = self.pending.split_off(at + 1);
                self.pending.pop(); // the newline before it
                return Some((self.start + at as u64 + 1, line));
            }
            if self.start <= self.floor {
                self.done = true;
                return Some((self.floor, std::mem::take(&mut self.pending)));
            }
            // Read the chunk before what is pending; a line longer than any
            // chunk just takes more of them.
            let from = self.start.saturating_sub(CHUNK).max(self.floor);
            let mut chunk = vec![0; (self.start - from) as usize];
            let read = self
                .file
                .seek(io::SeekFrom::Start(from))
                .and_then(|_| self.file.read_exact(&mut chunk));
            if read.is_err() {
                self.done = true;
                return None;
            }
            chunk.extend_from_slice(&self.pending);
            self.pending = chunk;
            self.start = from;
        }
    }
}

impl Store {
    /// Bind a store to `dir`, creating it if it does not exist.
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        Self::with_flush_interval(dir, DEFAULT_FLUSH_INTERVAL)
    }

    /// `open`, waiting up to `wait` for another process's claim on `dir`
    /// to be let go: Windows lets go of an exited process's locks a moment
    /// after its exit is signalled. Read-only once `wait` has passed.
    pub fn open_within(dir: impl AsRef<Path>, wait: std::time::Duration) -> io::Result<Self> {
        let until = std::time::Instant::now() + wait;
        loop {
            let store = Self::open(&dir)?;
            if store.read_only().is_none() || std::time::Instant::now() >= until {
                return Ok(store);
            }
            drop(store);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// `open`, with the writers' flush interval chosen by the caller.
    pub fn with_flush_interval(
        dir: impl AsRef<Path>,
        flush_interval: std::time::Duration,
    ) -> io::Result<Self> {
        pump::waits();
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let shared = Shared::of(&dir)?;
        Ok(Self::with_shared(dir, flush_interval, shared))
    }

    fn with_shared(
        dir: PathBuf,
        flush_interval: std::time::Duration,
        shared: std::sync::Arc<Shared>,
    ) -> Self {
        Self {
            dir,
            flush_interval,
            unwritten_limit: UNWRITTEN_LIMIT,
            full_sync_interval: FULL_SYNC_INTERVAL,
            mark_spacing: MARK_SPACING,
            activity_limits: ferrite_core::activity::ActivityLimits::default(),
            documents: Documents::new(shared.clone()),
            shared,
            #[cfg(any(test, feature = "test-support"))]
            fail_create: false,
            #[cfg(any(test, feature = "test-support"))]
            exchange_reads: None,
        }
    }

    /// Why this process may only read the store — another Ferrite holds its
    /// claim — or `None` when it may write.
    pub fn read_only(&self) -> Option<&str> {
        self.shared.read_only.as_deref()
    }

    fn writable(&self) -> io::Result<()> {
        self.shared.writable()
    }

    /// The small documents beside the logs, saved by this store's writer.
    pub fn documents(&self) -> &Documents {
        &self.documents
    }

    /// Browser metadata belongs to this store and shares its writer claim.
    pub fn load_browser(&self) -> io::Result<Option<ferrite_core::browser::Saved>> {
        let Some(bytes) = lanes::read_file(&self.dir.join("browser-tabs.json"))? else {
            return Ok(None);
        };
        let saved: ferrite_core::browser::Saved = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        ferrite_core::browser::Service::restore(saved.clone())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Some(saved))
    }

    /// Refuse to overwrite malformed or future metadata; a failed save leaves
    /// the previous file intact, just like the store's other replacements.
    pub fn save_browser(&self, saved: &ferrite_core::browser::Saved) -> io::Result<()> {
        self.writable()?;
        self.load_browser()?;
        ferrite_core::browser::Service::restore(saved.clone())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let bytes = serde_json::to_vec(saved).map_err(io::Error::other)?;
        replace_file(&self.dir.join("browser-tabs.json"), &bytes)
    }

    /// Bytes read off logs so far, by this store and every handle sharing it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bytes_read(&self) -> u64 {
        self.shared
            .read_bytes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn faults(&self) -> &Faults {
        &self.shared.faults
    }

    /// Syncs run so far on this store: (barriers, full syncs).
    #[cfg(any(test, feature = "test-support"))]
    pub fn syncs(&self) -> (u64, u64) {
        let count = |level: SyncLevel| {
            self.shared.syncs[level as usize].load(std::sync::atomic::Ordering::Relaxed)
        };
        (count(SyncLevel::Barrier), count(SyncLevel::Full))
    }

    /// Marks this far apart at least, and replay bases sized for an
    /// Activity with these limits: a small world for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn scaled(
        mut self,
        mark_spacing: u64,
        limits: ferrite_core::activity::ActivityLimits,
    ) -> Self {
        self.mark_spacing = mark_spacing;
        self.activity_limits = limits;
        self
    }

    /// Threads read from this store retain this much: small limits let a
    /// test reach the retention caps cheaply.
    pub fn with_activity_limits(mut self, limits: ferrite_core::activity::ActivityLimits) -> Self {
        self.activity_limits = limits;
        self
    }

    /// What the Activity of a Thread read from this store retains.
    pub fn activity_limits(&self) -> ferrite_core::activity::ActivityLimits {
        self.activity_limits
    }

    /// The Main cost a replay base must have after it.
    fn base_cost(&self) -> u64 {
        2 * self.activity_limits.content_bytes_per_subject as u64
    }

    /// A switch's exchanges read on a thread of their own wait for `hold`
    /// to be let go.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_exchange_reads(
        mut self,
        hold: std::sync::Arc<std::sync::Mutex<()>>,
    ) -> Self {
        self.exchange_reads = Some(hold);
        self
    }

    /// How much of a Thread's records may wait for the disk, small enough
    /// for a test to reach.
    #[cfg(any(test, feature = "test-support"))]
    pub fn holding_at_most(mut self, bytes: usize) -> Self {
        self.unwritten_limit = bytes;
        self
    }

    /// The writers' longest wait for a full sync, shortened for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn full_sync_every(mut self, interval: std::time::Duration) -> Self {
        self.full_sync_interval = interval;
        self
    }

    /// The one log of Thread `id`: the one still followed, whoever held it
    /// last, or a new one nobody has opened yet.
    fn log(&self, id: ThreadId) -> std::sync::Arc<Log> {
        let path = self.log_path(id);
        self.shared
            .worker()
            .log_or(&path, || Log::unopened(self, path.clone(), None))
    }

    /// Wait until what was handed over for a Thread's log is on disk
    /// (`settle_parked`).
    fn settle(&self, id: ThreadId) -> io::Result<()> {
        let path = self.log_path(id);
        self.shared.lanes.wait(|lane| lane == path, None);
        self.settle_parked(id)
    }

    /// Wait until a parked Thread's log is as its park left it: the open
    /// marker gone and the final mark written. A failed sync there is this
    /// read's error — what the park could not save, a revive must not hide.
    fn settle_parked(&self, id: ThreadId) -> io::Result<()> {
        let Some(worker) = self.shared.worker.get() else {
            return Ok(());
        };
        let path = self.log_path(id);
        loop {
            let parking: Vec<_> = worker
                .held()
                .iter()
                .filter(|log| log.path() == path)
                .filter_map(|log| log.parking())
                .collect();
            if let Some(failure) = parking.iter().flatten().next() {
                return Err(io::Error::other(format!(
                    "history could not be saved: {failure}"
                )));
            }
            if parking.is_empty() {
                return Ok(());
            }
            worker.wait_pass(std::time::Duration::from_millis(50));
        }
    }

    /// The process is quitting (E1): write every record any writer of this
    /// store has accepted — always, however long the disk takes — then end
    /// each log in a mark and sync it through the drive's cache, waiting at
    /// most `deadline` for those syncs. Open markers stay: the next launch
    /// reopens what was open. A writer that cannot write keeps what it holds
    /// in `log.pending-<pid>-<n>.jsonl` beside its log, which the next
    /// revive reports. A document still unsaved at the deadline stays whole
    /// as it was, and whoever changed it was never told it was saved.
    pub fn quit(&self, deadline: std::time::Duration) {
        let logs = self
            .shared
            .worker
            .get()
            .map(|worker| worker.queue().logs())
            .unwrap_or_default();
        let unmade: Vec<_> = logs.iter().filter(|log| !log.quit()).collect();
        let until = std::time::Instant::now() + deadline;
        self.shared.lanes.wait(|_| true, Some(until));
        for log in unmade {
            log.quit();
        }
        let Some(worker) = self.shared.worker.get() else {
            return;
        };
        worker.poke();
        while std::time::Instant::now() < until && logs.iter().any(|log| !log.finished()) {
            worker.wait_pass(std::time::Duration::from_millis(10));
        }
    }

    /// Whether a document handed over is not on disk yet.
    pub fn saving(&self) -> bool {
        self.shared.lanes.busy()
    }

    /// Everything buffered in every log and every document handed over,
    /// written, no log ended or synced: what this process reads back once
    /// it `exec`s into the Server that replaces it, the Store going on as
    /// before should `exec` fail. A log that cannot be written keeps no
    /// other from being written; the first such failure is the error.
    pub fn flush(&self) -> io::Result<()> {
        self.shared.lanes.wait(|_| true, None);
        let Some(worker) = self.shared.worker.get() else {
            return Ok(());
        };
        // Collected first: a log that is written takes the queue's lock to
        // poke the worker, so it must not be held here.
        let logs = worker.queue().logs();
        logs.iter().map(|log| log.write()).fold(Ok(()), Result::and)
    }

    /// Records a writer could not write before Ferrite last quit, kept
    /// beside this Thread's log (`quit`).
    pub fn pending_records(&self, id: ThreadId) -> Vec<PathBuf> {
        pump::waits();
        let Ok(entries) = fs::read_dir(self.dir.join(id.to_string())) else {
            return Vec::new();
        };
        let mut pending: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("log.pending-"))
            })
            .collect();
        pending.sort();
        pending
    }

    /// The `queue.json` of this Thread that could not be moved into its log,
    /// open: the prompts it holds are nowhere else.
    pub fn unread_queue(&self, id: ThreadId) -> Option<PathBuf> {
        let log = self.log_path(id);
        // One that reads was moved, and a crash kept it from going.
        queue_file::read(&log, Provider::Claude).is_err().then(|| queue_file::path(&log))
    }

    /// Write what the writers of this store hold, as a panic would.
    #[cfg(any(test, feature = "test-support"))]
    pub fn rescue(&self) {
        rescue(Some(&self.dir));
    }

    /// Wait until every park's open marker is gone: what the open state
    /// says must be what the operator last did.
    fn settle_markers(&self) {
        let Some(worker) = self.shared.worker.get() else {
            return;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while worker.held().iter().any(|log| log.marked_open())
            && std::time::Instant::now() < deadline
        {
            worker.wait_pass(std::time::Duration::from_millis(20));
        }
    }

    /// Wait until the worker has synced everything written so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settle_all(&self) {
        self.shared.lanes.wait(|_| true, None);
        let Some(worker) = self.shared.worker.get() else {
            return;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            let let_go = worker.held().is_empty();
            let logs = worker.queue().logs();
            if let_go && logs.iter().all(|log| log.settled()) {
                return;
            }
            worker.wait_pass(std::time::Duration::from_millis(20));
        }
        panic!("the store's worker did not settle");
    }

    /// What the worker synced and marked, in order.
    #[cfg(any(test, feature = "test-support"))]
    pub fn journal(&self) -> Vec<(&'static str, u64)> {
        worker::lock(&self.shared.journal).clone()
    }

    /// Open one Thread's log for reading.
    fn read_log(&self, id: ThreadId) -> io::Result<LogRead> {
        pump::waits();
        Ok(LogRead {
            file: File::open(self.log_path(id))?,
            #[cfg(any(test, feature = "test-support"))]
            shared: self.shared.clone(),
        })
    }

    /// How long one Thread's log is and when it was last written: the same
    /// while nothing was added to it.
    fn log_stat(&self, id: ThreadId) -> io::Result<(u64, SystemTime)> {
        pump::waits();
        let log = fs::metadata(self.log_path(id))?;
        Ok((log.len(), log.modified()?))
    }

    /// One Thread's whole log, as bytes.
    fn read_whole_log(&self, id: ThreadId) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.read_log(id)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_create(mut self) -> Self {
        self.fail_create = true;
        self
    }

    /// Mint a new Thread from an already-resolved workspace binding. The
    /// Thread is durable before this returns (`begin` does not wait). The
    /// store runs no git and places no paths (worktree placement is the
    /// registry's, #29): it only writes the resolved truth down.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create(
        &self,
        provider: Provider,
        project: Option<ProjectId>,
        binding: WorkspaceBinding,
    ) -> io::Result<(ThreadId, ThreadWriter)> {
        self.create_with(Facts {
            workspace: Some(PersistedBinding::from_live(&binding)),
            project_id: project,
            ..Facts::of(provider)
        })
    }

    /// `begin`, waiting for the disk.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn create_with(&self, facts: Facts) -> io::Result<(ThreadId, ThreadWriter)> {
        let (id, writer, made) = self.begin(facts, false, Vec::new())?;
        made.wait().map_err(io::Error::other)?;
        Ok((id, writer))
    }

    /// A new Thread born with `facts`, its open marker placed when it is
    /// `open`. Its log is made on its own lane, once every one of `after` is
    /// on disk: the receipt says when the Thread is durable, and a refusal
    /// leaves none of it.
    pub(crate) fn begin(
        &self,
        facts: Facts,
        open: bool,
        mut after: Vec<Receipt>,
    ) -> io::Result<(ThreadId, ThreadWriter, Receipt)> {
        self.writable()?;
        let (id, raised) = self.mint()?;
        after.push(raised);
        let path = self.log_path(id);
        let log = self.shared.worker().log_or(&path, || {
            Log::unopened(self, path.clone(), Some(facts.clone()))
        });
        let writer = log.owned();
        if let Some(request) = &facts.request {
            worker::lock(&self.shared.requests).by_key.insert(request.clone(), id);
        }
        let (store, made) = (self.clone(), log);
        let receipt = self.shared.lanes.promise(
            &self.shared,
            path,
            after,
            Box::new(move |ready| {
                let making = ready
                    .map_err(io::Error::other)
                    .and_then(|()| store.make(id, facts, open, &made));
                making.inspect_err(|error| {
                    store.forget_request(id);
                    made.close(&error.to_string());
                })
            }),
        )?;
        Ok((id, writer, receipt))
    }

    /// Make the directory and the log of a new Thread, synced, or neither.
    fn make(&self, id: ThreadId, facts: Facts, open: bool, log: &Log) -> io::Result<()> {
        pump::waits();
        let dir = self.dir.join(id.to_string());
        fs::create_dir(&dir)?;
        let make = || {
            let mut file = OpenOptions::new()
                .create_new(true)
                .append(true)
                .open(log.path())?;
            let header = line(&Header::of(facts.clone()))?;
            file.write_all(header.as_bytes())?;
            self.shared.sync(&file, SyncLevel::Full)?;
            if open {
                self.mark_open(id)?;
            }
            log.open(
                self,
                file,
                Tail {
                    facts: facts.clone(),
                    len: header.len() as u64,
                    written: SystemTime::now(),
                    last_mark: None,
                    mark_len: 0,
                    summary: Some(Summary::default()),
                    tracker: Some(Tracker::new(self.base_cost())),
                    base: None,
                },
            )
        };
        make()
            .inspect(|()| self.holds(id, true))
            .inspect_err(|_| {
                let _ = fs::remove_dir_all(&dir);
            })
    }

    /// A new parked Thread holding `history`, written on its own lane once
    /// every one of `after` is on disk: whole, or none of it if the disk
    /// refuses.
    pub(crate) fn adopt(
        &self,
        facts: Facts,
        history: Vec<Record>,
        mut after: Vec<Receipt>,
    ) -> io::Result<(ThreadId, Receipt)> {
        let (id, raised) = self.mint()?;
        after.push(raised);
        Ok((id, self.write_new(id, facts, history, after)?))
    }

    /// `adopt`, as the minted `id`.
    fn write_new(
        &self,
        id: ThreadId,
        facts: Facts,
        history: Vec<Record>,
        after: Vec<Receipt>,
    ) -> io::Result<Receipt> {
        self.writable()?;
        let store = self.clone();
        self.shared.lanes.promise(
            &self.shared,
            self.log_path(id),
            after,
            Box::new(move |ready| {
                ready.map_err(io::Error::other)?;
                store.write_whole(id, facts, &history)
            }),
        )
    }

    /// Write the log of a new Thread holding `history`, ending in a mark.
    fn write_whole(&self, id: ThreadId, facts: Facts, history: &[Record]) -> io::Result<()> {
        pump::waits();
        let mut log = line(&Header::of(facts.clone()))?;
        let mut summary = Summary::default();
        let mut tracker = Tracker::new(self.base_cost());
        for record in history {
            tracker.observe(log.len() as u64, record);
            summary.observe(record);
            log.push_str(&line(record)?);
        }
        log.push_str(&line(&Record::Mark {
            facts,
            prev: None,
            summary: Some(summary),
            base: tracker.base(),
        })?);
        let dir = self.dir.join(id.to_string());
        fs::create_dir(&dir)?;
        self.replace(id, log.as_bytes())
            .map(|_| self.holds(id, true))
            .inspect_err(|_| {
                let _ = fs::remove_dir_all(&dir);
            })
    }

    /// Thread `id`'s directory is made, or gone.
    fn holds(&self, id: ThreadId, held: bool) {
        if let Ok(threads) = &mut *worker::lock(&self.shared.held) {
            match held {
                true => threads.insert(id),
                false => threads.remove(&id),
            };
        }
    }

    /// `write_fork`, as a Thread minted here.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fork(
        &self,
        source: LogAt,
        prompt: Option<&str>,
        native: Option<&ResumePoint>,
    ) -> Result<ThreadId, LoadError> {
        let minted = self.mint()?;
        let id = minted.0;
        self.write_fork(minted, source, prompt, native)?;
        Ok(id)
    }

    /// Write the minted Thread, holding `source`'s conversation since its
    /// last reset up to the prompt `prompt` names, without it (all of it for
    /// `None`): `source`'s facts but its title, and its records but the
    /// provider conversation ids they name — the fork takes up `native`
    /// instead, or starts afresh. It waits for the disk.
    pub(crate) fn write_fork(
        &self,
        (id, raised): (ThreadId, Receipt),
        source: LogAt,
        prompt: Option<&str>,
        native: Option<&ResumePoint>,
    ) -> Result<(), LoadError> {
        let snapshot = source.whole()?;
        let records = &snapshot.records;
        let cut = match prompt {
            None => records.len(),
            Some(prompt) => {
                let observed = records
                    .iter()
                    .rposition(|record| {
                        matches!(record, Record::PromptObservation { prompt_id: Some(id), .. } if id == prompt)
                    })
                    .ok_or_else(|| io::Error::other("that prompt is not in the Thread's log"))?;
                records[..observed]
                    .iter()
                    .rposition(|record| matches!(record, Record::Prompt { .. }))
                    .unwrap_or(observed)
            }
        };
        let start = records[..cut]
            .iter()
            .rposition(|record| {
                matches!(
                    record,
                    Record::ConversationReset { .. } | Record::Handover { .. }
                )
            })
            .map_or(0, |at| at + 1);
        // A fork is the operator's own, whoever's its source was, and
        // started here: no other start's key finds it, and it watches
        // nothing and follows no Delegate: a watch's wakes and a
        // Delegate's are its source's agent's.
        let facts = Facts {
            snooze: None,
            title: None,
            owner: None,
            delegated_from: None,
            request: None,
            cap: None,
            pr_watch: Default::default(),
            delegates: Default::default(),
            ..snapshot.facts()
        };
        if facts.workspace.is_none() {
            return Err(io::Error::other("the Thread records no checkout to fork into").into());
        }
        let history = records[start..cut]
            .iter()
            // What starts the next Session, and what waits to be sent, are
            // the source's own.
            .filter(|record| record.replays() && !matches!(record, Record::Init { .. }))
            .cloned()
            .chain(native.map(ResumePoint::record))
            .collect();
        let made = self.write_new(id, facts, history, vec![raised])?;
        made.wait().map_err(io::Error::other)?;
        Ok(())
    }

    /// Take the next Thread id. Ids are never reused: the high-water mark is
    /// on disk before the Thread's directory exists, which waits for the
    /// receipt, so a crash can skip an id but never hand one out twice.
    pub(crate) fn mint(&self) -> io::Result<(ThreadId, Receipt)> {
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_create {
            return Err(io::Error::other("stub refused Thread creation"));
        }
        let mut next = worker::lock(&self.shared.next_id);
        let id = next
            .as_mut()
            .map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why.clone()))?;
        let raised = self.documents.unasked().promise(
            self.dir.join(NEXT_ID),
            Change::Whole((*id + 1).to_string().into_bytes()),
            Vec::new(),
        )?;
        let minted = ThreadId::new(*id);
        *id += 1;
        Ok((minted, raised))
    }

    /// Where the store keeps its files — what the registry binds to, so the
    /// registry file and the central worktree layout live beside the Thread
    /// logs (#29).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Remove one Thread entirely: its log, its directory, everything in it.
    /// The caller settles the worktree's fate first — anything still under
    /// the Thread's directory goes with it.
    pub fn delete(&self, id: ThreadId) -> io::Result<()> {
        self.begin_delete(id)?.wait().map_err(io::Error::other)
    }

    /// `delete`, not waiting for the disk: the Thread is listed no more, and
    /// again if the disk refuses.
    pub fn begin_delete(&self, id: ThreadId) -> io::Result<Receipt> {
        self.writable()?;
        let dir = self.dir.join(id.to_string());
        worker::lock(&self.shared.going).insert(id);
        self.shared.lanes.forget(&dir);
        let (store, path) = (self.clone(), self.log_path(id));
        self.shared.lanes.promise(
            &self.shared,
            path.clone(),
            Vec::new(),
            Box::new(move |_| {
                let shared = &store.shared;
                shared
                    .lanes
                    .wait(|lane| lane != path && lane.starts_with(&dir), None);
                if let Some(worker) = shared.worker.get() {
                    worker.forget(&path);
                }
                pump::waits();
                let gone = match fs::remove_dir_all(&dir) {
                    // Its creation was refused, or never came to its turn.
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    gone => gone,
                };
                if gone.is_ok() {
                    store.forget_request(id);
                    store.holds(id, false);
                }
                worker::lock(&shared.going).remove(&id);
                gone
            }),
        )
    }

    /// Every Thread in the store, sorted by creation.
    pub fn thread_ids(&self) -> io::Result<Vec<ThreadId>> {
        // Asked first: one whose files go meanwhile is not listed.
        let going = worker::lock(&self.shared.going).clone();
        let held = match self.read_only() {
            // Whoever writes here is another process.
            Some(_) => list(&self.dir)?,
            None => worker::lock(&self.shared.held).clone().map_err(io::Error::other)?,
        };
        Ok(held.into_iter().filter(|id| !going.contains(id)).collect())
    }

    /// The Thread the `thread.start` keyed `request` made, open or parked,
    /// from memory: known once `read_requests` has run.
    pub fn started_by(&self, request: &str) -> Option<ThreadId> {
        let started = worker::lock(&self.shared.requests).by_key.get(request).copied();
        started.filter(|id| !worker::lock(&self.shared.going).contains(id))
    }

    /// Learn which Thread each keyed start made, off every log, once.
    pub fn read_requests(&self) -> io::Result<()> {
        pump::waits();
        if worker::lock(&self.shared.requests).read {
            return Ok(());
        }
        let keyed: Vec<(ThreadId, String)> = self
            .thread_ids()?
            .into_iter()
            .filter_map(|id| Some((id, self.facts(id).ok()?.request?)))
            .collect();
        let mut requests = worker::lock(&self.shared.requests);
        for (id, request) in keyed {
            // Deleted meanwhile, its key was forgotten already.
            if self.log_path(id).exists() {
                requests.by_key.entry(request).or_insert(id);
            }
        }
        requests.read = true;
        Ok(())
    }

    /// `id` is gone, or was never made.
    fn forget_request(&self, id: ThreadId) {
        worker::lock(&self.shared.requests).by_key.retain(|_, started| *started != id);
    }

    /// Remember that the operator has this Thread open. The tiny sidecar is
    /// separate from history because opening a Pane is cockpit state, not a
    /// conversation event.
    pub fn mark_open(&self, id: ThreadId) -> io::Result<()> {
        self.writable()?;
        self.shared.place_marker(&self.dir.join(OPEN_STATE_MARKER))?;
        self.shared.place_marker(&self.dir.join(id.to_string()).join(OPEN_MARKER))
    }

    /// Remember an explicit park. Missing markers are also the legacy format,
    /// in which Threads were all considered parked on startup.
    #[cfg(test)]
    pub fn mark_parked(&self, id: ThreadId) -> io::Result<()> {
        self.writable()?;
        self.shared.place_marker(&self.dir.join(OPEN_STATE_MARKER))?;
        match fs::remove_file(self.dir.join(id.to_string()).join(OPEN_MARKER)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Threads whose Panes were open when the previous process ended.
    pub fn open_threads(&self) -> io::Result<Vec<ThreadId>> {
        pump::waits();
        self.settle_markers();
        Ok(self
            .thread_ids()?
            .into_iter()
            .filter(|id| self.dir.join(id.to_string()).join(OPEN_MARKER).is_file())
            .collect())
    }

    pub fn tracks_open_state(&self) -> bool {
        pump::waits();
        self.settle_markers();
        self.dir.join(OPEN_STATE_MARKER).is_file()
    }

    /// When a Thread was last written to — its log's modification time.
    /// The log is appended on every prompt, every stream and every act, so
    /// its mtime *is* "last used", and it costs one `stat` rather than a
    /// replay. A log that cannot be stat'd has no time; a row with no time
    /// simply says nothing, and sorts last.
    pub fn last_used(&self, id: ThreadId) -> Option<SystemTime> {
        pump::waits();
        let log = self.log_path(id);
        #[cfg(any(test, feature = "test-support"))]
        let _disk = ferrite_core::disk::slow::open(&log);
        fs::metadata(log).and_then(|meta| meta.modified()).ok()
    }

    /// When the Thread last did something its operator would care about: the
    /// newest prompt sent or turn completed, read off the log's tail by the
    /// ISO times those records carry. The log's modification time is no
    /// answer: Ferrite appends a mark (or an amendment) to every open Thread
    /// when it starts, and other writes touch a log too. A log with no dated
    /// time in its tail (one from before they were dated kept `4:22 pm`) has
    /// no known activity: `None`, so never listed as recent.
    pub fn last_activity(&self, id: ThreadId) -> Option<SystemTime> {
        pump::waits();
        let touched = self.last_used(id)?;
        let lines = self.backwards(id, 0).ok()?;
        let end = fs::metadata(self.log_path(id)).map_or(0, |meta| meta.len());
        for (at, line) in lines {
            if end.saturating_sub(at) > ACTIVITY_SCAN {
                break;
            }
            let Ok(record) = serde_json::from_slice::<serde_json::Value>(&line) else {
                continue;
            };
            let stamp = match record.get("type").and_then(serde_json::Value::as_str) {
                Some("prompt_observation") => record.get("sent_at"),
                Some("completion_observation") => record.get("completed_at"),
                _ => None,
            };
            if let Some(at) = stamp
                .and_then(serde_json::Value::as_str)
                .and_then(ferrite_core::clock::parse_local)
            {
                return Some(SystemTime::from(at).min(touched));
            }
        }
        None
    }

    /// What wrote a Thread, for what provider and working where, without a
    /// replay: from its header and the end of its log. Waits for what is
    /// still being written of it.
    pub fn peek(&self, id: ThreadId) -> Result<ThreadMeta, LoadError> {
        self.settle(id)?;
        self.peek_written(id)
    }

    fn peek_written(&self, id: ThreadId) -> Result<ThreadMeta, LoadError> {
        let (facts, summary) = self.read_facts(id)?;
        let mut meta = facts.meta();
        meta.summary = summary.as_ref().map(Summary::public);
        Ok(meta)
    }

    /// The facts and the counts at the end of a log as the disk has it now.
    fn read_facts(&self, id: ThreadId) -> Result<(Facts, Option<Summary>), LoadError> {
        use std::io::BufRead;
        let mut first = Vec::new();
        io::BufReader::new(self.read_log(id)?).read_until(b'\n', &mut first)?;
        let header: Header = serde_json::from_slice(&first).map_err(|_| LoadError::Corrupt {
            detail: format!("thread {id} has no readable header"),
        })?;
        if header.schema > SCHEMA_VERSION {
            return Err(LoadError::FutureSchema {
                found: header.schema,
                supported: SCHEMA_VERSION,
            });
        }
        if header.schema < 13 {
            // Before amendments, the header was the only place facts lived.
            return Ok((header.facts(), None));
        }
        // Back from the end to the newest mark: the newest facts on the way,
        // and the prompts and resets after the mark, which its counts miss.
        let mut facts = None;
        let mut after = Summary::default();
        let mut reset = false;
        let mut marked = None;
        for (_, line) in self.backwards(id, first.len() as u64)? {
            let kinds = [
                &br#"{"type":"prompt","#[..],
                br#"{"type":"wake","#,
                br#"{"type":"conversation_reset","#,
                br#"{"type":"facts","#,
                br#"{"type":"mark","#,
                br#"{"type":"handover","#,
            ];
            if !kinds.iter().any(|kind| line.starts_with(kind)) {
                continue;
            }
            // A crash's fragment may start like a record; it is not one.
            let Ok(record) = serde_json::from_slice::<Record>(&line) else {
                continue;
            };
            if facts.is_none() {
                facts = record.facts().cloned();
            }
            match record {
                Record::Prompt { .. } => {
                    after.prompted = true;
                    if !reset {
                        after.turns += 1;
                    }
                }
                Record::ConversationReset { .. } => reset = true,
                Record::Mark { summary, .. } => {
                    marked = Some(summary);
                    break;
                }
                _ => {}
            }
        }
        let summary = match marked {
            // Read to the header: the counts are exact.
            None => Some(after),
            Some(None) => None,
            Some(Some(mark)) => Some(Summary {
                turns: if reset {
                    after.turns
                } else {
                    mark.turns + after.turns
                },
                prompted: mark.prompted || after.prompted,
                subagents: mark.subagents,
            }),
        };
        Ok((facts.unwrap_or_else(|| header.facts()), summary))
    }

    /// A parked Thread's counts without replaying it: off its tail
    /// (`peek`) when the log is schema 13; otherwise from a derived cache
    /// beside the logs, filled once per log by `count` over a full load —
    /// call this off the UI thread. The cache is pure acceleration: delete
    /// it and the next call counts again.
    pub fn summary(
        &self,
        id: ThreadId,
        count_subagents: impl FnOnce(&ThreadSnapshot) -> usize,
    ) -> Result<ThreadSummary, LoadError> {
        let meta = self.peek(id)?;
        if let Some(summary) = meta.summary.filter(|summary| summary.subagents.is_some()) {
            return Ok(summary);
        }
        if let Some(cached) = self.cached_summary(id) {
            return Ok(cached.public());
        }
        let snapshot = self.load(id)?;
        let summary = Summary {
            turns: snapshot.prompt_texts().len() as u64,
            prompted: snapshot
                .records
                .iter()
                .any(|record| matches!(record, Record::Prompt { .. })),
            subagents: Some(count_subagents(&snapshot) as u64),
        };
        self.remember_summary(id, &summary);
        Ok(summary.public())
    }

    /// What a Thread is, without its counts: from memory while its log is
    /// still being written, so nobody waits for that, else off the log.
    pub fn facts(&self, id: ThreadId) -> Result<ThreadMeta, LoadError> {
        let path = self.log_path(id);
        let Some(log) = self.shared.worker.get().and_then(|worker| worker.log(&path)) else {
            return pump::excused(Excuse::Parked, || self.peek_written(id));
        };
        if let Some(facts) = log.facts() {
            return Ok(facts.meta());
        }
        let (read, _) = pump::excused(Excuse::Parked, || self.read_facts(id))?;
        log.know(read.clone());
        Ok(log.facts().unwrap_or(read).meta())
    }

    /// Whether a prompt was ever sent on this Thread — what locks its
    /// provider — without a full load when the log can say so cheaply, and
    /// without waiting for what is still being written of it.
    pub fn prompted(&self, id: ThreadId) -> Result<bool, LoadError> {
        let path = self.log_path(id);
        let followed = self.shared.worker.get().and_then(|worker| worker.log(&path));
        if followed.is_some_and(|log| log.prompted()) {
            return Ok(true);
        }
        pump::excused(Excuse::Parked, || self.prompted_on_disk(id))
    }

    fn prompted_on_disk(&self, id: ThreadId) -> Result<bool, LoadError> {
        pump::waits();
        if let (_, Some(summary)) = self.read_facts(id)? {
            return Ok(summary.prompted);
        }
        if let Some(cached) = self.cached_summary(id) {
            return Ok(cached.prompted);
        }
        if self.peek_first_prompt(id)?.is_some() {
            return Ok(true);
        }
        if fs::metadata(self.log_path(id))?.len() <= FIRST_PROMPT_SCAN as u64 {
            return Ok(false);
        }
        Ok(parse(id, &self.read_whole_log(id)?)?
            .snapshot
            .records
            .iter()
            .any(|record| matches!(record, Record::Prompt { .. })))
    }

    /// The derived summary of a pre-13 log, if one was counted for it as it
    /// is now (its length and modification time).
    fn cached_summary(&self, id: ThreadId) -> Option<Summary> {
        let stamp = log_stamp(&self.log_path(id))?;
        let mut cache = self.summaries();
        cache
            .as_mut()?
            .get(&id.get())
            .filter(|cached| cached.stamp == stamp)
            .map(|cached| cached.summary.clone())
    }

    fn remember_summary(&self, id: ThreadId, summary: &Summary) {
        let Some(stamp) = log_stamp(&self.log_path(id)) else {
            return;
        };
        let mut cache = self.summaries();
        let Some(entries) = cache.as_mut() else {
            return;
        };
        entries.insert(
            id.get(),
            CachedSummary {
                stamp,
                summary: summary.clone(),
            },
        );
        if self.writable().is_err() {
            return;
        }
        self.documents.derive(self.dir.join(SUMMARIES), &*entries);
    }

    /// The summary cache, loaded on first use.
    fn summaries(&self) -> std::sync::MutexGuard<'_, Option<BTreeMap<u64, CachedSummary>>> {
        pump::waits();
        let mut cache = self
            .shared
            .summaries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.is_none() {
            *cache = Some(
                fs::read(self.dir.join(SUMMARIES))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default(),
            );
        }
        cache
    }

    /// One log's lines from its end back to `floor` (the end of its header),
    /// newest first, each with its offset. What a peek or a reopen reads
    /// instead of the whole log: it stops as soon as its caller does.
    fn backwards(&self, id: ThreadId, floor: u64) -> io::Result<Backwards> {
        pump::waits();
        let mut file = self.read_log(id)?;
        let len = file.file.metadata()?.len();
        let mut end = len;
        if len > floor {
            // A final newline ends the last line; it does not start one.
            let mut last = [0u8];
            file.file.seek(io::SeekFrom::Start(len - 1))?;
            file.read_exact(&mut last)?;
            if last[0] == b'\n' {
                end = len - 1;
            }
        }
        Ok(Backwards {
            file,
            floor,
            start: end.max(floor),
            pending: Vec::new(),
            done: len <= floor,
        })
    }

    /// The first prompt the operator sent, without loading the log: the
    /// records are read only until the first `prompt`, and never past
    /// `FIRST_PROMPT_SCAN` bytes — a huge log with no early prompt costs
    /// that much and no more. `None` when no prompt was found in reach.
    pub fn peek_first_prompt(&self, id: ThreadId) -> Result<Option<String>, LoadError> {
        use std::io::BufRead;
        let mut reader = io::BufReader::new(self.read_log(id)?);
        let mut line = Vec::new();
        let mut read = 0usize;
        // The header first; it is not a record.
        reader.read_until(b'\n', &mut line)?;
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 {
                return Ok(None);
            }
            read += n;
            if let Ok(serde_json::Value::Object(record)) =
                serde_json::from_slice::<serde_json::Value>(&line)
            {
                if record.get("type").and_then(serde_json::Value::as_str) == Some("prompt") {
                    return Ok(record
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string));
                }
            }
            if read > FIRST_PROMPT_SCAN {
                return Ok(None);
            }
        }
    }

    /// Load one Thread's snapshot: its history and resume metadata.
    pub fn load(&self, id: ThreadId) -> Result<ThreadSnapshot, LoadError> {
        // Bytes, not a String: a crash can tear the tail mid-character, and
        // a loader that insists the whole file is UTF-8 would lose the
        // Thread over its last three bytes.
        self.settle(id)?;
        Ok(parse(id, &self.read_whole_log(id)?)?.snapshot)
    }

    /// Read every exchange and commit the switch in one call. The cockpit
    /// does the two apart (`read_exchanges`, `commit_handover`), so a long
    /// log is read off the UI thread.
    #[cfg(test)]
    pub(crate) fn hand_over(
        &self,
        id: ThreadId,
        provider: Provider,
        model: Option<String>,
        writer: &mut ThreadWriter,
    ) -> Result<Handover, LoadError> {
        writer.write_now()?;
        // Every exchange the log holds, read whole (ADR 0009, invariant 3).
        let exchanges = self.load(id)?.exchanges_so_far();
        let (handover, saved) = writer.commit_handover(provider, model, exchanges)?;
        saved.wait().map_err(io::Error::other)?;
        Ok(handover)
    }

    /// The exchanges a provider switch made now carries, read whole from the
    /// log on a thread of its own (invariant 3), once all that was handed
    /// over for it is written.
    pub(crate) fn read_exchanges(&self, id: ThreadId) -> ExchangeRead {
        let store = self.clone();
        let (send, receive) = ferrite_core::doorbell::channel();
        #[cfg(any(test, feature = "test-support"))]
        let hold = self.exchange_reads.clone();
        // One that cannot start drops its sender: the read stopped.
        let spawned = std::thread::Builder::new()
            .name("ferrite-handover".into())
            .spawn(move || {
                #[cfg(any(test, feature = "test-support"))]
                let _held = hold.as_ref().map(|hold| hold.lock());
                let _ = send.send(store.load(id).map(|snapshot| snapshot.exchanges_so_far()));
            });
        if let Err(error) = spawned {
            ferrite_core::log!("thread {id}: its exchanges cannot be read: {error}");
        }
        receive
    }

    /// Change a Thread's facts by `change`, whoever has its log open or is
    /// opening it: the receipt of the change they then rest on, if that is
    /// not on disk yet.
    pub fn amend(
        &self,
        id: ThreadId,
        change: impl FnOnce(&mut Facts) + Send + 'static,
    ) -> io::Result<Option<Receipt>> {
        let log = self.log(id);
        let saved = log.amend(change)?;
        if log.claim_opening() {
            let (store, unopened) = (self.clone(), log.clone());
            let queued = self.shared.lanes.promise(
                &self.shared,
                self.log_path(id),
                Vec::new(),
                Box::new(move |_| {
                    unopened
                        .open_once(&store, || store.open_log(id))
                        .map_err(io::Error::other)
                }),
            );
            if let Err(error) = queued {
                log.disclaim_opening();
                return Err(error);
            }
        }
        log.end_again();
        Ok(saved)
    }

    /// Reopen one Thread's log for appending — how a revived Thread's next
    /// turns reach the same history after a restart.
    ///
    /// A log written at an older schema is upgraded whole before the first
    /// append: new records under an old header would make the file a lie,
    /// and a reader of that older schema would stop dead at the first record
    /// it cannot know.
    ///
    /// A log a crash left torn is repaired first (`repair`).
    pub fn writer(&self, id: ThreadId) -> Result<ThreadWriter, LoadError> {
        let writer = self.take(id)?;
        self.open_taken(id, &writer)?;
        Ok(writer)
    }

    /// The writer of a parked Thread's log, its file still to be opened
    /// (`open_taken`): waits for nothing.
    pub(crate) fn take(&self, id: ThreadId) -> io::Result<ThreadWriter> {
        self.writable()?;
        Ok(self.log(id).owned())
    }

    /// Open the log `writer` took, once its park is over.
    fn open_taken(&self, id: ThreadId, writer: &ThreadWriter) -> Result<(), LoadError> {
        self.settle(id)?;
        writer.log.open_once(self, || self.open_log(id))?;
        writer.log.take_back();
        Ok(())
    }

    fn open_log(&self, id: ThreadId) -> Result<(File, Tail), LoadError> {
        use std::io::BufRead;
        self.sweep_temps(id);
        let mut first = Vec::new();
        io::BufReader::new(self.read_log(id)?).read_until(b'\n', &mut first)?;
        let schema = serde_json::from_slice::<Header>(&first)
            .map(|header| header.schema)
            .unwrap_or(0);
        if schema > SCHEMA_VERSION {
            return Err(LoadError::FutureSchema {
                found: schema,
                supported: SCHEMA_VERSION,
            });
        }
        if schema < SCHEMA_VERSION {
            let bytes = self.read_whole_log(id)?;
            let parsed = parse(id, &bytes)?;
            return self.upgrade(id, &bytes, parsed);
        }
        self.reopen(id, &first)
    }

    /// Reopen a current log for appending, reading only its tail: from the
    /// newest mark that parses — which vouches for every line before it —
    /// to the end. Every line in that stretch must parse; the first that
    /// does not, and everything after it, is repaired away (`repair`).
    fn reopen(&self, id: ThreadId, first: &[u8]) -> Result<(File, Tail), LoadError> {
        pump::waits();
        let header_end = first.len() as u64;
        let header: Header = serde_json::from_slice(first).map_err(|_| LoadError::Corrupt {
            detail: format!("thread {id} has no readable header"),
        })?;
        let mark = self.backwards(id, header_end)?.find_map(|(at, line)| {
            if !line.starts_with(br#"{"type":"mark""#) {
                return None;
            }
            match serde_json::from_slice::<Record>(&line) {
                Ok(Record::Mark {
                    facts,
                    summary,
                    base,
                    ..
                }) => Some((at, line.len() as u64 + 1, facts, summary, base)),
                _ => None,
            }
        });
        let (from, mut facts, mut summary) = match &mark {
            Some((at, _, facts, summary, _)) => (*at, facts.clone(), summary.clone()),
            // Read from the header on, so the counts are exact.
            None => (header_end, header.facts(), Some(Summary::default())),
        };
        // From the header on, the whole log passes through: follow it.
        let mut tracker = mark.is_none().then(|| Tracker::new(self.base_cost()));
        let mut tail = Vec::new();
        let mut file = self.read_log(id)?;
        file.seek(io::SeekFrom::Start(from))?;
        file.read_to_end(&mut tail)?;
        let mut readable = 0;
        while readable < tail.len() {
            let end = tail[readable..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(tail.len(), |at| readable + at);
            let Ok(record) = serde_json::from_slice::<Record>(&tail[readable..end]) else {
                break;
            };
            if let Some(restated) = record.facts() {
                facts = restated.clone();
            }
            if let Some(summary) = summary.as_mut() {
                summary.observe(&record);
            }
            if let Some(tracker) = tracker.as_mut() {
                tracker.observe(from + readable as u64, &record);
            }
            readable = (end + 1).min(tail.len());
        }
        self.repair_tail(id, from, &tail, readable)?;
        let file = OpenOptions::new().append(true).open(self.log_path(id))?;
        let meta = file.metadata()?;
        let (last_mark, mark_len, base) = match mark {
            Some((at, mark_len, _, _, base)) => (Some(at), mark_len as usize, base),
            None => (None, 0, None),
        };
        Ok((
            file,
            Tail {
                facts,
                len: meta.len(),
                written: meta.modified()?,
                last_mark,
                mark_len,
                summary,
                tracker,
                base,
            },
        ))
    }

    /// Upgrade an older log to the current schema before anything is
    /// appended (`rewrite_from`), ending it with a mark. The prompts
    /// `queue.json` held go into it with the same rename. A file that cannot
    /// be read stays, and the operator is told of it (`unread_queue`).
    fn upgrade(
        &self,
        id: ThreadId,
        bytes: &[u8],
        parsed: Parsed,
    ) -> Result<(File, Tail), LoadError> {
        pump::waits();
        let facts = parsed.snapshot.facts();
        let mut summary = Summary::default();
        for record in &parsed.snapshot.records {
            summary.observe(record);
        }
        // A parked row counted this log's subagents once already: keep it.
        summary.subagents = self.cached_summary(id).and_then(|cached| cached.subagents);
        // Follow every record where it will sit in the upgraded log — the
        // same bytes after a new header line — so the upgrade's mark names
        // a base, and a long Thread's first revive is already bounded.
        let old_header = parsed
            .offsets
            .first()
            .copied()
            .unwrap_or(parsed.readable as u64);
        let new_header = line(&Header::of(facts.clone()))?.len() as u64;
        let mut tracker = Tracker::new(self.base_cost());
        for (at, record) in parsed.offsets.iter().zip(&parsed.snapshot.records) {
            tracker.observe(at - old_header + new_header, record);
        }
        let log = self.log_path(id);
        let queued = queue_file::read(&log, facts.provider).inspect_err(|error| {
            ferrite_core::log!("thread {id}: queue.json could not be read: {error}");
        });
        let base = tracker.base();
        // What comes after them (`rewrite_from`): a later base carries it.
        let torn = !bytes[..parsed.readable].ends_with(b"\n");
        let mut at = parsed.readable as u64 - old_header + new_header + u64::from(torn);
        for record in queued.iter().flatten() {
            tracker.observe(at, record);
            at += line(record)?.len() as u64;
        }
        let mark = |summary: &Summary| Record::Mark {
            facts: facts.clone(),
            prev: None,
            summary: Some(summary.clone()),
            base: base.clone(),
        };
        let marked = line(&mark(&summary))?;
        let moved = queued.is_ok();
        let extra = queued.into_iter().flatten().chain([mark(&summary)]).collect();
        let (file, _) = self.rewrite_from(id, bytes, parsed, |_| {}, extra)?;
        if moved {
            let _ = fs::remove_file(queue_file::path(&log));
        }
        let len = file.metadata()?.len();
        Ok((
            file,
            Tail {
                facts,
                len,
                written: SystemTime::now(),
                last_mark: Some(len - marked.len() as u64),
                mark_len: marked.len(),
                summary: Some(summary),
                tracker: Some(tracker),
                base,
            },
        ))
    }

    /// Remove temp files a crash left beside one Thread's log. Only this
    /// process writes the store (its claim), and it is not mid-rewrite of a
    /// Thread it is opening, so every one of them is stale.
    fn sweep_temps(&self, id: ThreadId) {
        pump::waits();
        let Ok(entries) = fs::read_dir(self.dir.join(id.to_string())) else {
            return;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("log.jsonl.tmp-")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Keep every byte past `readable` in `log.damaged-<readable>.jsonl`,
    /// synced, before anything cuts it off the log.
    fn keep_damage(&self, id: ThreadId, at: u64, damaged: &[u8]) -> io::Result<()> {
        pump::waits();
        let kept = self
            .log_path(id)
            .with_file_name(format!("log.damaged-{at}.jsonl"));
        let mut copy = File::create(&kept)?;
        copy.write_all(damaged)?;
        self.shared.sync(&copy, SyncLevel::Full)
    }

    /// Make the log end in whole, readable records before anything is
    /// appended: an append straight after a crash's fragment would fuse
    /// with it into one unreadable line, where every reader stops, hiding
    /// every turn after the crash.
    ///
    /// Nothing is rewritten. A last record missing only its newline gets
    /// it. Anything unreadable is cut off in place — but only once every
    /// byte about to go is kept in `log.damaged-<offset>.jsonl` and synced:
    /// a crash's fragment was never a record, but damage inside the log
    /// may hide records after it, and those must never be lost. If keeping
    /// them fails, nothing is cut and the log stays closed to appends.
    ///
    /// `tail` is the log from byte `from` on; `readable` is where, within
    /// it, the readable records end.
    fn repair_tail(&self, id: ThreadId, from: u64, tail: &[u8], readable: usize) -> io::Result<()> {
        pump::waits();
        let path = self.log_path(id);
        if readable == tail.len() {
            if !tail.is_empty() && !tail.ends_with(b"\n") {
                let mut log = OpenOptions::new().append(true).open(&path)?;
                log.write_all(b"\n")?;
                self.shared.sync(&log, SyncLevel::Full)?;
            }
            return Ok(());
        }
        self.keep_damage(id, from + readable as u64, &tail[readable..])?;
        // Not the append handle: Windows truncates only through a handle
        // opened for writing.
        let log = OpenOptions::new().write(true).open(&path)?;
        log.set_len(from + readable as u64)?;
        self.shared.sync(&log, SyncLevel::Full)
    }

    /// Reopen a parked Thread for a revive: its writer, and what to replay,
    /// read in time proportional to what Activity retains rather than to
    /// the log (ADR 0009). The newest mark names a base — a turn start far
    /// enough back that Activity's window lies wholly after it — and the
    /// records before it that a replay from there needs first; those are
    /// read by offset, then the log from the base on. Children known from
    /// before the base come back as identity, status and outcome, their
    /// content left on disk for the ADR-0002 loader to restore when shown.
    /// Without a usable base the whole log is read, as before.
    ///
    /// A switch whose carry never went out still gets every exchange, read
    /// whole (invariant 3).
    pub fn revive(&self, id: ThreadId) -> Result<Revival, LoadError> {
        self.revive_on(id, self.take(id)?)
    }

    /// `revive`, its writer taken already (`take`).
    pub(crate) fn revive_on(&self, id: ThreadId, writer: ThreadWriter) -> Result<Revival, LoadError> {
        self.open_taken(id, &writer)?;
        let (base, len) = writer.log.with_disk(|disk| (disk.inherited.clone(), disk.len))?;
        let bounded = match base {
            Some(base) => read_from(self.read_log(id)?, &base, len, self.base_cost())?,
            None => None,
        };
        let (records, tracker, evict) = match bounded {
            Some(read) => read,
            None => {
                let parsed = parse(id, &self.read_whole_log(id)?)?;
                let mut tracker = Tracker::new(self.base_cost());
                for (at, record) in parsed.offsets.iter().zip(&parsed.snapshot.records) {
                    tracker.observe(*at, record);
                }
                (parsed.snapshot.records, tracker, Vec::new())
            }
        };
        // From here the writer follows the log, so its marks name fresh bases.
        let counted = writer.log.with_disk(|disk| {
            disk.tracker.get_or_insert(tracker);
            disk.summary.as_ref().is_some_and(|summary| summary.prompted)
        })?;
        let snapshot = ThreadSnapshot::of(id, writer.facts(), records);
        let owed = match snapshot.last_handover() {
            Some(handover) if !handover.delivered => self.load(id)?.last_handover(),
            _ => None,
        };
        let prompted = counted
            || snapshot
                .records
                .iter()
                .any(|record| matches!(record, Record::Prompt { .. }));
        Ok(Revival {
            replay: Replay { snapshot, evict },
            owed,
            prompted,
            writer: Some(writer),
        })
    }

    /// Recover one child's recent persisted content for an off-thread cache
    /// reload. No current status or actionable request is restored. The return
    /// value is bounded by Activity's default rendering budget; omitted local
    /// history is explicitly Partial. Two scans retain the alias graph and a
    /// bounded target projection, plus one line/decoded record at a time.
    /// A single externally supplied line can still be arbitrarily large.
    /// Call this on a worker, never from the paint path.
    pub fn agent_inputs(
        &self,
        thread: ThreadId,
        key: &ferrite_core::activity::AgentKey,
    ) -> Result<Vec<ferrite_core::activity::ActivityInput>, LoadError> {
        pump::waits();
        let file = File::open(self.log_path(thread))?;
        let through = file.metadata()?.len();
        activity::read_agent_inputs(file, thread, key, through, self.activity_limits)
    }

    /// Read only what `log` held when it was asked for. Later appends belong
    /// to the caller's live-event buffer, so streamed deltas are replayed
    /// exactly once when an evicted cache is restored.
    /// The caller invalidates this work on a header rewrite or Thread change.
    pub fn agent_inputs_at(
        &self,
        log: LogAt,
        key: &ferrite_core::activity::AgentKey,
    ) -> Result<Vec<ferrite_core::activity::ActivityInput>, LoadError> {
        pump::waits();
        let through = written(&log.through)?.len;
        activity::read_agent_inputs(
            File::open(self.log_path(log.thread))?,
            log.thread,
            key,
            through,
            self.activity_limits,
        )
    }

    /// A Thread's whole conversation as plain text (`transcript::plain_text`),
    /// replayed from its log under no Block or byte limit: what the
    /// Thread's capped view (`Activity`'s limits) no longer holds. The log
    /// lags a running turn by the flush interval. Reads the whole file:
    /// call it on a worker.
    pub fn full_history_text(&self, id: ThreadId) -> Result<String, LoadError> {
        let activity = self.replay_whole(id)?;
        Ok(ferrite_core::transcript::plain_text(
            activity.view().main().transcript().blocks(),
        ))
    }

    /// How a Thread's latest turn ended and its answer, whole, replayed
    /// from its log as `full_history_text` replays it: a parked Thread's
    /// too. Reads the whole file: call it on a worker.
    pub fn turn_result(&self, id: ThreadId) -> Result<ferrite_core::transcript::TurnResult, LoadError> {
        Ok(self.replay_whole(id)?.view().main().transcript().turn_result())
    }

    /// A Thread's log replayed under no Block or byte limit.
    fn replay_whole(&self, id: ThreadId) -> Result<ferrite_core::activity::Activity, LoadError> {
        let limits = ferrite_core::activity::ActivityLimits {
            blocks_per_subject: usize::MAX,
            content_bytes_per_subject: usize::MAX,
            ..self.activity_limits
        };
        let mut activity = ferrite_core::activity::Activity::new(limits);
        for input in self.load(id)?.activity_inputs() {
            activity.apply(input);
        }
        Ok(activity)
    }

    /// One Thread's log as `writer` has it now, to be read on another thread.
    pub fn log_at(&self, thread: ThreadId, writer: &mut ThreadWriter) -> LogAt {
        LogAt {
            thread,
            store: self.clone(),
            through: writer.boundary(),
        }
    }

    /// Replace a Thread's log: a header at the current schema saying what
    /// `amend` leaves in its facts, then every record it already holds,
    /// byte for byte — never decoded and encoded again, so nothing an old
    /// writer wrote is normalised away — then `extra`. Anything unreadable
    /// past the records is kept beside the log first (`keep_damage`).
    /// Answers an append handle on the new log, and what it now holds.
    /// Only an upgrade rewrites a log; every other change appends.
    fn rewrite_from(
        &self,
        id: ThreadId,
        bytes: &[u8],
        parsed: Parsed,
        amend: impl FnOnce(&mut ThreadSnapshot),
        extra: Vec<Record>,
    ) -> Result<(File, ThreadSnapshot), LoadError> {
        let Parsed {
            mut snapshot,
            readable,
            ..
        } = parsed;
        amend(&mut snapshot);
        let header_end = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |at| at + 1)
            .min(readable);
        let mut contents = line(&Header::of(snapshot.facts()))?.into_bytes();
        contents.extend_from_slice(&bytes[header_end..readable]);
        if !contents.ends_with(b"\n") {
            // The last record lost only its newline to a crash.
            contents.push(b'\n');
        }
        for record in extra {
            contents.extend_from_slice(line(&record)?.as_bytes());
            if !record.is_bookkeeping() {
                snapshot.records.push(record);
            }
        }
        if readable < bytes.len() {
            self.keep_damage(id, readable as u64, &bytes[readable..])?;
        }
        let file = self.replace(id, &contents)?;
        snapshot.schema = SCHEMA_VERSION;
        Ok((file, snapshot))
    }

    /// Put `contents` in place of a Thread's log so that a crash at any
    /// moment leaves one whole log or the other: written beside under a
    /// name of its own, synced through the drive's cache, renamed over, and
    /// the rename itself made durable. Answers an append handle taken on
    /// the new file before the rename, so every failure here happens while
    /// the original log (and every handle on it) is still the real one.
    fn replace(&self, id: ThreadId, contents: &[u8]) -> io::Result<File> {
        pump::waits();
        let path = self.log_path(id);
        let tmp = temp_beside(&path);
        let mut file = File::create(&tmp)?;
        #[cfg(any(test, feature = "test-support"))]
        if self.injected(ReplaceStep::Write) {
            // A crash mid-write: half the file, and the temp left behind.
            file.write_all(&contents[..contents.len() / 2])?;
            return Err(io::Error::other("injected failure while writing"));
        }
        let handle = (|| -> io::Result<File> {
            file.write_all(contents)?;
            #[cfg(any(test, feature = "test-support"))]
            if self.injected(ReplaceStep::Sync) {
                return Err(io::Error::other("injected failure while syncing"));
            }
            self.shared.sync(&file, SyncLevel::Full)?;
            let handle = OpenOptions::new().append(true).open(&tmp)?;
            #[cfg(any(test, feature = "test-support"))]
            if self.injected(ReplaceStep::Rename) {
                return Err(io::Error::other("injected failure while renaming"));
            }
            rename_over(&tmp, &path)?;
            Ok(handle)
        })()
        .inspect_err(|_: &io::Error| {
            let _ = fs::remove_file(&tmp);
        })?;
        #[cfg(any(test, feature = "test-support"))]
        if self.injected(ReplaceStep::Durable) {
            return Err(io::Error::other(
                "injected failure making the rename durable",
            ));
        }
        sync_dir(self.dir.join(id.to_string()).as_path())?;
        Ok(handle)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn injected(&self, step: ReplaceStep) -> bool {
        *self
            .shared
            .faults
            .replace_fails_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            == Some(step)
    }

    fn log_path(&self, id: ThreadId) -> PathBuf {
        self.dir.join(id.to_string()).join("log.jsonl")
    }
}

/// What a revive replays and resumes from (`Store::revive`): the Thread's
/// facts and the records a replay needs — the whole log, or a bounded read
/// of it — plus its writer.
pub struct Revival {
    replay: Replay,
    owed: Option<Handover>,
    prompted: bool,
    writer: Option<ThreadWriter>,
}

/// What a replay of a log reads: its records from a base, and the
/// children known from before it.
pub struct Replay {
    snapshot: ThreadSnapshot,
    /// Children known from before the replay base: evicted once the replay
    /// is done, their content restored from disk when shown.
    evict: Vec<String>,
}

impl Replay {
    /// The facts and the records read; recall, the resume target and the
    /// handover state read exactly as from a full load.
    pub fn snapshot(&self) -> &ThreadSnapshot {
        &self.snapshot
    }

    /// The replay, then the eviction of every child known from before the
    /// replay base — after it, so later content cannot land on a child
    /// already evicted.
    pub fn activity_inputs(&self) -> Vec<ferrite_core::activity::ActivityInput> {
        let mut inputs = self.snapshot.activity_inputs();
        inputs.extend(self.evict.iter().map(|key| {
            ferrite_core::activity::ActivityInput::Evict(ferrite_core::activity::Subject::Subagent(
                ferrite_core::activity::AgentKey::from_stored(key.clone()),
            ))
        }));
        inputs
    }
}

impl Revival {
    /// The facts and the records read (`Replay::snapshot`).
    pub fn snapshot(&self) -> &ThreadSnapshot {
        self.replay.snapshot()
    }

    /// The switch whose carry never went out, with every exchange before it.
    pub(crate) fn owed_handover(&self) -> Option<&Handover> {
        self.owed.as_ref()
    }

    /// Whether a prompt was ever sent: what locks the provider choice.
    pub fn prompted(&self) -> bool {
        self.prompted
    }

    /// What the replay applies (`Replay::activity_inputs`).
    pub fn activity_inputs(&self) -> Vec<ferrite_core::activity::ActivityInput> {
        self.replay.activity_inputs()
    }

    /// The Thread's writer, for amendments before the revive completes.
    pub fn writer(&mut self) -> &mut ThreadWriter {
        self.writer.as_mut().expect("taken once, last")
    }

    /// Take the writer for the revived Thread.
    pub fn take_writer(&mut self) -> ThreadWriter {
        self.writer.take().expect("taken once")
    }
}

/// One Thread as loaded from disk: everything a restart needs.
pub struct ThreadSnapshot {
    pub id: ThreadId,
    provider: Provider,
    /// The schema the log on disk declares — what tells `writer` an old log
    /// needs upgrading before anything lands after it.
    schema: u32,
    workspace: Option<PersistedBinding>,
    session_project_root: Option<PathBuf>,
    model: Option<String>,
    project_id: Option<ProjectId>,
    title: Option<String>,
    snooze: Option<ferrite_core::snooze::Snooze>,
    effort: Option<String>,
    owner: Option<ferrite_core::ThreadOwner>,
    delegated_from: Option<ferrite_core::DelegatedFrom>,
    request: Option<String>,
    cap: Option<ferrite_core::runtime_mode::RuntimeMode>,
    pr_watch: ferrite_core::pull_request::WatchFact,
    delegates: ferrite_core::delegate::Delegates,
    pin: Option<ferrite_core::account::Account>,
    records: Vec<Record>,
}

/// A provider switch's exchanges, being read (`Store::read_exchanges`).
pub(crate) type ExchangeRead =
    std::sync::mpsc::Receiver<Result<Vec<(String, String)>, LoadError>>;

/// Where the next Session takes up a provider conversation
/// (`ThreadSnapshot::resume_at`): `session`, at its entry `at` when not at
/// its end (Claude's `--resume-session-at`), forked into a conversation of
/// its own when `fork` (`--fork-session`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePoint {
    pub session: String,
    pub at: Option<String>,
    pub fork: bool,
    /// A rewind's: the prompt whose turn the cut drops, which the provider
    /// checks the cut against (`ClaudeConfig::resume_drops`, HD79).
    pub drops: Option<String>,
}

impl ResumePoint {
    fn record(&self) -> Record {
        Record::ResumeAt {
            session: self.session.clone(),
            at: self.at.clone(),
            fork: self.fork,
            drops: self.drops.clone(),
        }
    }
}

/// The last provider switch a log records, and what the next prompt on
/// the new provider owes it.
pub struct Handover {
    /// The provider the conversation before the switch was held with.
    pub from: Provider,
    /// Every prompt before the switch with the answer text that followed
    /// it — the material of the carry digest.
    pub exchanges: Vec<(String, String)>,
    /// Whether a prompt has gone out since the switch: the carry travelled
    /// with it, and a revive must not send it again.
    pub delivered: bool,
}

/// The Main-only answer projection used for Handover. An authoritative item
/// replaces its own accumulated deltas, not the whole answer or another actor.
#[derive(Default)]
struct AnswerText {
    parts: Vec<String>,
    ids: std::collections::HashMap<String, usize>,
    settled: std::collections::HashSet<String>,
    retracted: std::collections::HashSet<String>,
}

impl AnswerText {
    fn observe(&mut self, id: Option<&str>, event: &PersistedExecution) {
        if let PersistedExecution::Retract { ids } = event {
            for id in ids {
                self.retracted.insert(id.clone());
                if let Some(index) = self.ids.get(id) {
                    self.parts[*index].clear();
                }
            }
            return;
        }
        let (text, complete) = match event {
            PersistedExecution::TextDelta { text } => (text, false),
            PersistedExecution::Text { text } | PersistedExecution::TextSnapshot { text } => {
                (text, true)
            }
            _ => return,
        };
        let Some(id) = id else {
            self.parts.push(text.clone());
            return;
        };
        if self.retracted.contains(id) {
            return;
        }
        if matches!(event, PersistedExecution::Text { .. }) && self.settled.contains(id) {
            return;
        }
        let index = *self.ids.entry(id.into()).or_insert_with(|| {
            self.parts.push(String::new());
            self.parts.len() - 1
        });
        if complete {
            self.parts[index] = text.clone();
            if matches!(event, PersistedExecution::Text { .. }) {
                self.settled.insert(id.into());
            }
        } else {
            self.parts[index].push_str(text);
        }
    }
}

impl ThreadSnapshot {
    /// The Thread as its facts and a replay's records say it.
    fn of(id: ThreadId, facts: Facts, records: Vec<Record>) -> Self {
        Self {
            id,
            provider: facts.provider,
            schema: SCHEMA_VERSION,
            workspace: facts.workspace,
            session_project_root: facts.session_project_root,
            model: facts.model,
            project_id: facts.project_id,
            title: facts.title,
            snooze: facts.snooze,
            effort: facts.effort,
            owner: facts.owner,
            delegated_from: facts.delegated_from,
            request: facts.request,
            cap: facts.cap,
            pr_watch: facts.pr_watch,
            delegates: facts.delegates,
            pin: facts.pin,
            records,
        }
    }

    fn facts(&self) -> Facts {
        Facts {
            provider: self.provider,
            workspace: self.workspace.clone(),
            session_project_root: self.session_project_root.clone(),
            model: self.model.clone(),
            project_id: self.project_id,
            title: self.title.clone(),
            snooze: self.snooze,
            effort: self.effort.clone(),
            owner: self.owner.clone(),
            delegated_from: self.delegated_from.clone(),
            request: self.request.clone(),
            cap: self.cap,
            pr_watch: self.pr_watch.clone(),
            delegates: self.delegates.clone(),
            pin: self.pin.clone(),
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// The checkout this Thread works in. `None` for a log from before
    /// schema 3, which never recorded one.
    pub fn workspace(&self) -> Option<WorkspaceBinding> {
        self.workspace.as_ref().map(PersistedBinding::live)
    }

    /// The git repo inside the binding where this Thread's work happens.
    /// `None` — including every log from before schema 4 — means work in
    /// the binding itself.
    pub fn session_project_root(&self) -> Option<PathBuf> {
        self.session_project_root.clone()
    }

    /// The model this Thread chose before its first prompt. `None` —
    /// including every log from before schema 5 — means the provider's
    /// default.
    pub fn model(&self) -> Option<String> {
        self.model.clone()
    }

    /// The registered project this Thread's CWD choice named (#29). `None`
    /// — including every log from before schema 6 — means unregistered.
    pub fn project_id(&self) -> Option<ProjectId> {
        self.project_id
    }

    pub fn snooze(&self) -> Option<ferrite_core::snooze::Snooze> {
        self.snooze
    }

    /// The PRs its agent watches (ADR 0046).
    pub fn pr_watch(&self) -> &ferrite_core::pull_request::WatchFact {
        &self.pr_watch
    }

    /// The Threads its agent started on other machines (ADR 0047).
    pub fn delegates(&self) -> &ferrite_core::delegate::Delegates {
        &self.delegates
    }

    /// The account it is pinned to (ADR 0055); `None` follows its
    /// provider's active account.
    pub fn pin(&self) -> Option<&ferrite_core::account::Account> {
        self.pin.as_ref()
    }

    /// Whose the Thread is when not the operator's (ADR 0037).
    pub fn owner(&self) -> Option<&ferrite_core::ThreadOwner> {
        self.owner.as_ref()
    }

    /// The Thread on another machine that delegated it.
    pub fn delegated_from(&self) -> Option<&ferrite_core::DelegatedFrom> {
        self.delegated_from.as_ref()
    }

    /// The most its agent may do without asking, when it was started
    /// capped.
    pub fn cap(&self) -> Option<ferrite_core::runtime_mode::RuntimeMode> {
        self.cap
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The reasoning effort this Thread chose. `None` — including every
    /// log from before schema 8 — means the provider's default.
    pub fn effort(&self) -> Option<String> {
        self.effort.clone()
    }

    /// The provider-native id the next Session resumes with — the latest the
    /// provider announced, so a provider that renames its session on resume
    /// still resumes from the newest name. `None` before any Session spoke,
    /// and `None` while a handover is undelivered. An Init can arrive before
    /// the first prompt creates any provider-side conversation to resume.
    pub fn resume_target(&self) -> Option<&str> {
        if self
            .last_handover()
            .is_some_and(|handover| !handover.delivered)
        {
            return None;
        }
        self.records.iter().rev().find_map(|record| match record {
            Record::Init { session_id, .. } => Some(Some(session_id.as_str())),
            Record::ConversationReset { session_id } => Some(Some(session_id.as_str())),
            Record::ResumeAt { session, .. } => Some(Some(session.as_str())),
            Record::Handover { .. } => Some(None),
            _ => None,
        })?
    }

    /// The last provider switch in this log, with the conversation before
    /// it as prompt/answer pairs (answer = the assistant text that followed
    /// the prompt, tool runs and reasoning left out). `None` for a Thread
    /// that never switched.
    pub fn last_handover(&self) -> Option<Handover> {
        let at = self
            .records
            .iter()
            .rposition(|record| matches!(record, Record::Handover { .. }))?;
        if self.records[at + 1..]
            .iter()
            .any(|record| matches!(record, Record::ConversationReset { .. }))
        {
            return None;
        }
        let Record::Handover { from, .. } = &self.records[at] else {
            unreachable!("rposition matched a handover");
        };
        Some(Handover {
            from: *from,
            exchanges: self.exchanges_before(at),
            delivered: self.records[at + 1..]
                .iter()
                .any(|record| matches!(record, Record::Prompt { .. } | Record::Wake { .. })),
        })
    }

    /// Every prompt since the last reset with the answer that followed it:
    /// what a provider switch made now carries.
    pub(crate) fn exchanges_so_far(&self) -> Vec<(String, String)> {
        self.exchanges_before(self.records.len())
    }

    /// Every prompt between the last reset before record `at` and `at`,
    /// with the answer text that followed it (tool runs and reasoning left
    /// out).
    fn exchanges_before(&self, at: usize) -> Vec<(String, String)> {
        let mut exchanges: Vec<(String, AnswerText)> = Vec::new();
        let mut ids = PromptIds::default();
        let after_reset = self.records[..at]
            .iter()
            .rposition(|record| matches!(record, Record::ConversationReset { .. }))
            .map(|index| index + 1)
            .unwrap_or(0);
        for record in &self.records[after_reset..at] {
            match record {
                // A wake is said to the agent as a prompt is, and answered.
                Record::Prompt { text, .. } | Record::Wake { text, .. } => {
                    ids.prompt();
                    exchanges.push((text.clone(), AnswerText::default()))
                }
                Record::PromptObservation { prompt_id, .. } => ids.observe(prompt_id),
                Record::Rewind { prompt, dropped } => exchanges.truncate(ids.cut(prompt, *dropped)),
                Record::Text { text } => {
                    if let Some((_, answer)) = exchanges.last_mut() {
                        answer.parts.push(text.clone());
                    }
                }
                Record::Activity {
                    observation: PersistedActivity::MainContent { id, event, .. },
                } => {
                    if matches!(event, PersistedExecution::Retract { .. }) {
                        for (_, answer) in &mut exchanges {
                            answer.observe(id.as_deref(), event);
                        }
                    } else if let Some((_, answer)) = exchanges.last_mut() {
                        answer.observe(id.as_deref(), event);
                    }
                }
                _ => {}
            }
        }
        exchanges
            .into_iter()
            .map(|(prompt, answer)| (prompt, answer.parts.concat()))
            .collect()
    }

    /// Legacy Main-only inputs. Child facts and identity-bearing Main content
    /// require `activity_inputs`; flattening them here would duplicate snapshots
    /// or attribute child prompts to the operator.
    pub fn inputs(&self) -> Vec<Input> {
        self.records
            .iter()
            .filter_map(|record| match record {
                Record::Activity {
                    observation: PersistedActivity::BackgroundTurnEnded { outcome, cost_usd },
                } => Some(Input::Event(SessionEvent::TurnEnded {
                    outcome: outcome.live(),
                    cost_usd: *cost_usd,
                })),
                Record::Activity { .. } => None,
                record => record.replays().then(|| record.input()),
            })
            .collect()
    }

    /// Full chronological replay through Activity's historical Interface.
    /// Request handles were never recorded; replay cannot restore them. Tool
    /// durations follow content and alias restoration, scoped by their subject.
    pub fn activity_inputs(&self) -> Vec<ferrite_core::activity::ActivityInput> {
        use ferrite_core::activity::{ActivityInput, Subject};
        let mut inputs: Vec<_> = self
            .records
            .iter()
            .filter(|record| record.replays())
            .map(|record| match record {
                Record::Activity { observation } => ActivityInput::ReplayEvent(observation.live()),
                _ => ActivityInput::Replay(record.input()),
            })
            .collect();
        let mut timings: std::collections::BTreeMap<
            Subject,
            std::collections::HashMap<String, std::time::Duration>,
        > = std::collections::BTreeMap::new();
        let aliases = activity::Aliases::new(&self.records);
        for record in &self.records {
            let timing = match record {
                Record::Activity { observation } => observation.tool_duration(),
                Record::ToolCompleted {
                    id,
                    duration_ms: Some(ms),
                    ..
                } => Some((
                    Subject::Main,
                    id.clone(),
                    std::time::Duration::from_millis(*ms),
                )),
                _ => None,
            };
            if let Some((subject, id, duration)) = timing {
                timings
                    .entry(aliases.subject(subject))
                    .or_default()
                    .insert(id, duration);
            }
        }
        inputs.extend(
            timings
                .into_iter()
                .map(|(subject, timings)| ActivityInput::RestoreTimings { subject, timings }),
        );
        inputs
    }

    /// Every settled tool call's wall clock, keyed by the provider's call
    /// id — what the cockpit clocked when the call actually ran. Replayed
    /// into the cockpit's timings so a revived Thread's rows still carry
    /// the durations they were drawn with; calls logged before the clock
    /// was persisted are simply absent.
    #[cfg(any(test, feature = "test-support"))]
    pub fn tool_durations(&self) -> Vec<(String, std::time::Duration)> {
        self.records
            .iter()
            .filter_map(|record| match record {
                Record::ToolCompleted {
                    id,
                    duration_ms: Some(ms),
                    ..
                } => Some((id.clone(), std::time::Duration::from_millis(*ms))),
                _ => None,
            })
            .collect()
    }

    /// The prompts no agent is known to have read, the first held first.
    pub fn held_prompts(&self) -> Vec<HeldPrompt> {
        let mut held = HeldPrompts::default();
        for record in &self.records {
            held.observe(record, record);
        }
        held.prompts()
    }

    /// The ids its prompts were sent under.
    pub fn prompt_ids(&self) -> Vec<String> {
        let sent = self.records.iter().filter_map(|record| match record {
            Record::PromptObservation { prompt_id, .. } => prompt_id.clone(),
            _ => None,
        });
        sent.collect()
    }

    pub fn prompt_texts(&self) -> Vec<String> {
        let after_reset = self
            .records
            .iter()
            .rposition(|record| matches!(record, Record::ConversationReset { .. }))
            .map(|index| index + 1)
            .unwrap_or(0);
        let mut prompts = Vec::new();
        let mut ids = PromptIds::default();
        for record in &self.records[after_reset..] {
            match record {
                Record::Prompt { text, .. } => {
                    ids.prompt();
                    prompts.push(text.clone())
                }
                // Not the operator's words, but a turn a rewind counts.
                Record::Wake { .. } => ids.prompt(),
                Record::PromptObservation { prompt_id, .. } => ids.observe(prompt_id),
                Record::Rewind { prompt, dropped } => prompts.truncate(ids.cut(prompt, *dropped)),
                _ => {}
            }
        }
        prompts
    }

    /// Where the next Session resumes the provider's conversation when not
    /// at its end: the newest resume point not yet taken. A fork's is taken
    /// by the Init of the conversation it forked; an in-place one by the
    /// next prompt, which branches the conversation there for good.
    pub fn resume_at(&self) -> Option<ResumePoint> {
        let mut started = false;
        for record in self.records.iter().rev() {
            match record {
                // A fork resumes at its entry or at the end; an in-place
                // point names its entry.
                Record::ResumeAt {
                    session,
                    at,
                    fork,
                    drops,
                } if (at.is_some() || *fork) && !(started && *fork) => {
                    return Some(ResumePoint {
                        session: session.clone(),
                        at: at.clone(),
                        fork: *fork,
                        drops: drops.clone(),
                    })
                }
                Record::ResumeAt { .. }
                | Record::Prompt { .. }
                | Record::Wake { .. }
                | Record::ConversationReset { .. }
                | Record::Handover { .. } => return None,
                Record::Init { .. } => started = true,
                _ => {}
            }
        }
        None
    }
}

/// How a log ends, for the writer that appends to it.
struct Tail {
    facts: Facts,
    len: u64,
    written: SystemTime,
    last_mark: Option<u64>,
    mark_len: usize,
    summary: Option<Summary>,
    /// Following the log record by record, when the writer has read (or
    /// written) all of it that a base needs; `None` after a tail-only
    /// reopen, whose marks keep naming the newest base it found.
    tracker: Option<Tracker>,
    /// The newest base a mark named.
    base: Option<Base>,
}

/// A log read as far as it is readable.
struct Parsed {
    snapshot: ThreadSnapshot,
    /// Where each of `snapshot.records` starts in the log.
    offsets: Vec<u64>,
    /// Where the readable log ends: after the last record that parsed, and
    /// its newline when it has one. Anything past it is a crash's fragment
    /// or damage.
    readable: usize,
}

/// Read a log's bytes: the header, then every record up to the first line
/// that does not parse — a crash tears at most the final line, so the
/// first unreadable line is where the log ends.
fn parse(id: ThreadId, bytes: &[u8]) -> Result<Parsed, LoadError> {
    let line_at = |start: usize| {
        let end = bytes[start..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |at| start + at);
        (&bytes[start..end], (end + 1).min(bytes.len()))
    };
    let (first, mut readable) = line_at(0);
    let header: Header = serde_json::from_slice(first).map_err(|_| LoadError::Corrupt {
        detail: format!("thread {id} has no readable header"),
    })?;
    if header.schema > SCHEMA_VERSION {
        return Err(LoadError::FutureSchema {
            found: header.schema,
            supported: SCHEMA_VERSION,
        });
    }
    let mut facts = header.facts();
    let mut records = Vec::new();
    let mut offsets = Vec::new();
    while readable < bytes.len() {
        let (body_line, next) = line_at(readable);
        let Ok(record) = serde_json::from_slice::<Record>(body_line) else {
            break;
        };
        if let Some(restated) = record.facts() {
            facts = restated.clone();
        }
        if !record.is_bookkeeping() {
            offsets.push(readable as u64);
            records.push(record);
        }
        readable = next;
    }
    Ok(Parsed {
        snapshot: ThreadSnapshot {
            id,
            provider: facts.provider,
            schema: header.schema,
            workspace: facts.workspace,
            session_project_root: facts.session_project_root,
            model: facts.model,
            project_id: facts.project_id,
            title: facts.title,
            snooze: facts.snooze,
            effort: facts.effort,
            owner: facts.owner,
            delegated_from: facts.delegated_from,
            request: facts.request,
            cap: facts.cap,
            pr_watch: facts.pr_watch,
            delegates: facts.delegates,
            pin: facts.pin,
            records,
        },
        offsets,
        readable,
    })
}

/// One record as one JSONL line.
fn line<T: Serialize>(record: &T) -> io::Result<String> {
    let mut text = serde_json::to_string(record).map_err(io::Error::other)?;
    text.push('\n');
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::transcript::Transcript;
    use ferrite_core::{ToolResult, TurnOutcome};

    /// A fresh per-test scratch directory.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrite-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// The binding for tests that are not about bindings.
    fn main_choice() -> WorkspaceBinding {
        WorkspaceBinding::Main {
            checkout: std::env::temp_dir(),
        }
    }

    /// A Thread's workspace binding is part of what a restart restores:
    /// both shapes round-trip exactly as the caller resolved them — since
    /// #29 the registry places worktrees, and the store only writes the
    /// resolved truth down. The project id rides the same header.
    #[test]
    fn a_thread_s_workspace_binding_survives_reopening_the_store() {
        let dir = scratch("binding");
        let store = Store::open(&dir).unwrap();
        let main_binding = WorkspaceBinding::Main {
            checkout: "/repos/project".into(),
        };
        let (main_id, _writer) = store
            .create(Provider::Claude, None, main_binding.clone())
            .unwrap();
        let wt_binding = WorkspaceBinding::Worktree {
            repo: "/repos/project".into(),
            path: "/store/worktrees/project-4f2a1c9e7b30/ferrite-wt-1".into(),
        };
        let project = registry_id(&dir, "project-a");
        let (wt_id, _writer) = store
            .create(Provider::Codex, Some(project), wt_binding.clone())
            .unwrap();

        // The fake restart: nothing survives but the directory.
        let store = Store::open(&dir).unwrap();
        assert_eq!(store.load(main_id).unwrap().workspace(), Some(main_binding));
        assert_eq!(store.load(main_id).unwrap().project_id(), None);
        assert_eq!(store.load(wt_id).unwrap().workspace(), Some(wt_binding));
        assert_eq!(store.load(wt_id).unwrap().project_id(), Some(project));
        assert_eq!(store.peek(wt_id).unwrap().project_id, Some(project));
    }

    /// A real ProjectId for header tests — minted by the registry, which is
    /// the only place one comes from.
    fn registry_id(dir: &Path, name: &str) -> ProjectId {
        let root = dir.join(name);
        fs::create_dir_all(&root).unwrap();
        crate::workspace::registry::Registry::open(&Store::open(dir).unwrap())
            .unwrap()
            .register(&root)
            .unwrap()
    }

    /// Deletion is per-Thread and total: the log directory goes, the other
    /// Threads stay.
    #[test]
    fn a_deleted_thread_is_gone_and_its_neighbours_are_not() {
        let dir = scratch("delete");
        let store = Store::open(&dir).unwrap();
        let (first, _writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        let (second, _writer) = store.create(Provider::Codex, None, main_choice()).unwrap();

        store.delete(first).unwrap();

        assert_eq!(store.thread_ids().unwrap(), vec![second]);
        assert!(store.load(first).is_err(), "a deleted Thread must not load");
        assert!(store.load(second).is_ok());
    }

    /// A deleted Thread's id is never handed out again, not even by a store
    /// opened afresh on the same directory; one from before the high-water
    /// mark is seeded from the Threads it holds.
    #[test]
    fn a_deleted_threads_id_is_never_reused() {
        let dir = scratch("never-reuse");
        let create = |store: &Store| {
            store
                .create(Provider::Claude, None, main_choice())
                .unwrap()
                .0
        };
        let store = Store::open(&dir).unwrap();
        let first = create(&store);
        assert_eq!(first, ThreadId::new(1));
        store.delete(first).unwrap();
        let second = create(&store);
        assert_eq!(second, ThreadId::new(2));

        store.delete(second).unwrap();
        drop(store);
        let store = Store::open(&dir).unwrap();
        let third = create(&store);
        assert_eq!(third, ThreadId::new(3));

        fs::remove_file(dir.join(NEXT_ID)).unwrap();
        let fourth = create(&store);
        assert_eq!(fourth, ThreadId::new(4), "seeded from the Threads held");
    }

    /// #21: the nav's parked rows come from `peek`, which must answer from
    /// the header line alone. The body here is a megabyte of bytes that are
    /// not records at all — a peek that read or parsed past the first line
    /// would choke on them, and a `load` in a render path is exactly the
    /// whole-log replay the nav exists to avoid.
    #[test]
    fn peek_reads_the_header_line_and_never_the_records() {
        let dir = scratch("peek");
        let store = Store::open(&dir).unwrap();
        let (id, writer) = store
            .create(
                Provider::Codex,
                None,
                WorkspaceBinding::Main {
                    checkout: "/repos/project".into(),
                },
            )
            .unwrap();
        drop(writer);
        compat_tests::amend_parked(&store, id, |facts| facts.session_project_root = Some("/repos/project/api".into())).unwrap();
        let mut log = OpenOptions::new()
            .append(true)
            .open(dir.join(id.to_string()).join("log.jsonl"))
            .unwrap();
        writeln!(log, "{}", "x".repeat(1024 * 1024)).unwrap();

        let meta = store.peek(id).unwrap();

        assert_eq!(meta.provider, Provider::Codex);
        assert_eq!(
            meta.workspace,
            Some(WorkspaceBinding::Main {
                checkout: "/repos/project".into(),
            })
        );
        assert_eq!(
            meta.session_project_root,
            Some(PathBuf::from("/repos/project/api"))
        );
    }

    /// Ferrite's own appends (an amendment such as a title) leave the log's
    /// modification time where the Thread's last real write put it: the
    /// time every reader takes for when the Thread was used.
    #[test]
    fn an_amendment_does_not_make_a_thread_look_used() {
        let dir = scratch("amend-keeps-mtime");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        writer.record_prompt("hello");
        writer.write_fully().unwrap();
        drop(writer);
        store.settle_all();
        let path = dir.join(id.to_string()).join("log.jsonl");
        let past = SystemTime::now() - std::time::Duration::from_secs(20 * 86_400);
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(past)
            .unwrap();
        let mut writer = store.writer(id).unwrap();

        compat_tests::amend(&mut writer, |facts| facts.title = Some("A title".into())).unwrap();

        let kept = fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(kept, past, "the amendment gave the log its time back");
        assert_eq!(store.peek(id).unwrap().title.as_deref(), Some("A title"));
    }

    /// A log from Ferrite's future refuses a peek exactly as it refuses a
    /// load: a nav row half-read from an unknown schema would claim a
    /// Thread that cannot actually be revived.
    #[test]
    fn peek_refuses_a_future_schema_like_load_does() {
        let dir = scratch("peek-future");
        let store = Store::open(&dir).unwrap();
        let (id, writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        drop(writer);
        let path = dir.join(id.to_string()).join("log.jsonl");
        let log = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            log.replace(&format!("\"schema\":{SCHEMA_VERSION}"), "\"schema\":99"),
        )
        .unwrap();

        assert!(matches!(
            store.peek(id),
            Err(LoadError::FutureSchema { found: 99, .. })
        ));
    }

    /// The frozen contract for schema 2, byte for byte what its writer
    /// produced: prompts and structured results, but no workspace binding.
    /// Logs like this exist on disks; they must load forever.
    const V2_LOG: &str = concat!(
        r#"{"schema":2,"provider":"claude"}"#,
        "\n",
        r#"{"type":"init","session_id":"v2-era-4f2a","model":"claude-haiku-4-5"}"#,
        "\n",
        r#"{"type":"prompt","text":"fix the typo"}"#,
        "\n",
        r#"{"type":"text","text":"done"}"#,
        "\n",
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
        "\n",
    );

    /// AC (schema story): loading a log written at schema v2 succeeds after
    /// the bump to v3 — with no binding, exactly what v2 recorded.
    #[test]
    fn a_log_written_at_schema_v2_still_loads_after_the_bump() {
        let dir = scratch("v2");
        plant_log(&dir, "9", V2_LOG);

        let thread = Store::open(&dir).unwrap().load(ThreadId::new(9)).unwrap();
        assert_eq!(thread.provider(), Provider::Claude);
        assert_eq!(thread.workspace(), None);
        assert_eq!(thread.resume_target(), Some("v2-era-4f2a"));
        assert_eq!(
            thread.inputs(),
            vec![
                Input::Event(SessionEvent::Init {
                    session_id: "v2-era-4f2a".into(),
                    model: "claude-haiku-4-5".into(),
                }),
                Input::Prompt("fix the typo".into()),
                Input::Event(SessionEvent::TextDelta {
                    text: "done".into(),
                }),
                Input::Event(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                    cost_usd: None,
                }),
            ]
        );
    }

    /// The frozen contract for schema 3, byte for byte what its writer
    /// produced: the workspace binding in the header, but no session project
    /// root. Logs like this exist on disks; they must load forever.
    const V3_LOG: &str = concat!(
        r#"{"schema":3,"provider":"claude","workspace":{"kind":"main","checkout":"/repos/project"}}"#,
        "\n",
        r#"{"type":"init","session_id":"v3-era-4f2a","model":"claude-haiku-4-5"}"#,
        "\n",
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
        "\n",
    );

    /// AC (schema story): loading a log written at schema v3 succeeds after
    /// the bump to v4 — binding intact, and no session project root, exactly
    /// what v3 recorded: work happens in the binding itself.
    #[test]
    fn a_log_written_at_schema_v3_still_loads_after_the_bump() {
        let dir = scratch("v3");
        plant_log(&dir, "11", V3_LOG);

        let thread = Store::open(&dir).unwrap().load(ThreadId::new(11)).unwrap();
        assert_eq!(thread.provider(), Provider::Claude);
        assert_eq!(
            thread.workspace(),
            Some(WorkspaceBinding::Main {
                checkout: "/repos/project".into(),
            })
        );
        assert_eq!(thread.session_project_root(), None);
        assert_eq!(thread.resume_target(), Some("v3-era-4f2a"));
    }

    /// AC (#24): the session project root survives restart. Setting it
    /// rewrites the header; the Thread's open writer is passed through and
    /// comes back on the new log — the rename leaves the old handle on the
    /// replaced inode, where appends would vanish. Clearing the root hands
    /// back None, today's work-in-the-binding behavior.
    #[test]
    fn a_thread_s_session_project_root_survives_reopening_the_store() {
        let dir = scratch("session-root");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        assert_eq!(store.load(id).unwrap().session_project_root(), None);

        compat_tests::amend(&mut writer, |facts| facts.session_project_root = Some("/repos/project/apps/web".into())).unwrap();
        // The writer rode the rewrite: this append must land where loads
        // look, not on the renamed-over inode.
        writer.record_prompt("after the pick");
        writer.write_now().unwrap();

        // The fake restart: nothing survives but the directory.
        let reopened = Store::open(&dir).unwrap();
        let thread = reopened.load(id).unwrap();
        assert_eq!(
            thread.session_project_root(),
            Some("/repos/project/apps/web".into())
        );
        assert!(
            thread
                .inputs()
                .contains(&Input::Prompt("after the pick".into())),
            "the swapped writer's append is history: {:?}",
            thread.inputs()
        );
        // The header declares the schema that wrote it.
        let log = fs::read_to_string(dir.join(id.to_string()).join("log.jsonl")).unwrap();
        assert!(
            log.lines()
                .next()
                .unwrap()
                .contains(&format!("\"schema\":{SCHEMA_VERSION}")),
            "header: {log}"
        );

        // Cleared — no writer open this time — the Thread works in the
        // binding again.
        compat_tests::amend_parked(&reopened, id, |facts| facts.session_project_root = None).unwrap();
        assert_eq!(reopened.load(id).unwrap().session_project_root(), None);
    }

    /// The frozen contract for schema 4, byte for byte what its writer
    /// produced: the session project root in the header, but no model.
    /// Logs like this exist on disks; they must load forever.
    const V4_LOG: &str = concat!(
        r#"{"schema":4,"provider":"claude","workspace":{"kind":"main","checkout":"/repos/project"},"session_project_root":"/repos/project/api"}"#,
        "\n",
        r#"{"type":"init","session_id":"v4-era-4f2a","model":"claude-haiku-4-5"}"#,
        "\n",
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
        "\n",
    );

    /// AC (schema story): loading a log written at schema v4 succeeds after
    /// the bump to v5 — root intact, and no model, exactly what v4
    /// recorded: the provider's default.
    #[test]
    fn a_log_written_at_schema_v4_still_loads_after_the_bump() {
        let dir = scratch("v4");
        plant_log(&dir, "13", V4_LOG);

        let thread = Store::open(&dir).unwrap().load(ThreadId::new(13)).unwrap();
        assert_eq!(thread.provider(), Provider::Claude);
        assert_eq!(
            thread.session_project_root(),
            Some("/repos/project/api".into())
        );
        assert_eq!(thread.model(), None);
        assert_eq!(thread.resume_target(), Some("v4-era-4f2a"));
    }

    /// The frozen contract for schema 5, byte for byte what its writer
    /// produced: the chosen model in the header, but no project id. Logs
    /// like this exist on disks; they must load forever.
    const V5_LOG: &str = concat!(
        r#"{"schema":5,"provider":"codex","workspace":{"kind":"worktree","repo":"/repos/project","path":"/store/7/worktree"},"session_project_root":null,"model":"gpt-5.4-mini"}"#,
        "\n",
        r#"{"type":"init","session_id":"v5-era-4f2a","model":"gpt-5.4-mini"}"#,
        "\n",
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
        "\n",
    );

    /// AC (schema story): loading a log written at schema v5 succeeds after
    /// the bump to v6 — binding and model intact, and no project id,
    /// exactly what v5 recorded: those Threads registered nothing.
    #[test]
    fn a_log_written_at_schema_v5_still_loads_after_the_bump() {
        let dir = scratch("v5");
        plant_log(&dir, "17", V5_LOG);

        let thread = Store::open(&dir).unwrap().load(ThreadId::new(17)).unwrap();
        assert_eq!(thread.provider(), Provider::Codex);
        assert_eq!(thread.model(), Some("gpt-5.4-mini".into()));
        assert_eq!(thread.project_id(), None);
        assert_eq!(
            thread.workspace(),
            Some(WorkspaceBinding::Worktree {
                repo: "/repos/project".into(),
                path: "/store/7/worktree".into(),
            })
        );
        assert_eq!(thread.resume_target(), Some("v5-era-4f2a"));
    }

    /// The frozen contract for schema 7, byte for byte what its writer
    /// produced: the title in the header, but no effort and no handovers.
    const V7_LOG: &str = concat!(
        r#"{"schema":7,"provider":"claude","workspace":{"kind":"main","checkout":"/repos/project"},"session_project_root":null,"model":"sonnet","project_id":null,"title":"Old title"}"#,
        "\n",
        r#"{"type":"init","session_id":"v7-era-4f2a","model":"claude-sonnet-5"}"#,
        "\n",
        r#"{"type":"prompt","text":"hello"}"#,
        "\n",
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
        "\n",
    );

    /// AC (schema story): loading a log written at schema v7 succeeds after
    /// the bump to v8 — title and model intact, no effort (the provider's
    /// default) and no handover, exactly what v7 recorded.
    #[test]
    fn a_log_written_at_schema_v7_still_loads_after_the_bump() {
        let dir = scratch("v7");
        plant_log(&dir, "19", V7_LOG);

        let store = Store::open(&dir).unwrap();
        let thread = store.load(ThreadId::new(19)).unwrap();
        assert_eq!(thread.provider(), Provider::Claude);
        assert_eq!(thread.model(), Some("sonnet".into()));
        assert_eq!(thread.title(), Some("Old title"));
        assert_eq!(thread.effort(), None);
        assert!(thread.last_handover().is_none());
        assert_eq!(thread.resume_target(), Some("v7-era-4f2a"));
        assert_eq!(store.peek(ThreadId::new(19)).unwrap().effort, None);
    }

    /// AC (#25): the provider and model choice survives restart. Setting it
    /// rewrites the header; the Thread's open writer rides the rewrite the
    /// same way the root setter's does. Clearing the model hands back None,
    /// the provider's default.
    #[test]
    fn a_thread_s_provider_and_model_survive_reopening_the_store() {
        let dir = scratch("provider-model");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        assert_eq!(store.load(id).unwrap().model(), None);

        compat_tests::amend(&mut writer, |facts| {
            facts.provider = Provider::Codex;
            facts.model = Some("gpt-5.4-mini".into());
            facts.effort = Some("high".into());
        })
        .unwrap();
        // The writer rode the rewrite: this append must land where loads
        // look, not on the renamed-over inode.
        writer.record_prompt("after the pick");
        writer.write_now().unwrap();

        // The fake restart: nothing survives but the directory.
        let reopened = Store::open(&dir).unwrap();
        let thread = reopened.load(id).unwrap();
        assert_eq!(thread.provider(), Provider::Codex);
        assert_eq!(thread.model(), Some("gpt-5.4-mini".into()));
        assert_eq!(thread.effort(), Some("high".into()));
        assert!(
            thread
                .inputs()
                .contains(&Input::Prompt("after the pick".into())),
            "the swapped writer's append is history: {:?}",
            thread.inputs()
        );
        let meta = reopened.peek(id).unwrap();
        assert_eq!(meta.provider, Provider::Codex);
        assert_eq!(meta.model, Some("gpt-5.4-mini".into()));
        assert_eq!(meta.effort, Some("high".into()));

        // Back on the provider's defaults — no writer open this time.
        compat_tests::amend_parked(&reopened, id, |facts| {
            facts.provider = Provider::Codex;
            facts.model = None;
            facts.effort = None;
        })
        .unwrap();
        assert_eq!(reopened.load(id).unwrap().model(), None);
        assert_eq!(reopened.load(id).unwrap().effort(), None);
        assert_eq!(reopened.peek(id).unwrap().effort, None);
    }

    /// A handover is durable history: it replays as its Notice, it hides
    /// the old provider's Init from the resume target until the new one
    /// speaks, and it carries the conversation before it as exchanges —
    /// marked delivered once a prompt follows it.
    #[test]
    fn contract_late_retraction_is_excluded_from_all_handover_exchanges() {
        let dir = scratch("late-retraction-carry");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        writer.record_prompt("first");
        writer.record_event(
            &SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
                id: Some("old".into()),
                event: ferrite_core::activity::ExecutionEvent::Text {
                    text: "Must not carry".into(),
                },
            }),
            None,
        );
        writer.record_prompt("second");
        writer.record_event(
            &SessionEvent::Activity(ferrite_core::activity::ActivityEvent::MainContent {
                id: None,
                event: ferrite_core::activity::ExecutionEvent::Retract {
                    ids: vec!["old".into()],
                },
            }),
            None,
        );
        writer.record_handover(Provider::Claude, Provider::Codex, None);
        writer.write_now().unwrap();
        let handover = store.load(id).unwrap().last_handover().unwrap();
        assert_eq!(
            handover.exchanges,
            [
                ("first".into(), String::new()),
                ("second".into(), String::new())
            ]
        );
    }

    #[test]
    fn a_handover_is_replayed_and_shadows_the_old_providers_init() {
        let dir = scratch("handover");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        writer.record_event(
            &SessionEvent::Init {
                session_id: "claude-sess".into(),
                model: "claude-opus-5".into(),
            },
            None,
        );
        writer.record_prompt("first question");
        writer.record_event(
            &SessionEvent::TextDelta {
                text: "first ".into(),
            },
            None,
        );
        writer.record_event(
            &SessionEvent::TextDelta {
                text: "answer".into(),
            },
            None,
        );
        writer.record_event(
            &SessionEvent::ToolCompleted {
                id: "t1".into(),
                output: "tool noise".into(),
                is_error: false,
                result: ferrite_core::ToolResult::Opaque,
            },
            None,
        );
        writer.record_prompt("second question");
        writer.record_handover(
            Provider::Claude,
            Provider::Codex,
            Some("gpt-5.6-sol".into()),
        );
        assert!(!dir.join("1").join("log.jsonl.tmp").exists());
        assert_eq!(
            store.load(id).unwrap().resume_target(),
            None,
            "a boundary: on disk already"
        );
        compat_tests::amend(&mut writer, |facts| {
            facts.provider = Provider::Codex;
            facts.model = Some("gpt-5.6-sol".into());
            facts.effort = None;
        })
        .unwrap();

        let thread = store.load(id).unwrap();
        assert_eq!(thread.provider(), Provider::Codex);
        assert_eq!(
            thread.resume_target(),
            None,
            "the Init before the switch belongs to Claude"
        );
        let handover = thread.last_handover().expect("recorded");
        assert_eq!(handover.from, Provider::Claude);
        assert_eq!(
            handover.exchanges,
            [
                ("first question".to_string(), "first answer".to_string()),
                ("second question".to_string(), String::new()),
            ]
        );
        assert!(!handover.delivered);
        assert!(thread.inputs().contains(&Input::Notice(
            "continued on Codex · GPT-5.6 Sol — the earlier conversation is handed over as context"
                .into()
        )));

        // Init alone does not mean the new provider has saved a conversation.
        // Recover logs stranded by the old effort-change restart too.
        writer.record_event(
            &SessionEvent::Init {
                session_id: "empty-codex-thread".into(),
                model: "gpt-5.6-sol".into(),
            },
            None,
        );
        writer.record_event(
            &SessionEvent::Closed {
                reason: "no rollout found for thread id empty-codex-thread".into(),
            },
            None,
        );
        writer.write_now().unwrap();
        let thread = Store::open(&dir).unwrap().load(id).unwrap();
        assert_eq!(
            thread.resume_target(),
            None,
            "the new provider has received no prompt"
        );
        assert!(!thread.last_handover().unwrap().delivered);

        // The new provider speaks and a prompt goes out: resume is its own
        // id again and the carry is spent.
        writer.record_prompt("third question");
        writer.record_event(
            &SessionEvent::Init {
                session_id: "codex-thread".into(),
                model: "gpt-5.6-sol".into(),
            },
            None,
        );
        writer.write_now().unwrap();
        let thread = Store::open(&dir).unwrap().load(id).unwrap();
        assert_eq!(thread.resume_target(), Some("codex-thread"));
        assert!(thread.last_handover().unwrap().delivered);
        assert!(store.create(Provider::Claude, None, main_choice()).is_ok());
        assert!(Store::open(&dir)
            .unwrap()
            .load(ThreadId::new(2))
            .unwrap()
            .last_handover()
            .is_none());
    }

    /// A realistic Claude-shaped turn: identity, thinking, markdown streamed
    /// in ragged deltas, a tool run, a paid ending.
    fn claude_turn() -> Vec<SessionEvent> {
        vec![
            SessionEvent::Init {
                session_id: "4f2a1c9e-7b30".into(),
                model: "claude-haiku-4-5".into(),
            },
            SessionEvent::ThinkingDelta {
                text: "weighing ".into(),
            },
            SessionEvent::ThinkingDelta {
                text: "options".into(),
            },
            SessionEvent::TextDelta {
                text: "## Plan\nfirst ".into(),
            },
            SessionEvent::TextDelta {
                text: "step\n\n".into(),
            },
            SessionEvent::ToolStarted {
                id: "toolu_1".into(),
                name: "Bash".into(),
                input: serde_json::json!({ "command": "cargo test" }),
            },
            SessionEvent::ToolCompleted {
                id: "toolu_1".into(),
                output: "42 passed".into(),
                is_error: false,
                result: ToolResult::Opaque,
            },
            SessionEvent::TextDelta {
                text: "done".into(),
            },
            SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: Some(0.02),
            },
        ]
    }

    /// Replay a snapshot's history into a fresh Transcript.
    fn restore(thread: &ThreadSnapshot) -> Transcript {
        let mut transcript = Transcript::default();
        for input in thread.inputs() {
            transcript.apply(input);
        }
        transcript
    }

    /// A deterministic stream of non-boundary Session events, `seed`-shaped.
    /// Plain LCG: the point is many varied interleavings, not randomness.
    fn arbitrary_mid_turn_events(seed: u64, count: usize) -> Vec<SessionEvent> {
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        (0..count)
            .map(|n| match next() % 6 {
                0 => SessionEvent::TextDelta {
                    text: format!("delta {n} "),
                },
                1 => SessionEvent::ThinkingDelta {
                    text: format!("thought {n} "),
                },
                2 => SessionEvent::ReasoningSummaryDelta {
                    text: format!("summary {n} "),
                    summary_index: next() % 3,
                },
                3 => SessionEvent::ToolStarted {
                    id: format!("toolu_{n}"),
                    name: "Bash".into(),
                    input: serde_json::json!({ "command": format!("step {n}") }),
                },
                4 => SessionEvent::ToolCompleted {
                    id: format!("toolu_{n}"),
                    output: format!("out {n}"),
                    is_error: n % 2 == 0,
                    result: ToolResult::Opaque,
                },
                _ => SessionEvent::TokenUsage {
                    total_tokens: next() % 10_000,
                    input_tokens: 1,
                    cached_input_tokens: 2,
                    output_tokens: 3,
                    reasoning_output_tokens: 4,
                    context_window: None,
                },
            })
            .collect()
    }

    /// AC: no durable write ever occurs per delta. The property, over many
    /// arbitrary mid-turn streams: appending any non-boundary event leaves
    /// the file untouched, and the boundary that ends the turn is the single
    /// moment the file grows.
    #[test]
    fn no_durable_write_ever_occurs_per_delta() {
        let dir = scratch("no-per-delta");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        let log = dir.join(id.to_string()).join("log.jsonl");

        for seed in 0..32u64 {
            let start = fs::metadata(&log).unwrap().len();
            let count = (seed % 40 + 5) as usize;
            for event in arbitrary_mid_turn_events(seed, count) {
                writer.record_event(&event, None);
                assert_eq!(
                    fs::metadata(&log).unwrap().len(),
                    start,
                    "a durable write occurred mid-turn (seed {seed})"
                );
            }
            writer.record_event(
                &SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                    cost_usd: None,
                },
                None,
            );
            store.settle(id).unwrap();
            assert!(
                fs::metadata(&log).unwrap().len() > start,
                "the boundary did not flush (seed {seed})"
            );
        }
    }

    /// The third flush trigger: a turn that streams for a long time hits the
    /// interval and its tail becomes durable mid-turn — still never one
    /// write per delta.
    #[test]
    fn a_long_turn_flushes_on_the_interval_not_per_delta() {
        let dir = scratch("interval");
        let store = Store::with_flush_interval(&dir, std::time::Duration::from_millis(50)).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        let log = dir.join(id.to_string()).join("log.jsonl");
        let header_len = fs::metadata(&log).unwrap().len();

        writer.record_event(
            &SessionEvent::TextDelta {
                text: "mid-turn ".into(),
            },
            None,
        );
        assert_eq!(
            fs::metadata(&log).unwrap().len(),
            header_len,
            "the first delta must only buffer"
        );

        std::thread::sleep(std::time::Duration::from_millis(80));
        writer.record_event(
            &SessionEvent::TextDelta {
                text: "still going".into(),
            },
            None,
        );
        store.settle(id).unwrap();
        assert!(
            fs::metadata(&log).unwrap().len() > header_len,
            "the interval passed and nothing became durable"
        );
    }

    /// AC: a crash mid-turn loses at most the unflushed tail, never the
    /// Thread. The property, at every possible tear: chop the log at any
    /// byte — mid-line, mid-record, mid-UTF-8-character — and the Thread
    /// still loads, with some prefix of the full history. Only a tear inside
    /// the header (a crash inside `create` itself) may fail the load.
    #[test]
    fn a_crash_torn_tail_never_loses_the_thread() {
        let dir = scratch("torn");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        writer.record_prompt("try the café fix");
        for event in claude_turn() {
            writer.record_event(&event, None);
        }
        // Multi-byte characters on the final line: a tear can land inside
        // one, and a loader that insists on whole-file UTF-8 dies there.
        writer.record_event(
            &SessionEvent::TextDelta {
                text: "naïve café ☕ résumé".into(),
            },
            None,
        );
        writer.record_event(
            &SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
            None,
        );
        drop(writer);

        let log = dir.join(id.to_string()).join("log.jsonl");
        let bytes = fs::read(&log).unwrap();
        let header_len = bytes.iter().position(|b| *b == b'\n').unwrap() + 1;
        let full = store.load(id).unwrap().inputs();

        for cut in 0..=bytes.len() {
            fs::write(&log, &bytes[..cut]).unwrap();
            let recovered = match store.load(id) {
                Ok(thread) => thread,
                // Refusal is allowed only for a tear inside `create`'s own
                // header write; once the header's newline is durable, a
                // failed load is a lost Thread.
                Err(e) => {
                    assert!(cut < header_len, "the Thread was lost at cut {cut}: {e}");
                    continue;
                }
            };
            assert_eq!(recovered.provider(), Provider::Claude);
            let inputs = recovered.inputs();
            assert!(
                full.starts_with(&inputs),
                "cut {cut} recovered something the full log never held: {inputs:?}"
            );
        }
    }

    /// Write a raw log for one thread, bypassing the writer — how tests plant
    /// logs from other schema eras and torn files.
    fn plant_log(dir: &Path, thread: &str, contents: &str) {
        let thread_dir = dir.join(thread);
        fs::create_dir_all(&thread_dir).unwrap();
        fs::write(thread_dir.join("log.jsonl"), contents).unwrap();
    }

    /// The frozen contract for schema 1, byte for byte what its writer
    /// produced: no `prompt` records, no `result` on `tool_completed`. Logs
    /// like this exist on disks; they must load forever.
    const V1_LOG: &str = concat!(
        r#"{"schema":1,"provider":"claude"}"#,
        "\n",
        r#"{"type":"init","session_id":"legacy-4f2a","model":"claude-haiku-4-5"}"#,
        "\n",
        r#"{"type":"text","text":"running the suite\n\n"}"#,
        "\n",
        r#"{"type":"tool_started","id":"toolu_9","name":"Bash","input":{"command":"cargo test"}}"#,
        "\n",
        r#"{"type":"tool_completed","id":"toolu_9","output":"42 passed","is_error":false}"#,
        "\n",
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":0.01}"#,
        "\n",
    );

    /// AC: loading a log written at schema v1 succeeds after the bump to v2.
    /// v1 recorded no prompts and no structured results, so the load carries
    /// exactly that — nothing lost, nothing invented.
    #[test]
    fn a_log_written_at_schema_v1_still_loads_after_the_bump() {
        let dir = scratch("v1");
        plant_log(&dir, "7", V1_LOG);

        let store = Store::open(&dir).unwrap();
        let thread = store.load(ThreadId::new(7)).unwrap();
        assert_eq!(thread.provider(), Provider::Claude);
        assert_eq!(thread.resume_target(), Some("legacy-4f2a"));
        assert_eq!(
            thread.inputs(),
            vec![
                Input::Event(SessionEvent::Init {
                    session_id: "legacy-4f2a".into(),
                    model: "claude-haiku-4-5".into(),
                }),
                Input::Event(SessionEvent::TextDelta {
                    text: "running the suite\n\n".into(),
                }),
                Input::Event(SessionEvent::ToolStarted {
                    id: "toolu_9".into(),
                    name: "Bash".into(),
                    input: serde_json::json!({ "command": "cargo test" }),
                }),
                Input::Event(SessionEvent::ToolCompleted {
                    id: "toolu_9".into(),
                    output: "42 passed".into(),
                    is_error: false,
                    result: ToolResult::Opaque,
                }),
                Input::Event(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                    cost_usd: Some(0.01),
                }),
            ]
        );
    }

    /// A resumed old Thread gets new turns. Appending schema-2 records under
    /// a schema-1 header would make the file a lie — a v1 reader would stop
    /// at the first record it cannot know and silently lose everything after
    /// it. So reopening a v1 Thread for writing upgrades the whole log to
    /// the current schema first.
    #[test]
    fn appending_to_a_v1_thread_upgrades_its_log_first() {
        let dir = scratch("v1-append");
        plant_log(&dir, "7", V1_LOG);
        let store = Store::open(&dir).unwrap();

        let mut writer = store.writer(ThreadId::new(7)).unwrap();
        writer.record_prompt("continue where you left off");
        writer.record_event(
            &SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
            None,
        );
        drop(writer);

        let log = dir.join("7").join("log.jsonl");
        let first_line = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(
            first_line.contains(&format!("\"schema\":{SCHEMA_VERSION}")),
            "the log still declares the old schema: {first_line}"
        );

        let thread = store.load(ThreadId::new(7)).unwrap();
        let inputs = thread.inputs();
        assert_eq!(inputs.len(), 7, "history: {inputs:?}");
        assert_eq!(
            inputs[0],
            Input::Event(SessionEvent::Init {
                session_id: "legacy-4f2a".into(),
                model: "claude-haiku-4-5".into(),
            }),
            "the v1 history must survive the upgrade"
        );
        assert_eq!(
            inputs[5],
            Input::Prompt("continue where you left off".into())
        );
    }

    /// The turn after the crash: a torn final line must not swallow what
    /// comes next. Appending straight after the tear would concatenate the
    /// first new record onto the fragment — one unreadable line where the
    /// loader stops, hiding every turn after the crash. Reopening for write
    /// clears the tear first.
    /// A mark appended to a log nobody has touched moves its modification
    /// time, not the Thread's last activity: that is the newest prompt or
    /// completion time the log holds.
    #[test]
    fn last_activity_is_the_newest_turn_not_the_newest_write() {
        let dir = scratch("last-activity");
        plant_log(
            &dir,
            "5",
            concat!(
                r#"{"schema":2,"provider":"codex"}"#,
                "\n",
                r#"{"type":"prompt_observation","sent_at":"2026-01-02T09:00:00+00:00","prompt_id":"a"}"#,
                "\n",
                r#"{"type":"completion_observation","elapsed_ms":10,"completed_at":"2026-01-02T09:05:00+00:00"}"#,
                "\n",
                r#"{"type":"run_state","state":"idle"}"#,
                "\n",
            ),
        );
        let store = Store::open(&dir).unwrap();
        let wrote = store.last_used(ThreadId::new(5)).unwrap();
        let did = store.last_activity(ThreadId::new(5)).unwrap();
        let turn_ended =
            SystemTime::from(ferrite_core::clock::parse_local("2026-01-02T09:05:00+00:00").unwrap());
        assert_eq!(did, turn_ended, "the completion's time, not the file's");
        assert!(wrote > did, "the file was written long after");
    }

    /// Logs from before turns were dated kept only a wall-clock time
    /// (`10:28 am`), and Ferrite's startup appends marks to every open Thread.
    /// Such a log has no known time, whether it ends in marks or in a real
    /// record (its mtime is not the operator's: the owner's "Today" held
    /// Threads untouched for weeks); a dated stamp before the marks is known.
    #[test]
    fn a_legacy_log_has_no_known_activity() {
        let mark = r#"{"type":"mark","facts":{"provider":"claude","workspace":{"kind":"main","checkout":"/w"},"session_project_root":null,"model":"opus","project_id":14,"title":"t","effort":"max"},"summary":{"turns":93,"prompted":true,"subagents":0},"base":{"at":1,"carry":[]}}"#;
        let observed = r#"{"type":"completion_observation","elapsed_ms":73700,"completed_at":"10:28 am","input_tokens":307219,"output_tokens":9}"#;
        let prompted = r#"{"type":"prompt_observation","sent_at":"10:27 am","prompt_id":"a"}"#;
        let header = r#"{"schema":2,"provider":"claude"}"#;
        let log = |records: &[&str]| {
            let mut text = String::from(header);
            for record in records {
                text.push('\n');
                text.push_str(record);
            }
            text.push('\n');
            text
        };
        let dir = scratch("legacy-activity");
        plant_log(&dir, "6", &log(&[prompted, observed, mark, mark, mark]));
        plant_log(
            &dir,
            "7",
            &log(&[prompted, observed, r#"{"type":"run_state","state":"idle"}"#]),
        );
        let dated = r#"{"type":"completion_observation","elapsed_ms":9,"completed_at":"2026-01-02T09:05:00+00:00"}"#;
        plant_log(&dir, "8", &log(&[prompted, dated, mark, mark]));
        let store = Store::open(&dir).unwrap();
        assert_eq!(
            store.last_activity(ThreadId::new(6)),
            None,
            "ends in Ferrite's marks"
        );
        assert_eq!(
            store.last_activity(ThreadId::new(7)),
            None,
            "a legacy stamp has no date, whatever the file's time says"
        );
        assert_eq!(
            store.last_activity(ThreadId::new(8)),
            Some(SystemTime::from(
                ferrite_core::clock::parse_local("2026-01-02T09:05:00+00:00").unwrap()
            )),
            "Ferrite's marks after a dated turn do not hide it"
        );
    }

    #[test]
    fn appending_after_a_crash_never_hides_the_new_turn() {
        let dir = scratch("torn-append");
        plant_log(
            &dir,
            "4",
            concat!(
                r#"{"schema":2,"provider":"codex"}"#,
                "\n",
                r#"{"type":"init","session_id":"0199-thread","model":"gpt-5.4-mini"}"#,
                "\n",
                r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
                "\n",
                // The crash: a record torn mid-write, no newline.
                r#"{"type":"text","te"#,
            ),
        );
        let store = Store::open(&dir).unwrap();

        let mut writer = store.writer(ThreadId::new(4)).unwrap();
        writer.record_prompt("are you still there");
        writer.record_event(
            &SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
            None,
        );
        drop(writer);

        let inputs = store.load(ThreadId::new(4)).unwrap().inputs();
        assert_eq!(
            inputs,
            vec![
                Input::Event(SessionEvent::Init {
                    session_id: "0199-thread".into(),
                    model: "gpt-5.4-mini".into(),
                }),
                Input::Event(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                    cost_usd: None,
                }),
                Input::Prompt("are you still there".into()),
                Input::Event(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                    cost_usd: None,
                }),
            ]
        );
    }

    /// The version gate is what the header line is for: a log from a newer
    /// Ferrite is refused whole, never half-read into a lie.
    #[test]
    fn a_log_from_ferrites_future_is_refused_not_half_read() {
        let dir = scratch("future");
        plant_log(
            &dir,
            "3",
            concat!(
                r#"{"schema":999,"provider":"claude"}"#,
                "\n",
                r#"{"type":"init","session_id":"from-the-future","model":"m"}"#,
                "\n",
            ),
        );

        let store = Store::open(&dir).unwrap();
        match store.load(ThreadId::new(3)) {
            Err(LoadError::FutureSchema { found, supported }) => {
                assert_eq!(found, 999);
                assert_eq!(supported, SCHEMA_VERSION);
            }
            Ok(_) => panic!("a future schema must not load"),
            Err(other) => panic!("expected FutureSchema, got {other:?}"),
        }
    }

    /// What the operator typed and what the agent changed are both history:
    /// the restored Pane must show the prompt echo and the diff card, not
    /// just the prose between them.
    #[test]
    fn the_operator_prompt_and_the_diff_card_survive_the_round_trip() {
        let dir = scratch("prompt-diff");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();

        let mut live = Transcript::default();
        writer.record_prompt("fix the typo");
        live.apply(Input::Prompt("fix the typo".into()));
        for event in [
            SessionEvent::TextDelta {
                text: "Editing now.\n\n".into(),
            },
            SessionEvent::ToolStarted {
                id: "toolu_edit".into(),
                name: "Edit".into(),
                input: serde_json::json!({ "file_path": "/workspace/x.txt" }),
            },
            SessionEvent::ToolCompleted {
                id: "toolu_edit".into(),
                output: "applied".into(),
                is_error: false,
                result: ToolResult::FileEdit {
                    path: "/workspace/x.txt".into(),
                    hunks: vec![ferrite_core::Hunk {
                        old_start: 1,
                        old_lines: 3,
                        new_start: 1,
                        new_lines: 3,
                        lines: vec![
                            " alpha".into(),
                            "-bravo".into(),
                            "+delta".into(),
                            " charlie".into(),
                        ],
                        section: None,
                    }],
                },
            },
            SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
        ] {
            writer.record_event(&event, None);
            live.apply(Input::Event(event));
        }
        drop(writer);

        let thread = Store::open(&dir).unwrap().load(id).unwrap();
        let restored = restore(&thread);
        assert_eq!(restored.blocks(), live.blocks());
    }

    /// CT-3/CT-24: a prompt's send time and a turn's token counts are live
    /// observations kept beside the prompt and the turn's end; reopening
    /// the store replays them exactly, and a log without them draws none.
    #[test]
    fn a_prompts_send_time_and_a_turns_tokens_survive_reopening() {
        let dir = scratch("prompt-time");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
        writer.record_prompt("apply it");
        writer.record_prompt_observation("7:31 pm", None);
        writer.record_event(
            &SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
            None,
        );
        writer.record_completion(
            &ferrite_core::activity::Subject::Main,
            &CompletionFacts {
                elapsed_ms: 41_000,
                completed_at: "7:32 pm".into(),
                input_tokens: Some(3_200),
                output_tokens: Some(1_100),
                account: ferrite_core::account::Account::Cli,
            },
        );
        writer.record_prompt("older log, no time");
        writer.write_now().unwrap();
        drop(writer);

        let restored = restore(&Store::open(&dir).unwrap().load(id).unwrap());
        let prompts: Vec<_> = restored
            .blocks()
            .iter()
            .filter(|block| matches!(block.body, ferrite_core::transcript::Body::Prompt(_)))
            .map(|block| block.sent_at.clone())
            .collect();
        assert_eq!(prompts, [Some("7:31 pm".to_string()), None]);
        let stamp = restored
            .blocks()
            .iter()
            .find_map(|block| match &block.body {
                ferrite_core::transcript::Body::TurnEnd(end) => Some(end.text()),
                _ => None,
            })
            .expect("the turn's stamp");
        assert_eq!(stamp, "41s \u{b7} 1.1k tokens");
    }

    /// Codex's own concepts survive the round trip: reasoning summaries keep
    /// their part structure, token accounting keeps its numbers, and the
    /// provider-native thread id is the resume target. Asserted on `inputs`
    /// rather than Blocks because nothing renders reasoning summaries yet —
    /// the store must not lose what a Pane does not yet draw.
    #[test]
    fn a_codex_turn_keeps_its_reasoning_and_token_accounting() {
        let dir = scratch("codex");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Codex, None, main_choice()).unwrap();

        let usage = SessionEvent::TokenUsage {
            total_tokens: 900,
            input_tokens: 600,
            cached_input_tokens: 100,
            output_tokens: 300,
            reasoning_output_tokens: 120,
            context_window: Some(272_000),
        };
        for event in [
            SessionEvent::Init {
                session_id: "0199a1b2-thread".into(),
                model: "gpt-5.4-mini".into(),
            },
            SessionEvent::ReasoningSummaryDelta {
                text: "planning ".into(),
                summary_index: 0,
            },
            SessionEvent::ReasoningSummaryDelta {
                text: "the fix".into(),
                summary_index: 0,
            },
            SessionEvent::ReasoningSummaryDelta {
                text: "running tests".into(),
                summary_index: 1,
            },
            usage.clone(),
            SessionEvent::TurnEnded {
                outcome: TurnOutcome::Interrupted,
                cost_usd: None,
            },
            SessionEvent::Closed {
                reason: "codex app-server exited: exit status: 0".into(),
            },
        ] {
            writer.record_event(&event, None);
        }
        drop(writer);

        let thread = Store::open(&dir).unwrap().load(id).unwrap();
        assert_eq!(thread.provider(), Provider::Codex);
        assert_eq!(thread.resume_target(), Some("0199a1b2-thread"));
        assert_eq!(
            thread.inputs(),
            vec![
                Input::Event(SessionEvent::Init {
                    session_id: "0199a1b2-thread".into(),
                    model: "gpt-5.4-mini".into(),
                }),
                Input::Event(SessionEvent::ReasoningSummaryDelta {
                    text: "planning the fix".into(),
                    summary_index: 0,
                }),
                Input::Event(SessionEvent::ReasoningSummaryDelta {
                    text: "running tests".into(),
                    summary_index: 1,
                }),
                Input::Event(usage),
                Input::Event(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Interrupted,
                    cost_usd: None,
                }),
                Input::Event(SessionEvent::Closed {
                    reason: "codex app-server exited: exit status: 0".into(),
                }),
            ]
        );
    }

    #[test]
    fn a_flushed_turn_replays_identically_after_reopening() {
        let dir = scratch("roundtrip");
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Claude, None, main_choice()).unwrap();

        let mut live = Transcript::default();
        for event in claude_turn() {
            writer.record_event(&event, None);
            live.apply(Input::Event(event));
        }
        drop(writer);
        drop(store);

        let thread = Store::open(&dir).unwrap().load(id).unwrap();
        assert_eq!(thread.resume_target(), Some("4f2a1c9e-7b30"));

        let restored = restore(&thread);
        assert_eq!(restored.blocks(), live.blocks());
        assert_eq!(restored.session_id(), live.session_id());
        assert_eq!(restored.model(), live.model());
        assert_eq!(restored.last_cost(), live.last_cost());
        assert_eq!(restored.turn_outcome(), live.turn_outcome());
        assert_eq!(restored.turn_completed(), live.turn_completed());
        assert_eq!(restored.status(), live.status());
    }

    #[test]
    fn persisted_turn_outcomes_and_next_prompts_restore_the_completion_reading() {
        let dir = scratch("turn-outcomes");
        let store = Store::open(&dir).unwrap();
        for cost_usd in [None, Some(0.038)] {
            for outcome in [
                TurnOutcome::Completed,
                TurnOutcome::Interrupted,
                TurnOutcome::Error("model overloaded".into()),
            ] {
                let (id, mut writer) = store.create(Provider::Codex, None, main_choice()).unwrap();
                writer.record_prompt("go");
                writer.record_event(
                    &SessionEvent::TurnEnded {
                        outcome: outcome.clone(),
                        cost_usd,
                    },
                    None,
                );

                let reopened = Store::open(&dir).unwrap();
                let mut restored = restore(&reopened.load(id).unwrap());
                restored.apply(Input::Revived);
                assert_eq!(restored.turn_outcome(), Some(&outcome));
                assert_eq!(restored.last_cost(), cost_usd);
                assert_eq!(restored.turn_completed(), outcome == TurnOutcome::Completed);

                writer.record_prompt("next turn");
                writer.write_now().unwrap();
                let mut active = restore(&reopened.load(id).unwrap());
                active.apply(Input::Revived);
                assert_eq!(active.turn_outcome(), Some(&TurnOutcome::Interrupted));
                assert!(!active.turn_completed());
                assert_eq!(active.status(), ferrite_core::transcript::Status::Idle);
                assert!(
                    active.turn_elapsed().is_none(),
                    "replayed activity has no live clock"
                );
            }
        }
    }

    #[test]
    fn a_created_thread_survives_reopening_the_store() {
        let dir = scratch("reopen");
        {
            let store = Store::open(&dir).unwrap();
            let (id, _writer) = store.create(Provider::Claude, None, main_choice()).unwrap();
            assert_eq!(id.to_string(), "1");
        }

        // The fake restart: nothing survives but the directory.
        let store = Store::open(&dir).unwrap();
        let ids = store.thread_ids().unwrap();
        assert_eq!(ids.len(), 1);
        let thread = store.load(ids[0]).unwrap();
        assert_eq!(thread.id, ids[0]);
        assert_eq!(thread.provider(), Provider::Claude);
        assert_eq!(thread.resume_target(), None);
        assert!(thread.inputs().is_empty());
    }
}

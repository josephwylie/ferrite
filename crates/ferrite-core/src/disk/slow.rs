//! A disk a test slows on purpose, and what each call into it took.
//!
//! The calls that wait for the drive (a sync, a write-through rename, a
//! question about a path) take at least [`delay`]; a write to the page cache does not. A log write also
//! waits for a sync of the same open file, as Windows makes it: a cloned
//! handle is the same kernel file object, which runs one call at a time. So
//! does opening, reading or closing that file through a handle of its own,
//! which Windows may hold until the sync is over.
//! With no delay set, every call takes what the real disk takes.
//!
//! It is also where a test stops the writers, as a crash would
//! ([`crash_after`]), and asks what a power cut would leave of a file
//! ([`kept`]).

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Call {
    /// A file synced.
    Sync,
    /// A file renamed over another, written through on Windows.
    Rename,
    /// A small document written beside the one it replaces.
    Create,
    /// Records written to a Thread's log.
    Log,
    /// A path or an open file looked up: whether it exists, how long it is.
    Look,
    /// One pass of the Server's pump: what its calls sit in.
    Pass,
}

/// One call, once it returned.
#[derive(Debug, Clone, Copy)]
pub struct Took {
    pub call: Call,
    pub thread: ThreadId,
    pub at: Instant,
    pub took: Duration,
    /// A sync of the same open file was running as it began.
    pub behind_sync: bool,
}

struct Syncing {
    file: usize,
    /// Where it is, on Windows.
    path: Option<PathBuf>,
    began: Instant,
    /// When the pretended part ends.
    slow_until: Instant,
}

struct Disk {
    delay: Duration,
    /// How much longer a log takes to be opened for a read.
    reading: Duration,
    /// How much longer one that was read takes to be closed.
    closing: Duration,
    syncing: Vec<Syncing>,
    /// `None` until it is first asked for.
    took: Option<Vec<Took>>,
    /// How many more steps are taken before every writer stops.
    steps: Option<usize>,
    /// The writers that stopped.
    stopped: Vec<ThreadId>,
    /// The threads that never stop.
    spared: Vec<ThreadId>,
    /// Whether what a provider keeps on this disk cannot be read for now.
    unread: bool,
    /// How much of each file a sync covered.
    synced: Vec<(FileId, u64)>,
}

static DISK: Mutex<Disk> = Mutex::new(Disk {
    delay: Duration::ZERO,
    reading: Duration::ZERO,
    closing: Duration::ZERO,
    syncing: Vec::new(),
    took: None,
    steps: None,
    stopped: Vec::new(),
    spared: Vec::new(),
    unread: false,
    synced: Vec::new(),
});

static GO_ON: Condvar = Condvar::new();

/// Taken to read while a file changes its name, and `Disk::synced` with it. Apart from
/// `DISK`, which every call takes and none may hold for as long as a drive
/// takes to rename.
static NAMES: RwLock<()> = RwLock::new(());

fn disk() -> MutexGuard<'static, Disk> {
    DISK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From now on, each call that waits for the drive takes `delay` more.
pub fn delay(delay: Duration) {
    disk().delay = delay;
}

/// From now on, each log opened to be read takes `delay` more, as one that is
/// long does.
pub fn reading(delay: Duration) {
    disk().reading = delay;
}

/// From now on, each log that was read takes `delay` more to be closed, as
/// one behind a sync does on Windows.
pub fn closing(delay: Duration) {
    disk().closing = delay;
}

/// The log at `path` is about to be opened to be read.
pub fn open_log(path: &Path) {
    drop(beside(path));
    let delay = disk().reading;
    std::thread::sleep(delay);
}

/// The log at `path`, which was read, is about to be closed.
pub fn close_log(path: &Path) {
    drop(beside(path));
    let delay = disk().closing;
    std::thread::sleep(delay);
}

/// Every call that returned since this was last asked, in that order; the
/// first time, none, and keeping them starts.
pub fn take() -> Vec<Took> {
    disk().took.replace(Vec::new()).unwrap_or_default()
}

/// From now on, `steps` more steps are taken and then every writer stops
/// where it is, as a crash there would; `None` lets them go on.
pub fn crash_after(steps: Option<usize>) {
    let mut disk = disk();
    (disk.steps, disk.stopped) = (steps, Vec::new());
    GO_ON.notify_all();
}

/// This thread goes on whatever [`crash_after`] says: a window's, whose files
/// are not the ones the test stops.
pub fn spare_this_thread() {
    disk().spared.push(std::thread::current().id());
}

/// Whether a writer stopped (`crash_after`).
pub fn crashed() -> bool {
    !disk().stopped.is_empty()
}

/// Whether `thread` stopped.
pub fn crashed_on(thread: ThreadId) -> bool {
    disk().stopped.contains(&thread)
}

/// A writer is about to write, sync, rename, or say that it did.
pub fn step() {
    let mut disk = disk();
    if disk.spared.contains(&std::thread::current().id()) {
        return;
    }
    if let Some(left) = &mut disk.steps {
        if let Some(fewer) = left.checked_sub(1) {
            *left = fewer;
            return;
        }
        disk.stopped.push(std::thread::current().id());
    }
    drop(
        GO_ON
            .wait_while(disk, |disk| !disk.stopped.is_empty())
            .unwrap_or_else(PoisonError::into_inner),
    );
}

/// Whether whoever reads what a provider keeps on this disk ([`read`]) waits
/// from now on, for as long as this says so.
pub fn stop_reads(stop: bool) {
    disk().unread = stop;
    GO_ON.notify_all();
}

/// A file a provider keeps is about to be read.
pub fn read() {
    drop(GO_ON.wait_while(disk(), |disk| disk.unread).unwrap_or_else(PoisonError::into_inner));
}

/// What of the file at `path` is on the drive: what a power cut leaves. A
/// file is known by the name it was synced under.
pub fn kept(path: &Path) -> io::Result<Vec<u8>> {
    let _names = NAMES.write().unwrap_or_else(PoisonError::into_inner);
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let file = id(&file);
    let synced = disk().synced.iter().find(|(synced, _)| *synced == file).map_or(0, |(_, len)| *len);
    bytes.truncate(synced as usize);
    Ok(bytes)
}

/// `rename` has `from` go by `to`, beside it: what is on the drive of it goes
/// along, and [`kept`] sees both or neither.
#[cfg(windows)]
pub fn renaming(from: &Path, to: &Path, rename: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let _names = NAMES.read().unwrap_or_else(PoisonError::into_inner);
    rename()?;
    let Some((name, to)) = from.file_name().zip(File::open(to).ok().and_then(|to| id(&to))) else {
        return Ok(());
    };
    let from = Some(to.with_file_name(name));
    let to = Some(to);
    let mut disk = disk();
    disk.synced.retain(|(file, _)| *file != to);
    if let Some((file, _)) = disk.synced.iter_mut().find(|(file, _)| *file == from) {
        *file = to;
    }
    Ok(())
}

/// Elsewhere a file is known by its number, which it keeps.
#[cfg(not(windows))]
pub fn renaming(_: &Path, _: &Path, rename: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    rename()
}

/// The files under `dir` this process holds open now, each as often as it is
/// open. An operating system allows a process only so many: macOS 256, unless
/// it asks for more.
pub fn open_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let dir = std::fs::canonicalize(dir)?;
    Ok(all_open()?.into_iter().filter(|file| file.starts_with(&dir)).collect())
}

/// Handles are named by small multiples of four, and one not in use answers at
/// once that it is not.
#[cfg(windows)]
fn all_open() -> io::Result<Vec<PathBuf>> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};
    // SAFETY: it only asks what a handle is.
    let on_disk = |handle: &usize| unsafe { GetFileType(*handle as _) == FILE_TYPE_DISK };
    Ok((4..1 << 18).step_by(4).filter(on_disk).filter_map(path).collect())
}

#[cfg(unix)]
fn all_open() -> io::Result<Vec<PathBuf>> {
    let open = std::fs::read_dir("/dev/fd")?;
    Ok(open.flatten().filter_map(|fd| path_of(fd.file_name().to_str()?.parse().ok()?)).collect())
}

#[cfg(target_os = "macos")]
fn path_of(fd: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut name = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the buffer is as long as the call asks; a refused one answers -1.
    if unsafe { libc::fcntl(fd, libc::F_GETPATH, name.as_mut_ptr()) } == -1 {
        return None;
    }
    name.truncate(name.iter().position(|byte| *byte == 0)?);
    Some(std::ffi::OsString::from_vec(name).into())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn path_of(fd: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()
}

/// Whether a sync is running.
pub fn syncing() -> bool {
    !disk().syncing.is_empty()
}

/// A call that is running: it ends, and is kept, when this drops.
#[must_use]
pub struct Running {
    call: Call,
    at: Instant,
    /// The file it syncs.
    syncs: Option<usize>,
    /// The same, and how long it was then.
    covers: Option<(FileId, u64)>,
    behind_sync: bool,
}

impl Running {
    fn new(call: Call) -> Self {
        Self {
            call,
            at: Instant::now(),
            syncs: None,
            covers: None,
            behind_sync: false,
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut disk = disk();
        if let Some(file) = self.syncs {
            disk.syncing
                .retain(|sync| (sync.file, sync.began) != (file, self.at));
        }
        if let Some((file, len)) = self.covers.take() {
            disk.synced.retain(|(synced, _)| *synced != file);
            disk.synced.push((file, len));
        }
        if let Some(kept) = &mut disk.took {
            kept.push(Took {
                call: self.call,
                thread: std::thread::current().id(),
                at: self.at,
                took: self.at.elapsed(),
                behind_sync: self.behind_sync,
            });
        }
    }
}

/// A call other than a sync or a log write begins.
pub fn call(call: Call) -> Running {
    if matches!(call, Call::Rename | Call::Create) {
        step();
    }
    let running = Running::new(call);
    if call == Call::Rename && cfg!(windows) {
        let delay = disk().delay;
        std::thread::sleep(delay);
    }
    running
}

/// Something is about to be asked of a path.
pub fn look() {
    let _running = Running::new(Call::Look);
    let delay = disk().delay;
    std::thread::sleep(delay);
}

/// `file` is about to be synced.
pub fn sync(file: &File) -> Running {
    step();
    let mut running = Running::new(Call::Sync);
    running.covers = file.metadata().ok().map(|metadata| (id(file), metadata.len()));
    let file = handle(file);
    running.syncs = Some(file);
    let path = path(file);
    let delay = {
        let mut disk = disk();
        let delay = disk.delay;
        disk.syncing.push(Syncing {
            file,
            path,
            began: running.at,
            slow_until: running.at + delay,
        });
        delay
    };
    std::thread::sleep(delay);
    running
}

/// Records are about to be written to the log `file`.
pub fn log(file: &File) -> Running {
    step();
    let file = handle(file);
    behind(Call::Log, |sync| same_open_file(sync.file, file))
}

/// The file at `path` is about to be opened, if only to ask its time, or read
/// or closed through a handle that no sync runs through.
pub fn beside(path: &Path) -> Running {
    let asked = std::path::absolute(path).ok();
    behind(Call::Look, |sync| {
        // One file in one Store: its folder's and its own name tell it.
        let tail = |path: &Path| {
            path.components()
                .rev()
                .take(3)
                .map(|part| part.as_os_str().to_owned())
                .collect::<Vec<_>>()
        };
        matches!((&sync.path, &asked), (Some(syncing), Some(asked)) if tail(syncing) == tail(asked))
    })
}

fn behind(call: Call, waits: impl Fn(&Syncing) -> bool) -> Running {
    let mut running = Running::new(call);
    let until = disk()
        .syncing
        .iter()
        .filter(|sync| waits(sync))
        .map(|sync| sync.slow_until)
        .max();
    if let Some(until) = until {
        running.behind_sync = true;
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
    }
    running
}

#[cfg(windows)]
type FileId = Option<PathBuf>;

#[cfg(windows)]
fn id(file: &File) -> FileId {
    path(handle(file))
}

#[cfg(not(windows))]
type FileId = Option<(u64, u64)>;

#[cfg(not(windows))]
fn id(file: &File) -> FileId {
    use std::os::unix::fs::MetadataExt;
    file.metadata().ok().map(|metadata| (metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn handle(file: &File) -> usize {
    use std::os::windows::io::AsRawHandle;
    file.as_raw_handle() as usize
}

#[cfg(windows)]
fn path(file: usize) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut name = [0u16; 1024];
    // SAFETY: the buffer is as long as it says; a refused handle answers 0.
    let len = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW(
            file as _,
            name.as_mut_ptr(),
            name.len() as u32,
            0,
        )
    } as usize;
    (1..name.len())
        .contains(&len)
        .then(|| std::ffi::OsString::from_wide(&name[..len]).into())
}

/// Elsewhere another handle does not wait for a sync of its file.
#[cfg(not(windows))]
fn path(_: usize) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn same_open_file(one: usize, other: usize) -> bool {
    // SAFETY: it only compares; a handle closed meanwhile compares unequal.
    unsafe { windows_sys::Win32::Foundation::CompareObjectHandles(one as _, other as _) != 0 }
}

#[cfg(not(windows))]
fn handle(file: &File) -> usize {
    use std::os::fd::AsRawFd;
    file.as_raw_fd() as usize
}

/// Elsewhere a write does not wait for a sync of its file.
#[cfg(not(windows))]
fn same_open_file(_: usize, _: usize) -> bool {
    false
}

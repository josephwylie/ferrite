//! A disk a test slows on purpose, and what each call into it took.
//!
//! The calls that wait for the drive (a sync, a write-through rename) take
//! at least [`delay`]; a write to the page cache does not. A log write also
//! waits for a sync of the same open file, as Windows makes it: a cloned
//! handle is the same kernel file object, which runs one call at a time. So
//! does opening that file by its path, which Windows holds until the sync
//! is over.
//! With no delay set, every call takes what the real disk takes.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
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
    syncing: Vec<Syncing>,
    /// `None` until it is first asked for.
    took: Option<Vec<Took>>,
}

static DISK: Mutex<Disk> = Mutex::new(Disk {
    delay: Duration::ZERO,
    syncing: Vec::new(),
    took: None,
});

fn disk() -> MutexGuard<'static, Disk> {
    DISK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From now on, each call that waits for the drive takes `delay` more.
pub fn delay(delay: Duration) {
    disk().delay = delay;
}

/// Every call that returned since this was last asked, in that order; the
/// first time, none, and keeping them starts.
pub fn take() -> Vec<Took> {
    disk().took.replace(Vec::new()).unwrap_or_default()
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
    behind_sync: bool,
}

impl Running {
    fn new(call: Call) -> Self {
        Self {
            call,
            at: Instant::now(),
            syncs: None,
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
    let running = Running::new(call);
    if call == Call::Rename && cfg!(windows) {
        let delay = disk().delay;
        std::thread::sleep(delay);
    }
    running
}

/// `file` is about to be synced.
pub fn sync(file: &File) -> Running {
    let mut running = Running::new(Call::Sync);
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
    let file = handle(file);
    behind(Call::Log, |sync| same_open_file(sync.file, file))
}

/// The file at `path` is about to be opened, if only to ask its time.
pub fn open(path: &Path) -> Running {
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

/// Elsewhere an open does not wait for a sync of its file.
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

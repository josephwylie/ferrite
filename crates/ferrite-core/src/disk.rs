//! Free space on a volume, for the bar's `N GB free` (SPEC §5.7, §8) and a
//! machine's load (`machine_load`), the removal of stale files from a folder Ferrite rewrites as it goes, and
//! the replacement of a small whole file that a crash cannot tear.
//!
//! The free space is a blocking operating-system query (`statvfs`,
//! `GetDiskFreeSpaceExW`): callers run it off the UI thread. It answers the
//! bytes an unprivileged writer may still use, which is what fills up under a
//! Thread's checkout.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub mod pump;
#[cfg(any(test, feature = "test-support"))]
pub mod slow;

/// Free space is worth a look under this, and short under [`SHORT`].
pub const LOW: u64 = 20 * GB;
pub const SHORT: u64 = 5 * GB;
/// A gigabyte as disks are sold and said.
pub const GB: u64 = 1_000_000_000;

/// The caller is about to ask the disk something of a path. A folder can be
/// on a drive that sleeps or a share that is gone, and then the answer takes
/// as long as a sync, so it is one more wait the pump may not make.
#[track_caller]
pub fn asks() {
    pump::waits();
    #[cfg(any(test, feature = "test-support"))]
    slow::look();
}

/// Whether anything is at `path`.
#[track_caller]
pub fn exists(path: &Path) -> bool {
    asks();
    path.exists()
}

/// `path` as the disk spells it, every link on it followed.
#[track_caller]
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    asks();
    dunce::canonicalize(path)
}

/// What a volume holds and has left, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

/// The space on the volume holding `path`, `free` to this user; `None`
/// when the system cannot say (the path is gone, the query failed).
pub fn space(path: &Path) -> Option<Space> {
    imp::space(path)
}

/// Where the volume holding `path` is mounted: `C:\`, `/`, `/Volumes/Work`.
pub fn volume(path: &Path) -> Option<PathBuf> {
    imp::volume(path)
}

/// The bytes free to this user on the volume holding `path`.
pub fn free_bytes(path: &Path) -> Option<u64> {
    space(path).map(|space| space.free)
}

/// Removes the files in `dir` last written at least `age` ago.
pub fn remove_stale(dir: &Path, age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|elapsed| elapsed >= age);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The least free space across the volumes holding `paths`: the one that
/// fills first. `None` when no path could be read.
pub fn least_free<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<u64> {
    paths.into_iter().filter_map(free_bytes).min()
}

/// Put `bytes` in place of a small whole-file document (the settings, the
/// registry) so that a crash or power cut at any moment leaves
/// the old file or the new one, never a torn one: written beside, synced
/// behind a barrier so the contents reach the drive before the rename can
/// (ADR 0009), renamed over, the rename made durable by syncing the
/// directory. A symlinked file is written through to its target, so the
/// link the operator made survives.
///
/// Each document has one writer at a time, so its temp file has one fixed
/// name: one a crash left behind is simply written over next time.
/// Once the rename is done the new file is the answer; a directory that
/// will not sync is logged, not returned, so a caller never rolls back to
/// a state the disk no longer holds.
pub fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        dunce::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    (|| {
        #[cfg(any(test, feature = "test-support"))]
        let creating = slow::call(slow::Call::Create);
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        #[cfg(any(test, feature = "test-support"))]
        drop(creating);
        sync_ordered(&file)?;
        rename_over(&tmp, &path)
    })()
    .inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    if let Err(error) = sync_dir(path.parent().unwrap_or(Path::new("."))) {
        crate::log!("{} replaced but not synced: {error}", path.display());
    }
    Ok(())
}

/// Sync a file behind a barrier: its writes reach the drive before any
/// that follow (ADR 0009). For files beside the logs, like the queue.
pub fn sync_ordered(file: &File) -> io::Result<()> {
    pump::waits();
    #[cfg(any(test, feature = "test-support"))]
    let _disk = slow::sync(file);
    barrier(file)
}

#[cfg(target_os = "macos")]
fn barrier(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    const F_BARRIERFSYNC: std::ffi::c_int = 85;
    extern "C" {
        fn fcntl(fd: std::ffi::c_int, cmd: std::ffi::c_int, ...) -> std::ffi::c_int;
    }
    // SAFETY: F_BARRIERFSYNC takes no argument and only reads the
    // descriptor, which `file` keeps open for the call.
    if unsafe { fcntl(file.as_raw_fd(), F_BARRIERFSYNC) } == -1 {
        // A filesystem without barriers still gets its writes to disk.
        return file.sync_data();
    }
    Ok(())
}

/// Elsewhere the data sync orders writes already (`fdatasync`,
/// `FlushFileBuffers`).
#[cfg(not(target_os = "macos"))]
fn barrier(file: &File) -> io::Result<()> {
    file.sync_data()
}

/// `attempt` to open or replace a file. Windows refuses while another program,
/// such as a virus scanner or a backup, has the file to itself, or is still
/// reading one to be replaced: that is waited for, but not for long. The
/// caller says that it waits (`pump::waits`).
pub fn once_let_go<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const LET_GO: std::time::Duration = std::time::Duration::from_millis(250);
    let until = std::time::Instant::now() + LET_GO;
    loop {
        let done = attempt();
        let refused = done.as_ref().err().and_then(io::Error::raw_os_error);
        let held = cfg!(windows) && matches!(refused, Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION));
        if !held || std::time::Instant::now() >= until {
            return done;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Rename `from` over `to`. The rename survives a crash once its
/// directory is synced (`sync_dir`).
#[cfg(not(windows))]
pub fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Windows has no directory sync; the move itself is written through. It
/// refuses while anyone has `to` open (`once_let_go`).
#[cfg(windows)]
pub fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    pump::waits();
    #[cfg(any(test, feature = "test-support"))]
    let _disk = slow::call(slow::Call::Rename);
    use std::os::windows::ffi::OsStrExt;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let (old, new) = (wide(from), wide(to));
    let replace = || {
        let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
        // SAFETY: both paths are NUL-terminated wide strings alive for the call.
        match unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), flags) } {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    };
    #[cfg(any(test, feature = "test-support"))]
    let replace = || slow::renaming(from, to, replace);
    once_let_go(replace)
}

/// Make a rename inside `dir` durable: sync the directory itself.
#[cfg(unix)]
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    pump::waits();
    use std::os::fd::AsRawFd;
    extern "C" {
        fn fsync(fd: std::ffi::c_int) -> std::ffi::c_int;
    }
    let dir = File::open(dir)?;
    // SAFETY: fsync only reads the descriptor, which `dir` keeps open.
    if unsafe { fsync(dir.as_raw_fd()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Windows renames write through (`rename_over`); there is nothing to sync.
#[cfg(not(unix))]
pub fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
mod imp {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    use super::Space;

    /// The furthest directory up from `path` still on its device.
    pub fn volume(path: &Path) -> Option<PathBuf> {
        let path = path.canonicalize().ok()?;
        let device = path.metadata().ok()?.dev();
        path.ancestors()
            .take_while(|up| up.metadata().is_ok_and(|up| up.dev() == device))
            .last()
            .map(Path::to_path_buf)
    }

    pub fn space(path: &Path) -> Option<Space> {
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: `path` is a NUL-terminated string that outlives the call,
        // and `stat` is a writable buffer of the struct's size, read only
        // after the call says it filled it.
        if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: `statvfs` returned 0, so it wrote the whole struct.
        let stat = unsafe { stat.assume_init() };
        #[allow(clippy::unnecessary_cast)] // the field widths differ by platform
        Some(Space {
            free: stat.f_bavail as u64 * stat.f_frsize as u64,
            total: stat.f_blocks as u64 * stat.f_frsize as u64,
        })
    }
}

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumePathNameW};

    use super::Space;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub fn volume(path: &Path) -> Option<PathBuf> {
        let path = wide(path);
        let mut mount = vec![0u16; path.len().max(4) + 1];
        // SAFETY: `path` is NUL-terminated, and `mount` is writable for the
        // length passed; both outlive the call.
        let ok = unsafe { GetVolumePathNameW(path.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) };
        let end = mount.iter().position(|unit| *unit == 0)?;
        (ok != 0).then(|| std::ffi::OsString::from_wide(&mount[..end]).into())
    }

    pub fn space(path: &Path) -> Option<Space> {
        let wide = wide(path);
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: `wide` is NUL-terminated and outlives the call; the two
        // out-pointers are live u64s, the third may be null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(Space { free, total })
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    pub fn space(_: &std::path::Path) -> Option<super::Space> {
        None
    }

    pub fn volume(_: &std::path::Path) -> Option<std::path::PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows refuses to rename over a file anyone has open, however they
    /// opened it: a save waits for a reader that is soon done.
    #[test]
    fn a_document_someone_is_reading_is_replaced_once_they_are_done() {
        let path = std::env::temp_dir().join(format!("ferrite-disk-read-{}.json", std::process::id()));
        fs::write(&path, "old").unwrap();
        let reader = File::open(&path).unwrap();
        let reads = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(reader);
        });
        replace_file(&path, b"new").unwrap();
        reads.join().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_real_directory_has_a_reading_and_a_missing_one_none() {
        let here = std::env::temp_dir();
        assert!(space(&here).is_some_and(|space| 0 < space.total && space.free <= space.total));
        let mount = volume(&here).expect("a volume holds it");
        assert_eq!(volume(&mount), Some(mount.clone()), "{mount:?} is its own mount");
        let gone = here.join("ferrite-disk-no-such-dir-4f1c");
        assert_eq!(free_bytes(&gone), None);
        assert_eq!(least_free([gone.as_path()]), None);
        // A missing path is skipped, not the least. Free space moves under
        // a live disk, so two readings need not agree to the byte.
        assert!(least_free([gone.as_path(), here.as_path()]).is_some());
    }
}

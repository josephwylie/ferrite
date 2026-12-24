//! How long the files of a Thread's log stay open. One rule holds for those
//! that write it, sync it and read it: a file closes once it was not used for
//! `LINGER`, or at once where the process has `MOST` open already, nobody is
//! left to use it, or a use of it failed.
//!
//! Opening one costs more than using it: a virus scanner looks at each file
//! that was opened before it can be read. Keeping each open costs a process
//! that may hold only so many, and Windows moves no folder a file is open in.

use std::fs::File;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

pub(super) const LINGER: Duration = Duration::from_secs(2);

/// Every open Thread may write at one moment, as when a Server starts. macOS
/// lets a process have 256 files open, unless it asks for more, and an agent
/// takes 3: with 40 of them this leaves 104 for the rest. It is enough for 10
/// Threads at work, which use 3 each.
const MOST: usize = 32;

static OPEN: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(test, feature = "test-support"))]
static OPENED: AtomicUsize = AtomicUsize::new(0);

/// How long a file that is allowed `linger` stays open unused, as things are.
pub(super) fn lingers(linger: Duration) -> Duration {
    match OPEN.load(Ordering::Relaxed) > MOST {
        true => Duration::ZERO,
        false => linger,
    }
}

/// How often this process opened a log so far.
#[cfg(any(test, feature = "test-support"))]
pub fn logs_opened() -> usize {
    OPENED.load(Ordering::Relaxed)
}

/// An open file of a log, counted for as long as it is.
pub(super) struct Open(File);

impl From<File> for Open {
    fn from(file: File) -> Self {
        OPEN.fetch_add(1, Ordering::Relaxed);
        #[cfg(any(test, feature = "test-support"))]
        OPENED.fetch_add(1, Ordering::Relaxed);
        Self(file)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Deref for Open {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl DerefMut for Open {
    fn deref_mut(&mut self) -> &mut File {
        &mut self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::compat_tests::scratch;
    use crate::store::{Store, ThreadWriter};
    use ferrite_core::checkout::WorkspaceBinding;
    use ferrite_core::disk::slow::open_files;
    use ferrite_core::provider::Provider;
    use std::time::Instant;

    /// Forty Threads that each just said something, and still can.
    fn said(store: &Store) -> Vec<ThreadWriter> {
        let said = (0..40).map(|_| {
            let binding = WorkspaceBinding::Main { checkout: store.dir().into() };
            let (_, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
            writer.record_prompt("said");
            writer
        });
        said.collect()
    }

    /// Wait until no more than `most` logs of `store` are open.
    fn until_open(store: &Store, most: usize) {
        let logs = || {
            let open = open_files(store.dir()).unwrap().into_iter();
            open.filter(|file| file.ends_with("log.jsonl")).count()
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while logs() > most {
            assert!(Instant::now() < deadline, "{} logs are open", logs());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn threads_that_said_something_a_while_ago_hold_no_log_open() {
        let store = Store::open(scratch("open-idle")).unwrap().lingering(Duration::from_millis(100));
        let _writers = said(&store);
        store.settle_all();
        until_open(&store, 0);
    }

    /// Those past the limit do not wait for their time to be up.
    #[test]
    fn many_threads_that_write_at_one_moment_leave_few_logs_open() {
        let store = Store::open(scratch("open-many")).unwrap().lingering(Duration::from_secs(3600));
        let _writers = said(&store);
        store.settle_all();
        until_open(&store, MOST);
    }
}

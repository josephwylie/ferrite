//! The Store's writing half: a lane for each file, which saves what it is
//! handed in order, on a thread of its own while it has any. A slow or
//! refusing file delays only what is saved to it.

use super::log::Log;
use super::receipt::{wait_all, Receipt, Saved, Settles};
use super::worker::lock;
use super::Shared;
use ferrite_core::disk::pump;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;

/// Promises one file has waiting before it refuses more: by then the disk
/// is not slow but stuck, and whoever asks is better told.
pub(super) const WAITING: usize = 64;

pub(super) const BEHIND: &str =
    "the disk is not keeping up: nothing more can be saved until it does";

/// Every way a document changes on disk.
pub enum Change {
    Whole(Vec<u8>),
    /// In a file only this user may read.
    Private(Vec<u8>),
    /// Worked out in the document's turn from what the disk holds.
    Edit(Box<dyn FnOnce(Option<Vec<u8>>) -> io::Result<Change> + Send>),
    Remove,
    Nothing,
}

/// What a promise does in its turn, told how what it comes after ended.
pub(super) type Job = Box<dyn FnOnce(Saved) -> io::Result<()> + Send>;

struct Save {
    job: Job,
    /// What must be over first.
    after: Vec<Receipt>,
    told: Settles,
}

#[derive(Default)]
struct Lane {
    promised: VecDeque<Save>,
    /// A Thread's log with something to write.
    log: Option<Arc<Log>>,
    /// What nobody waits for: the newest bytes alone.
    derived: Option<Vec<u8>>,
}

enum Next {
    Promised(Save),
    Log(Arc<Log>),
    Derived(Vec<u8>),
}

#[derive(Default)]
pub(super) struct Lanes {
    /// The lanes with work, each served by its thread.
    lanes: Mutex<BTreeMap<PathBuf, Lane>>,
    /// Notified after every save.
    moved: Condvar,
}

impl Lanes {
    /// Do `job` in the turn of the file at `path`, once every one of
    /// `after` is over.
    pub(super) fn promise(
        &self,
        shared: &Arc<Shared>,
        path: PathBuf,
        after: Vec<Receipt>,
        job: Job,
    ) -> io::Result<Receipt> {
        let (told, receipt) = Settles::pending();
        let save = Save { job, after, told };
        self.hand(shared, path, |lane| {
            if lane.promised.len() >= WAITING {
                return Err(io::Error::other(BEHIND));
            }
            lane.promised.push_back(save);
            Ok(())
        })?;
        Ok(receipt)
    }

    /// Write what waits for `log`.
    pub(super) fn append(&self, shared: &Arc<Shared>, log: &Arc<Log>) -> io::Result<()> {
        self.hand(shared, log.path().to_path_buf(), |lane| {
            lane.log = Some(log.clone());
            Ok(())
        })
    }

    pub(super) fn derive(&self, shared: &Arc<Shared>, path: PathBuf, bytes: Vec<u8>) -> io::Result<()> {
        self.hand(shared, path, |lane| {
            lane.derived = Some(bytes);
            Ok(())
        })
    }

    fn hand(
        &self,
        shared: &Arc<Shared>,
        path: PathBuf,
        hand: impl FnOnce(&mut Lane) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut lanes = lock(&self.lanes);
        if let Some(lane) = lanes.get_mut(&path) {
            return hand(lane);
        }
        let mut lane = Lane::default();
        hand(&mut lane)?;
        // The thread holds the store: opened again meanwhile, it is the
        // same one, and reads there wait for these saves.
        let (shared, served) = (shared.clone(), path.clone());
        std::thread::Builder::new()
            .name("ferrite-save".into())
            .spawn(move || shared.lanes.serve(&served))?;
        lanes.insert(path, lane);
        Ok(())
    }

    fn serve(&self, path: &Path) {
        while let Some(next) = self.next(path) {
            match next {
                Next::Promised(save) => save.run(path),
                // What it could not write it keeps, and tries again.
                Next::Log(log) => drop(log.write()),
                Next::Derived(bytes) => {
                    if let Err(error) = caught(|| replace_unsynced(path, &bytes)) {
                        ferrite_core::log!("{} could not be kept: {error}", path.display());
                    }
                }
            }
        }
    }

    /// The next save of the document at `path`; none, and its lane is over.
    fn next(&self, path: &Path) -> Option<Next> {
        let mut lanes = lock(&self.lanes);
        let lane = lanes.get_mut(path)?;
        let next = lane
            .promised
            .pop_front()
            .map(Next::Promised)
            .or_else(|| lane.log.take().map(Next::Log))
            .or_else(|| lane.derived.take().map(Next::Derived));
        if next.is_none() {
            lanes.remove(path);
            self.moved.notify_all();
        }
        next
    }

    pub(super) fn busy(&self) -> bool {
        !lock(&self.lanes).is_empty()
    }

    /// Wait until every lane `of` picks is over, or `until`: whether they
    /// are.
    pub(super) fn wait(&self, of: impl Fn(&Path) -> bool, until: Option<Instant>) -> bool {
        pump::waits();
        let mut lanes = lock(&self.lanes);
        while lanes.keys().any(|path| of(path)) {
            let Some(until) = until else {
                lanes = self.moved.wait(lanes).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            lanes = self
                .moved
                .wait_timeout(lanes, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// Refuse what waits to be saved under `dir`, a Thread's that is going.
    pub(super) fn forget(&self, dir: &Path) {
        let gone: Vec<Save> = lock(&self.lanes)
            .iter_mut()
            .filter(|(path, _)| path.starts_with(dir))
            .flat_map(|(_, lane)| {
                lane.derived = None;
                std::mem::take(&mut lane.promised)
            })
            .collect();
        for save in gone {
            save.told.settle(Err("its Thread was deleted".into()));
        }
    }
}

/// `work`, a panic in it an error like any other: whoever serves a file
/// goes on to what waits behind it.
pub(super) fn caught<T>(work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(io::Error::other("whoever was saving it panicked")))
}

impl Save {
    fn run(self, path: &Path) {
        let ready = wait_all(&self.after);
        #[cfg(any(test, feature = "test-support"))]
        ferrite_core::disk::slow::step();
        let saved = caught(|| (self.job)(ready)).map_err(|error| error.to_string());
        if let Err(error) = &saved {
            ferrite_core::log!("{}: {error}", path.display());
        }
        #[cfg(any(test, feature = "test-support"))]
        ferrite_core::disk::slow::step();
        self.told.settle(saved);
    }
}

impl Change {
    pub(super) fn make(self, path: &Path) -> io::Result<()> {
        match self {
            Change::Whole(bytes) => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                ferrite_core::disk::replace_file(path, &bytes)
            }
            Change::Private(bytes) => ferrite_core::machine::remote::write_private(path, &bytes),
            Change::Edit(edit) => edit(read_file(path)?)?.make(path),
            Change::Nothing => Ok(()),
            Change::Remove => match std::fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        }
    }
}

pub(super) fn read_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    pump::waits();
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whole or not at all to every reader, but not synced: a power cut may
/// lose it, and what it says is learned again.
fn replace_unsynced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut beside = path.as_os_str().to_owned();
    beside.push(".tmp");
    let beside = PathBuf::from(beside);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&beside, bytes)
        .and_then(|()| std::fs::rename(&beside, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&beside);
        })
}

//! What the disk says of the folders an act names, asked before the act is
//! carried out. A folder can be on a drive that sleeps or a share that is
//! gone, so the pump asks nothing of one itself (ADR 0009): the Server asks
//! here on a thread of its own, then carries out the act with what was said
//! (`Engine::know`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use ferrite_core::folder::expand_home;
use ferrite_core::repository::repository_key;

use super::{checkout_of, Checkout};

/// Each folder looked at, under its path as it was named. One that was not
/// is asked of the disk there and then, which only a host with nothing else
/// to serve may do.
#[derive(Debug, Default)]
pub struct Looked(BTreeMap<PathBuf, Folder>);

#[derive(Debug)]
struct Folder {
    resolved: Result<PathBuf, (io::ErrorKind, String)>,
    checkout: Option<Checkout>,
    repository: Option<String>,
}

impl Looked {
    /// Look at `folders`, and at what an act goes on to from each: the same
    /// folder as the disk spells it, and the main checkout of its worktree.
    pub fn at(mut folders: Vec<PathBuf>) -> Self {
        let mut looked = BTreeMap::new();
        while let Some(path) = folders.pop() {
            if looked.contains_key(&path) {
                continue;
            }
            let folder = Folder {
                resolved: resolve(&path).map_err(|error| (error.kind(), error.to_string())),
                checkout: checkout_of(&path),
                repository: repository_key(&path),
            };
            folders.extend(folder.resolved.iter().cloned());
            folders.extend(folder.checkout.iter().map(|checkout| checkout.repo.clone()));
            looked.insert(path, folder);
        }
        Self(looked)
    }

    /// Whether every one of `folders` was looked at.
    pub fn covers(&self, folders: &[PathBuf]) -> bool {
        folders.iter().all(|folder| self.0.contains_key(folder))
    }

    /// `path` as the disk spells it, if it was looked at.
    pub(super) fn known(&self, path: &Path) -> Option<io::Result<PathBuf>> {
        let resolved = self.0.get(path)?.resolved.clone();
        Some(resolved.map_err(|(kind, why)| io::Error::new(kind, why)))
    }

    /// `path` as the disk spells it.
    pub fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
        self.known(path).unwrap_or_else(|| resolve(path))
    }

    /// `checkout_of` it.
    pub fn checkout_of(&self, path: &Path) -> Option<Checkout> {
        match self.0.get(path) {
            Some(folder) => folder.checkout.clone(),
            None => checkout_of(path),
        }
    }

    /// The `repository_key` of it.
    pub fn repository_key(&self, path: &Path) -> Option<String> {
        match self.0.get(path) {
            Some(folder) => folder.repository.clone(),
            None => repository_key(path),
        }
    }
}

/// A folder the operator named: `~` spelled out for this computer, since a
/// window holding a machine sends the path as typed (ADR 0026), then as the
/// disk spells it.
fn resolve(path: &Path) -> io::Result<PathBuf> {
    ferrite_core::disk::canonicalize(&expand_home(path))
}

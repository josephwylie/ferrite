//! What every start of a Thread's Session waits on (ADR 0018), all of it off
//! the pump: the spawner runs it where it starts the CLI.

use super::*;

/// A worktree a new Thread registered for its first start to make, and what
/// says whether it did.
pub(super) struct Reserved {
    pub path: PathBuf,
    pub placed: Receipt,
}

impl Thread {
    /// `placement`, of the Thread as it is.
    pub(super) fn placement(&self, registry: &Registry, store_dir: &Path, id: ThreadId) -> Preparation {
        placement(
            registry,
            store_dir,
            self.workspace.as_ref(),
            self.session_project_root.as_deref(),
            id,
            self.writer.unsaved(),
        )
    }
}

/// The change of the Thread the disk does not have yet, `unsaved`; the root
/// it names, which must stand; and its worktree checked if standing, or
/// made if missing and Ferrite's own (registered, or pre-registry under the
/// store). A new Thread's first start, a revive's and any later one alike,
/// so a worktree a revival could not place is tried again on the next send
/// rather than spawned into while missing. The branch is looked up here.
pub(super) fn placement(
    registry: &Registry,
    store_dir: &Path,
    workspace: Option<&WorkspaceBinding>,
    root: Option<&Path>,
    thread: ThreadId,
    unsaved: Option<Receipt>,
) -> Preparation {
    let root = root.map(Path::to_path_buf);
    let worktree = match workspace {
        Some(WorkspaceBinding::Worktree { repo, path }) => {
            let ours = registry.branch_for(path).is_some() || path.starts_with(store_dir);
            Some((repo.clone(), path.clone(), worktree_branch(registry, path, thread), ours))
        }
        _ => None,
    };
    Box::new(move || {
        if let Some(unsaved) = unsaved {
            unsaved.wait().map_err(io::Error::other)?;
        }
        if let Some(root) = root {
            root::standing(&root).map_err(|gone| io::Error::new(io::ErrorKind::NotFound, gone))?;
        }
        match worktree {
            Some((repo, path, branch, ours)) => {
                place_worktree(&repo, &path, &branch, ours).map_err(io::Error::other)
            }
            None => Ok(()),
        }
    })
}

/// A Thread's worktree made real where it is Ferrite's own, or the tree
/// standing there checked.
fn place_worktree(repo: &Path, path: &Path, branch: &str, ours: bool) -> Result<(), git_read::GitError> {
    // Anything already standing at the path must BE the worktree — a
    // directory that merely exists there (squatting where one was, or was
    // never) must not be silently rebuilt over or spawned into.
    if ferrite_core::disk::exists(path) {
        return registry::adoption_check(repo, path);
    }
    match ours {
        true => workspace::ensure_worktree(repo, path, branch),
        false => Ok(()),
    }
}

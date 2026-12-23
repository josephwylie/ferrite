//! The workspace registry (#29): the deep module behind the CWD selector.
//!
//! Projects are *registered* root-path entities — an explicit list, never a
//! filesystem scan — and each project carries its own worktree registry.
//! This module hides the persistence file and its atomic rewrite, path
//! canonicalization and dedup, the central worktree layout, branch minting,
//! and the adoption conflict check against `git worktree list`. Callers
//! speak ids and verbs; render code never holds a repo path of its own.
//! What it holds reads as `project::Projects`, the type a window's copy of
//! it is.
//!
//! The registry is a menu, not history: the Thread headers keep the resolved
//! paths as the durable truth, so a registry file lost by hand orphans
//! nothing — the menu just starts empty and regrows as Threads bind roots.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use ferrite_core::disk;
use ferrite_core::git_read::GitError;
use ferrite_core::project::{Project, ProjectId, Projects, WorktreeEntry};

use super::Looked;
use crate::store::{Change, Document, Documents, Receipt, Store};

/// The registered projects and their worktrees, persisted in one file under
/// the store directory (beside the Thread logs, never inside a repo). It
/// reads as the `Projects` it holds; only its verbs change them.
pub struct Registry {
    documents: Documents,
    path: PathBuf,
    kept: Document<Projects>,
    looked: Looked,
}

const FILE_NAME: &str = "registry.json";

impl std::ops::Deref for Registry {
    type Target = Projects;

    fn deref(&self) -> &Projects {
        &self.kept
    }
}

impl Registry {
    /// The registry of `store`, as its file says. A missing file starts
    /// empty. Every other read or decode failure is returned: silently
    /// treating protected, damaged, or newer data as an empty registry would
    /// let the next mutation overwrite it.
    pub fn open(store: &Store) -> io::Result<Registry> {
        let path = store.dir().join(FILE_NAME);
        let registered = match store.documents().read(&path)? {
            Some(bytes) => Projects::parse(&bytes)?,
            None => Projects::empty(),
        };
        Ok(Registry {
            documents: store.documents().clone(),
            path,
            kept: Document::new(registered),
            looked: Looked::default(),
        })
    }

    /// What the disk said of the folders the act being carried out names.
    pub fn looked(&self) -> &Looked {
        &self.looked
    }

    /// Know `looked` in place of what was known until now, which it gives.
    pub(crate) fn know(&mut self, looked: Looked) -> Looked {
        std::mem::replace(&mut self.looked, looked)
    }

    /// Register a project root, idempotently: the path is canonicalized, and
    /// a root already registered answers its existing id — two spellings of
    /// one directory can never become two projects.
    pub fn register(&mut self, root: &Path) -> io::Result<ProjectId> {
        self.register_directories(&[root.to_path_buf()])
    }

    /// Register one Project from an ordered set of roots in one
    /// mutation. The first root is primary. If any selected root already
    /// belongs to one Project, the remaining roots attach to that Project;
    /// selections spanning two Projects are refused.
    pub fn register_directories(&mut self, roots: &[PathBuf]) -> io::Result<ProjectId> {
        let mut resolved = Vec::new();
        for root in roots {
            let root = self.canonical_root(root)?;
            if !resolved.contains(&root) {
                resolved.push(root);
            }
        }
        let Some(primary) = resolved.first().cloned() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a project needs at least one directory",
            ));
        };
        let owners: BTreeSet<_> = self
            .projects
            .iter()
            .filter(|project| {
                project
                    .directories()
                    .any(|directory| resolved.iter().any(|root| root == directory))
            })
            .map(|project| project.id)
            .collect();
        if owners.len() > 1 {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the selected directories belong to different projects",
            ));
        }
        if let Some(project) = owners.first().copied() {
            self.add_directories(project, &resolved)?;
            return Ok(project);
        }

        let mut next = Projects::clone(&self.kept);
        let id = ProjectId(next.next_project);
        next.next_project += 1;
        next.projects.push(Project {
            id,
            title: leaf(&primary),
            root: primary,
            additional_roots: resolved.into_iter().skip(1).collect(),
            minted: 0,
        });
        self.promise(next)?;
        Ok(id)
    }

    /// Imported history may name a checkout that no longer exists on this
    /// machine. Register that durable `root`, canonical where it exists,
    /// instead of rejecting otherwise readable history; interactive
    /// registration remains strict.
    pub(crate) fn register_recorded(&mut self, root: PathBuf) -> io::Result<ProjectId> {
        self.register_resolved(root)
    }

    fn register_resolved(&mut self, root: PathBuf) -> io::Result<ProjectId> {
        if let Some(existing) = self
            .projects
            .iter()
            .find(|project| project.directories().any(|directory| directory == root))
        {
            let existing = existing.id;
            self.unchanged()?;
            return Ok(existing);
        }
        let mut next = Projects::clone(&self.kept);
        let id = ProjectId(next.next_project);
        next.next_project += 1;
        next.projects.push(Project {
            id,
            title: leaf(&root),
            root,
            additional_roots: Vec::new(),
            minted: 0,
        });
        self.promise(next)?;
        Ok(id)
    }

    /// A directory the operator named, as the registry keeps it. One it
    /// keeps already is spelled so.
    fn canonical_root(&self, root: &Path) -> io::Result<PathBuf> {
        if let Some(known) = self.looked.known(root) {
            return known;
        }
        if self.projects.iter().any(|project| project.directories().any(|directory| directory == root)) {
            return Ok(root.to_path_buf());
        }
        self.looked.resolve(root)
    }

    /// Add roots to one Project atomically. Paths are canonicalized and no
    /// directory may belong to two Projects; repeats already on this Project
    /// are harmless, and alone save nothing.
    pub fn add_directories(&mut self, id: ProjectId, roots: &[PathBuf]) -> io::Result<()> {
        let roots = roots
            .iter()
            .map(|root| self.canonical_root(root))
            .collect::<io::Result<Vec<_>>>()?;
        let mut next = Projects::clone(&self.kept);
        let mut added = false;
        for root in roots {
            if let Some(owner) = next
                .projects
                .iter()
                .find(|project| project.directories().any(|directory| directory == root))
            {
                if owner.id == id {
                    continue;
                }
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already belongs to another project", root.display()),
                ));
            }
            let project = project_mut(&mut next, id)?;
            project.additional_roots.push(root);
            added = true;
        }
        if !added {
            return self.unchanged();
        }
        self.promise(next)
    }

    /// Replace a Project directory by its displayed index (`0` is primary).
    /// Existing Threads keep their durable bindings; new Threads start in a
    /// newly replaced primary directory.
    pub fn replace_directory(
        &mut self,
        id: ProjectId,
        index: usize,
        root: &Path,
    ) -> io::Result<()> {
        let root = self.canonical_root(root)?;
        let current = self
            .project(id)
            .and_then(|project| project.directories().nth(index))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "project directory is missing")
            })?;
        if current == root {
            return self.unchanged();
        }
        if self.projects().iter().any(|project| {
            project
                .directories()
                .any(|directory| directory == root.as_path())
        }) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already belongs to a project", root.display()),
            ));
        }
        let mut next = Projects::clone(&self.kept);
        let project = project_mut(&mut next, id)?;
        if index == 0 {
            project.root = root;
        } else {
            project.additional_roots[index - 1] = root;
        }
        self.promise(next)
    }

    /// Remove an additional directory. The primary root cannot be removed;
    /// callers replace it so a Project always has a working directory.
    pub fn remove_directory(&mut self, id: ProjectId, index: usize) -> io::Result<()> {
        if index == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "replace the primary directory instead of removing it",
            ));
        }
        let mut next = Projects::clone(&self.kept);
        let project = project_mut(&mut next, id)?;
        if index > project.additional_roots.len() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "project directory is missing",
            ));
        }
        project.additional_roots.remove(index - 1);
        self.promise(next)
    }

    /// Forget a registered Project. Its worktree entries go with it — the
    /// trees and branches on disk are git's business, this only trims the
    /// menu. The id counter never moves backwards, so a later
    /// `register` of the same root mints a new id: no Thread header still
    /// carrying the old one can be mistaken for the new project. An unknown
    /// id is `io::ErrorKind::NotFound`.
    pub fn remove_project(&mut self, id: ProjectId) -> io::Result<()> {
        if self.project(id).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "project is not registered",
            ));
        }
        let mut next = Projects::clone(&self.kept);
        next.projects.retain(|project| project.id != id);
        next.worktrees.remove(&id);
        self.promise(next)
    }

    /// Retitle a Project: what its selector row says. The title is
    /// trimmed, and a blank one is `io::ErrorKind::InvalidInput`. Only the
    /// row changes — the central worktree layout is keyed by the root, not
    /// the title, so a rename never moves where the project's next worktree
    /// lands.
    pub fn rename_project(&mut self, id: ProjectId, title: &str) -> io::Result<()> {
        let title = title.trim();
        if title.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "project title is blank",
            ));
        }
        let mut next = Projects::clone(&self.kept);
        let project = next
            .projects
            .iter_mut()
            .find(|project| project.id == id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "project is not registered"))?;
        if project.title == title {
            return self.unchanged();
        }
        project.title = title.to_string();
        self.promise(next)
    }

    /// Deal the next worktree branch for a project: `ferrite/wt-N` off the
    /// project's own high-water counter. Never a reused number — a removed
    /// worktree's branch survives removal (it keeps the commits reachable),
    /// and a "new worktree" that silently checked out an old branch's work
    /// would not be new. The bump is memory-only until `register_worktree`
    /// persists it, so a refused creation leaks nothing.
    /// Reserve the next branch and its central path as one durable lifecycle
    /// operation. Callers cannot split counter minting, placement, and menu
    /// registration into a half-transaction.
    pub fn reserve_worktree(&mut self, project: ProjectId) -> io::Result<WorktreeEntry> {
        let mut next = Projects::clone(&self.kept);
        let registered = next
            .projects
            .iter_mut()
            .find(|entry| entry.id == project)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "project is not registered"))?;
        registered.minted += 1;
        let branch = format!("ferrite/wt-{}", registered.minted);
        let repo = registered.root.clone();
        let path = self.place(project, &branch);
        let entry = WorktreeEntry {
            project,
            repo,
            branch,
            path,
        };
        next.worktrees
            .entry(project)
            .or_default()
            .push(entry.clone());
        self.promise(next)?;
        Ok(entry)
    }

    /// Deal and reserve a branch name for the shared checkout.
    pub fn reserve_branch(&mut self, project: ProjectId) -> io::Result<String> {
        let mut next = Projects::clone(&self.kept);
        let registered = next
            .projects
            .iter_mut()
            .find(|entry| entry.id == project)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "project is not registered"))?;
        registered.minted += 1;
        let branch = format!("ferrite/branch-{}", registered.minted);
        self.promise(next)?;
        Ok(branch)
    }

    /// Where a new worktree of `project` on `branch` lives: inside the
    /// project, `<root>/.worktrees/<branch-dashed>`, keyed by branch so the
    /// tree outlives any one Thread. Git keeps it out of the main checkout's
    /// status through the repo's `info/exclude` (`workspace::add_worktree`).
    /// A worktree placed before keeps its registered path: a Session is
    /// keyed to its cwd, so a tree that moved would lose its conversation.
    pub fn place(&self, project: ProjectId, branch: &str) -> PathBuf {
        let root = self
            .project(project)
            .map(|entry| entry.root.as_path())
            .unwrap_or(Path::new(""));
        root.join(crate::workspace::WORKTREES)
            .join(branch.replace('/', "-"))
    }

    /// Record a worktree of `project`, idempotently by path.
    pub fn register_worktree(
        &mut self,
        project: ProjectId,
        branch: &str,
        path: &Path,
    ) -> io::Result<()> {
        if self
            .worktrees
            .get(&project)
            .is_some_and(|entries| entries.iter().any(|entry| entry.path == path))
        {
            return self.unchanged();
        }
        let mut next = Projects::clone(&self.kept);
        next.worktrees
            .entry(project)
            .or_default()
            .push(WorktreeEntry {
                project,
                repo: self
                    .project(project)
                    .map(|project| project.root.clone())
                    .unwrap_or_default(),
                branch: branch.to_string(),
                path: path.to_path_buf(),
            });
        self.promise(next)
    }

    /// Forget the worktree at `path`, whoever's project it was. The tree
    /// and its branch are git's business — this only trims the menu.
    pub fn remove_worktree(&mut self, path: &Path) -> io::Result<()> {
        let mut next = Projects::clone(&self.kept);
        let mut removed = false;
        for entries in next.worktrees.values_mut() {
            let before = entries.len();
            entries.retain(|entry| entry.path != path);
            removed |= entries.len() != before;
        }
        if removed {
            self.promise(next)?;
        }
        Ok(())
    }

    /// Change the registry to `next` and hand it over to be saved. Whoever
    /// answers the act waits for the save (`Documents::owing`).
    fn promise(&mut self, next: Projects) -> io::Result<()> {
        let whole = Change::Whole(next.to_bytes()?);
        self.kept
            .change(next, |after| self.documents.promise(self.path.clone(), whole, after))
    }

    /// An act that found its change already made waits for that one's save.
    fn unchanged(&self) -> io::Result<()> {
        if let Some(unsaved) = self.kept.unsaved() {
            self.documents.owe(unsaved.clone());
        }
        Ok(())
    }

    /// What must be on disk before anything that relies on the Projects as
    /// they are now.
    pub(crate) fn unsaved(&self) -> Vec<Receipt> {
        self.kept.unsaved().cloned().into_iter().collect()
    }

    /// Take what the disk said of the changes since: one it refused is
    /// withdrawn.
    pub(crate) fn settle(&mut self) {
        self.kept.settle();
    }
}

fn project_mut(projects: &mut Projects, id: ProjectId) -> io::Result<&mut Project> {
    projects
        .projects
        .iter_mut()
        .find(|project| project.id == id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "project is not registered"))
}

/// The adoption conflict check (#29): before a Thread spawns into an
/// existing worktree, git itself must agree the path is a live worktree of
/// `repo` — a directory merely squatting where a worktree once was, or a
/// worktree of some other repo, refuses adoption instead of hosting a
/// Session under a lie.
pub fn adoption_check(repo: &Path, path: &Path) -> Result<(), GitError> {
    let registered = ferrite_core::git_read::worktree_paths(repo)?;
    // Compared canonicalized: git prints resolved paths, and the registry
    // stores what it was handed.
    let canonical = disk::canonicalize(path).map_err(GitError::Io)?;
    if registered
        .iter()
        .any(|worktree| disk::canonicalize(worktree).ok().as_deref() == Some(&canonical))
    {
        return Ok(());
    }
    Err(GitError::Git {
        detail: format!(
            "{} is not a worktree of {} (git worktree list does not name it)",
            path.display(),
            repo.display()
        ),
    })
}

/// A root's leaf name, for selector rows.
fn leaf(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn registry_in(dir: &Path) -> io::Result<Registry> {
        Registry::open(&Store::open(dir)?)
    }

    /// A fresh scratch directory for one test's registry and repos.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrite-registry-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An initialised repo with one committed file, under `root`.
    fn init_repo(root: &Path, name: &str) -> PathBuf {
        let repo = root.join(name);
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| crate::workspace::git_for_tests(&repo, args);
        git(&["init", "-q", "-b", "main"]);
        fs::write(repo.join("file.txt"), "base\n").unwrap();
        git(&["add", "file.txt"]);
        git(&[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "commit",
            "-qm",
            "base",
        ]);
        repo
    }

    /// Registration is idempotent across spellings: the canonicalized root
    /// is the identity, so `repo` and `repo/.` are one project, not two.
    #[test]
    fn registering_two_spellings_of_one_root_yields_one_project() {
        let dir = scratch("dedup");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let mut registry = registry_in(&dir.join("store")).unwrap();

        let first = registry.register(&repo).unwrap();
        let second = registry.register(&repo.join(".")).unwrap();

        assert_eq!(first, second);
        assert_eq!(registry.projects().len(), 1);
        assert_eq!(registry.projects()[0].title, "repo");
        // A root that does not exist cannot be registered — the menu never
        // offers a directory a Session could not spawn into.
        assert!(registry.register(&dir.join("nowhere")).is_err());
    }

    /// The registry survives reopening: projects, worktrees, and the minted
    /// counter all come back from the file.
    #[test]
    fn the_registry_survives_reopening_its_store() {
        let dir = scratch("reopen");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let project = registry.register(&repo).unwrap();
        let reserved = registry.reserve_worktree(project).unwrap();
        let branch = reserved.branch;
        let path = reserved.path;
        drop(registry);

        let mut reopened = registry_in(&store).unwrap();

        assert_eq!(reopened.projects().len(), 1);
        assert_eq!(reopened.project(project).unwrap().title, "repo");
        // The entry names its repo the way the registry does — canonically.
        // Spelling the raw temp path here fails wherever canonicalizing
        // rewrites it: the `\\?\` prefix on Windows, `/private/var` on macOS.
        let canonical = reopened.project(project).unwrap().root.clone();
        assert_eq!(canonical, dunce::canonicalize(&repo).unwrap());
        assert_eq!(
            reopened.worktrees(project),
            [WorktreeEntry {
                project,
                repo: canonical,
                branch: branch.clone(),
                path: path.clone(),
            }]
        );
        assert_eq!(reopened.branch_for(&path), Some(branch.as_str()));
        // The counter persisted with the entry: the next mint moves on.
        assert_eq!(
            reopened.reserve_worktree(project).unwrap().branch,
            "ferrite/wt-2"
        );
        // And a registry file lost by hand is an empty menu, not a failure.
        Store::open(&store).unwrap().settle_all();
        fs::remove_file(store.join(FILE_NAME)).unwrap();
        assert!(registry_in(&store).unwrap().projects().is_empty());
    }

    /// A new worktree goes inside its project, under `.worktrees/`, one
    /// directory per branch, dashed: same-named repos stay apart by their
    /// roots.
    #[test]
    fn placement_is_inside_the_project_and_separates_same_named_repos() {
        let dir = scratch("place");
        let one = dir.join("teams").join("alpha").join("app");
        let two = dir.join("teams").join("beta").join("app");
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let first = registry.register(&one).unwrap();
        let second = registry.register(&two).unwrap();

        let placed_one = registry.place(first, "ferrite/wt-1");
        let placed_two = registry.place(second, "ferrite/wt-1");

        assert_ne!(placed_one, placed_two, "same-named repos must not collide");
        let root = |project| registry.project(project).unwrap().root.clone();
        assert_eq!(placed_one, root(first).join(".worktrees").join("ferrite-wt-1"));
        assert_eq!(placed_two, root(second).join(".worktrees").join("ferrite-wt-1"));
        // Placement is a pure read: the same ask answers the same path.
        assert_eq!(placed_one, registry.place(first, "ferrite/wt-1"));
    }

    /// Minted branches count up and never reuse a number, even after the
    /// worktree they named is removed — the branch survives removal, and a
    /// "new worktree" must never silently check out an old branch's work.
    #[test]
    fn minted_branches_never_reuse_a_removed_worktree_s_number() {
        let dir = scratch("mint");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let mut registry = registry_in(&dir.join("store")).unwrap();
        let project = registry.register(&repo).unwrap();

        let first = registry.reserve_worktree(project).unwrap();
        assert_eq!(first.branch, "ferrite/wt-1");
        let path = first.path;
        registry.remove_worktree(&path).unwrap();
        assert!(registry.worktrees(project).is_empty());

        assert_eq!(
            registry.reserve_worktree(project).unwrap().branch,
            "ferrite/wt-2"
        );
    }

    /// The worktree list is scoped per project by construction: each
    /// project answers its own entries and nothing else's.
    #[test]
    fn worktrees_are_scoped_to_their_own_project() {
        let dir = scratch("scoped");
        let one = dir.join("one");
        let two = dir.join("two");
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();
        let mut registry = registry_in(&dir.join("store")).unwrap();
        let first = registry.register(&one).unwrap();
        let second = registry.register(&two).unwrap();
        registry.reserve_worktree(first).unwrap();

        assert_eq!(registry.worktrees(first).len(), 1);
        assert!(registry.worktrees(second).is_empty());
    }

    /// Removing a project drops it and its worktree entries, durably: a
    /// reopen sees neither. An unknown id is `NotFound`, and removal is not
    /// idempotent — the second ask names a project that is not there.
    #[test]
    fn removing_a_project_drops_its_worktrees_and_persists() {
        let dir = scratch("remove-project");
        let one = dir.join("one");
        let two = dir.join("two");
        fs::create_dir_all(&one).unwrap();
        fs::create_dir_all(&two).unwrap();
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let first = registry.register(&one).unwrap();
        let second = registry.register(&two).unwrap();
        let removed_tree = registry.reserve_worktree(first).unwrap();
        let kept_tree = registry.reserve_worktree(second).unwrap();

        registry.remove_project(first).unwrap();

        assert_eq!(registry.project(first), None);
        assert!(registry.worktrees(first).is_empty());
        assert_eq!(registry.branch_for(&removed_tree.path), None);
        // The other project and its worktree are untouched.
        assert_eq!(registry.projects().len(), 1);
        assert_eq!(registry.worktrees(second), [kept_tree.clone()]);
        assert_eq!(
            registry.branch_for(&kept_tree.path),
            Some(kept_tree.branch.as_str())
        );

        let reopened = registry_in(&store).unwrap();
        assert_eq!(reopened.project(first), None);
        assert!(reopened.worktrees(first).is_empty());
        assert_eq!(reopened.projects().len(), 1);
        assert_eq!(reopened.worktrees(second), [kept_tree]);

        let error = registry.remove_project(first).err().expect("gone");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            registry
                .remove_project(ProjectId(999))
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    /// Ids are never reused: re-registering a removed root mints a new id,
    /// before and after a reopen, so a stale id in a Thread header can
    /// never resolve to the wrong project.
    #[test]
    fn re_registering_a_removed_root_mints_a_new_id() {
        let dir = scratch("remove-reregister");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let first = registry.register(&repo).unwrap();

        registry.remove_project(first).unwrap();
        let second = registry.register(&repo).unwrap();
        assert_ne!(first, second);
        assert_eq!(registry.projects().len(), 1);
        assert_eq!(registry.project(first), None);
        assert_eq!(
            registry.project(second).unwrap().root,
            dunce::canonicalize(&repo).unwrap()
        );

        // The counter persisted past the removal: a reopen deals on, too.
        registry.remove_project(second).unwrap();
        let mut reopened = registry_in(&store).unwrap();
        assert!(reopened.projects().is_empty());
        let third = reopened.register(&repo).unwrap();
        assert!(third > second, "{third:?} must follow {second:?}");
        // And the fresh project's worktree counter starts over — its
        // branches were the old project's, and that project is gone.
        assert_eq!(
            reopened.reserve_worktree(third).unwrap().branch,
            "ferrite/wt-1"
        );
    }

    /// A rename trims and persists; a blank title is refused and changes
    /// nothing; placement keys on the root, so the retitled
    /// project's next worktree lands where it always would have.
    #[test]
    fn renaming_a_project_persists_and_refuses_blank() {
        let dir = scratch("rename");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let project = registry.register(&repo).unwrap();
        let placed_before = registry.place(project, "ferrite/wt-1");

        registry.rename_project(project, "  Cockpit  ").unwrap();

        assert_eq!(registry.project(project).unwrap().title, "Cockpit");
        assert_eq!(
            registry_in(&store)
                .unwrap()
                .project(project)
                .unwrap()
                .title,
            "Cockpit"
        );
        assert_eq!(registry.place(project, "ferrite/wt-1"), placed_before);

        for blank in ["", "   ", "\t\n"] {
            let error = registry
                .rename_project(project, blank)
                .err()
                .expect("blank");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(registry.project(project).unwrap().title, "Cockpit");
        assert_eq!(
            registry_in(&store)
                .unwrap()
                .project(project)
                .unwrap()
                .title,
            "Cockpit"
        );
        assert_eq!(
            registry
                .rename_project(ProjectId(999), "x")
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    /// The disk refuses a change: whoever made it, or anything from it, is
    /// told, and it is withdrawn from memory and never reaches the file.
    #[test]
    fn a_change_the_disk_refuses_is_reported_and_withdrawn() {
        let dir = scratch("refused");
        let [first, second, third] = ["first", "second", "third"].map(|name| dir.join(name));
        for root in [&first, &second, &third] {
            fs::create_dir_all(root).unwrap();
        }
        let store = Store::open(dir.join("store")).unwrap();
        let mut registry = Registry::open(&store).unwrap();
        let register = |registry: &mut Registry, roots: &[&PathBuf]| {
            let documents = registry.documents.clone();
            let act = documents.owing(|| roots.iter().try_for_each(|root| registry.register(root).map(drop)));
            act.wait(io::Error::other)
        };
        register(&mut registry, &[&first]).unwrap();

        let jam = store.dir().join("registry.json.tmp");
        fs::create_dir(&jam).unwrap();
        assert!(register(&mut registry, &[&second, &third]).is_err());
        registry.settle();
        assert_eq!(registry.projects().len(), 1);

        fs::remove_dir(&jam).unwrap();
        assert_eq!(Registry::open(&store).unwrap().projects().len(), 1);
        register(&mut registry, &[&second]).unwrap();
        assert_eq!(Registry::open(&store).unwrap().projects().len(), 2);
    }

    /// Every first send in a known Project names its directory again.
    #[test]
    fn a_directory_the_project_has_saves_nothing() {
        let dir = scratch("directory-again");
        let (primary, extra) = (dir.join("primary"), dir.join("extra"));
        for path in [&primary, &extra] {
            fs::create_dir_all(path).unwrap();
        }
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let project = registry.register(&primary).unwrap();
        let file = store.join(FILE_NAME);
        registry.documents.read(&file).unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::options().write(true).open(&file).unwrap().set_modified(past).unwrap();
        let documents = registry.documents.clone();
        let saved = || {
            documents.read(&file).unwrap();
            fs::metadata(&file).unwrap().modified().unwrap()
        };

        assert_eq!(registry.register(&primary).unwrap(), project);
        assert_eq!(saved(), past);

        registry.add_directories(project, &[primary, extra]).unwrap();
        assert_ne!(saved(), past, "a new directory is saved");
    }

    #[test]
    fn project_directories_can_be_added_replaced_removed_and_reopened() {
        let dir = scratch("project-directories");
        let primary = dir.join("primary");
        let extra = dir.join("extra");
        let replacement = dir.join("replacement");
        for path in [&primary, &extra, &replacement] {
            fs::create_dir_all(path).unwrap();
        }
        let store = dir.join("store");
        let mut registry = registry_in(&store).unwrap();
        let project = registry.register(&primary).unwrap();
        let old_worktree = registry.reserve_worktree(project).unwrap();

        registry
            .add_directories(project, std::slice::from_ref(&extra))
            .unwrap();
        registry
            .replace_directory(project, 0, &replacement)
            .unwrap();

        let reopened = registry_in(&store).unwrap();
        let roots: Vec<_> = reopened
            .project(project)
            .unwrap()
            .directories()
            .map(Path::to_path_buf)
            .collect();
        assert_eq!(
            roots,
            [
                dunce::canonicalize(&replacement).unwrap(),
                dunce::canonicalize(&extra).unwrap()
            ]
        );
        assert_eq!(
            reopened.worktrees(project)[0].repo,
            dunce::canonicalize(&primary).unwrap(),
            "changing the primary root must not retarget an existing worktree"
        );
        assert_eq!(reopened.worktrees(project)[0].path, old_worktree.path);

        registry.remove_directory(project, 1).unwrap();
        assert!(registry
            .project(project)
            .unwrap()
            .additional_roots
            .is_empty());
        assert_eq!(
            registry.remove_directory(project, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn version_one_projects_migrate_with_their_root_as_primary() {
        let dir = scratch("schema-one-migration");
        let store = dir.join("store");
        fs::create_dir_all(&store).unwrap();
        fs::write(
            store.join(FILE_NAME),
            r#"{"schema":1,"next_project":2,"projects":[{"id":1,"title":"old","root":"/old/root","minted":0}],"worktrees":[]}"#,
        )
        .unwrap();

        let registry = registry_in(&store).unwrap();
        let project = &registry.projects()[0];
        assert_eq!(project.root, PathBuf::from("/old/root"));
        assert!(project.additional_roots.is_empty());
    }

    #[test]
    fn future_schema_is_refused_and_never_overwritten() {
        let dir = scratch("future-schema");
        let store = dir.join("store");
        fs::create_dir_all(&store).unwrap();
        let path = store.join(FILE_NAME);
        let future = br#"{"schema":99,"next_project":1,"projects":[],"worktrees":[]}"#;
        fs::write(&path, future).unwrap();

        let error = registry_in(&store).err().expect("future data refuses");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), future);
    }

    /// The adoption conflict check against real git: a worktree git lists
    /// passes; a plain directory squatting at a path, and a worktree of a
    /// different repo, both refuse.
    #[test]
    fn adoption_accepts_a_live_worktree_and_refuses_impostors() {
        let dir = scratch("adopt");
        let repo = init_repo(&dir, "repo");
        let other = init_repo(&dir, "other");
        let tree = dir
            .join("store")
            .join("worktrees")
            .join("repo-x")
            .join("wt");
        crate::workspace::ensure_worktree(&repo, &tree, "ferrite/wt-1").unwrap();

        adoption_check(&repo, &tree).unwrap();

        // A directory that merely exists is not a worktree.
        let squatter = dir.join("squatter");
        fs::create_dir_all(&squatter).unwrap();
        assert!(adoption_check(&repo, &squatter).is_err());

        // A worktree of some other repo refuses too.
        let foreign = dir.join("foreign-wt");
        crate::workspace::ensure_worktree(&other, &foreign, "ferrite/wt-1").unwrap();
        assert!(adoption_check(&repo, &foreign).is_err());

        // And a path that no longer exists cannot be adopted as-is.
        fs::remove_dir_all(&tree).unwrap();
        assert!(adoption_check(&repo, &tree).is_err());
    }
}

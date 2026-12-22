//! What the window reads of the open Threads' checkouts, one read at a
//! time, always off the UI thread, and each checkout once however many
//! Threads share it: the branch each is on, the worktrees its repo lists,
//! and, for a Thread whose Details card shows it, the lines its work adds
//! and removes. Git runs only for one that moved, so an idle window starts
//! none.
//!
//! It is asked on the sweep because no event says a branch moved: a watcher
//! on each open checkout's git dir would cost more than the small file read
//! that answers, and hears nothing on a network folder.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;

use ferrite_core::checkout::BranchDiff;
use ferrite_core::git_read::{self, CheckoutWatch};
use ferrite_core::ThreadKey;
use gpui::SharedString;

#[derive(Default)]
pub(super) struct BranchReads {
    /// One read at a time.
    reading: bool,
    /// A moment that must not be skipped (a turn ended) asked for a read
    /// while one was under way: another follows it.
    queued: bool,
    /// The worktree lists are wanted again whatever the files say.
    relist: bool,
    /// The work on show is wanted again whatever its watcher heard.
    recount: bool,
    /// What the last read saw; away with the read under way.
    seen: Seen,
}

/// What git last said, and what decides whether it is asked again.
#[derive(Default)]
struct Seen {
    /// Each checkout's branch, and what its `HEAD` said as it was named.
    branches: HashMap<PathBuf, (Option<String>, Option<SharedString>)>,
    /// The names of the worktrees each Thread's repo had as they were
    /// last listed for it.
    listed: HashMap<ThreadKey, (PathBuf, Option<Vec<OsString>>)>,
    /// The checkouts whose work is shown, each with its last count.
    work: HashMap<PathBuf, (CheckoutWatch, Option<BranchDiff>)>,
}

/// A Thread to read for: its cwd, the repo whose worktrees are listed, and
/// whether its checkout's work is on show.
pub(super) struct Target {
    pub(super) thread: ThreadKey,
    pub(super) cwd: PathBuf,
    pub(super) repo: Option<PathBuf>,
    pub(super) work_shown: bool,
}

/// What is to be read, ready to run off the UI thread.
pub(super) struct Read {
    targets: Vec<Target>,
    listing_wanted: bool,
    recount: bool,
    seen: Seen,
}

/// What was read: every Thread's branch, the work of those that show it,
/// and the worktrees of each repo listed again.
pub(super) struct Said {
    pub(super) branches: Vec<(ThreadKey, Option<SharedString>)>,
    pub(super) work: Vec<(ThreadKey, Option<BranchDiff>)>,
    pub(super) listings: Vec<(ThreadKey, Vec<PathBuf>)>,
    seen: Seen,
}

impl BranchReads {
    /// Whether a read is under way.
    pub(super) fn reading(&self) -> bool {
        self.reading
    }

    /// A read that must not be skipped, and that counts the work on show
    /// again: while one is under way it is queued behind it, and true is
    /// returned; otherwise the caller reads now.
    pub(super) fn queue_behind_read(&mut self) -> bool {
        self.recount = true;
        if self.reading {
            self.queued = true;
        }
        self.reading
    }

    /// Whether a read was queued behind the one that landed: taking it
    /// clears it.
    pub(super) fn take_queued(&mut self) -> bool {
        std::mem::take(&mut self.queued)
    }

    /// A Server started over and knows no worktree: the next read lists
    /// them all.
    pub(super) fn relist(&mut self) {
        self.relist = true;
    }

    /// Start reading `targets`: the read is under way until `landed`.
    /// `listing_wanted` lists every Thread's worktrees whatever the files
    /// say (a worktree a Main just made is named only by a listing taken
    /// after it). `None`, with nothing under way, when there is nothing to
    /// read.
    pub(super) fn begin(&mut self, targets: Vec<Target>, listing_wanted: bool) -> Option<Read> {
        if targets.is_empty() {
            self.seen = Seen::default();
            return None;
        }
        self.reading = true;
        Some(Read {
            targets,
            listing_wanted: std::mem::take(&mut self.relist) || listing_wanted,
            recount: std::mem::take(&mut self.recount),
            seen: std::mem::take(&mut self.seen),
        })
    }

    /// A read landed: nothing is under way, and what it saw is kept for the
    /// next.
    pub(super) fn landed(&mut self, said: &mut Said) {
        self.reading = false;
        self.seen = std::mem::take(&mut said.seen);
    }
}

impl Read {
    /// Read the files, and ask git about what moved, blocking. What was
    /// seen of a Thread or a checkout no longer read for goes.
    pub(super) fn run(self) -> Said {
        let Read {
            targets,
            listing_wanted,
            recount,
            seen: mut last,
        } = self;
        let mut seen = Seen::default();
        let mut listings = Vec::new();
        let mut lists: HashMap<PathBuf, Option<Vec<PathBuf>>> = HashMap::new();
        for Target { thread, cwd, repo, .. } in &targets {
            if !seen.branches.contains_key(cwd) {
                let head = git_read::head_of(cwd);
                let known = last.branches.remove(cwd).filter(|(said, _)| *said == head);
                let read = known.unwrap_or_else(|| (head, git_read::checkout_branch(cwd).map(SharedString::from)));
                seen.branches.insert(cwd.clone(), read);
            }
            let Some(repo) = repo else {
                continue;
            };
            let names = (repo.clone(), git_read::worktree_names(repo));
            if listing_wanted || last.listed.get(thread) != Some(&names) {
                let list = lists
                    .entry(repo.clone())
                    .or_insert_with(|| git_read::worktree_paths(repo).ok());
                let failed = list.is_none() && names.1.is_some();
                listings.extend(list.clone().map(|list| (*thread, list)));
                if failed {
                    continue;
                }
            }
            seen.listed.insert(*thread, names);
        }
        let shown: HashSet<&PathBuf> = targets
            .iter()
            .filter(|target| target.work_shown)
            .map(|target| &target.cwd)
            .collect();
        for cwd in shown {
            let known = last.work.remove(cwd);
            let Some((mut watch, mut work)) = known.or_else(|| Some((CheckoutWatch::open(cwd)?, None))) else {
                continue;
            };
            if watch.moved() || recount {
                work = git_read::branch_diff(cwd);
            }
            seen.work.insert(cwd.clone(), (watch, work));
        }
        Said {
            branches: targets
                .iter()
                .map(|target| (target.thread, seen.branches[&target.cwd].1.clone()))
                .collect(),
            work: targets
                .iter()
                .filter(|target| target.work_shown)
                .map(|target| {
                    let work = seen.work.get(&target.cwd).and_then(|(_, work)| work.clone());
                    (target.thread, work)
                })
                .collect(),
            listings,
            seen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(thread: u64) -> Target {
        Target {
            thread: ThreadKey::fixture(0, thread),
            cwd: PathBuf::from(format!("/nowhere/{thread}")),
            repo: None,
            work_shown: false,
        }
    }

    /// One read at a time: a read that must not be skipped, asked while
    /// one is under way, waits behind it and is there to take once it
    /// lands; asked with none under way, it is the caller's to run.
    #[test]
    fn a_read_asked_while_one_is_under_way_follows_it() {
        let mut reads = BranchReads::default();
        assert!(!reads.queue_behind_read(), "none under way: read now");
        assert!(!reads.take_queued());

        let read = reads.begin(vec![target(1)], false).expect("a Thread to read");
        assert!(reads.reading());
        assert!(reads.queue_behind_read(), "one under way: wait behind it");
        let mut said = read.run();
        reads.landed(&mut said);
        assert!(!reads.reading());
        assert!(reads.take_queued(), "the queued read follows the one that landed");
        assert!(!reads.take_queued(), "once");
        assert!(reads.begin(Vec::new(), false).is_none());
        assert!(!reads.reading(), "nothing to read starts nothing");
    }

    /// A repo's worktrees are listed for a Thread once, and again when one
    /// is made, when the Thread comes back, and when asked for.
    #[test]
    fn worktrees_are_listed_again_only_when_they_may_have_moved() {
        let repo = std::env::temp_dir().join(format!("ferrite-branch-reads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["-c", "user.name=o", "-c", "user.email=o@example.invalid", "commit", "-q", "--allow-empty", "-m", "root"],
        ] {
            git_read::git(&repo, args).unwrap();
        }
        let mut reads = BranchReads::default();
        let mut listed = |targets: &[u64], relist: bool| {
            if relist {
                reads.relist();
            }
            let targets = targets
                .iter()
                .map(|thread| Target {
                    cwd: repo.clone(),
                    repo: Some(repo.clone()),
                    ..target(*thread)
                })
                .collect();
            let mut said = reads.begin(targets, false)?.run();
            reads.landed(&mut said);
            assert!(said.branches.iter().all(|(_, branch)| branch.as_deref() == Some("main")));
            Some(said.listings.into_iter().map(|(_, list)| list.len()).collect::<Vec<_>>())
        };
        assert_eq!(listed(&[1], false), Some(vec![1]));
        assert_eq!(listed(&[1, 2], false), Some(vec![1]), "the second Thread's alone");
        assert_eq!(listed(&[1, 2], false), Some(vec![]));
        let tree = repo.join("tree").to_string_lossy().into_owned();
        git_read::git(&repo, &["worktree", "add", "-q", "-b", "side", &tree]).unwrap();
        assert_eq!(listed(&[1, 2], false), Some(vec![2, 2]));
        assert_eq!(listed(&[2], false), Some(vec![]));
        assert_eq!(listed(&[1, 2], false), Some(vec![2]), "back, the first is told again");
        assert_eq!(listed(&[1, 2], true), Some(vec![2, 2]));

        let config = repo.join(".git").join("config");
        let good = std::fs::read(&config).unwrap();
        std::fs::write(&config, "[").unwrap();
        assert_eq!(listed(&[1], true), Some(vec![]), "git could not list them");
        std::fs::write(&config, good).unwrap();
        assert_eq!(listed(&[1], false), Some(vec![2]), "so it is asked again");
        let _ = std::fs::remove_dir_all(&repo);
    }
}

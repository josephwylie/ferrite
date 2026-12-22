//! Whether a checkout's work may have moved since it was last counted
//! (`branch_diff`), without walking the checkout: its work tree is heard
//! from the file system, and its git dir, which may lie elsewhere, is a few
//! file times read at each look.

use std::collections::HashSet;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::WalkBuilder;
use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};

use super::files::{checkout_dirs, common_dir, head_of};

/// How long an edit may go unheard before the checkout is taken to have
/// moved. A network or WSL folder sends no dependable events, and `notify`
/// on Windows drops a full buffer of them without a word, so after any
/// event only asking git again finds an edit that was lost beside it.
const UNHEARD_EVERY: Duration = Duration::from_secs(10);

/// One checkout, looked at now and then by whoever shows its work.
pub struct CheckoutWatch {
    root: PathBuf,
    admin: PathBuf,
    common: PathBuf,
    /// The work tree's events; `None` where they cannot be had.
    files: Option<Files>,
    /// When the checkout's `.git` was made: another time is another
    /// checkout in the same place, whose files the watcher never sees.
    made: Option<SystemTime>,
    /// The git dir as the last look read it.
    git_dir: Option<u64>,
    /// When the checkout is next taken to have moved, heard or not.
    recount: Option<Instant>,
}

impl CheckoutWatch {
    /// Watch the checkout `cwd` is in; `None` outside one.
    pub fn open(cwd: &Path) -> Option<Self> {
        // As written where it cannot be resolved: some RAM disks' drivers
        // resolve no path.
        let cwd = cwd.is_dir().then(|| super::canonical(cwd))?;
        let (root, admin) = checkout_dirs(&cwd)?;
        let root = root.to_path_buf();
        let common = common_dir(&admin);
        Some(Self {
            files: Files::hear(&root, &common),
            made: made(&root),
            root,
            admin,
            common,
            git_dir: None,
            recount: None,
        })
    }

    /// Whether what git counts here may have moved since the last look, the
    /// first one included. Ask before git reads: a write from then on is
    /// the next look's.
    pub fn moved(&mut self) -> bool {
        let now = crate::clock::instant();
        let made = made(&self.root);
        let replaced = std::mem::replace(&mut self.made, made) != made;
        if replaced {
            self.files = Files::hear(&self.root, &self.common);
        }
        let git_dir = Some(self.git_dir_stamp());
        let git_moved = std::mem::replace(&mut self.git_dir, git_dir) != git_dir || replaced;
        let (heard, doubted) = self.files.as_ref().map_or((false, true), |files| files.heard.take());
        let moved = heard || git_moved || self.recount.is_some_and(|at| now >= at);
        if moved {
            self.recount = None;
            if let Some(files) = &self.files {
                files.heard.learn(&self.root, &self.common);
            }
        }
        if doubted {
            self.recount.get_or_insert(now + UNHEARD_EVERY);
        }
        moved
    }

    /// The times and sizes of what git's answer reads of its own: `HEAD`,
    /// the index, refs, config and excludes.
    fn git_dir_stamp(&self) -> u64 {
        let mut sum = hashed(head_of(&self.root));
        let mut add = |path: &Path, meta: Option<fs::Metadata>| {
            let said = meta
                .filter(|meta| !meta.is_dir())
                .map(|meta| (meta.len(), meta.modified().ok()));
            sum = sum.wrapping_add(hashed((path, said)));
        };
        for file in [
            self.admin.join("index"),
            self.common.join("config"),
            self.common.join("packed-refs"),
            self.common.join("info").join("exclude"),
        ] {
            add(&file, fs::metadata(&file).ok());
        }
        // A linked worktree keeps refs of its own, the base picked for it
        // among them.
        let linked = (self.admin != self.common).then_some(&self.admin);
        let git_dirs = linked.into_iter().chain([&self.common]);
        for dir in git_dirs.flat_map(|dir| [dir.join("refs"), dir.join("reftable")]) {
            for entry in WalkBuilder::new(dir).standard_filters(false).build().flatten() {
                add(entry.path(), entry.metadata().ok());
            }
        }
        sum
    }
}

fn made(root: &Path) -> Option<SystemTime> {
    fs::metadata(root.join(".git")).ok()?.created().ok()
}

fn hashed(item: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    item.hash(&mut hasher);
    hasher.finish()
}

/// The work tree's events, heard until this goes.
struct Files {
    heard: Arc<Heard>,
    _watcher: RecommendedWatcher,
}

impl Files {
    fn hear(root: &Path, common: &Path) -> Option<Self> {
        // `\\server\share` and `\\wsl.localhost`, as a mapped drive resolves.
        if root.to_string_lossy().starts_with(r"\\") {
            return None;
        }
        let heard = Arc::new(Heard {
            moved: AtomicBool::new(true),
            doubted: AtomicBool::new(false),
            uncounted: Mutex::new(Uncounted {
                ignored: ignored(root, common),
                tracked: HashSet::new(),
            }),
        });
        let (hears, top) = (heard.clone(), root.to_path_buf());
        let mut watcher = notify::recommended_watcher(move |event| hears.hear(&top, event)).ok()?;
        watcher.watch(root, RecursiveMode::Recursive).ok()?;
        Some(Self {
            heard,
            _watcher: watcher,
        })
    }
}

struct Heard {
    /// Something git counts moved.
    moved: AtomicBool,
    /// Something moved, whatever it was: an edit may have been lost beside it.
    doubted: AtomicBool,
    uncounted: Mutex<Uncounted>,
}

/// What git leaves out of a checkout's work: the paths its top ignore file
/// matches, but for those it tracks all the same (force-added).
struct Uncounted {
    ignored: Gitignore,
    tracked: HashSet<PathBuf>,
}

impl Uncounted {
    /// Whether git leaves `within` out: the topmost part of it that is
    /// ignored decides, unless a `.gitignore` on the way there takes
    /// anything back, which leaves it to git.
    fn ignores(&self, root: &Path, within: &Path, is_dir: bool) -> bool {
        let mut parts: Vec<_> = within.ancestors().filter(|part| !part.as_os_str().is_empty()).collect();
        parts.reverse();
        let ignored = |part: &&Path| self.ignored.matched(part, *part != within || is_dir).is_ignore();
        let Some(top) = parts.iter().position(ignored) else {
            return false;
        };
        !parts[..top].iter().any(|dir| {
            fs::read(root.join(dir).join(".gitignore")).is_ok_and(|rules| rules.contains(&b'!'))
        })
    }
}

/// Whether an event at `path` is a count's own: git's index copy, kept in
/// `reviewr` under the git dir. Were it doubted, each count would ask for
/// the next.
fn a_counts_own(root: &Path, path: &Path) -> bool {
    let Ok(within) = path.strip_prefix(root) else {
        return false;
    };
    within.as_os_str().is_empty()
        || within == Path::new(".git")
        || (within.starts_with(".git") && within.iter().any(|part| part == "reviewr"))
}

impl Heard {
    /// Whether anything moved, and whether something may have been lost,
    /// since this was last asked.
    fn take(&self) -> (bool, bool) {
        (
            self.moved.swap(false, Ordering::AcqRel),
            self.doubted.swap(false, Ordering::AcqRel),
        )
    }

    fn hear(&self, root: &Path, event: notify::Result<notify::Event>) {
        let idle = |event: &notify::Event| {
            event.kind.is_access() || event.paths.iter().all(|path| a_counts_own(root, path))
        };
        if !event.as_ref().is_ok_and(idle) {
            self.doubted.store(true, Ordering::Release);
        }
        if self.moved.load(Ordering::Acquire) {
            return;
        }
        let counts = event.map_or(true, |event| {
            event.need_rescan()
                || (!event.kind.is_access() && event.paths.iter().any(|path| self.counts(root, path)))
        });
        if counts {
            self.moved.store(true, Ordering::Release);
        }
    }

    fn counts(&self, root: &Path, path: &Path) -> bool {
        let Ok(within) = path.strip_prefix(root) else {
            return true;
        };
        if within.as_os_str().is_empty() || within.iter().any(|part| part == ".git") {
            return false;
        }
        let uncounted = self.uncounted.lock().unwrap_or_else(PoisonError::into_inner);
        uncounted.tracked.contains(within)
            || !uncounted.ignores(root, within, path.is_dir())
    }

    /// Read the ignore rules, and what git tracks despite them, afresh: the
    /// move may have been theirs.
    fn learn(&self, root: &Path, common: &Path) {
        let tracked = ferrite_reviewr::git::tracked_ignored(root)
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let ignored = ignored(root, common);
        *self.uncounted.lock().unwrap_or_else(PoisonError::into_inner) = Uncounted { ignored, tracked };
    }
}

/// The rules of the checkout's top `.gitignore` and its repository's
/// excludes. A path only a deeper or a global rule ignores costs one look.
fn ignored(root: &Path, common: &Path) -> Gitignore {
    let mut rules = GitignoreBuilder::new(root);
    for file in [common.join("info").join("exclude"), root.join(".gitignore")] {
        let _ = rules.add(file);
    }
    rules.build().unwrap_or_else(|_| Gitignore::empty())
}

#[cfg(test)]
mod tests {
    use super::super::{branch_diff, git};
    use super::*;
    use crate::checkout::{BranchDiff, DiffBase};
    use crate::clock::ThreadFixture;
    use notify::event::{CreateKind, EventKind};

    fn checkout(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ferrite-watch-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("src").join("lib.rs"), "fn a() {}\n").unwrap();
        fs::write(root.join("target").join("forced.txt"), "one\n").unwrap();
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "operator@example.invalid"],
            &["config", "user.name", "operator"],
            &["add", "-A"],
            &["add", "-f", "target/forced.txt"],
            &["commit", "-q", "-m", "root"],
        ] {
            git(&root, args).unwrap();
        }
        root
    }

    /// Looks until the checkout says it moved, which an event may take a
    /// moment to say.
    fn moves(watch: &mut CheckoutWatch) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if watch.moved() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Looks until the checkout has been still for a while.
    fn rests(watch: &mut CheckoutWatch) {
        let mut still = 0;
        for _ in 0..500 {
            still = if watch.moved() { 0 } else { still + 1 };
            if still == 20 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the checkout never rested");
    }

    /// A clock only the test moves, so nothing counts because time passed.
    fn stopped() -> ThreadFixture {
        ThreadFixture::install(crate::clock::now())
    }

    /// A Details card's Changes row, kept as the window keeps it: counted
    /// again only when its checkout says it moved.
    struct Card {
        root: PathBuf,
        watch: CheckoutWatch,
        work: Option<BranchDiff>,
    }

    impl Card {
        /// A card open on `root` for long enough to have come to rest, its
        /// first count included: that may refresh the index.
        fn on(root: &Path) -> Self {
            let mut watch = CheckoutWatch::open(root).expect("a checkout");
            rests(&mut watch);
            let work = branch_diff(root);
            rests(&mut watch);
            Self {
                root: root.to_path_buf(),
                watch,
                work,
            }
        }

        /// What the row says after one more look.
        fn reads(&mut self) -> BranchDiff {
            if self.watch.moved() {
                self.work = branch_diff(&self.root);
            }
            self.work.clone().expect("a counted checkout")
        }

        /// The watcher as its buffer overflows: these files' events are the
        /// last it hands on, and nothing says the rest were lost.
        fn overflows_after(&mut self, files: &[&str]) {
            let root = self.watch.root.clone();
            let heard = self.watch.files.as_mut().expect("a heard checkout");
            let _ = heard._watcher.unwatch(&root);
            for file in files {
                let event = notify::Event::new(EventKind::Create(CreateKind::Any)).add_path(root.join(file));
                heard.heard.hear(&root, Ok(event));
            }
        }
    }

    /// A build floods an ignored folder as a source file is saved, and the
    /// edit's event is lost with the flood's: the card counts it all the
    /// same, then asks git no more.
    #[test]
    fn an_edit_lost_in_a_build_flood_is_counted() {
        let clock = stopped();
        let root = checkout("flood");
        let mut card = Card::on(&root);
        assert_eq!(card.reads().added, 0);
        card.overflows_after(&["target/a.o", "target/b.o"]);
        fs::write(root.join("src").join("lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        card.reads();
        clock.advance(UNHEARD_EVERY);
        assert_eq!(card.reads().added, 1);
        clock.advance(UNHEARD_EVERY);
        assert!(!card.watch.moved(), "the flood is over");
        let _ = fs::remove_dir_all(&root);
    }

    /// The base picked in a linked worktree is the one its card shows.
    #[test]
    fn a_base_picked_in_a_linked_worktree_is_shown() {
        let _clock = stopped();
        let root = checkout("pick");
        let tree = root.with_extension("tree");
        let _ = fs::remove_dir_all(&tree);
        git(&root, &["branch", "dev"]).unwrap();
        git(&root, &["worktree", "add", "-q", "-b", "side", &tree.to_string_lossy()]).unwrap();
        let mut card = Card::on(&tree);
        assert_eq!(card.reads().against, DiffBase::Branch("main".into()));
        ferrite_reviewr::git::write_base_pick(&tree, "dev").unwrap();
        assert_eq!(card.reads().against, DiffBase::Branch("dev".into()));
        drop(card);
        let _ = fs::remove_dir_all(&tree);
        let _ = fs::remove_dir_all(&root);
    }

    /// A folder's own `.gitignore` takes back a file the top one ignores,
    /// so an edit to it is counted.
    #[test]
    fn an_edit_to_a_file_a_nested_gitignore_takes_back_is_counted() {
        let _clock = stopped();
        let root = checkout("nested");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        fs::write(sub.join(".gitignore"), "!keep.log\n").unwrap();
        fs::write(sub.join("keep.log"), "one\n").unwrap();
        git(&root, &["add", "-A"]).unwrap();
        git(&root, &["commit", "-q", "-m", "logs"]).unwrap();
        let mut card = Card::on(&root);
        assert_eq!(card.reads().added, 0);
        fs::write(sub.join("keep.log"), "one\ntwo\n").unwrap();
        assert!(moves(&mut card.watch), "the edit is heard");
        card.work = branch_diff(&root);
        assert_eq!(card.reads().added, 1);
        drop(card);
        let _ = fs::remove_dir_all(&root);
    }

    /// A changed file, a new one, one git tracks under an ignored folder, a
    /// staged file, a commit and a branch switch each move a checkout that
    /// had come to rest, and it rests again.
    #[test]
    fn what_git_would_count_differently_moves_it() {
        let root = checkout("moves");
        let _clock = stopped();
        let mut watch = CheckoutWatch::open(&root.join("src")).expect("a checkout");
        assert!(watch.moved(), "the first look");
        rests(&mut watch);
        let changes: [(&str, &dyn Fn()); 6] = [
            ("changed", &|| fs::write(root.join("src").join("lib.rs"), "fn b() {}\n").unwrap()),
            ("new", &|| fs::write(root.join("src").join("new.rs"), "").unwrap()),
            ("tracked", &|| fs::write(root.join("target").join("forced.txt"), "two\n").unwrap()),
            ("staged", &|| drop(git(&root, &["add", "-A"]).unwrap())),
            ("committed", &|| drop(git(&root, &["commit", "-q", "-m", "next"]).unwrap())),
            ("switched", &|| drop(git(&root, &["switch", "-q", "-c", "next"]).unwrap())),
        ];
        for (what, change) in changes {
            change();
            assert!(moves(&mut watch), "{what}");
            rests(&mut watch);
        }
        drop(watch);
        let _ = fs::remove_dir_all(&root);
    }

    /// Git's own reads and the git dir's scratch leave it, however long it
    /// is looked at, and an ignored file costs a count every ten seconds.
    #[test]
    fn what_git_does_not_count_leaves_it() {
        let clock = stopped();
        let root = checkout("leaves");
        let mut card = Card::on(&root);
        for _ in 0..3 {
            clock.advance(UNHEARD_EVERY);
            rests(&mut card.watch);
        }
        assert!(branch_diff(&root).is_some());
        for _ in 0..20 {
            clock.advance(UNHEARD_EVERY);
            assert!(!card.watch.moved(), "a count asks for no other");
            std::thread::sleep(Duration::from_millis(10));
        }

        let mut counts = 0;
        for built in 0..30 {
            fs::write(root.join("target").join(format!("{built}.o")), "built").unwrap();
            std::thread::sleep(Duration::from_millis(10));
            counts += u32::from(card.watch.moved());
            clock.advance(Duration::from_secs(2));
        }
        assert!((4..=6).contains(&counts), "{counts} counts in a minute's build");
        drop(card);
        let _ = fs::remove_dir_all(&root);
    }

    /// A worktree goes while it is watched, and another made in its place
    /// is watched in turn.
    #[test]
    fn a_watched_worktree_can_be_removed_and_made_again() {
        let _clock = stopped();
        let root = checkout("removed");
        let tree = root.with_extension("tree");
        let _ = fs::remove_dir_all(&tree);
        let at = tree.to_string_lossy().into_owned();
        git(&root, &["worktree", "add", "-q", "-b", "side", &at]).unwrap();
        let mut watch = CheckoutWatch::open(&tree).expect("a checkout");
        rests(&mut watch);
        git(&root, &["worktree", "remove", &at]).unwrap();
        assert!(!tree.exists());
        git(&root, &["worktree", "add", "-q", &at, "side"]).unwrap();
        assert!(moves(&mut watch), "made again");
        rests(&mut watch);
        fs::write(tree.join("new.rs"), "").unwrap();
        assert!(moves(&mut watch), "an edit in the one made again");
        drop(watch);
        let _ = fs::remove_dir_all(&tree);
        let _ = fs::remove_dir_all(&root);
    }

    /// Where no event can be had, git is asked again on a clock, and at
    /// once when the git dir moved.
    #[test]
    fn an_unheard_checkout_moves_on_a_clock() {
        let clock = stopped();
        let root = checkout("unheard");
        let mut watch = CheckoutWatch::open(&root).expect("a checkout");
        watch.files = None;
        assert!(watch.moved(), "the first look");
        clock.advance(UNHEARD_EVERY / 2);
        assert!(!watch.moved());
        git(&root, &["switch", "-q", "-c", "next"]).unwrap();
        assert!(watch.moved(), "the branch");
        clock.advance(UNHEARD_EVERY / 2);
        assert!(!watch.moved());
        clock.advance(UNHEARD_EVERY / 2);
        assert!(watch.moved());
        assert!(CheckoutWatch::open(&std::env::temp_dir().join("ferrite-watch-nowhere")).is_none());
        let _ = fs::remove_dir_all(&root);
    }
}

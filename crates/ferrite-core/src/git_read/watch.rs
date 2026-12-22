//! Whether a checkout's work may have moved since it was last counted
//! (`branch_diff`), without walking the checkout: its work tree is heard
//! from the file system, and its git dir, which may lie elsewhere, is a few
//! file times read at each look. A submodule's git dir is heard where it
//! lies in the work tree's folder, and read at each look where it does not.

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

use super::files::{checkout_dirs, common_dir, head_of, head_said, submodules, Submodule};

/// How often a checkout without a watcher is taken to have moved: a network
/// or WSL folder sends no dependable events, so only asking git again finds
/// an edit there. A watcher says itself when it lost events.
const UNWATCHED_EVERY: Duration = Duration::from_secs(10);

/// One checkout, looked at now and then by whoever shows its work.
pub struct CheckoutWatch {
    root: PathBuf,
    admin: PathBuf,
    common: PathBuf,
    /// The submodules whose git dirs the work tree's events leave out, as a
    /// linked worktree's do.
    unheard: Vec<Submodule>,
    /// The work tree's events; `None` where they cannot be had.
    files: Option<Files>,
    /// When the checkout's `.git` was made: another time is another
    /// checkout in the same place, whose files the watcher never sees.
    made: Option<SystemTime>,
    /// The git dir as the last look read it.
    git_dir: Option<u64>,
    /// When it last moved, which a checkout without a watcher counts from.
    moved_at: Option<Instant>,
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
            unheard: Vec::new(),
            git_dir: None,
            moved_at: None,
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
        let heard = match &self.files {
            Some(files) => files.heard.moved.swap(false, Ordering::AcqRel),
            None => self.moved_at.is_none_or(|at| now >= at + UNWATCHED_EVERY),
        };
        let moved = heard || git_moved;
        if moved {
            self.moved_at = Some(now);
            let mut submodules = submodules(&self.root);
            if let Some(files) = &self.files {
                files.heard.learn(&self.root, &self.common, &submodules);
            }
            submodules.retain(|sub| [&sub.admin, &sub.common].iter().any(|dir| !dir.starts_with(&self.root)));
            if submodules != self.unheard {
                self.unheard = submodules;
                // Else the next look takes a submodule it learned of here
                // for a move.
                self.git_dir = Some(self.git_dir_stamp());
            }
        }
        moved
    }

    /// The times and sizes of what git's answer reads of its own: `HEAD`,
    /// the index, refs, config and excludes. Of an unheard submodule's refs
    /// it reads the one its `HEAD` names, all a checkout says of it.
    fn git_dir_stamp(&self) -> u64 {
        let mut sum = hashed(head_of(&self.root));
        let mut add = |path: &Path, meta: Option<fs::Metadata>| {
            let said = meta
                .filter(|meta| !meta.is_dir())
                .map(|meta| (meta.len(), meta.modified().ok()));
            sum = sum.wrapping_add(hashed((path, said)));
        };
        let mut files = Vec::from(git_dir_files(&self.admin, &self.common));
        let mut heads = Vec::new();
        for sub in &self.unheard {
            files.extend(git_dir_files(&sub.admin, &sub.common));
            let head = head_said(&sub.admin);
            let named = head.as_deref().and_then(|head| head.strip_prefix("ref: "));
            files.extend(named.map(|name| sub.common.join(name)));
            heads.push(head);
        }
        for file in files {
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
        sum.wrapping_add(hashed(heads))
    }
}

/// What git's answer reads of a git dir, but for `HEAD` and the refs.
fn git_dir_files(admin: &Path, common: &Path) -> [PathBuf; 4] {
    [
        admin.join("index"),
        common.join("config"),
        common.join("packed-refs"),
        common.join("info").join("exclude"),
    ]
}

/// Whether an event at `path`, in the git dir `dir` or that dir itself, may
/// change git's answer: not a lock, an object or a log. A folder says
/// nothing of its own, only that something in it was written.
fn answers(dir: &Path, path: &Path) -> bool {
    let Ok(within) = path.strip_prefix(dir) else {
        return false;
    };
    if within.extension().is_some_and(|extension| extension == "lock") {
        return false;
    }
    let read = match within.iter().next().map(|part| part.to_string_lossy()).as_deref() {
        None | Some("HEAD" | "index" | "config" | "packed-refs" | "refs" | "reftable") => true,
        Some("info") => within.ends_with("exclude"),
        _ => false,
    };
    read && !path.is_dir()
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
            uncounted: Mutex::new(Uncounted {
                ignored: ignored(root, common),
                tracked: HashSet::new(),
                git_dirs: HashSet::new(),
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
    /// Something git counts moved, or may have: the watcher lost events.
    moved: AtomicBool,
    uncounted: Mutex<Uncounted>,
}

/// What git leaves out of a checkout's work: the paths its top ignore file
/// matches, but for those it tracks all the same (force-added, or a
/// submodule, whose files have rules of their own).
struct Uncounted {
    ignored: Gitignore,
    tracked: HashSet<PathBuf>,
    /// The submodules' git dirs.
    git_dirs: HashSet<PathBuf>,
}

impl Uncounted {
    /// Whether git leaves `within` out: the topmost part of it that is
    /// ignored decides, unless a `.gitignore` on the way there takes
    /// anything back, which leaves it to git.
    fn ignores(&self, root: &Path, within: &Path, is_dir: bool) -> bool {
        if within.ancestors().any(|part| self.tracked.contains(part)) {
            return false;
        }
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

impl Heard {
    fn hear(&self, root: &Path, event: notify::Result<notify::Event>) {
        if self.moved.load(Ordering::Acquire) {
            return;
        }
        // Lost events come as a rescan, which names no path.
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
        if within.as_os_str().is_empty() {
            return false;
        }
        let uncounted = self.uncounted.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(dir) = path.ancestors().find(|dir| uncounted.git_dirs.contains(*dir)) {
            return answers(dir, path);
        }
        // The topmost `.git` on the way: the checkout's own is read at each
        // look, and one further down is a repository's git tracks or a
        // submodule's just made.
        let Some(dot_git) = within.ancestors().filter(|part| part.ends_with(".git")).last() else {
            return !uncounted.ignores(root, within, path.is_dir());
        };
        let tree = dot_git.parent().filter(|tree| !tree.as_os_str().is_empty());
        tree.is_some_and(|tree| answers(&root.join(dot_git), path) && !uncounted.ignores(root, tree, true))
    }

    /// Read the ignore rules, and what git tracks despite them, afresh: the
    /// move may have been theirs.
    fn learn(&self, root: &Path, common: &Path, submodules: &[Submodule]) {
        let trees = submodules.iter().filter_map(|sub| sub.tree.strip_prefix(root).ok());
        let tracked = ferrite_reviewr::git::tracked_ignored(root)
            .into_iter()
            .map(PathBuf::from)
            .chain(trees.map(Path::to_path_buf))
            .collect();
        let git_dirs = submodules.iter().flat_map(|sub| [sub.admin.clone(), sub.common.clone()]).collect();
        let learned = Uncounted {
            ignored: ignored(root, common),
            tracked,
            git_dirs,
        };
        *self.uncounted.lock().unwrap_or_else(PoisonError::into_inner) = learned;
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
    }

    /// A build floods an ignored folder as a source file is saved, and
    /// Windows drops the edit's event with the flood's: the card counts it
    /// all the same, then asks git no more.
    #[test]
    fn an_edit_lost_in_a_build_flood_is_counted() {
        let clock = stopped();
        let root = checkout("flood");
        let mut card = Card::on(&root);
        assert_eq!(card.reads().added, 0);
        let heard = card.watch.files.as_ref().expect("a heard checkout").heard.clone();
        // The watcher waits here on the flood's first event, while Windows
        // keeps 64 KiB of the rest. A name of 100 letters takes over 200
        // bytes, so the flood is three times that before the edit.
        let busy = heard.uncounted.lock().unwrap();
        for built in 0..1000 {
            fs::write(root.join("target").join(format!("{built:0>100}")), "").unwrap();
        }
        fs::write(root.join("src").join("lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        drop(busy);
        assert!(moves(&mut card.watch), "the loss is heard");
        card.work = branch_diff(&root);
        assert_eq!(card.reads().added, 1);
        rests(&mut card.watch);
        clock.advance(Duration::from_secs(11));
        assert!(!card.watch.moved(), "the flood is over");
        drop(card);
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
    /// is looked at, and a build in an ignored folder costs no count.
    #[test]
    fn what_git_does_not_count_leaves_it() {
        let clock = stopped();
        let root = checkout("leaves");
        let mut card = Card::on(&root);
        for _ in 0..3 {
            clock.advance(Duration::from_secs(11));
            rests(&mut card.watch);
        }
        assert!(branch_diff(&root).is_some());
        for _ in 0..20 {
            clock.advance(Duration::from_secs(11));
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
        assert_eq!(counts, 0, "counts in a minute's build");
        drop(card);
        let _ = fs::remove_dir_all(&root);
    }

    /// What git writes among its objects (a turn's snapshot) and what a
    /// build writes in an ignored folder ask for no count, then or later. An
    /// edit after them is heard, so they were too.
    #[test]
    fn an_object_or_an_ignored_file_asks_for_no_count_later() {
        let clock = stopped();
        let root = checkout("quiet");
        let mut card = Card::on(&root);
        clock.advance(Duration::from_secs(11));
        rests(&mut card.watch);
        let objects = root.join(".git").join("objects").join("ab");
        fs::create_dir_all(&objects).unwrap();
        for file in [objects.join("cdef"), root.join("target").join("x")] {
            fs::write(&file, "written").unwrap();
            for _ in 0..3 {
                for _ in 0..20 {
                    assert!(!card.watch.moved(), "{}", file.display());
                    std::thread::sleep(Duration::from_millis(10));
                }
                clock.advance(Duration::from_secs(11));
            }
        }
        fs::write(root.join("src").join("lib.rs"), "fn b() {}\n").unwrap();
        assert!(moves(&mut card.watch), "the edit is heard");
        drop(card);
        let _ = fs::remove_dir_all(&root);
    }

    /// A checkout with the submodule `lib`, which has one of its own, `deep`.
    /// Its folder and the two repositories they came from.
    fn superproject(name: &str) -> (PathBuf, [PathBuf; 2]) {
        let deep = checkout(&format!("{name}-deep"));
        let lib = checkout(&format!("{name}-lib"));
        let root = checkout(name);
        for (into, from, at) in [(&lib, &deep, "deep"), (&root, &lib, "lib")] {
            let from = from.to_string_lossy();
            git(into, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &from, at]).unwrap();
            git(into, &["commit", "-q", "-m", "submodule"]).unwrap();
        }
        fill_submodules(&root);
        (root, [lib, deep])
    }

    fn fill_submodules(root: &Path) {
        let update = ["submodule", "update", "-q", "--init", "--recursive"];
        git(root, &[&["-c", "protocol.file.allow=always"][..], &update].concat()).unwrap();
    }

    /// Commits what changed in the submodule at `tree`.
    fn commit_in(tree: &Path) {
        let by = ["-c", "user.name=operator", "-c", "user.email=operator@example.invalid"];
        git(tree, &[&by[..], &["commit", "-q", "-a", "-m", "next"]].concat()).unwrap();
    }

    fn gone(roots: impl IntoIterator<Item = PathBuf>) {
        for root in roots {
            let _ = fs::remove_dir_all(root);
        }
    }

    /// A card that shows a submodule's edit shows its commit in turn: the
    /// pointer moved, one line for another.
    #[test]
    fn a_commit_in_a_submodule_is_counted() {
        let _clock = stopped();
        let (root, from) = superproject("sub-commit");
        fs::write(root.join("lib").join("src").join("lib.rs"), "fn b() {}\n").unwrap();
        let mut card = Card::on(&root);
        assert_eq!(card.reads().added, 0, "edited, its commit as it was");
        commit_in(&root.join("lib"));
        assert!(moves(&mut card.watch), "the commit is heard");
        card.work = branch_diff(&root);
        assert_eq!(card.reads().added, 1);
        rests(&mut card.watch);
        drop(card);
        gone(from.into_iter().chain([root]));
    }

    /// A submodule's branch switch and its own submodule's commit move the
    /// checkout, and so does an edit there the checkout's own ignore rules
    /// would leave out.
    #[test]
    fn what_moves_in_a_submodule_moves_its_checkout() {
        let _clock = stopped();
        let (root, from) = superproject("sub-moves");
        let (lib, deep) = (root.join("lib"), root.join("lib").join("deep"));
        let mut watch = CheckoutWatch::open(&root).expect("a checkout");
        rests(&mut watch);
        let changes: [(&str, &dyn Fn()); 4] = [
            ("switched", &|| drop(git(&lib, &["switch", "-q", "-c", "next"]).unwrap())),
            ("ignored outside it", &|| fs::write(lib.join("target").join("forced.txt"), "two\n").unwrap()),
            ("edited in its own", &|| fs::write(deep.join("src").join("lib.rs"), "fn b() {}\n").unwrap()),
            ("committed in its own", &|| commit_in(&deep)),
        ];
        let mut missed = Vec::new();
        for (what, change) in changes {
            change();
            if !moves(&mut watch) {
                missed.push(what);
            }
            rests(&mut watch);
        }
        assert!(missed.is_empty(), "{missed:?}");
        drop(watch);
        gone(from.into_iter().chain([root]));
    }

    /// A linked worktree keeps its submodules' git dirs in the repository's,
    /// where no event of its folder comes from: each look reads them.
    #[test]
    fn a_commit_in_a_linked_worktrees_submodule_is_counted() {
        let _clock = stopped();
        let (root, from) = superproject("sub-linked");
        let tree = root.with_extension("tree");
        let _ = fs::remove_dir_all(&tree);
        git(&root, &["worktree", "add", "-q", "-b", "side", &tree.to_string_lossy()]).unwrap();
        fill_submodules(&tree);
        let mut watch = CheckoutWatch::open(&tree).expect("a checkout");
        // With the clock stopped, only what a look reads can move it.
        watch.files = None;
        assert!(watch.moved(), "the first look");
        assert!(!watch.moved(), "its submodules are no news to the second");
        let mut missed = Vec::new();
        for sub in ["lib/deep", "lib"] {
            fs::write(tree.join(sub).join("src").join("lib.rs"), "fn b() {}\n").unwrap();
            commit_in(&tree.join(sub));
            if !watch.moved() {
                missed.push(sub);
            }
            assert!(!watch.moved(), "{sub}: counted once");
        }
        assert!(missed.is_empty(), "{missed:?}");
        drop(watch);
        gone(from.into_iter().chain([tree, root]));
    }

    /// An object or a lock git writes in a submodule's git dir asks for no
    /// count; the commit after them does, so they were heard too.
    #[test]
    fn a_submodules_objects_and_locks_ask_for_no_count() {
        let clock = stopped();
        let (root, from) = superproject("sub-quiet");
        fs::write(root.join("lib").join("src").join("lib.rs"), "fn b() {}\n").unwrap();
        let mut card = Card::on(&root);
        let git_dir = root.join(".git").join("modules").join("lib");
        let objects = git_dir.join("objects").join("ab");
        fs::create_dir_all(&objects).unwrap();
        let locks = [git_dir.join("index.lock"), git_dir.join("refs").join("heads").join("main.lock")];
        for file in locks.iter().chain([&objects.join("cdef")]) {
            fs::write(file, "written").unwrap();
            for _ in 0..20 {
                assert!(!card.watch.moved(), "{}", file.display());
                std::thread::sleep(Duration::from_millis(10));
            }
            clock.advance(Duration::from_secs(11));
        }
        for lock in locks {
            fs::remove_file(lock).unwrap();
        }
        rests(&mut card.watch);
        commit_in(&root.join("lib"));
        assert!(moves(&mut card.watch), "the commit is heard");
        drop(card);
        gone(from.into_iter().chain([root]));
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
        clock.advance(UNWATCHED_EVERY / 2);
        assert!(!watch.moved());
        git(&root, &["switch", "-q", "-c", "next"]).unwrap();
        assert!(watch.moved(), "the branch");
        clock.advance(UNWATCHED_EVERY / 2);
        assert!(!watch.moved());
        clock.advance(UNWATCHED_EVERY / 2);
        assert!(watch.moved());
        assert!(CheckoutWatch::open(&std::env::temp_dir().join("ferrite-watch-nowhere")).is_none());
        let _ = fs::remove_dir_all(&root);
    }
}

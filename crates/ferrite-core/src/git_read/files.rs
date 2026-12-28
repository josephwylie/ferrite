//! What a checkout's own files say with no git process: where its git dir
//! is, what its `HEAD` names, which worktrees its repository has.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// The folders git never searches for a repository, nor any above them.
const CEILINGS: &str = "GIT_CEILING_DIRECTORIES";

/// `ceilings` as git compares them. It resolves each entry's links and letter
/// case, until an empty entry: those after one are taken as written, so a
/// Windows path in backslashes there stops nothing. One not absolute is
/// skipped. A quote is a letter as any other, which `split_paths` would drop.
fn ceilings_as_git_reads(ceilings: &str) -> Vec<String> {
    let mut as_written = false;
    let mut read = Vec::new();
    for entry in ceilings.split(if cfg!(windows) { ';' } else { ':' }) {
        as_written |= entry.is_empty();
        let absolute = matches!(
            Path::new(entry).components().next(),
            Some(Component::Prefix(_) | Component::RootDir)
        );
        if absolute && as_written {
            read.push(entry.strip_suffix('/').unwrap_or(entry).to_owned());
        } else if absolute {
            read.extend(as_git_spells(Path::new(entry)));
        }
    }
    read
}

/// `dir` with its links and letter case resolved, in git's `/`, none at its end.
fn as_git_spells(dir: &Path) -> Option<String> {
    crate::disk::pump::waits();
    let resolved = dunce::canonicalize(dir).ok()?;
    let mut spelled = resolved.to_string_lossy().into_owned();
    if cfg!(windows) {
        spelled = spelled.replace('\\', "/");
    }
    Some(spelled.strip_suffix('/').map(str::to_owned).unwrap_or(spelled))
}

/// The folders git looks for a repository in, from `cwd` up to below the
/// first of `ceilings`. As git has it, one that is `cwd` itself stops nothing.
fn searched(cwd: &Path, ceilings: Option<OsString>) -> impl Iterator<Item = &Path> {
    crate::disk::pump::waits();
    let ceilings = ceilings.map_or_else(Vec::new, |list| ceilings_as_git_reads(&list.to_string_lossy()));
    cwd.ancestors().take_while(move |dir| {
        *dir == cwd || ceilings.is_empty() || as_git_spells(dir).is_none_or(|dir| !ceilings.contains(&dir))
    })
}

/// The checkout `cwd` is in: its top directory and its git dir.
pub(super) fn checkout_dirs(cwd: &Path) -> Option<(&Path, PathBuf)> {
    crate::disk::pump::waits();
    let root = searched(cwd, std::env::var_os(CEILINGS)).find(|dir| dir.join(".git").exists())?;
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some((root, dot_git));
    }
    let pointer = fs::read_to_string(&dot_git).ok()?;
    Some((root, root.join(pointer.trim().strip_prefix("gitdir:")?.trim())))
}

/// The variables that move git's search for a repository or change what
/// it counts as one. With any of them set, only git can say.
const DISCOVERY_OVERRIDES: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

/// Whether git certainly finds no repository at `cwd`, so every read of a
/// checkout there fails and its caller can answer as that failure would
/// without starting git. Only ever `true` when git would agree: no folder it
/// searches from `cwd` up, as written or with its links resolved as git
/// resolves them, holds a `.git` or a `HEAD` (every git dir has one, a bare
/// repository's too), and no variable moves git's search. In any doubt,
/// as for a folder that does not resolve, it is `false` and git is asked.
pub(super) fn outside_any_repository(cwd: &Path) -> bool {
    outside_any_repository_given(cwd, |name| std::env::var_os(name))
}

fn search_moved(var: impl Fn(&str) -> Option<OsString>) -> bool {
    DISCOVERY_OVERRIDES.iter().any(|name| var(name).is_some())
}

fn outside_any_repository_given(cwd: &Path, var: impl Fn(&str) -> Option<OsString>) -> bool {
    crate::disk::pump::waits();
    if search_moved(&var) {
        return false;
    }
    let (Ok(written), Ok(resolved)) = (std::path::absolute(cwd), dunce::canonicalize(cwd)) else {
        return false;
    };
    let present = |path: PathBuf| fs::symlink_metadata(path).is_ok();
    ![written, resolved].iter().any(|from| {
        searched(from, var(CEILINGS))
            .any(|dir| present(dir.join(".git")) || present(dir.join("HEAD")))
    })
}

/// What the `HEAD` in git dir `admin` says.
pub(super) fn head_said(admin: &Path) -> Option<String> {
    crate::disk::pump::waits();
    let mut said = fs::read_to_string(admin.join("HEAD")).ok()?.trim().to_string();
    // A reftable repository's `HEAD` is a placeholder: its table list moves.
    if let Ok(tables) = fs::read_to_string(admin.join("reftable").join("tables.list")) {
        said.push_str(&tables);
    }
    Some(said)
}

/// What `HEAD` says for the checkout `cwd` is in, read from its file with
/// no git process: the same words mean `checkout_branch` would answer the
/// same, so a caller on a cadence runs git only when they change. `None`
/// outside a checkout.
pub fn head_of(cwd: &Path) -> Option<String> {
    head_said(&checkout_dirs(cwd)?.1)
}

/// The branch the checkout at `cwd` is on, by its `HEAD` file. `None` when
/// that file cannot say, so git must: a detached `HEAD`, a reftable
/// repository, a git search some variable moves, no checkout at all.
pub(super) fn head_branch(cwd: &Path) -> Option<String> {
    crate::disk::pump::waits();
    if search_moved(|name| std::env::var_os(name)) {
        return None;
    }
    let cwd = dunce::canonicalize(cwd).ok()?;
    let (_, admin) = checkout_dirs(&cwd)?;
    if admin.join("reftable").exists() {
        return None;
    }
    let head = fs::read_to_string(admin.join("HEAD")).ok()?;
    Some(head.trim().strip_prefix("ref: refs/heads/")?.to_string())
}

/// The git dir that holds the config of the repository `cwd` is in, shared
/// by its worktrees. `None` outside a checkout.
pub fn repository_dir(cwd: &Path) -> Option<PathBuf> {
    Some(common_dir(&checkout_dirs(cwd)?.1))
}

/// The git dir a checkout's worktrees share, from the checkout's own.
pub(super) fn common_dir(admin: &Path) -> PathBuf {
    crate::disk::pump::waits();
    fs::read_to_string(admin.join("commondir"))
        .map_or_else(|_| admin.to_path_buf(), |dir| admin.join(dir.trim()))
}

/// A submodule's own checkout, all paths resolved.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Submodule {
    pub(super) tree: PathBuf,
    pub(super) admin: PathBuf,
    pub(super) common: PathBuf,
}

/// The submodules checked out under `root`, those of a submodule included,
/// by the `.gitmodules` of each.
pub(super) fn submodules(root: &Path) -> Vec<Submodule> {
    crate::disk::pump::waits();
    // Made absolute first: a drive that resolves no path keeps a `..`.
    let resolved = |path: PathBuf| super::canonical(&std::path::absolute(&path).unwrap_or(path));
    let mut found = Vec::new();
    let mut unread = vec![root.to_path_buf()];
    while let Some(outer) = unread.pop() {
        let listed = fs::read_to_string(outer.join(".gitmodules")).unwrap_or_default();
        let paths = listed
            .lines()
            .filter_map(|line| line.trim().strip_prefix("path")?.trim_start().strip_prefix('='));
        for path in paths {
            let tree = resolved(outer.join(path.trim().trim_matches('"')));
            // Strictly inside, so the search ends whatever the file says.
            if tree == outer || !tree.starts_with(&outer) || !tree.join(".git").exists() {
                continue;
            }
            let Some((_, admin)) = checkout_dirs(&tree) else {
                continue;
            };
            let admin = resolved(admin);
            unread.push(tree.clone());
            found.push(Submodule {
                common: resolved(common_dir(&admin)),
                tree,
                admin,
            });
        }
    }
    found
}

/// The names git keeps `repo`'s linked worktrees under, in order: while
/// they stay, so does what `worktree_paths` lists. `None` outside a
/// checkout.
pub fn worktree_names(repo: &Path) -> Option<Vec<OsString>> {
    crate::disk::pump::waits();
    let (_, admin) = checkout_dirs(repo)?;
    let mut names: Vec<_> = fs::read_dir(common_dir(&admin).join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|worktree| worktree.file_name())
        .collect();
    names.sort();
    Some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A checkout made of plain files, as git leaves one on disk: no git
    /// process, and nowhere near a real checkout.
    fn checkout(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("ferrite-git-files-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let git = root.join(".git");
        fs::create_dir_all(git.join("refs").join("heads")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(git.join("refs").join("heads").join("main"), "1111\n").unwrap();
        fs::write(git.join("index"), "index").unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src").join("lib.rs"), "fn a() {}\n").unwrap();
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        root
    }

    /// A folder of its own in no repository.
    fn plain(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrite-git-files-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Nothing moves git's search, which ends at the test's own folder
    /// wherever the temporary folder is, inside a repository too.
    fn unset(asked: &str) -> Option<OsString> {
        (asked == CEILINGS).then(|| std::env::temp_dir().into())
    }

    /// A folder no repository holds is outside one; under a `.git`, or in
    /// a git dir (any folder with a `HEAD`, as a bare repository whose
    /// objects live elsewhere), or where it cannot be resolved, git is asked.
    #[test]
    fn only_a_folder_git_would_find_nothing_at_is_outside_a_repository() {
        let away = plain("outside");
        assert!(outside_any_repository_given(&away, unset));
        let root = checkout("outside-checkout");
        assert!(!outside_any_repository_given(&root.join("src"), unset));
        fs::create_dir_all(away.join("bare")).unwrap();
        fs::write(away.join("bare").join("HEAD"), "ref: refs/heads/main
").unwrap();
        assert!(!outside_any_repository_given(&away.join("bare"), unset), "a git dir");
        assert!(!outside_any_repository_given(&away.join("gone"), unset), "unresolved");
        let _ = fs::remove_dir_all(&away);
        let _ = fs::remove_dir_all(&root);
    }

    /// Each variable that moves git's search leaves the answer to git.
    #[test]
    fn a_variable_that_moves_gits_search_leaves_it_to_git() {
        let away = plain("overrides");
        for name in DISCOVERY_OVERRIDES {
            let set = |asked: &str| (asked == name).then(|| OsString::from("/elsewhere"));
            assert!(!outside_any_repository_given(&away, set), "{name}");
        }
        assert!(outside_any_repository_given(&away, unset));
        let _ = fs::remove_dir_all(&away);
    }

    /// Git's search ends below a ceiling, so a repository there or above is
    /// not found. Which folders a list of them names is git's own reading:
    /// each case is asked of git too.
    #[test]
    fn a_list_of_ceilings_stops_the_search_where_it_stops_gits() {
        let root = checkout("ceiling");
        fs::create_dir_all(root.join("src").join("deeper")).unwrap();
        fs::create_dir_all(root.join(".git").join("objects")).unwrap();
        let root = dunce::canonicalize(&root).unwrap();
        let from = root.join("src").join("deeper");
        let native = |dir: &Path| dir.to_str().unwrap().to_string();
        let slashed = |dir: &Path| native(dir).replace('\\', "/");
        let (at, at_slashed) = (native(&root), slashed(&root));
        let below = native(&root.join("src"));
        let missing = native(&root.join("gone").join("deeper"));
        let sep = if cfg!(windows) { ';' } else { ':' };
        let slash = std::path::MAIN_SEPARATOR;
        let mut cases = vec![
            ("one", at.clone(), true),
            ("below the repository", below.clone(), true),
            ("the folder itself", native(&from), false),
            ("the folder itself, then one", format!("{}{sep}{at}", native(&from)), true),
            ("two", format!("{missing}{sep}{at}"), true),
            ("neither is above", format!("{missing}{sep}{}", native(&root.join(".git"))), false),
            ("trailing separator", format!("{at}{slash}"), true),
            ("trailing separators", format!("{at}{slash}{slash}"), true),
            ("forward slashes", at_slashed.clone(), true),
            ("dots", format!("{below}{slash}.."), true),
            ("relative", "src".into(), false),
            ("empty", String::new(), false),
            ("empty last", format!("{at}{sep}"), true),
            ("empty between", format!("{at}{sep}{sep}{missing}"), true),
            ("empty first, forward slashes", format!("{sep}{at_slashed}"), true),
            ("empty first, trailing separator", format!("{sep}{at_slashed}/"), true),
            ("empty first, trailing separators", format!("{sep}{at_slashed}//"), false),
            ("empty first, dots", format!("{sep}{}/..", slashed(&root.join("src"))), false),
            ("quoted", format!("\"{at}\""), false),
        ];
        if cfg!(windows) {
            cases.extend([
                ("empty first", format!("{sep}{at}"), false),
                ("empty between, backslashes", format!("{missing}{sep}{sep}{at}"), false),
                ("empty first, trailing backslash", format!("{sep}{at_slashed}\\"), false),
                ("lower case", at.to_lowercase(), true),
                ("empty first, lower case", format!("{sep}{}", at_slashed.to_lowercase()), false),
                ("no drive", at[2..].to_string(), true),
            ]);
        }
        let mut wrong = Vec::new();
        for (case, ceilings, outside) in cases {
            let asked = std::process::Command::new("git")
                .current_dir(&from)
                .args(["rev-parse", "--show-toplevel"])
                .env(CEILINGS, &ceilings)
                .output()
                .unwrap();
            assert_eq!(!asked.status.success(), outside, "git, {case}: {asked:?}");
            let set = |asked: &str| (asked == CEILINGS).then(|| OsString::from(&ceilings));
            if outside_any_repository_given(&from, set) != outside {
                wrong.push(case);
            }
        }
        assert!(wrong.is_empty(), "not as git has it: {wrong:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// A link from outside into a checkout is in it, as git resolves the
    /// link before it searches.
    #[cfg(unix)]
    #[test]
    fn a_symlink_into_a_checkout_is_in_it() {
        let root = checkout("symlinked");
        let away = plain("symlink");
        std::os::unix::fs::symlink(root.join("src"), away.join("src")).unwrap();
        assert!(!outside_any_repository_given(&away.join("src"), unset));
        let _ = fs::remove_dir_all(&away);
        let _ = fs::remove_dir_all(&root);
    }

    /// A junction from outside into a checkout is in it.
    #[cfg(windows)]
    #[test]
    fn a_junction_into_a_checkout_is_in_it() {
        let root = checkout("junctioned");
        let away = plain("junction");
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(away.join("src"))
            .arg(root.join("src"))
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J: {made:?}");
        assert!(!outside_any_repository_given(&away.join("src"), unset));
        let _ = fs::remove_dir_all(&away);
        let _ = fs::remove_dir_all(&root);
    }

    /// The branch comes from `HEAD`'s file, from any folder of the checkout
    /// and in a linked worktree, whose `.git` is a file. A detached `HEAD`
    /// and a folder that is gone (whatever checkout held it) are git's.
    #[test]
    fn a_branch_is_read_from_the_head_file() {
        let root = checkout("branch");
        assert_eq!(head_branch(&root.join("src")).as_deref(), Some("main"));
        let admin = root.join(".git").join("worktrees").join("wt");
        fs::create_dir_all(&admin).unwrap();
        fs::write(admin.join("HEAD"), "ref: refs/heads/feat/rows\n").unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        let linked = root.join(".worktrees").join("wt");
        fs::create_dir_all(&linked).unwrap();
        fs::write(linked.join(".git"), "gitdir: ../../.git/worktrees/wt\n").unwrap();
        assert_eq!(head_branch(&linked).as_deref(), Some("feat/rows"));
        assert_eq!(worktree_names(&linked), Some(vec!["wt".into()]));
        assert_eq!(worktree_names(&root), Some(vec!["wt".into()]));

        assert_eq!(head_branch(&root.join("gone")), None);
        fs::write(root.join(".git").join("HEAD"), "0123456789abcdef0123456789abcdef01234567\n").unwrap();
        assert_eq!(head_branch(&root), None);
        let _ = fs::remove_dir_all(&root);
    }
}

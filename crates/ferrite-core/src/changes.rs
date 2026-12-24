//! A workspace's diff and index operations, executed by its owning Server.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use crate::clock;
use crate::git_read::CheckoutWatch;
use crate::spawn::NoConsoleWindow;

use ferrite_reviewr::ferrite::{FileSides, Read};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", content = "base", rename_all = "snake_case")]
pub enum Scope {
    All,
    Uncommitted,
    Against(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Read {
        root: PathBuf,
        scope: Scope,
    },
    SetStaged {
        root: PathBuf,
        path: String,
        staged: bool,
    },
    /// Where the checkout stands, to compare with the last `Read`'s. Asked
    /// only of a Server whose `Read` said one.
    Revision {
        root: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Reply {
    Read {
        files: Vec<crate::protocol::WireReviewFile>,
        branches: Vec<String>,
        staged: Vec<String>,
        /// The checkout's revision before it was read; `None` from a Server
        /// that keeps none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    Staged,
    Revision {
        revision: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub files: Vec<FileSides>,
    pub branches: Vec<String>,
    pub staged: HashSet<String>,
    pub revision: Option<String>,
}

/// How long a checkout stays watched after a window last asked where it
/// stands. One showing it asks every two seconds.
const UNASKED: Duration = Duration::from_secs(30);

/// The checkouts whose Changes a window shows, each watched once however
/// many windows show it.
#[derive(Default)]
pub struct Watches {
    held: Mutex<HashMap<PathBuf, Arc<Mutex<Watched>>>>,
}

/// One checkout, under a lock of its own: opening its watch and looking at
/// it can be slow, and hold up neither another checkout nor the Server.
struct Watched {
    /// `None` until first asked about, and outside a checkout.
    watch: Option<CheckoutWatch>,
    revision: String,
    asked: Instant,
}

impl Watches {
    /// A name for how the checkout at `root` stands: while it is the same,
    /// git would answer the same. Taken before git reads, so a write during
    /// the read moves the next one. `None` outside a checkout.
    fn revision(&self, root: &Path) -> Option<String> {
        let watched = {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            let new = || Watched { watch: None, revision: String::new(), asked: clock::instant() };
            held.entry(root.to_path_buf()).or_insert_with(|| Arc::new(Mutex::new(new()))).clone()
        };
        let mut watched = watched.lock().unwrap_or_else(PoisonError::into_inner);
        watched.asked = clock::instant();
        if watched.watch.is_none() {
            watched.watch = CheckoutWatch::open(root);
        }
        if watched.watch.as_mut()?.moved() {
            // The time names it, so no watch and no Server ever repeats one.
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
            watched.revision = now.as_nanos().to_string();
        }
        Some(watched.revision.clone())
    }

    /// Let go of each checkout no window has asked about for `UNASKED`. The
    /// Server's pump calls this, so it waits for nothing: what is held just
    /// now is left for the next call.
    pub fn expire(&self) {
        let now = clock::instant();
        let Ok(mut held) = self.held.try_lock() else {
            return;
        };
        held.retain(|_, watched| {
            watched.try_lock().map_or(true, |watched| now.saturating_duration_since(watched.asked) < UNASKED)
        });
    }
}

pub fn execute(request: Request, watches: &Watches) -> Result<Reply, String> {
    crate::disk::pump::waits();
    match request {
        Request::Read { root, scope } => {
            let root = root_path(&root)?;
            let revision = watches.revision(&root);
            let (read, base) = match scope {
                Scope::All => (Read::Branch, None),
                Scope::Uncommitted => (Read::Uncommitted, None),
                Scope::Against(base) => {
                    if base.is_empty() || base.starts_with('-') || base.contains('\0') {
                        return Err("Invalid comparison branch".into());
                    }
                    let commit = git(
                        &root,
                        &[
                            "rev-parse",
                            "--verify",
                            "--end-of-options",
                            &format!("{base}^{{commit}}"),
                        ],
                    )?;
                    (
                        Read::Branch,
                        Some(String::from_utf8_lossy(&commit).trim().to_string()),
                    )
                }
            };
            let files = ferrite_reviewr::ferrite::review_against(&root, &read, base.as_deref()).map_err(plain)?;
            let branches = ferrite_reviewr::git::list_branches(&root)
                .map_err(|error| error.to_string())?
                .into_iter()
                .map(|branch| branch.name)
                .collect();
            let staged = git(&root, &["diff", "--cached", "--name-only", "-z", "--"])?
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
                .map(|path| String::from_utf8_lossy(path).into_owned())
                .collect();
            Ok(Reply::Read {
                files: files.into_iter().map(Into::into).collect(),
                branches,
                staged,
                revision,
            })
        }
        Request::SetStaged { root, path, staged } => {
            let root = root_path(&root)?;
            validate_path(&root, &path)?;
            if staged {
                git(&root, &["--literal-pathspecs", "add", "--", &path])?;
            } else {
                git(
                    &root,
                    &["--literal-pathspecs", "restore", "--staged", "--", &path],
                )?;
            }
            Ok(Reply::Staged)
        }
        // A folder that is gone stands at a revision too, so what was read of
        // it is read again, which says so.
        Request::Revision { root } if !root.exists() => Ok(Reply::Revision { revision: Some("gone".into()) }),
        Request::Revision { root } => {
            let root = dunce::canonicalize(root).map_err(|error| error.to_string())?;
            Ok(Reply::Revision { revision: watches.revision(&root) })
        }
    }
}

fn root_path(root: &Path) -> Result<PathBuf, String> {
    crate::disk::pump::waits();
    if !root.is_absolute() {
        return Err("A Changes workspace needs an absolute path".into());
    }
    if !root.exists() {
        return Err("This folder is gone".into());
    }
    let root = dunce::canonicalize(root).map_err(|error| error.to_string())?;
    let top = git(&root, &["rev-parse", "--show-toplevel"]).map_err(|error| {
        if error.contains("not a git repository") { "No git repository here".into() } else { error }
    })?;
    let top = dunce::canonicalize(String::from_utf8_lossy(&top).trim())
        .map_err(|error| error.to_string())?;
    if top != root {
        return Err("This Thread is in a folder inside a checkout. Changes shows only a whole checkout.".into());
    }
    Ok(root)
}

/// git's word on a checkout it cannot read, as a person would say it.
fn plain(error: String) -> String {
    if error.contains("index file") {
        "Git can't read this checkout: its index file is damaged".into()
    } else {
        error
    }
}

fn validate_path(root: &Path, path: &str) -> Result<(), String> {
    crate::disk::pump::waits();
    if path.is_empty()
        || path.contains(['\0', '\\'])
        || Path::new(path)
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Changes needs a file path within the checkout".into());
    }
    if Path::new(path)
        .components()
        .any(|part| part.as_os_str() == ".git")
    {
        return Err("Git metadata cannot be staged".into());
    }
    let joined = root.join(path);
    let mut parent = joined.parent();
    while let Some(directory) = parent {
        match dunce::canonicalize(directory) {
            Ok(resolved) if resolved.starts_with(root) => return Ok(()),
            Ok(_) => return Err("The file is outside the checkout".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                parent = directory.parent()
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("The file is outside the checkout".into())
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    crate::disk::pump::waits();
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .no_console_window()
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

impl Reply {
    pub fn snapshot(self) -> Option<Snapshot> {
        match self {
            Self::Read {
                files,
                branches,
                staged,
                revision,
            } => Some(Snapshot {
                files: files.into_iter().map(Into::into).collect(),
                branches,
                staged: staged.into_iter().collect(),
                revision,
            }),
            Self::Staged | Self::Revision { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ThreadFixture;

    fn execute(request: Request) -> Result<Reply, String> {
        super::execute(request, &Watches::default())
    }

    /// The revision a read said stands until the checkout moves, for an
    /// edit and for a commit; a checkout asked about no more is let go.
    #[test]
    fn a_checkouts_revision_moves_with_an_edit_and_a_commit() {
        let root = repo("revision");
        let watches = Watches::default();
        let read = |scope| super::execute(Request::Read { root: root.clone(), scope }, &watches).unwrap().snapshot().unwrap().revision;
        let stands = || match super::execute(Request::Revision { root: root.clone() }, &watches).unwrap() {
            Reply::Revision { revision } => revision,
            other => panic!("{other:?}"),
        };
        // The file watcher rings no bell.
        let until = |lost: &str, look: &dyn Fn() -> bool| {
            let started = Instant::now();
            while !look() {
                assert!(started.elapsed() < Duration::from_secs(60), "{lost}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let settled = || until("the checkout comes to rest", &|| {
            let was = stands();
            std::thread::sleep(Duration::from_millis(200));
            stands() == was
        });
        let first = read(Scope::Uncommitted);
        assert!(first.is_some());
        settled();
        let first = stands();
        assert_eq!(read(Scope::Uncommitted), first, "nothing moved");
        std::fs::write(root.join("a.txt"), "edited\n").unwrap();
        until("the edit is heard", &|| stands() != first);
        settled();
        let edited = stands();
        git(&root, &["commit", "-qam", "from a terminal"]).unwrap();
        assert_ne!(stands(), edited, "a commit");
        settled();
        let committed = stands();
        std::fs::remove_dir_all(&root).unwrap();
        assert_ne!(stands(), committed, "the folder gone");
        let gone = super::execute(Request::Read { root: root.clone(), scope: Scope::Uncommitted }, &watches);
        assert_eq!(gone.err().as_deref(), Some("This folder is gone"));
        assert_eq!(repo("revision"), root);
        assert_ne!(stands(), Some("gone".into()), "and back");

        let clock = ThreadFixture::install(clock::now());
        watches.expire();
        assert_eq!(watches.held.lock().unwrap().len(), 1);
        clock.advance(UNASKED);
        let one = watches.held.lock().unwrap().values().next().cloned().unwrap();
        let looking = one.lock().unwrap();
        watches.expire();
        let all = watches.held.lock().unwrap();
        watches.expire();
        assert_eq!(all.len(), 1, "one being looked at is waited for by nobody, and stays");
        drop((looking, all));
        watches.expire();
        assert!(watches.held.lock().unwrap().is_empty(), "no window shows it");
    }

    fn repo(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("ferrite-changes-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]).unwrap();
        git(&root, &["config", "user.name", "Test"]).unwrap();
        git(&root, &["config", "user.email", "test@example.invalid"]).unwrap();
        std::fs::write(root.join("a.txt"), "first\n").unwrap();
        git(&root, &["add", "."]).unwrap();
        git(&root, &["commit", "-qm", "first"]).unwrap();
        dunce::canonicalize(root).unwrap()
    }

    #[test]
    fn comparison_bases_are_per_call_and_do_not_change_repository_configuration() {
        let root = repo("bases");
        git(&root, &["checkout", "-qb", "feature"]).unwrap();
        std::fs::write(root.join("a.txt"), "second\n").unwrap();
        git(&root, &["commit", "-qam", "second"]).unwrap();
        std::fs::write(root.join("a.txt"), "third\n").unwrap();
        let config = std::fs::read(root.join(".git/config")).unwrap();
        let main = execute(Request::Read {
            root: root.clone(),
            scope: Scope::Against("main".into()),
        })
        .unwrap()
        .snapshot()
        .unwrap();
        let head = execute(Request::Read {
            root: root.clone(),
            scope: Scope::Against("feature".into()),
        })
        .unwrap()
        .snapshot()
        .unwrap();
        assert_eq!(main.files[0].sides.as_ref().unwrap().0, "first\n");
        assert_eq!(head.files[0].sides.as_ref().unwrap().0, "second\n");
        assert_eq!(std::fs::read(root.join(".git/config")).unwrap(), config);
    }

    #[test]
    fn what_cannot_be_read_is_said_plainly() {
        let root = repo("plain");
        let read = |root: &Path| {
            execute(Request::Read { root: root.to_path_buf(), scope: Scope::Uncommitted }).err().unwrap()
        };
        std::fs::create_dir(root.join("inner")).unwrap();
        assert!(read(&root.join("inner")).starts_with("This Thread is in a folder inside a checkout"));
        std::fs::write(root.join(".git/index"), "x").unwrap();
        assert_eq!(read(&root), "Git can't read this checkout: its index file is damaged");
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        assert_eq!(read(&root), "No git repository here");
    }

    #[test]
    fn stage_paths_are_literal_and_cannot_escape_the_checkout() {
        let root = repo("paths");
        for name in ["[literal].txt", "-option", "other.txt"] {
            std::fs::write(root.join(name), "new").unwrap();
        }
        for path in ["../outside", "/outside", ":(glob)*", ".git/config"] {
            let outcome = execute(Request::SetStaged {
                root: root.clone(),
                path: path.into(),
                staged: true,
            });
            assert!(outcome.is_err(), "{path}");
        }
        execute(Request::SetStaged {
            root: root.clone(),
            path: "[literal].txt".into(),
            staged: true,
        })
        .unwrap();
        assert_eq!(staged(root), HashSet::from(["[literal].txt".into()]));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_with_a_newline_stages_literally() {
        let root = repo("newline");
        std::fs::write(root.join("line\nbreak.txt"), "new").unwrap();
        execute(Request::SetStaged {
            root: root.clone(),
            path: "line\nbreak.txt".into(),
            staged: true,
        })
        .unwrap();
        assert_eq!(staged(root), HashSet::from(["line\nbreak.txt".into()]));
    }

    fn staged(root: PathBuf) -> HashSet<String> {
        execute(Request::Read {
            root,
            scope: Scope::Uncommitted,
        })
        .unwrap()
        .snapshot()
        .unwrap()
        .staged
    }
}

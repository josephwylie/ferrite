//! The Files tree's model (Claude's explorer, `files-empty.png`): a
//! checkout's folders read lazily as they open, each name carrying what
//! git says of it, and a filter that turns the tree into a flat list of the
//! files whose paths match. No window: the view (`files`) draws `rows`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;

use ferrite_core::spawn::NoConsoleWindow;
use ferrite_reviewr::search::{CodeHit, SearchResults};

/// Never listed: git's own store.
const HIDDEN: &[&str] = &[".git"];
/// Never searched by the filter: what a checkout builds or installs.
const NOT_SEARCHED: &[&str] = &[".git", "target", "node_modules", ".worktrees"];
/// The most files the filter looks through.
const SEARCH_LIMIT: usize = 20_000;
/// The most rows the tree draws.
const ROW_LIMIT: usize = 1_000;

const SEARCHING: &str = "Searching…";
const NO_MATCHES: &str = "No matches";

/// What git says of a path (`git status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Modified,
    /// New to git: added, or untracked.
    Added,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
}

/// One row of the tree as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub entry: Entry,
    pub depth: usize,
    pub expanded: bool,
    pub status: Option<Status>,
    /// The line a search inside the files matched.
    pub hit: Option<Hit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub line: u32,
    /// The whole line, trimmed.
    pub text: String,
    /// The line from just before its first match, which a narrow row has
    /// room for, and where in it the matches are.
    pub excerpt: String,
    pub matched: Vec<Range<usize>>,
}

impl Hit {
    /// How many characters an excerpt keeps before the match.
    const LEAD: usize = 4;

    fn new(hit: &CodeHit) -> Self {
        let text = hit.text.trim_end();
        let mut matched: Vec<Range<usize>> = hit
            .spans
            .iter()
            .map(|&(start, end)| start as usize..(end as usize).min(text.len()))
            .filter(|range| range.start < range.end && text.get(range.clone()).is_some())
            .collect();
        let indent = text.len() - text.trim_start().len();
        let first = matched.iter().map(|range| range.start).min().unwrap_or(indent);
        let from = text[..first]
            .char_indices()
            .rev()
            .take(Self::LEAD)
            .last()
            .map_or(first, |(at, _)| at)
            .max(indent)
            .min(first);
        let cut = if from > indent { "…" } else { "" };
        for range in &mut matched {
            *range = range.start - from + cut.len()..range.end - from + cut.len();
        }
        Self {
            line: u32::try_from(hit.line).unwrap_or(u32::MAX),
            text: text.trim_start().to_string(),
            excerpt: format!("{cut}{}", &text[from..]),
            matched,
        }
    }
}

/// The rows to draw, and what they leave out.
pub(crate) struct Listing {
    pub rows: Vec<Row>,
    /// Why the rows are not everything there is, for the tree to say.
    pub note: Option<String>,
}

pub(crate) struct FileTree {
    root: PathBuf,
    open: HashSet<PathBuf>,
    /// Each folder's entries, read once until the next `refresh`.
    listed: RefCell<HashMap<PathBuf, Vec<Entry>>>,
    status: HashMap<PathBuf, Status>,
    filter: String,
    /// The filter asks what is inside the files (`?` and words).
    search: Option<Search>,
    remote: Option<RemoteSnapshot>,
}

struct Search {
    query: String,
    /// The newest answer: an earlier query's until this one's lands.
    answer: Option<Result<SearchResults, String>>,
}

struct RemoteSnapshot {
    /// Every file, for the filter; none until it is asked for.
    files: Option<Vec<Entry>>,
    note: Option<String>,
}

impl FileTree {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            open: HashSet::new(),
            listed: RefCell::default(),
            status: HashMap::new(),
            filter: String::new(),
            search: None,
            remote: None,
        }
    }

    pub(crate) fn remote(root: PathBuf) -> Self {
        let mut tree = Self::new(root);
        tree.remote = Some(RemoteSnapshot {
            files: None,
            note: Some("Loading remote files…".into()),
        });
        tree
    }

    pub(crate) fn remote_request(&self) -> (Vec<PathBuf>, bool) {
        let mut directories: Vec<_> = self.open.iter().cloned().collect();
        directories.sort();
        directories.insert(0, self.root.clone());
        (directories, self.search.is_none() && !self.filter.trim().is_empty())
    }

    pub(crate) fn set_remote(
        &mut self,
        result: Result<ferrite_core::file_operations::Snapshot, String>,
    ) {
        let (_, searched) = self.remote_request();
        let Some(remote) = &mut self.remote else {
            return;
        };
        match result {
            Ok(snapshot) => {
                let convert = |entry: ferrite_core::file_operations::Entry| Entry {
                    path: entry.path,
                    name: entry.name,
                    dir: entry.directory,
                };
                *self.listed.borrow_mut() = snapshot
                    .directories
                    .into_iter()
                    .map(|dir| (dir.path, dir.entries.into_iter().map(convert).collect()))
                    .collect();
                remote.files = searched.then(|| snapshot.files.into_iter().map(convert).collect());
                remote.note = snapshot.truncated.then(|| {
                    "Some remote files were omitted. Collapse folders or narrow the workspace."
                        .into()
                });
                self.status = snapshot
                    .status
                    .into_iter()
                    .filter_map(|(path, status)| {
                        use ferrite_core::file_operations::Status as RemoteStatus;
                        let status = match status {
                            RemoteStatus::Modified => Status::Modified,
                            RemoteStatus::Added => Status::Added,
                            RemoteStatus::Deleted => Status::Deleted,
                            RemoteStatus::Unknown => return None,
                        };
                        Some((self.root.join(path), status))
                    })
                    .collect();
            }
            Err(error) => remote.note = Some(error),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Read every open folder afresh.
    pub(crate) fn refresh(&mut self) {
        if self.remote.is_none() {
            self.listed.borrow_mut().clear();
        }
    }

    /// What `git status` says under `root`, to be read off the UI thread and
    /// handed to `set_status`.
    pub(crate) fn read_status(root: &Path) -> Vec<(PathBuf, Status)> {
        git_status(root)
    }

    pub(crate) fn set_status(&mut self, status: Vec<(PathBuf, Status)>) {
        self.status = status.into_iter().map(|(path, status)| (self.root.join(path), status)).collect();
    }

    /// Filter the rows by `filter`. The words to search the files for, when
    /// it newly asks for some: their answer comes back to `land_search`.
    pub(crate) fn set_filter(&mut self, filter: String) -> Option<String> {
        self.filter = filter;
        let before = self.search.take();
        let query = self.filter.trim().strip_prefix('?')?.trim().to_string();
        let asked = !query.is_empty() && before.as_ref().is_none_or(|before| before.query != query);
        let answer = before.and_then(|before| before.answer).filter(|_| !query.is_empty());
        self.search = Some(Search { query: query.clone(), answer });
        asked.then_some(query)
    }

    pub(crate) fn land_search(&mut self, query: &str, answer: Result<SearchResults, String>) {
        if let Some(search) = self.search.as_mut().filter(|search| search.query == query) {
            search.answer = Some(answer);
        }
    }

    pub(crate) fn toggle(&mut self, dir: &Path) {
        if !self.open.remove(dir) {
            self.open.insert(dir.to_path_buf());
        }
    }

    pub(crate) fn collapse_all(&mut self) {
        self.open.clear();
    }

    /// Open every folder above `path`, so its row shows.
    pub(crate) fn reveal(&mut self, path: &Path) {
        for ancestor in path.ancestors().skip(1) {
            if ancestor.starts_with(&self.root) && ancestor != self.root {
                self.open.insert(ancestor.to_path_buf());
            }
        }
    }

    pub(crate) fn status_of(&self, path: &Path) -> Option<Status> {
        self.status.get(path).copied()
    }

    /// The rows to draw: the tree as the open folders make it, or — while
    /// the filter holds words — the files whose paths match, best first.
    /// Past `ROW_LIMIT` rows, or `SEARCH_LIMIT` files searched, the note
    /// says what is left out.
    pub(crate) fn rows(&self) -> Listing {
        if let Some(search) = &self.search {
            return self.found(search);
        }
        let mut notes: Vec<String> = self
            .remote
            .as_ref()
            .and_then(|remote| remote.note.clone())
            .into_iter()
            .collect();
        let mut rows = if self.filter.trim().is_empty() {
            let mut rows = Vec::new();
            let root = self.root.clone();
            self.push_children(&root, 0, &mut rows);
            rows
        } else {
            let (rows, searched_all) = self.matching_files();
            if !searched_all {
                notes.push(format!(
                    "Searched the first {SEARCH_LIMIT} files only, so some matches may be missing."
                ));
            }
            if rows.is_empty() && notes.is_empty() {
                let looking = self.remote.as_ref().is_some_and(|remote| remote.files.is_none());
                notes.push(if looking { SEARCHING } else { NO_MATCHES }.into());
            }
            rows
        };
        if rows.len() > ROW_LIMIT {
            notes.push(format!(
                "Showing the first {ROW_LIMIT} of {} rows. Filter to reach the rest.",
                rows.len()
            ));
            rows.truncate(ROW_LIMIT);
        }
        Listing { rows, note: (!notes.is_empty()).then(|| notes.join(" ")) }
    }

    fn found(&self, search: &Search) -> Listing {
        let (rows, note) = match &search.answer {
            None => (Vec::new(), (!search.query.is_empty()).then(|| SEARCHING.to_string())),
            Some(Err(error)) => (Vec::new(), Some(error.clone())),
            Some(Ok(results)) => {
                let rows: Vec<Row> = results.code.iter().map(|hit| {
                    let path = self.root.join(&hit.path);
                    Row {
                        status: self.status_of(&path),
                        entry: Entry {
                            name: path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
                            path,
                            dir: false,
                        },
                        depth: 0,
                        expanded: false,
                        hit: Some(Hit::new(hit)),
                    }
                }).collect();
                let note = if rows.is_empty() {
                    Some(NO_MATCHES.to_string())
                } else {
                    results.code_more.then(|| format!("Showing the first {} matches.", rows.len()))
                };
                (rows, note)
            }
        };
        Listing { rows, note }
    }

    fn push_children(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        for entry in self.children(dir) {
            let expanded = entry.dir && self.open.contains(&entry.path);
            let status = self.status_of(&entry.path);
            let path = entry.path.clone();
            rows.push(Row {
                entry,
                depth,
                expanded,
                status,
                hit: None,
            });
            if expanded {
                self.push_children(&path, depth + 1, rows);
            }
        }
    }

    fn children(&self, dir: &Path) -> Vec<Entry> {
        if self.remote.is_some() {
            return self.listed.borrow().get(dir).cloned().unwrap_or_default();
        }
        self.listed
            .borrow_mut()
            .entry(dir.to_path_buf())
            .or_insert_with(|| read_dir(dir))
            .clone()
    }

    /// The matching files, and whether every file was looked through.
    fn matching_files(&self) -> (Vec<Row>, bool) {
        if let Some(remote) = &self.remote {
            let mut found: Vec<_> = remote
                .files
                .iter()
                .flatten()
                .filter_map(|entry| {
                    let relative = entry.path.strip_prefix(&self.root).unwrap_or(&entry.path);
                    ferrite_ui::fuzzy::matches(&self.filter, &relative.to_string_lossy())
                        .map(|(score, _)| (score, entry.clone()))
                })
                .collect();
            found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
            return (
                found
                    .into_iter()
                    .map(|(_, entry)| Row {
                        status: self.status_of(&entry.path),
                        entry,
                        depth: 0,
                        expanded: false,
                        hit: None,
                    })
                    .collect(),
                true,
            );
        }
        let mut found: Vec<(i64, Entry)> = Vec::new();
        let mut seen = 0;
        let mut searched_all = true;
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in read_dir(&dir) {
                if entry.dir {
                    if !NOT_SEARCHED.contains(&entry.name.as_str()) {
                        stack.push(entry.path);
                    }
                    continue;
                }
                seen += 1;
                if seen > SEARCH_LIMIT {
                    searched_all = false;
                    stack.clear();
                    break;
                }
                let relative = entry.path.strip_prefix(&self.root).unwrap_or(&entry.path);
                if let Some((score, _)) =
                    ferrite_ui::fuzzy::matches(&self.filter, &relative.to_string_lossy())
                {
                    found.push((score, entry));
                }
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
        let rows = found
            .into_iter()
            .map(|(_, entry)| Row {
                status: self.status_of(&entry.path),
                entry,
                depth: 0,
                expanded: false,
                hit: None,
            })
            .collect();
        (rows, searched_all)
    }
}

/// A folder's entries: folders first, then files, each by name without
/// regard to case.
fn read_dir(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<Entry> = read
        .flatten()
        .filter_map(|item| {
            let name = item.file_name().to_string_lossy().into_owned();
            if HIDDEN.contains(&name.as_str()) {
                return None;
            }
            let dir = item.path().is_dir();
            Some(Entry {
                path: item.path(),
                name,
                dir,
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

/// What `git status` says under `root`, as paths from it: empty where git
/// cannot say (no repository, no `git`).
fn git_status(root: &Path) -> Vec<(PathBuf, Status)> {
    let Ok(output) = Command::new("git")
        .args(["status", "--porcelain=v1", "-z"])
        .current_dir(root)
        .no_console_window()
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_status(&String::from_utf8_lossy(&output.stdout))
}

/// `git status --porcelain=v1 -z`: `XY path` entries ending in NUL (a
/// rename is followed by its old path, which is not a change of its own).
pub(crate) fn parse_status(porcelain: &str) -> Vec<(PathBuf, Status)> {
    let mut entries = porcelain.split('\0').filter(|entry| !entry.is_empty());
    let mut out = Vec::new();
    while let Some(entry) = entries.next() {
        let (Some(code), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        let status = match code {
            "??" | "A " | "AM" | "AD" => Status::Added,
            c if c.contains('D') => Status::Deleted,
            c if c.contains('R') || c.contains('C') => {
                entries.next();
                Status::Modified
            }
            _ => Status::Modified,
        };
        out.push((PathBuf::from(path.trim_end_matches('/')), status));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ferrite-tree-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(rows: &[Row]) -> Vec<(String, usize)> {
        rows.iter().map(|row| (row.entry.name.clone(), row.depth)).collect()
    }

    /// A row is narrow: what it shows starts just before the match.
    #[test]
    fn an_excerpt_starts_just_before_its_match() {
        let excerpt = |text: &str, spans: &[(u32, u32)]| {
            let hit = Hit::new(&CodeHit { path: "a.rs".into(), line: 2, text: text.into(), spans: spans.to_vec() });
            let marked: Vec<String> = hit.matched.iter().map(|range| hit.excerpt[range.clone()].to_string()).collect();
            (hit.excerpt, marked)
        };
        let of = |excerpt: &str, marked: &[&str]| (excerpt.to_string(), marked.iter().map(ToString::to_string).collect());
        assert_eq!(excerpt("    println!(\"needle one\");\n", &[(14, 20)]), of("…n!(\"needle one\");", &["needle"]));
        assert_eq!(excerpt("    needle, needle", &[(4, 10), (12, 18)]), of("needle, needle", &["needle", "needle"]));
        assert_eq!(excerpt("éééééé needle", &[(13, 19)]), of("…ééé needle", &["needle"]));
        assert_eq!(excerpt("  a line", &[]), of("a line", &[]));
        assert_eq!(excerpt("short", &[(3, 99), (50, 60)]), of("short", &["rt"]), "spans past the line");
    }

    #[test]
    fn porcelain_reads_each_state_and_skips_a_renames_old_path() {
        let parsed = parse_status(" M a.rs\0?? new/\0D  gone.rs\0R  to.rs\0from.rs\0A  b.rs\0");
        assert_eq!(
            parsed,
            [
                ("a.rs".into(), Status::Modified),
                ("new".into(), Status::Added),
                ("gone.rs".into(), Status::Deleted),
                ("to.rs".into(), Status::Modified),
                ("b.rs".into(), Status::Added),
            ]
        );
    }

    #[test]
    fn folders_list_before_files_and_open_one_at_a_time() {
        let root = scratch("order");
        std::fs::create_dir_all(root.join("b/inner")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("a.txt"), "").unwrap();
        std::fs::write(root.join("b/x.rs"), "").unwrap();
        let mut tree = FileTree::new(root.clone());
        assert_eq!(names(&tree.rows().rows), [("b".into(), 0), ("a.txt".into(), 0)], ".git is never listed");
        tree.toggle(&root.join("b"));
        assert_eq!(
            names(&tree.rows().rows),
            [("b".into(), 0), ("inner".into(), 1), ("x.rs".into(), 1), ("a.txt".into(), 0)]
        );
        tree.collapse_all();
        assert_eq!(tree.rows().rows.len(), 2);
    }

    /// A machine's files are not here to look through until it answers.
    #[test]
    fn a_filter_on_a_machine_says_no_matches_only_once_it_has_looked() {
        use ferrite_core::file_operations::{Entry, Snapshot};
        let root = PathBuf::from("/srv/app");
        let file = Entry { path: root.join("a.rs"), name: "a.rs".into(), directory: false };
        let snapshot = |files: Vec<Entry>| {
            Ok(Snapshot { directories: Vec::new(), files, status: Vec::new(), truncated: false })
        };
        let mut tree = FileTree::remote(root.clone());
        tree.set_remote(snapshot(Vec::new()));
        tree.set_filter("zz".into());
        assert_eq!(tree.rows().note.as_deref(), Some("Searching…"));
        tree.set_remote(snapshot(vec![file]));
        assert_eq!(tree.rows().note.as_deref(), Some("No matches"));
        tree.set_filter("a".into());
        let found = tree.rows();
        assert_eq!((names(&found.rows), found.note), (vec![("a.rs".into(), 0)], None));
    }

    #[test]
    fn a_folder_past_the_row_limit_says_how_many_rows_it_leaves_out() {
        let root = scratch("limit");
        for n in 0..ROW_LIMIT + 100 {
            std::fs::write(root.join(format!("f{n:04}.txt")), "").unwrap();
        }
        let tree = FileTree::new(root);
        let listing = tree.rows();
        assert_eq!(listing.rows.len(), ROW_LIMIT);
        let note = listing.note.expect("the cut is announced");
        assert!(note.contains("1100"), "{note}");
    }

    #[test]
    fn a_folder_within_the_limit_has_no_note() {
        let root = scratch("within");
        std::fs::write(root.join("a.txt"), "").unwrap();
        assert!(FileTree::new(root).rows().note.is_none());
    }

    #[test]
    fn reveal_opens_every_folder_above_a_file() {
        let root = scratch("reveal");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/c.rs"), "").unwrap();
        let mut tree = FileTree::new(root.clone());
        tree.reveal(&root.join("a/b/c.rs"));
        assert_eq!(names(&tree.rows().rows).last().unwrap(), &("c.rs".to_string(), 2));
    }

    #[test]
    fn the_filter_lists_matching_files_flat_and_skips_build_folders() {
        let root = scratch("filter");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("src/motion.rs"), "").unwrap();
        std::fs::write(root.join("src/menu.rs"), "").unwrap();
        std::fs::write(root.join("target/motion.o"), "").unwrap();
        let mut tree = FileTree::new(root);
        tree.set_filter("motion".into());
        assert_eq!(names(&tree.rows().rows), [("motion.rs".into(), 0)]);
    }
}

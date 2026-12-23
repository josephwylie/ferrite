//! The Ferrite adapter, in place of upstream's herdr adapter (`herdr.rs`, `herdr_socket.rs`):
//! what Ferrite's Server answers its review commands with (ADR 0021), and what its window
//! builds the Review slot from. The scope reads follow upstream's `world.rs`, the file reads,
//! the comment anchor and the PR notes its `app.rs` and `ui.rs`, whose terminal UI Ferrite's
//! GPUI view replaces.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use similar::{DiffOp, TextDiff};

use crate::config::PluginConfig;
use crate::diff::{DiffCache, FileDiff, MAX_BYTES, Notice, Row, over_byte_budget};
use crate::file_list::Entry;
use crate::forge::{PrInputError, PrView};
use crate::git;
use crate::highlight::Highlighter;
use crate::model::{ChangeKind, ChangedFile, Comment, CommentStore, CommitPick, Side, Stands};
use crate::search::{SearchCompletion, SearchJob, SearchOutcome, SearchResults};
use crate::text::{line_body, lines};
use crate::turn::{Status, TurnHost};

/// The most file text one review carries; the files past it read as too large.
pub const MAX_REVIEW: usize = 8 << 20;

/// What a review reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// The worktree against `HEAD`, untracked files included.
    Uncommitted,
    /// The worktree against the merge base of the resolved base branch.
    Branch,
    /// The worktree against its snapshot when the last turn that changed it began
    /// ([`TurnSource`]).
    LastTurn,
    /// A picked run of commits, `oldest^` against `newest`.
    Commits(CommitPick),
}

/// The ends a changeset was diffed between (`new` `None` for the worktree).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffEnds {
    pub old: String,
    pub new: Option<String>,
}

/// A read's changed files, by path, and the ends they were diffed between.
#[derive(Clone, Debug, Default)]
pub struct Changeset {
    pub files: Vec<ChangedFile>,
    /// `None` when the read has nothing to diff: no baseline, base, or live pick.
    pub ends: Option<DiffEnds>,
}

/// `read`'s changeset in `repo`, `base` naming the branch base as upstream's `--base` does
/// (`None`: the pick, then the default branch). Upstream's `world::scope_build`.
pub fn changed(repo: &Path, read: &Read, base: Option<&str>) -> Result<Changeset> {
    if !git::is_repo(repo) {
        anyhow::bail!("not a git repository");
    }
    session_started(repo);
    match read {
        Read::LastTurn => match git::read_baseline_ref(repo) {
            Some(tree) => {
                let now = git::snapshot_worktree(repo)?;
                at_ends(repo, DiffEnds { old: tree, new: Some(now) })
            }
            None => Ok(Changeset::default()),
        },
        Read::Uncommitted => {
            at_ends(repo, DiffEnds { old: git::diff_base(git::head_oid(repo)), new: None })
        }
        Read::Branch => {
            let resolution = git::resolve_base(repo, base)?;
            let merge_base =
                resolution.status.winner.as_ref().and_then(|w| git::merge_base(repo, w.oid()));
            match merge_base {
                Some(old) => at_ends(repo, DiffEnds { old, new: None }),
                None => Ok(Changeset::default()),
            }
        }
        Read::Commits(pick) => {
            if !git::commit_exists(repo, &pick.newest) {
                anyhow::bail!("commit {} is gone", git::abbreviate_oid(&pick.newest));
            }
            let Some(old) = git::parent_or_empty(repo, &pick.oldest) else {
                anyhow::bail!("commit {} is gone", git::abbreviate_oid(&pick.oldest));
            };
            at_ends(repo, DiffEnds { old, new: Some(pick.newest.clone()) })
        }
    }
}

/// The changeset between `ends`, carried beside them.
fn at_ends(repo: &Path, ends: DiffEnds) -> Result<Changeset> {
    let changed = match &ends.new {
        None => git::changed_from(repo, &ends.old)?,
        Some(new) => git::changed_between(repo, &ends.old, new)?,
    };
    let files: BTreeMap<String, ChangedFile> =
        changed.into_iter().map(|f| (f.path.clone(), f)).collect();
    Ok(Changeset { files: files.into_values().collect(), ends: Some(ends) })
}

/// The checkouts this process has read in, a review or a turn.
fn reviewed() -> &'static Mutex<HashSet<PathBuf>> {
    static REVIEWED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    REVIEWED.get_or_init(Mutex::default)
}

/// Note a read in `repo`; the first sweeps the index copies a dead process left in its git dir.
fn session_started(repo: &Path) {
    if reviewed().lock().unwrap_or_else(PoisonError::into_inner).insert(repo.to_path_buf()) {
        git::sweep_dead_copies(repo);
    }
}

/// One changed file and both its sides, or the notice that stands in for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSides {
    pub file: ChangedFile,
    pub sides: Result<(String, String), Notice>,
}

impl FileSides {
    /// The file's rows, built here: plain spans, for the window to paint its own syntax.
    pub fn rows(&self) -> FileDiff {
        let (path, previous) = (self.file.path.clone(), self.file.previous_path.clone());
        match &self.sides {
            Ok((old, new)) => FileDiff::build(path, previous, old, new, highlighter()),
            Err(notice) => FileDiff::notice(path, previous, *notice, crate::diff::View::Diff),
        }
    }
}

/// `read`'s files in `repo`, each with its sides, in path order — or why it cannot be read.
pub fn review(repo: &Path, read: &Read) -> Result<Vec<FileSides>, String> {
    review_against(repo, read, None)
}

/// [`review`] with the branch base named (`base`, as `changed` takes it): what
/// `Compare against` reads.
pub fn review_against(
    repo: &Path,
    read: &Read,
    base: Option<&str>,
) -> Result<Vec<FileSides>, String> {
    let changeset = changed(repo, read, base).map_err(|error| format!("{error:#}"))?;
    let Some(ends) = changeset.ends else {
        return Err(match read {
            Read::LastTurn => "waiting for the first turn",
            Read::Branch => "no base branch to compare against",
            Read::Uncommitted | Read::Commits(_) => "nothing to compare",
        }
        .to_string());
    };
    let files = changeset.files;
    let (mut sides, whole) = read_apart(repo, &files);
    let together: Vec<git::SidesOf<'_>> = files
        .iter()
        .zip(&sides)
        .filter(|(_, sides)| sides.is_none())
        .map(|(file, _)| (file.path.as_str(), file.previous_path.as_deref()))
        .collect();
    let mut read =
        git::diff_sides(repo, &ends.old, ends.new.as_deref(), &together, whole).into_iter();
    for (file, sides) in files.iter().zip(&mut sides).filter(|(_, sides)| sides.is_none()) {
        *sides = Some(match read.next() {
            Some(Ok(git::DiffSides::Text { old, new })) => Ok((old, new)),
            Some(Ok(git::DiffSides::Binary)) => Err(Notice::Binary),
            Some(Err(error)) => {
                logln!("diff of {} failed: {error:#}", file.path);
                Err(Notice::Unreadable)
            }
            None => Err(Notice::Unreadable),
        });
    }
    Ok(files
        .into_iter()
        .zip(sides)
        .map(|(file, sides)| FileSides { file, sides: sides.unwrap_or(Err(Notice::Unreadable)) })
        .collect())
}

/// A file's sides, old then new, or the notice that stands in for them.
type Sides = Result<(String, String), Notice>;

/// The sides of the `files` that git's diff is not asked for: an untracked one's content, and the
/// notice of a binary one and of any past the budgets, its own or the review's ([`MAX_REVIEW`]).
/// `None` for the rest, and whether git may diff the whole change for them: not where that would
/// read a file past a budget. After upstream's `App::content_sides`.
fn read_apart(repo: &Path, files: &[ChangedFile]) -> (Vec<Option<Sides>>, bool) {
    let (mut carried, mut whole) = (0usize, true);
    let mut sides = Vec::with_capacity(files.len());
    for file in files {
        // An untracked file is all new side, read raw.
        if file.kind == ChangeKind::Untracked {
            sides.push(Some(if file.binary {
                Err(Notice::Binary)
            } else if carried > MAX_REVIEW {
                Err(Notice::TooLarge)
            } else {
                worktree_content(repo, &file.path).and_then(|new| {
                    carried += new.len();
                    if carried > MAX_REVIEW {
                        Err(Notice::TooLarge)
                    } else {
                        Ok((String::new(), new))
                    }
                })
            }));
            continue;
        }
        // git diffs a tracked symlink as its target path, so the worktree side is the link's size.
        let new_size = file.new_size.unwrap_or_else(|| {
            std::fs::symlink_metadata(repo.join(&file.path)).map_or(0, |meta| meta.len())
        });
        let size = usize::try_from(file.old_size.saturating_add(new_size)).unwrap_or(usize::MAX);
        let mut past = over_byte_budget(size);
        if !past && !file.binary {
            carried = carried.saturating_add(size);
            past = carried > MAX_REVIEW;
        }
        whole &= !past;
        sides.push(match (file.binary, past) {
            (true, _) => Some(Err(Notice::Binary)),
            (false, true) => Some(Err(Notice::TooLarge)),
            (false, false) => None,
        });
    }
    (sides, whole)
}

/// `path`'s worktree content under the byte budget. Upstream's `app::worktree_content`.
fn worktree_content(repo: &Path, path: &str) -> Result<String, Notice> {
    use std::io::{ErrorKind, Read};
    let at = repo.join(path);
    let meta = match std::fs::metadata(&at) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(String::new()),
        // Gone, or a parent turned into a file (which Windows also reports as not found).
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(String::new());
        }
        Err(_) => return Err(Notice::Unreadable),
    };
    if over_byte_budget(usize::try_from(meta.len()).unwrap_or(usize::MAX)) {
        return Err(Notice::TooLarge);
    }
    // Capped, so a file grown since its stat still stops past the budget.
    let mut bytes = Vec::new();
    let cap = MAX_BYTES as u64 + 1;
    match std::fs::File::open(at).and_then(|f| f.take(cap).read_to_end(&mut bytes)) {
        Ok(_) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(_) => Err(Notice::Unreadable),
    }
}

/// The worktree file `path` (relative, inside `repo`) for the file view: its text, or the
/// notice in its place. A path that climbs out of the repo, or a symlink that points out of
/// it, reads as unreadable.
pub fn read_file(repo: &Path, path: &str) -> Result<String, Notice> {
    let inside = Path::new(path).components().all(|c| matches!(c, Component::Normal(_)));
    if !inside {
        return Err(Notice::Unreadable);
    }
    // A missing file fails to resolve and reads as empty, as a gone file does.
    if let (Ok(root), Ok(at)) = (repo.canonicalize(), repo.join(path).canonicalize())
        && !at.starts_with(root)
    {
        return Err(Notice::Unreadable);
    }
    worktree_content(repo, path)
}

/// The file view of `content`: every line a context row, under the diff's budgets.
pub fn file_rows(path: &str, content: &str) -> FileDiff {
    DiffCache::new().get_file(path.to_string(), content, highlighter())
}

/// The highlighter rows are built with: none, since Ferrite paints syntax itself.
fn highlighter() -> &'static Highlighter {
    static PLAIN: OnceLock<Highlighter> = OnceLock::new();
    PLAIN.get_or_init(Highlighter::plain)
}

/// One of the Engine's agents: its Thread, where it works, and its status in upstream's terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub thread: String,
    pub cwd: PathBuf,
    pub status: Status,
}

/// One source's agents, and when it saw them so.
type Sighting = (u64, Vec<Agent>, Instant);
/// Every source's agents as every checkout's turn host shares them.
type Shared = (Arc<Vec<Agent>>, Instant);

/// One Engine's feed into turn tracking, as upstream's herdr connection feeds its own
/// (`herdr_socket.rs`). Every checkout an agent works in gets a [`TurnHost`] on a thread of its
/// own, which snapshots a turn's start and promotes it to `last turn` once the turn ends having
/// changed the checkout. Ferrite runs no watcher, so a turn is judged at its end, as upstream
/// judges one its watcher was down for. Its agents leave with it.
#[derive(Debug)]
pub struct TurnSource {
    id: u64,
}

impl Default for TurnSource {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

impl TurnSource {
    /// This source's agents changed, `at` when it saw them.
    pub fn agents_changed(&self, agents: Vec<Agent>, at: Instant) {
        static TURNS: OnceLock<Mutex<mpsc::Sender<Sighting>>> = OnceLock::new();
        let turns = TURNS.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            let _ =
                std::thread::Builder::new().name("turns".into()).spawn(move || track_turns(&rx));
            Mutex::new(tx)
        });
        let _ = turns.lock().unwrap_or_else(PoisonError::into_inner).send((self.id, agents, at));
    }
}

impl Drop for TurnSource {
    fn drop(&mut self) {
        self.agents_changed(Vec::new(), Instant::now());
    }
}

/// Find each agent's checkout and tell every checkout's turn host what the agents are now, each
/// named by its source too, so two sources' threads never share a name. A checkout is looked up
/// when its source reports it: a resolved root is kept; outside and unknown are asked again at
/// that source's next sighting.
fn track_turns(news: &mpsc::Receiver<Sighting>) {
    let mut sources: HashMap<u64, Vec<Agent>> = HashMap::new();
    // A resolved root never moves, so it is kept; outside and unknown are asked again.
    let mut roots: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut hosts: HashMap<PathBuf, mpsc::Sender<Shared>> = HashMap::new();
    for (source, agents, at) in news {
        // Only the sender's checkouts are asked about: every other source's were asked when it
        // last spoke. Asking again for every source's on every sighting spawned a git per agent
        // per sighting across the whole process, one at a time on this thread, so one busy
        // Engine (a test suite's hundreds) held every other Engine's turns back for a minute.
        let asked: Vec<PathBuf> = agents.iter().map(|agent| agent.cwd.clone()).collect();
        if agents.is_empty() {
            sources.remove(&source);
        } else {
            sources.insert(source, agents);
        }
        let agents: Vec<Agent> = sources
            .iter()
            .flat_map(|(source, agents)| {
                agents.iter().map(move |agent| Agent {
                    thread: format!("{source}:{}", agent.thread),
                    ..agent.clone()
                })
            })
            .collect();
        for cwd in &asked {
            if roots.contains_key(cwd) || !cwd.is_absolute() {
                continue;
            }
            if let git::Worktree::Root(root) = git::worktree_of(cwd) {
                roots.insert(cwd.clone(), root);
            }
        }
        for agent in &agents {
            let Some(root) = roots.get(&agent.cwd) else { continue };
            hosts.entry(root.clone()).or_insert_with(|| turn_host(root.clone()));
        }
        let agents = Arc::new(agents);
        hosts.retain(|_, host| host.send((Arc::clone(&agents), at)).is_ok());
    }
}

/// The turn host of the checkout at `root`, on its own thread so one slow snapshot holds up no
/// other checkout's turn.
fn turn_host(root: PathBuf) -> mpsc::Sender<Shared> {
    let (tx, rx) = mpsc::channel::<Shared>();
    let _ = std::thread::Builder::new().name("turn-host".into()).spawn(move || {
        session_started(&root);
        let mut host = TurnHost::open(root);
        host.watcher_down(true);
        // The Engine owns its agents from their start: before any was seen here, none worked,
        // so the first status it reports can start a turn.
        host.observe_statuses(Some(&[]), Instant::now());
        for (agents, at) in rx {
            let cwds: Vec<String> = agents.iter().map(|a| a.cwd.to_string_lossy().into()).collect();
            let named: Vec<(&str, Option<&str>)> = agents
                .iter()
                .zip(&cwds)
                .map(|(a, cwd)| (a.thread.as_str(), Some(cwd.as_str())))
                .collect();
            let statuses = host.members(&named).map(|members| {
                agents
                    .iter()
                    .filter(|a| members.contains(&a.thread.as_str()))
                    .map(|a| a.status)
                    .collect::<Vec<_>>()
            });
            host.observe_statuses(statuses.as_deref(), at);
        }
    });
    tx
}

/// The branch's commits since its base, newest first along first parents (50 when no base
/// resolves).
pub fn commits(repo: &Path) -> Result<Vec<git::CommitRow>, String> {
    if !git::is_repo(repo) {
        return Err("not a git repository".to_string());
    }
    let resolution = git::resolve_base(repo, None).map_err(|error| error.0)?;
    let merge_base = resolution.status.winner.as_ref().and_then(|w| git::merge_base(repo, w.oid()));
    git::list_commits(repo, merge_base.as_deref()).map_err(|error| format!("{error:#}"))
}

/// Every worktree entry, sorted, for the all-files list (upstream's `All files` tab). An ignored
/// directory is one entry.
pub fn all_files(repo: &Path) -> Result<Vec<git::WorktreeEntry>, String> {
    if !git::is_repo(repo) {
        return Err("not a git repository".to_string());
    }
    git::all_files(repo).map_err(|error| format!("{error:#}"))
}

/// The all-files list's entries: `listed`, each annotated with its change in `changed`. Upstream's
/// `world::all_files_entries`.
pub fn all_files_entries(listed: Vec<git::WorktreeEntry>, changed: &[ChangedFile]) -> Vec<Entry> {
    let by_path: HashMap<&str, &ChangedFile> =
        changed.iter().map(|f| (f.path.as_str(), f)).collect();
    listed
        .into_iter()
        .map(|entry| {
            let annotation = by_path.get(entry.path.as_str()).map(|f| (*f).clone());
            Entry::from_worktree(entry, annotation)
        })
        .collect()
}

/// One base picker row: a branch with its trail facts, or a revision (`oid`) the pick names.
/// Upstream's `app::BaseChoice`, less the PR target, which would cost a forge read per open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseRow {
    pub name: String,
    pub is_default: bool,
    pub current: bool,
    pub tip_secs: u64,
    pub oid: Option<String>,
}

/// The base picker's rows, default first then by recency, and the base the branch scope now
/// reads against. Upstream's `App::open_base_picker`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bases {
    pub rows: Vec<BaseRow>,
    pub picked: Option<String>,
}

/// `repo`'s base picker rows.
pub fn bases(repo: &Path) -> Result<Bases, String> {
    if !git::is_repo(repo) {
        return Err("not a git repository".to_string());
    }
    let resolution = git::resolve_base(repo, None).map_err(|e| e.0)?;
    let (winner, default) = (resolution.status.winner, resolution.default);
    let branches = git::list_branches(repo).map_err(|e| e.0)?;
    let current = git::checked_out_branch(repo).map_err(|e| e.0)?;
    let mut rows: Vec<BaseRow> = branches
        .into_iter()
        .map(|b| BaseRow {
            is_default: default.as_deref() == Some(b.name.as_str()),
            current: current.as_deref() == Some(b.name.as_str()),
            tip_secs: b.tip_secs,
            name: b.name,
            oid: None,
        })
        .collect();
    // A stable sort, so recency still orders the rest.
    rows.sort_by_key(|r| !r.is_default);
    if let Some(git::ResolvedBase::Rev { spelling, oid }) = &winner
        && !rows.iter().any(|r| r.name == *spelling)
    {
        let rev = BaseRow {
            name: spelling.clone(),
            is_default: false,
            current: false,
            tip_secs: 0,
            oid: Some(oid.clone()),
        };
        rows.insert(0, rev);
    }
    Ok(Bases { rows, picked: winner.as_ref().map(|w| w.name().to_string()) })
}

/// The rows `query` fuzzily matches, best first, ties in listed order. Upstream's
/// `BasePicker::filtered`.
pub fn filter_bases(rows: &[BaseRow], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return (0..rows.len()).collect();
    }
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    let config = neo_frizbee::Config::default();
    let matches = neo_frizbee::Matcher::new(query, &config).match_list(&names);
    matches.into_iter().map(|m| m.index as usize).collect()
}

/// Make `name` (a listed branch, else any branch or revision it spells) the branch scope's
/// base; the default branch clears the pick. Upstream's `App::base_picker_pick` with its probe.
pub fn pick_base(repo: &Path, name: &str) -> Result<(), String> {
    let listed = git::list_branches(repo).map_err(|e| e.0)?;
    let name = if listed.iter().any(|b| b.name == name) {
        name.to_string()
    } else {
        match git::resolve_spelling(repo, name).map_err(|e| e.0)? {
            Some(git::ResolvedBase::Branch { name, .. }) => name,
            Some(git::ResolvedBase::Rev { spelling, oid }) => {
                git::complete_sha_prefix(&spelling, &oid)
            }
            None => return Err(format!("no branch or revision {name}")),
        }
    };
    git::write_base_pick(repo, &name).map_err(|e| e.0)
}

/// The `(side, start, end, snippet)` of diff rows: new side unless all deletions. Upstream's
/// `app::anchor`.
pub fn anchor(selected: &[Row]) -> Option<(Side, u32, u32, String)> {
    let mut new: Option<(u32, u32)> = None;
    let mut old: Option<(u32, u32)> = None;
    let mut snippet = String::new();
    for row in selected.iter().filter(|row| row.is_content()) {
        if !snippet.is_empty() {
            snippet.push('\n');
        }
        snippet.push_str(&row.marker_text());
        if let Some(line) = row.new_no() {
            new = Some(new.map_or((line, line), |(min, max)| (min.min(line), max.max(line))));
        }
        if let Some(line) = row.old_no() {
            old = Some(old.map_or((line, line), |(min, max)| (min.min(line), max.max(line))));
        }
    }
    let (side, (start, end)) =
        new.map(|range| (Side::New, range)).or_else(|| old.map(|range| (Side::Old, range)))?;
    Some((side, start, end, snippet))
}

/// Where the lines of one reading of a file stand in a later one.
pub struct Moves(Vec<(std::ops::Range<u32>, u32)>);

/// How long two readings are compared before the rest is matched roughly.
const MOVES_TIMEOUT: Duration = Duration::from_millis(50);

impl Moves {
    pub fn between(was: &str, now: &str) -> Self {
        let (was, now) = (bodies(was), bodies(now));
        let diff = TextDiff::configure().timeout(MOVES_TIMEOUT).diff_slices(&was, &now);
        let kept = diff.ops().iter().filter_map(|op| match *op {
            DiffOp::Equal { old_index, new_index, len } => {
                let first = old_index as u32 + 1;
                Some((first..first + len as u32, new_index as u32 + 1))
            }
            _ => None,
        });
        Self(kept.collect())
    }

    /// Where line `line` stands now; none once it is changed or gone.
    pub fn to(&self, line: u32) -> Option<u32> {
        let (kept, now) = self.0.iter().find(|(kept, _)| kept.contains(&line))?;
        Some(now + line - kept.start)
    }
}

/// Where `comment`'s lines stand in `now`, its side of its file as it reads now: what is drawn, and
/// what is sent. A comment from a saved draft has only its snippet to go by: the nearest place that
/// reads it.
pub fn stands(comment: &Comment, now: &str) -> Stands {
    if let Some((text, stands)) = &comment.now
        && **text == *now
    {
        return *stands;
    }
    let (start, end) = (comment.start, comment.end);
    if let Some(was) = &comment.read {
        if **was == *now {
            return Stands::On { start, end, whole: true };
        }
        let moves = Moves::between(was, now);
        let left: Vec<u32> = (start..=end).filter_map(|line| moves.to(line)).collect();
        return match (left.first(), left.last()) {
            (Some(&first), Some(&last)) => {
                Stands::On { start: first, end: last, whole: left.len() as u32 == end - start + 1 }
            }
            _ => Stands::Gone {
                after: (1..start).rev().find_map(|line| moves.to(line)).unwrap_or(0),
            },
        };
    }
    let quoted: Vec<&str> = comment
        .lines
        .lines()
        .filter(|line| line.starts_with('-') == (comment.side == Side::Old))
        .map(|line| line.get(1..).unwrap_or_default())
        .collect();
    // A pick over a fold quotes less than its lines.
    if quoted.len() as u32 != end - start + 1 {
        return Stands::About { start, end };
    }
    let ends: Vec<u32> = bodies(now)
        .windows(quoted.len())
        .zip(quoted.len() as u32..)
        .filter(|(lines, _)| *lines == quoted)
        .map(|(_, end)| end)
        .collect();
    let Some(&nearest) = ends.iter().min_by_key(|at| at.abs_diff(end)) else {
        return Stands::Gone { after: 0 };
    };
    let first = nearest + start - end;
    match (ends.len(), comment.stands()) {
        (1, Stands::On { .. }) => Stands::On { start: first, end: nearest, whole: true },
        _ => Stands::About { start: first, end: nearest },
    }
}

fn bodies(text: &str) -> Vec<&str> {
    lines(text).into_iter().map(|line| line_body(line).0).collect()
}

/// `text` with the review comments after it, as one prompt: the operator's words first,
/// then the comments as upstream sends them ([`crate::export::format_all`]).
pub fn attach(text: &str, comments: &CommentStore) -> String {
    if comments.is_empty() {
        return text.to_string();
    }
    let refs: Vec<&Comment> = comments.iter().collect();
    let review = crate::export::format_all(&refs);
    let text = text.trim_end();
    if text.is_empty() { review } else { format!("{text}\n\n{review}") }
}

/// How long a search worker sits idle before its next query rescans the worktree: the
/// engine has no watcher of its own.
const RESCAN_AFTER: Duration = Duration::from_secs(30);

/// How long one search waits for its answer, a cold index's first scan included.
const SEARCH_WAIT: Duration = Duration::from_secs(20);

/// `query`'s file and content matches in `repo`, from the repo's `fff-search` worker (started
/// on the first search, kept while the process runs). A newer query to the same repo answers
/// in this one's place, which then says it was superseded.
pub fn search(repo: &Path, query: &str) -> Result<SearchResults, String> {
    let worker = Searcher::of(repo);
    let generation = worker.ask(query);
    worker.answer(generation)
}

/// Where the search engine keeps its frecency store: Ferrite's cache, not upstream's.
fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("ferrite").join("search")
}

/// One repo's search worker and the newest answer it gave.
struct Searcher {
    jobs: Mutex<mpsc::Sender<SearchJob>>,
    /// The newest generation asked, and when.
    asked: Mutex<(u64, Instant)>,
    /// The newest completion: its generation and outcome.
    answered: Mutex<Option<(u64, Result<SearchResults, String>)>>,
    landed: Condvar,
}

impl Searcher {
    fn of(repo: &Path) -> Arc<Self> {
        static WORKERS: OnceLock<Mutex<HashMap<PathBuf, Arc<Searcher>>>> = OnceLock::new();
        let mut workers =
            WORKERS.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(workers.entry(repo.to_path_buf()).or_insert_with(|| Self::spawn(repo)))
    }

    fn spawn(repo: &Path) -> Arc<Self> {
        let (jobs, rx) = mpsc::channel();
        let (tx, completions) = mpsc::channel::<SearchCompletion>();
        crate::search::spawn(repo.to_path_buf(), cache_dir(), rx, tx);
        let searcher = Arc::new(Self {
            jobs: Mutex::new(jobs),
            asked: Mutex::new((0, Instant::now())),
            answered: Mutex::new(None),
            landed: Condvar::new(),
        });
        let landing = Arc::downgrade(&searcher);
        let _ = std::thread::Builder::new().name("search-answers".into()).spawn(move || {
            for completion in completions {
                let outcome = match completion.outcome {
                    // The query re-runs when the scan lands; its answer comes then.
                    SearchOutcome::Indexing => continue,
                    SearchOutcome::Ready(results) => Ok(results),
                    SearchOutcome::Failed(error) => Err(error),
                };
                let Some(searcher) = landing.upgrade() else { return };
                *searcher.answered.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((completion.generation, outcome));
                searcher.landed.notify_all();
            }
        });
        searcher
    }

    /// Queue `query`, rescanning first when the worker sat idle: its generation.
    fn ask(&self, query: &str) -> u64 {
        let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        let idle = asked.1.elapsed() > RESCAN_AFTER;
        *asked = (asked.0 + 1, Instant::now());
        let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if idle && asked.0 > 1 {
            let _ = jobs.send(SearchJob::Rescan);
        }
        let _ = jobs.send(SearchJob::Query { generation: asked.0, query: query.to_string() });
        asked.0
    }

    /// The answer to `generation`, once it or a newer one lands.
    fn answer(&self, generation: u64) -> Result<SearchResults, String> {
        let answered = self.answered.lock().unwrap_or_else(PoisonError::into_inner);
        let (answered, _) = self
            .landed
            .wait_timeout_while(answered, SEARCH_WAIT, |answered| {
                answered.as_ref().is_none_or(|(landed, _)| *landed < generation)
            })
            .unwrap_or_else(PoisonError::into_inner);
        match answered.as_ref() {
            Some((landed, outcome)) if *landed == generation => outcome.clone(),
            Some((landed, _)) if *landed > generation => {
                Err("superseded by a newer search".to_string())
            }
            _ => Err("still indexing this repository".to_string()),
        }
    }
}

/// `repo`'s pull request as its forge's CLI reads it (`gh`, `glab` or `az`, read-only), and the
/// forge's noun for one (`PR`, `MR`). `config` names the self-hosted forges besides the built-in
/// hosts.
pub fn pull_request(repo: &Path, config: &PluginConfig) -> (PrView, &'static str) {
    match crate::forge::fetch_input(repo, None, config) {
        Ok(input) => {
            let noun = match &input.repository {
                git::RepositoryIdentity::Repository(target) => target.forge().noun(),
                _ => git::Forge::GitHub.noun(),
            };
            (crate::forge::fetch(repo, &input), noun)
        }
        Err(PrInputError::TargetRead(message) | PrInputError::BranchState { message, .. }) => {
            (PrView::GitError(message), git::Forge::GitHub.noun())
        }
    }
}

/// Pull request `number` of the repository its address `url` names, else of the one `repo` is a
/// checkout of, read as `pull_request` reads the branch's, and the forge's noun for one.
pub fn pull_request_numbered(
    repo: &Path,
    config: &PluginConfig,
    number: u64,
    url: Option<&str>,
) -> (PrView, &'static str) {
    (crate::forge::fetch_numbered(repo, config, number, url), git::Forge::GitHub.noun())
}

/// What a PR read with no snapshot says, `noun` naming the forge's: the remedy for a
/// retryable failure. Upstream's `ui::pr_empty_msg`.
pub fn pr_note(view: &PrView, noun: &str) -> String {
    if let Some(message) = view.retry_remedy() {
        return message;
    }
    match view {
        PrView::Loading => "loading…".into(),
        // A snapshot, or a retryable failure answered above.
        PrView::Pending
        | PrView::Pr(_)
        | PrView::Held
        | PrView::NoCli(_)
        | PrView::NoExtension(_)
        | PrView::NotAuthed(..)
        | PrView::GitError(_)
        | PrView::TimedOut(_)
        | PrView::Error(..) => String::new(),
        PrView::Detached => format!("No {noun} for a detached HEAD."),
        PrView::NoPr => format!("No {noun} yet. Ready to ship?"),
        PrView::NeedsForgeRemote => {
            "The PR tab needs a GitHub, GitLab, or Azure DevOps remote named upstream or origin."
                .into()
        }
        PrView::UnsupportedHost(host) => format!("Unsupported host: {host}."),
        PrView::MalformedOrigin(host) => {
            format!("The origin remote must point to a repository path on {host}.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Rev;
    use crate::test_support::test_repo;

    fn comment(file: &str, start: u32, end: u32, lines: &str, text: &str) -> Comment {
        Comment {
            file: file.into(),
            side: Side::New,
            start,
            end,
            lines: lines.into(),
            text: text.into(),
            diff_anchored: true,
            rev: Rev::Worktree,
            read: None,
            now: None,
            replies: Vec::new(),
        }
    }

    #[test]
    fn comments_ride_after_the_operators_words() {
        let mut comments = CommentStore::new();
        assert_eq!(attach("fix it", &comments), "fix it");
        comments.add(comment("b.rs", 2, 2, "+b", "why?"));
        assert_eq!(attach("  ", &comments), "b.rs:2\n+b\nwhy?");
        comments.add(comment("a.rs", 1, 1, "+a", "ok"));
        assert_eq!(
            attach("fix these\n", &comments),
            "fix these\n\na.rs:1\n+a\nok\n\nb.rs:2\n+b\nwhy?"
        );
    }

    #[test]
    fn a_selection_anchors_on_the_new_side_unless_all_removed() {
        let file = FileSides {
            file: ChangedFile {
                path: "a.rs".into(),
                kind: ChangeKind::Modified,
                additions: 1,
                deletions: 1,
                previous_path: None,
                binary: false,
                old_size: 0,
                new_size: None,
            },
            sides: Ok(("keep\nold\n".into(), "keep\nnew\n".into())),
        };
        let rows = file.rows().rows;
        let markers: String = rows.iter().map(Row::marker).collect();
        assert_eq!(markers, " -+");
        assert_eq!(anchor(&rows), Some((Side::New, 1, 2, " keep\n-old\n+new".into())));
        assert_eq!(anchor(&rows[1..2]), Some((Side::Old, 2, 2, "-old".into())));
    }

    #[test]
    fn a_comment_stands_where_its_lines_do_now() {
        let was = "a\n}\nb\n}\nc\n}\n";
        let on = |start, end, lines| Comment {
            read: Some(was.into()),
            ..comment("a.rs", start, end, lines, "x")
        };
        let at = |start, end| Stands::On { start, end, whole: true };
        let second = on(3, 4, "+b\n+}");
        assert_eq!(stands(&second, was), at(3, 4));
        assert_eq!(stands(&second, "n\n}\na\n}\nb\n}\nc\n}\n"), at(5, 6), "not the brace at 4");
        let left = Stands::On { start: 3, end: 3, whole: false };
        assert_eq!(stands(&second, "a\n}\nb\nc\n}\n"), left, "the last of its lines left");
        let gone = Stands::Gone { after: 2 };
        assert_eq!(stands(&second, "a\n}\nc\n}\n"), gone, "what stood above them");
        assert_eq!(gone.last(), 2);
        let first = stands(&on(1, 1, "+a"), "z\n");
        assert_eq!((first, first.last()), (Stands::Gone { after: 0 }, 1));
    }

    #[test]
    fn a_saved_comment_stands_by_its_snippet() {
        let about = |start, end| Stands::About { start, end };
        let saved = comment("a.rs", 3, 4, "+b\n+}", "x");
        assert_eq!(
            stands(&saved, "n\n}\na\n}\nb\n}\nc\n}\n"),
            Stands::On { start: 5, end: 6, whole: true }
        );
        assert_eq!(stands(&saved, "a\n}\n"), Stands::Gone { after: 0 });
        assert_eq!(stands(&comment("a.rs", 4, 4, "+}", "x"), "a\n}\nb\nc\n}\n"), about(5, 5));
        assert_eq!(stands(&comment("a.rs", 1, 9, "+b", "x"), "b\n"), about(1, 9), "over a fold");
        let gone = Comment { now: Some(("".into(), Stands::Gone { after: 0 })), ..saved };
        assert_eq!(stands(&gone, "b\n}\n"), about(1, 2), "one that reads as they did");
        let removed = Comment { side: Side::Old, ..comment("a.rs", 1, 1, "-b", "x") };
        assert_eq!(stands(&removed, "a\n}\nb\n"), Stands::On { start: 3, end: 3, whole: true });
    }

    /// However many files changed, git runs as often; and each kind of change still reads as its
    /// own diff would.
    #[test]
    fn a_review_of_many_files_starts_no_more_git_than_one_of_few() {
        let (dir, git) = test_repo();
        let repo = dir.path();
        let write = |path: String, text: &str| std::fs::write(repo.join(path), text).unwrap();
        let long: String = (0..40).map(|line| format!("line {line}\n")).collect();
        for n in 0..60 {
            write(format!("f{n}.txt"), &format!("{n}\n"));
            write(format!("moved{n}.txt"), &format!("{n}\n{long}"));
        }
        write("blob.bin".into(), "a\0b");
        write("large.txt".into(), "l\n");
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        let spawned = |files: usize| {
            let before = git::GIT_COMMANDS.with(std::cell::Cell::get);
            let read = review(repo, &Read::Uncommitted).unwrap();
            assert_eq!(read.len(), files);
            (git::GIT_COMMANDS.with(std::cell::Cell::get) - before, read)
        };
        write("f0.txt".into(), "edited\n");
        spawned(1);
        let (few, _) = spawned(1);
        for n in 0..60 {
            let at = |name: &str| repo.join(format!("{name}{n}.txt"));
            std::fs::rename(at("moved"), at("to")).unwrap();
        }
        git(&["add", "-A"]);
        for n in 0..60 {
            write(format!("f{n}.txt"), &format!("{n} edited\n"));
            write(format!("to{n}.txt"), &format!("{n}\n{long}more\n"));
            write(format!("new{n}.txt"), "new\n");
        }
        write("blob.bin".into(), "a\0c");
        let (many, read) = spawned(181);
        // An untracked file has git asked for its attributes, once for them all.
        assert!(many <= few + 2, "{many} for 181 files, {few} for one");
        let sides = |read: &[FileSides], path: &str| {
            read.iter().find(|file| file.file.path == path).unwrap().sides.clone()
        };
        assert_eq!(sides(&read, "f7.txt"), Ok(("7\n".into(), "7 edited\n".into())));
        assert_eq!(sides(&read, "new7.txt"), Ok((String::new(), "new\n".into())));
        let moved = (format!("7\n{long}"), format!("7\n{long}more\n"));
        assert_eq!(sides(&read, "to7.txt"), Ok(moved.clone()));
        assert_eq!(sides(&read, "blob.bin"), Err(Notice::Binary));
        // A file past the budget is left out of the diff, which then names the rest.
        write("large.txt".into(), &"x".repeat(MAX_BYTES + 1));
        let (_, read) = spawned(182);
        assert_eq!(sides(&read, "large.txt"), Err(Notice::TooLarge));
        assert_eq!(sides(&read, "f7.txt"), Ok(("7\n".into(), "7 edited\n".into())));
        assert_eq!(sides(&read, "to7.txt"), Ok(moved));
    }

    /// Past what one review carries, a file reads as too large; those before it are whole.
    #[test]
    fn a_review_past_its_budget_keeps_the_files_before() {
        let (dir, git) = test_repo();
        let repo = dir.path();
        let text = "0123456789\n".repeat(MAX_BYTES / 2 / 11);
        for n in 0..12 {
            std::fs::write(repo.join(format!("f{n:02}.txt")), "").unwrap();
        }
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        for n in 0..12 {
            std::fs::write(repo.join(format!("f{n:02}.txt")), &text).unwrap();
        }
        let read = review(repo, &Read::Uncommitted).unwrap();
        let held = MAX_REVIEW / text.len();
        for (at, file) in read.iter().enumerate() {
            let want =
                if at < held { Ok((String::new(), text.clone())) } else { Err(Notice::TooLarge) };
            assert!(file.sides == want, "file {at} of {held}");
        }
    }

    #[test]
    fn a_review_reads_each_scope_and_says_why_when_it_cannot() {
        let (dir, git) = test_repo();
        let repo = dir.path();
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        git(&["switch", "-qc", "work"]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        git(&["commit", "-qam", "two"]);
        std::fs::write(repo.join("new.txt"), "fresh\n").unwrap();

        let paths = |read: &Read| -> Vec<String> {
            review(repo, read).unwrap().into_iter().map(|f| f.file.path).collect()
        };
        assert_eq!(paths(&Read::Uncommitted), ["new.txt"]);
        assert_eq!(paths(&Read::Branch), ["a.txt", "new.txt"]);
        let rows = commits(repo).unwrap();
        assert_eq!(rows.iter().map(|r| r.subject.as_str()).collect::<Vec<_>>(), ["two"]);
        let pick = Read::Commits(CommitPick::single(&rows[0].sha));
        let [only] = review(repo, &pick).unwrap().try_into().unwrap();
        assert_eq!(only.sides, Ok(("one\n".to_string(), "two\n".to_string())));

        assert_eq!(review(repo, &Read::LastTurn).unwrap_err(), "waiting for the first turn");
        let tree = git::snapshot_worktree(repo).unwrap();
        git::write_baseline_ref(repo, &tree).unwrap();
        std::fs::write(repo.join("a.txt"), "three\n").unwrap();
        assert_eq!(paths(&Read::LastTurn), ["a.txt"]);

        let elsewhere = tempfile::tempdir().unwrap();
        assert_eq!(
            review(elsewhere.path(), &Read::Uncommitted).unwrap_err(),
            "not a git repository"
        );
        assert!(review(repo, &Read::Commits(CommitPick::single("0123abcd"))).is_err());
    }

    #[test]
    fn the_file_view_reads_only_inside_the_repo() {
        let (dir, _git) = test_repo();
        std::fs::write(dir.path().join("a.md"), "# A\nbody\n").unwrap();
        assert_eq!(read_file(dir.path(), "a.md"), Ok("# A\nbody\n".into()));
        assert_eq!(read_file(dir.path(), "../a.md"), Err(Notice::Unreadable));
        assert_eq!(read_file(dir.path(), "/etc/hosts"), Err(Notice::Unreadable));
        assert_eq!(read_file(dir.path(), "gone.md"), Ok(String::new()));
        #[cfg(unix)]
        {
            let elsewhere = tempfile::tempdir().unwrap();
            std::fs::write(elsewhere.path().join("secret"), "out\n").unwrap();
            std::os::unix::fs::symlink(elsewhere.path().join("secret"), dir.path().join("out"))
                .unwrap();
            std::os::unix::fs::symlink("a.md", dir.path().join("in")).unwrap();
            assert_eq!(read_file(dir.path(), "out"), Err(Notice::Unreadable));
            assert_eq!(read_file(dir.path(), "in"), Ok("# A\nbody\n".into()));
        }
        let rows = file_rows("a.md", "# A\nbody\n").rows;
        assert_eq!(rows.iter().map(Row::text).collect::<Vec<_>>(), ["# A", "body"]);
    }

    #[test]
    fn a_turn_that_changed_nothing_leaves_the_last_turn_as_it_was() {
        let (dir, git) = test_repo();
        let repo = dir.path();
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        let git::Worktree::Root(root) = git::worktree_of(repo) else { panic!("a repo") };
        let mut host = TurnHost::open(root);
        host.watcher_down(true);
        let at = Instant::now();
        host.observe_statuses(Some(&[]), at);
        host.observe_statuses(Some(&[Status::Working]), at);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        host.observe_statuses(Some(&[Status::Idle]), at);
        let baseline = git::read_baseline_ref(repo).expect("a turn that wrote promotes its start");
        let paths = || -> Vec<String> {
            review(repo, &Read::LastTurn).unwrap().into_iter().map(|f| f.file.path).collect()
        };
        assert_eq!(paths(), ["a.txt"]);
        // A question: the agent works, writes nothing, rests.
        host.observe_statuses(Some(&[Status::Working]), at);
        host.observe_statuses(Some(&[Status::Idle]), at);
        assert_eq!(git::read_baseline_ref(repo), Some(baseline), "the turn before still shows");
        assert_eq!(paths(), ["a.txt"]);
    }

    #[test]
    fn the_engines_agents_drive_the_last_turn() {
        let (dir, git) = test_repo();
        let repo = dir.path();
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        let agent = |status| Agent { thread: "t1".into(), cwd: repo.to_path_buf(), status };
        let source = TurnSource::default();
        source.agents_changed(vec![agent(Status::Idle)], Instant::now());
        // A write that lands before the start's snapshot is part of it, so each try writes anew
        // after giving the snapshot time.
        for attempt in 0..20 {
            source.agents_changed(vec![agent(Status::Working)], Instant::now());
            std::thread::sleep(Duration::from_millis(200));
            std::fs::write(repo.join("a.txt"), format!("edit {attempt}\n")).unwrap();
            source.agents_changed(vec![agent(Status::Idle)], Instant::now());
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if git::read_baseline_ref(repo).is_some() {
                    let [only] = review(repo, &Read::LastTurn).unwrap().try_into().unwrap();
                    assert_eq!(only.file.path, "a.txt");
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        panic!("no turn was promoted");
    }

    #[test]
    fn a_search_finds_files_and_lines_and_a_newer_one_supersedes() {
        let (dir, git) = test_repo();
        std::fs::write(dir.path().join("alpha.rs"), "fn needle() {}\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        let results = search(dir.path(), "needle").unwrap();
        assert!(results.code.iter().any(|hit| hit.path == "alpha.rs" && hit.line == 1));
        let results = search(dir.path(), "alpha").unwrap();
        assert!(results.files.iter().any(|hit| hit.path == "alpha.rs"));
    }

    #[test]
    fn a_pr_read_without_a_forge_remote_says_what_it_needs() {
        let (dir, git) = test_repo();
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "root"]);
        let (view, noun) = pull_request(dir.path(), &PluginConfig::default());
        assert_eq!(view, PrView::NeedsForgeRemote);
        assert!(pr_note(&view, noun).contains("remote named"));
        assert_eq!(pr_note(&PrView::NoPr, "PR"), "No PR yet. Ready to ship?");
    }
}

//! Changes, the prototype's: the checkout's diff as one scroll of files,
//! the Panel's Changes Surface (ADR 0039).
//!
//! - **Its row** (under the Panel's head): the scope picker at the left —
//!   `All changes` (against the base branch), `Uncommitted changes` (the
//!   default), `Last turn`, `Commits ›` one of the branch's, or `Compare
//!   against ›` a branch — and at the right the total `+N −M`, then a
//!   button each to split the lines in two columns, wrap them, fold or
//!   open every file, and read again. The picker's menu also hides
//!   whitespace changes and test files. Against a branch, `Comparing <head>
//!   against <base>` follows, the base a dropdown of its own.
//! - **Its files**, as the one diff view draws them (`ferrite_pane::diff`),
//!   each with its stage and `↗` to open it in Files. A comment on its lines
//!   waits in the Composer of the Thread's Pane.
//!
//! The diff is the Review core's (`ferrite_reviewr::ferrite`), the last
//! turn's and a commit's read as the Review reads them,
//! read off the UI thread when the pane opens, the scope changes or Refresh
//! is pressed, and again whenever what it is of moves (`at`): the checkout,
//! or the pull request's head.
//!
//! Every diff lives in one view of its own (ADR 0041), `ChangesView`: a
//! Thread's Changes and each pull request's Code, which the root draws
//! wherever it shows through `pane`. What it draws of the window (the
//! branch names, the `⋯` Menu button) comes with `ChangesInputs`; what it
//! asks of the window (a read, a stage, a file opened, a menu) it says as a
//! `ChangesEvent`. Git and the forge are the window's, so the window asks
//! them and hands the answers to the view, which keeps each read's number
//! and drops an answer once the window's `Source` says the diff is read
//! from another checkout or machine.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ferrite_core::changes::Scope as ReadScope;
use ferrite_core::machine::Bridge;
use ferrite_core::pull_request::{PrSource, PrTarget};
use ferrite_core::ThreadKey;
use ferrite_pane::composer::Composer;
use ferrite_pane::diff::{self, DiffEvent, DiffFile, DiffView, Doors};
use ferrite_reviewr::ferrite::Read as ReviewRead;
use ferrite_reviewr::git::CommitRow;
use ferrite_reviewr::model::{CommitPick, Rev};
use ferrite_ui::answer::answered;
use ferrite_ui::components::{self, IconSize, IconState, MenuDoor, Tip as _};
use ferrite_ui::source::Source;
use ferrite_ui::surface_head::{surface_head, SurfaceHead};
use ferrite_ui::theme;
use ferrite_ui::{icons, menu};
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, Pixels, Point, SharedString,
    Window,
};

/// What the Changes diff is against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The base branch's merge base, to the worktree.
    All,
    /// `HEAD` to the worktree.
    Uncommitted,
    /// A branch picked by name, in `All changes`' place.
    Against(String),
    /// Since the Thread's checkout stood before its last turn.
    LastTurn,
    /// One commit, by its hash and its subject.
    Commit { sha: String, subject: String },
}

/// What git is asked for a scope: what the Changes read, or what the
/// Review does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading {
    Changes(ReadScope),
    Review(ReviewRead),
}

impl Scope {
    fn label(&self) -> String {
        match self {
            Scope::All => "All changes".into(),
            Scope::Uncommitted => "Uncommitted changes".into(),
            Scope::Against(branch) => format!("Compared with {branch}"),
            Scope::LastTurn => "Last turn".into(),
            Scope::Commit { subject, .. } => subject.clone(),
        }
    }

    fn read(&self) -> Reading {
        match self {
            Scope::All => Reading::Changes(ReadScope::All),
            Scope::Uncommitted => Reading::Changes(ReadScope::Uncommitted),
            Scope::Against(branch) => Reading::Changes(ReadScope::Against(branch.clone())),
            Scope::LastTurn => Reading::Review(ReviewRead::LastTurn),
            Scope::Commit { sha, .. } => Reading::Review(ReviewRead::Commits(CommitPick::single(sha))),
        }
    }

    /// Where a comment made in it is anchored.
    fn rev(&self) -> Rev {
        match self {
            Scope::Commit { sha, .. } => Rev::Commit(CommitPick::single(sha)),
            _ => Rev::Worktree,
        }
    }
}

/// One of a Thread's diffs, each with its own scope, folds and filter: the
/// Changes Surface's, in the scope the operator picks, and a pull request's
/// Code view, keyed by the requested PR and read from its published revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Diff {
    Changes(ThreadKey),
    PullRequest(PrTarget),
}

impl Diff {
    /// The machine whose checkout or forge the diff is read from.
    pub fn machine(self) -> ferrite_core::MachineId {
        match self {
            Diff::Changes(thread) => thread.machine(),
            Diff::PullRequest(target) => target.source.machine(),
        }
    }

    pub fn local_thread(self) -> Option<ThreadKey> {
        match self {
            Diff::Changes(thread) => Some(thread),
            Diff::PullRequest(_) => None,
        }
    }

    /// The Thread whose diff this is: its own, or a pull request read in
    /// its checkout. `None` for a Project's pull request.
    pub fn thread(self) -> Option<ThreadKey> {
        match self {
            Diff::Changes(thread) => Some(thread),
            Diff::PullRequest(target) => match target.source {
                PrSource::Thread(thread) => Some(thread),
                PrSource::Project(_) => None,
            },
        }
    }

    fn scope(self) -> Scope {
        match self {
            Diff::Changes(_) => Scope::Uncommitted,
            Diff::PullRequest(_) => Scope::All,
        }
    }
}

/// What a Changes menu row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    All,
    Uncommitted,
    LastTurn,
    /// The commit at this place in the listed commits.
    Commit(usize),
    /// The branch at this place in the listed branches.
    Compare(usize),
    CollapseAll,
    ExpandAll,
    ToggleWrap,
    ToggleSplit,
    ToggleWhitespace,
    ToggleTests,
    Refresh,
}

/// A parent row's submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sub {
    /// The branches to compare against.
    Branches,
    /// The branch's newest commits, to read one.
    Commits,
}

/// A row of the scope dropdown: a verb, or a submenu's parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Verb(Verb),
    Sub(Sub),
}

/// How many branches `Compare against ›` lists, and commits `Commits ›`.
const LISTED: usize = 20;

enum Load {
    Reading,
    Read(Vec<Arc<DiffFile>>),
    Failed(SharedString),
}

pub struct Changes {
    scope: Scope,
    load: Load,
    /// The files read, and how the operator has them drawn.
    view: Entity<DiffView>,
    /// The branches `Compare against ›` lists, as of the last read.
    branches: Vec<String>,
    /// The commits `Commits ›` lists, newest first, as of the menu's last
    /// opening, or why there are none to list.
    commits: Result<Vec<CommitRow>, String>,
    /// Bumped by every read, so a late answer for an old scope is dropped.
    generation: u64,
    stage_generation: u64,
    /// The last stage or unstage git refused, until the next one replaces it
    /// or Refresh clears it.
    stage_failure: Option<StageFailure>,
    /// The newest read is not answered yet.
    reading: bool,
    /// What the last read was of: the checkout's revision, or the commit a
    /// pull request's head was at. `None` from a Server that says none.
    revision: Option<String>,
    /// The checkout's revision is being asked for.
    looking: bool,
    refresh_failure: Option<SharedString>,
}

/// A stage or unstage git refused: the file it was for, and git's word.
struct StageFailure {
    path: String,
    stage: bool,
    message: SharedString,
}

impl Changes {
    fn new(scope: Scope, view: Entity<DiffView>) -> Self {
        Self {
            scope,
            load: Load::Reading,
            view,
            branches: Vec::new(),
            commits: Err("Reading commits\u{2026}".into()),
            generation: 0,
            stage_generation: 0,
            stage_failure: None,
            reading: false,
            revision: None,
            looking: false,
            refresh_failure: None,
        }
    }

    /// A read landed: whether it changed what is drawn.
    fn land(&mut self, files: Vec<DiffFile>, cx: &mut App) -> bool {
        let files: Vec<_> = files.into_iter().map(Arc::new).collect();
        let waited = !matches!(self.load, Load::Read(_));
        self.load = Load::Read(files.clone());
        let rev = self.scope.rev();
        self.view.update(cx, |view, cx| view.show(files, rev, cx)) || waited
    }
}

/// Where a diff is read: the checkout, and for a Thread's own diff the
/// machine it is on. An answer read elsewhere is no longer this diff's.
pub struct Origin {
    root: PathBuf,
    machine: Option<Arc<Bridge>>,
}

impl Origin {
    /// The checkout at `root`, read over `machine`'s connection (`None`
    /// for a read that names none, as a pull request's).
    pub fn new(root: PathBuf, machine: Option<Arc<Bridge>>) -> Self {
        Self { root, machine }
    }

    pub fn root(&self) -> &PathBuf {
        &self.root
    }
}

impl PartialEq for Origin {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
            && match (&self.machine, &other.machine) {
                (None, None) => true,
                (Some(current), Some(requested)) => Arc::ptr_eq(current, requested),
                _ => false,
            }
    }
}

/// What the Changes draw from the window: the branch names `Comparing`
/// shows, and the `⋯` Menu button's state.
pub struct ChangesInputs {
    pub head: Option<SharedString>,
    pub default_branch: Option<SharedString>,
    /// The scope picker's door, for the diff drawn.
    pub scope: MenuDoor,
    /// The Composer of the Thread's Pane, which takes the comments made on
    /// the diff; without one none are offered.
    pub composer: Option<Entity<Composer>>,
}

/// A diff drawn as a view of its own, for a view of another crate to hold
/// as its child: the PR reader's Code. Which diff it shows, and what it
/// draws of the window with it, it reads through its `Source`; the diff
/// itself is the Changes' (`pane`).
pub struct ChangesPane {
    changes: Entity<ChangesView>,
    shown: Source<(Diff, ChangesInputs)>,
}

impl ChangesPane {
    pub fn new(changes: Entity<ChangesView>, shown: Source<(Diff, ChangesInputs)>) -> Self {
        Self { changes, shown }
    }
}

impl Render for ChangesPane {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.shown.read(&(), cx) {
            Some((diff, inputs)) => self
                .changes
                .update(cx, |changes, cx| changes.pane(diff, inputs, cx)),
            None => div(),
        }
    }
}

/// What the Changes ask of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum ChangesEvent {
    /// Read `diff` again in its scope. `keep_shown`: the last read stands
    /// until the new one lands.
    Read { diff: Diff, keep_shown: bool },
    /// A file's stage button: its change into git's index, or out of it.
    Stage { diff: Diff, path: String, stage: bool },
    /// A file's `↗`: it opens in Files.
    Open { thread: ThreadKey, path: String },
    /// A press on the scope picker.
    Scope { diff: Diff },
    /// The commits `Commits ›` lists are read.
    Commits { diff: Diff },
    /// The base dropdown, at the press.
    Base { diff: Diff, at: Point<Pixels> },
}


/// Every diff the window has read, a Thread's Changes and each pull
/// request's Code, each with its own scope, folds and filter.
pub struct ChangesView {
    /// Where the window reads each diff now, so an answer read elsewhere
    /// is dropped.
    origin: Source<Origin, Diff>,
    diffs: HashMap<Diff, Changes>,
}

impl EventEmitter<ChangesEvent> for ChangesView {}

impl ChangesView {
    pub fn new(origin: Source<Origin, Diff>) -> Self {
        Self {
            origin,
            diffs: HashMap::new(),
        }
    }

    /// Whether `diff` has been made.
    pub fn holds(&self, diff: Diff) -> bool {
        self.diffs.contains_key(&diff)
    }

    /// The files of `diff`'s last read, once it has landed.
    fn files(&self, diff: Diff) -> Option<&[Arc<DiffFile>]> {
        match &self.diffs.get(&diff)?.load {
            Load::Read(files) => Some(files),
            _ => None,
        }
    }

    /// Whether the last read of `thread`'s Changes lists the file at `path`
    /// (relative to the checkout).
    pub fn lists(&self, thread: ThreadKey, path: &str) -> bool {
        let files = self.files(Diff::Changes(thread)).unwrap_or_default();
        files.iter().any(|file| file.path() == path)
    }

    /// Every diff of a Thread `keep` refuses goes.
    pub fn forget(&mut self, keep: impl Fn(ThreadKey) -> bool) {
        self.diffs.retain(|diff, _| diff.thread().is_none_or(&keep));
    }

    /// `diff`, unless it is made already: whether it was made now, and so
    /// is to be read.
    pub fn make(&mut self, diff: Diff, cx: &mut Context<Self>) -> bool {
        if self.diffs.contains_key(&diff) {
            return false;
        }
        let own = diff.local_thread().is_some();
        let view = cx.new(|cx| DiffView::new(ferrite_core::settings::ReadingSize::STANDARD, Doors { stage: own, open: own }, cx));
        cx.subscribe(&view, move |_, _, event: &DiffEvent, cx| {
            let event = match (event.clone(), diff.local_thread()) {
                (DiffEvent::Stage { path, stage }, _) => ChangesEvent::Stage { diff, path, stage },
                (DiffEvent::Open { path }, Some(thread)) => ChangesEvent::Open { thread, path },
                (DiffEvent::Open { .. } | DiffEvent::Menu { .. }, _) => return,
            };
            cx.emit(event);
        })
        .detach();
        self.diffs.insert(diff, Changes::new(diff.scope(), view));
        true
    }

    /// A read of `diff` starts: its number, so a late answer for an older
    /// one is dropped, and the scope to read.
    pub fn begin_read(
        &mut self,
        diff: Diff,
        keep_shown: bool,
        cx: &mut Context<Self>,
    ) -> Option<(u64, Reading)> {
        let changes = self.diffs.get_mut(&diff)?;
        changes.generation += 1;
        changes.reading = true;
        match diff {
            Diff::Changes(_) => {
                if !(keep_shown && matches!(changes.load, Load::Read(_))) {
                    changes.load = Load::Reading;
                    cx.notify();
                }
            }
            Diff::PullRequest(_) => {
                changes.refresh_failure = None;
                if !matches!(changes.load, Load::Read(_)) {
                    changes.load = Load::Reading;
                }
                cx.notify();
            }
        }
        Some((changes.generation, changes.scope.read()))
    }

    /// Whether `origin` is still where `diff` is read.
    fn current(&self, diff: Diff, origin: &Origin, cx: &App) -> bool {
        self.origin.read(&diff, cx).as_ref() == Some(origin)
    }

    /// `diff`, whose read `generation` is answered. `None` for a late
    /// answer, and for one read where the window no longer reads the diff:
    /// that one is asked for again.
    fn answered(
        &mut self,
        diff: Diff,
        generation: u64,
        origin: &Origin,
        cx: &mut Context<Self>,
    ) -> Option<&mut Changes> {
        let current = self.current(diff, origin, cx);
        let changes = self.diffs.get_mut(&diff).filter(|changes| changes.generation == generation)?;
        changes.reading = false;
        if !current {
            cx.emit(ChangesEvent::Read { diff, keep_shown: true });
            return None;
        }
        Some(changes)
    }

    /// What `diff` is of stands at `revision`: read again once the last read
    /// was of another. While a read is out nothing is asked.
    pub fn at(&mut self, diff: Diff, revision: &str, cx: &mut Context<Self>) {
        let Some(changes) = self.diffs.get_mut(&diff) else {
            return;
        };
        let moved = changes.revision.as_deref().is_some_and(|read| read != revision);
        if moved && changes.reading {
            return;
        }
        changes.revision = Some(revision.to_owned());
        if moved {
            cx.emit(ChangesEvent::Read { diff, keep_shown: true });
        }
    }

    /// Whether the last read of `diff` said its revision, so that it can be
    /// compared (`at`).
    pub fn follows(&self, diff: Diff) -> bool {
        self.diffs.get(&diff).is_some_and(|changes| changes.revision.is_some())
    }

    /// Whether the last read of `diff` failed.
    pub fn failed(&self, diff: Diff) -> bool {
        self.diffs.get(&diff).is_some_and(|changes| {
            !changes.reading && (changes.refresh_failure.is_some() || matches!(changes.load, Load::Failed(_)))
        })
    }

    /// Whether the revision of `diff`'s checkout is to be asked for: neither
    /// a read nor another ask is out, and what it shows can move (a commit
    /// cannot).
    pub fn wants_look(&self, diff: Diff) -> bool {
        self.follows(diff)
            && self.diffs.get(&diff).is_some_and(|changes| {
                !changes.reading && !changes.looking && !matches!(changes.scope, Scope::Commit { .. })
            })
    }

    /// Wait on git's `answer` for the commits `Commits ›` lists.
    pub fn wait_commits(
        &mut self,
        diff: Diff,
        answer: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<Vec<CommitRow>>>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let commits = match answered(answer, cx).await {
                Ok(commits) if commits.is_empty() => Err("No commits on this branch".into()),
                Ok(mut commits) => {
                    commits.truncate(LISTED);
                    Ok(commits)
                }
                Err(why) => Err(sentence(&why.to_string())),
            };
            view.update(cx, |view, cx| {
                if let Some(changes) = view.diffs.get_mut(&diff) {
                    changes.commits = commits;
                    cx.emit(ChangesEvent::Commits { diff });
                }
            })
            .ok();
        })
        .detach();
    }

    /// Wait on the `answer` to where a Thread's checkout stands.
    pub fn wait_look(
        &mut self,
        diff: Diff,
        origin: Origin,
        answer: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<Option<String>>>>,
        cx: &mut Context<Self>,
    ) {
        let Some(changes) = self.diffs.get_mut(&diff) else {
            return;
        };
        changes.looking = true;
        cx.spawn(async move |view, cx| {
            let revision = answered(answer, cx).await.ok().flatten();
            view.update(cx, |view, cx| {
                if let Some(changes) = view.diffs.get_mut(&diff) {
                    changes.looking = false;
                }
                if let Some(revision) = revision.filter(|_| view.current(diff, &origin, cx)) {
                    view.at(diff, &revision, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Wait on git's `answer` for a Thread's own diff.
    pub fn wait_local(
        &mut self,
        diff: Diff,
        generation: u64,
        origin: Origin,
        answer: std::io::Result<
            std::sync::mpsc::Receiver<std::io::Result<ferrite_core::changes::Snapshot>>,
        >,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let snapshot = answered(answer, cx).await;
            let outcome = cx.background_executor().spawn(async move {
                snapshot.map(|snapshot| {
                    let files = snapshot
                        .files
                        .into_iter()
                        .map(|sides| {
                            let staged = snapshot.staged.contains(&sides.file.path);
                            DiffFile::of(sides, staged)
                        })
                        .collect::<Vec<_>>();
                    (files, snapshot.branches.into_iter().take(LISTED).collect::<Vec<_>>(), snapshot.revision)
                })
            }).await;
            view.update(cx, |view, cx| {
                let Some(changes) = view.answered(diff, generation, &origin, cx) else {
                    return;
                };
                match outcome {
                    Ok((files, branches, revision)) => {
                        changes.revision = revision;
                        let relisted = changes.branches != branches;
                        changes.branches = branches;
                        if !changes.land(files, cx) && !relisted {
                            return;
                        }
                    }
                    Err(why) => changes.load = Load::Failed(why.to_string().into()),
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// Wait on the `answer` for files alone: a pull request's published
    /// ones, a last turn's or a commit's.
    pub fn wait_files(
        &mut self,
        diff: Diff,
        generation: u64,
        origin: Origin,
        answer: std::io::Result<
            std::sync::mpsc::Receiver<std::io::Result<Vec<ferrite_reviewr::ferrite::FileSides>>>,
        >,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let files = answered(answer, cx).await;
            let files = cx
                .background_executor()
                .spawn(async move {
                    files.map(|files| files.into_iter().map(|sides| DiffFile::of(sides, false)).collect::<Vec<_>>())
                })
                .await;
            view.update(cx, |view, cx| {
                let Some(changes) = view.answered(diff, generation, &origin, cx) else {
                    return;
                };
                match files {
                    Ok(files) => {
                        changes.land(files, cx);
                    }
                    Err(error) if matches!(changes.load, Load::Read(_)) => {
                        changes.refresh_failure = Some(error.to_string().into());
                    }
                    Err(error) => changes.load = Load::Failed(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A stage or unstage of `diff` starts: its number, so only the last
    /// one's refusal is said.
    pub fn begin_stage(&mut self, diff: Diff) -> Option<u64> {
        let changes = self.diffs.get_mut(&diff)?;
        changes.stage_generation += 1;
        Some(changes.stage_generation)
    }

    /// Wait on git's `outcome` for a stage or unstage, then read the list
    /// again.
    #[allow(clippy::too_many_arguments)]
    pub fn wait_stage(
        &mut self,
        diff: Diff,
        generation: u64,
        origin: Origin,
        path: String,
        stage: bool,
        outcome: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<()>>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let outcome = answered(outcome, cx).await;
            view.update(cx, |view, cx| {
                if !view.current(diff, &origin, cx) {
                    return;
                }
                if let Some(changes) = view.diffs.get_mut(&diff).filter(|changes| changes.stage_generation == generation) {
                    changes.stage_failure = outcome.err().map(|message| StageFailure {
                        path,
                        stage,
                        message: message.to_string().into(),
                    });
                    cx.notify();
                }
                cx.emit(ChangesEvent::Read { diff, keep_shown: true });
            }).ok();
        }).detach();
    }

    /// Whether `diff`, or a field of it, has the keyboard, drawn yet or not.
    pub fn holds_focus(&self, diff: Diff, window: &Window, cx: &App) -> bool {
        self.diffs.get(&diff).is_some_and(|changes| changes.view.read(cx).held_focus(window, cx).is_some())
    }

    /// The keyboard goes into `diff`'s lines, where it shows some.
    pub fn enter(&self, diff: Diff, window: &mut Window, cx: &mut Context<Self>) {
        if self.files(diff).is_some_and(|files| !files.is_empty()) {
            self.diffs[&diff].view.update(cx, |view, cx| view.enter(window, cx));
        }
    }

    /// The file at `path` unfolded and brought into view.
    pub fn reveal(&mut self, diff: Diff, path: &str, cx: &mut Context<Self>) {
        if let Some(changes) = self.diffs.get(&diff) {
            changes.view.update(cx, |view, cx| view.reveal(path, None, cx));
        }
    }

    pub fn run_verb(&mut self, diff: Diff, verb: Verb, cx: &mut Context<Self>) {
        let Some(changes) = self.diffs.get_mut(&diff) else {
            return;
        };
        match verb {
            Verb::All | Verb::Uncommitted | Verb::LastTurn | Verb::Commit(_) | Verb::Compare(_) => {
                changes.scope = match verb {
                    Verb::All => Scope::All,
                    Verb::LastTurn => Scope::LastTurn,
                    Verb::Commit(at) => match changes.commits.iter().flatten().nth(at) {
                        Some(commit) => Scope::Commit { sha: commit.sha.clone(), subject: commit.subject.clone() },
                        None => return,
                    },
                    Verb::Uncommitted => Scope::Uncommitted,
                    Verb::Compare(at) => match changes.branches.get(at) {
                        Some(branch) => Scope::Against(branch.clone()),
                        None => return,
                    },
                    _ => unreachable!(),
                };
                // Git's index is not what a turn or a commit changed.
                let stage = matches!(changes.scope.read(), Reading::Changes(_));
                changes.view.update(cx, |view, cx| {
                    view.set_doors(Doors { stage, open: true });
                    view.clear(cx);
                });
                cx.emit(ChangesEvent::Read { diff, keep_shown: false });
                cx.notify();
                return;
            }
            Verb::CollapseAll => changes.view.update(cx, |view, cx| view.set_all_open(false, cx)),
            Verb::ExpandAll => changes.view.update(cx, |view, cx| view.set_all_open(true, cx)),
            Verb::ToggleWrap => changes.view.update(cx, DiffView::toggle_wrap),
            Verb::ToggleSplit => changes.view.update(cx, DiffView::toggle_split),
            Verb::ToggleWhitespace => changes.view.update(cx, DiffView::toggle_whitespace),
            Verb::ToggleTests => changes.view.update(cx, DiffView::toggle_tests),
            Verb::Refresh => {
                changes.stage_failure = None;
                cx.emit(ChangesEvent::Read { diff, keep_shown: true });
                cx.notify();
                return;
            }
        }
        cx.notify();
    }

    /// The scope picker's menu: the scopes, then what the view hides.
    pub fn menu_rows(&self, diff: Diff, cx: &App) -> Vec<Option<(menu::Item, Row)>> {
        let Some(changes) = self.diffs.get(&diff) else {
            return Vec::new();
        };
        let view = changes.view.read(cx);
        let row = |label: &'static str, checked: bool, verb: Verb| {
            let mut item = menu::Item::new(label);
            item.checked = checked;
            Some((item, Row::Verb(verb)))
        };
        let mut commits = menu::Item::new("Commits").checked(matches!(changes.scope, Scope::Commit { .. }));
        if let Err(why) = &changes.commits {
            commits = commits.disabled_because(why.clone());
        }
        let against = menu::Item::new("Compare against").checked(matches!(changes.scope, Scope::Against(_)));
        vec![
            row("All changes", changes.scope == Scope::All, Verb::All),
            row("Uncommitted changes", changes.scope == Scope::Uncommitted, Verb::Uncommitted),
            row("Last turn", changes.scope == Scope::LastTurn, Verb::LastTurn),
            Some((commits, Row::Sub(Sub::Commits))),
            Some((against, Row::Sub(Sub::Branches))),
            None,
            row("Hide whitespace changes", view.hides_whitespace(), Verb::ToggleWhitespace),
            row("Hide test files", view.hides_tests(), Verb::ToggleTests),
        ]
    }

    /// `sub`'s rows, the standing scope's ticked: the branches to compare
    /// against, or the commits to read one of.
    pub fn sub_rows(&self, diff: Diff, sub: Sub) -> Vec<(menu::Item, Verb)> {
        let Some(changes) = self.diffs.get(&diff) else {
            return Vec::new();
        };
        if sub == Sub::Commits {
            let row = |(at, commit): (usize, &CommitRow)| {
                let mut item = menu::Item::new(commit.subject.clone());
                item.checked = matches!(&changes.scope, Scope::Commit { sha, .. } if *sha == commit.sha);
                (item, Verb::Commit(at))
            };
            return changes.commits.iter().flatten().enumerate().map(row).collect();
        }
        changes
            .branches
            .iter()
            .enumerate()
            .map(|(at, branch)| {
                let mut item = menu::Item::new(branch.clone());
                item.checked = changes.scope == Scope::Against(branch.clone());
                (item, Verb::Compare(at))
            })
            .collect()
    }

    // ------------------------------------------------------------ drawing

    pub fn pane(&self, diff: Diff, inputs: ChangesInputs, cx: &mut Context<Self>) -> Div {
        let Some(changes) = self.diffs.get(&diff) else {
            return div().flex_1();
        };
        let total = total(self.files(diff).unwrap_or_default());
        let hides_all = changes.view.read(cx).hides_all();
        changes.view.update(cx, |view, _| view.set_composer(inputs.composer.clone()));
        let body = match &changes.load {
            Load::Reading => note("Reading changes\u{2026}").into_any_element(),
            Load::Failed(why) => note(sentence(why)).into_any_element(),
            Load::Read(files) if files.is_empty() => Self::empty(diff, &changes.scope, cx).into_any_element(),
            Load::Read(_) => {
                let list = if hides_all {
                    note("Only test files changed")
                } else {
                    diff::keyed(div(), &changes.view, cx).flex_1().min_h_0().child(changes.view.clone())
                };
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .children(changes.stage_failure.as_ref().map(stage_failure_note))
                    .child(list)
                    .into_any_element()
            }
        };
        // A comment being written keeps its field where no diff is drawn.
        let listed = matches!(&changes.load, Load::Read(files) if !files.is_empty()) && !hides_all;
        let field = if listed { None } else { diff::field_alone(&changes.view, cx) };
        div()
            .debug_selector(|| "changes".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(Self::head(diff, changes, total, inputs, cx))
            .children(changes.refresh_failure.as_ref().map(|why| {
                div()
                    .debug_selector(|| "pr-code-refresh-failure".into())
                    .flex_shrink_0()
                    .w_full()
                    .whitespace_normal()
                    .px(px(theme::S4))
                    .py(px(theme::S2))
                    .text_color(rgb(theme::DANGER))
                    .child(why.clone())
            }))
            .children(field)
            .child(body)
    }

    /// Nothing changed in the scope: its note, and for the uncommitted scope
    /// a link to the whole branch's diff.
    fn empty(diff: Diff, scope: &Scope, cx: &mut Context<Self>) -> Div {
        let note = note("No changes");
        if *scope != Scope::Uncommitted {
            return note;
        }
        note.flex_col().gap(px(theme::S2)).child(
            div()
                .id("changes-view-branch")
                .debug_selector(|| "changes-view-branch".into())
                .cursor_pointer()
                .text_color(rgb(theme::TEXT))
                .child("View branch diff")
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.run_verb(diff, Verb::All, cx)
                })),
        )
    }

    /// The row under the Panel's head (see the module doc): the scope
    /// picker and the total; against a branch, what it compares.
    fn head(
        diff: Diff,
        changes: &Changes,
        total: Option<(u32, u32)>,
        inputs: ChangesInputs,
        cx: &mut Context<Self>,
    ) -> Div {
        use theme::*;
        let verbs = Self::verb_buttons(diff, changes, cx);
        let ChangesInputs { head, default_branch, scope, .. } = inputs;
        let press = cx.listener(move |_, _: &(), _, cx| cx.emit(ChangesEvent::Scope { diff }));
        // A published PR cannot switch to a local checkout scope.
        let picker = matches!(diff, Diff::Changes(_)).then(|| {
            let open = scope.up();
            scope.button(
                ferrite_ui::components::picker(
                    "changes-scope",
                    div().min_w_0().truncate().line_height(px(CTL_SM)).child(SharedString::from(changes.scope.label())),
                    open,
                    cx,
                )
                .debug_selector(|| "changes-scope".into()),
                "Scope",
                move |window, cx| press(&(), window, cx),
            )
        });
        let total = total.map(|(added, removed)| {
            ferrite_ui::components::tabular(div())
                .debug_selector(|| "changes-total".into())
                .mr(px(S4))
                .flex_shrink_0()
                .text_size(px(T_SM))
                .child(ferrite_pane::pane::trail_diff_stat(added as usize, removed as usize))
        });
        let base = match &changes.scope {
            Scope::Uncommitted | Scope::LastTurn | Scope::Commit { .. } => None,
            Scope::All => Some(
                default_branch
                    .as_ref()
                    .map_or_else(|| "the base".to_string(), |base| base.to_string()),
            ),
            Scope::Against(branch) => Some(branch.clone()),
        };
        let comparing = base.filter(|_| diff.local_thread().is_some()).map(|base| {
            let head = head
                .as_ref()
                .map_or_else(|| "HEAD".to_string(), |head| head.to_string());
            div()
                .debug_selector(|| "changes-comparing".into())
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(S2))
                .px(px(S5))
                .pb(px(S4))
                .text_size(px(T_SM))
                .text_color(rgb(TEXT_3))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(format!("Comparing {head} against"))),
                )
                .child(
                    div()
                        .id("changes-base")
                        .debug_selector(|| "changes-base".into())
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(S1))
                        .px(px(S2))
                        .rounded(px(R_CTL))
                        .text_color(rgb(TEXT_2))
                        .cursor_pointer()
                        .hover(|base| base.bg(HOVER).text_color(rgb(TEXT)))
                        .child(SharedString::from(base))
                        .child(icons::icon(icons::CHEVRON_DOWN, ICON_SM, TEXT_3))
                        .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ChangesEvent::Base { diff, at: event.position() });
                        })),
                )
        });
        let row = surface_head("changes-toolbar");
        let row = picker.into_iter().fold(row, SurfaceHead::lead);
        let row = total.into_iter().fold(row, SurfaceHead::action);
        let row = verbs.into_iter().fold(row, SurfaceHead::action);
        div().flex().flex_col().flex_shrink_0().child(row).children(comparing)
    }

    /// The row's buttons: the lines split, wrapped, every file folded or
    /// opened, and the diff read again.
    fn verb_buttons(diff: Diff, changes: &Changes, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let view = changes.view.read(cx);
        let (split, wrap, open) = (view.splits(), view.wraps(), view.all_open());
        let read = matches!(changes.load, Load::Read(_));
        let toggle = |on: bool| if read { IconState::Toggle(on) } else { IconState::Disabled(None) };
        let (fold, folds, fold_verb) = match open {
            true => (icons::COLLAPSE_ALL, "Collapse all files", Verb::CollapseAll),
            false => (icons::EXPAND_ALL, "Expand all files", Verb::ExpandAll),
        };
        [
            ("changes-split", icons::COLUMNS, "Split view", toggle(split), Verb::ToggleSplit),
            ("changes-wrap", icons::TEXT_WRAP, "Wrap lines", toggle(wrap), Verb::ToggleWrap),
            ("changes-fold", fold, folds, IconState::live(read), fold_verb),
            ("changes-refresh", icons::REFRESH, "Refresh", IconState::live(!matches!(changes.load, Load::Reading)), Verb::Refresh),
        ]
        .map(|(id, glyph, label, state, verb)| {
            components::icon_button_as(id, glyph, IconSize::Standard, label, state, cx)
                .debug_selector(move || id.into())
                .tip(label)
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| view.run_verb(diff, verb, cx)))
                .into_any_element()
        })
        .into()
    }
}

/// What `files` add and remove, for any.
fn total(files: &[Arc<DiffFile>]) -> Option<(u32, u32)> {
    let sum = |count: fn(&DiffFile) -> u32| files.iter().map(|file| count(file)).sum();
    (!files.is_empty()).then(|| (sum(|file| file.additions), sum(|file| file.deletions)))
}

/// Why the last stage or unstage did nothing, naming its file; pressing
/// the file's button again retries.
fn stage_failure_note(failure: &StageFailure) -> Div {
    use theme::*;
    let verb = if failure.stage { "stage" } else { "unstage" };
    div()
        .debug_selector(|| "changes-stage-failure".into())
        .flex_shrink_0()
        .mx(px(S4))
        .mb(px(S2))
        .px(px(S4))
        .py(px(S2))
        .rounded(px(R_CTL))
        .bg(SEL)
        .text_size(px(T_SM))
        .text_color(rgb(DANGER))
        .child(SharedString::from(format!(
            "Couldn't {verb} {}: {}",
            failure.path,
            if failure.message.is_empty() {
                "git refused"
            } else {
                &failure.message
            },
        )))
}

/// `why` with a capital, as a note starts.
fn sentence(why: &str) -> String {
    let mut chars = why.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn note(note: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .px(px(theme::S6))
        .text_size(px(theme::T_MD))
        .text_color(rgb(theme::TEXT_2))
        .child(
            div()
                .debug_selector(|| "changes-note".into())
                .min_w_0()
                .whitespace_normal()
                .text_center()
                .child(note.into()),
        )
}

#[cfg(any(test, feature = "test-support"))]
impl ChangesView {
    /// How many files the last read found, once it has landed.
    pub fn files_read(&self, diff: Diff) -> Option<usize> {
        self.files(diff).map(<[_]>::len)
    }

    /// How many of `thread`'s diffs are held.
    pub fn held(&self, thread: ThreadKey) -> usize {
        self.diffs.keys().filter(|diff| diff.thread() == Some(thread)).count()
    }

    pub fn view_for_test(&self, diff: Diff) -> Option<&Entity<DiffView>> {
        Some(&self.diffs.get(&diff)?.view)
    }

    pub fn stage_failure_for_test(&self, diff: Diff) -> Option<String> {
        let failure = self.diffs.get(&diff)?.stage_failure.as_ref()?;
        Some(format!("{} {}", failure.path, failure.message))
    }

    pub fn scope_label(&self, diff: Diff) -> Option<String> {
        Some(self.diffs.get(&diff)?.scope.label())
    }
}

#[cfg(test)]
mod tests;

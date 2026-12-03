//! The Review (ADR 0021): herdr-reviewr's review, vendored
//! (`ferrite_reviewr`), drawn as the prototype's `.reader` beside the
//! Thread. Its head (`ReviewView::head`, which the slot holding it places
//! as its drag handle) names it, then its scopes — the uncommitted work,
//! the branch against its base, the last turn, the branch's commits — and
//! the branch's pull request (`PR`), what the shown diff adds up to, and
//! the close.
//!
//! Under the head, each changed file's row: its path and its `+N −N`, the
//! first file open and the rest folded; a press, or ⏎ on it, opens or
//! folds one. An open file shows its rows as the vendored diff model builds
//! them, on one gutter (the line's number, the old one for a removed line,
//! and its sign), washed added or removed; a line too long for the slot
//! wraps under its code (never cut); a long unchanged run folds (`⋯ N
//! lines`: a press, or ⏎ on it, opens it). A press picks a row, a
//! shift-press or a drag stretches the pick within its file; ↑↓ and ⇧↑↓ do
//! the same from the keys, the first ↓ picking the first line. The pick is
//! drawn while the Review holds the keyboard. A right-click asks the cockpit
//! for the slot's context menu (`MenuAsked`). `c` (or ⏎, or the pick's
//! comment button) opens a field under it; ⏎ there adds the comment to the
//! Pane's Composer, where it waits for the next send
//! (`ferrite_reviewr::ferrite::attach`), and the comment hangs under its
//! lines as a card. ⌫ (or a card's `×`) takes back the latest comment under
//! the pick.
//!
//! `/` searches the checkout — file names and lines, by the vendored
//! `fff-search` — and a result opens its file whole (the file view), whose
//! lines take comments too; esc goes back to the diff. ⌘F finds in the
//! rows shown. `m` renders each Markdown file's new side. `p` shows the
//! pull request, as its forge's CLI reads it. `a` lists every file of the
//! checkout as reviewr's tree (the scope's changed files marked), whose
//! files open whole. ⇧B picks the base the branch scope reads against
//! (reviewr's base picker: the branches, filtered as typed, or any
//! revision typed), and shows the branch scope over it. The commits scope
//! first lists the branch's commits, newest first: ↑↓ or a press picks
//! one, ⇧↑↓ or a shift-press stretches the pick to a run of them, ⏎ (or the
//! press) reviews the pick — a run's changes together — and the scope again
//! goes back to the list. The cockpit reads each of these where the
//! checkout is (`cockpit/beside.rs`) and hands it over; each is a snapshot,
//! read again on `r`.

use std::collections::HashSet;
use std::ops::Range;

use ferrite_core::protocol::{
    ReviewPullRequest, WireCheckStatus, WireMerge, WirePr, WirePrComment, WirePrCommentKind,
    WirePrState, WireSync,
};
use ferrite_reviewr::diff::{FileDiff, Row};
use ferrite_reviewr::ferrite::{self as reviewr, Bases, FileSides};
use ferrite_reviewr::file_list::{self, Entry as TreeEntry, RowKind};
use ferrite_reviewr::git::{abbreviate_oid, CommitRow, WorktreeEntry};
use ferrite_reviewr::model::{ChangedFile, Comment as ReviewComment, CommitPick, Rev, Scope};
use ferrite_reviewr::search::SearchResults;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, HighlightStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, ScrollHandle, SharedString, StyledText, Window,
};

use ferrite_pane::composer::{Composer, Edited, Role};
use ferrite_pane::pane::Grid;
use ferrite_ui::components::{self, ContextPress as _, IconSize, IconState, Tip as _};
use ferrite_ui::file_row::{file_row, FileRowState};
use ferrite_ui::icons;
use ferrite_ui::pointer::Pointer as _;
use ferrite_ui::pull_request::review_verdict;
use ferrite_ui::theme::*;

gpui::actions!(
    review,
    [
        // In the `Review` context: walk and stretch the pick, comment on
        // it or take a comment back, step or reread the scope, search the
        // checkout, render Markdown, show the pull request, list every
        // file, pick the branch's base, go back or close the slot.
        Next,
        Previous,
        ExtendNext,
        ExtendPrevious,
        Comment,
        Uncomment,
        NextScope,
        Reread,
        Search,
        ToggleMarkdown,
        ShowPullRequest,
        AllFiles,
        PickBase,
        Close,
        // In the comment field's `ReviewComment` context.
        SaveComment,
        CancelComment,
        // In the search field's `ReviewSearch` context.
        OpenFound,
        CloseSearch,
        // In the base field's `ReviewBase` context.
        ChooseBase,
        CloseBases,
    ]
);

/// The key context the Review's keys are bound in.
const KEY_CONTEXT: &str = "Review";

/// The gutter's number, in digits at least: the prototype's `  41 -`.
const GUTTER_DIGITS: usize = 4;

/// The operator picked another scope; the cockpit loads it and calls
/// `show` (`show_commits` for the commits scope).
pub struct ScopePicked(pub Scope);

/// The operator picked one of the listed commits, or a run of them; the
/// cockpit loads the pick's diff and calls `show`.
pub struct CommitPicked(pub CommitPick);

/// The search field reads `0`; the cockpit searches the checkout and calls
/// `show_found`.
pub struct Searched(pub String);

/// The operator opened file `path` of the checkout; the cockpit reads it
/// and calls `show_file`.
pub struct FileOpened {
    pub path: String,
}

/// The operator asked for the pull request; the cockpit reads it and calls
/// `show_pr`.
pub struct PrAsked;

/// The operator asked for every file of the checkout; the cockpit reads
/// them and calls `show_tree`.
pub struct FilesAsked;

/// The operator opened the base picker; the cockpit reads the bases and
/// calls `show_bases`.
pub struct BasesAsked;

/// The operator picked the branch scope's base; the cockpit writes the
/// pick and, once written, reads the branch scope again.
pub struct BasePicked(pub String);

/// The operator right-clicked row `line` (the pick holds it); the cockpit
/// opens the slot's context menu `at` the pointer.
pub struct MenuAsked {
    pub at: Point<Pixels>,
    pub line: usize,
}

/// The operator pressed the head's close; the cockpit closes the slot.
pub struct CloseAsked;

/// One file as the slot draws it: the vendored model's rows, what it adds
/// up to, and its new side for the Markdown view.
struct ReviewFile {
    diff: FileDiff,
    additions: u32,
    deletions: u32,
    new: Option<String>,
    /// The change the scope read; `None` for a file opened whole.
    changed: Option<ChangedFile>,
}

impl ReviewFile {
    fn of(sides: FileSides) -> Self {
        Self {
            diff: sides.rows(),
            additions: sides.file.additions,
            deletions: sides.file.deletions,
            new: sides.sides.ok().map(|(_, new)| new),
            changed: Some(sides.file),
        }
    }

    fn is_markdown(&self) -> bool {
        std::path::Path::new(&self.diff.path)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
            })
    }
}

/// A file opened whole from a search: its path, the line a found line
/// names, and its rows once read.
struct FileView {
    path: String,
    line: Option<u64>,
    file: Option<ReviewFile>,
}

/// The search over the slot: its field, the results for the query it last
/// ran, and the result the arrows are on.
struct SearchPanel {
    field: Entity<Composer>,
    results: Option<Result<SearchResults, String>>,
    pick: usize,
    _edited: gpui::Subscription,
}

impl SearchPanel {
    /// The results as rows: each path match, then each line match.
    fn rows(&self) -> Vec<Found> {
        let Some(Ok(results)) = &self.results else {
            return Vec::new();
        };
        let files = results.files.iter().map(|hit| Found {
            path: hit.path.clone(),
            line: None,
            text: None,
            matched: spans(&hit.path, &hit.spans),
        });
        let code = results.code.iter().map(|hit| Found {
            path: hit.path.clone(),
            line: Some(hit.line),
            text: Some(hit.text.clone()),
            matched: spans(&hit.text, &hit.spans),
        });
        files.chain(code).collect()
    }
}

/// Every file of the checkout (`a`), as reviewr's tree: its entries once
/// read, the directories flipped from collapsed, and the row the arrows
/// are on.
struct TreePanel {
    entries: Option<Result<Vec<TreeEntry>, String>>,
    toggled: HashSet<String>,
    pick: usize,
    scroll: ScrollHandle,
}

impl TreePanel {
    fn rows(&self) -> Vec<file_list::Row> {
        match &self.entries {
            Some(Ok(entries)) => file_list::build(entries, &self.toggled, false),
            _ => Vec::new(),
        }
    }
}

/// The base picker (⇧B): its filter field, the bases once read, and the
/// row the arrows are on among those the filter keeps.
struct BasePanel {
    field: Entity<Composer>,
    bases: Option<Result<Bases, String>>,
    pick: usize,
    _edited: gpui::Subscription,
}

impl BasePanel {
    /// The rows the field's words keep, best first.
    fn visible(&self, cx: &gpui::App) -> Vec<usize> {
        match &self.bases {
            Some(Ok(bases)) => reviewr::filter_bases(&bases.rows, self.field.read(cx).text()),
            _ => Vec::new(),
        }
    }
}

/// One search result row.
#[derive(Clone)]
struct Found {
    path: String,
    line: Option<u64>,
    text: Option<String>,
    /// What the engine matched: in the line's words for a line, else in
    /// the path.
    matched: Vec<Range<usize>>,
}

/// The engine's byte spans into `text` as ranges, any that do not fall on
/// its characters dropped.
fn spans(text: &str, spans: &[(u32, u32)]) -> Vec<Range<usize>> {
    spans
        .iter()
        .map(|&(start, end)| start as usize..end as usize)
        .filter(|range| {
            range.start < range.end
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        })
        .collect()
}

/// One line of the list: a file's row, or a row of an open file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    File(usize),
    Row { file: usize, row: usize },
}

impl Line {
    fn file(self) -> usize {
        match self {
            Line::File(file) | Line::Row { file, .. } => file,
        }
    }
}

/// One drawn child of the list: a line (its index in `lines`), an open
/// file's notice in place of its rows, or an open Markdown file rendered.
#[derive(Clone, Copy)]
enum Child {
    Line(usize),
    Notice(usize),
    Markdown(usize),
}

/// A run of picked lines: where it was started (`anchor`) and where it
/// ends now (`head`), both indices into `lines`. A run of rows never
/// leaves the file it started in; a file's row is picked alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    fn at(line: usize) -> Self {
        Self {
            anchor: line,
            head: line,
        }
    }

    fn first(self) -> usize {
        self.anchor.min(self.head)
    }

    fn last(self) -> usize {
        self.anchor.max(self.head)
    }

    fn contains(self, line: usize) -> bool {
        (self.first()..=self.last()).contains(&line)
    }
}

pub struct ReviewView {
    /// The Pane's own prompt: where comments gather, and are read back to
    /// mark the lines they are about.
    composer: Entity<Composer>,
    /// The size and line the diff reads at: `T_SM` on the prototype's 1.7
    /// at the Standard reading size, following the operator's zoom.
    grid: Grid,
    focus: FocusHandle,
    /// The Review holds the keyboard, as this frame found it: the pick is
    /// drawn only then.
    focused: bool,
    scroll: ScrollHandle,
    scope: Scope,
    /// The scope's files; `None` while they are being read.
    diff: Option<Vec<ReviewFile>>,
    /// Why the scope (or the file, or the pull request) could not be read.
    error: Option<String>,
    /// A file opened whole, shown in the diff's place.
    file: Option<FileView>,
    /// The pull request is shown in the diff's place.
    pr_open: bool,
    /// The pull request; `None` while it is being read.
    pr: Option<ReviewPullRequest>,
    /// Markdown files read rendered rather than as rows.
    markdown: bool,
    /// The files shown open, by path. A read that finds none open opens
    /// its first.
    open: HashSet<String>,
    /// The list's lines, in drawing order.
    lines: Vec<Line>,
    /// What the list draws, in order, and the child each line is.
    children: Vec<Child>,
    child_of: Vec<usize>,
    /// The gutter's number in digits: wide enough for every shown file's
    /// longest, so every file's gutter lines up.
    gutter: usize,
    selection: Option<Selection>,
    /// A press on a line is held: dragging over lines stretches the pick.
    dragging: bool,
    /// The comment being written under the pick.
    editor: Option<Entity<Composer>>,
    /// The commits scope's list; `None` while it is being read.
    commits: Option<Vec<CommitRow>>,
    /// The listed commit the arrows are on.
    commit_pick: usize,
    /// Where a run of listed commits started (⇧↑↓, shift-click): the run
    /// is every commit from it to `commit_pick`.
    commit_anchor: Option<usize>,
    /// The commits under review; `None` while the list shows.
    commit: Option<CommitPick>,
    search: Option<SearchPanel>,
    /// Every file, listed in the diff's place.
    tree: Option<TreePanel>,
    /// The base picker, over the slot.
    bases: Option<BasePanel>,
    /// Find in the rows shown (⌘F).
    find: Option<ferrite_pane::find::Find>,
    /// Native text for the Markdown view.
    rich: ferrite_pane::rich::TextCache,
}

impl EventEmitter<ScopePicked> for ReviewView {}
impl EventEmitter<CommitPicked> for ReviewView {}
impl EventEmitter<Searched> for ReviewView {}
impl EventEmitter<FileOpened> for ReviewView {}
impl EventEmitter<PrAsked> for ReviewView {}
impl EventEmitter<MenuAsked> for ReviewView {}
impl EventEmitter<FilesAsked> for ReviewView {}
impl EventEmitter<BasesAsked> for ReviewView {}
impl EventEmitter<BasePicked> for ReviewView {}
impl EventEmitter<CloseAsked> for ReviewView {}

/// The diff's grid at reading size `reading`.
fn diff_grid(reading: ferrite_core::settings::ReadingSize) -> Grid {
    let size = answer_text_size(reading) - TX_BLOCK_STEP;
    Grid {
        size,
        line: diff_line_height(size),
    }
}

impl ReviewView {
    pub fn new(
        composer: Entity<Composer>,
        scope: Scope,
        reading: ferrite_core::settings::ReadingSize,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            composer,
            grid: diff_grid(reading),
            focus: cx.focus_handle(),
            focused: false,
            scroll: ScrollHandle::new(),
            scope,
            diff: None,
            error: None,
            file: None,
            pr_open: false,
            pr: None,
            markdown: false,
            open: HashSet::new(),
            lines: Vec::new(),
            children: Vec::new(),
            child_of: Vec::new(),
            gutter: GUTTER_DIGITS,
            selection: None,
            dragging: false,
            editor: None,
            commits: None,
            commit_pick: 0,
            commit_anchor: None,
            commit: None,
            search: None,
            tree: None,
            bases: None,
            find: None,
            rich: ferrite_pane::rich::TextCache::default(),
        }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The commits under review, if any are.
    pub fn commit(&self) -> Option<&CommitPick> {
        self.commit.as_ref()
    }

    /// The file open whole, if one is.
    pub fn file_open(&self) -> Option<&str> {
        self.file.as_ref().map(|file| file.path.as_str())
    }

    /// Whether the search is open: its answers still land.
    pub fn searching(&self) -> bool {
        self.search.is_some()
    }

    /// Whether the pull request is shown.
    pub fn pr_open(&self) -> bool {
        self.pr_open
    }

    /// Whether every file is listed: its answer still lands.
    pub fn tree_open(&self) -> bool {
        self.tree.is_some()
    }

    /// Whether the base picker is open: its answer still lands.
    pub fn bases_open(&self) -> bool {
        self.bases.is_some()
    }

    /// The commits scope's list has been read: show it, the newest picked.
    pub fn show_commits(&mut self, commits: Vec<CommitRow>, cx: &mut Context<Self>) {
        self.commits = Some(commits);
        self.commit_pick = 0;
        self.commit_anchor = None;
        self.error = None;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Whether the commits scope lists commits rather than one's diff.
    fn listing_commits(&self) -> bool {
        self.scope == Scope::Commits && self.commit.is_none() && self.showing_diff()
    }

    /// Whether the scope's diff is what the slot shows.
    fn showing_diff(&self) -> bool {
        !self.pr_open && self.file.is_none() && self.tree.is_none()
    }

    /// The listed commits the pick spans, newest first: the run from the
    /// anchor, else the one the arrows are on.
    fn commit_run(&self) -> Range<usize> {
        let anchor = self.commit_anchor.unwrap_or(self.commit_pick);
        anchor.min(self.commit_pick)..anchor.max(self.commit_pick) + 1
    }

    /// Move the commit pick to `index`; `extend` stretches it to a run
    /// from where it was.
    fn move_commit_pick(&mut self, index: usize, extend: bool) {
        self.commit_anchor = match extend {
            true => self.commit_anchor.or(Some(self.commit_pick)),
            false => None,
        };
        self.commit_pick = index;
    }

    /// Review the picked commits: their diff when it is read.
    fn open_commits(&mut self, cx: &mut Context<Self>) {
        let run = self.commit_run();
        let Some(listed) = self.commits.as_ref().and_then(|commits| commits.get(run)) else {
            return;
        };
        let (Some(newest), Some(oldest)) = (listed.first(), listed.last()) else {
            return;
        };
        let pick = CommitPick {
            oldest: oldest.sha.clone(),
            newest: newest.sha.clone(),
        };
        self.commit = Some(pick.clone());
        self.diff = None;
        self.error = None;
        self.open.clear();
        self.rebuild();
        cx.emit(CommitPicked(pick));
        cx.notify();
    }

    /// The words for the commits under review: the commit's id and
    /// subject, or a run's ends and length.
    fn commit_label(&self, pick: &CommitPick) -> String {
        let listed = self.commits.as_deref().unwrap_or_default();
        let index = |sha: &str| listed.iter().position(|commit| commit.sha == sha);
        if pick.is_single() {
            let subject = index(&pick.newest).map_or("", |i| listed[i].subject.as_str());
            return format!("{} {subject}", abbreviate_oid(&pick.newest));
        }
        let range = format!(
            "{}..{}",
            abbreviate_oid(&pick.oldest),
            abbreviate_oid(&pick.newest)
        );
        match (index(&pick.newest), index(&pick.oldest)) {
            (Some(newest), Some(oldest)) => {
                format!("{range} \u{b7} {} commits", oldest - newest + 1)
            }
            _ => range,
        }
    }

    /// The operator changed the reading size: the rows follow it.
    pub fn set_reading(
        &mut self,
        reading: ferrite_core::settings::ReadingSize,
        cx: &mut Context<Self>,
    ) {
        let grid = diff_grid(reading);
        if grid != self.grid {
            self.grid = grid;
            cx.notify();
        }
    }

    /// The handle holding the keyboard in this review — a field of it, or
    /// the review itself — so the cockpit keeps it there.
    pub fn held_focus(&self, window: &Window, cx: &gpui::App) -> Option<FocusHandle> {
        let fields = [
            self.editor.as_ref().map(|editor| editor.focus_handle(cx)),
            self.search
                .as_ref()
                .map(|search| search.field.focus_handle(cx)),
            self.bases
                .as_ref()
                .map(|bases| bases.field.focus_handle(cx)),
        ];
        if self
            .find
            .as_ref()
            .is_some_and(|find| find.holds_focus(window, cx))
        {
            return window.focused(cx);
        }
        fields
            .into_iter()
            .flatten()
            .chain([self.focus.clone()])
            .find(|focus| focus.is_focused(window))
    }

    /// `scope`'s files have been read: list them, the first open unless
    /// some already are, nothing picked — once back from a file open
    /// meanwhile.
    pub fn show(&mut self, scope: Scope, files: Vec<FileSides>, cx: &mut Context<Self>) {
        self.scope = scope;
        let files: Vec<ReviewFile> = files.into_iter().map(ReviewFile::of).collect();
        let shown: HashSet<&str> = files.iter().map(|file| file.diff.path.as_str()).collect();
        self.open.retain(|path| shown.contains(path.as_str()));
        if self.open.is_empty() {
            self.open
                .extend(files.first().map(|file| file.diff.path.clone()));
        }
        self.diff = Some(files);
        self.error = None;
        if self.file.is_none() {
            self.editor = None;
            self.selection = None;
            self.rebuild();
            self.scroll.scroll_to_item(0);
        }
        cx.notify();
    }

    /// File `path` has been read: show it whole, at the found line.
    pub fn show_file(&mut self, path: &str, text: String, cx: &mut Context<Self>) {
        let Some(view) = self.file.as_mut().filter(|view| view.path == path) else {
            return;
        };
        view.file = Some(ReviewFile {
            diff: reviewr::file_rows(path, &text),
            additions: 0,
            deletions: 0,
            new: Some(text),
            changed: None,
        });
        let line = view.line;
        self.error = None;
        self.editor = None;
        self.rebuild();
        let at = line.and_then(|line| {
            (0..self.lines.len()).find(|at| {
                self.row_of(*at)
                    .is_some_and(|row| row.new_no() == Some(line as u32))
            })
        });
        self.selection = at.map(Selection::at);
        if let Some(at) = at {
            self.scroll_to(at);
        }
        cx.notify();
    }

    /// The pull request has been read.
    pub fn show_pr(&mut self, pr: ReviewPullRequest, cx: &mut Context<Self>) {
        self.pr = Some(pr);
        self.error = None;
        cx.notify();
    }

    /// A search has answered `query`: shown while the field still reads it.
    pub fn show_found(
        &mut self,
        query: &str,
        results: Result<SearchResults, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.field.read(cx).text() != query {
            return;
        }
        search.results = Some(results);
        search.pick = 0;
        cx.notify();
    }

    /// Every file of the checkout has been read: listed as a tree, the
    /// scope's changed files marked.
    pub fn show_tree(
        &mut self,
        listed: Result<Vec<WorktreeEntry>, String>,
        cx: &mut Context<Self>,
    ) {
        let changed: Vec<ChangedFile> = self
            .diff
            .iter()
            .flatten()
            .filter_map(|file| file.changed.clone())
            .collect();
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        tree.entries = Some(listed.map(|listed| reviewr::all_files_entries(listed, &changed)));
        tree.pick = 0;
        cx.notify();
    }

    /// The bases have been read: listed under the field, the one the
    /// branch scope reads against picked.
    pub fn show_bases(&mut self, bases: Result<Bases, String>, cx: &mut Context<Self>) {
        let Some(panel) = self.bases.as_mut() else {
            return;
        };
        panel.pick = match &bases {
            Ok(bases) => bases
                .rows
                .iter()
                .position(|row| Some(&row.name) == bases.picked.as_ref())
                .unwrap_or(0),
            Err(_) => 0,
        };
        panel.bases = Some(bases);
        cx.notify();
    }

    /// What was asked could not be read: say why in its place.
    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    /// Ask for `scope` (the one shown again reads it afresh, its open files
    /// kept): the head moves at once, the diff when it is read.
    pub fn pick_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if scope != self.scope {
            self.open.clear();
        }
        self.scope = scope;
        self.diff = None;
        self.error = None;
        self.file = None;
        self.tree = None;
        self.pr_open = false;
        self.selection = None;
        self.editor = None;
        self.commits = None;
        self.commit = None;
        self.rebuild();
        cx.emit(ScopePicked(scope));
        cx.notify();
    }

    /// `r`: read again what the slot shows.
    fn reread(&mut self, cx: &mut Context<Self>) {
        if self.pr_open {
            self.open_pr(cx);
        } else if self.tree.is_some() {
            self.open_tree(cx);
        } else if let Some(path) = self.file.as_ref().map(|file| file.path.clone()) {
            let line = self.file.as_ref().and_then(|file| file.line);
            self.open_file(path, line, cx);
        } else {
            self.pick_scope(self.scope, cx);
        }
    }

    /// `p`, or the head's `PR` (or the panel's `Review PR`): the pull
    /// request, read afresh.
    pub fn open_pr(&mut self, cx: &mut Context<Self>) {
        self.tree = None;
        self.pr_open = true;
        self.pr = None;
        self.error = None;
        self.editor = None;
        cx.emit(PrAsked);
        cx.notify();
    }

    /// File `path` whole, at `line` once read.
    fn open_file(&mut self, path: String, line: Option<u64>, cx: &mut Context<Self>) {
        self.tree = None;
        self.pr_open = false;
        self.error = None;
        self.editor = None;
        self.selection = None;
        self.file = Some(FileView {
            path: path.clone(),
            line,
            file: None,
        });
        self.rebuild();
        cx.emit(FileOpened { path });
        cx.notify();
    }

    /// Esc: back from the pull request or a file to the diff. False when
    /// the diff is what shows, so the slot closes.
    fn back(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pr_open {
            self.pr_open = false;
        } else if self.tree.take().is_some() {
        } else if self.file.take().is_some() {
            self.selection = None;
            self.rebuild();
        } else {
            return false;
        }
        self.error = None;
        self.editor = None;
        cx.notify();
        true
    }

    /// The files the slot shows: the one open whole, else the scope's.
    fn files(&self) -> &[ReviewFile] {
        match &self.file {
            Some(view) => view.file.as_slice(),
            None => self.diff.as_deref().unwrap_or_default(),
        }
    }

    fn files_mut(&mut self) -> Option<&mut Vec<ReviewFile>> {
        match &mut self.file {
            Some(_) => None,
            None => self.diff.as_mut(),
        }
    }

    /// Whether file `index` shows its rows: a file opened whole always
    /// does.
    fn is_open(&self, index: usize) -> bool {
        self.file.is_some() || self.open.contains(&self.files()[index].diff.path)
    }

    /// The row line `at` is, if it is one.
    fn row_of(&self, at: usize) -> Option<&Row> {
        match self.lines.get(at)? {
            Line::Row { file, row } => Some(&self.files()[*file].diff.rows[*row]),
            Line::File(_) => None,
        }
    }

    /// The first row that is not a fold.
    fn first_content(&self) -> Option<usize> {
        (0..self.lines.len()).find(|at| self.row_of(*at).is_some_and(Row::is_content))
    }

    /// Lay the shown files out as lines again: each file's row, and an open
    /// file's rows (or its notice, or its Markdown) under it.
    fn rebuild(&mut self) {
        let mut lines = Vec::new();
        let mut children = Vec::new();
        let mut child_of = Vec::new();
        let mut line = |lines: &mut Vec<Line>, children: &mut Vec<Child>, it: Line| {
            child_of.push(children.len());
            children.push(Child::Line(lines.len()));
            lines.push(it);
        };
        for (index, file) in self.files().iter().enumerate() {
            line(&mut lines, &mut children, Line::File(index));
            if !self.is_open(index) {
                continue;
            }
            if file.diff.notice.is_some() {
                children.push(Child::Notice(index));
            } else if self.markdown && file.is_markdown() && file.new.is_some() {
                children.push(Child::Markdown(index));
            } else {
                for row in 0..file.diff.rows.len() {
                    line(&mut lines, &mut children, Line::Row { file: index, row });
                }
            }
        }
        let longest = self
            .files()
            .iter()
            .map(|file| rows_max_number(&file.diff.rows))
            .max()
            .unwrap_or(0);
        self.gutter = GUTTER_DIGITS.max(longest.to_string().len());
        self.lines = lines;
        self.children = children;
        self.child_of = child_of;
        self.selection = self
            .selection
            .filter(|picked| picked.last() < self.lines.len());
    }

    fn scroll_to(&self, line: usize) {
        if let Some(child) = self.child_of.get(line) {
            self.scroll.scroll_to_item(*child);
        }
    }

    /// Pick `line` alone, or stretch the pick to it within its file.
    fn pick(&mut self, line: usize, extend: bool, cx: &mut Context<Self>) {
        if line >= self.lines.len() {
            return;
        }
        let picked = match self.selection {
            Some(selection) if extend => self.extend(selection, line),
            _ => Selection::at(line),
        };
        if self.selection == Some(picked) {
            return;
        }
        self.selection = Some(picked);
        self.scroll_to(picked.head);
        cx.notify();
    }

    /// `selection` with its head moved to `line`, held among its file's
    /// rows; a file's row stretches to nothing.
    fn extend(&self, selection: Selection, line: usize) -> Selection {
        let Line::Row { file, .. } = self.lines[selection.anchor] else {
            return Selection::at(line);
        };
        let in_file =
            |at: &usize| matches!(self.lines[*at], Line::Row { file: f, .. } if f == file);
        let head = if in_file(&line) {
            line
        } else if line > selection.anchor {
            (selection.anchor..self.lines.len())
                .rev()
                .find(in_file)
                .unwrap_or(selection.anchor)
        } else {
            (0..=selection.anchor)
                .find(in_file)
                .unwrap_or(selection.anchor)
        };
        Selection {
            anchor: selection.anchor,
            head,
        }
    }

    /// The picked rows; none while a file's row is picked.
    fn picked(&self) -> Option<Vec<Row>> {
        let selection = self.selection?;
        (selection.first()..=selection.last())
            .map(|at| self.row_of(at).cloned())
            .collect()
    }

    /// The picked lines as the file reads them: no signs, no numbers.
    pub fn picked_text(&self) -> Option<String> {
        let rows = self.picked()?;
        Some(
            rows.iter()
                .filter(|row| row.is_content())
                .map(Row::text)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// Where row `line` sits: its file's path, as git names it, and its
    /// number there (the old one for a removed line).
    pub fn place(&self, line: usize) -> Option<(&str, u32)> {
        let row = self.row_of(line)?;
        let number = row.new_no().or_else(|| row.old_no())?;
        Some((
            self.files()[self.lines[line].file()].diff.path.as_str(),
            number,
        ))
    }

    /// Where comments made now were read: a commit's own lines, else the
    /// worktree's.
    fn rev(&self) -> Rev {
        match (&self.commit, self.scope, &self.file) {
            (Some(pick), Scope::Commits, None) => Rev::Commit(pick.clone()),
            _ => Rev::Worktree,
        }
    }

    /// Whether `comment` belongs in what the slot shows: a diff comment in
    /// the diff it was made on, a file comment in its file.
    fn in_view(&self, comment: &ReviewComment) -> bool {
        comment.diff_anchored == self.file.is_none() && comment.rev == self.rev()
    }

    fn step(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let walk = |at: usize, len: usize| match down {
            true => (at + 1).min(len.saturating_sub(1)),
            false => at.saturating_sub(1),
        };
        if let Some(bases) = &self.bases {
            let len = bases.visible(cx).len();
            if let Some(bases) = self.bases.as_mut() {
                bases.pick = walk(bases.pick, len);
            }
            cx.notify();
            return;
        }
        if self.search.is_none() {
            if let Some(tree) = self.tree.as_mut() {
                tree.pick = walk(tree.pick, tree.rows().len());
                tree.scroll.scroll_to_item(tree.pick);
                cx.notify();
                return;
            }
        }
        if let Some(search) = self.search.as_mut() {
            search.pick = walk(search.pick, search.rows().len());
            cx.notify();
            return;
        }
        if self.pr_open {
            return;
        }
        if self.listing_commits() {
            let len = self.commits.as_ref().map_or(0, Vec::len);
            self.move_commit_pick(walk(self.commit_pick, len), extend);
            self.scroll.scroll_to_item(self.commit_pick);
            cx.notify();
            return;
        }
        let Some(selection) = self.selection else {
            if let Some(first) = self
                .first_content()
                .or((!self.lines.is_empty()).then_some(0))
            {
                self.pick(first, false, cx);
            }
            return;
        };
        self.pick(walk(selection.head, self.lines.len()), extend, cx);
    }

    /// Open the fold at line `at`: its hidden lines take its place.
    fn expand(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(Line::Row { file, row }) = self.lines.get(at).copied() else {
            return;
        };
        let Some(files) = self.files_mut() else {
            return;
        };
        let rows = &mut files[file].diff.rows;
        let Row::Fold { lines } = rows[row].clone() else {
            return;
        };
        rows.splice(row..=row, lines);
        self.rebuild();
        self.selection = Some(Selection::at(at));
        cx.notify();
    }

    /// Open or fold file `index`, its row picked.
    fn toggle_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.file.is_some() {
            return;
        }
        let path = self.files()[index].diff.path.clone();
        if !self.open.remove(&path) {
            self.open.insert(path);
        }
        self.editor = None;
        self.rebuild();
        let at = self
            .lines
            .iter()
            .position(|line| *line == Line::File(index));
        self.selection = at.map(Selection::at);
        cx.notify();
    }

    /// `c` or ⏎: review the listed commit, open the listed file, open or
    /// fold a file, open the fold, or open the comment field under the
    /// pick — the first row's, when nothing is picked.
    pub fn open_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pick) = self.tree.as_ref().map(|tree| tree.pick) {
            self.open_tree_row(pick, cx);
            return;
        }
        if self.listing_commits() {
            self.open_commits(cx);
            return;
        }
        if self.selection.is_none() {
            self.selection = self.first_content().map(Selection::at);
        }
        let Some(selection) = self.selection else {
            return;
        };
        if selection.first() == selection.last() {
            match self.lines[selection.head] {
                Line::File(index) => {
                    self.toggle_file(index, cx);
                    return;
                }
                Line::Row { .. } if !self.row_of(selection.head).is_some_and(Row::is_content) => {
                    self.expand(selection.head, cx);
                    return;
                }
                Line::Row { .. } => {}
            }
        }
        let editor = cx.new(Composer::new);
        editor.update(cx, |editor, cx| {
            editor.set_role(Role::Field(Some("ReviewComment")), cx)
        });
        // Its hint shows while it is empty: draw again as that turns.
        let empty = std::cell::Cell::new(true);
        cx.subscribe(&editor, move |_, editor, _: &Edited, cx| {
            if empty.replace(editor.read(cx).text().is_empty()) != empty.get() {
                cx.notify();
            }
        })
        .detach();
        window.focus(&editor.focus_handle(cx), cx);
        self.editor = Some(editor);
        cx.notify();
    }

    fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// ⏎ in the field: the comment joins the Composer's shelf. Blank words
    /// add nothing; the field closes either way.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(editor), Some(selection), Some(rows)) =
            (&self.editor, self.selection, self.picked())
        else {
            return;
        };
        let text = editor.read(cx).text().trim().to_string();
        let file = self.files()[self.lines[selection.first()].file()]
            .diff
            .path
            .clone();
        if let (false, Some((side, start, end, lines))) = (text.is_empty(), reviewr::anchor(&rows))
        {
            let comment = ReviewComment {
                file,
                side,
                start,
                end,
                lines,
                text,
                diff_anchored: self.file.is_none(),
                rev: self.rev(),
                replies: Vec::new(),
            };
            self.composer
                .update(cx, |composer, cx| composer.add_review_comment(comment, cx));
        }
        self.close_editor(window, cx);
    }

    /// The comments hanging under line `at`, with their ids.
    fn comments_at(&self, at: usize, cx: &gpui::App) -> Vec<(u64, ReviewComment)> {
        let Some(row) = self.row_of(at) else {
            return Vec::new();
        };
        let path = &self.files()[self.lines[at].file()].diff.path;
        let comments = self.composer.read(cx).review_comments();
        comments
            .iter()
            .enumerate()
            .filter(|(_, comment)| {
                comment.file == *path && self.in_view(comment) && reviewr::ends_at(comment, row)
            })
            .filter_map(|(index, comment)| Some((comments.id(index)?, comment.clone())))
            .collect()
    }

    /// ⌫: the latest comment hanging under the pick's last row leaves the
    /// Composer's shelf.
    fn uncomment(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.selection else {
            return;
        };
        if let Some((id, _)) = self.comments_at(selection.last(), cx).pop() {
            self.composer
                .update(cx, |composer, cx| composer.remove_review_comment(id, cx));
        }
    }

    /// `/`: the search field over the slot, holding the keyboard.
    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match &self.search {
            Some(search) => search.field.clone(),
            None => {
                let field = cx.new(|cx| {
                    let mut line = Composer::new(cx);
                    line.set_role(Role::Field(Some("ReviewSearch")), cx);
                    line.set_visible_row_limit(1, cx);
                    line
                });
                let edited = cx.subscribe(&field, |view, field, _: &Edited, cx| {
                    let query = field.read(cx).text().to_string();
                    cx.emit(Searched(query));
                    if let Some(search) = view.search.as_mut() {
                        search.pick = 0;
                    }
                });
                self.search = Some(SearchPanel {
                    field: field.clone(),
                    results: None,
                    pick: 0,
                    _edited: edited,
                });
                // An empty query lists the files the engine ranks first.
                cx.emit(Searched(String::new()));
                field
            }
        };
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// ⏎ in the search, or a press on a result: its file, whole.
    fn open_found(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = self
            .search
            .as_ref()
            .and_then(|search| search.rows().get(index).cloned())
        else {
            return;
        };
        self.close_search(window, cx);
        self.open_file(found.path, found.line, cx);
    }

    /// `a`: every file of the checkout, read afresh, in the diff's place.
    fn open_tree(&mut self, cx: &mut Context<Self>) {
        let toggled = self
            .tree
            .take()
            .map(|tree| tree.toggled)
            .unwrap_or_default();
        self.pr_open = false;
        self.file = None;
        self.error = None;
        self.editor = None;
        self.tree = Some(TreePanel {
            entries: None,
            toggled,
            pick: 0,
            scroll: ScrollHandle::new(),
        });
        cx.emit(FilesAsked);
        cx.notify();
    }

    /// ⏎ on a listed row, or a press: a directory opens or closes, a file
    /// opens whole.
    fn open_tree_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        tree.pick = index;
        let Some(row) = tree.rows().into_iter().nth(index) else {
            return;
        };
        match row.kind {
            RowKind::Dir { path, .. } => {
                if !tree.toggled.remove(&path) {
                    tree.toggled.insert(path);
                }
                cx.notify();
            }
            RowKind::File { index } => {
                let path = match &tree.entries {
                    Some(Ok(entries)) => entries[index].path.clone(),
                    _ => return,
                };
                self.open_file(path, None, cx);
            }
        }
    }

    /// ⇧B: the base picker over the slot, holding the keyboard.
    fn open_bases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            let mut line = Composer::new(cx);
            line.set_role(Role::Field(Some("ReviewBase")), cx);
            line.set_visible_row_limit(1, cx);
            line
        });
        let edited = cx.subscribe(&field, |view, _, _: &Edited, cx| {
            if let Some(bases) = view.bases.as_mut() {
                bases.pick = 0;
            }
            cx.notify();
        });
        window.focus(&field.focus_handle(cx), cx);
        self.bases = Some(BasePanel {
            field,
            bases: None,
            pick: 0,
            _edited: edited,
        });
        cx.emit(BasesAsked);
        cx.notify();
    }

    fn close_bases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bases = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// ⏎ in the base picker, or a press: the picked base, else what the
    /// field reads (a revision), becomes the branch scope's base.
    fn choose_base(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &self.bases else {
            return;
        };
        let visible = panel.visible(cx);
        let typed = panel.field.read(cx).text().trim().to_string();
        let picked = match (&panel.bases, visible.get(panel.pick)) {
            (Some(Ok(bases)), Some(&row)) => bases.rows[row].name.clone(),
            _ if !typed.is_empty() => typed,
            _ => return,
        };
        self.close_bases(window, cx);
        cx.emit(BasePicked(picked));
    }

    /// `m`: Markdown files rendered, or back to their rows.
    fn toggle_markdown(&mut self, cx: &mut Context<Self>) {
        self.markdown = !self.markdown;
        self.editor = None;
        self.rebuild();
        cx.notify();
    }

    /// ⌘F: the find bar over the rows (or the keyboard back to it).
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.find = Some(ferrite_pane::find::Find::new(cx, |view: &mut Self, cx| {
                view.refind(cx)
            }));
        }
        if let Some(find) = &self.find {
            find.focus(window, cx);
        }
        cx.notify();
    }

    /// Search the rows again for what the bar reads.
    fn refind(&mut self, cx: &mut Context<Self>) {
        let texts: Vec<String> = (0..self.lines.len())
            .map(|at| self.row_of(at).map(Row::text).unwrap_or_default())
            .collect();
        let from = self.selection.map_or(0, |picked| picked.head);
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.search(texts.iter().map(String::as_str), from, cx);
        let hit = find.active().copied();
        if let Some(hit) = hit {
            self.scroll_to(hit.unit);
        }
        cx.notify();
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let hit = self
            .find
            .as_mut()
            .and_then(|find| find.step(forward).copied());
        if let Some(hit) = hit {
            self.scroll_to(hit.unit);
            cx.notify();
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Line `at`'s find occurrences, washed.
    fn found_in(&self, at: usize, text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(find) = &self.find else {
            return Vec::new();
        };
        let active = find.active().filter(|hit| hit.unit == at);
        let washes: Vec<(Range<usize>, Paint)> = find
            .query()
            .matches(text)
            .into_iter()
            .enumerate()
            .map(|(ordinal, range)| {
                let strong = active.is_some_and(|hit| hit.ordinal == ordinal);
                (range, if strong { FIND_ACTIVE_WASH } else { FIND_MARK })
            })
            .collect();
        ferrite_pane::find::washed(Vec::new(), &washes)
    }

    /// An id unique in the window for one of this Review's controls, though
    /// each Pane's reader slot may hold a Review: its hover is its own.
    fn control_id(&self, name: String, cx: &Context<Self>) -> SharedString {
        format!("review-{}-{name}", cx.entity_id()).into()
    }

    /// The head, the prototype's `.reader .tabs`: `Review`, the scopes and
    /// `PR` as tabs, what the shown diff adds up to, and the close. The
    /// slot holding the Review places it, as its drag handle.
    pub fn head(&self, cx: &mut Context<Self>) -> Div {
        let mut tabs = div()
            .flex()
            .items_center()
            .gap(px(S1))
            .min_w_0()
            .overflow_hidden();
        let mut scope = Scope::Uncommitted;
        for _ in 0..4 {
            let this = scope;
            let id = self.control_id(format!("scope-{}", this.name()), cx);
            tabs = tabs.child(
                ferrite_ui::controls::tab(
                    id,
                    this.label(),
                    this == self.scope && self.showing_diff(),
                    cx,
                )
                .debug_selector(move || format!("review-scope-{}", this.name()))
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    view.pick_scope(this, cx);
                })),
            );
            scope = scope.cycle();
        }
        tabs = tabs.child(
            ferrite_ui::controls::tab(self.control_id("pr".into(), cx), "PR", self.pr_open, cx)
                .debug_selector(|| "review-pr-token".into())
                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    view.open_pr(cx);
                })),
        );
        // A read that failed shows no diff, so no stat of one.
        let stat = self
            .diff
            .as_ref()
            .filter(|_| self.showing_diff() && self.error.is_none())
            .map(|files| {
                let added: u32 = files.iter().map(|file| file.additions).sum();
                let removed: u32 = files.iter().map(|file| file.deletions).sum();
                components::tabular(
                    div()
                        .debug_selector(|| "review-stat".into())
                        .flex_shrink_0()
                        .mr(px(S2))
                        .text_size(px(T_SM))
                        .line_height(px(LH_SM))
                        .child(ferrite_pane::pane::trail_diff_stat(
                            added as usize,
                            removed as usize,
                        )),
                )
            });
        let close = components::icon_button(
            self.control_id("close".into(), cx),
            icons::CLOSE,
            IconSize::Standard,
            "Close the review",
            cx,
        )
        .debug_selector(|| "review-close".into())
        .tip_with_key(
            "Close the review",
            components::bound_chord_in("reader::Close", Some(ferrite_ui::keymap::READER)),
        )
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(CloseAsked)));
        div()
            .debug_selector(|| "review-head".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S1))
            .h(px(HEAD))
            .px(px(S4))
            .whitespace_nowrap()
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_MD))
            .text_color(rgb(TEXT))
            .child(
                div()
                    .flex_shrink_0()
                    .ml(px(S2))
                    .mr(px(S4))
                    .font_weight(W_LABEL)
                    .child("Review"),
            )
            .child(tabs)
            .child(div().flex_1())
            .children(stat)
            .child(close)
    }

    /// File `index`'s row at line `at` (`.frow`): its fold's chevron, its
    /// path (a rename's `old → new`) and what it adds up to; a press opens
    /// or folds it.
    fn file_line(&self, at: usize, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let file = &self.files()[index];
        let open = self.is_open(index);
        let state = if self.focused && self.selection.is_some_and(|picked| picked.contains(at)) {
            FileRowState::Picked
        } else if open {
            FileRowState::Open
        } else {
            FileRowState::Rest
        };
        let path = match &file.diff.previous_path {
            Some(previous) => format!("{previous} \u{2192} {}", file.diff.path),
            None => file.diff.path.clone(),
        };
        let id = self.control_id(format!("file-{at}"), cx);
        let mut parts = vec![
            components::fold_chevron(
                SharedString::from(format!("{id}-fold")),
                open,
                ICON_SM,
                state.ink(),
            )
            .into_any_element(),
            // A long path gives way at its start: the file name stays.
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_ellipsis_start()
                .child(SharedString::from(path))
                .into_any_element(),
        ];
        // A file opened whole, or one the model declined, counts nothing.
        if self.file.is_none() && (file.additions, file.deletions) != (0, 0) {
            parts.extend([
                components::tabular(div().flex_shrink_0().text_color(rgb(OK)))
                    .child(format!("+{}", file.additions))
                    .into_any_element(),
                components::tabular(div().flex_shrink_0().text_color(rgb(DANGER)))
                    .child(format!("\u{2212}{}", file.deletions))
                    .into_any_element(),
            ]);
        }
        file_row(id, state, parts, cx)
            .debug_selector(move || format!("review-line-{at}"))
            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                window.focus(&view.focus, cx);
                view.toggle_file(index, cx);
            }))
            .into_any_element()
    }

    /// Row `row` of file `index` at line `at` (`.diff > div`): its gutter
    /// and its code, washed added or removed, with what hangs off it: the
    /// comments that end on it and the open field.
    fn row_line(&self, at: usize, index: usize, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.files()[index].diff.rows[row];
        // The field hangs under the pick's last line whether or not the
        // pick is drawn: it holds the keyboard from the frame after it opens.
        let anchors_field = self.selection.is_some_and(|picked| picked.last() == at);
        let selection = self.selection.filter(|_| self.focused);
        let picked = selection.is_some_and(|picked| picked.contains(at));
        let last_picked = selection.is_some_and(|picked| picked.last() == at);
        let (sign, ink, wash) = match row {
            Row::Insertion { .. } => ("+", TEXT, Some(DIFF_ADD)),
            Row::Deletion { .. } => ("-", TEXT, Some(DIFF_DEL)),
            _ => (" ", TEXT_3, None),
        };
        let number = match row {
            Row::Deletion { .. } => row.old_no(),
            _ => row.new_no(),
        };
        let digits = self.gutter;
        let gutter = format!(
            "{:>digits$} {sign} ",
            number.map(|number| number.to_string()).unwrap_or_default()
        );
        let code: AnyElement = match row {
            Row::Fold { lines } => {
                let hidden = lines.len();
                SharedString::from(format!(
                    "\u{22ef} {hidden} line{}",
                    if hidden == 1 { "" } else { "s" }
                ))
                .into_any_element()
            }
            _ => {
                let text = row.text();
                let found = self.found_in(at, &text);
                // The line's own indent stands as padding, so a wrapped
                // line's rest hangs under its code rather than the gutter.
                let (indent, code, found) = hang(&text, found);
                div()
                    .pl(px(indent as f32 * self.grid.cell()))
                    .child(StyledText::new(SharedString::from(code)).with_highlights(found))
                    .into_any_element()
            }
        };
        let this = cx.entity();
        let line = div()
            .id(("review-line", at))
            .debug_selector(move || format!("review-line-{at}"))
            .relative()
            .w_full()
            .cursor_pointer()
            .when_some(wash, |line, wash| line.bg(wash))
            .when(!row.is_content(), |line| {
                line.hover_row(self.control_id(format!("fold-{at}"), cx))
            })
            .child(
                // The pick lays the selection over the wash, so a picked
                // run still reads added or removed.
                div()
                    .flex()
                    .w_full()
                    .min_h(px(self.grid.line))
                    .px(px(S6))
                    .when(picked, |cells| cells.bg(SEL))
                    .text_color(rgb(ink))
                    .child(div().flex_shrink_0().whitespace_nowrap().child(gutter))
                    .child(div().flex_1().min_w_0().whitespace_normal().child(code)),
            )
            .when(
                last_picked && self.editor.is_none() && row.is_content(),
                |line| {
                    line.child(
                        div()
                            .absolute()
                            .top_0()
                            .right(px(S2))
                            .h(px(self.grid.line))
                            .flex()
                            .items_center()
                            .child(
                                components::icon_button(
                                    self.control_id(format!("comment-{at}"), cx),
                                    icons::MESSAGE_CIRCLE,
                                    IconSize::Inline,
                                    "Comment",
                                    cx,
                                )
                                .debug_selector(|| "review-add-comment".into())
                                .tip_with_key(
                                    "Comment",
                                    components::bound_chord_in(
                                        "review::Comment",
                                        Some(KEY_CONTEXT),
                                    ),
                                )
                                .on_click(cx.listener(
                                    |view, _: &ClickEvent, window, cx| {
                                        view.open_editor(window, cx);
                                    },
                                )),
                            ),
                    )
                },
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    if view.row_of(at).is_some_and(Row::is_content) {
                        view.pick(at, event.modifiers.shift, cx);
                        view.dragging = true;
                    } else {
                        view.expand(at, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                if view.dragging && event.dragging() {
                    view.pick(at, true, cx);
                }
            }))
            // A right-click keeps a pick that holds the line, else picks it.
            .context_press(move |position, window, cx| {
                this.update(cx, |view, cx| {
                    window.focus(&view.focus, cx);
                    if !view.selection.is_some_and(|picked| picked.contains(at)) {
                        view.pick(at, false, cx);
                    }
                    cx.emit(MenuAsked {
                        at: position,
                        line: at,
                    });
                })
            });
        let mut stack = div().flex().flex_col().w_full().child(line);
        for (id, comment) in self.comments_at(at, cx) {
            stack = stack.child(self.comment_card(id, &comment, cx));
        }
        if let Some(editor) = self.editor.as_ref().filter(|_| anchors_field) {
            stack = stack.child(self.editor_card(editor.clone(), cx));
        }
        stack.into_any_element()
    }

    /// A comment's card under the line it ends on (`.cmt`): its words, and
    /// a `×` that takes it, by `id`, off the Composer's shelf.
    fn comment_card(&self, id: u64, comment: &ReviewComment, cx: &mut Context<Self>) -> AnyElement {
        let composer = self.composer.clone();
        comment_shell()
            .debug_selector(|| "review-comment".into())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(SharedString::from(comment.text.clone())),
            )
            .child(hung(
                card_door(
                    self.control_id(format!("uncomment-{id}"), cx),
                    icons::CLOSE,
                    "Remove the comment",
                    cx,
                )
                .debug_selector(|| "review-uncomment".into())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    composer.update(cx, |composer, cx| composer.remove_review_comment(id, cx));
                })),
            ))
            .into_any_element()
    }

    /// The comment being written, in a comment's card: the field, then its
    /// add and its cancel.
    fn editor_card(&self, editor: Entity<Composer>, cx: &mut Context<Self>) -> AnyElement {
        comment_shell()
            .debug_selector(|| "review-comment-field".into())
            .child(ferrite_ui::field::hinted(editor.clone(), "Add a comment", editor.read(cx).text().is_empty()))
            .child(hung(
                card_door(
                    self.control_id("comment-save".into(), cx),
                    icons::CHECK,
                    "Add the comment",
                    cx,
                )
                .debug_selector(|| "review-comment-save".into())
                .tip_with_key(
                    "Add the comment",
                    components::bound_chord_in("review::SaveComment", Some("ReviewComment")),
                )
                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| view.save(window, cx))),
            ))
            .child(hung(
                card_door(
                    self.control_id("comment-cancel".into(), cx),
                    icons::CLOSE,
                    "Cancel",
                    cx,
                )
                .debug_selector(|| "review-comment-cancel".into())
                .tip_with_key(
                    "Cancel",
                    components::bound_chord_in("review::CancelComment", Some("ReviewComment")),
                )
                .on_click(
                    cx.listener(|view, _: &ClickEvent, window, cx| view.close_editor(window, cx)),
                ),
            ))
            .into_any_element()
    }

    /// An open file whose rows the vendored model declined: why, on the
    /// code's line.
    fn notice_block(&self, index: usize) -> AnyElement {
        let message = self.files()[index]
            .diff
            .notice
            .map(|notice| sentence(notice.message()))
            .unwrap_or_default();
        div()
            .min_h(px(self.grid.line))
            .px(px(S6))
            .text_color(rgb(TEXT_3))
            .child(message)
            .into_any_element()
    }

    /// An open Markdown file's new side, rendered (`m`).
    fn markdown_block(&self, index: usize) -> AnyElement {
        let file = &self.files()[index];
        div()
            .debug_selector(move || format!("review-markdown-{index}"))
            .px(px(S6))
            .pb(px(S4))
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_TX))
            .child(ferrite_pane::rich::Markdown::new(
                format!("review-markdown-{}", file.diff.path),
                file.new.clone().unwrap_or_default(),
                self.rich.clone(),
            ))
            .into_any_element()
    }

    /// A listed commit: its short id, subject and author; a press reviews
    /// it, a shift-press the run from the pick to it.
    fn commit_row(&self, index: usize, commit: &CommitRow, cx: &mut Context<Self>) -> AnyElement {
        let state = match self.commit_run().contains(&index) {
            true => FileRowState::Picked,
            false => FileRowState::Rest,
        };
        let mut parts = vec![
            div()
                .flex_shrink_0()
                .text_color(rgb(TEXT_3))
                .child(SharedString::from(abbreviate_oid(&commit.sha)))
                .into_any_element(),
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT))
                .child(SharedString::from(commit.subject.clone()))
                .into_any_element(),
        ];
        if !commit.author.is_empty() {
            parts.push(
                div()
                    .flex_shrink_0()
                    .text_color(rgb(TEXT_3))
                    .child(SharedString::from(commit.author.clone()))
                    .into_any_element(),
            );
        }
        file_row(
            self.control_id(format!("commit-{index}"), cx),
            state,
            parts,
            cx,
        )
        .debug_selector(move || format!("review-commit-{index}"))
        .on_click(cx.listener(move |view, click: &ClickEvent, window, cx| {
            window.focus(&view.focus, cx);
            view.move_commit_pick(index, click.modifiers().shift);
            view.open_commits(cx);
        }))
        .into_any_element()
    }

    /// The list: each file's row, and an open file's rows, notice or
    /// Markdown under it, the commits under review named above them.
    fn rows_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let reviewed = self
            .commit
            .as_ref()
            .filter(|_| self.showing_diff() && self.scope == Scope::Commits)
            .map(|pick| {
                note(self.commit_label(pick)).debug_selector(|| "review-commit-reviewed".into())
            });
        list("review-lines", &self.scroll)
            .children(reviewed)
            .children(self.children.clone().into_iter().map(|child| match child {
                Child::Line(at) => match self.lines[at] {
                    Line::File(index) => self.file_line(at, index, cx),
                    Line::Row { file, row } => self.row_line(at, file, row, cx),
                },
                Child::Notice(file) => self.notice_block(file),
                Child::Markdown(file) => self.markdown_block(file),
            }))
            .font_family(FONT_CODE)
            .text_size(px(self.grid.size))
            .line_height(px(self.grid.line))
            .into_any_element()
    }

    /// The pull request: its title and facts, its checks, its
    /// conversation.
    fn pr_body(&self) -> AnyElement {
        let Some(pr) = &self.pr else {
            return note("Reading\u{2026}").into_any_element();
        };
        let pr = match &pr.pr {
            Ok(pr) => pr,
            Err(text) => {
                return note(text.clone())
                    .debug_selector(|| "review-pr-note".into())
                    .into_any_element()
            }
        };
        let meta = |text: String| {
            div()
                .font_family(FONT_CODE)
                .text_size(px(T_SM))
                .text_color(rgb(TEXT_3))
                .child(SharedString::from(text))
        };
        let mut body = div()
            .id("review-pr")
            .debug_selector(|| "review-pr".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(S2))
            .px(px(S6))
            .py(px(S4))
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_LG))
            .text_color(rgb(TEXT))
            .child(
                div()
                    .font_weight(W_LABEL)
                    .child(SharedString::from(format!("#{} {}", pr.number, pr.title))),
            )
            .child(meta(pr_facts(pr)))
            .child(meta(pr.url.clone()));
        if !pr.body.is_empty() {
            body = body.child(
                div()
                    .pt(px(S4))
                    .text_color(rgb(TEXT_2))
                    .child(SharedString::from(pr.body.clone())),
            );
        }
        if !pr.checks.is_empty() {
            body = body.child(components::section_label("Checks").pt(px(S5)).pb_0());
            for check in &pr.checks {
                let (mark, ink) = match check.status {
                    WireCheckStatus::Success => (icons::CHECK_CIRCLE, OK),
                    WireCheckStatus::Failure => (icons::X_CIRCLE, DANGER),
                    WireCheckStatus::Running | WireCheckStatus::Pending => {
                        (icons::CIRCLE_DASHED, WARN)
                    }
                    WireCheckStatus::Skipped | WireCheckStatus::Unknown => {
                        (icons::CIRCLE_MINUS, TEXT_3)
                    }
                };
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S4))
                        .child(icons::icon(mark, ICON, ink).flex_shrink_0())
                        .child(SharedString::from(check.name.clone())),
                );
            }
        }
        if !pr.comments.is_empty() {
            body = body.child(components::section_label("Conversation").pt(px(S5)).pb_0());
        }
        for (index, comment) in pr.comments.iter().enumerate() {
            let mut card = div()
                .debug_selector(move || format!("review-pr-comment-{index}"))
                .relative()
                .flex()
                .flex_col()
                .p(px(S4))
                .rounded(px(R_CTL))
                .bg(rgb(FLOAT))
                .child(components::outer_ring(R_CTL, LINE_2))
                .child(
                    div()
                        .text_color(rgb(TEXT_2))
                        .child(SharedString::from(pr_comment_head(comment))),
                )
                .when(!comment.body.is_empty(), |card| {
                    card.child(SharedString::from(comment.body.clone()))
                });
            for reply in &comment.replies {
                card = card.child(
                    div()
                        .pl(px(S5))
                        .pt(px(S2))
                        .child(
                            div()
                                .text_color(rgb(TEXT_2))
                                .child(SharedString::from(reply.author.clone())),
                        )
                        .child(SharedString::from(reply.body.clone())),
                );
            }
            body = body.child(card);
        }
        if pr.truncated {
            body = body.child(div().text_color(rgb(TEXT_3)).child("More on the forge"));
        }
        body.into_any_element()
    }

    /// The search over the slot: its field, then the results as file rows.
    fn search_body(&self, search: &SearchPanel, cx: &mut Context<Self>) -> AnyElement {
        let results: AnyElement = match &search.results {
            None => note("Searching\u{2026}").into_any_element(),
            Some(Err(error)) => note(error.clone()).into_any_element(),
            Some(Ok(_)) => {
                let rows = search.rows();
                if rows.is_empty() {
                    note("Nothing found").into_any_element()
                } else {
                    panel_list("review-found", &self.scroll)
                        .children(rows.into_iter().enumerate().map(|(index, found)| {
                            let state = match index == search.pick {
                                true => FileRowState::Picked,
                                false => FileRowState::Rest,
                            };
                            let path = match found.line {
                                Some(line) => format!("{}:{line}", found.path),
                                None => found.path.clone(),
                            };
                            let path_marks = match found.text {
                                Some(_) => Vec::new(),
                                None => components::match_highlights(&found.matched, false),
                            };
                            let mut parts = vec![
                                // A long path gives way at its start, and
                                // never past the line's words.
                                div()
                                    .when(found.text.is_some(), |path| {
                                        path.flex_shrink_0().max_w(gpui::relative(0.6))
                                    })
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_start()
                                    .child(
                                        StyledText::new(SharedString::from(path))
                                            .with_highlights(path_marks),
                                    )
                                    .into_any_element(),
                            ];
                            if let Some(text) = found.text {
                                parts.push(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(rgb(TEXT_3))
                                        .child(
                                            StyledText::new(SharedString::from(text))
                                                .with_highlights(components::match_highlights(
                                                    &found.matched,
                                                    false,
                                                )),
                                        )
                                        .into_any_element(),
                                );
                            }
                            panel_row(file_row(
                                self.control_id(format!("found-{index}"), cx),
                                state,
                                parts,
                                cx,
                            ))
                            .debug_selector(move || format!("review-found-{index}"))
                            .on_click(cx.listener(
                                move |view, _: &ClickEvent, window, cx| {
                                    view.open_found(index, window, cx);
                                },
                            ))
                        }))
                        .into_any_element()
                }
            }
        };
        panel("review-search")
            .child(field_row(
                "Search the checkout",
                search.field.clone(),
                "review-search-field",
                cx,
            ))
            .child(results)
            .into_any_element()
    }

    /// Every file as reviewr's tree: directories first, folding; a changed
    /// file in `TEXT`, a closed directory holding one marked, an ignored
    /// entry quiet.
    fn tree_body(&self, tree: &TreePanel, cx: &mut Context<Self>) -> AnyElement {
        let entries = match &tree.entries {
            None => return note("Reading\u{2026}").into_any_element(),
            Some(Err(error)) => {
                return note(format!("Can\u{2019}t list the files \u{b7} {error}"))
                    .into_any_element()
            }
            Some(Ok(entries)) => entries,
        };
        let rows = tree.rows();
        if rows.is_empty() {
            return note("No files").into_any_element();
        }
        list("review-tree", &tree.scroll)
            .children(rows.into_iter().enumerate().map(|(index, row)| {
                let picked = index == tree.pick;
                let (state, parts) = match &row.kind {
                    RowKind::Dir {
                        expanded,
                        has_change,
                        ..
                    } => {
                        let state = match (picked, *has_change && !expanded) {
                            (true, _) => FileRowState::Picked,
                            (false, true) => FileRowState::Open,
                            (false, false) => FileRowState::Rest,
                        };
                        let parts = vec![
                            components::fold_chevron(
                                self.control_id(format!("tree-fold-{index}"), cx),
                                *expanded,
                                ICON_SM,
                                state.ink(),
                            )
                            .into_any_element(),
                            SharedString::from(format!("{}/", row.name)).into_any_element(),
                        ];
                        (state, parts)
                    }
                    RowKind::File { index: entry } => {
                        let state = match (picked, entries[*entry].annotation.is_some()) {
                            (true, _) => FileRowState::Picked,
                            (false, true) => FileRowState::Open,
                            (false, false) => FileRowState::Rest,
                        };
                        let name = div()
                            .pl(px(ICON_SM + S4))
                            .child(SharedString::from(row.name.clone()));
                        (state, vec![name.into_any_element()])
                    }
                };
                file_row(
                    self.control_id(format!("tree-{index}"), cx),
                    state,
                    parts,
                    cx,
                )
                .debug_selector(move || format!("review-tree-{index}"))
                .pl(px(S6 + S5 * row.depth as f32))
                .when(row.ignored && !picked, |line| line.text_color(rgb(TEXT_3)))
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    view.open_tree_row(index, cx);
                }))
            }))
            .into_any_element()
    }

    /// The base picker over the slot: its field, then the bases it keeps,
    /// each with whether it is the base now, the default, checked out, or a
    /// revision.
    fn bases_body(&self, panel_state: &BasePanel, cx: &mut Context<Self>) -> AnyElement {
        let bases_list: AnyElement = match &panel_state.bases {
            None => note("Reading\u{2026}").into_any_element(),
            Some(Err(error)) => note(error.clone()).into_any_element(),
            Some(Ok(bases)) => {
                let visible = panel_state.visible(cx);
                if visible.is_empty() {
                    let typed = panel_state.field.read(cx).text().trim().to_string();
                    match typed.is_empty() {
                        true => note("No branches"),
                        false => note(format!("\u{23ce} reads the branch over {typed}")),
                    }
                    .into_any_element()
                } else {
                    panel_list("review-bases", &self.scroll)
                        .children(visible.into_iter().enumerate().map(|(index, row)| {
                            let base = &bases.rows[row];
                            let facts = [
                                (bases.picked.as_ref() == Some(&base.name), "base"),
                                (base.is_default, "default"),
                                (base.current, "checked out"),
                                (base.oid.is_some(), "revision"),
                            ]
                            .into_iter()
                            .filter_map(|(on, word)| on.then_some(word))
                            .collect::<Vec<_>>()
                            .join(" \u{b7} ");
                            let state = match index == panel_state.pick {
                                true => FileRowState::Picked,
                                false => FileRowState::Rest,
                            };
                            let parts = vec![
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(base.name.clone()))
                                    .into_any_element(),
                                div()
                                    .flex_shrink_0()
                                    .text_color(rgb(TEXT_3))
                                    .child(SharedString::from(facts))
                                    .into_any_element(),
                            ];
                            panel_row(file_row(
                                self.control_id(format!("base-{index}"), cx),
                                state,
                                parts,
                                cx,
                            ))
                            .debug_selector(move || format!("review-base-{index}"))
                            .on_click(cx.listener(
                                move |view, _: &ClickEvent, window, cx| {
                                    if let Some(bases) = view.bases.as_mut() {
                                        bases.pick = index;
                                    }
                                    view.choose_base(window, cx);
                                },
                            ))
                        }))
                        .into_any_element()
                }
            }
        };
        panel("review-base-picker")
            .child(field_row(
                "Base for the branch",
                panel_state.field.clone(),
                "review-base-field",
                cx,
            ))
            .child(bases_list)
            .into_any_element()
    }

    /// What the slot shows under the head.
    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(bases) = &self.bases {
            return self.bases_body(bases, cx);
        }
        if let Some(search) = &self.search {
            return self.search_body(search, cx);
        }
        if let Some(tree) = &self.tree {
            return self.tree_body(tree, cx);
        }
        if let Some(error) = &self.error {
            return note(self.error_note(error)).into_any_element();
        }
        if self.pr_open {
            return self.pr_body();
        }
        if let Some(file) = &self.file {
            return match &file.file {
                None => note("Reading\u{2026}").into_any_element(),
                Some(_) => self.rows_list(cx),
            };
        }
        if self.listing_commits() {
            return match &self.commits {
                None => note("Reading\u{2026}").into_any_element(),
                Some(commits) if commits.is_empty() => {
                    note("No commits on this branch").into_any_element()
                }
                Some(commits) => list("review-commits", &self.scroll)
                    .children(
                        commits
                            .iter()
                            .enumerate()
                            .map(|(index, commit)| self.commit_row(index, commit, cx)),
                    )
                    .into_any_element(),
            };
        }
        match &self.diff {
            None => note("Reading\u{2026}").into_any_element(),
            Some(files) if files.is_empty() => note(self.empty_note()).into_any_element(),
            Some(_) => self.rows_list(cx),
        }
    }

    /// What the slot says when a read failed. Reviewr's word for a state
    /// that is nobody's fault — no repository, no turn yet — stands as a
    /// plain sentence; anything else says what could not be read, and why.
    fn error_note(&self, error: &str) -> String {
        match error {
            "not a git repository" => "No git repository here, so nothing to review".into(),
            "waiting for the first turn" => {
                "No turn has changed the checkout yet: the last turn shows here once one does"
                    .into()
            }
            _ => {
                let what = if self.pr_open {
                    "the pull request".to_string()
                } else if let Some(file) = &self.file {
                    file.path.clone()
                } else {
                    match (self.scope, &self.commit) {
                        (Scope::Uncommitted, _) => "the uncommitted changes",
                        (Scope::Branch, _) => "the branch",
                        (Scope::LastTurn, _) => "the last turn",
                        (Scope::Commits, Some(_)) => "the commit",
                        (Scope::Commits, None) => "the branch\u{2019}s commits",
                    }
                    .to_string()
                };
                format!("Can\u{2019}t read {what} \u{b7} {error}")
            }
        }
    }

    /// What the slot says when the scope's diff is empty.
    fn empty_note(&self) -> &'static str {
        match self.scope {
            Scope::Uncommitted => "No uncommitted changes",
            Scope::Branch => "No changes on this branch",
            Scope::LastTurn => "No changes in the last turn",
            Scope::Commits => "No changes in this commit",
        }
    }
}

/// A scrolling list under the head, `selector` naming it.
fn list(selector: &'static str, scroll: &ScrollHandle) -> gpui::Stateful<Div> {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(scroll)
}

/// A panel in the list's place (the search, the base picker): its field
/// over its rows.
fn panel(selector: &'static str) -> Div {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
}

/// A panel's field (the shared search field, its `hint` inside it), `S6`
/// in, so its box and the rows under it share their edges.
fn field_row(hint: &'static str, field: Entity<Composer>, selector: &'static str, cx: &gpui::App) -> Div {
    let empty = field.read(cx).text().is_empty();
    div()
        .flex_shrink_0()
        .px(px(S6))
        .pt(px(S4))
        .pb(px(S4))
        .child(ferrite_ui::field::search_field(hint, field, empty, true, selector))
}

/// A panel's list (the search's results, the bases): its rows inset to
/// the field's edges, each `S4` in at `R_CTL`, as a menu's rows are.
fn panel_list(selector: &'static str, scroll: &ScrollHandle) -> gpui::Stateful<Div> {
    list(selector, scroll).px(px(S6))
}

/// A panel's row: a file row at the field's inset and corner.
fn panel_row(row: gpui::component::button::Button) -> gpui::component::button::Button {
    row.rounded(px(R_CTL)).px(px(S4))
}

/// An inert line in the list's place (reading, empty, why a read failed),
/// on the rows' edge.
fn note(text: impl Into<SharedString>) -> Div {
    ferrite_ui::menu::note(text).px(px(S6))
}

/// A comment's card (`.cmt`): `FLOAT` in a `LINE_2` ring at `R_CTL`, hung
/// `COMMENT_INDENT` in from the diff's edge and `S6` from its right, `S2`
/// above and below, its words on `LH_COMMENT`.
fn comment_shell() -> Div {
    div()
        .relative()
        .flex()
        .items_start()
        .gap(px(S4))
        .my(px(S2))
        .ml(px(COMMENT_INDENT))
        .mr(px(S6))
        .px(px(S6))
        .rounded(px(R_CTL))
        .bg(rgb(FLOAT))
        .child(components::outer_ring(R_CTL, LINE_2))
        .font_family(FONT_UI)
        .text_size(px(T_MD))
        .line_height(px(LH_COMMENT))
        .font_weight(W_BODY)
        .text_color(rgb(TEXT))
        .whitespace_normal()
}

/// A comment card's door (`.cmt`'s `×`): the shared icon frame at
/// `IconSize::Inline`, its mark in the card's own `TEXT`, as the prototype
/// draws it.
fn card_door(
    id: SharedString,
    glyph: &'static str,
    label: &'static str,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    components::icon_frame(
        id,
        IconSize::Inline,
        label,
        IconState::Plain,
        cx,
        move |_| icons::icon(glyph, ICON_SM, TEXT).into_any_element(),
    )
}

/// A door hung in its mark's `ICON_SM` slot, the button around it hanging
/// past the slot so the card keeps its line.
fn hung(door: impl IntoElement) -> Div {
    let hang = px(-(CTL_XS - ICON_SM) / 2.0);
    div()
        .relative()
        .flex_shrink_0()
        .size(px(ICON_SM))
        .child(div().absolute().top(hang).left(hang).child(door))
}

/// A diff line cut at its indent: the indent's width in cells (a tab four),
/// the code after it, and its highlights moved to match (a run over the
/// indent alone is dropped).
fn hang(
    text: &str,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
) -> (usize, String, Vec<(Range<usize>, HighlightStyle)>) {
    let code = text.trim_start_matches([' ', '\t']);
    let cut = text.len() - code.len();
    let cells = text[..cut]
        .chars()
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    let highlights = highlights
        .into_iter()
        .filter_map(|(range, style)| {
            let start = range.start.max(cut);
            (range.end > start).then(|| (start - cut..range.end - cut, style))
        })
        .collect();
    (cells, code.to_string(), highlights)
}

/// `words` in sentence case: reviewr's notices are lower case, the slot's
/// notes (like every note in Ferrite) start with a capital.
fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The longest line number among `rows`, a fold's hidden lines included
/// (opening one never widens the gutter).
fn rows_max_number(rows: &[Row]) -> u32 {
    rows.iter()
        .map(|row| match row {
            Row::Fold { lines } => rows_max_number(lines),
            row => row.old_no().max(row.new_no()).unwrap_or(0),
        })
        .max()
        .unwrap_or(0)
}

/// A PR comment card's header: who, what kind, how a review ended, and
/// where a finding sits.
fn pr_comment_head(comment: &WirePrComment) -> String {
    let kind = match comment.kind {
        WirePrCommentKind::Review => "review",
        WirePrCommentKind::Finding => "finding",
        WirePrCommentKind::Comment | WirePrCommentKind::Unknown => "comment",
    };
    let mut head = format!("{} \u{b7} {kind}", comment.author);
    if let Some((verdict, _)) = comment.verdict.and_then(review_verdict) {
        head.push_str(&format!(" \u{b7} {}", verdict.to_lowercase()));
    }
    // A review or a comment is anchored to its own kind's word: only a
    // finding's place is worth a second mention.
    if comment.anchor != kind {
        head.push_str(&format!(" \u{b7} {}", comment.anchor));
    }
    let state = [
        (comment.resolved, "resolved"),
        (comment.outdated, "outdated"),
    ]
    .into_iter()
    .filter_map(|(on, word)| on.then_some(word))
    .collect::<Vec<_>>();
    if !state.is_empty() {
        head.push_str(&format!(" \u{b7} {}", state.join(", ")));
    }
    head
}

/// A pull request's facts on one line: state, branches, mergeability and
/// how the checkout stands against it.
fn pr_facts(pr: &WirePr) -> String {
    let state = match (pr.state, pr.draft) {
        (WirePrState::Open, true) => "draft",
        (WirePrState::Open, false) => "open",
        (WirePrState::Merged, _) => "merged",
        (WirePrState::Closed, _) => "closed",
        (WirePrState::Unknown, _) => "unknown",
    };
    let merge = match pr.merge {
        WireMerge::Conflicting => " \u{b7} conflicts",
        WireMerge::Blocked => " \u{b7} blocked",
        WireMerge::Clean | WireMerge::Unknown => "",
    };
    let sync = match pr.sync {
        WireSync::Unpushed { commits } => format!(" \u{b7} {commits} unpushed"),
        WireSync::Behind { commits } => format!(" \u{b7} {commits} behind"),
        WireSync::InSync | WireSync::Unknown => String::new(),
    };
    format!(
        "{state} \u{b7} {} \u{2192} {}{merge}{sync}",
        pr.head, pr.base
    )
}

/// What a reference scene stages without the cockpit's readers: the slot's
/// states as the operator's keys would leave them, on seeded data.
#[cfg(feature = "visual-reference")]
impl ReviewView {
    /// The lines `anchor` to `head` picked, as a press and a ⇧-press do.
    pub fn stage_pick(&mut self, anchor: usize, head: usize, cx: &mut Context<Self>) {
        self.pick(anchor, false, cx);
        self.pick(head, true, cx);
    }

    /// The comment field open under the pick, `words` typed in it.
    pub fn stage_comment(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(window, cx);
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| editor.set(words.to_string(), cx));
        }
    }

    /// The PR tab open on `pr`.
    pub fn stage_pr(&mut self, pr: ReviewPullRequest, cx: &mut Context<Self>) {
        self.pr_open = true;
        self.show_pr(pr, cx);
    }

    /// The search field open on `query`, answered by `results`.
    pub fn stage_search(
        &mut self,
        query: &str,
        results: SearchResults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_search(window, cx);
        if let Some(search) = &self.search {
            search
                .field
                .update(cx, |field, cx| field.set(query.to_string(), cx));
        }
        self.show_found(query, Ok(results), cx);
    }
}

impl Focusable for ReviewView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A field opened this frame is not in last frame's tree yet: ask
        // for it by name, as well as for anything drawn inside.
        self.focused =
            self.focus.contains_focused(window, cx) || self.held_focus(window, cx).is_some();
        let body = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.body(cx))
            .children(
                self.find
                    .as_ref()
                    .filter(|_| self.search.is_none() && !self.pr_open)
                    .map(|find| find.bar(cx)),
            );
        div()
            .debug_selector(|| "review".into())
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, _| view.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, _| view.dragging = false),
            )
            .on_action(cx.listener(|view, _: &Next, _, cx| view.step(true, false, cx)))
            .on_action(cx.listener(|view, _: &Previous, _, cx| view.step(false, false, cx)))
            .on_action(cx.listener(|view, _: &ExtendNext, _, cx| view.step(true, true, cx)))
            .on_action(cx.listener(|view, _: &ExtendPrevious, _, cx| view.step(false, true, cx)))
            .on_action(cx.listener(|view, _: &Comment, window, cx| view.open_editor(window, cx)))
            .on_action(cx.listener(|view, _: &Uncomment, _, cx| view.uncomment(cx)))
            .on_action(cx.listener(|view, _: &Reread, _, cx| view.reread(cx)))
            .on_action(
                cx.listener(|view, _: &NextScope, _, cx| view.pick_scope(view.scope.cycle(), cx)),
            )
            .on_action(cx.listener(|view, _: &Search, window, cx| view.open_search(window, cx)))
            .on_action(cx.listener(|view, _: &ToggleMarkdown, _, cx| view.toggle_markdown(cx)))
            .on_action(cx.listener(|view, _: &ShowPullRequest, _, cx| view.open_pr(cx)))
            .on_action(cx.listener(|view, _: &AllFiles, _, cx| view.open_tree(cx)))
            .on_action(cx.listener(|view, _: &PickBase, window, cx| view.open_bases(window, cx)))
            .on_action(cx.listener(|view, _: &ChooseBase, window, cx| view.choose_base(window, cx)))
            .on_action(cx.listener(|view, _: &CloseBases, window, cx| view.close_bases(window, cx)))
            // Back from the pull request or a file; at the diff, the slot
            // closes (the reader's own handler, above).
            .on_action(cx.listener(|view, _: &Close, _, cx| {
                if !view.back(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|view, _: &SaveComment, window, cx| view.save(window, cx)))
            .on_action(
                cx.listener(|view, _: &CancelComment, window, cx| view.close_editor(window, cx)),
            )
            .on_action(cx.listener(|view, _: &OpenFound, window, cx| {
                let pick = view.search.as_ref().map_or(0, |search| search.pick);
                view.open_found(pick, window, cx)
            }))
            .on_action(
                cx.listener(|view, _: &CloseSearch, window, cx| view.close_search(window, cx)),
            )
            .on_action(
                cx.listener(|view, _: &ferrite_pane::find::Open, window, cx| {
                    view.open_find(window, cx)
                }),
            )
            .on_action(
                cx.listener(|view, _: &ferrite_pane::find::Next, _, cx| view.step_find(true, cx)),
            )
            .on_action(
                cx.listener(|view, _: &ferrite_pane::find::Previous, _, cx| {
                    view.step_find(false, cx)
                }),
            )
            .on_action(
                cx.listener(|view, _: &ferrite_pane::find::Close, window, cx| {
                    view.close_find(window, cx)
                }),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests;

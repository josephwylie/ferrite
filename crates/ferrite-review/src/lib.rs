//! The Review (ADR 0021): herdr-reviewr's review, vendored
//! (`ferrite_reviewr`), drawn as the prototype's `.reader` beside the
//! Thread. Its head (`ReviewView::head`, which the slot holding it places
//! as its drag handle) names it, then its scopes — the uncommitted work,
//! the branch against its base, the last turn, the branch's commits — and
//! the branch's pull request (`PR`), what the shown diff adds up to, and
//! the close.
//!
//! Under the head, the files as the one diff view draws them
//! (`ferrite_pane::diff`): their rows, the pick, the comments on it and the
//! find. A right-click asks the cockpit for the slot's context menu
//! (`MenuAsked`). A comment joins the Pane's Composer, where it waits for
//! the next send (`ferrite_reviewr::ferrite::attach`).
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
use std::sync::Arc;

use ferrite_core::protocol::{
    ReviewPullRequest, WireCheckStatus, WireMerge, WirePr, WirePrComment, WirePrCommentKind,
    WirePrState, WireSync,
};
use ferrite_reviewr::ferrite::{self as reviewr, Bases};
use ferrite_reviewr::file_list::{self, Entry as TreeEntry, RowKind};
use ferrite_reviewr::git::{abbreviate_oid, CommitRow, WorktreeEntry};
use ferrite_reviewr::model::{ChangedFile, CommitPick, Rev, Scope};
use ferrite_reviewr::search::SearchResults;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, Pixels, Point, ScrollHandle, SharedString, StyledText, Window,
};

use ferrite_pane::composer::{Composer, Edited, Role};
use ferrite_pane::diff::{
    self, Comment, DiffEvent, DiffFile, DiffView, Doors, ExtendNext, ExtendPrevious, Next, Previous,
};
use ferrite_ui::components::{self, IconSize, Tip as _};
use ferrite_ui::file_row::{file_row, FileRowState};
use ferrite_ui::icons;
use ferrite_ui::pull_request::review_verdict;
use ferrite_ui::theme::*;

gpui::actions!(
    review,
    [
        // In the `Review` context, beside the diff's own keys: step or
        // reread the scope, search the checkout, render Markdown, show the
        // pull request, list every file, pick the branch's base, go back or
        // close the slot.
        NextScope,
        Reread,
        Search,
        ToggleMarkdown,
        ShowPullRequest,
        AllFiles,
        PickBase,
        Close,
        // In the search field's `ReviewSearch` context.
        OpenFound,
        CloseSearch,
        // In the base field's `ReviewBase` context.
        ChooseBase,
        CloseBases,
    ]
);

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

/// A file opened whole from a search: its path, the line a found line
/// names, and its rows once read.
struct FileView {
    path: String,
    line: Option<u64>,
    file: Option<Arc<DiffFile>>,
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

pub struct ReviewView {
    /// The files shown, the scope's or the one open whole, with the pick,
    /// the comments and the find on them.
    rows: Entity<DiffView>,
    /// The diff's own: the slot and its lists hold the keyboard through it.
    focus: FocusHandle,
    scroll: ScrollHandle,
    scope: Scope,
    /// The scope's files; `None` while they are being read.
    diff: Option<Vec<Arc<DiffFile>>>,
    /// Why the scope (or the file, or the pull request) could not be read.
    error: Option<String>,
    /// A file opened whole, shown in the diff's place.
    file: Option<FileView>,
    /// The pull request is shown in the diff's place.
    pr_open: bool,
    /// The pull request; `None` while it is being read.
    pr: Option<ReviewPullRequest>,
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

impl ReviewView {
    pub fn new(
        composer: Entity<Composer>,
        scope: Scope,
        reading: ferrite_core::settings::ReadingSize,
        cx: &mut Context<Self>,
    ) -> Self {
        let rows = cx.new(|cx| {
            let mut rows = DiffView::new(reading, Doors::default(), cx);
            rows.set_composer(Some(composer));
            rows
        });
        cx.subscribe(&rows, |_, _, event: &DiffEvent, cx| {
            if let DiffEvent::Menu { at, line } = *event {
                cx.emit(MenuAsked { at, line });
            }
        })
        .detach();
        let focus = rows.focus_handle(cx);
        Self {
            rows,
            focus,
            scroll: ScrollHandle::new(),
            scope,
            diff: None,
            error: None,
            file: None,
            pr_open: false,
            pr: None,
            commits: None,
            commit_pick: 0,
            commit_anchor: None,
            commit: None,
            search: None,
            tree: None,
            bases: None,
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
        self.rows.update(cx, |rows, cx| rows.clear(cx));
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
        self.rows.update(cx, |rows, cx| rows.set_reading(reading, cx));
    }

    /// The handle holding the keyboard in this review — a field of it, or
    /// the review itself — so the cockpit keeps it there.
    pub fn held_focus(&self, window: &Window, cx: &gpui::App) -> Option<FocusHandle> {
        let fields = [
            self.search
                .as_ref()
                .map(|search| search.field.focus_handle(cx)),
            self.bases
                .as_ref()
                .map(|bases| bases.field.focus_handle(cx)),
        ];
        fields
            .into_iter()
            .flatten()
            .find(|focus| focus.is_focused(window))
            .or_else(|| self.rows.read(cx).held_focus(window, cx))
    }

    /// `scope`'s files have been read: list them, once back from a file open
    /// meanwhile.
    pub fn show(&mut self, scope: Scope, files: Vec<DiffFile>, cx: &mut Context<Self>) {
        self.scope = scope;
        self.diff = Some(files.into_iter().map(Arc::new).collect());
        self.error = None;
        if self.file.is_none() {
            self.show_diff(cx);
        }
        cx.notify();
    }

    /// The scope's files in the rows, as they were read.
    fn show_diff(&mut self, cx: &mut Context<Self>) {
        let rev = match (&self.commit, self.scope) {
            (Some(pick), Scope::Commits) => Rev::Commit(pick.clone()),
            _ => Rev::Worktree,
        };
        let files = self.diff.clone().unwrap_or_default();
        self.rows.update(cx, |rows, cx| rows.show(files, rev, cx));
    }

    /// File `path` has been read: show it whole, at the found line.
    pub fn show_file(&mut self, path: &str, text: String, cx: &mut Context<Self>) {
        let Some(view) = self.file.as_mut().filter(|view| view.path == path) else {
            return;
        };
        let file = Arc::new(DiffFile::whole(path, text));
        view.file = Some(file.clone());
        let line = view.line.map(|line| line as u32);
        self.error = None;
        self.rows.update(cx, |rows, cx| {
            rows.show(vec![file], Rev::Worktree, cx);
            rows.reveal(path, line, cx);
        });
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
            self.rows.update(cx, |rows, cx| rows.clear(cx));
        }
        self.scope = scope;
        self.diff = None;
        self.error = None;
        self.file = None;
        self.tree = None;
        self.pr_open = false;
        self.commits = None;
        self.commit = None;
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
        cx.emit(PrAsked);
        cx.notify();
    }

    /// File `path` whole, at `line` once read.
    fn open_file(&mut self, path: String, line: Option<u64>, cx: &mut Context<Self>) {
        self.tree = None;
        self.pr_open = false;
        self.error = None;
        self.file = Some(FileView {
            path: path.clone(),
            line,
            file: None,
        });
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
            self.show_diff(cx);
        } else {
            return false;
        }
        self.error = None;
        cx.notify();
        true
    }

    /// The picked lines as the file reads them (`DiffView::picked_text`).
    pub fn picked_text(&self, cx: &gpui::App) -> Option<String> {
        self.rows.read(cx).picked_text()
    }

    /// Where line `line` sits (`DiffView::place`).
    pub fn place<'a>(&self, line: usize, cx: &'a gpui::App) -> Option<(&'a str, u32)> {
        self.rows.read(cx).place(line)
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
        self.rows.update(cx, |rows, cx| rows.step(down, extend, cx));
    }

    /// `c` or ⏎: review the listed commit, open the listed file, or act on
    /// the pick (`DiffView::act_on_pick`).
    pub fn open_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pick) = self.tree.as_ref().map(|tree| tree.pick) {
            self.open_tree_row(pick, cx);
            return;
        }
        if self.listing_commits() {
            self.open_commits(cx);
            return;
        }
        self.rows.update(cx, |rows, cx| rows.act_on_pick(window, cx));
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

    /// The files, the commits under review named above them.
    fn rows_list(&self) -> AnyElement {
        let reviewed = self
            .commit
            .as_ref()
            .filter(|_| self.showing_diff() && self.scope == Scope::Commits)
            .map(|pick| {
                note(self.commit_label(pick)).debug_selector(|| "review-commit-reviewed".into())
            });
        div()
            .debug_selector(|| "review-lines".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(reviewed)
            .child(div().flex_1().min_h_0().child(self.rows.clone()))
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
            return self.no_rows(self.error_note(error), cx);
        }
        if self.pr_open {
            return self.pr_body();
        }
        if let Some(file) = &self.file {
            return match &file.file {
                None => note("Reading\u{2026}").into_any_element(),
                Some(_) => self.rows_list(),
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
            None => self.no_rows("Reading\u{2026}", cx),
            Some(files) if files.is_empty() => self.no_rows(self.empty_note(), cx),
            Some(_) => self.rows_list(),
        }
    }

    /// `words` in the diff's place, a comment being written over them.
    fn no_rows(&self, words: impl Into<SharedString>, cx: &mut Context<Self>) -> AnyElement {
        div().flex().flex_col().children(diff::field_alone(&self.rows, cx)).child(note(words)).into_any_element()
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
        self.rows.update(cx, |rows, cx| {
            rows.pick(anchor, false, cx);
            rows.pick(head, true, cx);
        });
    }

    /// The comment field open under the pick, `words` typed in it.
    pub fn stage_comment(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(window, cx);
        self.rows.update(cx, |rows, cx| rows.write_comment(words, cx));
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The lists shown in the diff's place take its ↑↓ and ⏎ first.
        let keys = div()
            .on_action(cx.listener(|view, _: &Next, _, cx| view.step(true, false, cx)))
            .on_action(cx.listener(|view, _: &Previous, _, cx| view.step(false, false, cx)))
            .on_action(cx.listener(|view, _: &ExtendNext, _, cx| view.step(true, true, cx)))
            .on_action(cx.listener(|view, _: &ExtendPrevious, _, cx| view.step(false, true, cx)))
            .on_action(cx.listener(|view, _: &Comment, window, cx| view.open_editor(window, cx)));
        diff::keyed(keys, &self.rows, cx)
            .debug_selector(|| "review".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_action(cx.listener(|view, _: &Reread, _, cx| view.reread(cx)))
            .on_action(
                cx.listener(|view, _: &NextScope, _, cx| view.pick_scope(view.scope.cycle(), cx)),
            )
            .on_action(cx.listener(|view, _: &Search, window, cx| view.open_search(window, cx)))
            .on_action(cx.listener(|view, _: &ToggleMarkdown, _, cx| {
                view.rows.update(cx, |rows, cx| rows.toggle_markdown(cx))
            }))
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
            .on_action(cx.listener(|view, _: &OpenFound, window, cx| {
                let pick = view.search.as_ref().map_or(0, |search| search.pick);
                view.open_found(pick, window, cx)
            }))
            .on_action(
                cx.listener(|view, _: &CloseSearch, window, cx| view.close_search(window, cx)),
            )
            .child(self.body(cx))
    }
}

#[cfg(test)]
mod tests;

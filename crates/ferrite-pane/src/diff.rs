//! The one diff view: changed files, each a row that opens onto its lines
//! (`rows`), as the Review (ADR 0021), the Changes and a pull request's
//! Code draw them (ADR 0039).
//!
//! - **What it draws.** Its host reads the files (`DiffFile::of`, off the UI
//!   thread) and hands them over (`show`). A file's lines sit on one gutter
//!   (the line's number, the old one for a removed line, and its sign), in
//!   the syntax colours the transcript's code has, three unchanged lines
//!   either side of a change and the rest folded (`⋯ N lines`, a press
//!   opens it). Split, the old side stands at the left and the new one at
//!   the right, a changed line beside what it replaced. Only the lines in
//!   view are laid out, whatever the diff's size. How it is set (wrapped,
//!   split, whitespace or test files hidden, Markdown rendered) and which
//!   files and folds are open is the view's own, and outlives a read.
//! - **Its lines are picked** by a press, a shift-press or a drag, held in
//!   one file, or from the keys. With a Composer (`set_composer`) `c`, ⏎ or
//!   the pick's button opens a comment on them, which waits in the Composer
//!   for the next send and hangs under its lines. Without one, nothing is
//!   offered. ⌘F finds in the lines.
//! - **A read moves them.** The pick, the comments and the one being written
//!   (`comments`) keep to the lines they were made on by what those say, not
//!   by their number.
//! - **Its host** draws it as a child, and puts the diff's keys on the
//!   element around it with `keyed` (the Review answers them itself, since
//!   its lists take the same ones). What a file's row offers past its fold
//!   is `Doors`; what the view asks of its host it says as a `DiffEvent`.

mod comments;
mod file;
mod rows;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use ferrite_reviewr::diff::Row;
use ferrite_reviewr::ferrite as reviewr;
use ferrite_reviewr::model::{Rev, Side};
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{
    div, px, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, ListAlignment, ListOffset, ListState,
    MouseButton, MouseUpEvent, Pixels, Point, Window,
};

use crate::composer::{Composer, Edited, Role};
use crate::find::{self, Find};
use crate::pane::Grid;
pub use comments::field_alone;
pub use file::DiffFile;

gpui::actions!(
    review,
    [
        // Where a diff holds the keyboard (the `Review` context): walk and
        // stretch the pick, comment on it or take a comment back.
        Next,
        Previous,
        ExtendNext,
        ExtendPrevious,
        Comment,
        Uncomment,
        // In the comment field's `ReviewComment` context.
        SaveComment,
        CancelComment,
    ]
);

/// The key context a diff's keys are bound in, which is the Review's.
pub const KEY_CONTEXT: &str = "Review";

/// The gutter's number, in digits at least.
const GUTTER_DIGITS: usize = 3;

/// How far past the list's viewport lines are laid out.
const OVERDRAW: f32 = 400.0;

/// What a file's row offers under the pointer past its reviewed mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Doors {
    /// Its change into git's index, or out of it.
    pub stage: bool,
    /// The file, opened in Files.
    pub open: bool,
}

/// What a diff asks of its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffEvent {
    /// A right-click on `line`, kept in the pick or picked by it.
    Menu { at: Point<Pixels>, line: usize },
    Stage { path: String, stage: bool },
    Open { path: String },
}

/// One line of the list: a file's row, or a row of an open file; `hidden`
/// is its place in the fold at `row`, once that is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    File(usize),
    Row { file: usize, row: usize, hidden: Option<usize> },
}

impl Line {
    fn file(self) -> usize {
        match self {
            Line::File(file) | Line::Row { file, .. } => file,
        }
    }
}

/// One item of the list: a line (its index in `lines`), a removed line
/// beside the one added for it (split), an open file's notice in place of
/// its rows, or an open Markdown file rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Child {
    Line(usize),
    Pair { old: Option<usize>, new: Option<usize> },
    Notice(usize),
    Markdown(usize),
}

/// A run of picked lines: where it was started (`anchor`) and where it
/// ends now (`head`), both indices into `lines`. A run of rows never
/// leaves the file it started in; a file's row is picked alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    anchor: usize,
    head: usize,
}

impl Selection {
    fn at(line: usize) -> Self {
        Self { anchor: line, head: line }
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

/// A name for a line that outlives a layout: its file, and whether it is on
/// the new side and its number there (none for the file's row).
type Name = (String, Option<(bool, u32)>);

/// Follows lines from the files shown to the ones read since.
struct Moved<'a> {
    was: &'a [Arc<DiffFile>],
    now: &'a [Arc<DiffFile>],
    /// Each side asked about, compared once; none for one that is the same,
    /// or not there to compare.
    sides: HashMap<(String, bool), Option<reviewr::Moves>>,
}

impl Moved<'_> {
    /// Move `name` to where its line stands now. Answers whether the line
    /// is still there.
    fn follow(&mut self, (path, number): &mut Name) -> bool {
        let Some((new, line)) = number else {
            return true;
        };
        let read = |files: &[Arc<DiffFile>]| {
            let file = files.iter().find(|file| file.path() == path)?;
            file.side(if *new { Side::New } else { Side::Old }).cloned()
        };
        let moves = self.sides.entry((path.clone(), *new)).or_insert_with(|| {
            let (was, now) = (read(self.was)?, read(self.now)?);
            (was != now).then(|| reviewr::Moves::between(&was, &now))
        });
        let Some(moves) = moves else {
            return true;
        };
        let Some(to) = moves.to(*line) else {
            return false;
        };
        *line = to;
        true
    }
}

pub struct DiffView {
    files: Vec<Arc<DiffFile>>,
    /// Where comments made now were read: a commit's own lines, else the
    /// worktree's.
    rev: Rev,
    /// The prompt comments gather in, and are read back from to mark the
    /// lines they are about.
    composer: Option<Entity<Composer>>,
    doors: Doors,
    /// The size and line the code is set on.
    grid: Grid,
    focus: FocusHandle,
    /// The diff holds the keyboard, as this frame found it: the pick is
    /// drawn only then.
    focused: bool,
    /// The files shown open, by path. The first read of a diff opens its
    /// first not reviewed; which are open is then the operator's.
    open: HashSet<String>,
    /// The folds opened: a file, and the fold's first hidden line.
    unfolded: HashSet<(String, u32)>,
    /// Files marked reviewed, each with what its sides said then.
    reviewed: HashMap<String, u64>,
    wrap: bool,
    split: bool,
    hide_whitespace: bool,
    hide_tests: bool,
    markdown: bool,
    /// The list's lines, in drawing order.
    lines: Vec<Line>,
    /// What the list draws, in order, and the child each line is.
    children: Vec<Child>,
    child_of: Vec<usize>,
    /// Each file's first line, `None` for one left out.
    file_lines: Vec<Option<usize>>,
    /// The gutter's number in digits: wide enough for every shown file's
    /// longest, so every file's gutter lines up.
    gutter: usize,
    /// The open files' longest line, in cells.
    longest: usize,
    scroll: ListState,
    /// How far unwrapped code is scrolled sideways.
    sideways: f32,
    selection: Option<Selection>,
    /// A press on a line is held: dragging over lines stretches the pick.
    dragging: bool,
    /// The comment being written.
    writing: Option<comments::Writing>,
    /// Where the comments hang.
    hung: comments::Hung,
    find: Option<Find>,
    /// Native text for rendered Markdown.
    rich: crate::rich::TextCache,
}

impl EventEmitter<DiffEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The grid a diff is set on at reading size `reading`.
fn grid(reading: ferrite_core::settings::ReadingSize) -> Grid {
    let size = answer_text_size(reading) - TX_BLOCK_STEP;
    Grid { size, line: diff_line_height(size) }
}

/// `host` with the diff's focus and keys on it.
pub fn keyed(host: Div, diff: &Entity<DiffView>, cx: &App) -> Div {
    fn on<A: gpui::Action>(
        diff: &Entity<DiffView>,
        act: impl Fn(&mut DiffView, &mut Window, &mut Context<DiffView>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        let diff = diff.clone();
        move |_, window, cx| diff.update(cx, |diff, cx| act(diff, window, cx))
    }
    host.track_focus(&diff.read(cx).focus)
        .key_context(KEY_CONTEXT)
        .on_action(on::<Next>(diff, |diff, _, cx| diff.step(true, false, cx)))
        .on_action(on::<Previous>(diff, |diff, _, cx| diff.step(false, false, cx)))
        .on_action(on::<ExtendNext>(diff, |diff, _, cx| diff.step(true, true, cx)))
        .on_action(on::<ExtendPrevious>(diff, |diff, _, cx| diff.step(false, true, cx)))
        .on_action(on::<Comment>(diff, DiffView::act_on_pick))
        .on_action(on::<Uncomment>(diff, |diff, _, cx| diff.uncomment(cx)))
        .on_action(on::<SaveComment>(diff, DiffView::save))
        .on_action(on::<CancelComment>(diff, DiffView::close_editor))
        .on_action(on::<find::Open>(diff, DiffView::open_find))
        .on_action(on::<find::Next>(diff, |diff, _, cx| diff.step_find(true, cx)))
        .on_action(on::<find::Previous>(diff, |diff, _, cx| diff.step_find(false, cx)))
        .on_action(on::<find::Close>(diff, DiffView::close_find))
}

impl DiffView {
    pub fn new(reading: ferrite_core::settings::ReadingSize, doors: Doors, cx: &mut Context<Self>) -> Self {
        Self {
            files: Vec::new(),
            rev: Rev::Worktree,
            composer: None,
            doors,
            grid: grid(reading),
            focus: cx.focus_handle(),
            focused: false,
            open: HashSet::new(),
            unfolded: HashSet::new(),
            reviewed: HashMap::new(),
            wrap: true,
            split: false,
            hide_whitespace: false,
            hide_tests: false,
            markdown: false,
            lines: Vec::new(),
            children: Vec::new(),
            child_of: Vec::new(),
            file_lines: Vec::new(),
            gutter: GUTTER_DIGITS,
            longest: 0,
            scroll: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            sideways: 0.0,
            selection: None,
            dragging: false,
            writing: None,
            hung: comments::Hung::default(),
            find: None,
            rich: crate::rich::TextCache::default(),
        }
    }

    /// The prompt comments gather in; without one no comment is offered.
    pub fn set_composer(&mut self, composer: Option<Entity<Composer>>) {
        self.composer = composer;
    }

    pub fn set_doors(&mut self, doors: Doors) {
        self.doors = doors;
    }

    /// The operator changed the reading size: the lines follow it.
    pub fn set_reading(&mut self, reading: ferrite_core::settings::ReadingSize, cx: &mut Context<Self>) {
        let grid = grid(reading);
        if grid != self.grid {
            self.grid = grid;
            self.scroll.remeasure();
            cx.notify();
        }
    }

    // ------------------------------------------------------------- the files

    /// Show `files`, read at `rev`: a review of content since changed
    /// forgotten, the first file not reviewed open when nothing was shown
    /// before, and what is in view kept in its place. Answers whether that changed what is drawn.
    pub fn show(&mut self, files: Vec<Arc<DiffFile>>, rev: Rev, cx: &mut Context<Self>) -> bool {
        if self.rev == rev
            && self.files.len() == files.len()
            && self.files.iter().zip(&files).all(|(shown, file)| shown.same(file))
        {
            return false;
        }
        for file in files.iter().filter(|file| file.changed.is_some()) {
            if self.reviewed.get(file.path()).is_some_and(|revision| *revision != file.revision) {
                self.reviewed.remove(file.path());
                self.open.insert(file.path().to_string());
            }
        }
        if self.files.is_empty() && files.iter().all(|file| file.changed.is_some() && !self.open.contains(file.path())) {
            let first = files.iter().find(|file| !self.reviewed.contains_key(file.path()));
            self.open.extend(first.map(|file| file.path().to_string()));
        }
        let mut place = self.place_in_view();
        let mut picked = self.selection.and_then(|picked| Some([self.name(picked.anchor)?, self.name(picked.head)?]));
        let mut found = self.found();
        let mut moved = Moved { was: &self.files, now: &files, sides: HashMap::new() };
        if let Some((name, _)) = &mut place {
            // With its line gone, the view keeps to its number.
            moved.follow(name);
        }
        if let Some((name, _)) = &mut found {
            moved.follow(name);
        }
        picked = picked.and_then(|mut ends| ends.iter_mut().all(|end| moved.follow(end)).then_some(ends));
        let unfolded = std::mem::take(&mut self.unfolded).into_iter().filter_map(|(path, first)| {
            let mut name = (path, Some((true, first)));
            moved.follow(&mut name);
            Some((name.0, name.1?.1))
        });
        self.unfolded = unfolded.collect();
        self.files = files;
        self.rev = rev;
        self.follow_files(cx);
        self.lay_out(cx);
        self.stay_on(found);
        let line_of = |name: Name| self.line_named(&name).filter(|at| self.name(*at) == Some(name));
        self.selection = picked.and_then(|[anchor, head]| {
            Some(Selection { anchor: line_of(anchor)?, head: line_of(head)? })
        });
        self.keep_place(place);
        cx.notify();
        true
    }

    /// Show nothing, in no place: the next files are another diff's. A
    /// comment being written waits.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.files.clear();
        self.open.clear();
        self.unfolded.clear();
        self.selection = None;
        self.sideways = 0.0;
        self.lay_out(cx);
        self.scroll.scroll_to(ListOffset::default());
        cx.notify();
    }

    pub fn files(&self) -> &[Arc<DiffFile>] {
        &self.files
    }

    /// Whether every file is left out by `Hide test files`.
    pub fn hides_all(&self) -> bool {
        self.lines.is_empty() && !self.files.is_empty()
    }

    /// Whether file `index` shows its rows: a file opened whole always
    /// does.
    fn is_open(&self, index: usize) -> bool {
        let file = &self.files[index];
        file.changed.is_none() || self.open.contains(file.path())
    }

    pub fn all_open(&self) -> bool {
        (0..self.files.len()).all(|index| self.is_open(index))
    }

    fn is_reviewed(&self, file: &DiffFile) -> bool {
        self.reviewed.get(file.path()) == Some(&file.revision)
    }

    /// The rows of `file` as it is shown.
    fn rows_of<'a>(&self, file: &'a DiffFile) -> &'a [Row] {
        if self.hide_whitespace {
            &file.without_whitespace
        } else {
            &file.diff.rows
        }
    }

    /// The row line `at` is, if it is one.
    fn row_of(&self, at: usize) -> Option<&Row> {
        let Line::Row { file, row, hidden } = *self.lines.get(at)? else {
            return None;
        };
        let row = self.rows_of(&self.files[file]).get(row)?;
        match (row, hidden) {
            (Row::Fold { lines }, Some(hidden)) => lines.get(hidden),
            _ => Some(row),
        }
    }

    /// The first row that is not a fold.
    fn first_content(&self) -> Option<usize> {
        (0..self.lines.len()).find(|at| self.row_of(*at).is_some_and(Row::is_content))
    }

    /// Lay the files out as lines again: each file's row, and an open file's
    /// rows (or its notice, or its Markdown) under it, and searched again.
    fn lay_out(&mut self, cx: &App) {
        let (mut number, mut longest) = (0, 0);
        let (mut lines, mut children, mut child_of, mut file_lines) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let split = self.split;
        // The run of changed lines being laid out split: its first child,
        // and how many lines it removed and added.
        let mut run = None;
        let mut line = |children: &mut Vec<Child>, it: Line, row: Option<&Row>| {
            let at = lines.len();
            let mut child = children.len();
            match row.filter(|_| split) {
                Some(Row::Deletion { .. }) => {
                    let (first, removed) = match run {
                        Some((first, removed, 0)) => (first, removed),
                        _ => (child, 0),
                    };
                    run = Some((first, removed + 1, 0));
                    children.push(Child::Pair { old: Some(at), new: None });
                }
                Some(Row::Insertion { .. }) => {
                    let (first, removed, added) = run.unwrap_or((child, 0, 0));
                    run = Some((first, removed, added + 1));
                    match children.get_mut(first + added).filter(|_| added < removed) {
                        Some(Child::Pair { new, .. }) => {
                            *new = Some(at);
                            child = first + added;
                        }
                        _ => children.push(Child::Pair { old: None, new: Some(at) }),
                    }
                }
                _ => {
                    run = None;
                    children.push(Child::Line(at));
                }
            }
            child_of.push(child);
            lines.push(it);
            at
        };
        for (index, file) in self.files.iter().enumerate() {
            number = number.max(file.max_number);
            if self.hide_tests && file::is_test_path(file.path()) {
                file_lines.push(None);
                continue;
            }
            file_lines.push(Some(line(&mut children, Line::File(index), None)));
            if !self.is_open(index) {
                continue;
            }
            if file.notice().is_some() || file.diff.rows.is_empty() {
                children.push(Child::Notice(index));
                continue;
            }
            if self.markdown && file.is_markdown() && file.side(Side::New).is_some() {
                children.push(Child::Markdown(index));
                continue;
            }
            longest = longest.max(file.longest);
            for (row, it) in self.rows_of(file).iter().enumerate() {
                let opened = it
                    .fold_anchor()
                    .is_some_and(|anchor| self.unfolded.contains(&(file.path().to_string(), anchor)));
                if opened {
                    for hidden in 0..it.hidden() {
                        line(&mut children, Line::Row { file: index, row, hidden: Some(hidden) }, None);
                    }
                } else {
                    line(&mut children, Line::Row { file: index, row, hidden: None }, Some(it));
                }
            }
        }
        self.gutter = GUTTER_DIGITS.max(number.to_string().len());
        self.longest = longest;
        (self.lines, self.children, self.child_of, self.file_lines) = (lines, children, child_of, file_lines);
        self.scroll.reset_with_uniform_height(self.children.len(), px(self.grid.line));
        self.selection = self.selection.filter(|picked| picked.last() < self.lines.len());
        self.hung = comments::Hung::default();
        self.search(cx);
    }

    /// Lay out again after a change to what is shown, in the same place,
    /// with nothing picked.
    fn relay(&mut self, cx: &mut Context<Self>) {
        let (place, found) = (self.place_in_view(), self.found());
        self.selection = None;
        self.lay_out(cx);
        self.stay_on(found);
        self.keep_place(place);
        cx.notify();
    }

    /// `at`'s `Name`.
    fn name(&self, at: usize) -> Option<Name> {
        let path = self.files.get(self.lines.get(at)?.file())?.path().to_string();
        let number = self.row_of(at).and_then(|row| match row {
            Row::Fold { .. } => Some((true, row.fold_anchor()?)),
            row => Some((row.new_no().is_some(), row.new_no().or(row.old_no())?)),
        });
        Some((path, number))
    }

    /// The line `name` names now: with its number gone, the next one in its
    /// file.
    fn line_named(&self, (path, number): &Name) -> Option<usize> {
        let index = self.files.iter().position(|file| file.path() == path)?;
        let head = self.file_lines[index]?;
        let Some((new, number)) = *number else {
            return Some(head);
        };
        (head + 1..self.lines.len())
            .take_while(|at| self.lines[*at].file() == index)
            .find(|at| {
                self.name(*at)
                    .and_then(|(_, named)| named)
                    .is_some_and(|(side, at)| side == new && at >= number)
            })
    }

    /// The line at the top of the view, and how far it is scrolled past.
    fn place_in_view(&self) -> Option<(Name, Pixels)> {
        let top = self.scroll.logical_scroll_top();
        let at = match *self.children.get(top.item_ix)? {
            Child::Line(at) => at,
            Child::Pair { old, new } => old.or(new)?,
            Child::Notice(file) | Child::Markdown(file) => self.file_lines[file]?,
        };
        Some((self.name(at)?, top.offset_in_item))
    }

    fn keep_place(&self, place: Option<(Name, Pixels)>) {
        let Some((name, offset_in_item)) = place else {
            return;
        };
        let gone = || self.line_named(&(name.0.clone(), None));
        if let Some(at) = self.line_named(&name).or_else(gone) {
            self.scroll.scroll_to(ListOffset { item_ix: self.child_of[at], offset_in_item });
        }
    }

    /// Bring `line` into view: a line not laid out has no height yet, so it
    /// goes to the top.
    fn scroll_to(&self, line: usize) {
        let Some(&item) = self.child_of.get(line) else {
            return;
        };
        if self.scroll.bounds_for_item(item).is_some() {
            self.scroll.scroll_to_reveal_item(item);
        } else {
            self.scroll.scroll_to(ListOffset { item_ix: item, offset_in_item: px(0.) });
        }
    }

    /// The file at `path` unfolded and brought into view, at `line` of its
    /// new side.
    pub fn reveal(&mut self, path: &str, line: Option<u32>, cx: &mut Context<Self>) {
        if self.files.iter().any(|file| file.path() == path && file.changed.is_some()) {
            self.open.insert(path.to_string());
        }
        self.relay(cx);
        if let Some(at) = self.line_named(&(path.to_string(), line.map(|line| (true, line)))) {
            self.scroll_to(at);
            if line.is_some() {
                self.selection = Some(Selection::at(at));
            }
        }
    }

    /// Open or fold file `index`, its row picked.
    fn toggle_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let path = self.files[index].path().to_string();
        if !self.open.remove(&path) {
            self.open.insert(path);
        }
        self.relay(cx);
        self.selection = self.file_lines[index].map(Selection::at);
    }

    /// Mark file `index` reviewed, which folds it away, or not.
    fn toggle_reviewed(&mut self, index: usize, cx: &mut Context<Self>) {
        let file = self.files[index].clone();
        if self.reviewed.remove(file.path()).is_some() {
            self.open.insert(file.path().to_string());
        } else {
            self.reviewed.insert(file.path().to_string(), file.revision);
            self.open.remove(file.path());
        }
        self.relay(cx);
    }

    /// Every file open, or every file folded.
    pub fn set_all_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open.clear();
        if open {
            self.open.extend(self.files.iter().map(|file| file.path().to_string()));
        }
        self.relay(cx);
    }

    /// Open the fold at line `at`: its hidden lines take its place.
    fn unfold(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(anchor) = self.row_of(at).and_then(Row::fold_anchor) else {
            return;
        };
        let path = self.files[self.lines[at].file()].path().to_string();
        self.unfolded.insert((path, anchor));
        self.relay(cx);
        self.selection = Some(Selection::at(at));
    }

    // ----------------------------------------------------------- how it is set

    pub fn wraps(&self) -> bool {
        self.wrap
    }

    pub fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        self.sideways = 0.0;
        self.scroll.remeasure();
        cx.notify();
    }

    pub fn splits(&self) -> bool {
        self.split
    }

    /// The old side beside the new one, or both in one column.
    pub fn toggle_split(&mut self, cx: &mut Context<Self>) {
        self.split = !self.split;
        self.sideways = 0.0;
        self.relay(cx);
    }

    pub fn hides_whitespace(&self) -> bool {
        self.hide_whitespace
    }

    pub fn toggle_whitespace(&mut self, cx: &mut Context<Self>) {
        self.hide_whitespace = !self.hide_whitespace;
        self.relay(cx);
    }

    pub fn hides_tests(&self) -> bool {
        self.hide_tests
    }

    pub fn toggle_tests(&mut self, cx: &mut Context<Self>) {
        self.hide_tests = !self.hide_tests;
        self.relay(cx);
    }

    /// Markdown files rendered, or back to their rows.
    pub fn toggle_markdown(&mut self, cx: &mut Context<Self>) {
        self.markdown = !self.markdown;
        self.relay(cx);
    }

    // --------------------------------------------------------------- the pick

    /// Pick `line` alone, or stretch the pick to it within its file.
    pub fn pick(&mut self, line: usize, extend: bool, cx: &mut Context<Self>) {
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
        let in_file = |at: &usize| matches!(self.lines[*at], Line::Row { file: f, .. } if f == file);
        let head = if in_file(&line) {
            line
        } else if line > selection.anchor {
            (selection.anchor..self.lines.len())
                .take_while(in_file)
                .last()
                .unwrap_or(selection.anchor)
        } else {
            (0..=selection.anchor)
                .rev()
                .take_while(in_file)
                .last()
                .unwrap_or(selection.anchor)
        };
        Selection { anchor: selection.anchor, head }
    }

    /// ↑↓: the pick walks a line; its first step picks the first one.
    pub fn step(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(selection) = self.selection else {
            let first = self.first_content().or((!self.lines.is_empty()).then_some(0));
            if let Some(first) = first {
                self.pick(first, false, cx);
            }
            return;
        };
        let to = match down {
            true => (selection.head + 1).min(self.lines.len().saturating_sub(1)),
            false => selection.head.saturating_sub(1),
        };
        self.pick(to, extend, cx);
    }

    /// The keyboard comes in from outside: it is on the pick, or the first
    /// line.
    pub fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.selection.is_none() {
            self.step(true, false, cx);
        }
        cx.notify();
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
        let lines: Vec<String> = rows.iter().filter(|row| row.is_content()).map(Row::text).collect();
        Some(lines.join("\n"))
    }

    /// Where row `line` sits: its file's path, as git names it, and its
    /// number there (the old one for a removed line).
    pub fn place(&self, line: usize) -> Option<(&str, u32)> {
        let row = self.row_of(line)?;
        let number = row.new_no().or_else(|| row.old_no())?;
        Some((self.files[self.lines[line].file()].path(), number))
    }

    // -------------------------------------------------------------------- find

    /// ⌘F: the find bar over the rows (or the keyboard back to it).
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.find = Some(Find::new(cx, Self::refind));
        }
        if let Some(find) = &self.find {
            find.focus(window, cx);
        }
        cx.notify();
    }

    /// The words in the bar changed.
    fn refind(&mut self, cx: &mut Context<Self>) {
        self.search(cx);
        if let Some(hit) = self.find.as_ref().and_then(Find::active) {
            self.scroll_to(hit.unit);
        }
        cx.notify();
    }

    /// Search the rows for what the bar reads.
    fn search(&mut self, cx: &App) {
        if self.find.is_none() {
            return;
        }
        let texts: Vec<String> = (0..self.lines.len())
            .map(|at| self.row_of(at).map(Row::text).unwrap_or_default())
            .collect();
        let from = self.selection.map_or(0, |picked| picked.head);
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.search(texts.iter().map(String::as_str), from, cx);
    }

    /// The occurrence the find is on: its line, and its place in it.
    fn found(&self) -> Option<(Name, usize)> {
        let hit = self.find.as_ref()?.active()?;
        Some((self.name(hit.unit)?, hit.ordinal))
    }

    /// Put the find back on the occurrence it was on, now that the lines are
    /// laid out anew.
    fn stay_on(&mut self, found: Option<(Name, usize)>) {
        let at = found.and_then(|(name, ordinal)| Some(find::Hit { unit: self.line_named(&name)?, ordinal }));
        if let (Some(hit), Some(find)) = (at, &mut self.find) {
            find.keep(hit);
        }
    }

    pub fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let hit = self.find.as_mut().and_then(|find| find.step(forward).copied());
        if let Some(hit) = hit {
            self.scroll_to(hit.unit);
            cx.notify();
        }
    }

    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The handle holding the keyboard in this diff — a field of it, or the
    /// diff itself.
    pub fn held_focus(&self, window: &Window, cx: &App) -> Option<FocusHandle> {
        if self.find.as_ref().is_some_and(|find| find.holds_focus(window, cx)) {
            return window.focused(cx);
        }
        let editor = self.writing.as_ref().map(|writing| writing.field.focus_handle(cx));
        editor
            .into_iter()
            .chain([self.focus.clone()])
            .find(|focus| focus.is_focused(window))
    }

    /// The unwrapped code moved `by` sideways, within its longest line.
    fn scroll_sideways(&mut self, by: f32, cx: &mut Context<Self>) {
        let columns = if self.split { 2.0 } else { 1.0 };
        let room = f32::from(self.scroll.viewport_bounds().size.width) / columns - self.code_left() - S6;
        let most = (self.longest as f32 * self.grid.cell() - room).max(0.0);
        let to = (self.sideways - by).clamp(0.0, most);
        if to != self.sideways {
            self.sideways = to;
            cx.notify();
        }
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A field opened this frame is not in last frame's tree yet: ask
        // for it by name, as well as for anything drawn inside.
        self.focused = self.focus.contains_focused(window, cx) || self.held_focus(window, cx).is_some();
        self.hang_comments(cx);
        let adrift = if self.adrift() { self.adrift_field(cx) } else { None };
        let find = self.find.as_ref().map(|find| find.bar(cx));
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(adrift)
            .child(self.list(cx).flex_1().min_h_0().children(find))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, _| view.dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, _| view.dragging = false))
    }
}

/// A char range of `text` as bytes of it.
fn bytes(text: &str, (start, end): (u32, u32)) -> Range<usize> {
    let at = |chars: u32| text.char_indices().nth(chars as usize).map_or(text.len(), |(at, _)| at);
    at(start)..at(end)
}

/// States as the operator's keys would leave them, for the reference scenes.
impl DiffView {
    /// `words` typed in the open comment field.
    pub fn write_comment(&mut self, words: &str, cx: &mut Context<Self>) {
        if let Some(comments::Writing { field: editor, .. }) = &self.writing {
            editor.update(cx, |editor, cx| editor.set(words.to_string(), cx));
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl DiffView {
    pub fn composer(&self) -> Option<&Entity<Composer>> {
        self.composer.as_ref()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn reviewed_for_test(&self, path: &str) -> bool {
        self.reviewed.contains_key(path)
    }

    pub fn picked_lines(&self) -> Option<(usize, usize)> {
        self.selection.map(|picked| (picked.anchor, picked.head))
    }

    pub fn find_count(&self) -> Option<gpui::SharedString> {
        self.find.as_ref()?.count()
    }
}

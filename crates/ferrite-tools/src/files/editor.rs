//! The Files editor: one file as numbered lines in the prototype's code
//! face (`.diff`, Geist Mono 12 on `LH_DIFF`), the caret's line on a wash
//! with its number bright while it has the keyboard, soft-wrapped, in syntax colour, and **editable** — it types, selects,
//! cuts, copies, pastes, undoes, indents and saves, by itself after a
//! pause (`Auto save`) or on ⌘S.
//!
//! The text is the Composer's own editing state (`Line`, which holds the
//! selection, the undo steps and the word motions), so every key of the
//! Composer's grammar acts here under the `FileEditor` context
//! (`keymap`); what only a file needs is `editor::Enter` (a new line that
//! keeps the indent), `Tab`, the page keys and `Save`. Up and down step a
//! logical line and keep their column.
//!
//! The buffer outlives a failed write: `save::Save` says where it stands
//! against the disk, and a status bar under the lines offers Retry,
//! Discard, Reload or Overwrite.
//!
//! Only the lines in view are laid out (`gpui::list`). Each line is a
//! `CodeLine`, which paints its own selection and caret over the shaped
//! text and reports its layout back, so a press lands the caret where it
//! fell.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ferrite_pane::composer as keys;
use ferrite_pane::line::Line;
use ferrite_ui::pointer::Pointer;
use ferrite_ui::theme;
use gpui::prelude::*;
use gpui::{
    actions, div, fill, list, point, px, rgb, size, AnyElement, App, Bounds, ClickEvent,
    ClipboardItem, Context, Div, Element, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, HighlightStyle,
    IntoElement, LayoutId, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Render, SharedString, StyledText, TextLayout, UTF16Selection, Window,
};

use crate::remote_files::{self, RemoteFiles};
use super::save::{self, Outcome, SaveState};
use ferrite_core::file_operations::Reply as FileReply;

actions!(editor, [Enter, Tab, PageUp, PageDown, Save]);

/// How long after the last edit Auto save writes the file.
pub const AUTO_SAVE_AFTER: Duration = Duration::from_millis(800);
/// How far past the viewport the list lays out rows.
pub(super) const OVERDRAW: f32 = 400.0;
/// Lines kept above a line the view jumps to.
const REVEAL_CONTEXT: usize = 3;

pub(crate) enum Event {
    /// The text changed.
    Edited,
    /// A write ended, or the buffer was reloaded.
    Settled,
    /// The user chose to drop the buffer.
    Discard,
}

/// What the Files ⋯ menu sets for every editor.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Settings {
    pub wrap: bool,
    pub auto_save: bool,
    pub tab_size: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            wrap: true,
            auto_save: true,
            tab_size: 4,
        }
    }
}

pub struct Editor {
    path: PathBuf,
    text: Line,
    /// Where each line starts, as byte offsets (`reindex`).
    starts: Vec<usize>,
    language: Option<&'static str>,
    settings: Settings,
    /// Counts every change to the text; a write carries the one it saved.
    revision: u64,
    saved_revision: u64,
    /// The fingerprint of the file as the buffer last matched it.
    on_disk: save::Fingerprint,
    remote: Option<RemoteFiles>,
    remote_read: Option<gpui::Task<()>>,
    /// The file's modification time and size when `follow_disk` last read it.
    seen: Option<(std::time::SystemTime, u64)>,
    /// The file was not on disk when `follow_disk` last looked.
    gone: bool,
    save: SaveState,
    /// The last write was refused, and none has landed since.
    refused: bool,
    writer: save::Writer,
    /// The tab is to close once its text is on disk.
    closing: bool,
    focus: FocusHandle,
    pub(super) list: ListState,
    /// Each painted line's shaped text, for a press to read its column from.
    layouts: Rc<RefCell<HashMap<usize, TextLayout>>>,
    /// The column ↑ and ↓ keep aiming at, in characters.
    goal_column: Option<usize>,
    dragging: bool,
    caret_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    pause: Option<gpui::Task<()>>,
    writing: Option<gpui::Task<()>>,
    find: Option<ferrite_pane::find::Find>,
}

impl EventEmitter<Event> for Editor {}

impl Editor {
    pub(crate) fn new(
        path: &Path,
        source: String,
        settings: Settings,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut text = Line::default();
        let on_disk = save::fingerprint(source.as_bytes());
        text.set(source);
        text.place_caret(0);
        let mut editor = Self {
            path: path.to_path_buf(),
            text,
            starts: Vec::new(),
            language: ferrite_core::transcript::language_for_path(path),
            settings,
            revision: 0,
            saved_revision: 0,
            on_disk,
            remote: None,
            remote_read: None,
            seen: None,
            gone: false,
            save: SaveState::Idle,
            refused: false,
            writer: save::replace_file,
            closing: false,
            focus: cx.focus_handle(),
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            layouts: Rc::default(),
            goal_column: None,
            dragging: false,
            caret_bounds: Rc::default(),
            pause: None,
            writing: None,
            find: None,
        };
        editor.reindex();
        editor.list.reset(editor.starts.len());
        editor
    }

    pub(super) fn set_remote(&mut self, remote: RemoteFiles) {
        self.remote = Some(remote);
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub(crate) fn configure(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if self.settings != settings {
            self.settings = settings;
            self.list.remeasure();
            if self.is_dirty() && settings.auto_save {
                self.schedule_save(cx);
            }
            cx.notify();
        }
    }

    /// Put the caret at the start of `line` (1-based) and show it.
    pub fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let line = line.saturating_sub(1).min(self.starts.len() - 1);
        self.text.place_caret(self.starts[line]);
        self.reveal_caret();
        cx.notify();
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.find = Some(ferrite_pane::find::Find::new(
                cx,
                |editor: &mut Self, cx| editor.refind(cx),
            ));
        }
        if let Some(find) = &self.find {
            find.focus(window, cx);
        }
        cx.notify();
    }

    fn refind(&mut self, cx: &mut Context<Self>) {
        let from = self.cursor_line();
        let ranges: Vec<Range<usize>> = (0..self.starts.len())
            .map(|line| self.line_range(line))
            .collect();
        let text = self.text.text();
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.search(ranges.into_iter().map(|range| &text[range]), from, cx);
        if let Some(hit) = find.active().copied() {
            self.reveal_line(hit.unit);
        }
        cx.notify();
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let hit = self
            .find
            .as_mut()
            .and_then(|find| find.step(forward).copied());
        if let Some(hit) = hit {
            self.reveal_line(hit.unit);
            cx.notify();
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Whether the bar, or the file under it, holds the keyboard.
    pub fn holds_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            || self.find.as_ref().is_some_and(|find| find.holds_focus(window, cx))
    }

    /// Write the file now, unless the disk changed since it was read.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        self.begin_save(false, cx);
    }

    /// A tab's close: whether it may go now. With unsaved text it writes
    /// the file first and closes when that succeeds, or stays with its
    /// status bar when it does not.
    pub fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_dirty() {
            return true;
        }
        self.closing = true;
        self.save(cx);
        cx.notify();
        false
    }

    /// A write finished that a close was waiting on.
    pub fn is_closing_clean(&self) -> bool {
        self.closing && !self.is_dirty()
    }

    /// A close that waits on an answer in the status bar.
    pub fn is_closing_stuck(&self) -> bool {
        self.closing
            && matches!(
                self.save,
                SaveState::Failed(_) | SaveState::Conflict | SaveState::ReloadFailed(_)
            )
    }

    /// Whether the file was deleted under the buffer.
    pub fn is_gone(&self) -> bool {
        self.gone
    }

    fn begin_save(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        self.pause = None;
        let blocked = matches!(self.save, SaveState::Saving(_))
            || (matches!(self.save, SaveState::Conflict | SaveState::ReloadFailed(_))
                && !overwrite);
        if !self.is_dirty() || blocked {
            return;
        }
        let revision = self.revision;
        self.save = SaveState::Saving(revision);
        let (path, text, writer) = (self.path.clone(), self.text.text().to_string(), self.writer);
        let expected = (!overwrite).then_some(self.on_disk);
        let remote = self
            .remote
            .as_ref()
            .map(|remote| remote.write(&path, text.clone(), expected, cx));
        self.writing = Some(cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    match remote {
                        Some(answer) => match remote_files::receive(answer).await {
                            Ok(FileReply::Written { fingerprint }) => Outcome::Written(fingerprint),
                            Ok(FileReply::Conflict) => Outcome::Changed,
                            Ok(_) => Outcome::Refused("The remote server did not confirm this save. Update Ferrite on that machine and retry.".into()),
                            Err(error) => Outcome::Refused(error.to_string()),
                        },
                        None => save::write(&path, &text, expected, writer),
                    }
                }).await;
            this.update(cx, |editor, cx| editor.finished(revision, outcome, cx))
                .ok();
        }));
        cx.notify();
    }

    /// A write's result counts only for the write in flight, so a late one
    /// cannot mark newer edits saved.
    fn finished(&mut self, revision: u64, outcome: Outcome, cx: &mut Context<Self>) {
        if self.save != SaveState::Saving(revision) {
            return;
        }
        self.refused = matches!(outcome, Outcome::Refused(_));
        self.save = match outcome {
            Outcome::Written(on_disk) => {
                self.saved_revision = revision;
                self.on_disk = on_disk;
                self.gone = false;
                if self.is_dirty() {
                    self.schedule_save(cx);
                    SaveState::Idle
                } else {
                    SaveState::Saved
                }
            }
            Outcome::Changed => SaveState::Conflict,
            Outcome::Refused(error) => SaveState::Failed(error),
        };
        cx.emit(Event::Settled);
        cx.notify();
    }

    /// A buffer with no edits of its own follows its file: if the disk now
    /// holds other text, the buffer takes it, its caret kept where it was.
    /// An edited buffer is left alone; saving it reports the conflict. The
    /// file is read only once its size or modification time has moved.
    pub fn follow_disk(&mut self, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            if !self.is_dirty() && !matches!(self.save, SaveState::Saving(_)) {
                self.read_remote(false, cx);
            }
            return;
        }
        let found = std::fs::metadata(&self.path);
        let gone = matches!(&found, Err(error) if error.kind() == std::io::ErrorKind::NotFound);
        if gone != self.gone {
            self.gone = gone;
            cx.emit(Event::Settled);
            cx.notify();
        }
        if self.is_dirty() || matches!(self.save, SaveState::Saving(_)) {
            return;
        }
        let stamp = found
            .ok()
            .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
        if stamp.is_none() || stamp == self.seen {
            return;
        }
        self.seen = stamp;
        let Ok(bytes) = std::fs::read(&self.path) else {
            return;
        };
        let on_disk = save::fingerprint(&bytes);
        if on_disk == self.on_disk {
            return;
        }
        if let Ok(text) = String::from_utf8(bytes) {
            let caret = self.text.cursor();
            let at = (self.line_of(caret), self.column_of(caret));
            self.take_disk(text, on_disk, at);
            cx.emit(Event::Settled);
            cx.notify();
        }
    }

    /// Take the disk's text in place of the buffer.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            self.read_remote(true, cx);
            return;
        }
        let read = std::fs::read(&self.path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                let on_disk = save::fingerprint(&bytes);
                String::from_utf8(bytes)
                    .map(|text| (text, on_disk))
                    .map_err(|_| "the file is no longer text".to_string())
            });
        match read {
            Ok((text, on_disk)) => {
                self.take_disk(text, on_disk, (0, 0));
                self.closing = false;
                self.writing = None;
            }
            Err(error) => self.save = SaveState::ReloadFailed(error),
        }
        cx.notify();
    }

    fn read_remote(&mut self, reload: bool, cx: &mut Context<Self>) {
        let Some(remote) = &self.remote else {
            return;
        };
        if self.remote_read.is_some() && !reload {
            return;
        }
        let answer = remote.read(&self.path, cx);
        let revision = self.revision;
        self.remote_read = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { remote_files::receive(answer).await }).await;
            let _ = this.update(cx, |editor, cx| {
                editor.remote_read = None;
                if editor.revision != revision || matches!(editor.save, SaveState::Saving(_)) { return; }
                match result {
                    Ok(FileReply::Text { text, fingerprint }) => {
                        if reload || editor.on_disk != fingerprint {
                            let caret = editor.text.cursor();
                            let at = if reload { (0, 0) } else { (editor.line_of(caret), editor.column_of(caret)) };
                            editor.take_disk(text, fingerprint, at);
                            editor.closing = false;
                            cx.emit(Event::Settled);
                        }
                    }
                    result => {
                        let error = match result {
                            Err(error) => error.to_string(),
                            _ => "The remote file is no longer text. Use the remote terminal to inspect it.".into(),
                        };
                        if reload { editor.save = SaveState::ReloadFailed(error); }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The buffer becomes the disk's `text`, saved, with the caret at
    /// `(line, column)`, held to the new text's lines.
    fn take_disk(
        &mut self,
        text: String,
        on_disk: save::Fingerprint,
        (line, column): (usize, usize),
    ) {
        self.text.set(text);
        self.reindex();
        let line = line.min(self.starts.len() - 1);
        self.text.place_caret(self.offset_at_column(line, column));
        self.list.reset(self.starts.len());
        self.revision += 1;
        self.saved_revision = self.revision;
        self.on_disk = on_disk;
        self.save = SaveState::Idle;
    }

    fn overwrite(&mut self, cx: &mut Context<Self>) {
        self.begin_save(true, cx);
    }

    // ------------------------------------------------------------- lines

    fn reindex(&mut self) {
        let text = self.text.text();
        self.starts.clear();
        self.starts.push(0);
        self.starts
            .extend(text.match_indices('\n').map(|(at, _)| at + 1));
    }

    fn line_range(&self, line: usize) -> Range<usize> {
        let text = self.text.text();
        let start = self.starts[line];
        let end = self
            .starts
            .get(line + 1)
            .map_or(text.len(), |next| next - 1);
        start..end
    }

    fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|start| *start <= offset) - 1
    }

    fn cursor_line(&self) -> usize {
        self.line_of(self.text.cursor())
    }

    fn column_of(&self, offset: usize) -> usize {
        let start = self.starts[self.line_of(offset)];
        self.text.text()[start..offset].chars().count()
    }

    fn offset_at_column(&self, line: usize, column: usize) -> usize {
        let range = self.line_range(line);
        let text = &self.text.text()[range.clone()];
        let within = text
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(at, _)| at);
        range.start + within
    }

    fn reveal_caret(&self) {
        self.reveal_line(self.cursor_line());
    }

    /// Bring `line` into view. A line the list has not laid out has no
    /// measured height, so a reveal would stop short of it: the list is put
    /// on it instead, and measures it on the next frame.
    fn reveal_line(&self, line: usize) {
        if self.list.bounds_for_item(line).is_some() {
            self.list.scroll_to_reveal_item(line);
        } else {
            self.list.scroll_to(ListOffset {
                item_ix: line.saturating_sub(REVEAL_CONTEXT),
                offset_in_item: px(0.),
            });
        }
    }

    // ------------------------------------------------------------- acts

    /// A motion: the selection or caret moves, the text does not.
    fn moved(&mut self, cx: &mut Context<Self>, keep_column: bool, act: impl FnOnce(&mut Self)) {
        let column = self.goal_column.take();
        act(self);
        if keep_column {
            self.goal_column = column;
        }
        self.reveal_caret();
        cx.notify();
    }

    /// An edit: the text changes, and is saved after a pause.
    fn edit(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&mut Line)) {
        let was = self.starts.len();
        act(&mut self.text);
        self.goal_column = None;
        self.reindex();
        if self.starts.len() != was {
            self.list.reset(self.starts.len());
        } else {
            let line = self.cursor_line();
            self.list.splice(line..line + 1, 1);
        }
        self.revision += 1;
        self.closing = false;
        if self.save == SaveState::Saved {
            self.save = SaveState::Idle;
        }
        self.schedule_save(cx);
        self.reveal_caret();
        cx.emit(Event::Edited);
        cx.notify();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if !self.settings.auto_save {
            return;
        }
        self.pause = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUTO_SAVE_AFTER).await;
            this.update(cx, |editor, cx| editor.save(cx)).ok();
        }));
    }

    fn step_lines(&mut self, by: isize, select: bool, cx: &mut Context<Self>) {
        self.moved(cx, true, |editor| {
            let line = editor.cursor_line();
            let current = editor.column_of(editor.text.cursor());
            let column = *editor.goal_column.get_or_insert(current);
            let target = line.saturating_add_signed(by).min(editor.starts.len() - 1);
            let at = if by < 0 && line == 0 {
                0
            } else if by > 0 && line == editor.starts.len() - 1 {
                editor.text.text().len()
            } else {
                editor.offset_at_column(target, column)
            };
            if select {
                editor.text.select_to(at);
            } else {
                editor.text.place_caret(at);
            }
        });
    }

    /// A page down begins with the last line now whole in view, and one up
    /// ends with the first: a line wraps onto any number of rows, so the
    /// lines drawn say how far that is. The caret keeps its place in the
    /// view, and at either end goes to the first or the last line.
    fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let (caret, top) = (self.cursor_line(), self.list.logical_scroll_top());
        let (bottom, last) = (self.last_whole_line(), self.starts.len() - 1);
        let next = if down { bottom } else { self.page_above(top) };
        let to = if down && bottom == last {
            last.max(caret + 1)
        } else if !down && top.item_ix == 0 {
            return self.step_lines(-(caret.max(1) as isize), false, cx);
        } else if next == top.item_ix {
            // One line fills the view.
            if down { top.item_ix + 1 } else { top.item_ix - 1 }
        } else {
            let within = caret.clamp(top.item_ix, bottom) - top.item_ix;
            self.list.scroll_to(ListOffset { item_ix: next, offset_in_item: px(0.) });
            (next + within).min(self.last_whole_line())
        };
        self.step_lines(to as isize - caret as isize, false, cx);
    }

    /// The last line laid out whole above the viewport's bottom, at least the
    /// one it begins with.
    fn last_whole_line(&self) -> usize {
        let (top, end) = (self.list.logical_scroll_top().item_ix, self.list.viewport_bounds().bottom());
        (top + 1..self.starts.len())
            .take_while(|line| self.list.bounds_for_item(*line).is_some_and(|row| row.bottom() <= end))
            .last()
            .unwrap_or(top)
    }

    /// The line a page up from `top` begins with. A line never laid out is of
    /// unknown height, and ends it early.
    fn page_above(&self, top: ListOffset) -> usize {
        let mut first = top.item_ix;
        let row = |line| self.list.bounds_for_item(line).map(|row| row.size.height);
        let mut left = self.list.viewport_bounds().size.height - row(first).unwrap_or_default();
        while first > 0 {
            self.list.scroll_to(ListOffset { item_ix: first - 1, offset_in_item: px(0.) });
            let Some(height) = row(first - 1).filter(|height| *height <= left) else {
                break;
            };
            left -= height;
            first -= 1;
        }
        self.list.scroll_to(top);
        first
    }

    fn line_start(&mut self, select: bool, cx: &mut Context<Self>) {
        self.moved(cx, false, |editor| {
            let at = editor.starts[editor.cursor_line()];
            if select {
                editor.text.select_to(at);
            } else {
                editor.text.place_caret(at);
            }
        });
    }

    fn line_end(&mut self, select: bool, cx: &mut Context<Self>) {
        self.moved(cx, false, |editor| {
            let at = editor.line_range(editor.cursor_line()).end;
            if select {
                editor.text.select_to(at);
            } else {
                editor.text.place_caret(at);
            }
        });
    }

    fn enter(&mut self, cx: &mut Context<Self>) {
        let line = self.line_range(self.cursor_line());
        let indent: String = self.text.text()[line]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        self.edit(cx, |text| text.replace(None, &format!("\n{indent}")));
    }

    fn tab(&mut self, cx: &mut Context<Self>) {
        let column = self.column_of(self.text.cursor());
        let width = self.settings.tab_size;
        let spaces = " ".repeat(width - column % width);
        self.edit(cx, |text| text.replace(None, &spaces));
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(selected) = self.text.selected_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
        true
    }

    fn press(
        &mut self,
        line: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let range = self.line_range(line);
        let column = self
            .layouts
            .borrow()
            .get(&line)
            .map(|layout| {
                layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|nearest| nearest)
            })
            .unwrap_or(0);
        let at = range.start + column.min(range.len());
        self.dragging = true;
        self.moved(cx, false, |editor| match event.click_count {
            1 if event.modifiers.shift => editor.text.select_to(at),
            1 => editor.text.place_caret(at),
            2 => editor.text.select_word_at(at),
            _ => {
                editor.text.place_caret(range.start);
                editor.text.select_to(range.end);
            }
        });
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging || event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        let hit = self.layouts.borrow().iter().find_map(|(line, layout)| {
            let bounds = layout.bounds();
            let (top, bottom) = (bounds.top(), bounds.bottom());
            (event.position.y >= top && event.position.y < bottom).then(|| {
                let column = layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|nearest| nearest);
                (*line, column)
            })
        });
        if let Some((line, column)) = hit {
            let range = self.line_range(line);
            let at = range.start + column.min(range.len());
            self.moved(cx, false, |editor| editor.text.select_to(at));
        }
    }

    // ------------------------------------------------------------- draw

    /// `line`'s highlights, with the find's occurrences washed in.
    fn with_find_washes(
        &self,
        line: usize,
        source: &str,
        runs: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(find) = &self.find else {
            return runs;
        };
        let active = find.active().filter(|hit| hit.unit == line);
        let washes: Vec<(Range<usize>, theme::Paint)> = find
            .query()
            .matches(source)
            .into_iter()
            .enumerate()
            .map(|(ordinal, range)| {
                let strong = active.is_some_and(|hit| hit.ordinal == ordinal);
                (
                    range,
                    if strong {
                        theme::FIND_ACTIVE_WASH
                    } else {
                        theme::FIND_MARK
                    },
                )
            })
            .collect();
        ferrite_pane::find::washed(runs, &washes)
    }

    fn render_line(&self, line: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let range = self.line_range(line);
        let source = &self.text.text()[range.clone()];
        let current = line == self.cursor_line();
        let tokens = ferrite_core::transcript::highlight_tokens(self.language, source);
        let highlights: Vec<(Range<usize>, HighlightStyle)> =
            ferrite_pane::pane::code(source, Some(tokens.as_slice()));
        let highlights = self.with_find_washes(line, source, highlights);
        let selection = self.text.selection();
        let within = (selection.start < range.end + 1 && selection.end > range.start)
            .then(|| {
                selection.start.max(range.start) - range.start
                    ..selection.end.min(range.end + 1) - range.start
            })
            .filter(|within| !within.is_empty());
        let focused = self.focus.is_focused(window);
        let caret =
            (current && selection.is_empty() && focused).then(|| self.text.cursor() - range.start);
        let code = CodeLine {
            text: StyledText::new(SharedString::from(source.to_string()))
                .with_highlights(highlights),
            selection: within,
            len: source.len(),
            caret,
            line,
            layouts: self.layouts.clone(),
            caret_bounds: self.caret_bounds.clone(),
            input: (current && focused).then(|| (self.focus.clone(), cx.entity())),
        };
        div()
            .flex()
            .w_full()
            .min_h(px(theme::LH_DIFF))
            .when(current && focused, |row| row.bg(theme::SEL))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                    editor.press(line, event, window, cx)
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .justify_end()
                    .w(px(theme::READER_NUMBER_W))
                    .pr(px(theme::READER_NUMBER_GAP))
                    .text_size(px(theme::T_SM))
                    .text_color(rgb(if current && focused {
                        theme::TEXT
                    } else {
                        theme::TEXT_2
                    }))
                    .child(SharedString::from((line + 1).to_string())),
            )
            .child(
                div()
                    .debug_selector(move || format!("editor-line-{line}"))
                    .flex_1()
                    .min_w_0()
                    .pr(px(theme::READER_NUMBER_GAP))
                    .when(!self.settings.wrap, |cell| {
                        cell.whitespace_nowrap().overflow_hidden()
                    })
                    .child(code),
            )
            .into_any_element()
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

macro_rules! on {
    ($root:expr, $cx:expr, $($action:ty => |$editor:ident, $cx2:ident| $body:expr),+ $(,)?) => {{
        let root = $root;
        $(let root = root.on_action($cx.listener(|$editor, _: &$action, _, $cx2| $body));)+
        root
    }};
}

/// The buttons of the status bar.
#[derive(Clone, Copy)]
enum BarAction {
    Retry,
    Discard,
    Reload,
    Overwrite,
}

impl BarAction {
    fn key(self) -> &'static str {
        match self {
            Self::Retry => "editor-retry",
            Self::Discard => "editor-discard",
            Self::Reload => "editor-reload",
            Self::Overwrite => "editor-overwrite",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Retry => "Retry",
            Self::Discard => "Discard",
            Self::Reload => "Reload",
            Self::Overwrite => "Overwrite",
        }
    }
}

impl Editor {
    /// What went wrong with a save, under the lines, with its way out.
    fn status_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        use BarAction::{Discard, Overwrite, Reload, Retry};
        let (message, actions): (SharedString, [BarAction; 2]) = match &self.save {
            SaveState::Idle | SaveState::Saving(_) | SaveState::Saved => return None,
            SaveState::Failed(error) => {
                (format!("Could not save: {error}").into(), [Retry, Discard])
            }
            SaveState::Conflict => ("This file changed on disk".into(), [Reload, Overwrite]),
            SaveState::ReloadFailed(error) => (
                format!("Could not reload: {error}").into(),
                [Reload, Overwrite],
            ),
        };
        let buttons = actions.into_iter().map(|action| {
            let key = action.key();
            div()
                .id(key)
                .debug_selector(move || key.into())
                .flex_shrink_0()
                .px(px(theme::S2))
                .rounded(px(theme::R_CTL))
                .hover_control(key)
                .text_color(rgb(theme::TEXT))
                .child(action.label())
                .on_click(
                    cx.listener(move |editor, _: &ClickEvent, _, cx| match action {
                        Retry => editor.save(cx),
                        Reload => editor.reload(cx),
                        Overwrite => editor.overwrite(cx),
                        Discard => cx.emit(Event::Discard),
                    }),
                )
        });
        Some(
            div()
                .debug_selector(|| "editor-status".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(theme::S2))
                .h(px(theme::SURFACE_BAR_H))
                .px(px(theme::S4))
                .border_t(px(theme::HAIRLINE_W))
                .border_color(theme::LINE)
                .font_family(theme::FONT_UI)
                .text_size(px(theme::T_MD))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(theme::DANGER))
                        .child(message),
                )
                .children(buttons),
        )
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let root = div()
            .debug_selector(|| "editor".into())
            .key_context(ferrite_ui::keymap::FILE_EDITOR)
            .track_focus(&self.focus)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .font_family(theme::FONT_CODE)
            .font_weight(theme::W_CODE)
            .text_size(px(theme::T_SM))
            .line_height(px(theme::LH_DIFF))
            .text_color(rgb(theme::SYN_PLAIN))
            .on_mouse_move(
                cx.listener(|editor, event: &MouseMoveEvent, _, cx| editor.drag(event, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _, _, _| editor.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|editor, _, _, _| editor.dragging = false),
            );
        let root = on!(root, cx,
            keys::Backspace => |e, cx| e.edit(cx, Line::backspace),
            keys::Delete => |e, cx| e.edit(cx, Line::delete),
            keys::DeleteWordLeft => |e, cx| e.edit(cx, Line::delete_word_left),
            keys::DeleteWordRight => |e, cx| e.edit(cx, Line::delete_word_right),
            keys::DeleteToStart => |e, cx| e.edit(cx, Line::delete_to_start),
            keys::DeleteToEnd => |e, cx| e.edit(cx, Line::delete_to_end),
            keys::Newline => |e, cx| e.edit(cx, Line::insert_newline),
            keys::Undo => |e, cx| {
                if e.text.undo() {
                    e.edit(cx, |_| {});
                }
            },
            keys::Redo => |e, cx| {
                if e.text.redo() {
                    e.edit(cx, |_| {});
                }
            },
            keys::Left => |e, cx| e.moved(cx, false, |e| e.text.move_left()),
            keys::Right => |e, cx| e.moved(cx, false, |e| e.text.move_right()),
            keys::WordLeft => |e, cx| e.moved(cx, false, |e| e.text.move_word_left()),
            keys::WordRight => |e, cx| e.moved(cx, false, |e| e.text.move_word_right()),
            keys::SelectLeft => |e, cx| e.moved(cx, false, |e| e.text.select_left()),
            keys::SelectRight => |e, cx| e.moved(cx, false, |e| e.text.select_right()),
            keys::SelectWordLeft => |e, cx| e.moved(cx, false, |e| e.text.select_word_left()),
            keys::SelectWordRight => |e, cx| e.moved(cx, false, |e| e.text.select_word_right()),
            keys::SelectAll => |e, cx| e.moved(cx, false, |e| e.text.select_all()),
            keys::Home => |e, cx| e.line_start(false, cx),
            keys::End => |e, cx| e.line_end(false, cx),
            keys::SelectHome => |e, cx| e.line_start(true, cx),
            keys::SelectEnd => |e, cx| e.line_end(true, cx),
            keys::Up => |e, cx| e.step_lines(-1, false, cx),
            keys::Down => |e, cx| e.step_lines(1, false, cx),
            PageUp => |e, cx| e.page(false, cx),
            PageDown => |e, cx| e.page(true, cx),
            Save => |e, cx| e.save(cx),
        );
        root.on_action(
            cx.listener(|editor, _: &ferrite_pane::find::Open, window, cx| {
                editor.open_find(window, cx)
            }),
        )
        .on_action(
            cx.listener(|editor, _: &ferrite_pane::find::Next, _, cx| editor.step_find(true, cx)),
        )
        .on_action(
            cx.listener(|editor, _: &ferrite_pane::find::Previous, _, cx| {
                editor.step_find(false, cx)
            }),
        )
        .on_action(
            cx.listener(|editor, _: &ferrite_pane::find::Close, window, cx| {
                editor.close_find(window, cx)
            }),
        )
        .on_action(cx.listener(|editor, _: &Enter, _, cx| editor.enter(cx)))
        .on_action(cx.listener(|editor, _: &Tab, _, cx| editor.tab(cx)))
        .on_action(cx.listener(|editor, _: &keys::Copy, _, cx| {
            if !editor.copy(cx) {
                cx.propagate();
            }
        }))
        .on_action(cx.listener(|editor, _: &keys::Cut, _, cx| {
            if editor.copy(cx) {
                editor.edit(cx, Line::backspace);
            } else {
                cx.propagate();
            }
        }))
        .on_action(cx.listener(|editor, _: &keys::Paste, _, cx| {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                editor.edit(cx, |line| line.replace(None, &text));
            }
        }))
        .child(
            list(self.list.clone(), move |line, window, cx| {
                this.update(cx, |editor, cx| editor.render_line(line, window, cx))
            })
            .w_full()
            .flex_1()
            .min_h_0()
            .pb(px(theme::S4)),
        )
        .children(self.status_bar(cx))
        .children(self.find.as_ref().map(|find| find.bar(cx)))
    }
}

/// The platform's text input into the line holding the caret.
impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf8(&range);
        actual.replace(self.utf16(&range));
        Some(self.text.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16(&self.text.selection()),
            reversed: self.text.reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.text.marked().map(|range| self.utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.text.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|range| self.utf8(&range));
        self.edit(cx, |line| line.replace(range, text));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|range| self.utf8(&range));
        let selection = selection.map(|range| self.utf8(&range));
        self.edit(cx, |line| line.replace_and_mark(range, text, selection));
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        *self.caret_bounds.borrow()
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Editor {
    fn utf8(&self, range: &Range<usize>) -> Range<usize> {
        self.text.offset_from_utf16(range.start)..self.text.offset_from_utf16(range.end)
    }

    fn utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.text.offset_to_utf16(range.start)..self.text.offset_to_utf16(range.end)
    }
}

/// One line's text with its selection and caret painted over it.
struct CodeLine {
    text: StyledText,
    /// The selected bytes of the line (a selected newline counts one past
    /// its end).
    selection: Option<Range<usize>>,
    /// The line's length in bytes.
    len: usize,
    caret: Option<usize>,
    line: usize,
    layouts: Rc<RefCell<HashMap<usize, TextLayout>>>,
    caret_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// The editor and its focus, while this line holds the caret: it takes
    /// the platform's text input.
    input: Option<(FocusHandle, Entity<Editor>)>,
}

impl IntoElement for CodeLine {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for CodeLine {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text
            .prepaint(id, inspector, bounds, &mut (), window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.text.layout().clone();
        self.layouts.borrow_mut().insert(self.line, layout.clone());
        let line_height = layout.line_height();
        if let Some(selection) = &self.selection {
            let at = |index: usize| {
                layout
                    .position_for_index(index.min(self.len))
                    .unwrap_or(bounds.origin)
            };
            let (from, to) = (at(selection.start), at(selection.end));
            // A selected newline washes a little past the line's end.
            let end_pad = if selection.end > self.len {
                px(theme::CH)
            } else {
                px(0.)
            };
            let mut top = from.y;
            while top <= to.y {
                let left = if top == from.y { from.x } else { bounds.left() };
                let right = if top == to.y {
                    to.x + end_pad
                } else {
                    bounds.right()
                };
                window.paint_quad(fill(
                    Bounds::from_corners(point(left, top), point(right, top + line_height)),
                    theme::SELECTION,
                ));
                top += line_height;
            }
        }
        self.text
            .paint(id, inspector, bounds, &mut (), &mut (), window, cx);
        if let Some(caret) = self.caret {
            let at = layout.position_for_index(caret).unwrap_or(bounds.origin);
            let block = Bounds::new(at, size(px(theme::CARET_W), line_height));
            window.paint_quad(fill(block, rgb(theme::TEXT)));
            *self.caret_bounds.borrow_mut() = Some(block);
        }
        if let Some((focus, editor)) = self.input.take() {
            window.handle_input(&focus, ElementInputHandler::new(bounds, editor), cx);
        }
    }
}

impl Editor {
    pub fn save_state(&self) -> &SaveState {
        &self.save
    }

    /// The selected text, and the lines it is on as `:12` or `:12-14`.
    pub(super) fn selection(&self) -> Option<(String, String)> {
        let text = self.text.selected_text()?.to_string();
        let range = self.text.selection();
        // A selection that ends at a line's start holds none of that line.
        let end = range.end - usize::from(text.ends_with('\n'));
        let (first, last) = (self.line_of(range.start) + 1, self.line_of(end) + 1);
        let lines = if first == last { format!(":{first}") } else { format!(":{first}-{last}") };
        Some((lines, text))
    }

    pub fn text(&self) -> &str {
        self.text.text()
    }

    /// Whether leaving would lose this buffer's text: it is dirty, and
    /// `flush_for_quit` will not write it, because auto save is off, the
    /// disk refused its last write, or the file changed under it.
    pub fn lost_by_leaving(&self) -> bool {
        self.is_dirty()
            && (self.remote.is_some()
                || !self.settings.auto_save
                || self.refused
                || save::changed_on_disk(&self.path, self.on_disk))
    }

    /// A quit's last write. Auto save promised the text would reach the
    /// disk, so what its pause has not yet written is written now, unless
    /// the file changed under the buffer.
    pub fn flush_for_quit(&mut self) {
        if self.remote.is_some() || !self.is_dirty() || !self.settings.auto_save {
            return;
        }
        let outcome = save::write(&self.path, self.text.text(), Some(self.on_disk), self.writer);
        self.refused = matches!(outcome, Outcome::Refused(_));
        if let Outcome::Written(on_disk) = outcome {
            self.saved_revision = self.revision;
            self.on_disk = on_disk;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Editor {
    pub fn caret_line_for_test(&self) -> usize {
        self.cursor_line() + 1
    }

    /// Whether line `line` (1-based) is laid out inside the viewport.
    pub fn line_in_view_for_test(&self, line: usize) -> bool {
        let viewport = self.list.viewport_bounds();
        self.list.bounds_for_item(line - 1).is_some_and(|bounds| {
            bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()
        })
    }

    /// The first line (1-based) the viewport shows.
    pub fn top_line_for_test(&self) -> usize {
        self.list.logical_scroll_top().item_ix + 1
    }

    pub fn find_count_for_test(&self) -> Option<String> {
        self.find.as_ref()?.count().map(|count| count.to_string())
    }

    pub fn caret_for_test(&self) -> usize {
        self.text.cursor()
    }

    /// Writes fail as a read-only disk would.
    pub fn refuse_writes(&mut self) {
        self.writer = |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refused",
            ))
        };
    }

    pub fn allow_writes(&mut self) {
        self.writer = save::replace_file;
    }

    /// What typing `text` at the caret does.
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.edit(cx, |line| line.replace(None, text));
    }
}

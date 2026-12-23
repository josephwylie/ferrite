//! Files, the prototype's: the Panel's Files Surface (ADR 0039), the
//! checkout's tree at the left and the open file beside it.
//!
//! - **Head:** the Surface's one row (`SurfaceHead`): the open file's name
//!   and save state, then what it offers (Show changes, its other face,
//!   Word wrap, Copy contents), then the tree's toggle and the Files menu.
//! - **Tree** (`tree`): as wide as its edge is dragged, one width for every
//!   Thread, folders that open on a press, git's colour on each name; a
//!   right-click on a row offers `Attach as context`, `Copy ›` and `Show in
//!   Finder`, one off the rows the Files menu. Its filter is always over it
//!   (⌘P takes the keyboard there); `?` and words search inside the files,
//!   a row for each match, which opens at its line.
//! - **Editor** (`editor`): a text file edits, with Auto save. Prose (a
//!   `.md` or `.txt`) opens as the reader reads it — the reading face,
//!   Markdown rendered — and `Show source` swaps in the editor; a line to
//!   go to opens the source. An image opens in the Pane's lightbox, as one
//!   in the conversation does; any other file that is no text names its
//!   kind and offers its own app.
//! - **Cite** (`cite`): a selection in the open file offers the Cite pill,
//!   which quotes it, its file and lines named, into the Composer.
//! - **Tabs:** with two files open or more, a strip over the editor (a
//!   preview tab, one a press opened and the next press replaces, reads in
//!   italic; typing or a second press keeps it). It scrolls sideways when
//!   it overflows, a chevron at each end with more, and the shown one is
//!   always brought into view. Each is a stop in the Panel's keyboard row
//!   (`ferrite_ui::stop`): ←→ step, ⏎ shows, ⌫ and ⌘W close. The view
//!   declares them (`tab_stops`); the window enters them in its row and
//!   hands back each one's handle.
//! - **Empty:** `Open files appear here`.
//! - **The Files menu:** Refresh file tree, Collapse all folders, Show file
//!   tree (⇧⌘Y), Preview tabs, Auto save, Word wrap, Tab size.
//!
//! Every Thread's Files live in one view of their own (ADR 0041), which
//! the Panel draws as the Files Surface's body. What it draws of the
//! window it reads through a `Source`, which the Cockpit makes over itself
//! (`files_inputs`) and a test over a fixture; what it asks of the window
//! (a file opened from the tree, Show changes, Attach, a menu, ⌘P) it
//! says as a `FilesEvent`. Every way a file opens in a tab goes
//! through the window, which opens it here with `open`. Making a Thread's
//! Files needs its checkout, the machine and the tabs it was left with, so
//! the window makes them (`make`) and keeps the saved tabs (`WorkingSets`,
//! files.json).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ferrite_core::file_operations::Reply as FileReply;
use ferrite_core::ThreadKey;
use ferrite_pane::composer::{Composer, Role};
use ferrite_pane::preview::{settle_markdown_found, PreviewFind};
use ferrite_reviewr::search::SearchResults;
use ferrite_ui::components::MenuDoor;
use ferrite_ui::menu;
use ferrite_ui::source::Source;
use ferrite_ui::stop::Semantics;
use ferrite_ui::tab_scroll::TabScroll;
use ferrite_ui::theme;
use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable as _, ListState, Pixels, ScrollHandle,
    Window,
};

use crate::changes::ChangesView;
use crate::remote_files::{self, RemoteFiles};
pub use editor::Editor;
use pdf::Pdf;
use tab::{file_kind, Reading, Rendered, Tab, TabBody, Unshown};
use tree::FileTree;
use working_set::{OpenFile, WorkingSet};

mod cite;
mod draw;
pub mod editor;
mod pdf;
mod pdf_pages;
#[cfg(any(test, feature = "test-support"))]
mod readbacks;
mod save;
mod tab;
mod table;
mod tree;
mod working_set;

#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-support"))]
pub use editor::AUTO_SAVE_AFTER;
#[cfg(any(test, feature = "test-support"))]
pub use pdf_pages::sample as sample_pdf;
#[cfg(any(test, feature = "test-support"))]
pub use save::SaveState as FileSaveState;
#[cfg(any(test, feature = "test-support"))]
pub use tree::Status as FileStatus;
pub use working_set::WorkingSets;

/// The filter field's key context: ⏎ opens the first match, Escape empties
/// the field.
pub const FILTER_CONTEXT: &str = "FilesFilter";

/// The tab sizes the menu offers.
const TAB_SIZES: [usize; 3] = [2, 4, 8];
/// How far past the viewport a table's rows and a PDF's pages are measured: a
/// tall window's height, for PageUp goes no farther than what is.
const PAGE_OVERDRAW: f32 = editor::OVERDRAW * 3.;

gpui::actions!(files, [OpenFirst, ClearFilter]);

/// What the Files menu and the head's buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    ToggleTree,
    CollapseAll,
    /// Read the tree and git's word again.
    Refresh,
    TogglePreviewTabs,
    ToggleAutoSave,
    ToggleWrap,
    TabSize(usize),
    /// A tree row's: attach the file, copy its path, show it in the file
    /// manager.
    Attach,
    CopyAbsolute,
    CopyRelative,
    CopyName,
    /// The open file's text, as it stands in its buffer.
    CopyContents,
}

/// A parent row's submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sub {
    Copy,
    TabSize,
}

/// What a row of a Files menu does: a verb, a submenu beside it, or
/// `Show in` the file manager, which the window answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Verb(Verb),
    Sub(Sub),
    Reveal,
}

struct Files {
    tree: FileTree,
    remote: Option<RemoteFiles>,
    filter: Entity<Composer>,
    tabs: Vec<Tab>,
    active: Option<usize>,
    settings: editor::Settings,
    preview_tabs: bool,
    show_tree: bool,
    tree_scroll: ScrollHandle,
    tab_scroll: TabScroll,
    /// The tree row a right-click is on, for the menu's verbs.
    pressed: Option<PathBuf>,
    /// Counts the git status reads started; only the latest one lands.
    status_reads: u64,
}

impl Files {
    fn active_path(&self) -> Option<&Path> {
        self.active.map(|at| self.tabs[at].path.as_path())
    }

    /// `path` in the checkout as git and the agent write it, with `/` on
    /// every platform.
    fn relative(&self, path: &Path) -> String {
        let inside = path.strip_prefix(self.tree.root()).unwrap_or(path);
        let relative = inside.to_string_lossy();
        if cfg!(windows) { relative.replace('\\', "/") } else { relative.into_owned() }
    }

    /// Whether a buffer holds text the disk does not have yet.
    fn holds_edits(&self, cx: &gpui::App) -> bool {
        self.tabs.iter().any(|tab| match &tab.body {
            TabBody::Code(editor) => editor.read(cx).is_dirty(),
            TabBody::Pdf(_) | TabBody::Unshown(_) => false,
        })
    }

    /// The tabs the strip draws: every one once two files are open, none
    /// for one (the tree shows it picked).
    fn strip(&self) -> &[Tab] {
        if self.tabs.len() < 2 {
            &[]
        } else {
            &self.tabs
        }
    }

    /// Each tab the strip draws as a stop of the Panel's row, in tab
    /// order: its file, named for its file's name and selected while it
    /// shows.
    fn stops(&self) -> impl Iterator<Item = (&Path, Semantics)> {
        self.strip().iter().enumerate().map(|(at, tab)| {
            (tab.path.as_path(), Semantics::tab(tab.name(), self.active == Some(at)))
        })
    }

    fn working_set(&self) -> WorkingSet {
        WorkingSet {
            files: self
                .tabs
                .iter()
                .map(|tab| OpenFile {
                    path: tab.path.clone(),
                    preview: tab.preview,
                })
                .collect(),
            active: self.active,
            settings: self.settings,
            preview_tabs: self.preview_tabs,
            show_tree: self.show_tree,
        }
    }
}

/// Every Thread's Files, and the ones a gone Thread left with an edit the
/// disk does not have. One view, not one per Thread: a gone Thread's
/// buffers stay with it until they are written.
pub struct FilesView {
    inputs: Source<FilesInputs>,
    threads: HashMap<ThreadKey, Files>,
    /// Files whose Thread is gone, kept while a buffer holds an edit the
    /// disk does not have: auto save still writes it, a quit still flushes
    /// it, and leaving still names it.
    orphaned: Vec<(ThreadKey, Files)>,
    /// How wide the tree is drawn, whichever Thread's.
    tree_w: f32,
    /// The Cite pill on offer over the open file.
    cite: Option<cite::Offer>,
}

/// What Files draws from, as the window has it this frame.
pub struct FilesInputs {
    /// The Thread whose Panel shows Files.
    pub thread: ThreadKey,
    /// The handle of each file tab's stop in the Panel's row, by its file:
    /// the stops `tab_stops` declared, as the window entered them.
    pub stops: HashMap<PathBuf, FocusHandle>,
    /// The diffs read, for `Show changes` on a file the last read lists.
    pub changes: Entity<ChangesView>,
    /// The head's `⋯`, which opens the Files menu.
    pub more: MenuDoor,
}

/// What Files asks of the window.
pub enum FilesEvent {
    /// A press in the tree, the filter's ⏎: an image opens in the Pane's
    /// lightbox, any other file in a tab, at `line` (1-based).
    Open { thread: ThreadKey, path: PathBuf, line: Option<u32>, keep: bool },
    /// The filter asks what is inside the checkout's files: the window
    /// answers with `land_search`.
    Search { thread: ThreadKey, query: String },
    /// `Show changes`: the file's diff, in Changes.
    ShowChanges { thread: ThreadKey, path: String },
    /// `Attach as context`: the file in the Thread's Composer, or on a
    /// machine a line naming it.
    Attach { thread: ThreadKey, path: PathBuf, remote: bool },
    /// The Cite pill, or its key: the selection, its file and lines named,
    /// as a quote in the Thread's Composer.
    Cite { thread: ThreadKey, quote: String },
    /// A right-click on a tree row: its menu, at the press.
    Menu { thread: ThreadKey, at: gpui::Point<Pixels> },
    /// The head's `⋯`: the Files menu (`more_rows`), under its button.
    MoreButton { thread: ThreadKey },
    /// A right-click in the tree off its rows: the Files menu, at the
    /// press.
    More { thread: ThreadKey, at: gpui::Point<Pixels> },
    /// A tab whose close waited on its write, or whose failed buffer was
    /// discarded, is gone: it stood `at` in the row.
    Closed { thread: ThreadKey, path: PathBuf, at: usize },
}

impl EventEmitter<FilesEvent> for FilesView {}

/// The least the tree is dragged to. Its file keeps `FILES_TREE_W`.
const TREE_LEAST_W: f32 = theme::FILES_TREE_W * 2. / 3.;

impl FilesView {
    pub fn new(inputs: Source<FilesInputs>) -> Self {
        Self {
            inputs,
            threads: HashMap::new(),
            orphaned: Vec::new(),
            tree_w: theme::FILES_TREE_W,
            cite: None,
        }
    }

    fn files_of(&mut self, thread: ThreadKey) -> Option<&mut Files> {
        self.threads.get_mut(&thread)
    }

    fn files_ref(&self, thread: ThreadKey) -> Option<&Files> {
        self.threads.get(&thread)
    }

    pub fn tree_w(&self) -> f32 {
        self.tree_w
    }

    /// Draw every Thread's tree `w` wide, never under `TREE_LEAST_W`.
    pub fn set_tree_w(&mut self, w: f32, cx: &mut Context<Self>) {
        self.tree_w = w.max(TREE_LEAST_W);
        cx.notify();
    }

    /// Whether `thread`'s Files are made.
    pub fn holds(&self, thread: ThreadKey) -> bool {
        self.threads.contains_key(&thread)
    }

    /// Whether `thread`'s Files read and write on a machine.
    pub fn is_remote(&self, thread: ThreadKey) -> bool {
        self.files_ref(thread).is_some_and(|files| files.remote.is_some())
    }

    /// `thread`'s Files, rooted at its checkout `root`, read through
    /// `remote` when its Thread is on another machine, with the tabs and
    /// settings `stored` kept.
    pub fn make(
        &mut self,
        thread: ThreadKey,
        root: PathBuf,
        remote: Option<RemoteFiles>,
        stored: Option<WorkingSet>,
        cx: &mut Context<Self>,
    ) {
        let filter = cx.new(|cx| {
            let mut field = Composer::new(cx);
            field.set_role(Role::Field(Some(FILTER_CONTEXT)), cx);
            field
        });
        cx.subscribe(
            &filter,
            move |view, field, _: &ferrite_pane::composer::Edited, cx| {
                let text = field.read(cx).text().to_string();
                if let Some(files) = view.files_of(thread) {
                    if let Some(query) = files.tree.set_filter(text) {
                        cx.emit(FilesEvent::Search { thread, query });
                    } else if files.remote.is_some() {
                        view.read_tree(thread, cx);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        let mut files = Files {
            tree: if remote.is_some() {
                FileTree::remote(root)
            } else {
                FileTree::new(root)
            },
            remote,
            filter,
            tabs: Vec::new(),
            active: None,
            settings: editor::Settings::default(),
            preview_tabs: true,
            show_tree: true,
            tree_scroll: ScrollHandle::new(),
            tab_scroll: TabScroll::default(),
            pressed: None,
            status_reads: 0,
        };
        if let Some(stored) = stored {
            files.settings = stored.settings;
            files.preview_tabs = stored.preview_tabs;
            files.show_tree = stored.show_tree;
            for open in stored.files {
                let tab = Self::read_tab(
                    open.path,
                    open.preview,
                    files.settings,
                    files.remote.clone(),
                    thread,
                    cx,
                );
                files.tabs.push(tab);
            }
            files.active = stored.active.filter(|at| *at < files.tabs.len());
            if let Some(active) = files.active {
                let path = files.tabs[active].path.clone();
                files.tree.reveal(&path);
            }
        }
        self.threads.insert(thread, files);
        self.read_tree(thread, cx);
    }

    /// Open `path` in `thread`'s editor (at `line`, 1-based). `keep` opens it
    /// as a tab of its own; else it is a preview tab that the next open
    /// replaces.
    /// `beside`: the tree stands beside the editor, else it gives way to it.
    pub fn open(
        &mut self,
        thread: ThreadKey,
        path: PathBuf,
        line: Option<u32>,
        keep: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        files.tree.reveal(&path);
        if let Some(at) = files.tabs.iter().position(|tab| tab.path == path) {
            files.active = Some(at);
            files.tabs[at].preview &= !keep;
            files.tabs[at].follow_disk(cx);
        } else {
            let preview = files.preview_tabs && !keep;
            let settings = files.settings;
            let remote = files.remote.clone();
            let tab = Self::read_tab(path, preview, settings, remote, thread, cx);
            let Some(files) = self.files_of(thread) else {
                return;
            };
            if preview {
                if let Some(at) = files.tabs.iter().position(|tab| tab.preview) {
                    files.tabs.remove(at);
                }
            }
            files.tabs.push(tab);
            files.active = Some(files.tabs.len() - 1);
        }
        let Some(files) = self.files_of(thread) else {
            return;
        };
        let at = files.active.unwrap_or_default();
        files.tab_scroll.reveal(at);
        let tab = &mut files.tabs[at];
        tab.line = line;
        if let Some(line) = line {
            tab.show_source();
            if let Some(editor) = tab.shown_editor() {
                editor.update(cx, |editor, cx| editor.go_to_line(line as usize, cx));
            }
        }
        if files.remote.is_some() {
            self.read_tree(thread, cx);
        }
        cx.notify();
    }

    fn read_tab(
        path: PathBuf,
        preview: bool,
        settings: editor::Settings,
        remote: Option<RemoteFiles>,
        thread: ThreadKey,
        cx: &mut Context<Self>,
    ) -> Tab {
        static LOADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let load = LOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(remote) = remote {
            let answer = remote.read(&path, cx);
            let opened = path.clone();
            cx.spawn(async move |view, cx| {
                let result = cx.background_executor().spawn(async move { remote_files::receive(answer).await }).await;
                let _ = view.update(cx, |view, cx| {
                    let Some(files) = view.files_ref(thread).filter(|files| files.remote.as_ref().is_some_and(|current| current.same_workspace(&remote))) else { return; };
                    let Some(at) = files.tabs.iter().position(|tab| tab.load == load && tab.path == opened) else { return; };
                    let settings = files.settings;
                    let line = files.tabs[at].line;
                    let (body, reading) = match result {
                        Ok(FileReply::Text { text, .. }) => {
                            let editor = Self::editor_for(&opened, text, settings, thread, cx);
                            editor.update(cx, |editor, cx| {
                                editor.set_remote(remote);
                                if let Some(line) = line { editor.go_to_line(line as usize, cx); }
                            });
                            (TabBody::Code(editor), Reading::Plain)
                        }
                        Ok(FileReply::Binary) => (TabBody::Unshown(Unshown::Remote("This remote file is not text. Use the remote terminal to open or copy it.".into())), Reading::Plain),
                        Ok(_) => (TabBody::Unshown(Unshown::Remote("Update Ferrite on this machine to open remote files.".into())), Reading::Plain),
                        Err(error) => (TabBody::Unshown(Unshown::Remote(error.to_string())), Reading::Plain),
                    };
                    if let Some(tab) = view.files_of(thread).and_then(|files| files.tabs.get_mut(at)) {
                        tab.body = body;
                        tab.reading = reading;
                    }
                    cx.notify();
                });
            }).detach();
            return Tab {
                path,
                preview,
                body: TabBody::Unshown(Unshown::Loading),
                reading: Reading::Plain,
                load,
                line: None,
            };
        }
        let (body, reading) = if pdf::draws(&path) {
            let pdf = cx.new(|cx| Pdf::new(path.clone(), cx));
            cx.observe(&pdf, |_, _, cx| cx.notify()).detach();
            (TabBody::Pdf(pdf), Reading::Plain)
        } else {
            Self::read_text(&path, settings, thread, cx)
        };
        Tab {
            path,
            preview,
            body,
            reading,
            load,
            line: None,
        }
    }

    fn read_text(
        path: &Path,
        settings: editor::Settings,
        thread: ThreadKey,
        cx: &mut Context<Self>,
    ) -> (TabBody, Reading) {
        match std::fs::read(path) {
            Err(_) => (TabBody::Unshown(Unshown::Unreadable), Reading::Plain),
            Ok(bytes) => match String::from_utf8(bytes) {
                Err(_) => (TabBody::Unshown(Unshown::Binary(file_kind(path))), Reading::Plain),
                Ok(source) => {
                    let reading = Reading::rendered(path, &source).unwrap_or(Reading::Plain);
                    (TabBody::Code(Self::editor_for(path, source, settings, thread, cx)), reading)
                }
            },
        }
    }

    fn editor_for(
        path: &Path,
        source: String,
        settings: editor::Settings,
        thread: ThreadKey,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let editor = cx.new(|cx| Editor::new(path, source, settings, cx));
        cx.subscribe(&editor, move |view, editor, event: &editor::Event, cx| {
            let Some(files) = view.files_of(thread) else {
                return;
            };
            let Some(at) = files
                .tabs
                .iter()
                .position(|tab| matches!(&tab.body, TabBody::Code(own) if *own == editor))
            else {
                return;
            };
            match event {
                // Typing keeps a preview tab.
                editor::Event::Edited => files.tabs[at].preview = false,
                editor::Event::Settled if !editor.read(cx).is_closing_clean() => {
                    files.tabs[at].follow_text(editor.read(cx), cx);
                    view.show_question(thread, at, cx);
                }
                editor::Event::Settled | editor::Event::Discard => {
                    let path = files.tabs[at].path.clone();
                    view.remove_tab(thread, at, cx);
                    return cx.emit(FilesEvent::Closed { thread, path, at });
                }
            }
            cx.notify();
        })
        .detach();
        editor
    }

    /// Swap a Markdown or prose file between its rendered face and its
    /// source, which edits and takes the keyboard.
    fn toggle_reading(&mut self, thread: ThreadKey, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.files_of(thread).and_then(|files| files.tabs.get_mut(at)) else {
            return;
        };
        let TabBody::Code(editor) = &tab.body else {
            return;
        };
        match &tab.reading {
            Reading::Plain => return,
            Reading::Source => {
                let Some(rendered) = Reading::rendered(&tab.path, editor.read(cx).text()) else {
                    return;
                };
                tab.reading = rendered;
            }
            Reading::Rendered(_) | Reading::Table(_) => {
                tab.reading = Reading::Source;
                let focus = editor.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
        }
        cx.notify();
    }

    /// Read the tree, git's word and the open files again: the Files tab is
    /// brought forward again, and what changed in the checkout while it was
    /// away shows.
    pub fn refresh(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.read_tree(thread, cx);
        self.follow_disk(thread, cx);
    }

    fn read_tree(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        files.tree.refresh();
        files.status_reads += 1;
        let read = files.status_reads;
        let root = files.tree.root().to_path_buf();
        if let Some(remote) = files.remote.clone() {
            let (directories, search) = files.tree.remote_request();
            let answer = remote.snapshot(directories, search, cx);
            cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { remote_files::receive(answer).await })
                    .await;
                let result = match result {
                    Ok(FileReply::Snapshot(snapshot)) => Ok(snapshot),
                    Ok(_) => Err("Update Ferrite on this machine to browse remote files.".into()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = view.update(cx, |view, cx| {
                    if let Some(files) = view.files_of(thread).filter(|files| {
                        files.status_reads == read
                            && files
                                .remote
                                .as_ref()
                                .is_some_and(|current| current.same_workspace(&remote))
                    }) {
                        files.tree.set_remote(result);
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        cx.spawn(async move |view, cx| {
            let status = {
                let root = root.clone();
                cx.background_executor().spawn(async move { FileTree::read_status(&root) }).await
            };
            view.update(cx, |view, cx| {
                if let Some(files) = view
                    .files_of(thread)
                    .filter(|files| files.status_reads == read && files.tree.root() == root)
                {
                    files.tree.set_status(status);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn select_tab(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        if let Some(files) = self.files_of(thread) {
            files.active = Some(at);
            files.tabs[at].follow_disk(cx);
            files.tab_scroll.reveal(at);
            cx.notify();
        }
    }

    /// Close a tab, unless its text is not on disk: it is written first, and
    /// stays with its status bar when that fails.
    pub fn close_tab(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        if let TabBody::Code(editor) = &files.tabs[at].body {
            if !editor.update(cx, |editor, cx| editor.request_close(cx)) {
                return self.show_question(thread, at, cx);
            }
        }
        self.remove_tab(thread, at, cx);
    }

    /// A close that needs an answer brings its tab's source forward: the
    /// status bar that asks is the editor's.
    fn show_question(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        let tab = &mut files.tabs[at];
        if matches!(&tab.body, TabBody::Code(editor) if editor.read(cx).is_closing_stuck()) {
            tab.show_source();
            self.select_tab(thread, at, cx);
        }
    }

    fn reload_tab(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        let (path, settings) = (files.tabs[at].path.clone(), files.settings);
        let preview = files.tabs[at].preview;
        let remote = files.remote.clone();
        let tab = Self::read_tab(path, preview, settings, remote, thread, cx);
        if let Some(slot) = self
            .files_of(thread)
            .and_then(|files| files.tabs.get_mut(at))
        {
            *slot = tab;
        }
        cx.notify();
    }

    fn remove_tab(&mut self, thread: ThreadKey, at: usize, cx: &mut Context<Self>) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        files.tabs.remove(at);
        files.active = files.tabs.len().checked_sub(1).map(|last| {
            let active = files.active.unwrap_or_default();
            if at < active { active - 1 } else { active.min(last) }
        });
        cx.notify();
    }

    /// `thread`'s file tabs as stops of the Panel's row, in the order they
    /// are drawn: each tab's file and what its stop says of itself.
    pub fn tab_stops(&self, thread: ThreadKey) -> Vec<(PathBuf, Semantics)> {
        self.files_ref(thread).map_or_else(Vec::new, |files| {
            files.stops().map(|(path, semantics)| (path.to_path_buf(), semantics)).collect()
        })
    }

    /// Where `path`'s tab stands in the tabs row.
    pub fn tab_index(&self, thread: ThreadKey, path: &Path) -> Option<usize> {
        self.files_ref(thread)?.tabs.iter().position(|tab| tab.path == path)
    }

    /// Bring file tab `at` into view in the tabs row.
    pub fn reveal_tab(&mut self, thread: ThreadKey, at: usize) {
        if let Some(files) = self.files_of(thread) {
            files.tab_scroll.reveal(at);
        }
    }

    /// Whether a tabs row is mid-ease or owes the frame that checks its aim.
    /// Asked once a frame, after the row is built (`TabScroll::settle`).
    fn tabs_scrolling(&self, cx: &gpui::App) -> bool {
        self.threads.values().any(|files| files.tab_scroll.running(cx))
    }

    /// Every Files and its Thread, a gone Thread's included.
    fn every_files(&self) -> impl Iterator<Item = (ThreadKey, &Files)> {
        self.threads
            .iter()
            .chain(self.orphaned.iter().map(|(thread, files)| (thread, files)))
            .map(|(thread, files)| (*thread, files))
    }

    /// A quit's last chance for text auto save has not yet written.
    pub fn flush_for_quit(&mut self, cx: &mut Context<Self>) {
        let editors: Vec<_> = self
            .every_files()
            .flat_map(|(_, files)| files.tabs.iter())
            .filter_map(|tab| match &tab.body {
                TabBody::Code(editor) => Some(editor.clone()),
                TabBody::Pdf(_) | TabBody::Unshown(_) => None,
            })
            .collect();
        for editor in editors {
            editor.update(cx, |editor, _| editor.flush_for_quit());
        }
    }

    /// How many of `machine`'s Threads' buffers hold edits that letting
    /// the machine go (or leaving) would lose, or `None` when none.
    pub fn unsaved_at_leaving(
        &self,
        machine: ferrite_core::MachineId,
        cx: &gpui::App,
    ) -> Option<usize> {
        let lost = self
            .every_files()
            .filter(|(thread, _)| thread.machine() == machine)
            .flat_map(|(_, files)| files.tabs.iter())
            .filter(|tab| match &tab.body {
                TabBody::Code(editor) => editor.read(cx).lost_by_leaving(),
                TabBody::Pdf(_) | TabBody::Unshown(_) => false,
            })
            .count();
        (lost > 0).then_some(lost)
    }

    /// Each live Thread's tabs and settings.
    pub fn working_sets(&self) -> impl Iterator<Item = (ThreadKey, WorkingSet)> + '_ {
        self.threads
            .iter()
            .map(|(&thread, files)| (thread, files.working_set()))
    }

    /// The buffers of `thread` that hold no edits of their own take their
    /// file's new text.
    pub fn follow_disk(&self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some(files) = self.files_ref(thread) else {
            return;
        };
        for tab in &files.tabs {
            tab.follow_disk(cx);
        }
    }

    /// Every Thread `keep` refuses takes its Files with it, but for a buffer
    /// that holds an edit the disk does not have yet.
    pub fn forget(&mut self, keep: impl Fn(ThreadKey) -> bool, cx: &gpui::App) {
        let gone: Vec<ThreadKey> = self.threads.keys().copied().filter(|&thread| !keep(thread)).collect();
        for thread in gone {
            self.orphaned.extend(self.threads.remove(&thread).map(|files| (thread, files)));
        }
        self.orphaned.retain(|(_, files)| files.holds_edits(cx));
    }

    /// ⌘P: the tree's filter takes the keyboard.
    pub fn go_to_file(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(files) = self.files_of(thread) {
            files.show_tree = true;
            let focus = files.filter.read(cx).focus_target(window, cx);
            window.focus(&focus, cx);
        }
    }

    /// Escape in the filter: it empties, and the tree is whole again. An
    /// empty one leaves the key to the window.
    fn clear_filter(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some(field) = self.files_ref(thread).map(|files| files.filter.clone()) else {
            return;
        };
        if field.read(cx).text().is_empty() {
            cx.propagate();
        } else {
            field.update(cx, |field, cx| field.set(String::new(), cx));
        }
    }

    fn open_first_match(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let first = self
            .files_of(thread)
            .and_then(|files| files.tree.rows().rows.into_iter().find(|row| !row.entry.dir));
        if let Some(row) = first {
            let line = row.hit.map(|hit| hit.line);
            cx.emit(FilesEvent::Open { thread, path: row.entry.path, line, keep: false });
        }
    }

    /// The window's answer to `FilesEvent::Search`: shown while the filter
    /// still asks for `query`.
    pub fn land_search(
        &mut self,
        thread: ThreadKey,
        query: &str,
        answer: Result<SearchResults, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(files) = self.files_of(thread) {
            files.tree.land_search(query, answer);
            cx.notify();
        }
    }

    /// A Files menu verb (the ⋯ menu's rows, a tree row's menu).
    pub fn run_verb(&mut self, thread: ThreadKey, verb: Verb, cx: &mut Context<Self>) {
        let Some(files) = self.files_of(thread) else {
            return;
        };
        let pressed = files.pressed.clone();
        let remote = files.remote.is_some();
        match verb {
            Verb::ToggleTree => files.show_tree = !files.show_tree,
            Verb::CollapseAll => files.tree.collapse_all(),
            Verb::Refresh => self.refresh(thread, cx),
            Verb::TogglePreviewTabs => files.preview_tabs = !files.preview_tabs,
            Verb::ToggleAutoSave => files.settings.auto_save = !files.settings.auto_save,
            Verb::ToggleWrap => files.settings.wrap = !files.settings.wrap,
            Verb::TabSize(size) => files.settings.tab_size = size,
            Verb::Attach => {
                if let Some(path) = pressed {
                    cx.emit(FilesEvent::Attach { thread, path, remote });
                }
            }
            Verb::CopyContents => {
                if let Some(TabBody::Code(editor)) = files.active.map(|at| &files.tabs[at].body) {
                    let text = editor.read(cx).text().to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            Verb::CopyAbsolute | Verb::CopyRelative | Verb::CopyName => {
                let root = files.tree.root().to_path_buf();
                if let Some(path) = pressed {
                    let text = match verb {
                        Verb::CopyAbsolute => path.to_string_lossy().into_owned(),
                        Verb::CopyRelative => path
                            .strip_prefix(&root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .into_owned(),
                        _ => path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                    };
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
        }
        // The editors follow the menu's settings.
        if let Some(files) = self.files_of(thread) {
            let settings = files.settings;
            for tab in &files.tabs {
                if let TabBody::Code(editor) = &tab.body {
                    editor.update(cx, |editor, cx| editor.configure(settings, cx));
                }
            }
        }
        cx.notify();
    }

    /// The path a tree row's right-click is on (`MenuTarget::File`).
    pub fn pressed(&self, thread: ThreadKey) -> Option<PathBuf> {
        self.files_ref(thread)?.pressed.clone()
    }

    /// The rows of the Files ⋯ menu.
    pub fn more_rows(&self, thread: ThreadKey) -> Vec<Option<(menu::Item, Row)>> {
        let Some(files) = self.files_ref(thread) else {
            return Vec::new();
        };
        let check = |label: &'static str, on: bool, verb: Verb| {
            let mut item = menu::Item::new(label);
            item.checked = on;
            Some((item, Row::Verb(verb)))
        };
        let tree = {
            let chord = ferrite_ui::components::bound_chord("cockpit::ToggleFileTree").unwrap_or_default();
            let mut item = menu::Item::new("Show file tree").shortcut(chord);
            item.checked = files.show_tree;
            Some((item, Row::Verb(Verb::ToggleTree)))
        };
        vec![
            Some((menu::Item::new("Refresh file tree"), Row::Verb(Verb::Refresh))),
            Some((menu::Item::new("Collapse all folders"), Row::Verb(Verb::CollapseAll))),
            None,
            tree,
            None,
            check("Preview tabs", files.preview_tabs, Verb::TogglePreviewTabs),
            check("Auto save", files.settings.auto_save, Verb::ToggleAutoSave),
            None,
            check("Word wrap", files.settings.wrap, Verb::ToggleWrap),
            None,
            Some((
                menu::Item::new("Tab size").detail(files.settings.tab_size.to_string()),
                Row::Sub(Sub::TabSize),
            )),
        ]
    }

    pub fn sub_rows(&self, thread: ThreadKey, sub: Sub) -> Vec<(menu::Item, Verb)> {
        match sub {
            Sub::Copy => [
                ("Absolute path", Verb::CopyAbsolute),
                ("Relative path", Verb::CopyRelative),
                ("Filename", Verb::CopyName),
            ]
            .into_iter()
            .map(|(label, verb)| (menu::Item::new(label), verb))
            .collect(),
            Sub::TabSize => {
                let current = self.files_ref(thread).map(|files| files.settings.tab_size);
                TAB_SIZES
                    .into_iter()
                    .map(|size| {
                        let mut item = menu::Item::new(size.to_string());
                        item.checked = current == Some(size);
                        (item, Verb::TabSize(size))
                    })
                    .collect()
            }
        }
    }

    /// The tree row menu's rows. On a machine there is no file manager to show
    /// the file in.
    pub fn row_rows(on_machine: bool) -> Vec<Option<(menu::Item, Row)>> {
        vec![
            Some((menu::Item::new("Attach as context"), Row::Verb(Verb::Attach))),
            Some((menu::Item::new("Copy"), Row::Sub(Sub::Copy))),
            None,
            (!on_machine).then(|| {
                (menu::Item::new(format!("Show in {}", menu::FILE_MANAGER)), Row::Reveal)
            }),
        ]
    }

    // ------------------------------------------------------------ keyboard

    /// ⌘F in `thread`'s Files; `held`: the keyboard is in its surface or
    /// on the Panel's controls over it. The shown source's own bar, while
    /// held or while the editor has the keyboard; else, held, the rendered
    /// file's. Whether one opened.
    pub fn open_find(&mut self, thread: ThreadKey, held: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(editor) = self
            .shown_editor(thread)
            .filter(|editor| held || editor.read(cx).holds_keyboard(window, cx))
        {
            editor.update(cx, |editor, cx| editor.open_find(window, cx));
            return true;
        }
        if !held {
            return false;
        }
        if self.show_table_source(thread) {
            return self.open_find(thread, held, window, cx);
        }
        let Some((path, rendered)) = self.shown_rendered(thread) else {
            return false;
        };
        let find = rendered.find.get_or_insert_with(|| {
            PreviewFind::new(
                ferrite_pane::find::Find::new(cx, move |view: &mut Self, cx| {
                    view.refind_rendered(thread, cx)
                }),
                path,
            )
        });
        find.bar.focus(window, cx);
        cx.notify();
        true
    }

    /// A table has no find of its own: its source shows, to search there.
    /// Whether a table was shown.
    fn show_table_source(&mut self, thread: ThreadKey) -> bool {
        let Some(files) = self.files_of(thread) else {
            return false;
        };
        let Some(tab) = files.active.map(|at| &mut files.tabs[at]) else {
            return false;
        };
        let table = matches!(tab.reading, Reading::Table(_));
        if table {
            tab.show_source();
        }
        table
    }

    /// The shown tab's path and rendered face, while it reads rendered.
    fn shown_rendered(&mut self, thread: ThreadKey) -> Option<(PathBuf, &mut Rendered)> {
        let files = self.files_of(thread)?;
        let tab = &mut files.tabs[files.active?];
        match &mut tab.reading {
            Reading::Rendered(rendered) => Some((tab.path.clone(), rendered)),
            _ => None,
        }
    }

    /// The rendered bar's line changed: search the document again, a new
    /// query starting on its first occurrence in view.
    fn refind_rendered(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some((_, rendered)) = self.shown_rendered(thread) else {
            return;
        };
        if rendered.search(cx) {
            if let Some(find) = &mut rendered.find {
                find.reveal_when_painted(true);
            }
        }
        cx.notify();
    }

    fn step_rendered_find(&mut self, thread: ThreadKey, forward: bool, cx: &mut Context<Self>) {
        let Some((_, Rendered { find: Some(find), .. })) = self.shown_rendered(thread) else {
            return;
        };
        if find.bar.step(forward).is_some() {
            find.reveal_when_painted(false);
            cx.notify();
        }
    }

    fn close_rendered_find(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, rendered)) = self.shown_rendered(thread) {
            rendered.find = None;
            window.blur(cx);
            cx.notify();
        }
    }

    /// Once per frame: settle `thread`'s shown rendered file's active
    /// occurrence into view.
    pub fn tend_prose_find(&mut self, thread: ThreadKey, window: &mut Window) {
        if let Some((_, Rendered { scroll, find: Some(find), .. })) = self.shown_rendered(thread) {
            settle_markdown_found(find, scroll, window);
        }
    }

    /// The shown tab's editor, while its source is what shows.
    pub fn shown_editor(&self, thread: ThreadKey) -> Option<Entity<Editor>> {
        let files = self.files_ref(thread)?;
        files.tabs[files.active?].shown_editor().cloned()
    }

    /// The list the shown tab scrolls, unless it reads rendered: its
    /// source's lines, its table's rows or its PDF's pages.
    pub fn shown_list(&self, thread: ThreadKey, cx: &gpui::App) -> Option<ListState> {
        let files = self.files_ref(thread)?;
        let tab = &files.tabs[files.active?];
        match (&tab.body, &tab.reading) {
            (_, Reading::Table(table)) => Some(table.list.clone()),
            (TabBody::Pdf(pdf), _) => Some(pdf.read(cx).list.clone()),
            _ => tab.shown_editor().map(|editor| editor.read(cx).list.clone()),
        }
    }

    /// The shown tab's rendered face's scroll, while it reads rendered.
    pub fn prose_scroll(&self, thread: ThreadKey) -> Option<ScrollHandle> {
        let files = self.files_ref(thread)?;
        match &files.tabs[files.active?].reading {
            Reading::Rendered(rendered) => Some(rendered.scroll.clone()),
            _ => None,
        }
    }
}

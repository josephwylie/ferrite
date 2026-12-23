//! The Composer: the shell-style prompt line. This is the window half —
//! focus, key actions, and painting; the editing state lives in `Line`.
//!
//! The text soft-wraps at the line's width and the line grows a row per
//! visual line, up to `MAX_ROWS`; past that it scrolls to keep the caret
//! in view. Every pointer and caret question goes through one `Layout`
//! table of visual rows, so wrapped and hard-broken lines read alike.
//!
//! The caret is a bar (theme WP-D): `CARET_W` wide at the cursor's shaped
//! x, one row high, in `TEXT`, blinking softly while this line holds
//! the keyboard, and not drawn at all when it does not. A line the cockpit
//! keeps lit (`set_caret_lit`: Solo's, and the focused board Pane's) draws
//! its bar whoever holds the keyboard; an unfocused board Pane's box shows
//! no caret (SPEC §5.9).
//!
//! An empty prompt line adds `ComposerEmpty` to its key context: where the
//! Decision keys, `?` and ⌘⌫'s park live (`keymap`). A one-line field
//! (`Role::Field`) never does, and may name its float's own context.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrite_core::attachment::{Destination, Source};
use ferrite_core::browser_annotations::{self, Annotation};
use ferrite_reviewr::model::{Comment as ReviewComment, CommentStore, Side};

use gpui::prelude::*;
use gpui::{
    actions, div, fill, point, px, relative, rgb, size, App, AvailableSpace, Bounds,
    ClipboardEntry, ClipboardItem, ContentMask, Context, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, Hsla, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, Pixels, SharedString, Style, TextAlign, TextRun, TextStyle, UTF16Selection,
    UnderlineStyle, Window, WrappedLine,
};

mod citations;
mod departed;
pub use citations::{CancelComment, CommentOpened, OpenSource, SaveAndSendComment, SaveComment};

use crate::line::Line;
use ferrite_core::draft_content::{DraftContent, MarkedImage, ReviewNote};
use ferrite_core::replies::Reply;
use ferrite_ui::pointer::Pointer;

actions!(
    composer,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Home,
        End,
        Paste,
        // Word-wise editing (alt on macOS, ctrl on Windows) and the line
        // halves (cmd-backspace / cmd-delete).
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToStart,
        DeleteToEnd,
        WordLeft,
        WordRight,
        // Shift-motions grow a selection from the caret.
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectHome,
        SelectEnd,
        SelectAll,
        // The selection's own clipboard verbs. With nothing selected they
        // propagate, so cmd-c still copies a transcript selection.
        Copy,
        Cut,
        Undo,
        Redo,
        // A hard line break (shift-enter); enter stays Submit.
        Newline,
        // A visual row up or down. From the first or last row the key
        // propagates, so history recall keeps its single-line meaning.
        Up,
        Down,
    ]
);

// The window's send and interrupt, named as the keymap binds them
// (`ferrite_ui::keymap`). A line that is not the Pane's own answers them
// in the window's place: a Decision card's note sends on one and closes
// on the other.
// `SendNextStep`: the next-steps box's first step, from an empty line.
actions!(cockpit, [Submit, Interrupt, SendNextStep]);

/// How the caret was last drawn: the soft bar at an opacity (this line
/// is lit), or not at all (it is not). `None` while a selection stands in
/// its place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Caret {
    Bar(f32),
    Hidden,
}

/// The caret's opacity `since` its blink last restarted (a focus or an
/// edit): the hard blink of `MOTION_CARET_BLINK_MS` from its shown start
/// (`components::caret_blink`).
pub fn caret_alpha(since: Duration) -> f32 {
    let turn = Duration::from_millis(ferrite_ui::theme::MOTION_CARET_BLINK_MS).as_nanos();
    let phase = (since.as_nanos() % turn) as f32 / turn as f32;
    ferrite_ui::components::caret_blink(phase)
}

/// The most visual rows the box grows to before it scrolls: the prompt
/// grows with its text, but the transcript above keeps most of the Pane.
pub const MAX_ROWS: usize = 8;

/// What a line is for. A Pane's prompt (`Prompt`, the default) adds
/// `ComposerEmpty` to its key context while it holds nothing, so the keys
/// an empty line answers (a Decision's ↑↓⏎, `?`, ⌘⌫) never fire under text.
/// A one-line field inside a float or a sheet (`Field`) never does, and
/// carries its float's own context (`Palette`) on the focused node, where
/// its keys win their tie against the bare enter and escape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Prompt,
    Field(Option<&'static str>),
}

/// The context every Composer's focused node carries, whatever its role.
pub const KEY_CONTEXT: &str = "Composer";

/// Every live Composer's focus, so a lit caret can tell another line holds
/// the keyboard: one caret at a time.
#[derive(Default)]
struct Lines(Vec<gpui::WeakFocusHandle>);

impl gpui::Global for Lines {}

/// The focused node's key context for a line in this state.
pub(crate) fn key_context(role: Role, empty: bool, history: bool, menu: bool) -> gpui::KeyContext {
    let mut context = gpui::KeyContext::default();
    context.add(KEY_CONTEXT);
    if history {
        context.add("ComposerHistory");
    }
    if menu {
        context.add("ComposerMenu");
    }
    match role {
        Role::Prompt if empty => context.add("ComposerEmpty"),
        Role::Field(Some(extra)) => context.add(extra),
        Role::Prompt | Role::Field(None) => {}
    }
    context
}

/// The line moved — text or cursor. The cockpit listens to keep the `/` and
/// `@` menus following what the operator is typing (#23).
pub struct Edited;

/// The operator asked to draw on the draft's image at this path.
pub struct DrawOn(pub PathBuf);

/// What one send took out of a Composer: the typed parts of the draft, kept
/// apart so `Composer::restore` can put it back exactly, and the `prompt` the
/// wire was given.
#[derive(Clone, Debug)]
pub struct SentDraft {
    /// Which send of this window's it was: a later one has a higher number.
    order: u64,
    prompt: String,
    content: DraftContent,
    /// The line with its quotes and review comments, ahead of its files.
    words: String,
    /// The files as they stood, their uploads still running.
    files: crate::draft_files::DraftFiles,
}

impl SentDraft {
    /// The words the send put on the wire.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// What the operator typed, without the attachments the wire also got.
    pub fn line(&self) -> &str {
        &self.content.text
    }

    /// The draft as its typed parts.
    pub fn content(&self) -> &DraftContent {
        &self.content
    }

    /// Whether a file is still on its way to the agent's machine, so the
    /// words cannot name it yet.
    pub fn landing(&self) -> bool {
        self.files.landing()
    }

    /// The words with every file by its path here, for the chat to draw
    /// while they land.
    pub fn shown(&self) -> String {
        browser_annotations::compose(&self.words, self.files.paths(), &self.content.annotations)
    }

    pub fn uploading_file(&self, path: &Path, attempt: u64) -> bool {
        self.files.uploading(path, attempt)
    }

    /// Upload `attempt` of `path` ended. Whether the draft can still go.
    pub fn finish_upload(&mut self, path: &Path, attempt: u64, result: Result<PathBuf, String>) -> bool {
        self.files.uploaded(path, attempt, result);
        self.content.uploaded = self.files.content_paths().2;
        self.prompt =
            browser_annotations::compose(&self.words, &self.files.wire_paths(), &self.content.annotations);
        self.files.blocked().is_none()
    }
}

pub struct Composer {
    focus_handle: FocusHandle,
    files_focus: FocusHandle,
    line: Line,
    files: crate::draft_files::DraftFiles,
    /// When each file was added to the draft, while it may still be growing
    /// in (`attachments`).
    files_added: std::collections::HashMap<PathBuf, std::time::Instant>,
    /// The reply added last and when, while it may still be growing in.
    reply_added: Option<(usize, std::time::Instant)>,
    /// What was taken off the draft a moment ago, still closing its place
    /// in the tray (`departed`).
    leaving: Vec<departed::Departed>,
    /// Transcript passages the operator is replying to (a selection's
    /// Reply), each with what they said about it: Reply cards in the tray,
    /// sent ahead of the line's words (`crate::quote`).
    replies: Vec<Reply>,
    /// What the tray shows of them: which is open, its comment field.
    citations: citations::Citations,
    /// Review comments gathered from the Review beside this Pane (ADR
    /// 0021): one attachment on the shelf, sent after the line's text.
    review: CommentStore,
    browser_annotations: Vec<Annotation>,
    /// The sends that came back and stand ahead of what is typed since, by
    /// their order (`restore`).
    back: Vec<(u64, DraftContent)>,
    /// Tokens the operator picked from a menu — an `@` mention's
    /// `@rel/path`, a `/` command's `/name`, a `$` skill's `$name`: any
    /// occurrence still standing whole in the text is a token, whichever
    /// provider serves the Thread (`tokens`). The wire reads the text
    /// itself (Claude's CLI attaches the file and dispatches the command,
    /// Codex's send derives its mention and skill items).
    chips: Vec<SharedString>,
    /// The Session's commands and skills, by bare name (`set_commands`):
    /// a `/name` or `$name` naming one is a token however it got into the
    /// text — picked, typed out, pasted or restored with a draft.
    commands: std::collections::HashSet<SharedString>,
    /// Those of `commands` that are skills (`SessionCommand::is_skill`).
    skills: std::collections::HashSet<SharedString>,
    /// A `/` or `@` popover is open over this line (#23). The cockpit owns
    /// the menu; this flag only widens the line's own key context to
    /// `ComposerMenu` — on the FOCUSED node, where gpui's same-depth
    /// tie-break lets the menu's enter/escape rows beat bare Submit and
    /// Interrupt. An ancestor context would lose that tie.
    menu_open: bool,
    /// The focused idle Thread can recall a delivered prompt. The cockpit
    /// derives this alongside the footer hint; this flag only arms the
    /// focused node's key context.
    history_available: bool,
    last_layout: Option<Layout>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Temporary viewport cap while an expanded Question needs answering.
    /// The full draft and shaped rows stay intact for caret scrolling.
    visible_row_limit: usize,
    /// The first visual row painted. Zero until the text passes the visible cap;
    /// then prepaint slides it so the caret's row stays in view.
    scroll: usize,
    /// The box's height in rows, easing to the rows the text shows when it
    /// gains or loses one (`motion::COMPOSER_GROW`).
    height: Option<ferrite_ui::motion::Tween>,
    /// The x a row step keeps aiming at across successive ↑/↓ presses —
    /// a short row in between does not lose the column. Any other edit
    /// clears it.
    goal_x: Option<Pixels>,
    /// A press landed in the line and has not been released: moves extend
    /// the selection from where it landed.
    dragging: bool,
    /// When the block caret's blink last restarted from solid: the moment
    /// the line took the keyboard, or its last edit. Focusing or typing
    /// always lands on a visible caret.
    blink_from: Option<Instant>,
    /// Whether the line held the keyboard on the last drawn frame, so the
    /// frame that gains it restarts the blink.
    had_focus: bool,
    /// The cockpit keeps this line's block lit whoever holds the keyboard
    /// (Solo's line, the focused board Pane's): it blinks softly over the
    /// transcript, an open float, an inactive window.
    caret_lit: bool,
    /// A float holds the keyboard over this lit line: its block keeps
    /// blinking, as the prototype's caret blinks under an open float.
    caret_under_float: bool,
    /// A Pane's prompt or a float's one-line field (`Role`).
    role: Role,
    /// How the caret was last drawn, for the tests.
    #[cfg(any(test, feature = "test-support"))]
    last_caret: Option<Caret>,
    /// Every caret drawn, and when, for the tests of its cadence.
    #[cfg(any(test, feature = "test-support"))]
    caret_draws: Vec<(Instant, Option<Caret>)>,
    /// The tokens last drawn, for the tests.
    #[cfg(any(test, feature = "test-support"))]
    last_tokens: Vec<Token>,
}

impl EventEmitter<Edited> for Composer {}
impl EventEmitter<DrawOn> for Composer {}

impl Composer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        crate::pane::init_components(cx);
        let focus_handle = cx.focus_handle();
        let lines = cx.default_global::<Lines>();
        lines.0.retain(|line| line.upgrade().is_some());
        lines.0.push(focus_handle.downgrade());
        Self {
            focus_handle,
            files_focus: cx.focus_handle(),
            line: Line::default(),
            files: crate::draft_files::DraftFiles::new(),
            files_added: Default::default(),
            reply_added: None,
            leaving: Vec::new(),
            replies: Vec::new(),
            citations: citations::Citations::default(),
            review: CommentStore::new(),
            browser_annotations: Vec::new(),
            back: Vec::new(),
            chips: Vec::new(),
            commands: Default::default(),
            skills: Default::default(),
            menu_open: false,
            history_available: false,
            last_layout: None,
            last_bounds: None,
            visible_row_limit: MAX_ROWS,
            scroll: 0,
            height: None,
            goal_x: None,
            dragging: false,
            blink_from: None,
            had_focus: false,
            caret_lit: false,
            caret_under_float: false,
            role: Role::Prompt,
            #[cfg(any(test, feature = "test-support"))]
            last_caret: None,
            #[cfg(any(test, feature = "test-support"))]
            caret_draws: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            last_tokens: Vec::new(),
        }
    }

    /// The skill tokens the line last drew in `MERGED`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn skill_ranges(&self) -> Vec<Range<usize>> {
        self.drawn_tokens(TokenKind::Skill)
    }

    /// The tokens of `kind` the line last drew.
    #[cfg(any(test, feature = "test-support"))]
    pub fn drawn_tokens(&self, kind: TokenKind) -> Vec<Range<usize>> {
        self.last_tokens
            .iter()
            .filter(|token| token.kind == kind)
            .map(|token| token.range.clone())
            .collect()
    }

    /// The tokens in the line now.
    fn tokens(&self) -> Vec<Token> {
        tokens(self.line.text(), &self.chips, &self.commands, &self.skills)
    }

    /// Hand the line its tokens, so each edits as one unit.
    fn atomize(&mut self) {
        let atoms = self.tokens().into_iter().map(|token| token.range).collect();
        self.line.set_atoms(atoms);
    }

    /// Every caret drawn and when, and when its blink last restarted: the
    /// cockpit's tests of the blink drawn by the loops overlay.
    #[cfg(any(test, feature = "test-support"))]
    pub fn caret_log(&self) -> (Option<Instant>, Vec<(Instant, Option<Caret>)>) {
        (self.blink_from, self.caret_draws.clone())
    }

    /// Forget the carets drawn so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_caret_log(&mut self) {
        self.caret_draws.clear();
    }

    /// What this line is for (`Role`): a Pane's prompt, or a field.
    pub fn set_role(&mut self, role: Role, cx: &mut Context<Self>) {
        if self.role != role {
            self.role = role;
            cx.notify();
        }
    }

    /// Keep the block caret lit while another node holds the keyboard
    /// (theme WP-D): Solo's line and the focused board Pane's. `under_float`:
    /// that node is an open float, and the lit block blinks under it.
    pub fn set_caret_lit(&mut self, lit: bool, under_float: bool, cx: &mut Context<Self>) {
        let under_float = lit && under_float;
        if self.caret_lit != lit || self.caret_under_float != under_float {
            self.caret_lit = lit;
            self.caret_under_float = under_float;
            cx.notify();
        }
    }

    /// Files stay separate from editable prose until the send/history seam.
    /// How many attachments the draft holds: its files, and its review
    /// comments as one.
    pub fn attachment_count(&self) -> usize {
        self.files.paths().len()
            + self.replies.len()
            + self.browser_annotations.len()
            + usize::from(!self.review.is_empty())
    }

    pub fn files(&self) -> &[PathBuf] {
        self.files.paths()
    }

    /// Where this Composer's agent is, and where the bytes of what it
    /// sends are kept.
    pub fn aim_files(&mut self, destination: Destination, store: PathBuf, cx: &mut Context<Self>) {
        self.files.aim(destination, store);
        cx.notify();
    }

    /// Whether an attached file is one a send cannot take, each looked at
    /// again now: one repaired since it failed no longer is. The tray says
    /// which, and why.
    pub fn has_blocked_file(&mut self, cx: &mut Context<Self>) -> bool {
        self.files.inspect_all();
        cx.notify();
        self.files.blocked().is_some()
    }

    /// Whether a file waits for an upload nothing has started: its machine
    /// is not reached.
    pub fn has_unstarted_upload(&self) -> bool {
        self.files.unstarted()
    }

    /// Whether a file is still on its way to the agent's machine.
    pub fn has_landing_file(&self) -> bool {
        self.files.landing()
    }

    /// Non-mutating check for whether any attached file currently blocks a send.
    pub fn has_blocked_attachment(&self) -> bool {
        self.files.blocked().is_some()
    }

    /// Swap the files of this computer for retained copies of their bytes:
    /// a send's attachments are what its history keeps. False when one could
    /// not be copied, which the tray then says. A file inside `workspace`
    /// stays the live path the agent edits.
    pub fn retain_files(&mut self, workspace: Option<&Path>, cx: &mut Context<Self>) -> bool {
        let kept = self.files.retain(workspace);
        cx.notify();
        kept
    }

    pub fn pending_uploads(&mut self, cx: &mut Context<Self>) -> Vec<(PathBuf, u64)> {
        let pending = self.files.pending_uploads();
        if !pending.is_empty() {
            cx.notify();
        }
        pending
    }

    pub fn uploading_file(&self, path: &Path, attempt: u64) -> bool {
        self.files.uploading(path, attempt)
    }

    pub fn upload_progress(&mut self, path: &Path, attempt: u64, sent: u64, total: u64, cx: &mut Context<Self>) {
        if self.files.progress(path, attempt, sent, total) {
            cx.notify();
        }
    }

    pub fn finish_upload(&mut self, path: &Path, attempt: u64, result: Result<PathBuf, String>, cx: &mut Context<Self>) -> bool {
        if !self.files.uploaded(path, attempt, result) {
            return false;
        }
        self.edited(cx);
        true
    }

    /// What was drawn on the draft's image `path`, if anything was.
    pub fn marks_on(&self, path: &Path) -> Option<&MarkedImage> {
        self.files.marked().find(|marked| marked.file == path)
    }

    /// Whether the draft still holds the file `path`.
    pub fn holds_file(&self, path: &Path) -> bool {
        self.files.contains(path)
    }

    /// Whether the draft's file `path` is of this computer.
    pub fn file_is_local(&self, path: &Path) -> bool {
        self.files.local().iter().any(|kept| kept == path)
    }

    /// Where files kept for this draft go.
    pub fn file_store(&self) -> &Path {
        self.files.store()
    }

    /// Send `marked` in the place of the draft's image `path`; without one,
    /// the image it was before it was drawn on.
    pub fn mark_image(&mut self, path: &Path, marked: Option<MarkedImage>, cx: &mut Context<Self>) {
        if self.files.mark(path, marked) {
            self.edited(cx);
        }
    }

    pub fn browser_annotations(&self) -> &[Annotation] {
        &self.browser_annotations
    }

    pub fn add_browser_annotation(&mut self, annotation: Annotation, cx: &mut Context<Self>) {
        if !self
            .browser_annotations
            .iter()
            .any(|item| item.id() == annotation.id())
        {
            self.browser_annotations.push(annotation);
            self.edited(cx);
        }
    }

    pub fn remove_browser_annotation(&mut self, id: &str, cx: &mut Context<Self>) {
        self.browser_annotations.retain(|item| item.id() != id);
        self.edited(cx);
    }

    /// The review comments waiting for the next send, each with an id
    /// never reused.
    pub fn review_comments(&self) -> &CommentStore {
        &self.review
    }

    pub fn add_review_comment(&mut self, comment: ReviewComment, cx: &mut Context<Self>) {
        self.review.add(comment);
        self.edited(cx);
    }

    /// The worktree's `file` reads `now` on `side`: the review comments on it
    /// are sent at where their lines stand there.
    pub fn follow_review(&mut self, file: &str, side: Side, now: &Arc<str>, cx: &mut Context<Self>) {
        if self.review.follow(file, side, now) {
            self.edited(cx);
        }
    }

    /// Drop the review comment `id` from the shelf, and only that one.
    pub fn remove_review_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.review.index_of(id) {
            self.review.take(index);
            self.edited(cx);
        }
    }

    /// The tray over the line: the draft's files, annotations and review
    /// comments, then its replies as chips (`citations`). They never outgrow
    /// `ATTACH_TRAY_MAX_H`, so the line and Send stay on screen however
    /// narrow the Pane is.
    pub fn attachments(
        entity: &Entity<Self>,
        preview: &crate::preview::Preview,
        cx: &App,
    ) -> Option<gpui::AnyElement> {
        let composer = entity.read(cx);
        let count = composer.attachment_count();
        let now = cx.background_executor().now();
        let mut ghosts = composer.departed(now).peekable();
        if count == 0 && ghosts.peek().is_none() {
            return None;
        }
        let emptied = (count == 0).then(|| ghosts.map(|ghost| ghost.left).max()).flatten();
        let mut files = Vec::new();
        let mut readiness = composer.files.readiness().clone();
        let mut closing = std::collections::HashMap::new();
        let kept = composer.files.paths();
        for place in composer.places(kept.len(), now, |gone| matches!(gone, departed::Gone::File { .. })) {
            match place {
                departed::Place::Kept(index) => files.push(kept[index].clone()),
                departed::Place::Gone(ghost) => {
                    let departed::Gone::File { path, readiness: state } = &ghost.what else {
                        continue;
                    };
                    files.push(path.clone());
                    readiness.extend(state.clone().map(|state| (path.clone(), state)));
                    closing.insert(path.clone(), ghost.left);
                }
            }
        }
        let added = composer.files_growing(cx);
        let comments = composer.review.len();
        let annotations = composer.browser_annotations.clone();
        let has_shelf = !files.is_empty() || !annotations.is_empty() || comments > 0;
        let focus = composer.files_focus.clone();
        let remove_file = entity.downgrade();
        let retry_file = entity.downgrade();
        let draw_on = entity.downgrade();
        let drop_review = entity.downgrade();
        let remove_annotation = entity.downgrade();
        let shelf = has_shelf.then(|| {
            crate::attachments::Attachments::new("prompt-attachments", files, preview)
                .added(added)
                .closing(closing)
                .readiness(readiness)
                .sources(composer.files.local().iter().cloned().collect(), composer.files.uploaded_paths())
                .on_retry(move |path, _, cx| {
                    let _ = retry_file.update(cx, |composer, cx| {
                        composer.files.retry(path);
                        composer.edited(cx);
                    });
                })
                .on_draw(move |path, _, cx| {
                    let _ = draw_on.update(cx, |_, cx| cx.emit(DrawOn(path.clone())));
                })
                .review(comments)
                .annotations(annotations)
                .on_remove_annotation(move |id, window, cx| {
                    let _ = remove_annotation.update(cx, |composer, cx| {
                        let tray_held = composer.files_focus.contains_focused(window, cx);
                        composer.remove_browser_annotation(id, cx);
                        composer.refocus_after_removal(tray_held, window, cx);
                    });
                })
                .in_island()
                .on_remove(move |remove, window, cx| {
                    let _ = remove_file
                        .update(cx, |composer, cx| composer.remove_file(remove, window, cx));
                })
                .on_drop_review(move |window, cx| {
                    let _ = drop_review.update(cx, |composer, cx| {
                        let tray_held = composer.files_focus.contains_focused(window, cx);
                        composer.review.take_all();
                        composer.refocus_after_removal(tray_held, window, cx);
                        composer.edited(cx);
                    });
                })
        });
        let body = div()
            .id("pending-attachment-body")
            .debug_selector(|| "pending-attachment-body".into())
            .flex()
            .flex_col()
            .gap(px(ferrite_ui::theme::S2))
            .min_w_0()
            .max_h(px(ferrite_ui::theme::ATTACH_TRAY_MAX_H))
            .overflow_y_scroll()
            .children(shelf)
            .children(citations::tray(entity, now, cx));
        let tray = div()
                .id("pending-attachment-tray")
                .debug_selector(|| "pending-attachment-tray".into())
                .when(emptied.is_none(), |tray| tray.track_focus(&focus).tab_stop(true))
                .child(body)
                .into_any_element();
        Some(match emptied {
            Some(left) => ferrite_ui::motion::slip_shut(
                "pending-attachment-tray-out",
                left,
                ferrite_ui::motion::CHIP_OUT,
                tray,
            )
            .into_any_element(),
            None => tray.into_any_element(),
        })
    }

    pub fn focus_target(&self, window: &Window, cx: &App) -> FocusHandle {
        if let Some(field) = self.comment_focus(window, cx) {
            field
        } else if self.files_focus.contains_focused(window, cx) {
            self.files_focus.clone()
        } else {
            self.focus_handle.clone()
        }
    }

    /// Visit the kit's attachment controls before the cockpit's band/tools.
    /// Leaving this Composer restores its caret and resumes normal traversal.
    pub fn cycle_files(&self, reverse: bool, window: &mut Window, cx: &mut App) -> bool {
        if self.attachment_count() == 0
            || (!self.focus_handle.is_focused(window)
                && !self.files_focus.contains_focused(window, cx))
        {
            return false;
        }
        if !reverse && self.focus_handle.is_focused(window) {
            self.files_focus.focus(window, cx);
        }
        if reverse {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if self.files_focus.is_focused(window) || !self.files_focus.contains_focused(window, cx) {
            self.focus_handle.focus(window, cx);
            return false;
        }
        !self.focus_handle.is_focused(window)
    }

    /// Told by the cockpit as its menu opens or closes over this line.
    pub fn set_menu_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.menu_open != open {
            self.menu_open = open;
            cx.notify();
        }
    }

    pub fn set_history_available(&mut self, available: bool, cx: &mut Context<Self>) {
        if self.history_available != available {
            self.history_available = available;
            cx.notify();
        }
    }

    pub fn set_visible_row_limit(&mut self, rows: usize, cx: &mut Context<Self>) {
        let rows = rows.clamp(1, MAX_ROWS);
        if self.visible_row_limit != rows {
            self.visible_row_limit = rows;
            cx.notify();
        }
    }

    /// Put prompt text back into the Composer, ready to edit at its end.
    /// The review comments and picked tokens stay as they are: they are not
    /// part of the text. Only text that existed as a string alone (a
    /// recalled or retrieved prompt) comes here; a draft is `load`ed.
    pub fn set(&mut self, text: String, cx: &mut Context<Self>) {
        // Fields hold literal values, including captured page text and
        // comments. Only a prompt recalls attachment/reply context.
        let content = if matches!(self.role, Role::Field(_)) {
            DraftContent {
                text,
                ..DraftContent::default()
            }
        } else {
            DraftContent::from_prompt(text)
        };
        self.put(content, cx);
    }

    /// Put a kept value in a field to be read before it is edited: the
    /// caret at its start, so a value longer than the field shows where it
    /// begins.
    pub fn fill(&mut self, text: String, cx: &mut Context<Self>) {
        self.set(text, cx);
        self.rest(cx);
    }

    /// Show the value from its start with nothing picked: a field to be
    /// read, not one the operator is in.
    pub fn rest(&mut self, cx: &mut Context<Self>) {
        if self.line.selection() != (0..0) {
            self.line.place_caret(0);
            cx.notify();
        }
    }

    /// Replace everything the Composer holds with `content`, as it was
    /// saved. Undo starts from it: a saved draft is not an edit to take
    /// back.
    pub fn load(&mut self, content: DraftContent, cx: &mut Context<Self>) {
        self.review = CommentStore::new();
        for note in content.review.clone() {
            self.review.add(note.into());
        }
        self.chips = content
            .chips
            .iter()
            .cloned()
            .map(SharedString::from)
            .collect();
        self.put(content, cx);
        self.line.forget_edits();
    }

    /// Replace the line, files, replies and annotations with those of
    /// `content`, leaving the review comments and picked tokens.
    pub fn put(&mut self, content: DraftContent, cx: &mut Context<Self>) {
        self.files_added.clear();
        self.leaving.clear();
        self.reply_added = None;
        self.line.set(content.text);
        self.files.replace(content.files, content.local, content.uploaded);
        self.files.keep_marked(content.marked);
        self.replies = content.replies;
        self.reset_citations();
        self.browser_annotations = content.annotations;
        self.edited(cx);
    }

    /// Everything the Composer holds, as its typed parts.
    pub fn content(&self) -> DraftContent {
        let (files, local, uploaded) = self.files.content_paths();
        DraftContent {
            text: self.line.text().to_string(),
            files,
            local,
            uploaded,
            marked: self.files.marked().cloned().collect(),
            replies: self.replies.clone(),
            review: self.review.iter().map(ReviewNote::from).collect(),
            annotations: self.browser_annotations.clone(),
            chips: self.chips.iter().map(ToString::to_string).collect(),
        }
    }

    /// Hand the line to the Pane and clear it — pills and all.
    pub fn take(&mut self, cx: &mut Context<Self>) -> String {
        self.take_draft(cx).prompt
    }

    /// `take`, keeping everything it cleared: the sender holds it until the
    /// send is admitted, and `restore`s it if it is not.
    pub fn take_draft(&mut self, cx: &mut Context<Self>) -> SentDraft {
        // A comment still open in its field goes with its quote.
        self.commit_comment(cx);
        static SENDS: AtomicU64 = AtomicU64::new(0);
        let draft = SentDraft {
            order: SENDS.fetch_add(1, Ordering::Relaxed),
            prompt: self.prompt(),
            content: self.content(),
            words: ferrite_reviewr::ferrite::attach(&self.quoted_line(), &self.review),
            files: self.files.take(),
        };
        self.line.take();
        self.replies.clear();
        self.reset_citations();
        self.review.take_all();
        self.browser_annotations.clear();
        self.chips.clear();
        self.files_added.clear();
        self.leaving.clear();
        self.reply_added = None;
        self.back.clear();
        self.edited(cx);
        draft
    }

    /// Put a `SentDraft` back whole: ahead of what the operator has typed
    /// since, and beside the others that came back in the order they were
    /// sent. Attachments already on the shelf are not added twice.
    pub fn restore(&mut self, draft: SentDraft, cx: &mut Context<Self>) {
        let typed = self.typed_since_back();
        let at = self.back.partition_point(|(order, _)| *order < draft.order);
        let ahead = joined(&self.back[..at]);
        self.back.insert(at, (draft.order, draft.content.clone()));
        let typed = DraftContent { text: typed, ..DraftContent::default() };
        self.line.set(joined(&self.back).ahead_of(typed).text);
        self.merge_parts(draft.content, Some(&ahead), cx);
        self.files.adopt_failures(draft.files);
    }

    /// What the line holds after the sends that came back. Once the operator
    /// has edited their words, all of it is their own typing.
    fn typed_since_back(&mut self) -> String {
        let line = self.line.text();
        let back = joined(&self.back).text;
        let typed = match line.strip_prefix(&back) {
            Some(rest) if back.is_empty() || rest.is_empty() => Some(rest),
            Some(rest) => rest.strip_prefix("\n\n"),
            None => None,
        };
        let typed = typed.map(str::to_string);
        typed.unwrap_or_else(|| {
            self.back.clear();
            self.line.text().to_string()
        })
    }

    /// `restore` for typed parts that never went out as a send: a prompt
    /// handed back, a queued one taken back to edit.
    pub fn restore_content(
        &mut self,
        mut content: DraftContent,
        prepend: bool,
        cx: &mut Context<Self>,
    ) {
        let typed = self.line.text().to_string();
        let text = std::mem::take(&mut content.text);
        let line = match (text.is_empty(), typed.is_empty(), prepend) {
            (_, true, _) => text,
            (true, false, _) => typed,
            (false, false, true) => format!("{text}\n\n{typed}"),
            (false, false, false) => format!("{typed}\n\n{text}"),
        };
        self.line.set(line);
        self.merge_parts(content, prepend.then(DraftContent::default).as_ref(), cx);
    }

    /// Everything of `content` but its text, placed as `merge` says.
    fn merge_parts(&mut self, content: DraftContent, ahead: Option<&DraftContent>, cx: &mut Context<Self>) {
        self.files.merge(content.files, content.local, content.uploaded, ahead.map(|ahead| &ahead.files[..]));
        self.files.keep_marked(content.marked);
        merge(&mut self.replies, content.replies, ahead.map(|ahead| &ahead.replies[..]));
        self.reset_citations();
        merge(&mut self.browser_annotations, content.annotations, ahead.map(|ahead| &ahead.annotations[..]));
        for note in content.review {
            let comment = note.into();
            if !self.review.iter().any(|kept| kept == &comment) {
                self.review.add(comment);
            }
        }
        for chip in content.chips {
            let chip = SharedString::from(chip);
            if !self.chips.contains(&chip) {
                self.chips.push(chip);
            }
        }
        self.edited(cx);
    }

    /// Whether the line holds no text — what gives Backspace its
    /// `⌫ unqueue` meaning up in the cockpit.
    pub fn is_empty(&self) -> bool {
        self.line.text().is_empty() && self.attachment_count() == 0
    }

    pub fn prompt(&self) -> String {
        browser_annotations::compose(
            &ferrite_reviewr::ferrite::attach(&self.quoted_line(), &self.review),
            &self.files.wire_paths(),
            &self.browser_annotations,
        )
    }

    /// The line and its files without the review comments — what `set`
    /// takes back, so a round trip through history or a merged held
    /// prompt neither repeats the comments nor writes them into the line.
    pub fn editable(&self) -> String {
        browser_annotations::compose(
            &self.quoted_line(),
            &self.files.wire_paths(),
            &self.browser_annotations,
        )
    }

    /// The line with its quotes ahead of it, as the wire reads it.
    fn quoted_line(&self) -> String {
        let line = wire_text(self.line.text(), &self.tokens());
        ferrite_core::replies::compose(&self.replies, &line)
    }

    /// The files added a moment ago, still growing into the tray
    /// (`motion::CHIP_IN`); what the draft held when it was drawn
    /// (restored, put back) stands.
    pub fn files_growing(&self, cx: &App) -> std::collections::HashSet<PathBuf> {
        let now = cx.background_executor().now();
        self.files_added
            .iter()
            .filter(|(path, at)| {
                self.files.contains(path)
                    && now.saturating_duration_since(**at) < ferrite_ui::motion::CHIP_IN.duration()
            })
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Attach files of the Thread's workspace.
    pub fn add_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.attach(paths, Source::Workspace, cx);
    }

    /// Attach files of this computer: a picker's, a drop's, a paste's.
    pub fn add_local_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.attach(paths, Source::Local, cx);
    }

    fn attach(&mut self, paths: &[PathBuf], source: Source, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.files_added.retain(|_, at| {
            now.saturating_duration_since(*at) < ferrite_ui::motion::CHIP_IN.duration()
        });
        for path in paths {
            if self.files.add(path, source) {
                self.leaving.retain(|ghost| {
                    !matches!(&ghost.what, departed::Gone::File { path: gone, .. } if gone == path)
                });
                self.files_added.insert(path.clone(), now);
            }
        }
        self.edited(cx);
    }

    /// A pasted screenshot's bytes, kept in the app's own store so the
    /// draft and its history outlive the process.
    fn keep_pasted_image(&self, image: &gpui::Image) -> Option<PathBuf> {
        let name = format!("pasted-{:016x}.{}", image.id, image.format.extension());
        match ferrite_core::attachment::retain_bytes(
            image.bytes(),
            name.as_ref(),
            self.files.store(),
        ) {
            Ok(path) => Some(path),
            Err(error) => {
                ferrite_core::log!("the pasted image could not be saved: {error}");
                None
            }
        }
    }

    /// Paste native file clipboard entries as attachments, falling back to
    /// ordinary text when the clipboard contains no files. Some platforms
    /// expose both a file list and its path text; files win so their paths do
    /// not leak into the editable prompt.
    ///
    /// A screenshot copied from a capture tool arrives as clipboard image
    /// bytes with no file behind it. Spilling those bytes to a scratch file
    /// gives the attachment the path every provider wire needs, so pasting a
    /// screenshot and pasting its file attach the same way.
    pub fn paste_item(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        let mut paths: Vec<PathBuf> = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                _ => None,
            })
            .flatten()
            .cloned()
            .collect();
        if paths.is_empty() {
            paths.extend(item.entries().iter().filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => self.keep_pasted_image(image),
                _ => None,
            }));
        }
        if !paths.is_empty() {
            self.add_local_files(&paths, cx);
        } else if let Some(text) = item.text() {
            // The draft holds hard newlines now, so pasted ones stay — only
            // carriage returns are normalized.
            self.line
                .replace(None, &text.replace("\r\n", "\n").replace('\r', "\n"));
            self.edited(cx);
        }
    }

    pub fn text(&self) -> &str {
        self.line.text()
    }

    /// The caret, as a byte offset — where the menus read their filter up to.
    pub fn cursor(&self) -> usize {
        self.line.cursor()
    }

    /// Replace `range` with `text`, leaving the caret after it — how a menu
    /// pick lands without sending the caret to the end of the line.
    pub fn splice(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.line.replace(Some(range), text);
        self.edited(cx);
    }

    /// Type `text` at the caret.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.line.replace(None, text);
        self.edited(cx);
    }

    /// Add a Reply card to the tray, after any already there; the line
    /// stays as typed.
    pub fn reply(&mut self, reply: Reply, cx: &mut Context<Self>) {
        self.replies.push(reply);
        self.reply_added = Some((self.replies.len() - 1, cx.background_executor().now()));
        self.edited(cx);
    }

    /// The replies waiting for the next send, in order.
    pub fn replies(&self) -> &[Reply] {
        &self.replies
    }

    /// Remember a picked token (`@path`, `/name`) so its occurrences paint
    /// as chips.
    pub fn stage_chip(&mut self, token: SharedString, cx: &mut Context<Self>) {
        if !self.chips.contains(&token) {
            self.chips.push(token);
        }
        self.atomize();
        cx.notify();
    }

    /// The staged chip tokens, as picked — display state only.
    pub fn chips(&self) -> &[SharedString] {
        &self.chips
    }

    /// The commands and skills the Session serving this line knows: each
    /// `/name` naming one draws as a chip. Notifies only on a change.
    pub fn set_commands(
        &mut self,
        commands: &[ferrite_core::SessionCommand],
        cx: &mut Context<Self>,
    ) {
        let same = commands.len() == self.commands.len()
            && commands.iter().all(|command| {
                self.commands.contains(command.name.as_str())
                    && self.skills.contains(command.name.as_str()) == command.is_skill()
            });
        if same {
            return;
        }
        let name =
            |command: &ferrite_core::SessionCommand| SharedString::from(command.name.clone());
        self.commands = commands.iter().map(name).collect();
        self.skills = commands
            .iter()
            .filter(|command| command.is_skill())
            .map(name)
            .collect();
        self.atomize();
        cx.notify();
    }

    /// Taffy probes `request_layout` at intermediate `MaxContent` widths before
    /// the final pass, so only `prepaint` updates `self.height` at the box's
    /// settled width.
    fn settle_height(
        &mut self,
        rows: usize,
        now: Instant,
        reduced: bool,
    ) -> ferrite_ui::motion::Tween {
        use ferrite_ui::motion::{Tween, COMPOSER_GROW};
        let rows = rows as f32;
        let height = match self.height {
            Some(height) if height.to == rows => height,
            previous => Tween::retarget(previous, rows, rows, COMPOSER_GROW, now, reduced),
        };
        self.height = Some(height);
        height
    }

    /// How many visual rows the text last painted as — the box's height in
    /// rows, before the `MAX_ROWS` clamp.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> usize {
        self.last_layout.as_ref().map_or(1, Layout::rows)
    }

    /// The visual row the caret sits on, as last painted.
    #[cfg(test)]
    pub(crate) fn caret_row(&self) -> usize {
        self.last_layout
            .as_ref()
            .map_or(0, |layout| layout.row_of(self.line.cursor()))
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        self.atomize();
        self.goal_x = None;
        // The caret just moved: show it solid again and restart the blink,
        // so it is never faint at the moment the operator is looking for it.
        self.blink_from = Some(cx.background_executor().now());
        cx.emit(Edited);
        cx.notify();
    }

    /// Note whether this line holds the keyboard on this frame. Called from
    /// the element's prepaint, which sees the window's focus each frame: the
    /// frame that gains it restarts the blink solid.
    fn sync_focus(&mut self, focused: bool, now: Instant) {
        if focused && !self.had_focus {
            self.blink_from = Some(now);
        }
        self.had_focus = focused;
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        // On an empty line the key means `⌫ unqueue` (PromptBox state 04):
        // it bubbles to the cockpit, which owns the queue.
        if self.line.text().is_empty() {
            cx.propagate();
            return;
        }
        self.line.backspace();
        self.edited(cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        self.line.delete();
        self.edited(cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        self.line.move_left();
        self.edited(cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        self.line.move_right();
        self.edited(cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.line.move_home();
        self.edited(cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.line.move_end();
        self.edited(cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(item, cx);
        }
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        self.line.insert_newline();
        self.edited(cx);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if !self.step_row(-1, cx) {
            cx.propagate();
        }
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if !self.step_row(1, cx) {
            cx.propagate();
        }
    }

    /// Move the caret one visual row up or down, keeping its column; false
    /// when there is no such row — the key is then someone else's (history
    /// recall on a one-row draft, or from its first or last row).
    fn step_row(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(layout) = &self.last_layout else {
            return false;
        };
        let cursor = self.line.cursor();
        let target = layout.row_of(cursor) as isize + delta;
        if target < 0 || target >= layout.rows() as isize {
            return false;
        }
        let x = self.goal_x.unwrap_or_else(|| layout.position(cursor).x);
        let offset = layout.offset_in_row(target as usize, x);
        self.line.place_caret(offset);
        self.edited(cx);
        self.goal_x = Some(x);
        true
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.line.text().is_empty() {
            cx.propagate();
            return;
        }
        self.line.delete_word_left();
        self.edited(cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.line.delete_word_right();
        self.edited(cx);
    }

    fn delete_to_start(&mut self, _: &DeleteToStart, _: &mut Window, cx: &mut Context<Self>) {
        if self.line.text().is_empty() {
            cx.propagate();
            return;
        }
        self.line.delete_to_start();
        self.edited(cx);
    }

    fn delete_to_end(&mut self, _: &DeleteToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.line.delete_to_end();
        self.edited(cx);
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.line.move_word_left();
        self.edited(cx);
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.line.move_word_right();
        self.edited(cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_left();
        self.edited(cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_right();
        self.edited(cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_word_left();
        self.edited(cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_word_right();
        self.edited(cx);
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_home();
        self.edited(cx);
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_end();
        self.edited(cx);
    }

    pub fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.line.select_all();
        self.edited(cx);
    }

    /// Copy the line's own selection; with none, let the key reach the
    /// cockpit, whose cmd-c copies the transcript selection.
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        match self.line.selected_text() {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text.to_string())),
            None => cx.propagate(),
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.line.selected_text() else {
            cx.propagate();
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.line.replace(None, "");
        self.edited(cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if self.line.undo() {
            self.edited(cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if self.line.redo() {
            self.edited(cx);
        }
    }

    /// Where a window point falls in the text, as a byte offset — the
    /// nearest row's nearest boundary when it is outside the rows, so a
    /// drag that leaves the box still selects to an end.
    fn offset_at(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        let bounds = self.last_bounds?;
        let layout = self.last_layout.as_ref()?;
        let mut local = position - bounds.origin;
        local.y += layout.line_height * self.scroll;
        Some(layout.offset_at(local))
    }

    /// A press in the box: the caret lands under the pointer, a double
    /// click takes the word, a triple click the whole draft — and the press
    /// arms a drag that extends from there.
    pub(crate) fn press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(offset) = self.offset_at(event.position) else {
            return;
        };
        match event.click_count {
            1 => {
                if event.modifiers.shift {
                    self.line.select_to(offset);
                } else {
                    self.line.place_caret(offset);
                }
            }
            2 => self.line.select_word_at(offset),
            _ => self.line.select_all(),
        }
        self.dragging = event.click_count == 1;
        self.edited(cx);
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging || !event.dragging() {
            return;
        }
        if let Some(offset) = self.offset_at(event.position) {
            self.line.select_to(offset);
            self.edited(cx);
        }
    }

    fn release(&mut self, _: &MouseUpEvent, _cx: &mut Context<Self>) {
        self.dragging = false;
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.line.offset_from_utf16(range.start)..self.line.offset_from_utf16(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.line.offset_to_utf16(range.start)..self.line.offset_to_utf16(range.end)
    }
}

impl EntityInputHandler for Composer {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.line.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.line.selection()),
            reversed: self.line.reversed(),
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.line.marked().map(|range| self.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.line.unmark();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.range_from_utf16(&range));
        self.line.replace(range, new_text);
        self.edited(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16.map(|range| self.range_from_utf16(&range));
        let selection = new_selected_range_utf16.map(|range| self.range_from_utf16(&range));
        self.line.replace_and_mark(range, new_text, selection);
        self.edited(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        // The IME candidate window hangs off the range's first row.
        let start = layout.position(range.start);
        let end = layout.position(range.end);
        let top = bounds.top() + start.y - layout.line_height * self.scroll;
        Some(Bounds::from_corners(
            point(bounds.left() + start.x, top),
            point(bounds.left() + end.x, top + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.last_bounds?.localize(&point)?;
        let index = self.offset_at(point)?;
        Some(self.line.offset_to_utf16(index))
    }
}

impl Focusable for Composer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Inside the Cockpit, the blinking caret is drawn by the loops
        // overlay (`loops_overlay`): laid out afresh from here.
        ferrite_ui::loops_overlay::begin(window, cx.entity_id());
        div()
            .flex()
            .flex_1()
            .min_w_0()
            // Editable text speaks the I-beam like the transcript's runs do
            // (#26's text role, #27) — an arrow over the one line the
            // operator types into would say the opposite of the truth.
            .hover_text()
            .key_context(key_context(
                self.role,
                self.is_empty(),
                self.history_available,
                self.menu_open,
            ))
            // A plain field is a stop on its form's walk. The prompt, and a
            // line whose float has keys of its own, are reached by those.
            .track_focus(&self.focus_handle(cx).tab_stop(self.role == Role::Field(None)))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_word_right))
            .on_action(cx.listener(Self::delete_to_start))
            .on_action(cx.listener(Self::delete_to_end))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .flex_col()
            .child(LineElement {
                composer: cx.entity(),
            })
    }
}

/// What a token in the line is (T3's inline chips): a skill, a file, or
/// a `/command` the Session knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Skill,
    File,
    Command,
}

/// A token's bytes in the line, and its kind. A token edits as one unit
/// (`Line::set_atoms`) and paints in its kind's accent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

impl TokenKind {
    fn ink(self) -> u32 {
        match self {
            Self::Skill => ferrite_ui::theme::MERGED,
            Self::File => ferrite_ui::theme::TEXT,
            Self::Command => ferrite_ui::theme::TEXT,
        }
    }

    /// The icon standing where the sigil was (`$`, `@`); a command keeps
    /// its `/`.
    fn icon(self, token: &str) -> Option<&'static str> {
        use ferrite_ui::icons;
        match self {
            Self::Skill => Some(icons::BOX),
            Self::File => {
                let path = std::path::Path::new(token.trim_start_matches('@'));
                let image = crate::image_viewer::is_image(path);
                Some(if image { icons::IMAGE } else { icons::FILE })
            }
            Self::Command => None,
        }
    }
}

/// Where tokens stand in the text, sorted, overlaps dropped. A token is
/// whole — start-of-line or whitespace on both sides, the boundaries the
/// wire's own `@`-token and `/`-command rules read — and is
/// - a skill: `$name` or `/name` naming one of the Session's `skills`;
/// - a command: `/name` naming another of its `commands`;
/// - a file: a staged `@path` (`chips`, picked from the `@` menu).
///
/// A staged `/name` or `$name` counts as its name does, or as a command.
fn tokens(
    text: &str,
    chips: &[SharedString],
    commands: &std::collections::HashSet<SharedString>,
    skills: &std::collections::HashSet<SharedString>,
) -> Vec<Token> {
    let named = |word: &str| -> Option<TokenKind> {
        if let Some(name) = word.strip_prefix('$') {
            return skills.contains(name).then_some(TokenKind::Skill);
        }
        let name = word.strip_prefix('/')?;
        if skills.contains(name) {
            Some(TokenKind::Skill)
        } else {
            commands.contains(name).then_some(TokenKind::Command)
        }
    };
    let mut found: Vec<Token> = Vec::new();
    let mut start = None;
    for (at, ch) in text.char_indices().chain([(text.len(), ' ')]) {
        if !ch.is_whitespace() {
            start.get_or_insert(at);
            continue;
        }
        let Some(from) = start.take() else {
            continue;
        };
        if let Some(kind) = named(&text[from..at]) {
            found.push(Token {
                range: from..at,
                kind,
            });
        }
    }
    for token in chips {
        let kind = if token.starts_with('@') {
            TokenKind::File
        } else {
            named(token).unwrap_or(TokenKind::Command)
        };
        let mut from = 0;
        while let Some(at) = text[from..].find(token.as_ref()) {
            let start = from + at;
            let end = start + token.len();
            let before = start == 0 || text[..start].ends_with(char::is_whitespace);
            let after = end == text.len() || text[end..].starts_with(char::is_whitespace);
            if before && after {
                found.push(Token {
                    range: start..end,
                    kind,
                });
                from = end;
            } else {
                from = start + 1;
            }
        }
    }
    found.sort_by_key(|token| token.range.start);
    found.dedup_by(|next, kept| next.range.start < kept.range.end);
    found
}

/// The line as the wire reads it: a skill typed `$name` goes as `/name`,
/// the grammar both providers' sends translate (Codex's skill items,
/// Claude's own dispatch).
fn wire_text(text: &str, tokens: &[Token]) -> String {
    let mut out = text.to_string();
    for token in tokens {
        if token.kind == TokenKind::Skill && text[token.range.clone()].starts_with('$') {
            out.replace_range(token.range.start..token.range.start + 1, "/");
        }
    }
    out
}

/// What the shaper draws in a token's sigil's place: an em space, the
/// icon's 1em square (`TOKEN_ICON` at `T_LG`).
const ICON_SLOT: &str = "\u{2003}";
/// How many bytes longer the shaped text is per icon slot.
const SLOT_EXTRA: usize = ICON_SLOT.len() - 1;

/// The line's text runs: the base style, each token at `W_LABEL` in its
/// kind's ink, the selection's own `TEXT` ink over `selected` — the
/// selection quad is the app's one translucent selection wash, painted
/// under the shaped line — and the IME underline (`TEXT_2`, 1px) over
/// `marked`. Split at every boundary so each run wears exactly its styles.
/// Ranges are in the shaped text's bytes.
fn runs_for(
    base: &TextRun,
    len: usize,
    marked: Option<Range<usize>>,
    tokens: &[(Range<usize>, TokenKind)],
    selected: Option<Range<usize>>,
) -> Vec<TextRun> {
    let mut cuts = vec![0, len];
    if let Some(marked) = &marked {
        cuts.extend([marked.start, marked.end]);
    }
    if let Some(selected) = &selected {
        cuts.extend([selected.start, selected.end]);
    }
    for (range, _) in tokens {
        cuts.extend([range.start, range.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut runs = Vec::new();
    for window in cuts.windows(2) {
        let (from, to) = (window[0], window[1]);
        if to <= from {
            continue;
        }
        let mut run = TextRun {
            len: to - from,
            ..base.clone()
        };
        if let Some((_, kind)) = tokens
            .iter()
            .find(|(range, _)| range.start <= from && to <= range.end)
        {
            run.color = rgb(kind.ink()).into();
            run.font.weight = ferrite_ui::theme::W_LABEL;
        }
        if selected
            .as_ref()
            .is_some_and(|selected| selected.start <= from && to <= selected.end)
        {
            run.color = rgb(ferrite_ui::theme::TEXT).into();
        }
        if marked
            .as_ref()
            .is_some_and(|marked| marked.start <= from && to <= marked.end)
        {
            run.underline = Some(UnderlineStyle {
                color: Some(rgb(ferrite_ui::theme::TEXT_2).into()),
                thickness: px(ferrite_ui::theme::HAIRLINE_W),
                wavy: false,
            });
        }
        runs.push(run);
    }
    if runs.is_empty() {
        runs.push(base.clone());
    }
    runs
}

/// One visual row of the wrapped text: the hard line it is cut from, where
/// that line starts in the whole text, and the whole-text byte range the
/// row shows. Rows of one line meet at their ends — a wrap boundary closes
/// one row and opens the next — so a lookup takes the last row that starts
/// at or before an offset: a caret on the boundary paints at the start of
/// the later row, where what it types will land, and the earlier row's
/// trailing space is its last caret stop. Offsets are the line's own
/// (`Composer::text`), not the shaped text's.
#[derive(Clone, Copy, Debug)]
struct Row {
    line: usize,
    line_start: usize,
    start: usize,
    end: usize,
}

/// The shaped text as last laid out: the hard lines, each wrapped at the
/// box's width, flattened into visual rows. Positions are local to the
/// text's own origin, unscrolled — the element applies `scroll`. A skill's
/// or a file's sigil is shaped as an `ICON_SLOT` its icon paints over
/// (`slots`); every method speaks the line's own offsets.
pub(crate) struct Layout {
    lines: Vec<WrappedLine>,
    rows: Vec<Row>,
    line_height: Pixels,
    source: String,
    tokens: Vec<Token>,
    /// The line's offsets of the sigils shaped as icon slots, ascending.
    slots: Vec<usize>,
}

impl Layout {
    /// Shape `composer`'s text at `wrap_width` — `None` measures it
    /// unwrapped — in the text `style` the element was requested under.
    fn shape(
        composer: &Composer,
        style: &TextStyle,
        line_height: Pixels,
        wrap_width: Option<Pixels>,
        window: &Window,
    ) -> Self {
        let source = composer.line.text().to_string();
        let tokens = composer.tokens();
        let slots: Vec<usize> = tokens
            .iter()
            .filter(|token| token.kind.icon(&source[token.range.clone()]).is_some())
            .map(|token| token.range.start)
            .collect();
        let mut layout = Self {
            lines: Vec::new(),
            rows: Vec::new(),
            line_height,
            source,
            tokens,
            slots,
        };
        let mut shaped = layout.source.clone();
        for &slot in layout.slots.iter().rev() {
            shaped.replace_range(slot..slot + 1, ICON_SLOT);
        }
        let selected = composer.line.selection();
        let display = |range: &Range<usize>| layout.display(range.start)..layout.display(range.end);
        let token_runs: Vec<_> = layout
            .tokens
            .iter()
            .map(|token| (display(&token.range), token.kind))
            .collect();
        let run = TextRun {
            len: shaped.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = runs_for(
            &run,
            shaped.len(),
            composer.line.marked().as_ref().map(display),
            &token_runs,
            (!selected.is_empty()).then(|| display(&selected)),
        );
        let font_size = style.font_size.to_pixels(window.rem_size());
        let lines: Vec<WrappedLine> = window
            .text_system()
            .shape_text(
                SharedString::from(shaped),
                font_size,
                &runs,
                wrap_width,
                None,
            )
            .map(|lines| lines.into_vec())
            .unwrap_or_default();
        let mut rows = Vec::new();
        let mut line_start = 0;
        for (index, line) in lines.iter().enumerate() {
            let source_start = layout.source_of(line_start);
            let mut start = 0;
            for boundary in line.wrap_boundaries() {
                let end = line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                rows.push(Row {
                    line: index,
                    line_start: source_start,
                    start: layout.source_of(line_start + start),
                    end: layout.source_of(line_start + end),
                });
                start = end;
            }
            rows.push(Row {
                line: index,
                line_start: source_start,
                start: layout.source_of(line_start + start),
                end: layout.source_of(line_start + line.len()),
            });
            line_start += line.len() + 1;
        }
        layout.lines = lines;
        layout.rows = rows;
        layout
    }

    /// The shaped text's offset for the line's `offset`.
    fn display(&self, offset: usize) -> usize {
        offset + SLOT_EXTRA * self.slots.iter().take_while(|&&slot| slot < offset).count()
    }

    /// The line's offset for the shaped text's `offset`: inside an icon
    /// slot is after its sigil.
    fn source_of(&self, offset: usize) -> usize {
        let mut shift = 0;
        for &slot in &self.slots {
            let at = slot + shift;
            if offset <= at {
                break;
            }
            if offset < at + ICON_SLOT.len() {
                return slot + 1;
            }
            shift += SLOT_EXTRA;
        }
        offset - shift
    }

    fn rows(&self) -> usize {
        self.rows.len().max(1)
    }

    /// Where each token's icon paints in `bounds` scrolled by `scroll`
    /// rows: a `TOKEN_ICON` square over its slot, centred on its row.
    fn icons(
        &self,
        bounds: Bounds<Pixels>,
        scroll: usize,
    ) -> Vec<(Bounds<Pixels>, &'static str, u32)> {
        let side = px(ferrite_ui::theme::TOKEN_ICON);
        self.tokens
            .iter()
            .filter_map(|token| {
                let icon = token.kind.icon(&self.source[token.range.clone()])?;
                let at = self.position(token.range.start);
                let top = bounds.top() + at.y - self.line_height * scroll
                    + (self.line_height - side) / 2.;
                Some((
                    Bounds::new(point(bounds.left() + at.x, top), size(side, side)),
                    icon,
                    token.kind.ink(),
                ))
            })
            .collect()
    }

    /// The widest row, unwrapped — what the box measures as when no width
    /// is known.
    fn width(&self) -> Pixels {
        self.lines
            .iter()
            .map(|line| line.width())
            .fold(Pixels::ZERO, Pixels::max)
    }

    /// The last row starting at or before `offset`.
    fn row_of(&self, offset: usize) -> usize {
        self.rows
            .iter()
            .rposition(|row| row.start <= offset)
            .unwrap_or(0)
    }

    /// The last offset a caret on row `index` can stand at: the row's end,
    /// or — when the row wraps into another — before its last character,
    /// since the wrap boundary itself belongs to the next row.
    fn caret_end(&self, index: usize) -> usize {
        let row = self.rows[index];
        let wraps = self
            .rows
            .get(index + 1)
            .is_some_and(|next| next.line == row.line);
        if !wraps {
            return row.end;
        }
        let last = self.source[..row.end]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8);
        (row.end - last).max(row.start)
    }

    /// The x of `offset` within row `index`.
    fn x_in_row(&self, index: usize, offset: usize) -> Pixels {
        let Some(row) = self.rows.get(index) else {
            return Pixels::ZERO;
        };
        let layout = &self.lines[row.line].unwrapped_layout;
        let local = |at: usize| self.display(at) - self.display(row.line_start);
        layout.x_for_index(local(offset.clamp(row.start, row.end)))
            - layout.x_for_index(local(row.start))
    }

    /// Where `offset` paints: its row's top-left plus its x.
    fn position(&self, offset: usize) -> gpui::Point<Pixels> {
        let row = self.row_of(offset);
        point(self.x_in_row(row, offset), self.line_height * row)
    }

    /// The boundary nearest `x` on row `index`, clamped to the row's ends.
    fn offset_in_row(&self, index: usize, x: Pixels) -> usize {
        let Some(row) = self.rows.get(index) else {
            return 0;
        };
        let layout = &self.lines[row.line].unwrapped_layout;
        let line_start = self.display(row.line_start);
        let row_start = self.display(row.start) - line_start;
        let nearest = layout.closest_index_for_x(x + layout.x_for_index(row_start));
        self.source_of(line_start + nearest)
            .clamp(row.start, self.caret_end(index))
    }

    /// The offset under an unscrolled local point: above the rows is the
    /// first, below them the last, and each row clamps to its ends.
    fn offset_at(&self, local: gpui::Point<Pixels>) -> usize {
        let row = if local.y < Pixels::ZERO {
            0
        } else {
            ((local.y / self.line_height) as usize).min(self.rows().saturating_sub(1))
        };
        self.offset_in_row(row, local.x)
    }

    /// The first row of hard line `line`.
    fn first_row_of_line(&self, line: usize) -> usize {
        self.rows
            .iter()
            .position(|row| row.line == line)
            .unwrap_or(0)
    }
}

/// Paints the text itself: the wrapped rows, caret, selection, and any IME
/// mark. Its height follows its width — a row per visual line.
struct LineElement {
    composer: Entity<Composer>,
}

struct PrepaintState {
    layout: Option<Layout>,
    /// The first row painted; rows above it are scrolled off.
    scroll: usize,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    /// The loops overlay's slot when it draws the blinking caret and the
    /// text over it: this line then paints neither.
    overlay: Option<(gpui::EntityId, usize)>,
}

impl IntoElement for LineElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for LineElement {
    type RequestLayoutState = Instant;
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        // The measure runs later, under whatever text style the layout pass
        // is in, so the element's own is captured now.
        let text_style = window.text_style();
        let line_height = window.line_height();
        let now = cx.background_executor().now();
        let reduced = ferrite_ui::motion::reduced_motion(cx);
        let composer = self.composer.clone();
        #[cfg(any(test, feature = "test-support"))]
        testing::record_face(composer.entity_id(), text_style.font_family.clone(), cx);
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, cx| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let composer = composer.read(cx);
                let tween_rows = (!reduced)
                    .then_some(composer.height)
                    .flatten()
                    .map(|height| height.value(now, false));
                if let (Some(width), Some(shown)) = (width, tween_rows) {
                    return size(width, line_height * shown);
                }
                let layout = Layout::shape(composer, &text_style, line_height, width, window);
                let shown = tween_rows
                    .unwrap_or_else(|| layout.rows().min(composer.visible_row_limit) as f32);
                size(width.unwrap_or_else(|| layout.width()), line_height * shown)
            });
        (layout_id, now)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_now: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let line_height = window.line_height();
        // The block blinks only while this line holds focus *and* the window
        // is active. Prepaint is the seam that sees both every drawn frame,
        // so a click that lands anywhere else — or on another app — turns
        // the caret off on that same frame: nothing typed would land here
        // until it comes back.
        let focused =
            self.composer.read(cx).focus_handle.is_focused(window) && window.is_window_active();
        let now = cx.background_executor().now();
        // One caret at a time: another line holding the keyboard in the
        // page (a Review field) has it, so this one's lit block goes dark;
        // a float's line (the palette's) leaves it blinking under the float.
        let elsewhere = {
            let own = &self.composer.read(cx).focus_handle;
            cx.try_global::<Lines>().is_some_and(|lines| {
                lines
                    .0
                    .iter()
                    .filter_map(gpui::WeakFocusHandle::upgrade)
                    .any(|line| line != *own && line.is_focused(window))
            })
        };
        let (blink_from, lit, under_float) = self.composer.update(cx, |composer, cx| {
            composer.sync_focus(focused, now);
            // So does the comment field that holds the keyboard.
            let lit = composer.caret_lit
                && (composer.caret_under_float || !elsewhere)
                && composer.comment_focus(window, cx).is_none();
            (composer.blink_from, lit, composer.caret_under_float)
        });
        // A lit line (Solo's, the focused board Pane's) draws its block
        // whoever holds the keyboard — solid and still, but blinking under
        // an open float, as the prototype's caret does; the line holding
        // the keyboard blinks from its own last focus or edit.
        let holds = focused;
        let blinks = holds || under_float;
        let focused = focused || lit;
        let selected = self.composer.read(cx).line.selection();
        let origin = blink_from.filter(|_| holds);
        // A blinking block goes to the loops overlay where there is one: it
        // draws the block and the text over it (`CaretOverlay`) on every
        // change of the blink, and this line, laid out and taking input as
        // ever, is not redrawn for it.
        let overlay = focused
            && selected.is_empty()
            && blinks
            && ferrite_ui::loops_overlay::hosting(window, cx);
        // The blink rides the shared pulse clock, which
        // draws it again through its fades and holds its plateaus; while
        // this line holds the keyboard the phase is the line's own, from its
        // last focus or edit. Still and solid under reduced motion.
        let alpha = (focused && selected.is_empty()).then(|| {
            if ferrite_ui::motion::reduced_motion(cx) || !blinks || overlay {
                return 1.0;
            }
            // A capture holds the blink where the prototype's shot caught it.
            if let Some(held) = ferrite_ui::motion::held_loops() {
                return caret_alpha(held.css);
            }
            caret_blink_now(origin, window, cx)
        });
        let text_style = window.text_style();
        // `CARET_W` wide, up to the device pixel, so the bar covers whole
        // pixels wherever it stands. Its x is the cursor's in the shaped
        // text (`Layout::position`), never cell arithmetic.
        let scale = window.scale_factor();
        let cell = px((ferrite_ui::theme::CARET_W * scale).ceil() / scale);
        let (cursor, visible_row_limit, prev_scroll, layout) = {
            let composer = self.composer.read(cx);
            let layout = Layout::shape(
                composer,
                &text_style,
                line_height,
                Some(bounds.size.width),
                window,
            );
            (
                composer.line.cursor(),
                composer.visible_row_limit,
                composer.scroll,
                layout,
            )
        };

        // Scroll only as far as it takes to show the caret's row, and never
        // past the last row. A box mid-ease holds the rows it eases to,
        // clipped, never scrolled; it asks for its next frame.
        let reduced = ferrite_ui::motion::reduced_motion(cx);
        let rows = layout.rows().min(visible_row_limit);
        let height = self
            .composer
            .update(cx, |composer, _| composer.settle_height(rows, *layout_now, reduced));
        let easing = height.running(*layout_now, reduced).then_some(height);
        let visible = easing
            .map_or_else(
                || (bounds.size.height / line_height).round() as usize,
                |height| height.to as usize,
            )
            .max(1);
        if easing.is_some() {
            ferrite_ui::motion::request_frame(window);
        }
        let caret_row = layout.row_of(cursor);
        let mut scroll = prev_scroll.min(layout.rows().saturating_sub(visible));
        if caret_row < scroll {
            scroll = caret_row;
        } else if caret_row >= scroll + visible {
            scroll = caret_row + 1 - visible;
        }
        let row_top = |row: usize| bounds.top() + line_height * row - line_height * scroll;

        let (selection, cursor, caret) = if selected.is_empty() {
            let at = layout.position(cursor);
            // The caret: a bar `CARET_W` wide and one row high. A lit line
            // paints it in `TEXT` at the blink's opacity; any other paints
            // none.
            let block = Bounds::new(
                point(bounds.left() + at.x, row_top(caret_row)),
                size(cell, line_height),
            );
            match alpha {
                Some(alpha) => (
                    Vec::new(),
                    Some(fill(
                        block,
                        Hsla::from(rgb(ferrite_ui::theme::TEXT)).opacity(alpha),
                    )),
                    Some(Caret::Bar(alpha)),
                ),
                None => (Vec::new(), None, Some(Caret::Hidden)),
            }
        } else {
            // One quad per row the selection crosses, from where it enters
            // the row to where it leaves; a token selected whole is washed
            // as a unit, rounded (T3's node selection).
            let token = layout.tokens.iter().any(|token| token.range == selected);
            let radius = px(if token {
                ferrite_ui::theme::R_CAP
            } else {
                0.
            });
            let quads = layout
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.start < selected.end && selected.start < row.end)
                .map(|(index, row)| {
                    let from = layout.x_in_row(index, selected.start.max(row.start));
                    let to = layout.x_in_row(index, selected.end.min(row.end));
                    fill(
                        Bounds::from_corners(
                            point(bounds.left() + from, row_top(index)),
                            point(bounds.left() + to, row_top(index) + line_height),
                        ),
                        // One selection colour everywhere, whoever paints it:
                        // the translucent wash, with `TEXT` runs over it.
                        ferrite_ui::theme::SELECTION,
                    )
                    .corner_radii(radius)
                })
                .collect();
            (quads, None, None)
        };
        let (cursor, overlay) = if overlay {
            let caret = CaretOverlay {
                composer: self.composer.clone(),
                bounds,
                scroll,
                cell,
                origin,
                layout: None,
                block: None,
            };
            let slot = ferrite_ui::loops_overlay::record(window, bounds, move || {
                caret.fresh().into_any_element()
            });
            (None, Some(slot))
        } else {
            #[cfg(any(test, feature = "test-support"))]
            self.composer.update(cx, |composer, _| {
                composer.last_caret = caret;
                composer.caret_draws.push((now, caret));
            });
            #[cfg(not(any(test, feature = "test-support")))]
            let _ = caret;
            (cursor, None)
        };

        #[cfg(any(test, feature = "test-support"))]
        {
            let tokens = layout.tokens.clone();
            self.composer
                .update(cx, |composer, _| composer.last_tokens = tokens);
        }
        PrepaintState {
            layout: Some(layout),
            scroll,
            cursor,
            selection,
            overlay,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.composer.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.composer.clone()),
            cx,
        );
        // The pointer edits the caret too: a press lands it, a drag grows
        // the selection, a release ends the drag wherever it went.
        let composer = self.composer.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !bounds.contains(&event.position)
            {
                return;
            }
            composer.update(cx, |composer, cx| {
                window.focus(&composer.focus_handle, cx);
                composer.press(event, cx);
            });
        });
        let composer = self.composer.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            composer.update(cx, |composer, cx| composer.drag(event, cx));
        });
        let composer = self.composer.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            composer.update(cx, |composer, cx| composer.release(event, cx));
        });
        let layout = prepaint.layout.take().unwrap();
        let scroll = prepaint.scroll;
        match prepaint.overlay {
            // The overlay draws the block and the text over it.
            Some(slot) => ferrite_ui::loops_overlay::paint_hosted(window, slot),
            None => paint_text(
                &layout,
                bounds,
                scroll,
                prepaint.selection.drain(..).chain(prepaint.cursor.take()),
                window,
                cx,
            ),
        }
        self.composer.update(cx, |composer, _cx| {
            composer.last_layout = Some(layout);
            composer.last_bounds = Some(bounds);
            composer.scroll = scroll;
        });
    }
}

/// The caret's opacity now, declaring the drawing view on the pulse clock
/// at the blink's two steps: from the line's own last focus or edit
/// (`origin`), else on the shared epoch (a lit line blinking under a float).
fn caret_blink_now(origin: Option<Instant>, window: &mut Window, cx: &mut App) -> f32 {
    let turn = Duration::from_millis(ferrite_ui::theme::MOTION_CARET_BLINK_MS);
    let steps = ferrite_ui::components::CARET_STEPS;
    let view = window.current_view();
    let phase = match origin {
        Some(from) => ferrite_ui::motion::loop_phase_from(from, turn, steps, view, cx),
        None => ferrite_ui::motion::loop_phase(turn, steps, view, cx),
    };
    ferrite_ui::components::caret_blink(phase)
}

/// Paint the line's text in `bounds`, its rows from `scroll`, over `quads`
/// (the selection wash, or the block caret). Rows scrolled off the top or
/// bottom are clipped, not skipped: the mask is the box, and a hard line is
/// painted whole.
fn paint_text(
    layout: &Layout,
    bounds: Bounds<Pixels>,
    scroll: usize,
    quads: impl IntoIterator<Item = PaintQuad>,
    window: &mut Window,
    cx: &mut App,
) {
    let line_height = layout.line_height;
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        // The selection wash and the caret under the glyphs; the tokens'
        // icons in their slots.
        for (square, icon, ink) in layout.icons(bounds, scroll) {
            let _ = window.paint_svg(
                square,
                icon.into(),
                None,
                gpui::TransformationMatrix::unit(),
                rgb(ink).into(),
                cx,
            );
        }
        for quad in quads {
            window.paint_quad(quad);
        }
        for (index, line) in layout.lines.iter().enumerate() {
            let first_row = layout.first_row_of_line(index);
            let top = bounds.top() + line_height * first_row - line_height * scroll;
            let rows = line.wrap_boundaries().len() + 1;
            if top + line_height * rows <= bounds.top() || top >= bounds.bottom() {
                continue;
            }
            line.paint(
                point(bounds.left(), top),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            )
            .unwrap();
        }
    });
}

/// The blinking block caret and the text over it, as the loops overlay draws
/// them where a Composer's line laid them out: the line's own shaping at the
/// blink's ink and its own paint, in the same order (`paint_text`), so the
/// pixels are the ones the line drew itself.
struct CaretOverlay {
    composer: Entity<Composer>,
    /// The line's box, as its paint used it.
    bounds: Bounds<Pixels>,
    scroll: usize,
    cell: Pixels,
    origin: Option<Instant>,
    layout: Option<Layout>,
    block: Option<PaintQuad>,
}

impl CaretOverlay {
    /// A fresh one to draw: the shaping and the block are each draw's own.
    fn fresh(&self) -> Self {
        Self {
            composer: self.composer.clone(),
            bounds: self.bounds,
            scroll: self.scroll,
            cell: self.cell,
            origin: self.origin,
            layout: None,
            block: None,
        }
    }
}

impl IntoElement for CaretOverlay {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for CaretOverlay {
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = self.bounds.size.width.into();
        style.size.height = self.bounds.size.height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let alpha = caret_blink_now(self.origin, window, cx);
        let line_height = window.line_height();
        let text_style = window.text_style();
        let bounds = self.bounds;
        let composer = self.composer.read(cx);
        let cursor = composer.line.cursor();
        let layout = Layout::shape(
            composer,
            &text_style,
            line_height,
            Some(bounds.size.width),
            window,
        );
        let at = layout.position(cursor);
        let top = bounds.top() + line_height * layout.row_of(cursor) - line_height * self.scroll;
        let block = Bounds::new(
            point(bounds.left() + at.x, top),
            size(self.cell, line_height),
        );
        self.block = Some(fill(
            block,
            Hsla::from(rgb(ferrite_ui::theme::TEXT)).opacity(alpha),
        ));
        self.layout = Some(layout);
        #[cfg(any(test, feature = "test-support"))]
        {
            let now = cx.background_executor().now();
            self.composer.update(cx, |composer, _| {
                composer.last_caret = Some(Caret::Bar(alpha));
                composer.caret_draws.push((now, Some(Caret::Bar(alpha))));
            });
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(layout) = self.layout.take() {
            paint_text(
                &layout,
                self.bounds,
                self.scroll,
                self.block.take(),
                window,
                cx,
            );
        }
    }
}

/// The face each Composer's line was last laid out in, for the font-role
/// tests: the line is code text.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use gpui::{App, EntityId, Global, SharedString};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Faces(HashMap<EntityId, SharedString>);
    impl Global for Faces {}

    pub(super) fn record_face(id: EntityId, family: SharedString, cx: &mut App) {
        cx.default_global::<Faces>().0.insert(id, family);
    }

    pub fn face(id: EntityId, cx: &App) -> Option<SharedString> {
        cx.try_global::<Faces>()?.0.get(&id).cloned()
    }
}

/// The sends that came back as one draft, the first sent first.
fn joined(back: &[(u64, DraftContent)]) -> DraftContent {
    back.iter()
        .fold(DraftContent::default(), |joined, (_, content)| joined.ahead_of(content.clone()))
}

/// `restored` joins `kept`, minus what `kept` already holds: at its head but
/// behind those of `ahead` that stand there, or after everything with no
/// `ahead`.
pub(crate) fn merge<T: PartialEq>(kept: &mut Vec<T>, mut restored: Vec<T>, ahead: Option<&[T]>) {
    restored.retain(|item| !kept.contains(item));
    let at = ahead.map_or(kept.len(), |ahead| {
        kept.iter().rposition(|item| ahead.contains(item)).map_or(0, |last| last + 1)
    });
    kept.splice(at..at, restored);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> std::collections::HashSet<SharedString> {
        Default::default()
    }

    fn set(names: &[&str]) -> std::collections::HashSet<SharedString> {
        shared(names).into_iter().collect()
    }

    fn ranges(tokens: Vec<Token>) -> Vec<Range<usize>> {
        tokens.into_iter().map(|token| token.range).collect()
    }

    /// A `/name` naming one of the Session's commands is a token however
    /// it got into the text — typed, pasted, restored — whole tokens only,
    /// with no pick staged; the `@` and staged tokens beside it too.
    #[test]
    fn a_known_command_is_a_token_unpicked() {
        let commands = set(&["to-spec", "mattpocock-skills:grill-with-docs"]);
        let text = "for their venue /mattpocock-skills:grill-with-docs";
        assert_eq!(
            ranges(tokens(text, &[], &commands, &none())),
            [16..text.len()]
        );
        assert_eq!(
            ranges(tokens("/to-spec now", &[], &commands, &none())),
            [0..8]
        );
        assert!(tokens("/to-specs a/to-spec /to", &[], &commands, &none()).is_empty());
        assert_eq!(
            ranges(tokens("/to-spec @a", &shared(&["@a"]), &commands, &none())),
            [0..8, 9..11]
        );
    }

    /// T3's grammar: `$name` is a skill, `/name` a command unless the name
    /// is a skill, a picked `@path` a file.
    #[test]
    fn tokens_take_their_kind_from_their_sigil_and_the_catalogue() {
        let commands = set(&["tdd", "compact"]);
        let skills = set(&["tdd"]);
        let kinds = |text: &str| -> Vec<TokenKind> {
            tokens(text, &shared(&["@src/lib.rs"]), &commands, &skills)
                .into_iter()
                .map(|token| token.kind)
                .collect()
        };
        assert_eq!(kinds("$tdd"), [TokenKind::Skill]);
        assert_eq!(
            kinds("/tdd"),
            [TokenKind::Skill],
            "a skill typed the old way"
        );
        assert_eq!(kinds("/compact"), [TokenKind::Command]);
        assert_eq!(kinds("@src/lib.rs"), [TokenKind::File]);
        assert!(kinds("$nope").is_empty(), "an unknown name is prose");
    }

    /// The wire keeps the grammar both providers' sends read: `$tdd` goes
    /// as `/tdd`; prose dollars stay.
    #[test]
    fn a_skill_goes_on_the_wire_as_slash_name() {
        let commands = set(&["tdd"]);
        let text = "costs $5, run $tdd now";
        let found = tokens(text, &[], &commands, &commands);
        assert_eq!(wire_text(text, &found), "costs $5, run /tdd now");
    }

    /// `$` names skills only: a `$word` naming a plain command (fish's
    /// `$status`) is prose, never sent as `/status`.
    #[test]
    fn a_dollar_word_naming_a_plain_command_is_prose() {
        let commands = set(&["tdd", "status", "compact"]);
        let skills = set(&["tdd"]);
        let text = "in fish, what does $status hold?  $compact";
        let found = tokens(text, &[], &commands, &skills);
        assert_eq!(wire_text(text, &found), text);
    }

    fn shared(tokens: &[&str]) -> Vec<SharedString> {
        tokens
            .iter()
            .map(|t| SharedString::from(t.to_string()))
            .collect()
    }

    /// #23: a picked mention is a token exactly while it still stands whole
    /// in the text — the same boundary rule the wire reads.
    #[test]
    #[allow(clippy::single_range_in_vec_init)] // assertions compare literal ranges
    fn tokens_cover_whole_words_only() {
        let mentions = shared(&["@docs/notes.txt"]);
        let found = |text: &str| ranges(tokens(text, &mentions, &none(), &none()));
        assert_eq!(found("read @docs/notes.txt now"), [5..20]);
        assert!(found("read @docs/notes.txtx").is_empty());
        assert!(found("x@docs/notes.txt").is_empty());
        assert_eq!(found("@docs/notes.txt"), [0..15]);
        assert!(found("plain prose").is_empty());
    }

    /// A picked `/` command is a token by the same rule as a mention,
    /// beside one: `/tdd` whole, never inside `/tdd-loop` or a path.
    #[test]
    fn a_picked_command_is_a_token_as_a_mention_is() {
        let chips = shared(&["/tdd", "@src/lib.rs"]);
        let found = |text: &str| ranges(tokens(text, &chips, &none(), &none()));
        assert_eq!(found("/tdd fix @src/lib.rs"), [0..4, 9..20]);
        assert!(found("/tdd-loop").is_empty());
        assert!(found("see a/tdd").is_empty());
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn overlapping_token_candidates_keep_the_first() {
        let mentions = shared(&["@a", "@a"]);
        assert_eq!(ranges(tokens("@a", &mentions, &none(), &none())), [0..2]);
    }

    fn base() -> TextRun {
        TextRun {
            len: 0,
            font: gpui::font(ferrite_ui::theme::FONT_CODE),
            color: gpui::white(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    /// The run splitter hands the shaper exactly the text's length, token
    /// styling only inside token ranges, and the IME underline only inside
    /// the marked range. Tokens wear their kind's ink at `W_LABEL` on no
    /// ground.
    #[test]
    fn runs_split_at_token_and_marked_boundaries() {
        let text = "read @a now";
        let runs = runs_for(
            &base(),
            text.len(),
            Some(8..11),
            &[(5..7, TokenKind::File)],
            None,
        );
        let lens: Vec<usize> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lens.iter().sum::<usize>(), text.len());
        assert_eq!(lens, [5, 2, 1, 3]);
        assert_eq!(runs[1].color, rgb(TokenKind::File.ink()).into());
        assert_eq!(runs[1].font.weight, ferrite_ui::theme::W_LABEL);
        assert!(runs[1].background_color.is_none());
        assert!(runs[0].background_color.is_none());
        assert!(runs[3].underline.is_some(), "the mark wears the underline");
        assert!(runs[2].underline.is_none());

        assert_eq!(runs_for(&base(), 0, None, &[], None).len(), 1);

        let runs = runs_for(&base(), text.len(), None, &[(5..7, TokenKind::Skill)], None);
        assert_eq!(runs[1].color, rgb(TokenKind::Skill.ink()).into());
    }

    /// The caret's hard blink: shown from its start for half the turn,
    /// then hidden — so a fresh focus or edit always shows it.
    #[test]
    fn the_caret_blinks_hard_from_a_shown_start() {
        let turn = ferrite_ui::theme::MOTION_CARET_BLINK_MS;
        let at = |ms: u64| caret_alpha(Duration::from_millis(ms));
        assert_eq!(at(0), 1.0, "a restart is shown");
        assert_eq!(at(turn / 2 - 1), 1.0);
        assert_eq!(at(turn / 2), 0.0);
        assert_eq!(at(turn - 1), 0.0);
        assert_eq!(at(turn), 1.0, "and round again");
    }

    /// The selection wash is painted under the shaped line, so every covered
    /// run carries the strong ink instead of the base.
    #[test]
    fn selected_runs_take_the_strong_ink() {
        let base = TextRun {
            color: rgb(ferrite_ui::theme::TEXT).into(),
            ..base()
        };
        let runs = runs_for(&base, 11, None, &[], Some(5..7));
        let lens: Vec<usize> = runs.iter().map(|run| run.len).collect();
        assert_eq!(lens, [5, 2, 4]);
        assert_eq!(runs[1].color, rgb(ferrite_ui::theme::TEXT).into());
        assert_eq!(runs[0].color, base.color);
    }

    // ------------------------------------------------------- in a window

    use gpui::{KeyBinding, Modifiers, TestAppContext, VisualTestContext};

    // The cockpit's own, which the Host answers in its place.
    gpui::actions!(cockpit, [HistoryOlder]);

    /// A stand-in for the Pane: a fixed-width column holding one focused
    /// Composer, answering Submit and HistoryOlder the way the cockpit
    /// does — by taking the draft, and by counting the recall.
    struct Host {
        composer: Entity<Composer>,
        width: Pixels,
        sent: Vec<String>,
        recalls: usize,
    }

    impl Host {
        fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
            let text = self.composer.update(cx, |composer, cx| composer.take(cx));
            self.sent.push(text);
        }

        fn history_older(&mut self, _: &HistoryOlder, _: &mut Window, _cx: &mut Context<Self>) {
            self.recalls += 1;
        }
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(self.width)
                .line_height(px(ferrite_ui::theme::COMPOSER_ROW_H))
                .on_action(cx.listener(Self::submit))
                .on_action(cx.listener(Self::history_older))
                .child(self.composer.clone())
        }
    }

    /// The test text system draws every character 0.6em wide at the
    /// window's 16px default, so a 200px box wraps after ~20 characters.
    const BOX_W: f32 = 200.;

    fn host(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("enter", Submit, None),
                KeyBinding::new("shift-enter", Newline, Some("Composer")),
                KeyBinding::new("left", Left, None),
                KeyBinding::new("home", Home, None),
                // The production order: history first in the table, the
                // row walk after it, so the walk is tried first.
                KeyBinding::new("up", HistoryOlder, Some("ComposerHistory")),
                KeyBinding::new("up", Up, Some("Composer")),
                KeyBinding::new("down", Down, Some("Composer")),
                KeyBinding::new("backspace", Backspace, Some("Composer")),
            ]);
        });
        let (host, cx) = cx.add_window_view(|window, cx| {
            let composer = cx.new(Composer::new);
            let focus = composer.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            Host {
                composer,
                width: px(BOX_W),
                sent: Vec::new(),
                recalls: 0,
            }
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        (host, cx)
    }

    fn composer(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<Composer> {
        host.read_with(cx, |host, _| host.composer.clone())
    }

    #[gpui::test]
    fn browser_annotations_fields_preserve_literal_codec_lookalikes(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        let path = std::env::temp_dir().join("literal-comment.png");
        let literal = format!("Comment\n\n<ferrite_browser_annotations version=\"1\">\n[]\n</ferrite_browser_annotations>\n@{}", serde_json::to_string(&path).unwrap());
        composer.update(cx, |composer, cx| {
            composer.set_role(Role::Field(Some(crate::drawing_board::KEY_CONTEXT)), cx);
            composer.set(literal.clone(), cx);
            assert_eq!(
                composer.text(),
                literal,
                "a comment field contains literal text, not a recalled prompt"
            );
            assert_eq!(
                composer.attachment_count(),
                0,
                "field text must never become attachments"
            );
        });
    }

    /// A saved draft loaded into a Composer is where its edits start:
    /// cmd-z right after leaves it whole, and takes back what is typed
    /// next without going past the draft.
    #[gpui::test]
    fn a_loaded_draft_is_not_an_edit_undo_takes_back(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        composer.update(cx, |composer, cx| {
            composer.load(
                DraftContent {
                    text: "fix the tests".into(),
                    ..DraftContent::default()
                },
                cx,
            )
        });
        cx.dispatch_action(Undo);
        composer.read_with(cx, |composer, _| assert_eq!(composer.text(), "fix the tests"));
        cx.simulate_input("!");
        composer.read_with(cx, |composer, _| assert_eq!(composer.text(), "fix the tests!"));
        cx.dispatch_action(Undo);
        cx.dispatch_action(Undo);
        composer.read_with(cx, |composer, _| assert_eq!(composer.text(), "fix the tests"));
    }

    #[gpui::test]
    fn browser_annotations_collect_remove_send_and_restore(cx: &mut TestAppContext) {
        use ferrite_core::browser::{Document, TabId};
        use ferrite_core::browser_annotations::{self, Capture, Selection, Viewport};
        let root =
            std::env::temp_dir().join(format!("ferrite-composer-browser-{}", std::process::id()));
        let capture = Capture {
            document: Document {
                tab: TabId(9),
                generation: 4,
            },
            native_generation: 2,
            url: "https://example.test/settings".into(),
            viewport: Viewport {
                width_css: 1.0,
                height_css: 1.0,
                device_scale: 1.0,
            },
            selection: Selection::Region {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
        };
        let png = include_bytes!("../../ferrite-engine/tests/fixtures/browser-original.png");
        let first =
            browser_annotations::retain(&root, capture.clone(), png, "First".into(), vec![])
                .unwrap();
        let second =
            browser_annotations::retain(&root, capture, png, "Second".into(), vec![]).unwrap();
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        let sent = composer.update(cx, |composer, cx| {
            composer.set("Change these".into(), cx);
            composer.add_browser_annotation(first.clone(), cx);
            composer.add_browser_annotation(second.clone(), cx);
            assert_eq!(composer.attachment_count(), 2);
            composer.remove_browser_annotation(first.id(), cx);
            assert_eq!(composer.attachment_count(), 1);
            let sent = composer.take(cx);
            assert!(composer.is_empty());
            sent
        });
        let (words, files, annotations) = browser_annotations::split(sent.clone());
        assert_eq!(words, "Change these");
        assert!(files.is_empty());
        assert_eq!(annotations, [second.clone()]);
        composer.update(cx, |composer, cx| {
            composer.set(sent, cx);
            assert_eq!(composer.text(), "Change these");
            assert_eq!(composer.browser_annotations(), &[second.clone()]);
            assert_eq!(composer.attachment_count(), 1);
            assert_eq!(browser_annotations::split(composer.editable()).2, [second]);
        });
        assert_eq!(std::fs::read(first.original().unwrap()).unwrap(), png);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[gpui::test]
    fn paste_attaches_clipboard_files_without_inserting_their_paths(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        let files = vec![
            std::env::temp_dir().join("one.png"),
            std::env::temp_dir().join("notes.txt"),
        ];
        composer.update(cx, |composer, cx| {
            composer.paste_item(
                ClipboardItem {
                    entries: vec![ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                        files.clone().into(),
                    ))],
                },
                cx,
            );
        });

        composer.read_with(cx, |composer, _| {
            assert!(composer.text().is_empty(), "file paths stay out of prose");
            assert_eq!(
                ferrite_core::prompt_files::paths(&composer.prompt(), None),
                files
            );
        });
    }

    #[gpui::test]
    fn paste_attaches_a_clipboard_image_as_a_file(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        // A one-pixel PNG: the screenshot path a capture tool leaves on the
        // clipboard with no file behind it.
        let bytes = vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3];
        composer.update(cx, |composer, cx| {
            composer.paste_item(
                ClipboardItem::new_image(&gpui::Image {
                    format: gpui::ImageFormat::Png,
                    bytes: bytes.clone(),
                    id: 7,
                }),
                cx,
            );
        });

        composer.read_with(cx, |composer, _| {
            assert!(composer.text().is_empty(), "the bytes stay out of prose");
            let attached = ferrite_core::prompt_files::paths(&composer.prompt(), None);
            let [path] = attached.as_slice() else {
                panic!("the pasted image attaches as one file: {attached:?}");
            };
            assert_eq!(path.extension().unwrap(), "png");
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        });
    }

    #[gpui::test]
    fn paste_keeps_the_existing_text_behavior(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("one\r\ntwo".into()));
        });

        cx.dispatch_action(Paste);

        composer.read_with(cx, |composer, _| assert_eq!(composer.text(), "one\ntwo"));
    }

    /// The box's painted bounds and row pitch.
    fn geometry(
        composer: &Entity<Composer>,
        cx: &mut VisualTestContext,
    ) -> (Bounds<Pixels>, Pixels) {
        composer.read_with(cx, |composer, _| {
            (
                composer.last_bounds.unwrap(),
                composer.last_layout.as_ref().unwrap().line_height,
            )
        })
    }

    /// A window point `x` pixels into visual row `row` of the box.
    fn at(
        composer: &Entity<Composer>,
        row: usize,
        x: f32,
        cx: &mut VisualTestContext,
    ) -> gpui::Point<Pixels> {
        let (bounds, pitch) = geometry(composer, cx);
        point(
            bounds.left() + px(x),
            bounds.top() + pitch * row + pitch / 2.,
        )
    }

    const LONG: &str = "one two three four five six seven eight nine ten";

    /// The box is one row tall while the text fits and grows a row per
    /// wrapped line, to `MAX_ROWS`; past that it scrolls to the caret.
    /// The caret is a bar in the line that holds the keyboard and nothing
    /// anywhere else; a selection stands in its place. (The motion
    /// kit rests in unit tests, so the block reads solid: its blink is
    /// `the_block_blinks_softly_from_a_solid_start`.)
    #[gpui::test]
    fn the_caret_is_a_bar_in_the_focused_line_and_hidden_elsewhere(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.run_until_parked();
        let caret = |cx: &mut VisualTestContext| composer.read_with(cx, |c, _| c.last_caret);

        // A background window holds no keyboard: nothing typed would land
        // here until it comes forward. Test windows open inactive.
        assert_eq!(caret(cx), Some(Caret::Hidden));

        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(caret(cx), Some(Caret::Bar(1.0)), "focus shows the block");
        let restarted = composer.read_with(cx, |c, _| c.blink_from);
        assert!(
            restarted.is_some(),
            "gaining the keyboard restarts the blink"
        );

        // Typing restarts it solid again.
        cx.executor().advance_clock(Duration::from_millis(700));
        composer.update(cx, |composer, cx| composer.insert("a", cx));
        cx.run_until_parked();
        let typed = composer.read_with(cx, |c, _| c.blink_from);
        assert!(typed > restarted, "an edit restarts the blink");
        assert_eq!(caret(cx), Some(Caret::Bar(1.0)));

        // A selection takes the caret's place.
        composer.update(cx, |composer, cx| {
            composer.line.select_all();
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(caret(cx), None);

        // Losing focus hides it.
        composer.update(cx, |composer, cx| {
            composer.line.move_end();
            cx.notify();
        });
        cx.update(|window, cx| window.focus(&cx.focus_handle(), cx));
        cx.run_until_parked();
        assert_eq!(caret(cx), Some(Caret::Hidden));
    }

    /// One caret at a time: a lit line (Solo's) goes dark while another
    /// line, a Review field say, holds the keyboard.
    #[gpui::test]
    fn a_lit_caret_goes_dark_while_another_line_holds_the_keyboard(cx: &mut TestAppContext) {
        struct Two {
            lit: Entity<Composer>,
            field: Entity<Composer>,
        }
        impl Render for Two {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(BOX_W))
                    .line_height(px(ferrite_ui::theme::COMPOSER_ROW_H))
                    .child(self.lit.clone())
                    .child(self.field.clone())
            }
        }
        let (two, cx) = cx.add_window_view(|_, cx| Two {
            lit: cx.new(Composer::new),
            field: cx.new(Composer::new),
        });
        let (lit, field) = two.read_with(cx, |two, _| (two.lit.clone(), two.field.clone()));
        lit.update(cx, |composer, cx| composer.set_caret_lit(true, false, cx));
        cx.run_until_parked();
        let caret = |cx: &mut VisualTestContext| lit.read_with(cx, |c, _| c.last_caret);
        assert_eq!(caret(cx), Some(Caret::Bar(1.0)), "lit, the keyboard on no line");

        cx.update(|window, cx| {
            let handle = field.read(cx).focus_handle.clone();
            window.focus(&handle, cx)
        });
        cx.run_until_parked();
        two.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(caret(cx), Some(Caret::Hidden), "the field holding the keyboard has the caret");
    }

    /// The block's alpha on screen at `at`: the last draw at or before it.
    fn shown_at(draws: &[(Instant, Option<Caret>)], at: Instant) -> Option<f32> {
        draws
            .iter()
            .rev()
            .find(|(drawn, _)| *drawn <= at)
            .and_then(|(_, caret)| match caret {
                Some(Caret::Bar(alpha)) => Some(*alpha),
                _ => None,
            })
    }

    /// The hard blink on the pulse clock's declared cadence keeps its look:
    /// at every instant of the clock's 33ms grid, the caret on screen is
    /// the blink's value there (what the fixed ~30fps rate drew); it lands
    /// on shown and on hidden every turn, and the halves between draw
    /// nothing new — yet the clock stays armed across them.
    #[gpui::test]
    fn the_blink_draws_only_its_steps_and_keeps_its_look(cx: &mut TestAppContext) {
        ferrite_ui::motion::testing::drive();
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let from = composer
            .read_with(cx, |c, _| c.blink_from)
            .expect("focus restarts the blink");
        composer.update(cx, |c, _| c.caret_draws.clear());
        let turn = ferrite_ui::theme::MOTION_CARET_BLINK_MS;
        let mut armed = true;
        for _ in 0..3 * turn {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            armed &= !cx.update(|_, cx| ferrite_ui::motion::pulse_parked(cx));
        }
        assert!(armed, "the clock stays armed across the plateaus");
        let end = cx.update(|_, cx| cx.background_executor().now());
        let draws = composer.read_with(cx, |c, _| c.caret_draws.clone());
        let (epoch, tick) = cx
            .update(|_, cx| ferrite_ui::motion::testing::grid(cx))
            .expect("the blink declared on the clock");
        let low = 0.0;

        // Every grid instant shows what the fixed rate drew there.
        let first = draws.first().map(|(at, _)| *at).unwrap_or(end);
        let mut at = epoch;
        while at <= end {
            if at >= first {
                assert_eq!(
                    shown_at(&draws, at),
                    Some(caret_alpha(at.saturating_duration_since(from))),
                    "at {:?} into the blink",
                    at.saturating_duration_since(from)
                );
            }
            at += tick;
        }
        // Fades are drawn a tick apart; each lands on its plateau.
        let alphas: Vec<(Instant, f32)> = draws
            .iter()
            .filter_map(|(at, caret)| match caret {
                Some(Caret::Bar(alpha)) => Some((*at, *alpha)),
                _ => None,
            })
            .collect();
        for pair in alphas.windows(2) {
            let ((was, before), (now, _)) = (pair[0], pair[1]);
            if before > low && before < 1.0 {
                assert!(now - was <= tick, "a fade frame waited {:?}", now - was);
            }
        }
        // The blink starts shown, so the first half's hide lands too.
        let shown: Vec<f32> = std::iter::once(1.0)
            .chain(alphas.iter().map(|(_, alpha)| *alpha))
            .collect();
        let landings = |value: f32| {
            shown
                .windows(2)
                .filter(|pair| pair[0] != value && pair[1] == value)
                .count()
        };
        assert!(landings(low) >= 3, "every turn hides the caret");
        assert!(landings(1.0) >= 2, "and shows it again");
        // The halves repaint nothing: a draw or two per step.
        assert!(
            draws.len() <= 3 * 4,
            "{} caret draws in three turns; the steps need at most 4 a turn",
            draws.len()
        );
    }

    /// Reduced motion: the block is solid and still, and nothing ticks.
    #[gpui::test]
    fn reduced_motion_holds_the_caret_solid_and_ticks_nothing(cx: &mut TestAppContext) {
        ferrite_ui::motion::testing::drive();
        cx.update(|cx| cx.set_reduce_motion(true));
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        composer.update(cx, |c, _| c.caret_draws.clear());
        composer.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let ticks = ferrite_ui::motion::testing::pulse_ticks();
        for _ in 0..200 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        assert_eq!(ferrite_ui::motion::testing::pulse_ticks(), ticks, "no tick");
        assert!(cx.update(|_, cx| ferrite_ui::motion::pulse_parked(cx)));
        let draws = composer.read_with(cx, |c, _| c.caret_draws.clone());
        assert!(!draws.is_empty());
        assert!(
            draws
                .iter()
                .all(|(_, caret)| *caret == Some(Caret::Bar(1.0))),
            "solid and still: {draws:?}"
        );
    }

    /// With motion on, a row gained eases the box to its new height over
    /// `COMPOSER_GROW` instead of jumping, and a row lost eases it back;
    /// the box asks for frames only while it moves.
    #[gpui::test]
    fn the_box_eases_to_its_new_height(cx: &mut TestAppContext) {
        ferrite_ui::motion::testing::drive();
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.run_until_parked();
        let (_, pitch) = geometry(&composer, cx);
        let height = |cx: &mut VisualTestContext| geometry(&composer, cx).0.size.height;
        // Step the clock and deliver the frame the box asked for.
        let at = |step: Duration, cx: &mut VisualTestContext| {
            cx.executor().advance_clock(step);
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        };
        assert_eq!(height(cx), pitch, "one row, at rest from the first layout");

        cx.simulate_input("short");
        cx.simulate_keystrokes("shift-enter");
        let rows = composer.read_with(cx, |composer, _| composer.rows());
        assert_eq!(rows, 2, "a second row");
        let half = Duration::from_millis(ferrite_ui::theme::MOTION_COMPOSER_GROW.ms / 2);
        at(half, cx);
        let midway = height(cx);
        assert!(pitch < midway && midway < pitch * 2, "midway: {midway:?}");
        at(half * 2, cx);
        assert_eq!(height(cx), pitch * 2, "landed on two rows");

        cx.simulate_keystrokes("backspace");
        at(half, cx);
        let midway = height(cx);
        assert!(
            pitch < midway && midway < pitch * 2,
            "shrinking: {midway:?}"
        );
        at(half * 2, cx);
        assert_eq!(height(cx), pitch, "back to one row");
    }

    /// Nested flex containers exercise Taffy's unwrapped (`MaxContent`) probes
    /// alongside the definite-width pass, which `Host` does not trigger.
    #[gpui::test]
    fn wrapped_text_in_flex_layout_lands_and_stops_requesting_frames(cx: &mut TestAppContext) {
        struct FlexHost {
            composer: Entity<Composer>,
        }
        impl Render for FlexHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .flex_col()
                    .w(px(BOX_W))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .line_height(px(ferrite_ui::theme::COMPOSER_ROW_H))
                                    .child(self.composer.clone()),
                            ),
                    )
            }
        }
        ferrite_ui::motion::testing::drive();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let composer = cx.new(Composer::new);
            let focus = composer.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            FlexHost { composer }
        });
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.run_until_parked();
        let composer = host.read_with(cx, |host, _| host.composer.clone());
        let (_, pitch) = geometry(&composer, cx);
        let height = |cx: &mut VisualTestContext| geometry(&composer, cx).0.size.height;
        assert_eq!(height(cx), pitch, "starts at one row");

        cx.simulate_input(LONG);
        let rows = composer.read_with(cx, |composer, _| composer.rows());
        assert!(rows >= 3, "premise: soft-wrapped into 3+ rows, got {rows}");

        let mut elapsed = 0;
        let mut saw_midway = false;
        while elapsed <= ferrite_ui::theme::MOTION_COMPOSER_GROW.ms + 32 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            elapsed += 16;
            let h = height(cx);
            if h > pitch + px(0.5) && h < pitch * rows - px(0.5) {
                saw_midway = true;
            }
        }
        assert!(saw_midway, "eased through intermediate heights");
        assert_eq!(
            height(cx),
            pitch * rows,
            "landed on the exact wrapped row height after {}ms",
            ferrite_ui::theme::MOTION_COMPOSER_GROW.ms
        );

        cx.executor().advance_clock(Duration::from_millis(16));
        let extra = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert_eq!(extra, 0, "no animation frame requested once landed");

        host.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(height(cx), pitch * rows, "height stays steady on redraw");
        cx.executor().advance_clock(Duration::from_millis(16));
        let after_redraw = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(after_redraw, 0, "redraw after landing schedules no frame");
    }

    #[gpui::test]
    fn the_box_grows_with_its_text_and_scrolls_past_eight_rows(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        let (bounds, pitch) = geometry(&composer, cx);
        assert_eq!(bounds.size.width, px(BOX_W));
        assert_eq!(pitch, px(ferrite_ui::theme::COMPOSER_ROW_H));
        assert_eq!(bounds.size.height, pitch, "empty: one row");

        cx.simulate_input("short");
        let (bounds, _) = geometry(&composer, cx);
        assert_eq!(bounds.size.height, pitch);
        composer.read_with(cx, |composer, _| assert_eq!(composer.rows(), 1));

        cx.simulate_input(" and then some more words to wrap");
        let rows = composer.read_with(cx, |composer, _| composer.rows());
        assert!(rows >= 2, "the text wrapped: {rows} rows");
        let (bounds, _) = geometry(&composer, cx);
        assert_eq!(bounds.size.height, pitch * rows, "a row per visual line");

        // Hard breaks count as rows too, and the box stops at MAX_ROWS.
        for _ in 0..12 {
            cx.simulate_keystrokes("shift-enter");
        }
        let (rows, scroll, caret_row) = composer.read_with(cx, |composer, _| {
            (composer.rows(), composer.scroll, composer.caret_row())
        });
        assert!(rows > MAX_ROWS, "{rows} rows");
        let (bounds, _) = geometry(&composer, cx);
        assert_eq!(bounds.size.height, pitch * MAX_ROWS, "clamped");
        assert_eq!(caret_row, rows - 1, "the caret is on the last row");
        assert_eq!(scroll, rows - MAX_ROWS, "scrolled so the caret's row shows");

        // Home takes the caret back to the top, and the view follows it.
        cx.simulate_keystrokes("home");
        composer.read_with(cx, |composer, _| {
            assert_eq!(composer.caret_row(), 0);
            assert_eq!(composer.scroll, 0);
        });
    }

    /// A click on the second row lands the caret there; shift-click and a
    /// drag select across the wrap; a double click still takes one word.
    #[gpui::test]
    fn the_pointer_places_and_selects_across_wrapped_rows(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.simulate_input(LONG);
        let rows = composer.read_with(cx, |composer, _| composer.rows());
        assert!(rows >= 2, "the premise: the text wrapped ({rows} rows)");

        let second_row = at(&composer, 1, 2., cx);
        cx.simulate_click(second_row, Modifiers::none());
        let (cursor, row) =
            composer.read_with(cx, |composer, _| (composer.cursor(), composer.caret_row()));
        assert_eq!(row, 1, "the caret is on the second row");
        assert!(cursor > 0 && cursor < LONG.len());
        assert_eq!(
            &LONG[cursor - 1..cursor],
            " ",
            "a row starts after a wrap's space"
        );
        let second_row_start = cursor;

        // Shift-click from the top extends the selection over the wrap.
        let first_row = at(&composer, 0, 2., cx);
        cx.simulate_click(first_row, Modifiers::none());
        let shift_to = at(&composer, 1, 30., cx);
        cx.simulate_event(MouseDownEvent {
            position: shift_to,
            modifiers: Modifiers::shift(),
            button: MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_mouse_up(second_row, MouseButton::Left, Modifiers::none());
        composer.read_with(cx, |composer, _| {
            let selection = composer.line.selection();
            assert_eq!(selection.start, 0);
            assert!(selection.end > second_row_start, "{selection:?}");
        });

        // A drag does the same from a press, following the pointer.
        cx.simulate_click(first_row, Modifiers::none());
        cx.simulate_mouse_down(first_row, MouseButton::Left, Modifiers::none());
        let drag_to = at(&composer, 1, 60., cx);
        cx.simulate_mouse_move(drag_to, MouseButton::Left, Modifiers::none());
        composer.read_with(cx, |composer, _| {
            let selection = composer.line.selection();
            assert_eq!(selection.start, 0);
            assert!(selection.end > second_row_start, "{selection:?}");
            assert!(composer.dragging);
        });
        cx.simulate_mouse_up(drag_to, MouseButton::Left, Modifiers::none());
        composer.read_with(cx, |composer, _| assert!(!composer.dragging));

        // Double click on the second row: that row's word, no more.
        cx.simulate_event(MouseDownEvent {
            position: second_row,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        composer.read_with(cx, |composer, _| {
            let word = composer.line.selected_text().unwrap();
            assert!(LONG.split(' ').any(|w| w == word), "{word:?}");
            assert_eq!(composer.line.selection().start, second_row_start);
        });
        // Triple: everything.
        cx.simulate_event(MouseDownEvent {
            position: second_row,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 3,
            first_mouse: false,
        });
        composer.read_with(cx, |composer, _| {
            assert_eq!(composer.line.selected_text(), Some(LONG));
        });
    }

    /// shift-enter breaks the line and grows the box; enter still sends,
    /// newline and all.
    #[gpui::test]
    fn shift_enter_breaks_the_line_and_enter_still_submits(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        cx.simulate_input("one");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("two");
        composer.read_with(cx, |composer, _| {
            assert_eq!(composer.text(), "one\ntwo");
            assert_eq!(composer.rows(), 2);
            assert_eq!(composer.caret_row(), 1);
        });
        host.read_with(cx, |host, _| assert!(host.sent.is_empty()));
        cx.simulate_keystrokes("enter");
        host.read_with(cx, |host, _| assert_eq!(host.sent, ["one\ntwo"]));
        composer.read_with(cx, |composer, _| {
            assert!(composer.is_empty());
            assert_eq!(composer.rows(), 1);
        });
    }

    /// ↑ walks the rows of a multi-row draft and only recalls history from
    /// the first row; on a one-row draft it recalls at once, as before.
    #[gpui::test]
    fn up_walks_rows_before_it_recalls_history(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let composer = composer(&host, cx);
        composer.update(cx, |composer, cx| composer.set_history_available(true, cx));

        cx.simulate_input("one row");
        cx.simulate_keystrokes("up");
        host.read_with(cx, |host, _| {
            assert_eq!(host.recalls, 1, "one row: history")
        });
        composer.update(cx, |composer, cx| composer.set("".into(), cx));

        cx.simulate_input(LONG);
        let rows = composer.read_with(cx, |composer, _| composer.rows());
        assert!(rows >= 2);
        let end_x = composer.read_with(cx, |composer, _| {
            composer
                .last_layout
                .as_ref()
                .unwrap()
                .position(LONG.len())
                .x
        });
        cx.simulate_keystrokes("up");
        let (row, cursor) =
            composer.read_with(cx, |composer, _| (composer.caret_row(), composer.cursor()));
        assert_eq!(row, rows - 2, "one row up");
        assert!(cursor < LONG.len());
        host.read_with(cx, |host, _| assert_eq!(host.recalls, 1, "no recall yet"));
        // The column is kept, near enough: the caret's x on the row above
        // is the nearest boundary to where it was.
        let x = composer.read_with(cx, |composer, _| {
            composer
                .last_layout
                .as_ref()
                .unwrap()
                .position(composer.cursor())
                .x
        });
        assert!((x - end_x).abs() < px(10.), "x {x:?} vs {end_x:?}");

        for _ in 1..rows - 1 {
            cx.simulate_keystrokes("up");
        }
        composer.read_with(cx, |composer, _| assert_eq!(composer.caret_row(), 0));
        host.read_with(cx, |host, _| assert_eq!(host.recalls, 1));
        cx.simulate_keystrokes("up");
        host.read_with(cx, |host, _| {
            assert_eq!(host.recalls, 2, "first row: history")
        });
        composer.read_with(cx, |composer, _| {
            assert_eq!(composer.text(), LONG, "the draft stands")
        });

        // ↓ walks back down and stops at the last row.
        for _ in 0..rows {
            cx.simulate_keystrokes("down");
        }
        composer.read_with(cx, |composer, _| assert_eq!(composer.caret_row(), rows - 1));
    }
}

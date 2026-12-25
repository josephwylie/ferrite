//! Retained, virtualized transcript rendering.
//!
//! Cockpit owns roster and cross-pane commands. This module owns the expensive
//! per-Subject row snapshot, native text, selection document and viewport.

mod actions;
mod ahead;
mod arrival;
pub(crate) mod divider;
mod fold_away;
mod message_menu;
mod find;
mod landing;
mod look;
pub use look::More;
mod named;
mod older;
mod pages;
mod pill;
mod project;
mod render_row;
mod reply;
mod row_view;
#[cfg(any(test, feature = "test-support"))]
pub use find::{FindQuestion, FindState};
mod rows;
mod runs;
pub use runs::gated;
mod scroll;
mod splice;
mod stretch;
mod texts;
mod turns;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use ferrite_core::{
    activity::Look,
    transcript::{Block, BlockId, Body, Status},
    ThreadId,
};
use gpui::{
    base::ElementExt, div, list, prelude::*, px, AnyElement, App, Context, EventEmitter,
    FocusHandle, IntoElement, MouseButton, Render, SharedString, Window,
};

use self::{
    ahead::Coming,
    arrival::Arrival,
    look::Goal,
    older::NextRows,
    rows::{Open, RowId, RowKind, RowShape, TranscriptRow, TranscriptRows},
    scroll::{EaseStep, EaseTarget, Settled},
    texts::TextChange,
};
pub use self::scroll::TranscriptScroll;
pub(crate) use self::texts::Texts;
use crate::{
    pane::{self, DisclosureId, DisclosureState, Grid},
    preview::Preview,
    rich::TextCache,
    select::TranscriptText,
};
use ferrite_ui::{pointer::Pointer, theme};
use std::{cell::Cell, rc::Rc};

/// A row another package appends after the transcript's last (the pending
/// Decision, built by `CockpitView::decision_tail`): `key` names its content
/// (a change re-renders it), `render` builds it.
/// What builds a `TranscriptTail`'s row.
pub(crate) type TailRender = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

#[derive(Clone)]
pub struct TranscriptTail {
    pub key: u64,
    pub render: TailRender,
}

impl PartialEq for TranscriptTail {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl std::fmt::Debug for TranscriptTail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranscriptTail")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// What the live row draws to open the running turn's trailing work: its
/// state, and what a press does (the transcript toggles the work's
/// disclosure). The transcript owns the state, so the row is handed it.
#[derive(Clone)]
pub(crate) struct LineDisclosure {
    pub open: bool,
    pub toggle: Rc<dyn Fn(&mut Window, &mut App)>,
}

pub use crate::pane::WorkingTail;

/// A keyboard step through the transcript (`TranscriptView::page`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Up,
    Down,
    Top,
    Bottom,
}

/// Where the transcript takes its own viewport. Every move of it that is not
/// the list's native tail follow goes through `TranscriptView::navigate`, which
/// first revokes whatever else was moving it (an ease, a held send prompt, a
/// prompt jump's pending offset), so two movers never compete for the offset.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Navigate {
    /// The reader took the scroll (wheel, scrollbar): nothing automatic
    /// moves it any more. The room a prompt jump left stays.
    Reader,
    Page { down: bool },
    Top,
    /// The live tail, following it from there: eased (the Scroll to end
    /// pill), or at once (End, a prompt letting go).
    Tail { eased: bool },
    /// A turn's prompt at the top of the view, scrolled `offset` px on.
    TurnPrompt { turn: usize, offset: f32 },
    /// A cited message's row: where it lies if its top is in view, else
    /// its top at the top.
    Cite { row: usize },
    /// A Find hit's row: where it lies if it is in view, else its top.
    Reveal { row: usize },
    /// The reader opened or shut something in place: the view stays where
    /// it is, so the control they pressed stays under the pointer, even at
    /// the followed tail.
    Hold,
    /// The prompt a send just added, to the top with room under it for its
    /// answer: eased, or at once.
    Prompt { eased: bool },
    /// The Find hit, painted at window height `at` outside the readable
    /// view: to the reading line, held there.
    Settle { at: gpui::Pixels },
}

/// Where a scene (or a command) asks a transcript to scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(feature = "visual-reference"), allow(dead_code))]
pub enum ScrollTarget {
    /// The top of the rows.
    Top,
    /// `offset` pixels below the top of turn `turn`'s prompt (0 is the
    /// first prompt in the window).
    TurnPrompt { turn: usize, offset: f32 },
}

/// One call's path argument, relative inside `root` (`relative_argument`).
pub(crate) fn relative_call(tool: &mut ferrite_core::transcript::ToolBlock, root: &std::path::Path) {
    if let Some(inside) = relative_argument(tool, root).map(|inside| inside.to_string_lossy().into_owned()) {
        tool.summary = inside;
    }
}

/// The path a call names, read from the Thread's checkout `root`: inside
/// it, relative (`Read(src/stats.rs)`, `Update(src/stats.rs)`), as Claude
/// Code prints them. Claude reports every path absolute; one outside the
/// checkout stays whole. The diffs keep their
/// whole paths: a hunk's section is read off the file on disk
/// (`pane::file_section`); so does a picture's, which its row draws from
/// the file (`pane::tools::shown_image`).
fn relative_argument<'a>(
    tool: &'a ferrite_core::transcript::ToolBlock,
    root: &std::path::Path,
) -> Option<&'a std::path::Path> {
    if !pane::tools::argument_is_path(tool) || tool.image {
        return None;
    }
    crate::file_links::inside_checkout(std::path::Path::new(&tool.summary), root)
        .filter(|rest| !rest.as_os_str().is_empty())
}

/// The presentation itself is the cache identity. Catalogues and cited sources
/// stay borrowed until a change requires a retained snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptPresentation<'a> {
    pub disclosure_focus: FocusHandle,
    pub selection_scope: gpui::base::TextSelectionScopeId,
    pub thread: ThreadId,
    pub namespace: SharedString,
    pub content_revision: (u64, u64, u64),
    pub display_revision: u64,
    pub signal_status: Option<Status>,
    pub focused: bool,
    pub reading_size: ferrite_core::settings::ReadingSize,
    /// The running turn's header and live row (`pane::working_tail`): the
    /// header under its prompt, the live row after the last row.
    pub working: Option<WorkingTail>,
    /// The messages on their way to the agent, oldest first.
    pub unread: Vec<Unread>,
    /// The row after the last (the pending Decision).
    pub tail: Option<TranscriptTail>,
    /// The call a pending Decision gates: hidden while it waits.
    pub pending_call: Option<String>,
    /// The Thread's checkout, which path targets resolve against.
    pub workspace: Option<PathBuf>,
    /// The Pane stands alone (Solo): the first row takes the body's top
    /// padding, which board Panes do not have.
    pub solo: bool,
    /// The subagents this transcript's calls started, by call. Reconciliation
    /// applies their standing to the blocks; a call with a
    /// face opens its agent (`TranscriptEvent::OpenAgent`).
    pub agents: pane::AgentFaces,
    /// Whether a sent prompt's Edit can be asked now: `None` while its
    /// agent cannot rewind (it is not drawn), `Err` with why not while it
    /// stands disabled.
    pub rewind: Option<Result<(), SharedString>>,
    /// Whether a selected passage can be quoted into a Composer: the Pane
    /// draws one (a subagent's tab does not), so a drag offers its Reply.
    pub quotes: bool,
    /// Who a Reply is to (`Reply to Claude`): the provider's name.
    pub reply_to: SharedString,
    /// The Session's commands and skills: a sent prompt's `/name` that
    /// names one is drawn blue, its description on hover.
    pub skills: std::borrow::Cow<'a, [ferrite_core::SessionCommand]>,
    /// The Block each sent Quote row was cited from, by its words
    /// (`ferrite_core::cited_sources`): the row offers Go to source.
    pub cited: std::borrow::Cow<'a, std::collections::BTreeMap<String, BlockId>>,
    /// What stands before these blocks and after them, where the history goes
    /// on: a boundary row heads and ends them. The live end is not among them
    /// while there is any after.
    pub above: Option<More>,
    pub below: Option<More>,
    /// The last Block there is, here or not.
    pub newest: Option<BlockId>,
    /// The stamp of the last prompt before them: the first here may open a new
    /// day.
    pub sent_above: Option<String>,
    /// The Thread on another machine that delegated this one (Main's
    /// alone): its divider heads the rows.
    pub parent: Option<ParentLink>,
    /// How many prompts wait behind the running turn: Scroll to end names
    /// them (`Scroll to end · 2 queued`).
    pub queued: usize,
}

impl TranscriptPresentation<'_> {
    /// An idle transcript with nothing said of it.
    pub fn plain(thread: ThreadId, namespace: SharedString, cx: &mut App) -> Self {
        Self {
            disclosure_focus: cx.focus_handle(),
            selection_scope: gpui::base::TextSelectionScopeId::new(),
            thread,
            namespace,
            content_revision: (0, 0, 0),
            display_revision: 0,
            signal_status: None,
            focused: false,
            reading_size: Default::default(),
            working: None,
            unread: Vec::new(),
            tail: None,
            pending_call: None,
            workspace: None,
            solo: false,
            agents: Default::default(),
            rewind: None,
            quotes: false,
            reply_to: SharedString::default(),
            skills: Default::default(),
            cited: Default::default(),
            above: None,
            below: None,
            newest: None,
            sent_above: None,
            parent: None,
            queued: 0,
        }
    }

    fn into_owned(self) -> TranscriptPresentation<'static> {
        TranscriptPresentation {
            skills: std::borrow::Cow::Owned(self.skills.into_owned()),
            cited: std::borrow::Cow::Owned(self.cited.into_owned()),
            ..self
        }
    }

    /// Whether this is `before` with more of its running turn streamed.
    fn streams_on(&mut self, before: &Self) -> bool {
        if self.working.is_none() || before.working.is_none() {
            return false;
        }
        let revision = std::mem::replace(&mut self.content_revision, before.content_revision);
        let working = std::mem::replace(&mut self.working, before.working.clone());
        let same = self == before;
        self.content_revision = revision;
        self.working = working;
        same
    }
}

/// Built only when the presentation changes. The pages and disclosure
/// snapshot never need cloning for an unchanged root render.
pub struct TranscriptBody {
    /// The Blocks, oldest page first, the last page the newest. A page that
    /// is the same `Arc` as before is unchanged: its rows are kept as they
    /// are.
    pub pages: Vec<Arc<[Block]>>,
    /// The handle retained for the Pane's lifetime, shared by its Subjects.
    pub preview: Preview,
    pub expanded: HashSet<DisclosureId>,
    pub target: Option<DisclosureId>,
}

struct TranscriptInput {
    presentation: TranscriptPresentation<'static>,
    preview: Preview,
    expanded: HashSet<DisclosureId>,
    target: Option<DisclosureId>,
}

/// What a Delegate's divider says of the Thread that delegated it (T3's
/// `parentThreadLink`): its title, the machine it is on, and whether this
/// window reaches that machine, so the divider opens it
/// (`TranscriptEvent::OpenParent`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentLink {
    pub title: String,
    pub machine: String,
    pub opens: bool,
}

/// A message in the chat that its agent has not read yet
/// (`Delivery::in_chat`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread {
    /// Its id in the Thread's queue, which its acts name.
    pub id: Rc<str>,
    pub text: Rc<str>,
    /// It joins the running turn, rather than opening one.
    pub steer: bool,
    /// It can still be edited or removed.
    pub takes_back: bool,
    pub sends_now: bool,
    /// Its files are on their way to the agent's machine, and its turn waits.
    pub uploading: bool,
}

impl TranscriptInput {
    /// The input, and the pages its rows are projected from.
    fn new(presentation: TranscriptPresentation<'_>, body: TranscriptBody) -> (Self, Vec<Arc<[Block]>>) {
        let TranscriptBody { pages, preview, expanded, target } = body;
        let input = Self {
            presentation: presentation.into_owned(),
            preview,
            expanded,
            target,
        };
        (input, pages)
    }

    /// What the rows are projected with.
    fn shape(&self) -> RowShape {
        RowShape {
            top_pad: if self.presentation.solo {
                theme::S7
            } else {
                theme::S5
            },
            working: self
                .presentation
                .working
                .as_ref()
                .and_then(WorkingTail::heading),
            // A pending Decision stands for the turn while it waits, as
            // the prototype's ask card stands under its steps alone.
            live: self
                .presentation
                .working
                .clone()
                .filter(|_| self.presentation.pending_call.is_none()),
            open: Open::These(
                self.expanded
                    .iter()
                    .filter(|id| matches!(id, DisclosureId::Turn(_) | DisclosureId::Group(_) | DisclosureId::Live(_)))
                    .cloned()
                    .collect(),
            ),
            unread: self.presentation.unread.clone(),
            tail: self.presentation.tail.clone(),
            pending_call: self.presentation.pending_call.clone(),
            above: self.presentation.above,
            below: self.presentation.below,
            sent_above: self.presentation.sent_above.clone(),
            parent: self.presentation.parent.clone(),
            agents: self.presentation.agents.clone(),
            workspace: self.presentation.workspace.clone(),
            held_open: Default::default(),
            withheld: Default::default(),
            spent: Default::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum TranscriptEvent {
    ToggleDisclosure(DisclosureId),
    /// An older page brought a fold over the work being read: it stands
    /// open, where a new one is shut.
    HoldOpen(DisclosureId),
    /// ⌘-click on a path target: open it in a reader pane beside the
    /// Thread (`CockpitView::open_beside`).
    OpenReader {
        path: PathBuf,
        line: Option<u32>,
    },
    /// A press on an agent call's row: open the subagent it started.
    OpenAgent(String),
    /// A press on a sent prompt's Edit: back to before it, its words back
    /// in the Composer.
    Edit(BlockId),
    /// A selection's `Cite` (or a message's Attach), its words empty, and
    /// the Block that showed the passage: a Reply chip in the Pane's tray
    /// (`Composer::reply`).
    Reply(ferrite_core::replies::Reply, Option<BlockId>, Option<gpui::base::TextSelectionAnchor>),
    /// A selection's `Ask in side chat`: the passage, for the Thread's side
    /// chat.
    AskAside(ferrite_core::replies::Reply),
    /// A background call's `View live output ▸`: the Background tasks
    /// pane.
    OpenBackground,
    /// A Thread link in prose (`[title](ferrite-thread:12)`) pressed: land
    /// on that Thread.
    OpenThread(ferrite_core::ThreadId),
    /// A link in prose to a pull request of this Thread's repository
    /// (`#N`, or its forge address) pressed: that PR's native detail, or
    /// its forge `url` where no Project of this repository reads it.
    OpenPullRequest { number: u64, url: String },
    /// An act on a message the agent has not read yet, by its id.
    Unread(String, crate::cell::QueuedAct),
    /// A next step pressed: its words, sent as the next prompt.
    Send(String),
    /// The reader looks elsewhere now, or goes to rows that are not here.
    Look(Look),
    /// The find bar asks this of a history not all of which is here: its
    /// Server counts it, for `TranscriptView::found`. The bar's last question is
    /// the only one it still waits for.
    Find(find::FindQuestion),
    /// A boundary row's `Retry`: ask again for what could not be read.
    ReadAgain,
    /// The message of this row, which a quote came from, is no more.
    SourceGone(BlockId),
    /// The message a search found is no more.
    MessageGone,
    /// A Delegate's divider pressed: the Thread that delegated it.
    OpenParent,
    /// The find bar pressed, which hides the press from the Pane: the
    /// operator is in it.
    FindPressed,
}

/// A stable GPUI entity for one Pane Subject's heavy transcript subtree.
pub struct TranscriptView {
    input: TranscriptInput,
    rows: TranscriptRows,
    /// Rows appended at the tail while the operator watched, and when: they
    /// come in over their motion (`arrival::Entrance`). First paint, a
    /// history window growing at its head and a row scrolled back into view
    /// never do.
    arrivals: HashMap<RowId, Arrival>,
    /// The folds that stand open because older pages brought them over work
    /// being read (`older`).
    held_open: HashSet<DisclosureId>,
    /// The rows older pages brought that are not drawn yet (`older`).
    withheld: HashSet<RowId>,
    /// What it was last given to draw, until its long texts are parsed
    /// (`ahead`).
    coming: Option<Coming>,
    /// The texts being parsed, by id, each with its source.
    parsing: HashMap<SharedString, SharedString>,
    /// A turn's work folding away under its fold at its end.
    fold_away: Option<fold_away::FoldAway>,
    /// When the streaming answer last grew: its new words fade in by the
    /// run (`rich::Markdown::streaming`), and its row asks for the frames
    /// until the last has landed (`row_view`).
    streamed_at: Option<Instant>,
    /// When the turn last ended: every streamed fade still running lands
    /// within `motion::STREAM_LAND` of it (Claude's fast finish).
    landed_at: Option<Instant>,
    scroll: TranscriptScroll,
    rich: TextCache,
    selection_source: TranscriptText,
    transcript_focus: FocusHandle,
    controls_end: FocusHandle,
    document: gpui::base::TextSelectionDocument,
    /// Each row's laid-out height, as the list last measured it: how far
    /// a visual's row lies from the screen (`visual::Shelf::reach`).
    heights: Rc<std::cell::RefCell<HashMap<RowId, f32>>>,
    /// Where each disclosure control was last laid out, which the tests
    /// aim at.
    /// The next-steps boxes a step was pressed on, by call, so a second press
    /// (a double-click) sends nothing before the sent prompt reaches the
    /// transcript and spends the box.
    used_steps: std::collections::BTreeSet<String>,
    /// Cited Blocks Go to source found gone from this transcript: their
    /// Quote rows say so.
    missing_sources: HashSet<BlockId>,
    /// The passage a Go to source landed on, marked the way Find marks a
    /// hit until the reader scrolls.
    cited: Option<reply::CitedPassage>,
    /// Where the reader goes, until the rows there are here (`look`).
    goal: Option<look::Goal>,
    /// Where the Pane was last told the reader looks.
    looked: Option<Look>,
    #[cfg(any(test, feature = "test-support"))]
    disclosure_bounds: Rc<std::cell::RefCell<HashMap<DisclosureId, gpui::Bounds<gpui::Pixels>>>>,
    /// Room past the last row so a prompt jump can put its prompt at the top
    /// of a transcript shorter than that (a board Pane with its first prompt
    /// scrolled away, R2): see `Runway`.
    runway: Rc<Cell<Runway>>,
    /// A send was made: the prompt it adds is scrolled to the top, with the
    /// room below it for the answer (`scroll_to_new_prompt`).
    jump_to_new_prompt: bool,
    /// The prompt a send brought to the top, while the operator has not
    /// scrolled away since: its turn's first work lets it go, to the tail
    /// (`release_send_anchor`).
    send_anchor: Option<RowId>,
    /// Since when Scroll to end has been wanted, and in which namespace: it
    /// shows `SCROLL_END_SHOW_DELAY_MS` later (`scroll_to_end_pill`).
    scroll_end_wanted: Option<(SharedString, Instant)>,
    /// The agents' visuals in these rows: their live pages (ADR 0013).
    visuals: crate::visual::Shelf,
    /// The list's width as of the last layout (rows can't ask the list
    /// while it lays them out).
    list_w: Rc<Cell<f32>>,
    /// The list's height as of the last layout: an open group's list is
    /// capped at half of it.
    list_h: Rc<Cell<f32>>,
    /// Each open group's list scroll, by its group, kept while the
    /// transcript lives.
    group_lists: std::cell::RefCell<HashMap<DisclosureId, Rc<pane::tools::GroupList>>>,
    texts: Texts,
    /// The find bar, while it is open (⌘F).
    find: Option<find::TranscriptFind>,
    /// The Cite button a finished selection offers (`reply`).
    reply: Option<reply::SelectionReply>,
    /// The last left press was in here (`hold_selection`).
    holds_selection: bool,
    /// A message's or a link's menu, while open (`message_menu`).
    message_menu: Option<message_menu::MessageMenu>,
    /// The answers pinned as chapters (`message_menu`), by last block.
    pinned: HashSet<BlockId>,
    /// The views of the rows the last frame drew.
    row_views: HashMap<RowId, gpui::Entity<row_view::RowView>>,
}

/// The scroll room a prompt jump adds under the last row: the jump's row and
/// its offset into it (until the list has laid it out), the room, and how
/// tall the rows from the jump's row down were when it was sized — rows
/// arriving later use the room up, so the tail never floats above it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Runway {
    /// The offset into `index`'s row, while the room is being sized.
    jump: Option<f32>,
    index: usize,
    room: f32,
    below: f32,
}

impl EventEmitter<TranscriptEvent> for TranscriptView {}

impl TranscriptView {
    pub fn empty(
        thread: ThreadId,
        namespace: SharedString,
        preview: Preview,
        rich: TextCache,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(
            TranscriptPresentation::plain(thread, namespace, cx),
            TranscriptBody {
                pages: Vec::new(),
                preview,
                expanded: HashSet::new(),
                target: None,
            },
            rich,
            TranscriptText::default(),
            cx,
        )
    }

    pub(crate) fn new(
        presentation: TranscriptPresentation<'_>,
        body: TranscriptBody,
        rich: TextCache,
        selection_source: TranscriptText,
        cx: &mut Context<Self>,
    ) -> Self {
        let (input, pages) = TranscriptInput::new(presentation, body);
        let mut rows = TranscriptRows::default();
        rows.reconcile(
            pages,
            &input.shape(),
            Grid::of(input.presentation.reading_size).size,
        );
        let scroll = TranscriptScroll::new(rows.len());
        scroll.scroll_to_bottom();
        let scope = input.presentation.selection_scope;
        // Chromium came up (the first visual asked for it): draw the
        // visuals that were waiting.
        cx.observe_global::<crate::visual::engine::Visuals>(|_, cx| cx.notify())
            .detach();
        let weak = cx.entity().downgrade();
        let visuals = crate::visual::Shelf::new(Rc::new(move |id: &str, cx: &mut App| {
            let _ = weak.update(cx, |view: &mut Self, cx| view.visual_height_changed(id, cx));
        }));
        let mut view = Self {
            input,
            rows,
            arrivals: HashMap::new(),
            held_open: HashSet::new(),
            withheld: HashSet::new(),
            coming: None,
            parsing: HashMap::new(),
            fold_away: None,
            streamed_at: None,
            landed_at: None,
            scroll,
            rich,
            selection_source,
            transcript_focus: cx.focus_handle(),
            // A tab stop, so the controls walk meets it at the end of the
            // transcript instead of wrapping round the window.
            controls_end: cx.focus_handle().tab_stop(true),
            document: gpui::base::TextSelectionDocument::new(scope, cx),
            heights: Default::default(),
            used_steps: Default::default(),
            missing_sources: HashSet::new(),
            cited: None,
            goal: None,
            looked: None,
            #[cfg(any(test, feature = "test-support"))]
            disclosure_bounds: Default::default(),
            runway: Rc::default(),
            jump_to_new_prompt: false,
            send_anchor: None,
            scroll_end_wanted: None,
            visuals,
            list_w: Rc::default(),
            list_h: Rc::default(),
            group_lists: Default::default(),
            texts: Texts::default(),
            find: None,
            reply: None,
            holds_selection: false,
            message_menu: None,
            pinned: HashSet::new(),
            row_views: HashMap::new(),
        };
        view.register_scope(cx);
        view.sync_texts(&TextChange::every(), cx);
        let owner = cx.entity_id();
        cx.on_release(move |view: &mut Self, cx| view.forget_namespace(owner, cx))
            .detach();
        view
    }

    /// Route ⌘-click on this transcript's path targets to
    /// `TranscriptEvent::OpenReader`, its Thread links to `OpenThread`, and
    /// its repository's PR links to `OpenPullRequest`.
    fn register_scope(&self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        crate::file_links::register_scope(
            self.input.presentation.namespace.clone(),
            cx.entity_id(),
            crate::file_links::ScopeRoute {
                reader: Rc::new({
                    let weak = weak.clone();
                    move |path, line, _window, cx| {
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(TranscriptEvent::OpenReader { path, line });
                        });
                    }
                }),
                thread: Rc::new({
                    let weak = weak.clone();
                    move |thread, _window, cx| {
                        let _ = weak.update(cx, |_, cx| {
                            cx.emit(TranscriptEvent::OpenThread(thread));
                        });
                    }
                }),
                pull_request: Rc::new(move |number, url, _window, cx| {
                    let _ = weak.update(cx, |_, cx| {
                        cx.emit(TranscriptEvent::OpenPullRequest { number, url });
                    });
                }),
            },
            cx,
        );
    }

    /// Nothing under this transcript's namespace can be drawn again: the
    /// transcript was released, or its history regenerated under a new
    /// namespace. Release its ⌘-click route and its native text, unless
    /// another transcript has taken the namespace.
    /// A Subject switch keeps both transcripts and their namespaces.
    fn forget_namespace(&self, owner: gpui::EntityId, cx: &mut App) {
        if crate::file_links::release_scope(&self.input.presentation.namespace, owner, cx) {
            self.rich
                .forget_namespace(&self.input.presentation.namespace);
        }
    }

    /// Compare the presentation before building its body. Unchanged root
    /// renders preserve this entity, its selection and its viewport. Rows whose
    /// texts are long are drawn once those are parsed (`ahead`).
    pub fn reconcile(
        &mut self,
        presentation: TranscriptPresentation<'_>,
        body: impl FnOnce() -> TranscriptBody,
        selection_source: TranscriptText,
        cx: &mut Context<Self>,
    ) -> bool {
        let asked = self.coming.as_ref().map_or(&self.input, |coming| &coming.input);
        if asked.presentation == presentation {
            return false;
        }
        let (input, pages) = TranscriptInput::new(presentation, body());
        self.coming = Some(Coming { input, pages, selection_source });
        self.take_coming(cx);
        true
    }

    /// Draw `coming`, whose rows are `next`.
    fn take(&mut self, coming: Coming, next: NextRows, cx: &mut Context<Self>) {
        let Coming { mut input, pages, selection_source } = coming;
        self.reader_took_scrollbar(cx);
        let before = &self.input.presentation;
        let streams_on = input.presentation.streams_on(before);
        let after = &input.presentation;
        let namespace_changed = before.namespace != after.namespace;
        // An agent's standing is its call's: it changes the blocks.
        let thread_changed = before.thread != after.thread;
        let content_changed = namespace_changed
            || thread_changed
            || before.content_revision != after.content_revision
            || before.agents != after.agents
            || before.skills != after.skills;
        let disclosure_changed = self.input.expanded != input.expanded || self.input.target != input.target;
        let reading_changed = before.reading_size != after.reading_size;
        // The answer above the working row drops its actions row while the
        // turn runs: its height changes when the turn starts or ends.
        let working_toggled = before.working.is_some() != after.working.is_some();
        let working_ended = working_toggled && after.working.is_none();
        let shape_changed = self.input.shape() != input.shape();
        let display_changed = before != after || disclosure_changed;
        // What a row draws besides itself: with none of it changed, a delta
        // draws again only the rows it changed.
        let newest = pages.last().and_then(|page| page.last()).map(|block| block.id);
        let rows_alone = streams_on
            && !disclosure_changed
            && self.rows.blocks().next_back().map(|block| block.id) == newest
            && self.find_marks().is_none()
            && self.goal.is_none()
            && self.fold_away.is_none();
        if namespace_changed {
            self.forget_namespace(cx.entity_id(), cx);
        }
        let before = std::mem::replace(&mut self.input, input);
        // The live end came or went as the reader moved: nothing arrived.
        let live = before.presentation.below.is_none() && self.input.presentation.below.is_none();
        self.scroll.set_live(self.input.presentation.below.is_none());
        if namespace_changed {
            self.goal = None;
            self.looked = None;
            self.forget_search();
        }
        self.held_open.retain(|fold| self.input.expanded.contains(fold));
        // A shut fold is opened from its row.
        self.withheld.retain(|row| match row {
            _ if namespace_changed => false,
            RowId::TurnFold(prompt) => self.held_open.contains(&DisclosureId::Turn(*prompt)),
            _ => true,
        });
        self.selection_source = selection_source;
        if namespace_changed {
            self.register_scope(cx);
        }
        // The turn ended: what still fades lands quickly from here.
        if working_ended {
            self.landed_at = Some(cx.background_executor().now());
        }
        let mut changed_rows = None;
        // The gap table is part of the rows: a reading-size change
        // re-projects them, re-spacing every row whose gap scales; a diff
        // opening or the top padding and tail changing re-project them too.
        if content_changed || reading_changed || shape_changed {
            // The newest content row: the working row and the Decision
            // stand after it, and do not move it.
            let tail = self
                .rows
                .rows()
                .iter()
                .rev()
                .find(|row| !row.kind().trails())
                .map(|row| row.id().clone());
            let previous = self.rows.clone();
            if namespace_changed {
                self.fold_away = None;
            }
            self.drop_fold_away();
            changed_rows = self.project(pages, !namespace_changed, Some(next), cx);
            // A turn's end: its fold rises in as its work on screen shuts.
            if !namespace_changed && live {
                self.note_turn_end(&previous, cx);
                if self.start_fold_away(&previous, cx) {
                    self.reproject(cx);
                }
            }
            let sent = self.send_anchor.clone();
            let read = match namespace_changed {
                true => Vec::new(),
                false => self.note_read(&previous),
            };
            // The sent prompt was read, so another row stands for it: it goes
            // on to the top from where it is.
            if self.send_anchor != sent {
                self.navigate(Navigate::Prompt { eased: self.scroll.easing() }, cx);
            }
            let sent_from_afar = self.jump_to_new_prompt && !live;
            let send_pending = std::mem::take(&mut self.jump_to_new_prompt) && live;
            // What was moving the old history's viewport has nothing to
            // move in the new one. The same Thread's reader stays put.
            if namespace_changed {
                let place = self.scroll.reading_place().filter(|_| !thread_changed);
                self.revoke_automatic_movement();
                if let Some(place) = place {
                    self.scroll.keep_at(place);
                }
            }
            if send_pending {
                self.navigate(Navigate::Prompt { eased: true }, cx);
            } else {
                self.release_send_anchor(cx);
            }
            // Sent from far back, it comes with the live end or after that.
            if sent_from_afar {
                let is_here = self.input.presentation.below.is_none();
                let came = is_here && self.newest_content().is_some_and(|row| row.kind() == RowKind::Prompt);
                match came {
                    true => self.navigate(Navigate::Prompt { eased: false }, cx),
                    false if is_here => self.navigate(Navigate::Tail { eased: false }, cx),
                    false => {}
                }
                self.jump_to_new_prompt = !came;
            }
            // The newest row grew in place while the turn runs: its new
            // words fade in by the run.
            if self.input.presentation.working.is_some()
                && !namespace_changed
                && self.newest_content().is_some_and(|row| {
                    Some(row.id()) == tail.as_ref() && matches!(row.kind(), RowKind::Answer { .. })
                })
            {
                self.streamed_at = Some(cx.background_executor().now());
            }
            if live {
                self.note_arrivals(tail, send_pending && !namespace_changed, &previous, &read, cx);
            }
            let rows = &self.rows;
            let drawn = rows.visual_rows().iter().filter_map(|&at| rows.get(at)?.blocks().first());
            let live: HashSet<&str> = drawn
                .filter_map(|block| crate::visual::visual_of(block).map(|v| v.id.as_str()))
                .collect();
            self.visuals.retain(&|id| live.contains(id));
        }
        if content_changed || display_changed {
            if disclosure_changed || reading_changed || working_toggled {
                self.scroll.remeasure_all();
            }
            self.document.set_scope(self.selection_scope(), cx);
            if content_changed || disclosure_changed || shape_changed {
                self.sync_texts(&TextChange::between(&before, &self.input), cx);
            }
            if content_changed {
                let rows = &self.rows;
                self.missing_sources
                    .retain(|block| reply::row_of(rows, *block).is_none());
            }
            self.arrive(cx);
            match changed_rows.filter(|_| rows_alone) {
                Some(changed) => self.notify_rows(&changed, cx),
                None => cx.notify(),
            }
        }
    }

    /// Whether a sent prompt is held at the top for its turn.
    #[cfg(any(test, feature = "test-support"))]
    pub fn send_anchored(&self) -> bool {
        self.send_anchor.is_some()
    }

    /// One line of the transcript's reading grid.
    #[cfg(any(test, feature = "test-support"))]
    pub fn line_height(&self) -> f32 {
        self.grid().line
    }

    /// The room under the last row a prompt jump left (`Runway`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn runway_room(&self) -> f32 {
        self.runway.get().room
    }

    /// The newest content row: the working row and the Decision stand
    /// after it.
    fn newest_content(&self) -> Option<&TranscriptRow> {
        self.rows
            .rows()
            .iter()
            .rev()
            .find(|row| !row.kind().trails())
            .map(|row| &**row)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn scroll(&self) -> &TranscriptScroll {
        &self.scroll
    }
    pub fn selection_document(&self) -> gpui::base::TextSelectionDocument {
        self.document.clone()
    }
    /// The pages it draws rows of (`TranscriptBody::pages`).
    pub fn pages(&self) -> Vec<Arc<[Block]>> {
        self.rows.pages()
    }

    /// Whether it has rows of its Subject to draw.
    pub fn draws_rows(&self) -> bool {
        self.rows.blocks().next().is_some()
    }

    pub(crate) fn transcript_focus(&self) -> FocusHandle {
        self.transcript_focus.clone()
    }
    /// Enter or advance the mounted native controls using GPUI's rendered tab
    /// order. The non-tab-stop boundaries keep this walk inside one Subject.
    pub fn cycle_controls(
        &self,
        reverse: bool,
        from_edge: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if from_edge {
            window.focus(
                if reverse {
                    &self.controls_end
                } else {
                    &self.transcript_focus
                },
                cx,
            );
        }
        loop {
            let before = window.focused(cx);
            if reverse {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            let Some(focus) = window.focused(cx) else {
                return false;
            };
            if Some(&focus) == before.as_ref() || !self.transcript_focus.contains(&focus, window) {
                return false;
            }
            // The end sentinel: forward, the walk is past the last control;
            // backward, it wrapped round from the first.
            if focus == self.controls_end {
                return false;
            }
            if crate::rich::controls_focused(window) {
                return true;
            }
        }
    }

    pub(crate) fn tool_state(&self, call: impl Into<DisclosureId>) -> DisclosureState {
        if self.input.expanded.contains(&call.into()) {
            DisclosureState::Expanded
        } else {
            DisclosureState::Collapsed
        }
    }
    pub(crate) fn tool_targeted(&self, call: impl Into<DisclosureId>) -> bool {
        self.input.target.as_ref() == Some(&call.into())
    }
    fn clear_output_selection(&self, cx: &mut App) {
        self.rich
            .clear_output_selection(&self.input.presentation.namespace, cx)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_following_tail(&self) -> bool {
        self.scroll.is_following_tail()
    }

    /// Whether the row after the last (`TranscriptTail`) stood in the
    /// view as the list was last laid out.
    pub fn tail_in_view(&self) -> bool {
        let rows = self.rows.rows();
        rows.len()
            .checked_sub(1)
            .is_some_and(|at| rows[at].kind() == RowKind::Tail && self.row_in_view(at))
    }

    /// Whether the row at `index` stood in the view as the list was last
    /// laid out.
    fn row_in_view(&self, index: usize) -> bool {
        let list = self.scroll.list_state();
        list.bounds_for_item(index).is_some_and(|row| row.intersects(&list.viewport_bounds()))
    }

    /// The next prompt to arrive scrolls to the top of the view, leaving
    /// the room below it for its answer (Claude's, on a send). The next
    /// content change settles it: a send adds its prompt at once.
    pub fn scroll_to_new_prompt(&mut self, cx: &mut Context<Self>) {
        self.jump_to_new_prompt = true;
        self.scroll_end_wanted = None;
        self.drop_goal();
        if self.input.presentation.below.is_some() {
            self.look_at(Look::End, cx);
        }
        cx.notify();
    }

    /// The sent prompt's turn has started work (a call, a group, its
    /// reasoning): the prompt lets go and the transcript follows the tail,
    /// at once, as T3's does. A prose-only answer keeps the prompt at the
    /// top. Rows that outgrew the room let it go too, where they stand.
    fn release_send_anchor(&mut self, cx: &mut Context<Self>) {
        let Some(anchor) = &self.send_anchor else {
            return;
        };
        if !self.scroll.easing() && self.runway.get() == Runway::default() {
            self.send_anchor = None;
            return;
        }
        let rows = self.rows.rows();
        let Some(at) = self.rows.position(anchor) else {
            self.send_anchor = None;
            return;
        };
        // The running turn's trailing work folds into the live row.
        let worked = rows[at + 1..].iter().any(|row| match row.kind() {
            RowKind::Activity | RowKind::Group | RowKind::Agents | RowKind::Reasoning => true,
            RowKind::LiveTail => !row.blocks().is_empty(),
            _ => false,
        });
        if worked {
            self.navigate(Navigate::Tail { eased: false }, cx);
        }
    }

    /// Stop what moved the viewport on its own: an ease on its way, the
    /// sent prompt's hold, a prompt jump still sizing its room. The room
    /// already under the rows stays, used up as they arrive.
    fn revoke_automatic_movement(&mut self) {
        self.cited = None;
        self.drop_goal();
        self.scroll.cancel_ease();
        self.scroll.release_reading_place();
        self.drop_pending_reveal();
        self.send_anchor = None;
        self.jump_to_new_prompt = false;
        let runway = self.runway.get();
        self.runway.set(Runway {
            jump: None,
            ..runway
        });
    }

    /// The scrollbar writes the list's offset itself: when the reader used it
    /// (a thumb grab or move, a track click) the transcript lets go of the
    /// scroll as it does for a wheel, whether or not an ease is running.
    fn reader_took_scrollbar(&mut self, cx: &mut Context<Self>) {
        if self.scroll.take_scrollbar_gesture() {
            self.navigate(Navigate::Reader, cx);
        }
    }

    /// The one operation that positions the viewport.
    fn navigate(&mut self, to: Navigate, cx: &mut Context<Self>) {
        self.revoke_automatic_movement();
        let reduced = ferrite_ui::motion::reduced_motion(cx);
        match to {
            Navigate::Reader => return,
            Navigate::Hold => self.scroll.list_state().pause_following_tail(),
            Navigate::Page { down } => {
                self.runway.set(Runway::default());
                self.scroll.scroll_page(down, px(self.grid().line));
            }
            Navigate::Top => {
                self.runway.set(Runway::default());
                self.scroll.scroll_to(0, px(0.));
            }
            Navigate::Tail { eased } => {
                self.scroll_end_wanted = None;
                self.runway.set(Runway::default());
                if eased && !reduced {
                    self.scroll.ease_to(EaseTarget::End);
                } else {
                    self.scroll.scroll_to_bottom();
                }
            }
            Navigate::TurnPrompt { turn, offset } => {
                let Some((index, row)) = self
                    .rows
                    .rows()
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.kind() == RowKind::Prompt)
                    .nth(turn)
                else {
                    return;
                };
                let into = row.gap() + offset;
                // A prompt brought to the very top gets the room to get
                // there (the room is sized once the list has laid the rows
                // out); any other offset is clamped at the end, as a
                // browser clamps a scroll past it.
                if offset == 0.0 {
                    self.runway.set(Runway {
                        jump: Some(into),
                        index,
                        ..self.runway.get()
                    });
                } else {
                    self.runway.set(Runway::default());
                }
                self.scroll.scroll_to(index, px(into));
            }
            Navigate::Cite { row } => {
                self.runway.set(Runway::default());
                self.scroll.list_state().pause_following_tail();
                self.scroll.reveal_top(row);
            }
            Navigate::Reveal { row } => {
                self.runway.set(Runway::default());
                // Keep the hit where it is: a tail follow must not take the
                // viewport back when later content arrives.
                self.scroll.list_state().pause_following_tail();
                if !self.scroll.item_is_visible(row) {
                    self.scroll.scroll_to(row, px(0.));
                }
            }
            Navigate::Settle { at } => self.scroll.settle_at_reading_line(at, &self.rows),
            Navigate::Prompt { eased } => {
                let Some((index, row)) = self
                    .rows
                    .rows()
                    .iter()
                    .enumerate()
                    .rfind(|(_, row)| matches!(row.kind(), RowKind::Prompt | RowKind::Unread))
                else {
                    return;
                };
                // `S6` of room over the bubble: its own gap's, or the foot
                // of the answer above it when it stands flush.
                let into = row.gap() - theme::S6;
                self.send_anchor = Some(row.id().clone());
                self.runway.set(Runway {
                    jump: Some(into),
                    index,
                    ..self.runway.get()
                });
                if eased && !reduced {
                    self.scroll.ease_to(EaseTarget::Row {
                        id: row.id().clone(),
                        offset: px(into),
                    });
                } else {
                    self.scroll.scroll_to(index, px(into));
                }
            }
        }
        cx.notify();
    }

    pub fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.go(Goal::End { eased: false }, cx);
    }

    fn toggle_disclosure(&mut self, id: DisclosureId, cx: &mut Context<Self>) {
        self.navigate(Navigate::Hold, cx);
        cx.emit(TranscriptEvent::ToggleDisclosure(id));
    }

    /// PageUp and PageDown (a page, a line of the last kept in view), Home
    /// and End (the first row there is, the live tail).
    pub fn page(&mut self, page: Page, cx: &mut Context<Self>) {
        match page {
            Page::Up => self.navigate(Navigate::Page { down: false }, cx),
            Page::Down => self.navigate(Navigate::Page { down: true }, cx),
            Page::Top => self.go(Goal::Start, cx),
            Page::Bottom => self.go(Goal::End { eased: false }, cx),
        }
    }

    /// Scroll to `target` (a scene's Solo views): the top, or a turn's prompt.
    pub fn scroll_to(&mut self, target: ScrollTarget, cx: &mut Context<Self>) {
        self.navigate(
            match target {
                ScrollTarget::Top => Navigate::Top,
                ScrollTarget::TurnPrompt { turn, offset } => Navigate::TurnPrompt { turn, offset },
            },
            cx,
        );
    }

    /// The prompt the operator is reading: the last prompt in the window.
    /// What `copy prompt` and `resend prompt` act on.
    pub fn reading_prompt(&self) -> Option<String> {
        self.rows
            .blocks()
            .rev()
            .find_map(|block| match &block.body {
                Body::Prompt(line) if block.wake.is_none() => Some(line.clone()),
                _ => None,
            })
    }

    /// The hover key the newest answer's actions blend under: a headless
    /// driver rests the pointer on it.
    #[cfg(feature = "visual-reference")]
    pub fn newest_answer_hover(&self) -> Option<SharedString> {
        let row = self
            .rows
            .rows()
            .iter()
            .rev()
            .find(|row| row.kind() == RowKind::Answer { narration: false })?;
        Some(actions::actions_key(&self.answer_id(actions::answer_first(row.blocks()))))
    }

    /// An answer row's id, by its first block.
    fn answer_id(&self, first: BlockId) -> SharedString {
        SharedString::from(format!(
            "answer-{}-{first:?}",
            self.input.presentation.namespace
        ))
    }

    /// Send a next step's words as the next prompt, once: nothing when
    /// the box is spent already (a step of it was pressed, or the Thread
    /// went past it), so a repeat press sends nothing.
    fn press_step(&mut self, call: &str, words: String, cx: &mut Context<Self>) {
        let offered = self.offered_steps().is_some_and(|steps| steps.call == call);
        if offered && self.used_steps.insert(call.to_owned()) {
            self.reproject(cx);
            cx.emit(TranscriptEvent::Send(words));
            cx.notify();
        }
    }

    /// The keys' press of the offered box's first step, as a click on it.
    pub fn press_first_step(&mut self, cx: &mut Context<Self>) {
        let Some(steps) = self.offered_steps() else {
            return;
        };
        let (call, words) = (steps.call.clone(), steps.next[0].clone());
        self.press_step(&call, words, cx);
    }

    /// The next steps on offer: only theirs draw a row.
    fn offered_steps(&self) -> Option<&ferrite_core::next_steps::NextSteps> {
        let row = self.rows.rows().iter().rfind(|row| row.kind() == RowKind::NextSteps)?;
        match &row.blocks().first()?.body {
            Body::NextSteps(steps) => Some(steps),
            _ => None,
        }
    }

    /// The transcript's grid: the reading size on its line.
    fn grid(&self) -> Grid {
        Grid::of(self.input.presentation.reading_size)
    }

    /// The rows' shape under `input`: the input's, with what the view holds of
    /// its own: a folding turn's fold held open, the next-steps boxes a step
    /// was pressed on spent.
    fn shape_of(&self, input: &TranscriptInput) -> RowShape {
        let mut shape = input.shape();
        if let (Some(fold), Open::These(open)) = (&self.fold_away, &mut shape.open) {
            open.insert(DisclosureId::Turn(fold.prompt));
        }
        shape.held_open = self.held_open.clone();
        shape.withheld = self.withheld.clone();
        shape.spent = self.used_steps.clone();
        shape
    }

    /// A visual's page changed height: the list re-measures its row (off
    /// screen too, so it never changes height under the reader).
    fn visual_height_changed(&mut self, id: &str, cx: &mut Context<Self>) {
        let index = self.rows.rows().iter().position(|row| {
            row.blocks()
                .first()
                .and_then(crate::visual::visual_of)
                .is_some_and(|visual| visual.id == id)
        });
        if let Some(index) = index {
            self.scroll.list_state().remeasure_items(index..index + 1);
            cx.notify();
        }
    }

    /// Where `call`'s disclosure control was last laid out.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn disclosure_bounds(
        &self,
        call: &DisclosureId,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.disclosure_bounds.borrow().get(call).copied()
    }

    /// Every disclosure the rows draw, in order: the keyboard's stops. A
    /// turn's fold, a call with details, a long thought, a group — and,
    /// while a group is open, its calls; while shut, the call it shows
    /// working.
    pub fn disclosures(&self) -> Vec<DisclosureId> {
        let mut stops = Vec::new();
        let call = |stops: &mut Vec<DisclosureId>, block: &ferrite_core::transcript::Block| {
            match &block.body {
                Body::Tool(tool) => {
                    // An agent's row has no details: it is a stop while it
                    // opens its agent (↵), which the keyboard can stop too.
                    let stop = if self.input.presentation.agents.draws(tool) {
                        self.input
                            .presentation
                            .agents
                            .get(&tool.call)
                            .is_some_and(pane::AgentFace::opens)
                    } else {
                        pane::tools::tool_has_details(tool)
                    };
                    if stop {
                        stops.push(DisclosureId::Tool(tool.call.clone()));
                    }
                }
                Body::Thinking(text) if !text.trim().is_empty() => {
                    stops.push(DisclosureId::Reasoning(block.id));
                }
                _ => {}
            }
        };
        for row in self.rows.rows() {
            match row.kind() {
                // A fold opens and shuts from the keys too (↵, Space).
                RowKind::TurnFold => {
                    if let Some(fold) = row.fold() {
                        stops.push(DisclosureId::Turn(fold.prompt));
                    }
                }
                RowKind::Group | RowKind::Agents => {
                    let Some(id) = DisclosureId::of_group(row.blocks()) else {
                        continue;
                    };
                    stops.push(id);
                    if self.group_expanded(row) {
                        for block in row.blocks() {
                            call(&mut stops, block);
                        }
                    } else {
                        for block in pane::group_live(row.blocks(), &self.input.presentation.agents) {
                            call(&mut stops, block);
                        }
                    }
                }
                RowKind::Activity | RowKind::Reasoning => {
                    if let Some(block) = row.blocks().first() {
                        call(&mut stops, block);
                    }
                }
                RowKind::Wake => {
                    if let Some(block) = row.blocks().first() {
                        stops.push(DisclosureId::Prompt(block.id));
                    }
                }
                _ => {}
            }
        }
        stops
    }

}

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reader_took_scrollbar(cx);
        // The working row's spinner and shimmer are loops: the overlay
        // draws them, so their steps rebuild nothing of this transcript.
        ferrite_ui::loops_overlay::begin(window, cx.entity_id());
        self.row_views
            .retain(|_, view| window.drew_view(view.entity_id()));
        // The answers' file links are this transcript's path targets.
        self.rich
            .set_path_scope(self.input.presentation.namespace.clone());
        self.settle_found(window, cx);
        self.settle_cited(window, cx);
        self.settle_fold_away(cx);
        if self.fading(cx) {
            window.request_animation_frame();
        }
        let rows = self.rows.clone();
        let view = cx.entity();
        if self.scroll.is_following_tail() {
            self.scroll.scroll_to_bottom();
        }
        let grid = self.grid();
        let solo = self.input.presentation.solo;
        let list = list(
            self.scroll.list_state().clone(),
            move |index, _, cx| {
                let Some(row) = rows.get(index) else {
                    return div().into_any_element();
                };
                view.update(cx, |view, cx| view.row_view(row, cx))
                    .into_element()
                    .cached_at_content_size()
                    .into_any_element()
            },
        )
        // The bottom padding is the list's own: it counts in the scroll
        // extent and the tail follow. A prompt jump's room rides it.
        .pb(px(
            theme::body_pad_b(self.input.presentation.solo) + self.runway.get().room
        ))
        .size_full()
        .min_h_0();
        let scroll = self.scroll.clone();
        let gaps = self.rows.clone();
        let heights = self.heights.clone();
        let weak = cx.entity().downgrade();
        let runway = self.runway.clone();
        let shelf = self.visuals.clone();
        let list_w = self.list_w.clone();
        let list_h = self.list_h.clone();
        let groups_open = !self.group_lists.borrow().is_empty();
        let withholds = !self.withheld.is_empty();
        let (goes_nowhere, looked) = (self.goal.is_none(), self.looked.clone());
        let reading = self.input.presentation.reading_size;
        let pad_b = theme::body_pad_b(solo);
        let list = div()
            .on_children_prepainted(move |_, window, cx| {
                let Settled { anchored, ease } =
                    scroll.settle_layout(cx.background_executor().now(), &gaps);
                // Lay this transcript (and the Pane around it) out once more
                // with what this layout settled.
                let mut again = anchored;
                // A programmatic scroll on its way moves one frame more (the
                // render asked for the frame: `fading`); landed, the list lays
                // out once more at its target. A scrollbar drag took it: the
                // room stays, the prompt is no longer held.
                match ease {
                    EaseStep::Idle | EaseStep::Moving => {}
                    EaseStep::Landed => again = true,
                    EaseStep::Cancelled => {
                        let weak = weak.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.navigate(Navigate::Reader, cx);
                                cx.notify();
                            });
                        });
                    }
                }
                // A prompt jump's room: enough under the last row for the
                // prompt to reach the top, used up as rows arrive under it.
                // The list was laid out with the room as it was: a room this
                // layout changed is laid out once more.
                {
                    let state = scroll.list_state();
                    let mut now = runway.get();
                    // The rows' height from `from` down, when the list laid
                    // them all out (a row past the viewport means there is
                    // height enough already).
                    let below = |from: usize| -> Option<f32> {
                        let mut total = 0.0;
                        for index in from..gaps.len() {
                            total += f32::from(state.bounds_for_item(index)?.size.height);
                        }
                        Some(total)
                    };
                    // Rows just swapped in stand unmeasured until the list is
                    // laid out at the prompt: the jump waits for that.
                    let unmeasured = now.jump.is_some() && state.bounds_for_item(now.index).is_none();
                    if let Some(into) = now.jump.filter(|_| !unmeasured) {
                        let measured = below(now.index);
                        let view_h = f32::from(state.viewport_bounds().size.height);
                        let room =
                            measured.map_or(0.0, |below| (into + view_h - below - pad_b).max(0.0));
                        let settled = (room - now.room).abs() < 0.5;
                        now = Runway {
                            jump: (!settled).then_some(into),
                            index: now.index,
                            room,
                            below: measured.unwrap_or(now.below),
                        };
                        runway.set(now);
                        if !settled {
                            // An ease on its way owns the offset; the room
                            // is still sized under it.
                            if !scroll.easing() {
                                scroll.scroll_to(now.index, px(into));
                            }
                            again = true;
                        }
                    } else if !unmeasured && now.room > 0.0 {
                        let used = match below(now.index) {
                            Some(grown) if grown > now.below + 0.5 => Runway {
                                room: (now.room - (grown - now.below)).max(0.0),
                                below: grown,
                                ..now
                            },
                            Some(_) => now,
                            // The rows under it outgrew the viewport.
                            None => Runway::default(),
                        };
                        if used != now {
                            runway.set(used);
                            again = true;
                        }
                    }
                }
                // What the list measured: how far a visual off screen lies.
                {
                    let state = scroll.list_state();
                    let mut heights = heights.borrow_mut();
                    let start = state.logical_scroll_top().item_ix;
                    for index in start..gaps.len() {
                        let Some(bounds) = state.bounds_for_item(index) else {
                            break;
                        };
                        if let Some(row) = gaps.get(index) {
                            heights.insert(row.id().clone(), f32::from(bounds.size.height));
                        }
                    }
                    if heights.len() > 2 * gaps.len() + 64 {
                        let live: HashSet<_> = gaps.rows().iter().map(|row| row.id()).collect();
                        heights.retain(|id, _| live.contains(id));
                    }
                }
                // The visuals near the screen stay live (or open before
                // they scroll in); the far ones may go. After the event: a
                // view's open can wake the engine synchronously.
                if !gaps.visual_rows().is_empty() {
                    let shelf = shelf.clone();
                    let state = scroll.list_state().clone();
                    let measured = heights.clone();
                    let rows = gaps.clone();
                    window.defer(cx, move |window, cx| {
                        let measured = measured.borrow();
                        let height_of = |index: usize| {
                            rows.get(index)
                                .and_then(|row| measured.get(row.id()).copied())
                        };
                        let visuals: Vec<(usize, &crate::visual::Visual)> = rows
                            .visual_rows()
                            .iter()
                            .filter_map(|&index| {
                                let block = rows.get(index)?.blocks().first()?;
                                crate::visual::visual_of(block).map(|visual| (index, visual))
                            })
                            .collect();
                        shelf.reach(&state, &visuals, &height_of, reading, theme::S6, window, cx);
                    });
                }
                let height = f32::from(scroll.list_state().viewport_bounds().size.height);
                // An open group's list is capped by it: draw again.
                again |= list_h.replace(height) != height && groups_open;
                let width = scroll.list_state().viewport_bounds().size.width;
                if (f32::from(width) - list_w.get()).abs() >= 0.5 {
                    // A visual row lays its page out from it: draw again.
                    let had_visuals = !gaps.visual_rows().is_empty();
                    list_w.set(f32::from(width));
                    again |= had_visuals;
                }
                let look = scroll.look(&gaps);
                if goes_nowhere && look.is_some() && look != looked {
                    let weak = weak.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |view, cx| view.say_look(cx));
                    });
                }
                if withholds {
                    let weak = weak.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |view, cx| view.draw_withheld(cx));
                    });
                }
                if again {
                    let weak = weak.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                }
            })
            .id(SharedString::from(format!(
                "transcript-{}",
                self.input.presentation.namespace
            )))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .w_full()
            .min_h_0()
            // One grid for the whole transcript: Geist at
            // the reading size on its 1.5x line, every row inheriting it;
            // a row laid out on cells sets Geist Mono (`pane::on_cells`).
            .font_family(theme::FONT_UI)
            .text_size(px(grid.size))
            .line_height(px(grid.line))
            .text_color(gpui::rgb(theme::TEXT))
            .hover_text()
            .track_focus(&self.transcript_focus)
            .capture_any_mouse_down(cx.listener(Self::pressed))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::released))
            // A scroll fades the Cite button out, and stops a programmatic
            // scroll where it stands.
            .on_scroll_wheel(cx.listener(|view, _, _, cx| {
                view.navigate(Navigate::Reader, cx);
                view.scrolled(cx)
            }))
            .child(list)
            .child(
                div()
                    .id("transcript-controls-end")
                    .track_focus(&self.controls_end),
            )
            .on_mouse_down_out(cx.listener(Self::pressed_elsewhere))
            .text_selection_scope(self.selection_scope());
        let latest = self.scroll_to_end_pill(cx);
        let reply = self.reply_float(window, cx);
        let message_menu = self.message_menu_float(cx);
        let find_bar = self.find_bar(cx);
        div()
            .relative()
            .flex()
            .flex_col()
            .min_w_0()
            .size_full()
            .min_h_0()
            .font_family(theme::FONT_UI)
            .text_size(px(grid.size))
            .line_height(px(grid.line))
            .child(list)
            // The thin overlay bar (Claude's): it shows under the pointer
            // and while the list moves, and drags the list.
            .child(
                ferrite_ui::components::scrollbar_layer()
                    .debug_selector(|| "transcript-scrollbar".into())
                    .child(ferrite_ui::components::scrollbar_bar(
                        SharedString::from(format!(
                            "transcript-scrollbar-{}",
                            self.input.presentation.namespace
                        )),
                        self.scroll.list_state(),
                    )),
            )
            .children(latest)
            .children(reply)
            .children(message_menu)
            .children(find_bar)
            .on_action(cx.listener(|view, _: &crate::find::Next, _, cx| view.find_step(true, cx)))
            .on_action(
                cx.listener(|view, _: &crate::find::Previous, _, cx| view.find_step(false, cx)),
            )
            .on_action(cx.listener(|view, _: &crate::find::Close, _, cx| view.close_find(cx)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{BlockId, RowId, RowKind};
    use std::time::Duration;

    #[gpui::test]
    fn an_unchanged_presentation_does_not_build_a_body(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let view = cx.new(|cx| {
            super::TranscriptView::empty(
                ferrite_core::ThreadId::new(1),
                "lazy-transcript".into(),
                crate::preview::Preview::new(cx),
                crate::rich::TextCache::default(),
                cx,
            )
        });
        view.update(cx, |view, cx| {
            let presentation = view.input.presentation.clone();
            assert!(!view.reconcile(
                presentation,
                || panic!("unchanged presentation cloned its body"),
                crate::select::TranscriptText::default(),
                cx,
            ));
        });
    }

    #[gpui::test]
    fn an_equal_length_skill_catalogue_change_redraws_the_sent_prompt(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            super::TranscriptView::empty(
                ferrite_core::ThreadId::new(1),
                "catalogue-transcript".into(),
                crate::preview::Preview::new(cx),
                crate::rich::TextCache::default(),
                cx,
            )
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("/before /after".into()));
        for (name, present, absent) in [
            ("before", "prompt-skill-before", "prompt-skill-after"),
            ("after", "prompt-skill-after", "prompt-skill-before"),
        ] {
            let commands = vec![ferrite_core::SessionCommand {
                name: name.into(),
                description: format!("Use {name}"),
                path: None,
                source: None,
            }];
            view.update(cx, |view, cx| {
                let presentation = super::TranscriptPresentation {
                    content_revision: (1, 0, 0),
                    skills: std::borrow::Cow::Borrowed(&commands),
                    ..view.input.presentation.clone()
                };
                let body = super::TranscriptBody {
                    pages: vec![transcript.blocks().into()],
                    preview: view.input.preview.clone(),
                    expanded: Default::default(),
                    target: None,
                };
                assert!(view.reconcile(
                    presentation,
                    || body,
                    crate::select::TranscriptText::default(),
                    cx,
                ));
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds(present).is_some(),
                "the named skill is linked"
            );
            assert!(
                cx.debug_bounds(absent).is_none(),
                "the unlisted word is plain"
            );
        }
    }

    /// The pointer resting on a Delegate's divider raises Ferrite's tooltip
    /// for what a press does.
    #[gpui::test]
    fn the_parent_divider_shows_its_tooltip_at_rest(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        let mut mounted = None;
        // The kit's Root holds the tooltip layer.
        let (_root, cx) = cx.add_window_view(|window, cx: &mut gpui::Context<gpui::component::Root>| {
            gpui::component::init(cx);
            let view = cx.new(|cx| {
                super::TranscriptView::empty(
                    ferrite_core::ThreadId::new(1),
                    "parent-divider-transcript".into(),
                    crate::preview::Preview::new(cx),
                    crate::rich::TextCache::default(),
                    cx,
                )
            });
            mounted = Some(view.clone());
            gpui::component::Root::new(view, window, cx)
        });
        let view = mounted.expect("the transcript");
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Fix the tests".into()));
        view.update(cx, |view, cx| {
            let presentation = super::TranscriptPresentation {
                content_revision: (1, 0, 0),
                parent: Some(super::ParentLink {
                    title: "Ship it".into(),
                    machine: "mac".into(),
                    opens: true,
                }),
                ..view.input.presentation.clone()
            };
            let body = super::TranscriptBody {
                pages: vec![transcript.blocks().into()],
                preview: view.input.preview.clone(),
                expanded: Default::default(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
        cx.run_until_parked();
        let at = cx.debug_bounds("parent-divider-open").expect("the pill").center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_mouse_move(at + gpui::point(gpui::px(1.), gpui::px(0.)), None, gpui::Modifiers::none());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tooltip").is_some(), "its tooltip, at rest");
    }

    use ferrite_core::transcript::{Input, Transcript};
    use ferrite_core::SessionEvent;

    /// A transcript in a window, showing nothing yet.
    pub(super) fn linking_view<'a>(
        namespace: &'static str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (gpui::Entity<super::TranscriptView>, &'a mut gpui::VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            super::TranscriptView::empty(
                ferrite_core::ThreadId::new(1),
                namespace.into(),
                crate::preview::Preview::new(cx),
                crate::rich::TextCache::default(),
                cx,
            )
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
        (view, cx)
    }

    /// Show `transcript` as content revision `revision`, in `workspace`, and
    /// draw it.
    fn show(
        view: &gpui::Entity<super::TranscriptView>,
        transcript: &Transcript,
        revision: u64,
        workspace: Option<std::path::PathBuf>,
        cx: &mut gpui::VisualTestContext,
    ) {
        view.update(cx, |view, cx| {
            let presentation = super::TranscriptPresentation {
                content_revision: (revision, 0, 0),
                workspace,
                ..view.input.presentation.clone()
            };
            let body = super::TranscriptBody {
                pages: vec![transcript.blocks().into()],
                preview: view.input.preview.clone(),
                expanded: Default::default(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
        cx.run_until_parked();
    }

    /// Each answer's Markdown as its row draws it and copy reads it: its
    /// path targets are links.
    fn answers(
        view: &gpui::Entity<super::TranscriptView>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<String> {
        view.read_with(cx, |view, _| {
            view.texts
                .rows()
                .iter()
                .flat_map(|row| &row.texts)
                .filter(|text| text.key.starts_with("markdown-"))
                .map(|text| text.source.to_string())
                .collect()
        })
    }

    pub(super) fn say(transcript: &mut Transcript, text: &str) {
        transcript.apply(Input::Event(SessionEvent::TextDelta { text: text.into() }));
    }

    pub(super) fn read(transcript: &mut Transcript, call: &str, path: &str) {
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: call.into(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": path }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: call.into(),
            output: "fn row() {}\n".into(),
            is_error: false,
            result: ferrite_core::ToolResult::Opaque,
        }));
    }

    /// `nav.rs` linked to the `src/nav.rs` a call read.
    const NAV: &str = "[nav.rs](<src/nav.rs>)";

    /// Show `transcript` as content revision `revision` with its running
    /// turn's working tail, as the Pane does, and draw it.
    fn show_live(
        view: &gpui::Entity<super::TranscriptView>,
        transcript: &Transcript,
        revision: u64,
        cx: &mut gpui::VisualTestContext,
    ) {
        view.update(cx, |view, cx| {
            let presentation = super::TranscriptPresentation {
                content_revision: (revision, 0, 0),
                working: crate::pane::working_tail(crate::pane::WorkingFacts {
                    transcript,
                    thread: ferrite_core::ThreadId::new(1),
                    starting: None,
                    solo: true,
                    focused: true,
                    // Still marks: their loops would ask for every frame.
                    reduce_motion: true,
                }),
                ..view.input.presentation.clone()
            };
            let body = super::TranscriptBody {
                pages: vec![transcript.blocks().into()],
                preview: view.input.preview.clone(),
                expanded: Default::default(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
        cx.run_until_parked();
    }

    /// Deliver the frame the last draw asked for: whether it asked, besides
    /// the frame loops' lease.
    fn frame(cx: &mut gpui::VisualTestContext) -> bool {
        let asked = cx.update(|window, cx| {
            let loops = ferrite_ui::motion::testing::frame_leased(window, cx);
            window.simulate_next_frame(cx) > usize::from(loops)
        });
        cx.run_until_parked();
        asked
    }

    /// Deliver frames 16ms apart until the window asks for none.
    fn settle(cx: &mut gpui::VisualTestContext) {
        for _ in 0..64 {
            if !frame(cx) {
                return;
            }
            cx.executor().advance_clock(Duration::from_millis(16));
        }
        panic!("the window never stopped asking for frames");
    }

    /// A new Thread's first prompt pops in too: the transcript was empty,
    /// but the operator's send put it there.
    #[gpui::test]
    fn the_first_prompt_of_an_empty_transcript_arrives(cx: &mut gpui::TestAppContext) {
        ferrite_ui::motion::testing::drive();
        let (view, cx) = linking_view("first-prompt-transcript", cx);
        show(&view, &Transcript::default(), 1, None, cx);
        view.update(cx, |view, cx| view.scroll_to_new_prompt(cx));
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Fix the nav".into()));
        show(&view, &transcript, 2, None, cx);
        assert_eq!(view.read_with(cx, |view, _| view.arrivals()), 1, "the bubble pops");
    }

    /// A sent prompt the agent reads while it still eases up goes on to the
    /// top, and lets go for the turn's first work as any other does.
    #[gpui::test]
    fn a_prompt_read_on_its_way_up_is_still_followed(cx: &mut gpui::TestAppContext) {
        ferrite_ui::motion::testing::drive();
        let (view, cx) = linking_view("read-mid-ease", cx);
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("first".into()));
        for line in 0..80 {
            say(&mut transcript, &format!("Answer line {line}\n\n"));
        }
        let unread = |unread: Vec<super::Unread>, revision, transcript: &Transcript, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |view, cx| {
                let presentation = super::TranscriptPresentation {
                    content_revision: (revision, 0, 0),
                    unread,
                    ..view.input.presentation.clone()
                };
                let body = super::TranscriptBody {
                    pages: vec![transcript.blocks().into()],
                    preview: view.input.preview.clone(),
                    expanded: Default::default(),
                    target: None,
                };
                view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
            });
            cx.run_until_parked();
        };
        show(&view, &transcript, 1, None, cx);
        view.update(cx, |view, cx| view.scroll_to_new_prompt(cx));
        let sent = super::Unread {
            id: "sent".into(),
            text: "second".into(),
            steer: false,
            takes_back: false,
            sends_now: false,
            uploading: false,
        };
        unread(vec![sent], 2, &transcript, cx);
        frame(cx);
        cx.executor().advance_clock(Duration::from_millis(16));
        frame(cx);
        assert!(view.read_with(cx, |view, _| view.scroll.easing()), "the premise: on its way");

        transcript.apply(Input::Prompt("second".into()));
        unread(Vec::new(), 3, &transcript, cx);
        settle(cx);
        view.read_with(cx, |view, _| {
            assert!(view.send_anchored(), "still held");
            let area = view.scroll.bounds();
            let at = view.rows.rows().iter().rposition(|row| row.kind() == super::RowKind::Prompt).unwrap();
            let prompt = view.scroll.list_state().bounds_for_item(at).expect("drawn");
            assert!((prompt.top() - area.top()).abs() < area.size.height / 10., "{prompt:?} at the top of {area:?}");
        });
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta { text: "Let me see.".into() }));
        unread(Vec::new(), 4, &transcript, cx);
        assert!(view.read_with(cx, |view, _| view.is_following_tail()), "its work is followed");
    }

    /// The agent takes back something it said, which makes the history anew
    /// and draws every answer afresh, a long one some frames after its row.
    /// A reader who had scrolled up stays at what they were reading.
    #[gpui::test]
    fn a_reader_stays_put_when_the_history_is_made_anew(cx: &mut gpui::TestAppContext) {
        let (view, cx) = linking_view("reader-1", cx);
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(700.)));
        let mut transcript = Transcript::default();
        for answer in 0..3 {
            transcript.apply(Input::Prompt(format!("question {answer}")));
            for line in 0..100 {
                say(&mut transcript, &format!("Paragraph {line} about tides, harbours and ropes, which pads it out.\n\n"));
            }
        }
        show(&view, &transcript, 1, None, cx);
        settle(cx);
        let scroll = view.read_with(cx, |view, _| view.scroll.clone());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: scroll.bounds().center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(900.))),
            ..Default::default()
        });
        settle(cx);
        assert!(!scroll.is_following_tail(), "the premise: scrolled up");
        let reading = scroll.list_state().logical_scroll_top();

        view.update(cx, |view, cx| {
            let presentation = super::TranscriptPresentation {
                namespace: "reader-2".into(),
                ..view.input.presentation.clone()
            };
            let body = super::TranscriptBody {
                pages: vec![transcript.blocks().into()],
                preview: view.input.preview.clone(),
                expanded: Default::default(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
        settle(cx);
        assert!(!scroll.is_following_tail(), "not taken to the end");
        let now = scroll.list_state().logical_scroll_top();
        assert_eq!(now.item_ix, reading.item_ix);
        assert!((now.offset_in_item - reading.offset_in_item).abs() < gpui::px(1.), "{reading:?} -> {now:?}");
    }

    /// The reader scrolls up from the end by `by`.
    fn scroll_up(view: &gpui::Entity<super::TranscriptView>, by: f32, cx: &mut gpui::VisualTestContext) {
        let position = view.read_with(cx, |view, _| view.scroll.bounds().center());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(by))),
            ..Default::default()
        });
        settle(cx);
        assert!(!view.read_with(cx, |view, _| view.is_following_tail()), "the premise: scrolled up");
    }

    /// The newest answer's first and last Blocks, and where its row stands in
    /// the window.
    fn newest_answer(
        view: &gpui::Entity<super::TranscriptView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (BlockId, BlockId, gpui::Bounds<gpui::Pixels>) {
        view.read_with(cx, |view, _| {
            let rows = view.rows.rows();
            let at = rows.iter().rposition(|row| matches!(row.kind(), RowKind::Answer { .. })).expect("an answer");
            let blocks = rows[at].blocks();
            let bounds = view.scroll.list_state().bounds_for_item(at).expect("the answer is laid out");
            (blocks.first().unwrap().id, blocks.last().unwrap().id, bounds)
        })
    }

    /// The history is trimmed from its front, down into the answer being
    /// read, and then made anew: the answer has lost its first Block, and with
    /// it its name. The reader stays at what they were reading.
    #[gpui::test]
    fn a_reader_stays_put_when_the_answer_they_read_is_trimmed_and_made_anew(cx: &mut gpui::TestAppContext) {
        use ferrite_core::activity::{Activity, ActivityEvent, ActivityInput, ActivityLimits, ExecutionEvent};
        let mut activity = Activity::new(ActivityLimits { content_bytes_per_subject: 12_000, ..Default::default() });
        activity.apply(ActivityInput::connect(1));
        let at = std::time::Instant::now();
        activity.apply(ActivityInput::Main { input: Input::Prompt("Tides?".into()), at });
        let observe = |id: &str, event| ActivityInput::Observe {
            generation: 1,
            event: ActivityEvent::MainContent { id: Some(id.into()), event },
            at,
        };
        for line in 0..100 {
            let text = format!("Paragraph {line} about tides, harbours and ropes, which pads it out.\n\n");
            activity.apply(observe(&line.to_string(), ExecutionEvent::Text { text }));
        }
        let (view, cx) = linking_view("reader-1", cx);
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(700.)));
        show(&view, activity.view().main().transcript(), 1, None, cx);
        settle(cx);
        scroll_up(&view, 900., cx);
        let (first, last, before) = newest_answer(&view, cx);

        activity.apply(observe("aside", ExecutionEvent::Text { text: "w".repeat(6_000) }));
        activity.apply(observe("aside", ExecutionEvent::Retract { ids: vec!["aside".into()] }));
        view.update(cx, |view, cx| {
            let presentation = super::TranscriptPresentation {
                namespace: "reader-2".into(),
                ..view.input.presentation.clone()
            };
            let body = super::TranscriptBody {
                pages: vec![activity.view().main().transcript().blocks().into()],
                preview: view.input.preview.clone(),
                expanded: Default::default(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
        settle(cx);
        let (now_first, now_last, now) = newest_answer(&view, cx);
        assert!(now_first > first && now_last == last, "the premise: only its start was trimmed");
        assert!(now.size.height < before.size.height - gpui::px(100.), "the premise: {before:?} -> {now:?}");
        assert!((now.bottom() - before.bottom()).abs() < gpui::px(1.), "{before:?} -> {now:?}");
        assert!(!view.read_with(cx, |view, _| view.is_following_tail()), "not taken to the end");
    }

    /// A turn ends while the reader is part-way down the answer it wrote. Its
    /// work folds away above that answer, at once or over some frames, whole
    /// or around a failed call that stays, and what is read does not move.
    #[gpui::test]
    fn a_turns_end_leaves_a_reader_inside_its_answer_where_they_were(cx: &mut gpui::TestAppContext) {
        for (namespace, eased, fails) in [
            ("ended-at-once", false, false),
            ("ended-at-once-around-a-failure", false, true),
            ("ended-eased", true, false),
            ("ended-eased-around-a-failure", true, true),
        ] {
            if eased {
                ferrite_ui::motion::testing::drive();
            }
            let (view, cx) = linking_view(namespace, cx);
            cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(700.)));
            let mut transcript = Transcript::default();
            transcript.apply(Input::Prompt("Tides?".into()));
            for step in 0..4 {
                say(&mut transcript, &format!("Now step {step}.\n\n"));
                read(&mut transcript, &format!("read-{step}"), "src/nav.rs");
                if fails && step == 1 {
                    transcript.apply(Input::Event(SessionEvent::ToolStarted {
                        id: "fails".into(),
                        name: "Bash".into(),
                        input: serde_json::json!({ "command": "tide --now" }),
                    }));
                    transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                        id: "fails".into(),
                        output: "no such command".into(),
                        is_error: true,
                        result: ferrite_core::ToolResult::Opaque,
                    }));
                }
            }
            show_live(&view, &transcript, 1, cx);
            for line in 0..100 {
                say(&mut transcript, &format!("Paragraph {line} about tides, harbours and ropes, which pads it out.\n\n"));
            }
            show_live(&view, &transcript, 2, cx);
            settle(cx);
            scroll_up(&view, 900., cx);
            let (.., before) = newest_answer(&view, cx);

            finish(&mut transcript);
            show_live(&view, &transcript, 3, cx);
            assert_eq!(view.read_with(cx, |view, _| view.work_folding_away()), eased, "the premise");
            settle(cx);
            let folded = view.read_with(cx, |view, _| {
                !view.work_folding_away() && view.rows.rows().iter().any(|row| matches!(row.id(), RowId::TurnFold(_)))
            });
            assert!(folded, "{namespace}: its work is under its fold");
            let (.., now) = newest_answer(&view, cx);
            assert!((now.top() - before.top()).abs() < gpui::px(1.), "{namespace}: {before:?} -> {now:?}");
        }
    }

    /// A turn's end folds its work away: the call on screen stays, shutting
    /// under the new `Worked for` (which rises in) over `motion::FOLD_AWAY`;
    /// then its row goes and nothing asks for frames.
    #[gpui::test]
    fn a_turns_work_folds_away_at_its_end(cx: &mut gpui::TestAppContext) {
        ferrite_ui::motion::testing::drive();
        let (view, cx) = linking_view("fold-away-transcript", cx);
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Fix the nav".into()));
        // The call, then prose after it: the call stands as a row of its own.
        read(&mut transcript, "c1", "src/nav.rs");
        say(&mut transcript, "Fixed.");
        show_live(&view, &transcript, 1, cx);
        settle(cx);
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }));
        transcript.apply(Input::CompletionObservation {
            elapsed_ms: 2_000,
            completed_at: "2026-11-09T20:01:30+00:00".into(),
            input_tokens: None,
            output_tokens: None,
            account: None,
        });
        show_live(&view, &transcript, 2, cx);
        let folding = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.work_folding_away())
        };
        assert!(folding(cx), "the call shuts under the fold");
        assert!(cx.debug_bounds("turn-fold-shut").is_some(), "the fold stands shut");
        assert!(frame(cx), "and asks for its frames");
        cx.executor()
            .advance_clock(Duration::from_millis(ferrite_ui::theme::MOTION_FOLD_AWAY.ms));
        settle(cx);
        assert!(!folding(cx), "shut: the row has gone");
        assert!(!frame(cx), "landed: no more frames");
    }

    /// An answer drawn before any call named `src/nav.rs` links its
    /// `nav.rs` once one does, though the answer itself did not change.
    #[gpui::test]
    fn an_answer_links_a_path_a_later_call_names(cx: &mut gpui::TestAppContext) {
        let (view, cx) = linking_view("later-path-transcript", cx);
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Fix the nav".into()));
        say(&mut transcript, "Start in `nav.rs`.\n\n");
        show(&view, &transcript, 1, None, cx);
        assert!(!answers(&view, cx)[0].contains(NAV), "no call has named it yet");

        read(&mut transcript, "read-nav", "src/nav.rs");
        show(&view, &transcript, 2, None, cx);
        let answers = answers(&view, cx);
        assert!(answers[0].contains(NAV), "{answers:?}");
    }

    /// An answer naming a file of the checkout links it once the Thread
    /// stands in that checkout.
    #[gpui::test]
    fn an_answer_links_a_checkout_file_once_it_has_the_checkout(cx: &mut gpui::TestAppContext) {
        let checkout = std::env::temp_dir().join(format!("ferrite-linked-checkout-{}", std::process::id()));
        std::fs::create_dir_all(checkout.join("docs")).unwrap();
        std::fs::write(checkout.join("docs").join("guide.md"), "guide\n").unwrap();
        let (view, cx) = linking_view("checkout-links-transcript", cx);
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Read the guide".into()));
        say(&mut transcript, "See `docs/guide.md`.\n\n");
        show(&view, &transcript, 1, None, cx);
        assert!(!answers(&view, cx)[0].contains("](<"), "no checkout to find it in");

        show(&view, &transcript, 1, Some(checkout.clone()), cx);
        let guide = format!(
            "[docs/guide.md](<{}>)",
            checkout.join("docs").join("guide.md").display()
        );
        let answers = answers(&view, cx);
        let _ = std::fs::remove_dir_all(&checkout);
        assert!(answers[0].contains(&guide), "{answers:?}");
    }

    /// A word streamed into the newest answer links that answer again and
    /// no other, and every answer keeps its links.
    #[gpui::test]
    fn a_streamed_word_links_only_the_answer_it_grew(cx: &mut gpui::TestAppContext) {
        let (view, cx) = linking_view("streamed-links-transcript", cx);
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Walk the nav".into()));
        for step in 0..3 {
            say(&mut transcript, &format!("Step {step} is in `nav.rs`.\n\n"));
            read(&mut transcript, &format!("read-{step}"), "src/nav.rs");
        }
        say(&mut transcript, "The last step reads");
        show(&view, &transcript, 1, None, cx);

        let linked = crate::file_links::linked_count();
        say(&mut transcript, " `nav.rs` too");
        show(&view, &transcript, 2, None, cx);
        assert_eq!(
            crate::file_links::linked_count() - linked,
            1,
            "only the answer that grew"
        );
        let answers = answers(&view, cx);
        assert_eq!(answers.len(), 4, "{answers:?}");
        assert!(answers.iter().all(|answer| answer.contains(NAV)), "{answers:?}");
    }

    /// A streamed word draws the row it lands in; the rows beside it are
    /// replayed. What a row draws besides itself still reaches them all.
    #[gpui::test]
    fn a_streamed_word_draws_its_own_row_alone(cx: &mut gpui::TestAppContext) {
        let (view, cx) = linking_view("one-row-transcript", cx);
        let drawn = |cx: &mut gpui::VisualTestContext| {
            let drawn = cx.update(|_, cx| crate::rich::testing::rendered_identities_with_prefix("markdown-", cx));
            cx.update(|_, cx| crate::rich::testing::reset_renders(cx));
            drawn
        };
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Walk the nav".into()));
        for step in 0..3 {
            say(&mut transcript, &format!("Step {step}.\n\n"));
            read(&mut transcript, &format!("read-{step}"), "src/nav.rs");
        }
        say(&mut transcript, "The last");
        drawn(cx);
        show_live(&view, &transcript, 1, cx);
        assert_eq!(drawn(cx).len(), 4, "every answer, first drawn in place");
        say(&mut transcript, " step");
        show_live(&view, &transcript, 2, cx);
        assert_eq!(drawn(cx).len(), 4, "then drawn into its cache");
        let grew = view.read_with(cx, |view, _| {
            let rows = view.texts.rows();
            rows.iter().flat_map(|row| &row.texts).last().unwrap().key.clone()
        });
        let mut said = String::from("The last step");
        for revision in 3..6 {
            say(&mut transcript, " reads");
            said.push_str(" reads");
            show_live(&view, &transcript, revision, cx);
            assert_eq!(drawn(cx), [grew.clone()], "the answer that grew");
            let newest = cx.update(|window, _| window.debug_text("transcript-answer"));
            assert_eq!(newest.expect("an answer on screen").concat(), said);
        }

        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }));
        show_live(&view, &transcript, 6, cx);
        assert!(drawn(cx).len() > 1, "the turn's end reaches the other answers");
    }

    pub(super) fn finish(transcript: &mut Transcript) {
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }));
        transcript.apply(Input::CompletionObservation {
            elapsed_ms: 2_000,
            completed_at: "2026-11-09T20:01:30+00:00".into(),
            input_tokens: None,
            output_tokens: None,
            account: None,
        });
    }
}

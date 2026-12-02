//! One Pane: the visible cell for one Thread. Header, transcript, Composer.
//! Rendering only — everything it
//! shows is folded in core, and every key it answers to belongs to the
//! cockpit above it.
//!
//! A Pane is the window's plane (theme WP-C, SPEC §5.3): square, flush
//! with the chrome's hairlines, with no head (the nav's row names the
//! Thread); top to bottom the subagent strip, the transcript body (its
//! Decision is the transcript's tail), the Composer.

mod agents;
mod background_work;
pub(crate) mod block;
mod composer;
mod menus;
mod output;
pub(crate) mod prompt;
mod text;
pub(crate) mod tools;
mod turn_end;
mod usage;
mod working;
mod work_row;
mod wrap_up;
pub(crate) use agents::{is_agent, render_agent, render_agent_card, AgentCardCx, AgentRowCx};
pub use agents::{AgentClock, AgentFace, AgentFaces, AgentRun, Elsewhere};
pub use background_work::{
    background_work_line, inline_action, inline_button, now_line, present as present_background_work,
    BackgroundTask, NowLine, WorkKind,
};
pub use block::{code, Grid};
#[cfg(any(test, feature = "test-support"))]
pub use composer::model_label;
pub use composer::{
    attach_button, composer_footer, composer_row_limit, env_machine, env_strip, env_word,
    mode_chip, model_effort_chip, offers_import, ChipMark, ModelChip, permission_mode_label, queued_close, queued_count,
    primary_actions, queued_edit, queued_send_now, queued_sends_now, queued_takes_back, send_button,
    stop_button,
    toolbar_chip, ComposerControls, PrimaryActions,
};
use composer::{composer_region, env_face, ComposerStack};
pub use menus::{menu_item, menu_popover, menu_row, picker_row, MenuRow};
use output::{call_body, render_diff, running_tests, step_diff, step_diff_lines};
pub use output::{diff_number_cells, test_elbow, trail_diff_stat, DiffKind, DiffPaint, TestElbow};
pub use prompt::{prompt_text, PromptText};
pub(crate) use text::{collect_block_text, collect_group_text, group_live, group_tools, is_agent_card};
pub use turn_end::{failure_strip, strip_button};
pub use usage::{
    compact_count, context_meter_segments, context_segments, context_summary, context_usage, ctx_meter_ink,
    plan_usage_fraction, plan_usage_popover, plan_usage_ring, usage_ink,
};
pub(crate) use working::{turn_fold, FoldFace};
pub use working::{background_clock, background_link, working_tail, WorkingFacts, WorkingTail};
pub(crate) use wrap_up::render_wrap_up;
#[cfg(test)]
use {
    composer::{composer_fixed_height, composer_queue_height, placeholder, queued_preview},
    output::{changed_words, result_highlights},
    usage::{category_ink, reset_label},
    working::starting_line,
};

use ferrite_core::activity::{AgentStatus, Subject};
use ferrite_client::cockpit::ThreadView;
pub use ferrite_core::digest::{Turn, WallCard, WallLine};
use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::docview::{is_test_run, passed_count};
use ferrite_core::followup::{self, Followup};
use ferrite_core::progress::Phase;
use ferrite_core::pull_request::{Check, CheckState, PullRequest};
use ferrite_core::roster::{DraftId, PaneIdentity};
use ferrite_core::transcript::{
    Block, BlockId, Body, Diff, Span, Status, Style, Token, ToolBlock, ToolState, Transcript,
};
use ferrite_core::{Decision, ThreadId, ThreadKey};
use gpui::prelude::*;
use gpui::{
    deferred, div, px, relative, rgb, AnyElement, Context, Div, Entity, FocusHandle,
    HighlightStyle, SharedString, Stateful, Styled, StyledText,
};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::composer::Composer;
use crate::decision;
use crate::select::TextRuns;
use ferrite_ui::components;
use ferrite_ui::components::Tip as _;
use ferrite_ui::icons::{self, icon};
use ferrite_ui::pointer::{Pointer, PointerPressed};
// Every color and metric here is a Soft token (ferrite_ui::theme) — no literal
// survives in render code, which is #22's grep-able law.
use ferrite_ui::theme;
use ferrite_ui::theme::*;


/// One Pane's view state: what the window owns per Pane. Everything it
/// shows lives in core; this is the keyboard, the scrollback position, and
/// its cached strings.
pub struct PaneView {
    /// Which Pane of the roster this is: a live Thread, or a draft still
    /// choosing its provider and CWD (#29) — no Thread, no Session, nothing
    /// durable. The roster's own identity, so the two can never disagree.
    pub identity: PaneIdentity,
    /// The draft's choices, while it is one.
    draft: Option<DraftBinding>,
    /// The Thread's slug name — `thread-NN` until display names exist
    /// (sidebar-and-impl §4.2 #8) — or the draft's placeholder title.
    /// Built once, never formatted per frame.
    pub name: SharedString,
    pub composer: Entity<Composer>,
    pub preview: crate::preview::Preview,
    pub controls_focus: FocusHandle,
    pub selected: Subject,
    pub generation: u64,
    pub rich: crate::rich::TextCache,
    pub history_error: Option<String>,
    pub request_error: Option<(ferrite_core::activity::DecisionHandle, String)>,
    /// Retained, virtualized transcript entities keyed by Subject. The pane
    /// still owns chrome and cross-pane coordination; each Subject owns its
    /// expensive row tree, scroll position and native text cache.
    pub transcripts: HashMap<Subject, Entity<crate::transcript::TranscriptView>>,
    subject_views: HashMap<Subject, TranscriptViewport>,
    pub selection_scope: gpui::base::TextSelectionScopeId,
    pub transcript_focus: FocusHandle,
    /// A pending Decision takes the keyboard: y and n are answers, not text.
    pub decision_focus: FocusHandle,
    disclosure: ToolDisclosure,
    disclosure_revision: u64,
    /// Where this Pane's card and Composer were last laid out, so a card
    /// the Pane summons can hang off the Composer's edge or the head and
    /// stay inside the card (`card_corner`), whatever the pointer did.
    pub geometry: std::rc::Rc<std::cell::Cell<PaneGeometry>>,
    /// The Thread details card over the transcript (`details::card`).
    pub details: crate::details::DetailsCard,
}

/// A Pane's last laid-out card and Composer bounds, recorded in prepaint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneGeometry {
    pub card: Option<gpui::Bounds<gpui::Pixels>>,
    /// The Composer's box.
    pub composer: Option<gpui::Bounds<gpui::Pixels>>,
    /// The Composer's whole stack: what stands over its box (the band, the
    /// queue, the shelf), the box, and its footer. None while the Pane has
    /// no Composer (a subagent's transcript runs to its foot).
    pub stack: Option<gpui::Bounds<gpui::Pixels>>,
    /// What the operator answers at the transcript's foot, as last drawn.
    pub answers: Answers,
}

/// What the operator answers at a transcript's foot, as last drawn: a
/// Decision's cards, or a failed turn's Retry. Cleared as the row after
/// the transcript's last draws again (`cockpit::transcript_tail`), and
/// filled as what it holds is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Answers {
    /// The cards, or the Retry.
    pub cards: Option<gpui::Bounds<gpui::Pixels>>,
    /// Their buttons, Allow and Deny: what must stay in sight. None where
    /// the whole card is.
    pub buttons: Option<gpui::Bounds<gpui::Pixels>>,
}

impl Answers {
    /// `cards` joins what is answered.
    pub fn with_cards(self, cards: gpui::Bounds<gpui::Pixels>) -> Self {
        Self { cards: Some(self.cards.map_or(cards, |had| had.union(&cards))), ..self }
    }

    /// `buttons` join the buttons.
    pub fn with_buttons(self, buttons: gpui::Bounds<gpui::Pixels>) -> Self {
        Self { buttons: Some(self.buttons.map_or(buttons, |had| had.union(&buttons))), ..self }
    }
}

/// View ownership stays with a Subject even while its transcript is hidden.
struct TranscriptViewport {
    generation: u64,
    selection_scope: gpui::base::TextSelectionScopeId,
    disclosure: ToolDisclosure,
}

/// Disclosure identities preserve choices while content streams or Subjects
/// switch: a call's details (its output fold, its diffs), a long thought,
/// a group of calls, named by its first call, a settled turn's fold,
/// named by the prompt it stands under (a steer's segment by the steer's),
/// and the running turn's thinking at its tail, with no call to name it,
/// by its first thought (`rows::live_anchor`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DisclosureId {
    Tool(String),
    Reasoning(BlockId),
    Group(String),
    Turn(BlockId),
    Live(BlockId),
    /// A long prompt's clamp, opened (`pane::prompt_clamps`), or a wake's
    /// row, opened to its whole text.
    Prompt(BlockId),
}
impl From<&str> for DisclosureId {
    fn from(call: &str) -> Self {
        Self::Tool(call.to_owned())
    }
}
impl From<&DisclosureId> for DisclosureId {
    fn from(id: &DisclosureId) -> Self {
        id.clone()
    }
}
impl std::fmt::Display for DisclosureId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

struct ToolDisclosure {
    expanded: HashSet<DisclosureId>,
    target: Option<DisclosureId>,
    focus: FocusHandle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisclosureState {
    Collapsed,
    Expanded,
}

/// A draft Pane's presentation state around its headless choices.
pub struct DraftBinding {
    pub binding: ferrite_core::draft::DraftBinding,
    /// The band chip tab has parked on; None with the keyboard in the
    /// prompt line — the zero-keystroke default path.
    pub band_focus: Option<BandChip>,
    /// A failed bootstrap's words, shown where the band is. The Pane stays
    /// draft and the prompt stays in the Composer.
    pub error: Option<SharedString>,
}

/// The band's chips, in tab order: the model (its effort a submenu
/// there), the environment while there is more than one, the Project, the
/// Workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandChip {
    Provider,
    Environment,
    Project,
    Workspace,
}

impl BandChip {
    /// Where tab goes next: across the band, then back to the prompt. The
    /// environment chip is passed over while it is not shown.
    pub fn next(current: Option<BandChip>, environment: bool) -> Option<BandChip> {
        match current {
            None => Some(BandChip::Provider),
            Some(BandChip::Provider) if environment => Some(BandChip::Environment),
            Some(BandChip::Provider | BandChip::Environment) => Some(BandChip::Project),
            Some(BandChip::Project) => Some(BandChip::Workspace),
            Some(BandChip::Workspace) => None,
        }
    }
}

impl PaneView {
    pub fn new<T: 'static>(key: ThreadKey, cx: &mut Context<T>) -> Self {
        // The transcript and the Pane's names are its machine's own:
        // its key is what tells it apart from another machine's.
        let thread = key.thread();
        let preview = crate::preview::Preview::new(cx);
        let rich = crate::rich::TextCache::default();
        let transcript_preview = preview.clone();
        let transcript_rich = rich.clone();
        let transcript = cx.new(move |cx| {
            crate::transcript::TranscriptView::empty(
                thread,
                format!("{thread}-main-0").into(),
                transcript_preview.clone(),
                transcript_rich.clone(),
                cx,
            )
        });
        let transcript_focus = transcript.read(cx).transcript_focus();
        Self {
            identity: PaneIdentity::Thread(key),
            draft: None,
            name: SharedString::from(format!("thread-{thread:02}")),
            composer: cx.new(Composer::new),
            preview,
            controls_focus: cx.focus_handle(),
            selected: Subject::Main,
            generation: 0,
            rich,
            history_error: None,
            request_error: None,
            transcripts: HashMap::from([(Subject::Main, transcript)]),
            subject_views: HashMap::new(),
            selection_scope: gpui::base::TextSelectionScopeId::new(),
            transcript_focus,
            decision_focus: cx.focus_handle(),
            disclosure: ToolDisclosure {
                expanded: HashSet::new(),
                target: None,
                focus: cx.focus_handle(),
            },
            disclosure_revision: 0,
            geometry: std::rc::Rc::default(),
            details: crate::details::DetailsCard::new(cx),
        }
    }

    /// A draft Pane (#29): cmd-t's answer — a Composer and the pre-prompt
    /// band, and nothing else until the first send bootstraps a Thread.
    pub fn new_draft<T: 'static>(
        draft: DraftId,
        binding: DraftBinding,
        cx: &mut Context<T>,
    ) -> Self {
        let preview = crate::preview::Preview::new(cx);
        let rich = crate::rich::TextCache::default();
        let transcript_preview = preview.clone();
        let transcript_rich = rich.clone();
        let transcript = cx.new(move |cx| {
            crate::transcript::TranscriptView::empty(
                ThreadId::new(0),
                "0-main-0".into(),
                transcript_preview.clone(),
                transcript_rich.clone(),
                cx,
            )
        });
        let transcript_focus = transcript.read(cx).transcript_focus();
        Self {
            identity: PaneIdentity::Draft(draft),
            draft: Some(binding),
            name: SharedString::from(DRAFT_TITLE),
            composer: cx.new(Composer::new),
            preview,
            controls_focus: cx.focus_handle(),
            selected: Subject::Main,
            generation: 0,
            rich,
            history_error: None,
            request_error: None,
            transcripts: HashMap::from([(Subject::Main, transcript)]),
            subject_views: HashMap::new(),
            selection_scope: gpui::base::TextSelectionScopeId::new(),
            transcript_focus,
            decision_focus: cx.focus_handle(),
            disclosure: ToolDisclosure {
                expanded: HashSet::new(),
                target: None,
                focus: cx.focus_handle(),
            },
            disclosure_revision: 0,
            geometry: std::rc::Rc::default(),
            details: crate::details::DetailsCard::new(cx),
        }
    }

    /// The Thread this Pane shows, or None while it is still a draft.
    pub fn thread(&self) -> Option<ThreadKey> {
        self.identity.thread()
    }

    pub fn draft(&self) -> Option<&DraftBinding> {
        self.draft.as_ref()
    }

    pub fn draft_mut(&mut self) -> Option<&mut DraftBinding> {
        self.draft.as_mut()
    }

    /// The lock's visible half (#29): the first send made a Thread of this
    /// draft, and the band disappears with the Pane's next frame.
    pub fn adopt_thread(&mut self, thread: ThreadKey) {
        self.identity = PaneIdentity::Thread(thread);
        self.draft = None;
        self.name = SharedString::from(format!("thread-{:02}", thread.thread()));
    }

    pub fn is_main(&self) -> bool {
        self.selected == Subject::Main
    }

    pub fn text_namespace(&self) -> SharedString {
        let thread = self.thread().map_or(0, |key| key.thread().get());
        match &self.selected {
            Subject::Main => format!("{thread}-main-{}", self.generation).into(),
            Subject::Subagent(key) => {
                format!("{thread}-{}-{}", key.as_str(), self.generation).into()
            }
        }
    }

    pub fn transcript(&self) -> Option<Entity<crate::transcript::TranscriptView>> {
        self.transcripts.get(&self.selected).cloned()
    }

    /// Core evicted this Subject's rendered projection. Drop its heavy view;
    /// ordinary Subject switches retain their entity and scroll position.
    pub fn release_transcript(
        &mut self,
        subject: &Subject,
    ) -> Option<Entity<crate::transcript::TranscriptView>> {
        self.transcripts.remove(subject)
    }

    /// Each Subject keeps one retained transcript entity while hidden. The
    /// entity itself owns scroll/layout state; this map only preserves the
    /// identity across Subject switches and roster redraws.
    pub fn ensure_transcript<T: 'static>(
        &mut self,
        cx: &mut Context<T>,
    ) -> Option<Entity<crate::transcript::TranscriptView>> {
        let thread = self.thread()?.thread();
        let subject = self.selected.clone();
        let namespace = self.text_namespace();
        if !self.transcripts.contains_key(&subject) {
            let preview = self.preview.clone();
            let rich = self.rich.clone();
            let transcript = cx.new(|cx| {
                crate::transcript::TranscriptView::empty(thread, namespace, preview, rich, cx)
            });
            self.transcripts.insert(subject.clone(), transcript);
        }
        let transcript = self.transcripts.get(&subject).cloned();
        if let Some(transcript) = &transcript {
            self.transcript_focus = transcript.read(cx).transcript_focus();
        }
        transcript
    }

    pub fn select_subject<T: 'static>(
        &mut self,
        subject: Subject,
        generation: u64,
        cx: &mut Context<T>,
    ) {
        if self.selected == subject {
            if self.generation != generation {
                self.generation = generation;
            }
            return;
        }
        self.rich.clear_output_selection(&self.text_namespace(), cx);
        let mut next = self
            .subject_views
            .remove(&subject)
            .unwrap_or_else(|| TranscriptViewport {
                generation,
                selection_scope: gpui::base::TextSelectionScopeId::new(),
                disclosure: ToolDisclosure {
                    expanded: HashSet::new(),
                    target: None,
                    focus: cx.focus_handle(),
                },
            });
        if next.generation != generation {
            next.generation = generation;
        }
        std::mem::swap(&mut next.generation, &mut self.generation);
        std::mem::swap(&mut next.selection_scope, &mut self.selection_scope);
        std::mem::swap(&mut next.disclosure, &mut self.disclosure);
        self.subject_views
            .insert(std::mem::replace(&mut self.selected, subject), next);
        self.ensure_transcript(cx);
        self.history_error = None;
    }

    /// The provider said `from` is `to`: the Pane keeps one Subject of
    /// them. The transcript it let go, when both had one, so the caller can
    /// stop hearing it.
    pub fn redirect_subject(
        &mut self,
        from: &ferrite_core::activity::AgentKey,
        to: &ferrite_core::activity::AgentKey,
    ) -> Option<Entity<crate::transcript::TranscriptView>> {
        let thread = self.thread().map_or(0, |key| key.thread().get());
        self.rich.redirect_namespace(
            &format!("{thread}-{}-", from.as_str()),
            &format!("{thread}-{}-", to.as_str()),
        );
        let from = Subject::Subagent(from.clone());
        let to = Subject::Subagent(to.clone());
        if self.selected == from {
            self.selected = to.clone();
        }
        if let Some(old) = self.subject_views.remove(&from) {
            self.subject_views.entry(to.clone()).or_insert(old);
        }
        let old = self.transcripts.remove(&from)?;
        match self.transcripts.entry(to) {
            std::collections::hash_map::Entry::Occupied(_) => Some(old),
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(old);
                None
            }
        }
    }

    pub fn toggle_tool(&mut self, call: &DisclosureId) {
        if !self.disclosure.expanded.remove(call) {
            self.disclosure.expanded.insert(call.clone());
        }
        // Toggling never moves the keyboard target: Tab/Shift-Tab set it,
        // and a pointer click only opens or closes the row.
        self.disclosure_revision = self.disclosure_revision.wrapping_add(1);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn tool_state(&self, call: impl Into<DisclosureId>) -> DisclosureState {
        if self.disclosure.expanded.contains(&call.into()) {
            DisclosureState::Expanded
        } else {
            DisclosureState::Collapsed
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn tool_targeted(&self, call: impl Into<DisclosureId>) -> bool {
        self.disclosure.target.as_ref() == Some(&call.into())
    }

    pub fn has_tool_target(&self) -> bool {
        self.disclosure.target.is_some()
    }

    pub fn targeted_tool(&self) -> Option<&DisclosureId> {
        self.disclosure.target.as_ref()
    }

    pub fn tool_focus(&self) -> FocusHandle {
        self.disclosure.focus.clone()
    }

    pub fn cycle_tools(&mut self, calls: &[DisclosureId], reverse: bool) -> Option<&DisclosureId> {
        let next = if calls.is_empty() {
            None
        } else if reverse {
            match self
                .disclosure
                .target
                .as_ref()
                .and_then(|target| calls.iter().position(|call| call == target))
            {
                None => calls.last().cloned(),
                Some(0) => None,
                Some(at) => calls.get(at - 1).cloned(),
            }
        } else {
            match self
                .disclosure
                .target
                .as_ref()
                .and_then(|target| calls.iter().position(|call| call == target))
            {
                None => calls.first().cloned(),
                Some(at) if at + 1 == calls.len() => None,
                Some(at) => calls.get(at + 1).cloned(),
            }
        };
        if self.disclosure.target != next {
            self.disclosure.target = next;
            self.disclosure_revision = self.disclosure_revision.wrapping_add(1);
        }
        self.disclosure.target.as_ref()
    }

    pub fn prune_tools(&mut self, calls: &HashSet<DisclosureId>) {
        let expanded = self.disclosure.expanded.clone();
        let target = self.disclosure.target.clone();
        self.disclosure.expanded.retain(|call| calls.contains(call));
        if self
            .disclosure
            .target
            .as_ref()
            .is_some_and(|call| !calls.contains(call))
        {
            self.disclosure.target = None;
        }
        if self.disclosure.expanded != expanded || self.disclosure.target != target {
            self.disclosure_revision = self.disclosure_revision.wrapping_add(1);
        }
    }

    pub fn clear_tool_target(&mut self) {
        if self.disclosure.target.take().is_some() {
            self.disclosure_revision = self.disclosure_revision.wrapping_add(1);
        }
    }

    pub fn transcript_disclosure_snapshot(&self) -> (HashSet<DisclosureId>, Option<DisclosureId>) {
        // The retained renderer receives a snapshot; its display revision
        // changes for every state transition above.
        (
            self.disclosure.expanded.clone(),
            self.disclosure.target.clone(),
        )
    }

    pub fn disclosure_revision(&self) -> u64 {
        self.disclosure_revision
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn tool_expanded(&self, call: impl Into<DisclosureId>) -> bool {
        self.tool_state(call) == DisclosureState::Expanded
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn tool_bounds(
        &self,
        call: impl Into<DisclosureId>,
        cx: &gpui::App,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.transcript()?.read(cx).disclosure_bounds(&call.into())
    }
}

/// Everything one Pane draws, as the cockpit reads it for this frame.
/// What a frame knows about a Pane: the Thread's own facts through one
/// core handle — `None` for a Thread the cockpit could not open — beside
/// the four the window alone can answer.
pub struct PaneFacts<'a> {
    pub thread: ThreadView<'a>,
    /// Whether the Composer line is empty — what decides the idle
    /// placeholder, read where the cockpit has a `cx` to read it with.
    pub composer_empty: bool,
    pub focused: bool,
    /// This Thread finished and the operator has not seen it since (an
    /// unread Notice): its head's mark is the done check until they do.
    pub unread: bool,
    /// The operator asked the system for reduced motion (`cx.reduce_motion()`).
    pub reduce_motion: bool,
    /// The Composer's own focus handle holds focus in the active window.
    pub editing: bool,
    /// Native files are dragged over this Pane: the drop sheet covers it
    /// and the Composer, drawn above the sheet, wears the strong edge.
    pub drop_target: bool,
}

/// The click-wired elements only the cockpit can build — gpui listeners
/// are made with its own `Context` — and the Pane only places.
#[derive(Default)]
pub struct PaneWiring {
    /// The retained transcript. Its cached entity owns native text and
    /// row layout; the Pane only places the allocated viewport.
    pub transcript: Option<AnyElement>,
    pub attachments: Option<AnyElement>,
    /// The open `/` or `@` popover for this Pane's Composer, rows wired to
    /// their picks in the cockpit and hung above the input line here (#23).
    pub menu: Option<AnyElement>,
    pub activity_decisions: Option<AnyElement>,
    /// The Composer's controls, wired in the cockpit (SPEC §5.5).
    pub toolbar: Option<ComposerControls>,
    /// An empty Thread's hero (`Hero`): it stands centred over its body
    /// until the first prompt.
    pub start: Option<Hero>,
    /// The Thread details card, laid over the body's top right.
    pub details: Option<AnyElement>,
    pub details_lane_width: f32,
    /// What the Thread offers when its provider lost the conversation it
    /// saved (`resume_offer`), the first row of the Composer's stack.
    pub resume_offer: Option<AnyElement>,
}

/// The wall's state matrix (glance.md §4), selected from O(1) reads plus the
/// folded tests flag. Pure so the matrix is assertable without a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallState {
    Working,
    /// Working with a red test suite: the green dot, the failure in red words.
    Failing,
    /// A Decision waits: amber dot, amber edge, `needs you`.
    Decision,
    /// The Session closed under the Thread: red dot, red edge, its reason.
    Blocked,
    /// Turn complete: quiet history, active Composer and a muted `done` —
    /// green never means finished.
    Done,
    Idle,
    /// No transcript in memory at all — the cockpit could not open it.
    Parked,
}

pub fn transcript_status(status: AgentStatus, fresh: bool) -> Status {
    if !fresh {
        return Status::Idle;
    }
    match status {
        AgentStatus::Working => Status::Streaming,
        AgentStatus::Waiting => Status::Blocked,
        AgentStatus::Failed | AgentStatus::Shutdown | AgentStatus::NotFound => Status::Closed,
        _ => Status::Idle,
    }
}

/// glance.md's matrix, one row per state. Transcript owns the turn's meaning;
/// the Pane chooses its presentation alongside Decisions and test results.
pub fn wall_state(turn: Option<&Turn>, pending: bool, tests_failing: bool) -> WallState {
    let Some(turn) = turn else {
        return WallState::Parked;
    };
    let status = turn.status;
    if pending || status == Status::Blocked {
        return WallState::Decision;
    }
    match status {
        Status::Closed => WallState::Blocked,
        Status::Streaming if tests_failing => WallState::Failing,
        Status::Streaming => WallState::Working,
        _ if turn.completed() => WallState::Done,
        _ => WallState::Idle,
    }
}

/// Everything the `render_pane` slots read for one frame, gathered once by the
/// skeleton. **Foundation-owned:** only the integrator adds a field, so no
/// package edits this struct. The owned wiring pieces are `Option`s that the
/// slot named in their doc `take()`s.
pub(crate) struct PaneCtx<'a> {
    pub view: &'a PaneView,
    pub transcript: &'a Transcript,
    pub focused: bool,
    /// The Main Subject's pending Decision.
    pub decision: Option<&'a Decision>,
    /// Activity requests (or a question expander) exist for this Pane, so
    /// the plain Decision card steps aside.
    pub has_activity_decisions: bool,
    pub queued: &'a [ferrite_core::prompt_queue::QueueItem],
    pub composer_empty: bool,
    pub suggestion: Option<&'a str>,
    /// Native files hover this Pane (`PaneFacts::drop_target`).
    pub drop_target: bool,
    // ---- owned wiring
    /// `composer_slot`.
    pub attachments: Option<AnyElement>,
    pub menu: Option<AnyElement>,
    /// `dock_slot`: activity requests that were not docked in the body.
    pub activity_decisions: Option<AnyElement>,
    /// `composer_slot`: the Solo box's controls.
    pub toolbar: Option<ComposerControls>,
    /// `PaneWiring::resume_offer`, for `composer_slot`.
    pub resume_offer: Option<AnyElement>,
}

pub fn render_pane(
    view: &PaneView,
    facts: PaneFacts<'_>,
    wiring: PaneWiring,
) -> impl IntoElement {
    let PaneFacts {
        thread,
        composer_empty,
        focused,
        drop_target,
        ..
    } = facts;
    let PaneWiring {
        transcript: retained_transcript,
        attachments,
        menu,
        activity_decisions,
        toolbar,
        start,
        details,
        details_lane_width,
        resume_offer,
    } = wiring;
    let has_activity_decisions = activity_decisions.is_some();
    // The Decision is the transcript's tail now (`decision_tail`): no card
    // is laid over the body or docked above the Composer at this level.
    let _ = activity_decisions;
    let key = view.thread().map_or(0, |key| key.thread().get());
    let shell = record_card(pane_shell(), view);
    // A selected subagent the Activity no longer holds has no transcript
    // to draw: the Pane stays an empty shell for the frame.
    let Some(subject) = thread.activity().subject(&view.selected) else {
        return pane_frame(shell, key);
    };
    let transcript = subject.transcript();
    let decision = if view.is_main() { thread.pending() } else { None };
    let workspace = thread.workspace();

    let mut cx = PaneCtx {
        view,
        transcript,
        focused,
        decision,
        has_activity_decisions,
        queued: thread.queue(),
        composer_empty,
        suggestion: thread.suggestion(),
        drop_target,
        attachments,
        menu,
        activity_decisions: None,
        toolbar,
        resume_offer,
    };

    // A Pane has no head: the nav's row names the Thread (C2, ADR 0014),
    // and the body starts at the Pane's own top edge, a subagent's too.
    let mut pane = shell;
    view.rich
        .file_context(workspace.map(WorkspaceBinding::cwd), &view.preview);
    // A child's tab has no Composer to carry the `Decision` key
    // context: while that child's request pends, its body does, and
    // with no Composer there the answer letters bind too.
    let child_request = !view.is_main()
        && thread
            .pending_decisions()
            .iter()
            .any(|request| request.subject.as_ref() == Some(&view.selected));
    let details_canvas = view.details.canvas.clone();
    pane = pane.child(components::on_bounds(
        div()
            .debug_selector(move || format!("pane-body-{key}"))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            // Nothing paints under the head: the body clips at its
            // own top edge — the Pane's edge in Solo, the head rule
            // on a board.
            .overflow_hidden()
            .when(child_request, |body| {
                body.key_context("Decision SubagentDecision")
            })
            .child(
                div().flex().flex_col().flex_1().min_h_0().min_w_0()
                    .pr(px(details_lane_width))
                    .child(retained_transcript.expect("the transcript entity is wired by CockpitView")),
            )
            .children(start.map(|project| {
                // An empty Thread, as a draft: the hero at the
                // body's centre.
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .px(px(theme::S6))
                    .child(start_hero(project))
            }))
            .children(details),
        // The card is placed on the bounds the frame before measured:
        // a change redraws this Pane, and no other part.
        move |bounds, window, cx| {
            if details_canvas.replace(Some(bounds)) != Some(bounds) {
                components::redraw_drawn_view(window, cx);
            }
        },
    ));
    // The order is head · body · progress · dock · composer.
    pane = pane.children(dock_slot(&mut cx));
    // The drop sheet covers the Pane beneath the Composer, which
    // paints after it and so stays in view, edged in `TEXT`.
    pane = pane.children(drop_target.then(crate::prompt_drop::sheet));
    pane = pane.children(composer_slot(&mut cx));
    pane_frame(pane, key)
}

// ---------------------------------------------------------- render_pane slots
// Each slot's body belongs to one package; its signature and `PaneCtx` are
// the integrator's.

/// WP-F · between the body and the Composer. Every request — Main's
/// plain approval included — is the one Decision card in the body's
/// requests overlay (`activity_decisions`), and a failed send is that
/// card's own error line, so nothing docks here; the slot keeps any
/// activity requests it is handed undocked.
fn dock_slot(cx: &mut PaneCtx) -> Vec<AnyElement> {
    if !cx.has_activity_decisions {
        return Vec::new();
    }
    cx.activity_decisions.take().into_iter().collect()
}

/// WP-D · the Composer: Main's alone. A subagent takes no prompts, so
/// its transcript runs to the Pane's foot.
fn composer_slot(cx: &mut PaneCtx) -> Option<AnyElement> {
    if !cx.view.is_main() {
        let geometry = &cx.view.geometry;
        geometry.set(PaneGeometry {
            stack: None,
            ..geometry.get()
        });
        return None;
    }
    Some(
        composer_region(
            cx.view,
            Some(cx.transcript),
            ComposerStack {
                decision: cx.decision,
                queued: cx.queued,
                empty: cx.composer_empty,
                attachments: cx.attachments.take(),
                menu: cx.menu.take(),
                draft: false,
                draft_error: None,
                suggestion: cx.suggestion,
                focused: cx.focused,
                drop_target: cx.drop_target,
                toolbar: cx.toolbar.take(),
                offer: cx.resume_offer.take(),
            },
        )
        .into_any_element(),
    )
}

/// Records the card's bounds into the Pane's geometry each prepaint. The
/// edge is an overlay inside the Pane's box, so the box is the card.
fn record_card(shell: Div, view: &PaneView) -> Div {
    let geometry = view.geometry.clone();
    components::on_bounds(shell, move |bounds, _, _| {
        geometry.set(PaneGeometry {
            card: Some(bounds),
            ..geometry.get()
        })
    })
}

/// The Pane: square, its content flush to its own edges, on `GROUND`.
fn pane_shell() -> Div {
    pane_box().bg(rgb(theme::GROUND))
}

/// The Pane's box with no ground: a draft's, over the art.
/// `overflow: hidden` clips the children to the box.
fn pane_box() -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .min_w_0()
        .font_family(theme::FONT_UI)
        .overflow_hidden()
}

/// The Pane root (F-1).
fn pane_frame(pane: Div, key: u64) -> Stateful<Div> {
    div()
        .id(gpui::ElementId::Name(SharedString::from(format!(
            "pane-edge-{key}"
        ))))
        .debug_selector(move || format!("pane-root-{key}"))
        .relative()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(pane)
}

/// A card's 1px ring in `ink`, just outside its box
/// (`components::outer_ring`). The cockpit rings a reader's card with it.
pub fn card_ring(ink: impl Into<gpui::Hsla>) -> Div {
    div()
        .absolute()
        .inset_0()
        .child(components::outer_ring(theme::R_CARD, ink))
}

// ------------------------------------------------------------------ drafts

/// Everything a draft Pane draws (#29), assembled in the cockpit where the
/// clicks are wired — the Pane only lays it out.
pub struct DraftState<'a> {
    pub attachments: Option<AnyElement>,
    /// The open `/` or `@` menu, hung above the Composer like every menu.
    pub menu: Option<AnyElement>,
    pub composer_empty: bool,
    pub focused: bool,
    /// A failed bootstrap's words, shown where the band is.
    pub error: Option<&'a SharedString>,
    /// Native files hover the draft (`PaneFacts::drop_target`).
    pub drop_target: bool,
    /// The box's controls (`PaneWiring::toolbar`).
    pub toolbar: Option<ComposerControls>,
    /// The hero (`Hero`), its project word wired in the cockpit to the
    /// Project picker.
    pub start: Option<Hero>,
}

/// What a draft is called until its first send names the Thread.
pub const DRAFT_TITLE: &str = "New thread";

/// A draft Pane (#29): an empty transcript area and the Composer wearing
/// the pre-prompt band. It has no head: cmd-w discards it.
pub fn render_draft(view: &PaneView, state: DraftState<'_>) -> impl IntoElement {
    let DraftState {
        attachments,
        menu,
        composer_empty,
        focused,
        error,
        drop_target,
        toolbar,
        start,
    } = state;
    let key = view.identity.draft().map_or(0, DraftId::get);
    let shell = record_card(pane_box(), view);
    let composer = composer_region(
        view,
        None,
        ComposerStack {
            decision: None,
            queued: &[],
            empty: composer_empty,
            attachments,
            menu,
            draft: true,
            draft_error: error.cloned(),
            // A draft has no conversation yet, so nothing to predict.
            suggestion: None,
            focused,
            drop_target,
            toolbar,
            offer: None,
        },
    );
    // Codex's home: at the body's centre the hero, and the Composer at the
    // foot, where the Thread it becomes keeps it: two rows tall, Codex's,
    // until the first send makes it Claude's one-row box.
    let card = start.map(start_hero);
    let body = div()
        .debug_selector(|| "draft-empty".into())
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .px(px(theme::S6))
        .children(card);
    pane_frame(
        shell
            .child(body)
            .children(drop_target.then(crate::prompt_drop::sheet))
            // The Composer holds itself to the reading column
            // (`TX_W`, `in_column`).
            .child(composer),
        u64::MAX - key,
    )
}

/// What an empty Thread's or a draft's hero asks: a Project's word
/// (`hero_project`, wired in the cockpit), or none for a scratch Thread,
/// which has no Project to build in.
pub enum Hero {
    Project(AnyElement),
    Scratch,
}

/// An empty Thread's or a draft's hero, Codex's home: `What should we build
/// in <project>?` at the home's display size (`What should we work on?` for
/// a scratch Thread). Under
/// `HERO_SHORT_WINDOW` of window height the lead words give way and the
/// project word stands alone (T3's `max-height: 28rem`).
pub fn start_hero(hero: Hero) -> StartHero {
    StartHero { hero }
}

#[derive(IntoElement)]
pub struct StartHero {
    hero: Hero,
}

impl RenderOnce for StartHero {
    fn render(self, window: &mut gpui::Window, _: &mut gpui::App) -> impl IntoElement {
        let short = f32::from(window.viewport_size().height) < theme::HERO_SHORT_WINDOW;
        let title = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_baseline()
            .max_w_full()
            .font_family(theme::FONT_UI)
            .font_weight(theme::W_BODY)
            .text_size(px(theme::T_2XL))
            .line_height(px(theme::LH_HOME_TITLE))
            .text_color(rgb(TEXT));
        let title = match self.hero {
            Hero::Project(project) => title
                .when(!short, |title| title.child("What should we build in\u{a0}"))
                .child(project)
                .when(!short, |title| title.child("?")),
            Hero::Scratch => title.child("What should we work on?"),
        };
        div()
            .debug_selector(|| "start-hero".into())
            .flex()
            .flex_col()
            .items_center()
            .max_w_full()
            .child(title)
    }
}

/// The hero's project word, in `W_LABEL` (T3's `font-medium`): the Project's
/// name, and while it can still change (a draft's) a switcher: the word in
/// muted 60% over a 1px rule at muted 35%, both lifting under the pointer
/// (T3's dotted rule; GPUI has no dotted border, so it is solid, as the
/// prose links' hover underline is). The cockpit wires its press.
pub fn hero_project(label: SharedString, switcher: bool) -> Stateful<Div> {
    let muted = |alpha: u32| gpui::rgba((TEXT_2 << 8) | alpha);
    div()
        .id("start-hero-project")
        .debug_selector(|| "start-hero-project".into())
        .min_w_0()
        .truncate()
        .font_weight(theme::W_LABEL)
        .when(switcher, |word| {
            word.cursor_pointer()
                .border_b_1()
                .border_color(muted(theme::HERO_SWITCHER_RULE))
                .text_color(muted(theme::HERO_SWITCHER_INK))
                .hover(|word| {
                    word.border_color(muted(theme::HERO_SWITCHER_RULE_HOVER))
                        .text_color(muted(theme::HERO_SWITCHER_INK_HOVER))
                })
        })
        .child(label)
}

/// A draft's Project or Workspace chip on the strip over the box
/// (`env_strip`, Codex's): a picker (`toolbar_chip`) of its mark and the
/// choice, lit while its popover is `open`, ringed by the one focus recipe
/// (`components::focused`) while tab rests on it, because the popover
/// opens on ↵ and the chip must say where ↵ will land. In a narrow Pane
/// its label cuts first.
pub fn band_chip(
    slot: usize,
    mark: ChipMark,
    label: SharedString,
    focused: bool,
    open: bool,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    // The label truncates in a narrow Pane; the tooltip keeps the whole
    // choice reachable and names the keys that change it.
    let tooltip = SharedString::from(format!("{label} \u{b7} Tab, then \u{21b5} to change"));
    toolbar_chip(("band-chip", slot), env_face(mark, label), open, cx)
        .tip_unless_open(open, tooltip)
        .debug_selector(move || format!("band-chip-{slot}"))
        .map(|chip| components::focused(chip, focused))
}

/// A band chip's text: the choice itself (the chip draws its own chevron).
pub fn band_chip_label(choice: &str) -> SharedString {
    SharedString::from(choice.to_owned())
}

/// A draft's model chip: the live Composer's own picker, lit while its
/// menu is `open`, ringed like the band chip while tab rests on it, so tab
/// still says where ↵ will land.
pub fn draft_picker(
    id: &'static str,
    focused: bool,
    face: Div,
    open: bool,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    toolbar_chip(id, face, open, cx)
        .debug_selector(move || id.to_string())
        .map(|chip| components::focused(chip, focused))
}

/// What a pending request asks of the operator, as the lexicon names it:
/// a Question, a plan to approve (Claude's `ExitPlanMode`), or an approval.
fn request_kind(decision: &Decision) -> &'static str {
    if questions_of(decision).is_some() {
        theme::words::QUESTION
    } else if decision.tool_name == "ExitPlanMode" {
        theme::words::PLAN
    } else {
        theme::words::APPROVAL
    }
}

/// One lexicon word for where a Thread stands (rule 2.11.2), as the nav
/// row reads it (`mark::NavTail::of`). Each variant is one state.
#[derive(Clone, Debug, PartialEq)]
pub enum HeadSlot {
    /// `needs you · approval` / `needs you · question` — `WARN` on
    /// `needs you` only.
    NeedsYou(&'static str),
    /// `failing 2` (a test run), or bare `failing`.
    Failing(Option<usize>),
    /// A closed Session, or a turn that ended in an error.
    Failed,
    /// `working 12s`: whole seconds (`progress::live_seconds`).
    Working(String),
    Done,
    Interrupted,
    Parked,
}

/// The state vocabulary the nav reads:
/// `needs you` > `failing` > `failed` > `working` > `done` >
/// `interrupted` > `parked`; idle is nothing. A finish is `done` only while
/// `unread` (not yet seen), as the nav row's mark is
/// (`mark::RowStatus::of`); seen, it is idle. A turn that ended in an error
/// is a finish too: `failed` until seen, then idle (its failure line stays
/// in the transcript). A Session that closed under its Thread stays
/// `failed`: that is a standing state, not a finish.
fn state_word(
    state: WallState,
    kind: Option<&'static str>,
    card: &WallCard,
    turn: Option<&Turn>,
    unread: bool,
) -> Option<HeadSlot> {
    use ferrite_core::TurnOutcome;
    // A request pending anywhere in the Thread (a subagent's too) is what
    // needs you, whatever Main is doing.
    if let Some(kind) = kind {
        return Some(HeadSlot::NeedsYou(kind));
    }
    Some(match state {
        WallState::Decision => HeadSlot::NeedsYou(kind.unwrap_or(theme::words::APPROVAL)),
        WallState::Failing => HeadSlot::Failing(card.failing_count),
        WallState::Blocked => HeadSlot::Failed,
        WallState::Working => HeadSlot::Working(
            turn.and_then(Turn::elapsed)
                .map(ferrite_core::progress::live_seconds)
                .unwrap_or_default(),
        ),
        WallState::Parked => HeadSlot::Parked,
        WallState::Done | WallState::Idle => match turn.and_then(|turn| turn.outcome.as_ref()) {
            Some(TurnOutcome::Error(_)) if unread => HeadSlot::Failed,
            _ if unread => HeadSlot::Done,
            Some(TurnOutcome::Interrupted) => HeadSlot::Interrupted,
            _ => return None,
        },
    })
}

/// The state a Thread's dot shows: its wall state, squared with the state
/// word beside it so the two can never disagree. A turn that ended in an
/// error reads `failed` until seen, so its dot is `DANGER` like a closed
/// Session's until then;
/// a `failing` word is always a `DANGER` dot. Every surface that draws a
/// Thread's dot — the nav, the rail — reads
/// it through here.
pub fn dot_state(state: WallState, word: Option<&HeadSlot>) -> WallState {
    match word {
        Some(HeadSlot::Failed) if state != WallState::Blocked => WallState::Blocked,
        Some(HeadSlot::Failing(_)) => WallState::Failing,
        _ => state,
    }
}

/// A Thread's state word away from its Pane, read exactly as the Pane
/// reads it.
pub fn thread_word(
    open: ThreadView<'_>,
    card: Option<&WallCard>,
    unread: bool,
) -> Option<HeadSlot> {
    let empty = WallCard::default();
    let card = card.unwrap_or(&empty);
    let turn = open.turn();
    let decision = open.pending();
    let state = wall_state(
        Some(&turn),
        decision.is_some_and(Decision::blocks_execution),
        card.tests_failing,
    );
    let pending = open.pending_decisions();
    let kind = (!pending.is_empty() || state == WallState::Decision).then(|| {
        pending
            .first()
            .map(|request| request_kind(&request.decision))
            .or_else(|| decision.map(request_kind))
            .unwrap_or(theme::words::APPROVAL)
    });
    state_word(state, kind, card, Some(&turn), unread)
}

/// The Pane's offer when its provider no longer holds the conversation the
/// Thread saved: what happened and what the way on costs, above the one
/// button that takes it (`action`). The Composer's column holds it.
pub fn resume_offer(key: u64, line: SharedString, action: gpui::component::button::Button) -> AnyElement {
    div()
        .debug_selector(move || format!("resume-offer-{key}"))
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(theme::S4))
        .pb(px(theme::S6))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_LG))
        .text_color(rgb(TEXT_2))
        .child(line)
        .child(div().flex().child(action))
        .into_any_element()
}

// ------------------------------------------------------------- tile text

// ------------------------------------------------------------- the head

/// A run's mark in the shared check vocabulary (`components::CheckMark`),
/// from its rollup state and the forge's own detail:
/// a pending run is running unless the forge says it waits.
pub fn check_mark(state: CheckState, detail: &str) -> components::CheckMark {
    use components::CheckMark;
    match state {
        CheckState::Failing => CheckMark::Failed,
        CheckState::Pending if check_waits(detail) => CheckMark::Queued,
        CheckState::Pending => CheckMark::Running,
        CheckState::Passing => CheckMark::Passed,
        CheckState::Skipped => CheckMark::Skipped,
    }
}

/// Whether the forge's detail says a pending run has not started.
fn check_waits(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    ["queued", "waiting", "pending", "requested"]
        .iter()
        .any(|word| detail.contains(word))
}

/// A run's state in the lexicon's lowercase words — `failed`, `running`,
/// `queued`, `passed`, `skipped`, `cancelled` — from its rollup state and
/// the forge's own detail (`in_progress`, `timed_out`, …), which the row
/// keeps in its tooltip.
pub fn check_word(state: CheckState, detail: &str) -> &'static str {
    let detail = detail.to_ascii_lowercase();
    if detail.contains("cancel") {
        return "cancelled";
    }
    match state {
        CheckState::Failing => theme::words::FAILED,
        CheckState::Pending if check_waits(&detail) => "queued",
        CheckState::Pending => "running",
        CheckState::Passing => "passed",
        CheckState::Skipped => "skipped",
    }
}

/// The checks card: the one floating surface, for the cockpit to fill
/// with `checks_head` and the `check_row`s it has wired. It grows to its
/// content between `CHECKS_CARD_W` and `CHECKS_CARD_MAX_W`, because the
/// runs it lists are named by the forge and a job name — or the tally — is
/// longer than a menu row.
pub fn checks_card() -> Div {
    components::floating_surface()
        .min_w(px(theme::CHECKS_CARD_W))
        .max_w(px(theme::CHECKS_CARD_MAX_W))
}

/// The card's heading: the label `Checks` and the PR's number at the
/// left, and how its runs divide at the right — the counts the head's chip
/// had no room for. Only
/// states with runs in them are named, so the line never reads `0 failed`,
/// and only the failure is coloured; its figures are tabular, so a run
/// finishing never shifts the tally. Space, not a rule, separates summary
/// from runs (`S4`); the heading, the workflow titles and the
/// runs' dots share one leading edge, a menu row's.
pub fn checks_head(pr: &PullRequest) -> Div {
    let tally = pr.tally();
    let parts: Vec<(String, u32)> = [
        (tally.failing, "failed", DANGER),
        (tally.pending, "running", TEXT_2),
        (tally.passing, "passed", TEXT_2),
        (tally.skipped, "skipped", TEXT_2),
    ]
    .into_iter()
    .filter(|(count, _, _)| *count > 0)
    .map(|(count, word, ink)| (format!("{count} {word}"), ink))
    .collect();
    // One run, so a narrow card truncates it with an ellipsis; the `·`
    // seams are structure ink and only the failure is coloured.
    let mut text = String::new();
    let mut runs = Vec::new();
    for (index, (part, ink)) in parts.into_iter().enumerate() {
        if index > 0 {
            let at = text.len();
            text.push_str(" · ");
            runs.push((at..text.len(), TEXT_3));
        }
        let at = text.len();
        text.push_str(&part);
        if ink != TEXT_2 {
            runs.push((at..text.len(), ink));
        }
    }
    let runs = runs
        .into_iter()
        .map(|(range, ink)| {
            (
                range,
                HighlightStyle {
                    color: Some(rgb(ink).into()),
                    ..Default::default()
                },
            )
        })
        .collect::<Vec<_>>();
    let tally_line = div()
        .debug_selector(|| "checks-tally".into())
        .min_w_0()
        .truncate()
        .text_color(rgb(TEXT_2))
        .child(StyledText::new(text).with_highlights(runs));
    let tally_line = components::tabular(tally_line);
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(theme::S4))
        .h(px(theme::CHECKS_HEAD_H))
        .px(px(theme::MENU_ROW_PAD_X))
        .mb(px(theme::S4))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .gap(px(theme::S3))
                .child(
                    div()
                        .font_weight(theme::W_LABEL)
                        .text_color(rgb(TEXT))
                        .child("Checks"),
                )
                .child(
                    div()
                        .text_color(rgb(TEXT_2))
                        .child(SharedString::from(format!("#{}", pr.number))),
                ),
        )
        .child(tally_line)
}

/// A workflow's heading in the card, above the runs it owns. Actions
/// groups its jobs under a workflow and the card says so; a run that
/// belongs to no workflow — a posted commit status — is grouped under
/// `status` rather than being given a heading it does not have. It is the
/// one menu section title, so the card's groups read as a menu's do.
pub fn checks_group(workflow: Option<&str>, first: bool) -> Div {
    ferrite_ui::menu::section(workflow.unwrap_or("status").to_string(), None, None)
        .flex_shrink_0()
        .when(!first, |group| group.mt(px(theme::S4)))
}

/// One run in the card: its state's dot, its name, and the forge's own
/// word for where it stands at the trailing edge. The name is what gives
/// way when it is longer than the card — the state word is the shorter
/// string and the one the row exists to pair with the name.
///
/// The row is a control only where the run has a log to open; the cockpit
/// wires the press. A run with no URL is drawn without the hover face and
/// its name one step dimmer, so nothing offers a press that would do
/// nothing.
pub fn check_row(index: usize, run: &Check) -> Stateful<Div> {
    let openable = run.url.is_some();
    let name = SharedString::from(run.name.clone());
    div()
        .id(("check-row", index))
        .debug_selector(move || format!("check-row-{index}"))
        .flex()
        .flex_shrink_0()
        .items_center()
        // A status dot sits 8px from its text on every floating surface
        // (notification rows, MCP servers, runs).
        .gap(px(theme::S4))
        .h(px(theme::CHECKS_ROW_H))
        .px(px(theme::MENU_ROW_PAD_X))
        .rounded(px(theme::R_CTL))
        // A matrix job's name can outrun the card; the whole of it is one
        // hover away.
        .tooltip(ferrite_ui::menu::tooltip(SharedString::from(format!(
            "{name} \u{b7} {}",
            run.detail
        ))))
        .child(check_mark(run.state, &run.detail).element())
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_color(rgb(if openable { TEXT } else { TEXT_2 }))
                .child(name),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(check_mark(run.state, &run.detail).word_ink()))
                .child(check_word(run.state, &run.detail)),
        )
        // The card is a raised surface: its rows take the raised faces.
        .when(openable, |row| {
            row.hover_raised(format!("check-row-{index}"))
                .press_raised()
        })
}

/// How many of a transcript's newest Blocks a Pane draws.
const RENDERED_BLOCKS: usize = 200;

/// The rendered tail of a transcript — the window `body` draws and the
/// selection overlay resolves against (#27). One function, two callers, so
/// the wash can never resolve against a different window than is drawn.
pub fn rendered_window(blocks: &[Block]) -> &[Block] {
    let tail = blocks.len().saturating_sub(RENDERED_BLOCKS);
    &blocks[tail..]
}

/// The text of an approval's command well: a command's source, else the
/// input as a string, else its pretty JSON. `None` for a question or an
/// input-less request.
pub fn approval_source(decision: &Decision) -> Option<String> {
    if questions_of(decision).is_some() {
        return None;
    }
    decision
        .input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .or_else(|| decision.input.as_str().map(str::to_owned))
        .or_else(|| {
            (!decision.input.is_null()).then(|| {
                serde_json::to_string_pretty(&decision.input)
                    .expect("decision input is serializable")
            })
        })
}

/// An edit approval's change as the diff it would leave (`proposed_diff`):
/// unified, under the head, in the rows' own red and green — the edit the
/// operator is asked about rather than its JSON. `None` for anything that
/// is not an edit with its text.
pub fn approval_diff(
    decision: &Decision,
    asked: Option<&Diff>,
    workspace: Option<&std::path::Path>,
    reading: ferrite_core::settings::ReadingSize,
) -> Option<AnyElement> {
    if let Some(diff) = asked {
        return Some(
            div()
                .debug_selector(|| "approval-diff".into())
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .child(render_diff(None, diff, Grid::of(reading)))
                .into_any_element(),
        );
    }
    thread_local! {
        /// Each asked edit's diff, read off the file once: the card draws
        /// every frame while it stands.
        static PROPOSED: std::cell::RefCell<HashMap<String, Option<ferrite_core::transcript::Diff>>> =
            std::cell::RefCell::new(HashMap::new());
    }
    let key = format!("{}\u{1f}{}", decision.id, decision.tool_use_id);
    let diff = PROPOSED.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 32 {
            cache.clear();
        }
        cache
            .entry(key)
            .or_insert_with(|| {
                ferrite_core::transcript::proposed_diff(
                    &decision.tool_name,
                    &decision.input,
                    workspace,
                )
            })
            .clone()
    })?;
    Some(
        div()
            .debug_selector(|| "approval-diff".into())
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .child(render_diff(None, &diff, Grid::of(reading)))
            .into_any_element(),
    )
}

/// Whether an approval's well holds a shell command, which reads after a
/// `$ ` prompt: Claude's `Bash` and Codex's `commandExecution` alike.
pub fn shell_command(decision: &Decision) -> bool {
    decision::shell_source(decision).is_some()
}

/// The exact tool input an approval would send. A shell command reads as
/// the operator would type it — Codex's login-shell wrapper (`/bin/zsh -lc
/// "…"`) taken off, so both providers read `gh issue close 212`; other
/// provider input remains inspectable as its JSON value.
pub fn approval_input(
    decision: &Decision,
    cache: &crate::rich::TextCache,
    id: SharedString,
) -> Option<AnyElement> {
    use gpui::component::scroll::ScrollableElement as _;

    // A command reads in Claude's command green; other input in the
    // well's own ink.
    let (source, ink) = match decision::shell_source(decision) {
        Some(command) => (command.into_owned(), Some(theme::OK)),
        None => (approval_source(decision)?, None),
    };
    Some(
        div()
            .debug_selector(|| "approval-input".into())
            .when_some(ink, |input, ink| input.text_color(rgb(ink)))
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            // Let the bar measure this row's content height; an unspecified
            // height inherits the toolkit wrapper's full-height default.
            .h_auto()
            .max_h(px(theme::DECISION_INPUT_MAX_H))
            .overflow_y_scrollbar()
            .child(crate::rich::Literal {
                id,
                document: None,
                text: source.into(),
                highlights: Vec::new(),
                cache: cache.clone(),
                find: None,
            })
            .into_any_element(),
    )
}

// -------------------------------------------------------------- questions

/// The normalized questions a Decision carries. Providers classify the wire
/// request before it reaches the shared renderer.
pub fn question_of(decision: &Decision) -> Option<Vec<ferrite_core::questions::Question>> {
    questions_of(decision).map(<[_]>::to_vec)
}

/// `question_of`, borrowed: no clone per frame.
pub fn questions_of(decision: &Decision) -> Option<&[ferrite_core::questions::Question]> {
    match &decision.kind {
        ferrite_core::DecisionKind::Questions(questions) => Some(questions),
        _ => None,
    }
}

// ------------------------------------------------------------ shared bits

/// A card's refusal, the one line grammar (rule 2.11.3): `failed` in
/// `DANGER`, the `·` in structure ink, then the message in `TEXT`, all
/// the grid's type as one run that wraps, on the rows' inset.
pub fn card_error(message: impl Into<SharedString>) -> Div {
    let message = message.into();
    let word = theme::words::FAILED;
    let seam = " \u{b7} ";
    let text = format!("{word}{seam}{message}");
    let ink = |ink: u32| HighlightStyle {
        color: Some(rgb(ink).into()),
        ..Default::default()
    };
    let runs = vec![
        (0..word.len(), ink(DANGER)),
        (word.len()..word.len() + seam.len(), ink(TEXT_3)),
    ];
    components::text_meta()
        .flex_shrink_0()
        .px(px(theme::MENU_ROW_PAD_X))
        .py(px(theme::S2))
        .text_color(rgb(TEXT))
        .whitespace_normal()
        .child(StyledText::new(text).with_highlights(runs))
}

/// A name in sentence case — a provider's category, a chip label (SPEC
/// §5.5, amending rule 11 for chip labels only) — keeping known acronyms'
/// capitals ("mcp tools" → "MCP tools", not "Mcp tools").
pub fn sentence_case(name: &str) -> String {
    let lower = name.to_lowercase();
    let words: Vec<String> = lower
        .split(' ')
        .enumerate()
        .map(|(index, word)| match word {
            "mcp" => "MCP".to_owned(),
            "ai" => "AI".to_owned(),
            _ if index == 0 => {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
            _ => word.to_owned(),
        })
        .collect();
    words.join(" ")
}

/// `theme::init_components`, with the transcript's code highlighting and
/// keys: what every window and test window of the app calls.
pub fn init_components(cx: &mut gpui::App) {
    let defaults = gpui::base::text::TextViewDefaults::global(cx);
    if !defaults.has_code_block_highlighter() {
        // GPUI caches highlighting by callback identity. Install it once so
        // unrelated pane renders do not highlight completed code again.
        defaults
            .with_code_block_highlighter(|block| {
                let source = block.code();
                let language = block.lang();
                let tokens =
                    ferrite_core::transcript::highlight_tokens(language.as_deref(), &source);
                code(&source, Some(&tokens))
            })
            .install(cx);
    }
    let first = !cx.has_global::<gpui::component::Theme>();
    ferrite_ui::theme::init_components(cx);
    if first {
        crate::rich::init(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::output::{diff_rows, hunk_rows, DiffRow};
    use ferrite_core::docview::Instruments;
    use ferrite_core::provider::Provider;
    /// A multi-line queued prompt reads as one line in its one-line row.
    #[test]
    fn a_queued_prompt_previews_on_one_line() {
        assert_eq!(
            queued_preview("try again...\n@\"/tmp/shot.png\"\r\n\n  thanks "),
            "try again... @\"/tmp/shot.png\" thanks"
        );
    }
    /// The placeholder carries one key hint at most (ADR 0014): a
    /// prediction's accept key, the one thing about it the line cannot
    /// show, never cut.
    #[test]
    fn the_placeholder_carries_the_one_key_hint() {
        let live = Transcript::default();
        assert!(!placeholder(false, false, Some(&live), None).accept);
        let mut answered = Transcript::default();
        answered.apply(Input::Prompt("fix the decoder".into()));
        answered.apply(Input::Event(SessionEvent::TextDelta {
            text: "Fixed it.".into(),
        }));
        answered.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        }));
        assert_eq!(
            placeholder(false, false, Some(&answered), Some("Run the tests")).text(),
            "Run the tests \u{21e5} Tab"
        );
        assert_eq!(
            placeholder(false, true, None, Some("Run the tests")).text(),
            "Ask anything. @ files, $ skills, / commands",
            "a draft has no conversation to predict from"
        );
    }
    use ferrite_core::transcript::{Input, Lexer};
    use ferrite_core::{Hunk, SessionEvent, ToolResult, TurnOutcome};
    use gpui::{size, TestAppContext};
    use std::sync::Arc;

    struct StartingAndWorking(Transcript);

    impl Render for StartingAndWorking {
        fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            let line = |selector: &'static str, line: AnyElement| {
                div().debug_selector(move || selector.into()).child(line)
            };
            let working = |solo| {
                working_tail(WorkingFacts {
                    transcript: &self.0,
                    thread: ThreadId::new(1),
                    starting: false,
                    solo,
                    focused: false,
                    reduce_motion: true,
                })
                .expect("a running turn")
                .live(&[], None)
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(line("solo-starting", starting_line(true).into_any_element()))
                .child(line("solo-working", working(true)))
                .child(line("group-starting", starting_line(true).into_any_element()))
                .child(line("group-working", working(false)))
        }
    }

    /// A provider that fails to start leaves its reason and its stderr on
    /// separate lines. The notice is one work row, so its words must sit
    /// whole inside it rather than centred and clipped through top and bottom.
    #[gpui::test]
    fn a_multi_line_notice_draws_whole_inside_its_row(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Notice(
            "could not start: claude CLI exited: exit status: 1\nstderr: No conversation found".into(),
        ));
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let id = blocks[0].id;
        let (_view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks.clone(), cx)
        });
        cx.simulate_resize(size(px(520.), px(400.)));
        cx.run_until_parked();
        let row = cx
            .debug_bounds(Box::leak(format!("notice-{id:?}").into_boxed_str()))
            .expect("the notice's row");
        // A glyph run is a hair taller than its box, so the bound is a line
        // of slack, not a second line's worth.
        let words = cx
            .update(|_, cx| {
                crate::rich::testing::bounds(&format!("literal-pane-block-test-{id:?}-0"), 0, cx)
            })
            .expect("the notice's run");
        assert!(
            words.top() >= row.top() - px(2.) && words.bottom() <= row.bottom() + px(2.),
            "the words {words:?} lie inside the row {row:?}"
        );
    }

    /// A wake the Server sent is T3's notification row, never the
    /// operator's bubble: its summary by the alert of a failure, and its
    /// whole text only once it is opened.
    #[gpui::test]
    fn a_wake_draws_as_a_notice_row_that_opens_to_its_text(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Wake(ferrite_core::wake::Wake {
            text: "Update on pull request #412 (https://github.com/o/r/pull/412), which Ferrite is watching for you:\n- Checks failed on abc1234:\n  - test".into(),
            outcome: ferrite_core::wake::Outcome::Failed,
            summary: "#412: checks failed, new comments".into(),
            source: ferrite_core::wake::Source::PrWatch,
        }));
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let wake = blocks.iter().find(|block| block.wake.is_some()).unwrap().id;
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks.clone(), cx)
        });
        cx.simulate_resize(size(px(640.), px(400.)));
        cx.run_until_parked();
        let row = Box::leak(format!("wake-row-{wake:?}").into_boxed_str());
        assert!(cx.debug_bounds(row).is_some(), "the wake's row");
        assert!(cx.debug_bounds("wake-summary").is_some());
        assert!(cx.debug_bounds("wake-body").is_none(), "shut, it is one line");
        assert!(
            cx.debug_bounds("transcript-prompt").is_none(),
            "no bubble: the operator sent nothing"
        );

        view.update(cx, |view, cx| {
            view.wakes_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("wake-body").is_some(), "opened, its whole text");
    }

    /// `Starting` holds the working line's own row, Solo's and a side
    /// chat's, so the line never moves when the turn's words replace it.
    #[gpui::test]
    fn the_starting_line_stands_on_the_working_line_grid(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            let mut transcript = Transcript::default();
            transcript.apply(Input::Prompt("Build".into()));
            StartingAndWorking(transcript)
        });
        cx.simulate_resize(size(px(640.), px(400.)));
        cx.run_until_parked();
        for (starting, working) in [
            ("solo-starting", "solo-working"),
            ("group-starting", "group-working"),
        ] {
            assert_eq!(
                cx.debug_bounds(starting).unwrap().size.height,
                cx.debug_bounds(working).unwrap().size.height,
                "{starting} is {working}'s height"
            );
        }
    }

    /// While a Thread's Session starts its model chip shimmers (Codex's
    /// skeleton chip); once it is up the name is plain again.
    #[gpui::test]
    fn the_model_chip_shimmers_while_the_session_starts(cx: &mut TestAppContext) {
        struct Chips;
        impl Render for Chips {
            fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
                let chip = |selector: &'static str, loading| {
                    div()
                        .debug_selector(move || selector.into())
                        .child(model_effort_chip(ModelChip {
                            mark: ferrite_ui::provider::mark(Provider::Claude),
                            model: "Sonnet 4.5".into(),
                            effort: None,
                            loading,
                        }))
                };
                div()
                    .flex()
                    .flex_col()
                    .child(chip("starting-chip", true))
                    .child(chip("ready-chip", false))
            }
        }
        let (_, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            Chips
        });
        cx.simulate_resize(size(px(640.), px(400.)));
        cx.run_until_parked();
        let shimmering = |chip: &'static str, cx: &mut gpui::VisualTestContext| {
            let chip = cx.debug_bounds(chip).unwrap();
            cx.debug_bounds("shimmer")
                .is_some_and(|shimmer| chip.contains(&shimmer.origin))
        };
        assert!(
            shimmering("starting-chip", cx),
            "the starting chip shimmers"
        );
        assert!(!shimmering("ready-chip", cx), "a ready one is plain");
    }

    /// A transcript holding one of every Block kind the Pane can draw.
    fn every_kind() -> Transcript {
        let (lexer, answers) = Lexer::new();
        let mut transcript = Transcript::new(Arc::new(lexer));
        transcript.apply(Input::Prompt("run the tests".into()));
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "weighing it up".into(),
        }));
        transcript.apply(Input::Event(SessionEvent::TextDelta {
            text: "## Plan\nI will run `cargo test` first.\n- one\n- two\n\n\
                   ```rust\nfn main() {}\n```\ndone.\n\n"
                .into(),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "toolu_1".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo test" }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "toolu_1".into(),
            output: "42 passed".into(),
            is_error: false,
            result: ToolResult::Opaque,
        }));
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "toolu_2".into(),
            name: "Edit".into(),
            input: serde_json::json!({ "file_path": "/workspace/x.txt" }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "toolu_2".into(),
            output: "applied".into(),
            is_error: true,
            result: ToolResult::FileEdit {
                path: "/workspace/x.txt".into(),
                hunks: vec![Hunk {
                    old_start: 1,
                    old_lines: 2,
                    new_start: 1,
                    new_lines: 2,
                    lines: vec![" alpha".into(), "-bravo".into(), "+delta".into()],
                    section: None,
                }],
            },
        }));
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "toolu_3".into(),
            name: "Read".into(),
            input: serde_json::json!({ "file_path": "/workspace/missing" }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "toolu_3".into(),
            output: "No such file or directory".into(),
            is_error: true,
            result: ToolResult::Opaque,
        }));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: Some(0.038),
        }));
        transcript.apply(Input::CompletionObservation {
            elapsed_ms: 4_100,
            completed_at: "8:53 pm".into(),
            input_tokens: None,
            output_tokens: None,
        });
        transcript.apply(Input::Notice("send failed: broken pipe".into()));
        for answer in answers.try_iter() {
            transcript.apply(answer);
        }
        transcript
    }

    /// Renders Blocks through a real view: hover styles look up the view
    /// they are painting under, which a bare `cx.draw` does not have. Owns
    /// the selection whose overlay every run routes through (#27), so tests
    /// can read what registered and aim carets at it.
    struct ShowsBlocks {
        thread: ThreadId,
        selection: crate::select::TranscriptText,
        blocks: Vec<Block>,
        expanded: HashSet<String>,
        /// Groups open, by their first call.
        groups: HashSet<String>,
        reasoning_expanded: bool,
        /// Every wake's row opened to its text.
        wakes_open: bool,
        transcript: Entity<crate::transcript::TranscriptView>,
        display_revision: u64,
    }

    impl Render for ShowsBlocks {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.display_revision = self.display_revision.wrapping_add(1);
            let mut expanded: HashSet<DisclosureId> = self
                .expanded
                .iter()
                .cloned()
                .map(DisclosureId::Tool)
                .chain(self.groups.iter().cloned().map(DisclosureId::Group))
                // Every turn's fold open: these draw each block's own row.
                .chain(self.blocks.iter().filter_map(|block| {
                    matches!(block.body, Body::Prompt(_)).then_some(DisclosureId::Turn(block.id))
                }))
                .collect();
            if self.reasoning_expanded {
                expanded.extend(self.blocks.iter().filter_map(|block| {
                    matches!(&block.body, Body::Thinking(_))
                        .then_some(DisclosureId::Reasoning(block.id))
                }));
            }
            if self.wakes_open {
                expanded.extend(self.blocks.iter().filter_map(|block| {
                    block.wake.is_some().then_some(DisclosureId::Prompt(block.id))
                }));
            }
            let (presentation, body) = (
                crate::transcript::TranscriptPresentation {
                    disclosure_focus: cx.focus_handle(),
                    selection_scope: gpui::base::TextSelectionScopeId::new(),
                    thread: self.thread,
                    namespace: "pane-block-test".into(),
                    content_revision: (0, 0),
                    display_revision: self.display_revision,
                    signal_status: Some(Status::Idle),
                    focused: true,
                    reading_size: Default::default(),
                    working: None,
                    tail: None,
                    pending_call: None,
                    workspace: None,
                    solo: false,
                    thinking: true,
                    agents: Default::default(),
                    rewind: None,
                    quotes: true,
                    reply_to: "Claude".into(),
                    skills: Default::default(),
                    cited: Default::default(),
                    note: None,
                    earlier: None,
                    parent: None,
                    queued: 0,
                },
                crate::transcript::TranscriptBody {
                    blocks: self.blocks.clone(),
                    preview: crate::preview::Preview::new(cx),
                    expanded,
                    target: None,
                },
            );
            let selection = self.selection.clone();
            self.transcript.update(cx, |transcript, cx| {
                transcript.reconcile(presentation, || body, selection, cx);
                transcript.assert_text_projection(cx);
            });
            self.transcript.clone()
        }
    }

    fn shows_blocks(blocks: Vec<Block>, cx: &mut Context<ShowsBlocks>) -> ShowsBlocks {
        let thread = ThreadId::new(1);
        let selection = crate::select::TranscriptText::default();
        let transcript = cx.new(|cx| {
            crate::transcript::TranscriptView::empty(
                thread,
                "pane-block-test".into(),
                crate::preview::Preview::new(cx),
                crate::rich::TextCache::default(),
                cx,
            )
        });
        ShowsBlocks {
            thread,
            selection,
            blocks,
            expanded: HashSet::new(),
            groups: HashSet::new(),
            reasoning_expanded: false,
            wakes_open: false,
            transcript,
            display_revision: 0,
        }
    }

    /// #25: the picker shows the bare model name — the provider is the
    /// logomark beside it, so the label never repeats it and never carries
    /// a `·` seam. An id with no known provider prefix stands verbatim
    /// rather than being guessed apart.
    #[test]
    fn the_model_label_strips_the_provider_the_logomark_already_names() {
        assert_eq!(model_label("claude-sonnet-4-5").as_ref(), "Sonnet 4.5");
        assert_eq!(model_label("codex-gpt-5.4-mini").as_ref(), "GPT-5.4 Mini");
        assert_eq!(model_label("gpt-5.6").as_ref(), "GPT-5.6");
        assert_eq!(model_label("claude-fable-5-1").as_ref(), "Fable 5.1");
    }

    /// #26, the Row rule from the pointer's side: rows that answer clicks
    /// advertise it with the cursor — the selected row keeps it while
    /// skipping the wash — and an inert row promises nothing, for the same
    /// reason it draws no ↵ hint. Keycaps are Controls and say so too.
    #[test]
    fn rows_advertise_their_click_with_the_cursor_and_inert_rows_do_not() {
        use gpui::CursorStyle;
        fn cursor(mut drawn: impl Styled) -> Option<CursorStyle> {
            drawn.style().mouse_cursor
        }
        let offer = MenuRow {
            insert: "/import".into(),
            name: "import".into(),
            matched: vec![],
            detail: "adopt a CLI session".into(),
            prose_detail: true,
            inert: false,
            tag: None,
        };
        assert_eq!(
            cursor(menu_row(("r", 0usize), &offer, false, None)),
            Some(CursorStyle::PointingHand)
        );
        assert_eq!(
            cursor(menu_row(("r", 0usize), &offer, true, None)),
            Some(CursorStyle::PointingHand),
            "the selected row skips the wash, never the cursor"
        );
        let inert = MenuRow {
            insert: offer.insert.clone(),
            name: offer.name.clone(),
            matched: vec![],
            detail: offer.detail.clone(),
            prose_detail: true,
            inert: true,
            tag: None,
        };
        assert_eq!(cursor(menu_row(("r", 1usize), &inert, false, None)), None);
        assert_eq!(cursor(menu_row(("r", 1usize), &inert, true, None)), None);
        // No ↵, not even on the cursor row (Claude's).
        assert_eq!(menu_item(&offer, None).shortcut, None);
        // A command's source rides as its tag.
        let tagged = MenuRow {
            insert: offer.insert.clone(),
            name: offer.name.clone(),
            matched: vec![],
            detail: offer.detail.clone(),
            prose_detail: true,
            inert: false,
            tag: Some("Skill".into()),
        };
        assert_eq!(menu_item(&tagged, None).tag.as_deref(), Some("Skill"));
        assert_eq!(menu_item(&offer, None).tag, None);
        // A long directory keeps its tail.
        let deep = MenuRow {
            detail: "crates/ferrite/src/some/very/deeply/nested/module/tree/of/files".into(),
            prose_detail: false,
            ..inert
        };
        let detail = menu_item(&deep, None).detail.unwrap();
        assert!(detail.starts_with("…/") && detail.ends_with("tree/of/files"));
        assert!(detail.chars().count() <= theme::MENU_PATH_TAIL + 2);

        // The ✓-row both selectors share follows the same rule.
        assert_eq!(
            cursor(picker_row(
                ("p", 0usize),
                "workspace root".into(),
                "".into(),
                false,
                false,
                false
            )),
            Some(CursorStyle::PointingHand)
        );
        assert_eq!(
            cursor(picker_row(
                ("p", 1usize),
                "workspace root".into(),
                "".into(),
                true,
                true,
                false
            )),
            Some(CursorStyle::PointingHand)
        );

        // The decide keycaps answer the mouse (#26) and say so.
        assert_eq!(
            cursor(decision::key_action("y allow", "y", "allow", true)),
            Some(CursorStyle::PointingHand)
        );
        assert_eq!(
            cursor(decision::key_action("a always", "a", "always", false)),
            Some(CursorStyle::PointingHand)
        );
    }

    /// The app is thin by design, so its render test is that every Block kind
    /// the core can produce actually lays out and paints in a window.
    #[gpui::test]
    fn every_block_kind_paints(cx: &mut TestAppContext) {
        let transcript = every_kind();
        let failed_edit = transcript
            .blocks()
            .iter()
            .find_map(|block| match &block.body {
                Body::Tool(tool) if tool.call == "toolu_2" => Some(tool),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (failed_edit.diffs[0].added, failed_edit.diffs[0].removed),
            (1, 1)
        );
        assert!(text::call_failed(failed_edit));
        let blocks: Vec<Block> = transcript.blocks().to_vec();

        let kinds: Vec<&str> = blocks
            .iter()
            .map(|block| match &block.body {
                Body::Prompt(_) => "prompt",
                Body::Paragraph { .. } => "paragraph",
                Body::Heading { .. } => "heading",
                Body::Bullet { .. } => "bullet",
                Body::Code { .. } => "code",
                Body::Tool(tool) => match (&tool.state, tool.diffs.is_empty()) {
                    (_, false) => "diff",
                    (ToolState::Failed(_), _) => "tool-failed",
                    _ => "tool",
                },
                Body::Thinking(_) => "thinking",
                Body::Notice(_) => "notice",
                Body::Meta(_) => "meta",
                Body::TurnEnd(_) => "turn-end",
                Body::Visual(_) => "visual",
                Body::WrapUp(_) => "wrap-up",
                Body::Compaction(_) => "compaction",
                Body::Plan(_) => "plan",
            })
            .collect();
        for wanted in [
            "prompt",
            "paragraph",
            "heading",
            "bullet",
            "code",
            "tool",
            "diff",
            "tool-failed",
            "thinking",
            "notice",
            "turn-end",
        ] {
            assert!(kinds.contains(&wanted), "no {wanted} block in {kinds:?}");
        }

        let (_view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks, cx)
        });
        // A resize forces a real layout-and-paint pass through the view.
        cx.simulate_resize(size(px(900.), px(600.)));
        cx.run_until_parked();

        cx.update(|_, cx| crate::rich::testing::select_all(cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn contract_structured_tool_result_is_visible_in_shared_disclosure(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "structured".into(),
            name: "Tool".into(),
            input: serde_json::json!({}),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "structured".into(),
            output: String::new(),
            is_error: false,
            result: ToolResult::Structured {
                value: serde_json::json!({"detail":"visible-provider-detail"}),
                duration_ms: None,
            },
        }));
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            let mut view = shows_blocks(transcript.blocks().to_vec(), cx);
            view.expanded.insert("structured".into());
            view
        });
        cx.simulate_resize(size(px(900.), px(600.)));
        cx.run_until_parked();
        let runs = view.read_with(cx, |view, _| view.selection.registered(ThreadId::new(1)));
        assert!(
            runs.iter()
                .any(|(_, _, _, text)| text.contains("visible-provider-detail")),
            "preserved provider data must be inspectable even without model-facing output"
        );
    }

    #[test]
    fn contract_multi_file_tool_verdict_counts_all_native_hunks() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "edit".into(),
            name: "Edit".into(),
            input: serde_json::json!({}),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "edit".into(),
            output: String::new(),
            is_error: false,
            result: ToolResult::FileEdits {
                edits: ["a.txt", "b.txt"]
                    .into_iter()
                    .map(|path| ferrite_core::FileEdit {
                        path: path.into(),
                        hunks: vec![Hunk {
                            old_start: 1,
                            old_lines: 1,
                            new_start: 1,
                            new_lines: 1,
                            lines: vec!["-old".into(), "+new".into()],
                            section: None,
                        }],
                    })
                    .collect(),
            },
        }));
        let Body::Tool(tool) = &transcript.blocks()[0].body else {
            panic!("expected tool")
        };
        assert_eq!(
            tool.diffs
                .iter()
                .map(|diff| (diff.added, diff.removed))
                .fold((0, 0), |(a, r), (added, removed)| (a + added, r + removed)),
            (2, 2)
        );
    }

    /// A call's work row is one row tall, however long or many-lined its
    /// command:
    /// the argument is the command's first line, cut with `…` at the row's
    /// edge, and the row under it starts where it ends (the overlap bug).
    #[gpui::test]
    fn a_long_or_multi_line_command_keeps_its_call_line_one_line_tall(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("check".into()));
        let heredoc = format!(
            "python3 - <<'EOF'\nimport sys\n{}\nEOF",
            "print('a long line of the script')\n".repeat(20)
        );
        let long = format!(
            "grep -rn {} crates/",
            "\"paint::FRAME\\|paint::BAR\" ".repeat(12)
        );
        for (id, command) in [("multi", heredoc.as_str()), ("long", long.as_str())] {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: "Bash".into(),
                input: serde_json::json!({ "command": command }),
            }));
            transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                id: id.into(),
                output: "ok".into(),
                is_error: false,
                result: ferrite_core::ToolResult::Opaque,
            }));
            transcript.apply(Input::Event(SessionEvent::TextDelta {
                text: format!("after {id}\n\n"),
            }));
        }
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let id_of = |pick: &dyn Fn(&Body) -> bool| {
            blocks
                .iter()
                .find(|block| pick(&block.body))
                .map(|block| block.markdown_run.unwrap_or(block.id))
                .unwrap()
        };
        let after = |id: &'static str| {
            move |body: &Body| {
                matches!(body, Body::Paragraph { spans }
                    if spans.iter().any(|span| span.text.contains(id)))
            }
        };
        let calls = [
            id_of(&|body| matches!(body, Body::Tool(tool) if tool.call == "multi")),
            id_of(&|body| matches!(body, Body::Tool(tool) if tool.call == "long")),
        ];
        let answers = [id_of(&after("after multi")), id_of(&after("after long"))];
        let (_view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks.clone(), cx)
        });
        cx.simulate_resize(size(px(520.), px(900.)));
        cx.run_until_parked();
        let tall = px(theme::CTL_SM);
        let line = px(theme::LH_TX);
        let rows = [
            cx.debug_bounds("tool-row-multi")
                .expect("the heredoc's call line"),
            cx.debug_bounds("tool-row-long")
                .expect("the long command's call line"),
        ];
        cx.update(|_, cx| {
            for ((row, call), answer) in rows.iter().zip(calls).zip(answers) {
                assert!(
                    (row.size.height - tall).abs() <= px(0.5),
                    "one row tall: {row:?} / {tall:?}"
                );
                let words = crate::rich::testing::bounds(
                    &format!("thinking-pane-block-test-{call:?}"),
                    0,
                    cx,
                )
                .expect("the call line's run");
                assert!(
                    words.size.height <= line + px(0.5),
                    "the run is one line, never wrapped: {words:?}"
                );
                let next = crate::rich::testing::bounds(
                    &format!("markdown-pane-block-test-{answer:?}"),
                    0,
                    cx,
                )
                .expect("the prose under it");
                assert!(next.top() >= row.bottom(), "no overlap: {row:?} / {next:?}");
            }
        });
    }

    /// AC2's copy half, relocated from `block_text` (#27): every Block kind
    /// must register its text with the selection overlay when it renders —
    /// a kind that registers nothing would select and copy as a silent
    /// hole. Chrome — gutter glyphs, bullets, verdict chips, the diff
    /// number column — never registers, so it can never be copied.
    /// A group copies as it reads: shut, its summary alone; open, the
    /// summary and every call as its own row would copy. Each render also
    /// checks the copy projection against what was drawn.
    #[gpui::test]
    fn a_group_copies_what_it_draws_shut_and_open(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("reconcile".into()));
        for (id, command, output, error) in [
            ("g1", "python3 match.py", "12 matched", false),
            ("g2", "grep -n adelaide notes.md", "", false),
        ] {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: "Bash".into(),
                input: serde_json::json!({ "command": command }),
            }));
            transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                id: id.into(),
                output: output.into(),
                is_error: error,
                result: ferrite_core::ToolResult::Opaque,
            }));
        }
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "g3".into(),
            name: "Edit".into(),
            input: serde_json::json!({ "file_path": "notes.md" }),
        }));
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let thread = ThreadId::new(1);
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks, cx)
        });
        cx.simulate_resize(size(px(900.), px(600.)));
        cx.run_until_parked();
        let copied = |view: &Entity<ShowsBlocks>, cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.selection.registered(thread))
                .into_iter()
                .map(|(_, _, _, text)| text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let shut = copied(&view, cx);
        assert!(shut.contains("Ran 2 commands and changed 1 file"), "{shut}");
        // Shut, it draws its working call alone: a call on a file copies as
        // its path, its verb being chrome.
        assert!(
            shut.contains("[notes\\.md](<ferrite-path:notes.md>)"),
            "{shut}"
        );
        assert!(!shut.contains("python3 match\\.py"), "{shut}");
        assert!(cx.debug_bounds("tool-group-g1").is_some());
        assert!(cx.debug_bounds("tool-row-g1").is_none());
        assert!(cx.debug_bounds("tool-row-g3").is_some(), "the live call");

        view.update(cx, |view, cx| {
            view.groups.insert("g1".into());
            cx.notify();
        });
        cx.run_until_parked();
        let open = copied(&view, cx);
        for text in [
            "python3 match\\.py",
            "grep \\-n adelaide",
            "[notes\\.md](<ferrite-path:notes.md>)",
        ] {
            assert!(open.contains(text), "{text}: {open}");
        }
        // A shut call previews nothing it printed.
        assert!(!open.contains("12 matched"), "{open}");
        // The calls are work rows under the summary, behind the list's
        // hairline (`S3` in, `STEP_LIST_PAD_L` past it), no card: listed,
        // they touch, `CTL_SM` apart.
        let summary = cx.debug_bounds("tool-group-g1").unwrap();
        let list = cx.debug_bounds("tool-group-members").unwrap();
        let member = cx.debug_bounds("tool-row-g1").unwrap();
        let inset = px(theme::S3 + theme::HAIRLINE_W + theme::STEP_LIST_PAD_L);
        assert!(
            ((member.left() - summary.left()) - inset).abs() <= px(1.0),
            "{member:?} {summary:?}"
        );
        assert!(list.top() >= summary.bottom(), "the list hangs under it");
        let second = cx.debug_bounds("tool-row-g2").unwrap();
        assert!(
            ((second.top() - member.top()) - px(theme::CTL_SM)).abs() <= px(0.5),
            "rows {} apart: {member:?} {second:?}",
            theme::CTL_SM
        );
        assert!(cx.debug_bounds("tool-group-fade-top").is_none());
        assert!(cx.debug_bounds("tool-group-fade-bottom").is_none());

        // A call opened in the list draws Claude's body, no box of its own:
        // its `$ cmd` in a well under its line, what it printed under that.
        // A success says nothing.
        view.update(cx, |view, cx| {
            view.expanded.insert("g1".into());
            cx.notify();
        });
        cx.run_until_parked();
        assert!(copied(&view, cx).contains("12 matched"));
        let line = cx.debug_bounds("tool-row-g1").unwrap();
        let well = cx.debug_bounds("tool-input").unwrap();
        let output = cx.debug_bounds("tool-output").unwrap();
        assert!(well.top() >= line.bottom(), "{line:?} {well:?}");
        assert!(output.top() > well.bottom(), "{well:?} {output:?}");
        assert!(cx.debug_bounds("tool-card").is_none(), "no card in a card");
        assert!(cx.debug_bounds("tool-exit").is_none(), "a success is quiet");
    }

    /// Opening one call in a long group grows the group by that call's
    /// detail, no further: the other calls stay in the list's scroll, and
    /// shutting the call restores the list.
    #[gpui::test]
    fn an_opened_call_grows_its_group_by_its_detail_only(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("sweep".into()));
        for n in 0..60 {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: format!("c{n}"),
                name: "Bash".into(),
                input: serde_json::json!({ "command": format!("grep -n item{n} notes.md") }),
            }));
            transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                id: format!("c{n}"),
                output: "first\nsecond".into(),
                is_error: false,
                result: ferrite_core::ToolResult::Opaque,
            }));
        }
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks, cx)
        });
        cx.simulate_resize(size(px(900.), px(900.)));
        view.update(cx, |view, cx| {
            view.groups.insert("c0".into());
            cx.notify();
        });
        cx.run_until_parked();
        let height = |cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds("tool-group-members").unwrap().size.height
        };
        let shut = height(cx);
        assert!(
            shut <= px(theme::STEP_LIST_MAX_H),
            "an open group is capped: {shut:?}"
        );
        view.update(cx, |view, cx| {
            view.expanded.insert("c0".into());
            cx.notify();
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
        }
        let opened = height(cx);
        let rows = px(theme::CTL_SM * 60.);
        assert!(opened > shut, "its detail shows: {shut:?} then {opened:?}");
        assert!(
            opened < shut + px(300.) && opened < rows / 2.,
            "the other calls stay in the scroll: {shut:?} then {opened:?}"
        );
        view.update(cx, |view, cx| {
            view.expanded.remove("c0");
            cx.notify();
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
        }
        assert_eq!(height(cx), shut, "shutting the call restores the list");
    }

    /// A call opened alone draws the same body under its row, no card; a
    /// failed command says its exit code over what it printed.
    #[gpui::test]
    fn a_failed_command_opened_alone_says_its_exit_over_its_output(cx: &mut TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("list it".into()));
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "s1".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "ls /missing" }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "s1".into(),
            output: "Exit code 1\nls: /missing: No such file or directory".into(),
            is_error: true,
            result: ferrite_core::ToolResult::Opaque,
        }));
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks, cx)
        });
        cx.simulate_resize(size(px(900.), px(600.)));
        view.update(cx, |view, cx| {
            view.expanded.insert("s1".into());
            cx.notify();
        });
        cx.run_until_parked();
        let line = cx.debug_bounds("tool-row-s1").unwrap();
        let well = cx.debug_bounds("tool-input").unwrap();
        let exit = cx.debug_bounds("tool-exit").unwrap();
        let output = cx.debug_bounds("tool-output").unwrap();
        assert!(cx.debug_bounds("tool-card").is_none());
        assert!(well.top() >= line.bottom(), "{line:?} {well:?}");
        assert!(
            well.bottom() <= exit.top() && exit.bottom() <= output.top(),
            "{well:?} {exit:?} {output:?}"
        );
    }

    #[test]
    fn a_shut_group_keeps_only_its_working_call_in_view() {
        let mut transcript = Transcript::default();
        let mut call = |id: &str, name: &str, input: serde_json::Value, done: Option<bool>| {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: name.into(),
                input,
            }));
            if let Some(error) = done {
                transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                    id: id.into(),
                    output: "out".into(),
                    is_error: error,
                    result: ferrite_core::ToolResult::Opaque,
                }));
            }
        };
        let path = serde_json::json!({ "file_path": "a.rs" });
        call(
            "a",
            "Grep",
            serde_json::json!({ "pattern": "x" }),
            Some(false),
        );
        call("b", "Read", path.clone(), Some(false));
        call("c", "Read", path.clone(), Some(true));
        call(
            "d",
            "mcp__github__get_issue",
            serde_json::json!({}),
            Some(false),
        );
        call(
            "e",
            "mcp__github__list_prs",
            serde_json::json!({}),
            Some(false),
        );
        call(
            "f",
            "WebFetch",
            serde_json::json!({ "url": "https://x" }),
            None,
        );
        let blocks = transcript.blocks();
        assert_eq!(
            text::group_live(blocks, &AgentFaces::default()).first().map(|block| block.id),
            Some(blocks[5].id)
        );
        assert!(text::group_live(&blocks[..5], &AgentFaces::default()).is_empty());
    }

    #[gpui::test]
    fn every_block_kind_registers_its_selectable_text(cx: &mut TestAppContext) {
        let transcript = every_kind();
        let instruments = Instruments::of(&transcript);
        let blocks: Vec<Block> = transcript.blocks().to_vec();
        let ids: Vec<ferrite_core::transcript::BlockId> = blocks
            .iter()
            // A completed turn's end draws no row (`text::turn_stamp`).
            .filter(|block| !matches!(&block.body, Body::TurnEnd(end) if text::turn_stamp(end).is_none()))
            .map(|block| {
                if block.markdown.is_some() {
                    block.markdown_run.unwrap_or(block.id)
                } else {
                    block.id
                }
            })
            .collect();
        let reasoning: Vec<_> = blocks
            .iter()
            .filter(|block| {
                matches!(&block.body, Body::Thinking(text) if !text.trim().is_empty())
            })
            .map(|block| block.id)
            .collect();
        let thread = ThreadId::new(1);
        let (view, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            shows_blocks(blocks, cx)
        });
        cx.simulate_resize(size(px(900.), px(600.)));
        cx.run_until_parked();

        let collapsed = view.read_with(cx, |view, _| view.selection.registered(thread));
        assert!(
            collapsed
                .iter()
                .all(|(block, _, _, _)| !reasoning.contains(block)),
            "hidden reasoning must not join copied text"
        );
        // The calls fold into one group (`Ran 1 command, edited 1 file, read
        // 1 file`): open it, so each call registers as its row does.
        view.update(cx, |view, cx| {
            view.reasoning_expanded = true;
            view.groups.insert("toolu_1".into());
            cx.notify();
        });
        cx.run_until_parked();
        let runs = view.read_with(cx, |view, _| view.selection.registered(thread));
        for id in &ids {
            assert!(
                runs.iter()
                    .any(|(block, _, _, text)| block == id && !text.trim().is_empty()),
                "no selectable text registered for Block {id:?}"
            );
        }
        // What a whole-transcript copy would assemble: pieces of one visual
        // row join with nothing, rows join with newlines.
        let mut all = String::new();
        for (_, _, starts_line, text) in &runs {
            if *starts_line && !all.is_empty() {
                all.push('\n');
            }
            all.push_str(text);
        }
        assert!(all.contains("run the tests"), "the prompt line: {all}");
        assert!(all.contains("weighing it up"), "expanded reasoning: {all}");
        assert!(
            all.contains("fn main() {}"),
            "code registers its source: {all}"
        );
        assert!(
            all.contains("cargo test"),
            "a command's row is its command: {all}"
        );
        // An edit's diff shows only once its call is opened.
        assert_eq!(
            collapsed_and_expanded_count(&runs, "delta"),
            0,
            "the edit's diff waits for its call to open: {all}"
        );
        // A shut call registers its row alone: no verdict trails it (a
        // failure is its icon's tint, chrome), and what it printed waits
        // for it to open, below. No `└` elbow joins the run.
        assert!(
            !all.contains("applied"),
            "a shut call previews nothing: {all}"
        );
        assert!(!all.contains("42 passed"), "no verdict: {all}");
        assert!(!all.contains("└"), "no elbow: {all}");

        view.update(cx, |view, cx| {
            view.expanded.insert("toolu_2".into());
            cx.notify();
        });
        cx.run_until_parked();
        let expanded = view.read_with(cx, |view, _| view.selection.registered(thread));
        assert_eq!(
            expanded
                .iter()
                .filter(|(_, _, _, text)| text == "delta" || text == "bravo")
                .count(),
            2,
            "the disclosed edit diff registers each line exactly once"
        );
        // A hunk registers its code, never its sign or number columns.
        assert!(
            expanded
                .iter()
                .all(|(_, _, _, text)| text != "+delta" && text != "-bravo"),
            "the diff sign column is chrome and never copies: {expanded:?}"
        );
        assert!(expanded.iter().any(|(_, _, _, text)| text == "applied"));
        assert_eq!(instruments.changed.len(), 1);
        assert_eq!((instruments.added, instruments.removed), (1, 1));
        // The prototype's body draws two glyphs and one elbow, all chrome;
        // the old ❯/⏺/• gutter glyphs are gone entirely.
        for chrome in ['❯', '⏺', '•', '✓', '▸', '●', '└'] {
            assert!(!all.contains(chrome), "{chrome} is chrome: {all}");
        }
        assert!(
            expanded.iter().any(|(_, _, _, text)| text == "delta"),
            "a diff cell is its bare code — no number, no sign: {expanded:?}"
        );
    }

    /// How many registered runs read exactly `text`.
    fn collapsed_and_expanded_count(runs: &[(BlockId, u32, bool, String)], text: &str) -> usize {
        runs.iter().filter(|(_, _, _, run)| run == text).count()
    }

    #[test]
    fn the_wall_reads_turn_completion_without_a_cost() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("finish the task".into()));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }));
        assert_eq!(
            wall_state(Some(&Turn::of(&transcript)), false, false),
            WallState::Done
        );
    }

    /// A written file's patch is the whole file, so the card draws a
    /// bounded number of rows and accounts for the rest. Every line is
    /// still counted — the cap is what is drawn, never what is claimed.
    #[test]
    fn a_hunk_card_draws_a_bounded_number_of_rows_and_says_what_it_left() {
        assert_eq!(hunk_rows(0), (0, 0));
        assert_eq!(hunk_rows(4), (4, 0));
        assert_eq!(
            hunk_rows(theme::HUNK_MAX_ROWS),
            (theme::HUNK_MAX_ROWS, 0),
            "a patch that exactly fills the card is not truncated"
        );
        assert_eq!(
            hunk_rows(theme::HUNK_MAX_ROWS + 900),
            (theme::HUNK_MAX_ROWS, 900)
        );
    }

    #[test]
    fn the_mode_chip_uses_provider_supplied_labels() {
        let choices = vec![ferrite_core::PermissionModeChoice {
            value: "opaque-mode".into(),
            label: "Ask for changes".into(),
        }];
        assert_eq!(
            permission_mode_label("opaque-mode", &choices).as_ref(),
            "Ask for changes"
        );
        assert_eq!(
            permission_mode_label("unknown", &choices).as_ref(),
            "Unknown"
        );
    }

    /// C17: a mode id never renders raw — the known ids read as words in
    /// sentence case, the default reads `Manual`, and nothing shown
    /// carries a hump.
    #[test]
    fn the_mode_word_is_never_a_raw_id() {
        let claude = vec![
            ferrite_core::PermissionModeChoice {
                value: "acceptEdits".into(),
                label: "Accept edits".into(),
            },
            ferrite_core::PermissionModeChoice {
                value: "dontAsk".into(),
                label: "Don't ask".into(),
            },
        ];
        assert_eq!(
            permission_mode_label("acceptEdits", &[]).as_ref(),
            "Accept edits"
        );
        assert_eq!(
            permission_mode_label("acceptEdits", &claude).as_ref(),
            "Accept edits"
        );
        assert_eq!(
            permission_mode_label("bypassPermissions", &[]).as_ref(),
            "Bypass permissions"
        );
        assert_eq!(permission_mode_label("plan", &[]).as_ref(), "Plan");
        assert_eq!(permission_mode_label("default", &claude).as_ref(), "Manual");
        assert_eq!(permission_mode_label("", &[]).as_ref(), "Manual");
        assert_eq!(
            permission_mode_label("someNewMode", &[]).as_ref(),
            "Some new mode"
        );
        for id in [
            "acceptEdits",
            "bypassPermissions",
            "plan",
            "dontAsk",
            "someNewMode",
            "on-request",
        ] {
            for choices in [&claude[..], &[]] {
                let word = permission_mode_label(id, choices);
                assert_ne!(word.as_ref(), id, "never the raw id");
                assert!(
                    !word.chars().skip(1).any(char::is_uppercase),
                    "sentence case: {word}"
                );
            }
        }
    }

    /// #22 amendment: durations read in the comps' grammar at every scale.
    /// The transcript's colour (2026-09): each pure helper hands the site
    /// the ink the operator approved, and the state inks stay the palette's.
    #[test]
    fn a_hunk_row_colours_its_code_by_which_way_it_went() {
        assert_eq!(DiffKind::of("+let x = 1;"), DiffKind::Added);
        assert_eq!(DiffKind::of("-let x = 1;"), DiffKind::Removed);
        assert_eq!(DiffKind::of(" let x = 1;"), DiffKind::Context);
        assert_eq!(DiffKind::of(""), DiffKind::Context);
        // Terminal-native: the sign carries the hue; the code keeps body
        // ink under its syntax colours on the row's wash.
        assert_eq!(
            DiffKind::Added.paint(),
            DiffPaint {
                sign: "+",
                sign_color: theme::OK,
                number_color: theme::TEXT_3,
                code_color: SYN_PLAIN,
                wash: Some(DIFF_ADD),
            }
        );
        assert_eq!(
            DiffKind::Removed.paint(),
            DiffPaint {
                sign: "-",
                sign_color: theme::DANGER,
                number_color: theme::TEXT_3,
                code_color: SYN_PLAIN,
                wash: Some(DIFF_DEL),
            }
        );
        assert_eq!(
            DiffKind::Context.paint(),
            DiffPaint {
                sign: "",
                sign_color: TEXT_2,
                number_color: TEXT_3,
                code_color: theme::SYN_PLAIN,
                wash: None,
            }
        );
    }

    #[test]
    fn a_call_line_reads_in_the_apps_words() {
        let tool = |name: &str, summary: &str, state: ToolState| ToolBlock {
            caption: None,
            background: None,
            image: false,
            findings: Vec::new(),
            call: "c".into(),
            name: name.into(),
            title: None,
            summary: summary.into(),
            state,
            diffs: Vec::new(),
            structured_preview: None,
            result_line: None,
            output: None,
            progress: None,
        };
        // A command reads as itself and an edit as its path (T3's); any
        // other call is its verb in the app's words, then its argument.
        for (name, verb) in [
            ("Bash", ""),
            ("Read", "Read "),
            ("Edit", ""),
            ("Write", ""),
            ("Grep", "Searched for "),
            ("Task", "Ran agent "),
        ] {
            let call = tool(name, "cargo-test", ToolState::Ok);
            assert_eq!(text::call_line(&call).verb, verb, "{name}");
        }
        let running = tool("Bash", "cargo test", ToolState::Running);
        assert_eq!(
            text::call_line(&running),
            text::CallLine {
                verb: String::new(),
                argument: "cargo test".into(),
            }
        );
        // Where the command ran is not the row's business.
        assert_eq!(
            text::call_line(&tool(
                "Bash",
                "cd outputs/x && python3 match.py",
                ToolState::Ok
            ))
            .argument,
            "python3 match.py"
        );
        // A read of the checkout's file by its real path, the Thread in the
        // checkout through a symlink, reads relative (`Read f01.txt`).
        #[cfg(unix)]
        {
            let (real, link) = crate::file_links::tests::symlinked_checkout("call-line");
            let mut read = tool("Read", &real.join("f01.txt").to_string_lossy(), ToolState::Ok);
            crate::transcript::relative_call(&mut read, &link);
            assert_eq!(
                text::call_line(&read),
                text::CallLine {
                    verb: "Read ".into(),
                    argument: "f01.txt".into(),
                }
            );
        }
        // The provider's description is the working line's, not the row's.
        let described = ToolBlock {
            caption: None,
            background: None,
            image: false,
            findings: Vec::new(),
            title: Some("List a directory that doesn't exist".into()),
            ..tool("Bash", "ls /definitely-missing-dir", ToolState::Ok)
        };
        assert_eq!(
            text::call_line(&described),
            text::CallLine {
                verb: String::new(),
                argument: "ls /definitely-missing-dir".into(),
            }
        );
        // One Markdown run that reads exactly as written: a path a file link.
        let read = text::CallLine {
            verb: "Read ".into(),
            argument: "src/a_b.rs".into(),
        };
        assert_eq!(
            read.markdown(true),
            "Read [src\\/a\\_b\\.rs](<ferrite-path:src/a_b.rs>)"
        );
        // Verdict words in a result take their state ink, whole words only.
        let runs = result_highlights("test nav::a ... ok\ntest nav::b ... FAILED\nbook");
        let inks: Vec<_> = runs
            .iter()
            .map(|(range, style)| (range.clone(), style.color))
            .collect();
        assert_eq!(
            inks,
            vec![
                (16..18, Some(rgb(OK).into())),
                (35..41, Some(rgb(DANGER).into())),
            ]
        );
    }

    #[test]
    fn an_open_command_says_how_it_failed_and_nothing_on_success() {
        let tool = |state: ToolState, output: Option<&str>| ToolBlock {
            caption: None,
            background: None,
            image: false,
            findings: Vec::new(),
            call: "c".into(),
            name: "Bash".into(),
            title: None,
            summary: "bash -lc 'ls /missing'".into(),
            state,
            diffs: Vec::new(),
            structured_preview: None,
            result_line: None,
            output: output.map(|text| ferrite_core::transcript::ToolOutput {
                text: text.into(),
                omitted_bytes: 0,
            }),
            progress: None,
        };
        // Claude's `Exit code N` line becomes the status; the rest is the
        // output in the output's ink, the command out of its wrapper.
        let failed = tool(
            ToolState::Failed("Exit code 1\nls: /missing: No such file or directory".into()),
            None,
        );
        let shell = output::shell(&failed);
        assert_eq!(shell.command, "ls /missing");
        assert_eq!(
            (shell.output, shell.exit, shell.failure),
            (
                Some("ls: /missing: No such file or directory"),
                Some(1),
                false
            )
        );
        // No code said: no status; the failure's own message reads in the
        // failure ink (claude/tools-expanded.png's `Blocked: …`).
        let bare = tool(ToolState::Failed("boom".into()), None);
        let bare = output::shell(&bare);
        assert_eq!(
            (bare.output, bare.exit, bare.failure),
            (Some("boom"), None, true)
        );
        // A success says nothing (Claude's), its output plain.
        let ok = tool(ToolState::Ok, Some("a\nb"));
        let ok = output::shell(&ok);
        assert_eq!(
            (ok.output, ok.exit, ok.failure),
            (Some("a\nb"), None, false)
        );
        let running = tool(ToolState::Running, None);
        let running = output::shell(&running);
        assert_eq!((running.output, running.exit), (None, None));
    }

    #[test]
    fn a_diff_pairs_its_changes_and_marks_the_words_that_changed() {
        assert_eq!(text::diff_body("+    let x = 1;"), "    let x = 1;");
        assert_eq!(text::diff_body("-\tfoo"), "\tfoo");
        assert_eq!(text::diff_body("  indented context"), " indented context");
        assert_eq!(
            text::diff_body("\\ No newline at end of file"),
            "\\ No newline at end of file"
        );
        assert_eq!(text::diff_body(""), "");
        assert_eq!(DiffKind::Removed.paint().sign, "-", "ASCII, like both CLIs");
        // The number column is `DIFF_NUMBER_CELLS` until a number outgrows it.
        assert_eq!(diff_number_cells(7), theme::DIFF_NUMBER_CELLS);
        assert_eq!(diff_number_cells(999), theme::DIFF_NUMBER_CELLS);
        assert_eq!(diff_number_cells(9_999), 5.5);
        // Word marks: the tokens left once the common leading and trailing
        // tokens go — whole identifiers, never a piece of one.
        assert_eq!(
            changed_words("let row = h(ROW_H);", "let row = h(ROW_LIVE_H);"),
            Some((12..17, 12..22))
        );
        assert_eq!(
            changed_words(
                "pub const RUNNING: u32 = 0x7fbf95;",
                "pub const RUNNING: u32 = 0x93cf8c;"
            ),
            Some((25..33, 25..33)),
            "a hex literal is one token, `0x` included"
        );
        // Past a common `if l`, the old side keeps its whole tokens (from
        // `Some`) and the new side, with none whole, its touched `live`.
        let old = "if let Some(summary) = facts.and_then(|f| f.summary.clone()) {";
        let (was, became) = changed_words(old, "if live {").expect("a pair");
        assert_eq!(
            &old[was],
            "Some(summary) = facts.and_then(|f| f.summary.clone())"
        );
        assert_eq!(&"if live {"[became], "live");
        assert_eq!(changed_words("abc", "xyz"), None, "the whole line changed");
        assert_eq!(changed_words("same", "same"), None);
        let diff = Diff {
            path: "src/nav.rs".into(),
            hunks: vec![ferrite_core::Hunk {
                old_start: 10,
                old_lines: 3,
                new_start: 10,
                new_lines: 3,
                lines: vec![
                    " fn a() {".into(),
                    "-    old();".into(),
                    "+    new();".into(),
                    "+    more();".into(),
                    " }".into(),
                ],
                section: None,
            }],
            added: 2,
            removed: 1,
        };
        let rows = diff_rows(&diff, 24);
        assert_eq!(rows.len(), 5, "a hunk naming no section draws no header");
        let mut named = diff.clone();
        named.hunks[0].section = Some("fn a".into());
        assert_eq!(
            diff_rows(&named, 24)[0],
            DiffRow::Hunk("@@ -10,3 +10,3 @@ fn a".into())
        );
        let side = |at: usize| match &rows[at] {
            DiffRow::Line(side) => side.clone(),
            row => panic!("a line: {row:?}"),
        };
        // The removed line, then the added lines it became, its changed
        // tokens marked against its likeliest partner.
        assert_eq!(side(1).body, "    old();");
        assert_eq!(side(1).words, Some(4..7));
        assert_eq!(side(2).body, "    new();");
        assert_eq!((side(3).body.as_str(), side(3).number), ("    more();", 12));
    }

    #[test]
    fn output_past_the_byte_cap_scrolls_in_its_viewport() {
        let lines = |n: usize| {
            (0..n)
                .map(|i| format!("line {i}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // Line count alone keeps output inline, where a transcript copy
        // sweep reaches it; only the byte cap moves it to the viewport.
        assert!(!text::output_scrolls(&lines(40)));
        assert_eq!(text::output_lines(&lines(40)), 40);
        assert!(text::output_scrolls(
            &"x".repeat(theme::OUTPUT_INLINE_BYTES + 1)
        ));
        assert_eq!(text::byte_size(512), "512 B");
        assert_eq!(text::byte_size(1_229), "1 KB");
        assert_eq!(text::byte_size(41 * 1024 + 300), "41 KB", "whole kilobytes");
        assert_eq!(text::byte_size(3 * 1024 * 1024), "3.0 MB");
    }

    /// A turn's end leads with the lexicon's own lowercase words; a
    /// finished one says nothing at its end (its fold says how long it
    /// worked, however quick).
    #[test]
    fn turn_ends_speak_the_lexicon() {
        use ferrite_core::transcript::TurnEnd;
        assert_eq!(TurnEnd::INTERRUPTED, theme::words::INTERRUPTED);
        assert_eq!(TurnEnd::FAILED, theme::words::FAILED);
        let end = |outcome, elapsed_ms| TurnEnd {
            outcome,
            elapsed_ms: Some(elapsed_ms),
            completed_at: Some("7:10 pm".into()),
            input_tokens: Some(1_260_000),
            output_tokens: Some(3_700),
        };
        use ferrite_core::TurnOutcome::*;
        use text::turn_stamp;
        assert_eq!(turn_stamp(&end(Completed, 100)), None);
        assert_eq!(turn_stamp(&end(Completed, 322_000)), None);
        assert_eq!(
            turn_stamp(&end(Interrupted, 100)).as_deref(),
            Some("You stopped after 0.1s")
        );
        assert_eq!(
            turn_stamp(&end(Error("API Error: 529 overloaded".into()), 100)).as_deref(),
            Some("failed \u{b7} 0.1s \u{b7} API Error: 529 overloaded")
        );
    }

    #[test]
    fn durations_read_at_the_comps_grammar() {
        assert_eq!(
            ferrite_core::progress::duration_label(Duration::from_millis(340)),
            "0.3s"
        );
        assert_eq!(
            ferrite_core::progress::duration_label(Duration::from_millis(8_200)),
            "8.2s"
        );
        assert_eq!(
            ferrite_core::progress::duration_label(Duration::from_secs(42)),
            "42s"
        );
        assert_eq!(
            ferrite_core::progress::duration_label(Duration::from_secs(134)),
            "2m14s"
        );
    }

    #[test]
    fn rate_limit_resets_read_as_wall_times_inside_their_window() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let after = |seconds: u64| Some(1_000_000 + seconds);
        let week = Duration::from_secs(7 * 86_400);

        let label = |at| reset_label(at, week, now).map(|label| label.to_string());
        assert_eq!(label(None), None, "an unreported reset reads nothing");
        assert_eq!(label(after(0)), None, "a reset due now is already past");
        let at = UNIX_EPOCH + Duration::from_secs(1_000_000 + 4 * 86_400);
        assert_eq!(
            label(after(4 * 86_400)),
            Some(format!(
                "Resets {}",
                ferrite_core::clock::day_label(at, now)
            ))
        );
        assert_eq!(
            label(Some(999_999)),
            None,
            "an elapsed or relative provider timestamp must not underflow"
        );
        assert_eq!(
            label(after(8 * 86_400)),
            None,
            "a value outside the window span is not guessed to be Unix seconds"
        );
    }

    /// The card's numbers are only as precise as they need to be.
    #[test]
    fn card_counts_read_compactly() {
        assert_eq!(compact_count(640), "640");
        assert_eq!(compact_count(1_500), "1.5k");
        assert_eq!(compact_count(2_000), "2k");
        assert_eq!(compact_count(64_000), "64k");
        assert_eq!(compact_count(124_400), "124k");
        assert_eq!(compact_count(200_000), "200k");
        assert_eq!(compact_count(1_000_000), "1M");
        assert_eq!(compact_count(1_200_000), "1.2M");
    }

    /// A run's state word is coloured only when it failed; the mark beside
    /// it carries the rest, in the one check vocabulary: green only while a
    /// run is going, a pass dim, never the ochre that means an agent waits.
    #[test]
    fn check_rows_colour_only_failure() {
        use components::CheckMark;
        for (state, detail, mark) in [
            (CheckState::Failing, "failure", CheckMark::Failed),
            (CheckState::Pending, "in_progress", CheckMark::Running),
            (CheckState::Pending, "queued", CheckMark::Queued),
            (CheckState::Passing, "success", CheckMark::Passed),
            (CheckState::Skipped, "skipped", CheckMark::Skipped),
        ] {
            assert_eq!(check_mark(state, detail), mark, "{state:?} {detail}");
        }
        assert_eq!(CheckMark::Failed.word_ink(), DANGER);
        assert_eq!(CheckMark::Running.ink(), OK);
        assert_eq!(CheckMark::Passed.ink(), TEXT_2);
        for mark in [
            CheckMark::Running,
            CheckMark::Queued,
            CheckMark::Passed,
            CheckMark::Skipped,
        ] {
            assert_eq!(mark.word_ink(), TEXT_2, "{mark:?}");
            assert_ne!(mark.ink(), WARN, "{mark:?}");
        }
        // A run's word is the lexicon's, lowercase, whatever the forge said.
        for (state, detail, word) in [
            (CheckState::Failing, "failure", "failed"),
            (CheckState::Failing, "timed_out", "failed"),
            (CheckState::Pending, "in_progress", "running"),
            (CheckState::Pending, "queued", "queued"),
            (CheckState::Pending, "waiting", "queued"),
            (CheckState::Passing, "success", "passed"),
            (CheckState::Skipped, "skipped", "skipped"),
            (CheckState::Skipped, "neutral", "skipped"),
            (CheckState::Failing, "cancelled", "cancelled"),
        ] {
            assert_eq!(check_word(state, detail), word, "{state:?} {detail}");
        }
    }

    /// What the nav row's state word reads from each state: a pending
    /// request is what needs you, a red suite counts its failures, and
    /// idle, or a finish already seen, says nothing.
    #[test]
    fn each_state_says_its_word() {
        use theme::words;
        let failing = WallCard {
            failing_count: Some(2),
            ..Default::default()
        };
        let word = |state, kind, unread| state_word(state, kind, &failing, None, unread);
        assert_eq!(word(WallState::Idle, None, false), None, "idle says nothing");
        assert_eq!(
            word(WallState::Done, None, false),
            None,
            "a finish already seen says nothing"
        );
        assert_eq!(
            word(WallState::Done, None, true),
            Some(HeadSlot::Done),
            "a finish not yet seen is done"
        );
        assert_eq!(
            word(WallState::Failing, None, false),
            Some(HeadSlot::Failing(Some(2)))
        );
        assert_eq!(
            word(WallState::Decision, None, false),
            Some(HeadSlot::NeedsYou(words::APPROVAL))
        );
        assert_eq!(
            word(WallState::Working, Some(words::QUESTION), false),
            Some(HeadSlot::NeedsYou(words::QUESTION)),
            "a request pending anywhere needs you"
        );
        assert_eq!(word(WallState::Blocked, None, false), Some(HeadSlot::Failed));
        assert_eq!(word(WallState::Parked, None, false), Some(HeadSlot::Parked));
    }

    /// #11: import is offered exactly while a Thread has no conversation —
    /// at rest, with nothing in its transcript but Ferrite's own notices
    /// and bookkeeping. The first prompt retires the offer; a refused pick
    /// (a Notice) does not.
    #[test]
    fn import_is_offered_only_while_the_thread_has_no_conversation() {
        assert!(!offers_import(None), "a parked Pane offers nothing");

        let mut fresh = Transcript::default();
        assert!(offers_import(Some(&fresh)));
        fresh.apply(Input::Notice("cannot import x: not a session file".into()));
        fresh.apply(Input::Revived);
        assert!(
            offers_import(Some(&fresh)),
            "Ferrite's own out-of-band lines keep the door open"
        );
        fresh.apply(Input::Prompt("hello".into()));
        assert!(
            !offers_import(Some(&fresh)),
            "the first prompt is a conversation"
        );

        let mut streaming = Transcript::default();
        streaming.apply(Input::Event(SessionEvent::TextDelta { text: "x".into() }));
        assert!(!offers_import(Some(&streaming)), "not at rest");
    }

    /// The queue strip counts what waits, Claude's words.
    #[test]
    fn the_queue_strip_counts_its_messages() {
        assert_eq!(queued_count(1), "1 message queued");
        assert_eq!(queued_count(3), "3 messages queued");
    }

    /// The footer ring reads the fullest account window, and nothing when
    /// the provider reports none.
    #[test]
    fn the_usage_ring_reads_the_fullest_plan_window() {
        use ferrite_core::transcript::RateLimits;
        use ferrite_core::RateLimitWindow;
        let window = |used_fraction| RateLimitWindow {
            used_fraction,
            resets_at: None,
        };
        assert_eq!(plan_usage_fraction(RateLimits::default()), None);
        assert_eq!(
            plan_usage_fraction(RateLimits {
                five_hour: Some(window(0.2)),
                weekly: Some(window(0.6)),
            }),
            Some(0.6)
        );
        assert_eq!(
            plan_usage_fraction(RateLimits {
                five_hour: Some(window(1.4)),
                weekly: None,
            }),
            Some(1.0),
            "clamped"
        );
    }

    /// Claude's three placeholders: the first prompt (a draft's, an empty
    /// Thread's), a running turn's keys, and else the way to the commands —
    /// a Decision and a closed Session included, since the line still
    /// takes typing. Once a prediction lands, it shows verbatim as the
    /// operator's own next line. None ends in an ellipsis.
    #[test]
    fn the_placeholder_says_what_the_pane_is_waiting_on() {
        let empty = Transcript::default();
        assert_eq!(
            placeholder(false, false, Some(&empty), None).text(),
            "Ask anything. @ files, $ skills, / commands",
            "an empty Thread asks for its first prompt, as a draft does"
        );
        let mut live = Transcript::default();
        live.apply(Input::Prompt("fix the decoder".into()));
        live.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        }));
        assert_eq!(
            placeholder(false, false, Some(&live), None).text(),
            "Ask anything. @ files, $ skills, / commands"
        );
        assert_eq!(
            placeholder(true, false, Some(&live), None).text(),
            "Ask anything. @ files, $ skills, / commands"
        );
        let mut running = Transcript::default();
        running.apply(Input::Prompt("fix the decoder".into()));
        running.apply(Input::Event(SessionEvent::TextDelta {
            text: "Looking".into(),
        }));
        assert_eq!(
            placeholder(false, false, Some(&running), None).text(),
            "\u{21b5} to steer this turn"
        );

        let mut closed = Transcript::default();
        closed.apply(Input::Prompt("fix the decoder".into()));
        closed.apply(Input::Event(SessionEvent::Closed {
            reason: "the CLI exited".into(),
        }));
        assert_eq!(
            placeholder(false, false, Some(&closed), None).text(),
            "Ask anything. @ files, $ skills, / commands"
        );
        assert_eq!(
            placeholder(false, true, None, None).text(),
            "Ask anything. @ files, $ skills, / commands"
        );

        // A landed prediction is the line, verbatim and unadorned — it is a
        // draft of the next prompt, not a description of one.
        let mut answered = Transcript::default();
        answered.apply(Input::Prompt("fix the decoder".into()));
        answered.apply(Input::Event(SessionEvent::TextDelta {
            text: "Fixed it.".into(),
        }));
        answered.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        }));
        assert_eq!(
            placeholder(false, false, Some(&answered), Some("Run the tests")).head,
            "Run the tests"
        );
        // A Decision and a dead Session both outrank it.
        assert_eq!(
            placeholder(true, false, Some(&answered), Some("Run the tests")).text(),
            "Ask anything. @ files, $ skills, / commands"
        );
        assert_eq!(
            placeholder(false, false, Some(&closed), Some("Run the tests")).text(),
            "Ask anything. @ files, $ skills, / commands"
        );

        // No line names a message or ends in an ellipsis.
        for ghost in [
            placeholder(false, false, Some(&live), None),
            placeholder(true, false, Some(&live), None),
            placeholder(false, false, Some(&running), None),
            placeholder(false, false, Some(&closed), None),
            placeholder(false, true, None, None),
        ] {
            let text = ghost.text();
            assert!(!text.contains("message"), "{text}");
            assert!(!text.ends_with('\u{2026}'), "{text}");
        }
    }

    // ---- WP-A tests (append above the end line)
    // (end WP-A)

    // ---- WP-B tests (append above the end line)
    // (end WP-B)

    // ---- WP-C tests (append above the end line)
    // (end WP-C)

    // ---- WP-D tests (append above the end line)
    /// The height budget leaves the Pane its majority whatever the Composer
    /// holds.
    #[test]
    fn the_fixed_height_follows_the_composer_tokens() {
        // A tall Pane shows every editor row; a short one keeps its
        // majority.
        assert_eq!(composer_row_limit(900., 0), crate::composer::MAX_ROWS);
        let limit = composer_row_limit(300., 0) as f32;
        assert!(
            composer_fixed_height() + limit * theme::COMPOSER_ROW_H
                <= 300. * theme::COMPOSER_MAX_PANE_FRACTION
        );
        // The queue is a 44px row per message and its 8 gap.
        assert_eq!(composer_queue_height(900., 0), 0.);
        // A row per message, up to the rows it shows; more scroll.
        assert_eq!(
            composer_queue_height(900., 1),
            theme::HEAD + theme::S4
        );
        assert_eq!(
            composer_queue_height(900., 2),
            2. * theme::HEAD + theme::S4
        );
        assert_eq!(
            composer_queue_height(900., 9),
            theme::QUEUE_ROWS_SHOWN as f32 * theme::HEAD + theme::S4
        );
    }

    /// The ctx meter fills green, then yellow, then red.
    #[test]
    fn the_ctx_meter_fills_by_state() {
        assert_eq!(ctx_meter_ink(0.32), OK);
        assert_eq!(ctx_meter_ink(0.61), WARN);
        assert_eq!(ctx_meter_ink(0.90), DANGER);
    }

    /// Usage is neutral until it runs tight: colour is state.
    #[test]
    fn usage_reads_neutral_until_it_runs_tight() {
        assert_eq!(usage_ink(0.62), TEXT);
        assert_eq!(usage_ink(0.79), TEXT);
        assert_eq!(usage_ink(theme::USAGE_TIGHT), WARN);
        assert_eq!(usage_ink(0.9), WARN);
        assert_eq!(usage_ink(0.95), WARN);
        assert_eq!(usage_ink(1.0), WARN);
        assert_eq!(theme::USAGE_TIGHT, 0.80);
    }

    /// Past the warning the foot's meter turns the state's ink, while the
    /// category segments the Context tab draws keep the inks its legend
    /// shows.
    #[test]
    fn past_the_warning_only_the_foot_recolours() {
        let details = ferrite_core::ContextDetails {
            categories: vec![
                ferrite_core::ContextCategory {
                    name: "System prompt".into(),
                    tokens: 30_000,
                },
                ferrite_core::ContextCategory {
                    name: "Messages".into(),
                    tokens: 100_000,
                },
            ],
            ..Default::default()
        };
        let foot = context_meter_segments(130_000, 200_000, Some(&details));
        assert!(foot.iter().all(|(ink, _)| *ink == ctx_meter_ink(0.65)));
        let tab = context_segments(&details.categories, 200_000);
        assert_eq!(tab[0].0, category_ink("System prompt"));
        assert_eq!(tab[1].0, category_ink("Messages"));
    }

    /// Claude's breakdown, as the owner's panel read it with no window
    /// reported: each share is of the 400k window, as `/context` shows it,
    /// which Free space completes; never of the categories alone.
    #[test]
    fn context_shares_are_of_the_window_free_space_completes() {
        let categories: Vec<_> = [
            ("System prompt", 1_800),
            ("System tools", 8_500),
            ("MCP tools", 2_500),
            ("MCP server instructions", 1_900),
            ("Memory files", 300),
            ("Skills", 8_900),
            ("Messages", 109_000),
            ("Autocompact buffer", 33_000),
            ("Free space", 234_100),
            ("MCP tools (deferred)", 21_000),
            ("System tools (deferred)", 33_000),
        ]
        .into_iter()
        .map(|(name, tokens)| ferrite_core::ContextCategory {
            name: name.into(),
            tokens,
        })
        .collect();
        assert_eq!(usage::context_window(None, &categories), Some(400_000));
        assert_eq!(
            usage::context_window(Some(1_000_000), &categories),
            Some(1_000_000),
            "a reported window stands"
        );
        assert_eq!(
            usage::context_window(None, &categories[..8]),
            None,
            "without Free space the window is unknown, never guessed"
        );
        let segments = context_segments(&categories, 400_000);
        let messages = segments[6].1;
        assert!((messages - 0.2725).abs() < 1e-4, "{messages}");
        assert!(segments.iter().map(|(_, share)| share).sum::<f32>() <= 1.);
    }

    // (end WP-D)

    // ---- WP-E tests (append above the end line)
    // (end WP-E)

    // ---- WP-F tests (append above the end line)
    // (end WP-F)

    // ---- WP-G tests (append above the end line)
    // (end WP-G)
}

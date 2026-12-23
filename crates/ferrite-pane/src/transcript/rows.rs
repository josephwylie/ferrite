//! Stable, owned semantic rows for the transcript virtual list.
//!
//! The Pane supplies the pages of Blocks it holds. This module neither
//! decides history retention nor renders a row; it only preserves the
//! identities a `ListState` needs to reconcile changing transcript content.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use ferrite_core::transcript::{Block, BlockId, Body};
use gpui::SharedString;

use super::pages::{self, Page};
use super::runs::{stand, stands_otherwise};
use super::splice::RowDelta;
use super::stretch::{seams, working_agent_above, Assembly, Facts, LastTurn, Live, Loose, ShapeChange, Stretch};
use super::turns::Fold;
use super::{ParentLink, TranscriptTail, Unread};
use crate::pane::{AgentFaces, DisclosureId, TurnHeading, WorkingTail};

/// A stable semantic-row identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowId {
    /// An adjacent native Markdown answer, named by its original run.
    Markdown(BlockId),
    /// One transcript block: a prompt, a tool call, a note.
    Block(BlockId),
    /// A run of routine calls folded under one summary, named by its first
    /// call's block: the run grows at its tail, so the name holds.
    Group(BlockId),
    /// The running turn's header (`Working for 11m 24s`), under its prompt.
    Working,
    /// A settled turn's fold (`Worked for 24m 55s ›`), or a steer's
    /// (`Continued for …`), named by the prompt it stands under.
    TurnFold(BlockId),
    /// The running turn's live row at its tail (`Running sed`, `Thinking`),
    /// or the starting line when no turn runs.
    LiveTail,
    /// A long thread's date divider, before the first prompt of a new day,
    /// named by that prompt's block.
    Divider(BlockId),
    /// A message on its way to the agent, by its id in the queue.
    Unread(Rc<str>),
    /// What a package appends after the last row (the pending Decision).
    Tail,
    /// Over the first row, when earlier history is not shown.
    Boundary,
    /// The Thread on another machine that delegated this one, over the
    /// rows (and under the boundary, as T3's header holds it).
    Parent,
}

/// What a row is, for the gap table: derived once in `project`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowKind {
    Prompt,
    /// A prompt the Server sent on its own (`Block::wake`): T3's
    /// notification, a work row that opens a turn as a prompt does.
    Wake,
    /// Agent prose. `narration`: more work follows it in its turn, so it
    /// is the agent talking while it works (in the answer's ink, with no
    /// actions); the turn's last prose, with no work after it, is its
    /// answer.
    Answer {
        narration: bool,
    },
    /// One tool call.
    Activity,
    /// Two or more routine calls in a row, folded under one summary
    /// (`Ran 4 commands, read 1 file`). It spaces as a call does.
    Group,
    /// Two or more agents started together, drawn as agent steps under
    /// one row (`3 subagents`): work, but no step, so it stands apart from
    /// the steps around it, as the prototype's agents are a `.steps` block
    /// of their own.
    Agents,
    Reasoning,
    Notice,
    /// A decision record or a revival note: it hangs on an elbow under the
    /// row it answers.
    Meta,
    /// The elbow note that a turn was interrupted or failed, hung under
    /// the row before it. A completed turn's end draws nothing: its fold
    /// says how long it worked.
    TurnEnd,
    /// An agent's visual: its call line and the page. It spaces as a
    /// diffed call does: a line above and below it, so the page never sits
    /// flush against the calls around it.
    Visual,
    /// The running turn's header, under its prompt (`Working for 11m
    /// 24s`): the row its fold takes once it settles.
    Working,
    /// A settled turn's fold, or a steer's segment's, under its prompt.
    TurnFold,
    /// The live row at a running turn's tail: it spaces as the work does.
    LiveTail,
    /// A message on its way to the agent (`RowShape::unread`): it spaces as
    /// the prompt it becomes.
    Unread,
    /// The tail row (the Decision), a line under the row before it.
    Tail,
    /// A date divider between turns on different days: a turn's gap above
    /// it, a line between it and its day's first prompt.
    Divider,
    /// A context compaction's divider (T3's): never folded, and it breaks
    /// a run of work.
    Compaction,
    /// A turn's next-steps box, while its steps are on offer
    /// (`ferrite_core::next_steps::offered`).
    NextSteps,
    /// The line over the first row that says earlier history is not shown
    /// (`RowShape::earlier`): a divider's neighbour, like a compaction.
    Boundary,
    /// A Delegate's `Delegate of …` divider (`RowShape::parent`), spaced as
    /// a date divider is.
    Parent,
}

impl RowKind {
    /// Whether the presentation adds the row after the transcript's newest,
    /// so it is not the content that follows what came before it.
    pub(super) fn trails(self) -> bool {
        matches!(self, Self::Working | Self::LiveTail | Self::Unread | Self::Tail)
    }

    pub(super) fn of(block: &Block) -> Self {
        match &block.body {
            Body::Prompt(_) => Self::Prompt,
            Body::Tool(_) => Self::Activity,
            Body::Visual(_) => Self::Visual,
            Body::NextSteps(_) => Self::NextSteps,
            Body::Thinking(_) => Self::Reasoning,
            Body::Notice(_) => Self::Notice,
            Body::Meta(_) => Self::Meta,
            Body::TurnEnd(_) => Self::TurnEnd,
            Body::Compaction(_) => Self::Compaction,
            // Prose and code always carry their Markdown, which `project`
            // gives an answer row of its own.
            Body::Paragraph { .. }
            | Body::Heading { .. }
            | Body::Bullet { .. }
            | Body::Code { .. } => Self::Answer { narration: false },
        }
    }
}

/// The space above a row, from the row before it (`None`: the first row,
/// on the body's top padding, `RowShape::top_pad`), its own kind and the
/// answer size `reading`: the transcript's one table of vertical rhythm,
/// the prototype's at Standard and scaling with the reading size. Blocks
/// stand `S7` apart (`.tx`). A prompt and a turn's answer carry that `S7`
/// at their own foot (`TranscriptView::foot`), where their actions hang
/// under the pointer, so the row after them stands flush. Steps touch.
/// Inside an opened fold (`.work`, `folded`) a turn's narration, visuals,
/// agents started together and steps stand `S5` apart; in the running
/// turn they are blocks of the column, `S7` apart. A row that answers the
/// one above it (a decision record, an interrupted or failed turn's end)
/// sits flush under it.
pub(crate) fn gap_before(previous: Option<RowKind>, kind: RowKind, folded: bool, reading: f32) -> f32 {
    use ferrite_ui::theme;
    use RowKind::*;
    let pad = |step| theme::tx_scaled(step, reading);
    let Some(previous) = previous else {
        return 0.;
    };
    let step = |kind| matches!(kind, Activity | Group | Reasoning | Notice);
    let work = |kind| step(kind) || matches!(kind, Answer { narration: true } | Visual | Agents);
    match (previous, kind) {
        (_, TurnEnd | Meta) | (Prompt | Unread | Answer { narration: false }, _) => 0.,
        (previous, kind) if step(previous) && step(kind) => 0.,
        (previous, kind) if folded && work(previous) && work(kind) => pad(theme::S5),
        _ => pad(theme::S7),
    }
}

/// What a projection reads besides the blocks: the body's top padding, the
/// rows the presentation adds and the call a pending Decision gates (hidden
/// while it waits).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RowShape {
    /// Room over the first row (`S6` in Solo, `S5` on a
    /// board).
    pub top_pad: f32,
    /// The running turn's header (`Working for …`), while a turn runs.
    pub working: Option<TurnHeading>,
    /// The live row at the tail: the running turn's live step, or the
    /// starting line.
    pub live: Option<WorkingTail>,
    pub open: Open,
    /// The messages on their way to the agent, oldest first: under the
    /// running turn that is to take them, over a line that says an agent is
    /// starting.
    pub unread: Vec<Unread>,
    /// The row after the last (the pending Decision).
    pub tail: Option<TranscriptTail>,
    pub pending_call: Option<String>,
    /// Earlier history exists that these blocks do not hold: a boundary
    /// row heads the window.
    pub earlier: Option<crate::transcript::Earlier>,
    /// A Thread on another machine delegated this one: its divider heads
    /// the rows (`TranscriptPresentation::parent`).
    pub parent: Option<ParentLink>,
    /// The agents its calls started: a call takes on its agent's standing
    /// (`stand`), and a `delegate_task` call a Delegate answers for folds as
    /// agents do, where any other is an ordinary call.
    pub agents: AgentFaces,
    /// The Thread's checkout, which the paths of calls and prose are read
    /// against.
    pub workspace: Option<PathBuf>,
    /// The next-steps boxes a step was pressed on, by call: spent, they
    /// draw no row while the step's prompt is on its way.
    pub spent: BTreeSet<String>,
}

/// What stands open of what hides rows: the folds (`DisclosureId::Turn`)
/// and the running turn's trailing work (`TranscriptRows::live_anchor`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Open {
    These(HashSet<DisclosureId>),
    /// Every one: each block that ever draws has its row.
    All,
}

impl Default for Open {
    fn default() -> Self {
        Self::These(HashSet::new())
    }
}

impl Open {
    pub(super) fn holds(&self, id: &DisclosureId) -> bool {
        match self {
            Self::These(open) => open.contains(id),
            Self::All => true,
        }
    }
}

/// One renderable transcript unit. Its blocks are owned so a list callback
/// does not borrow the transient slice passed to [`TranscriptRows::reconcile`].
///
/// Everything a row draws is in its equality — its gap included — so a row
/// whose neighbour changed its spacing is a changed row, re-measured by
/// reconcile and never per frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TranscriptRow {
    pub(super) id: RowId,
    pub(super) blocks: Rc<[Block]>,
    pub(super) source: Option<Rc<str>>,
    /// An answer's `source` with its path targets made links
    /// (`file_links::link_targets`).
    pub(super) linked: Option<SharedString>,
    /// When the turn an answer ends finished, when core observed it.
    pub(super) finished: Option<String>,
    pub(super) kind: RowKind,
    pub(super) gap: f32,
    /// What a row the presentation adds draws.
    pub(super) held: Option<Held>,
    /// A fold row's label and hover time.
    pub(super) fold: Option<Rc<Fold>>,
}

/// What a row the presentation adds draws, taken from the shape it was
/// projected from: the running turn's header and live row, the messages it
/// has not read, the Decision after the last row, and the divider of the
/// Thread that delegated this one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Held {
    Heading(TurnHeading),
    Live(WorkingTail),
    Unread(Unread),
    Tail(TranscriptTail),
    Parent(ParentLink),
}

impl TranscriptRow {
    pub(super) fn new(id: RowId, blocks: Vec<Block>, kind: RowKind) -> Self {
        Self {
            id,
            blocks: blocks.into(),
            source: None,
            linked: None,
            finished: None,
            kind,
            gap: 0.,
            held: None,
            fold: None,
        }
    }

    /// A row the presentation adds.
    pub(super) fn added(id: RowId, kind: RowKind, held: Held) -> Self {
        Self {
            held: Some(held),
            ..Self::new(id, Vec::new(), kind)
        }
    }

    pub(super) fn working(heading: &TurnHeading) -> Self {
        Self::added(RowId::Working, RowKind::Working, Held::Heading(heading.clone()))
    }

    /// Stable identity used by list reconciliation and element keys.
    pub(crate) fn id(&self) -> &RowId {
        &self.id
    }

    /// The exact retained blocks belonging to this semantic row.
    pub(crate) fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Joined Markdown source for an answer row, preserving native parser input.
    pub(crate) fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// The answer's source as its row draws it and copy reads it.
    pub(crate) fn linked(&self) -> Option<&SharedString> {
        self.linked.as_ref()
    }

    /// The time among an answer's actions (`7:31 pm`).
    pub(crate) fn finished(&self) -> Option<&str> {
        self.finished.as_deref()
    }

    /// What the row is, for the gap table and the prompt jumps.
    pub(crate) fn kind(&self) -> RowKind {
        self.kind
    }

    /// The space above this row (`gap_before`).
    pub(crate) fn gap(&self) -> f32 {
        self.gap
    }

    /// What a fold row says; `None` for any other row.
    pub(crate) fn fold(&self) -> Option<&Fold> {
        self.fold.as_deref()
    }

    /// What the row draws, when the presentation adds it.
    pub(crate) fn held(&self) -> Option<&Held> {
        self.held.as_ref()
    }
}

/// The owned row snapshot a virtual-list callback reads.
#[derive(Clone, Debug, Default)]
pub(crate) struct TranscriptRows {
    rows: Rc<[Rc<TranscriptRow>]>,
    /// The indices of the visual rows, for the per-layout reach pass.
    visuals: Rc<[usize]>,
    pub(super) projected: Rc<Projected>,
}

/// What the rows were projected from, and the stretches of it they came in,
/// top down (`pages`).
#[derive(Debug, Default)]
pub(super) struct Projected {
    pages: Vec<Page>,
    shape: RowShape,
    reading: f32,
    pub(super) stretches: Vec<Rc<Stretch>>,
    /// The running turn's prompt, when it is held.
    running: Option<BlockId>,
}

impl TranscriptRows {
    /// Project `pages` of Blocks, oldest first, into semantic rows, spaced
    /// for answers at `reading` px.
    #[cfg(test)]
    pub(crate) fn new(pages: impl Pages, shape: &RowShape, reading: f32) -> Self {
        let mut rows = Self::default();
        rows.reconcile(pages, shape, reading);
        rows
    }

    /// The indices of the rows that are visuals.
    pub(crate) fn visual_rows(&self) -> &[usize] {
        &self.visuals
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn rows(&self) -> &[Rc<TranscriptRow>] {
        &self.rows
    }

    /// Where the row named `id` stands now, looked for from the newest.
    pub(crate) fn position(&self, id: &RowId) -> Option<usize> {
        self.rows.iter().rposition(|row| row.id() == id)
    }

    pub(crate) fn get(&self, index: usize) -> Option<&Rc<TranscriptRow>> {
        self.rows.get(index)
    }

    /// The Blocks the rows are projected from, oldest first.
    pub(crate) fn blocks(&self) -> impl DoubleEndedIterator<Item = &Block> {
        self.projected.pages.iter().flat_map(|page| page.blocks.iter())
    }

    pub(crate) fn oldest(&self) -> Option<BlockId> {
        self.blocks().next().map(|block| block.id)
    }

    pub(crate) fn pages(&self) -> Vec<Arc<[Block]>> {
        self.projected.pages.iter().map(|page| page.blocks.clone()).collect()
    }

    /// The running turn's prompt, when it is held.
    pub(crate) fn running(&self) -> Option<BlockId> {
        self.projected.running
    }

    /// What the live row opens, keying the running turn's trailing work: its
    /// first call's group (`DisclosureId::Group`, the group it settles into),
    /// or with no call there, its first thought's `DisclosureId::Live`.
    pub(crate) fn live_anchor(&self) -> Option<&DisclosureId> {
        self.live()?.anchor.as_ref()
    }

    fn live(&self) -> Option<&Live> {
        self.projected.stretches.last()?.live.as_ref()
    }

    /// The Blocks the fold under `prompt` hides while shut.
    pub(crate) fn folded_under(&self, prompt: BlockId) -> &[BlockId] {
        let mut folds = self.projected.stretches.iter().flat_map(|stretch| &stretch.folds);
        folds.find(|fold| fold.prompt == prompt).map_or(&[], |fold| &fold.hidden)
    }

    /// The disclosure that hides each block while shut: its turn's fold, or
    /// the running turn's live row. What a find opens to show a hit in it.
    pub(crate) fn hidden_by(&self) -> HashMap<BlockId, DisclosureId> {
        let folds = self.projected.stretches.iter().flat_map(|stretch| &stretch.folds);
        let mut hidden: HashMap<BlockId, DisclosureId> = folds
            .flat_map(|fold| fold.hidden.iter().map(|block| (*block, DisclosureId::Turn(fold.prompt))))
            .collect();
        if let Some(Live { work, anchor: Some(anchor) }) = self.live() {
            hidden.extend(work.iter().map(|block| (block.id, anchor.clone())));
        }
        hidden
    }

    /// Project `pages` again, keeping the rows of every stretch of them that
    /// reads nothing new and pointer identity for the other rows that did not
    /// change.
    ///
    /// The returned splices are applied in order to the old list. Existing
    /// rows whose content changed are named in their final indices for lazy
    /// height invalidation.
    pub(crate) fn reconcile(&mut self, pages: impl Pages, shape: &RowShape, reading: f32) -> RowDelta {
        let before = self.projected.clone();
        let mut pages = pages.into_pages();
        if let Some(newest) = pages.last_mut().filter(|newest| newest.iter().any(|block| stands_otherwise(block, shape))) {
            Arc::make_mut(newest).iter_mut().for_each(|block| stand(block, shape));
        }
        let pages = Page::read(pages, &before.pages);
        let newest = pages.last().map(|page| page.blocks.clone()).unwrap_or_default();
        let sources = pages::stretches(&pages, shape);

        // The last stretch is always projected: what streams is there.
        let (_, settled) = sources.split_last().expect("there is always a stretch");
        let mut kept: Vec<Option<Rc<Stretch>>> = settled
            .iter()
            .map(|source| before.stretches.iter().find(|old| old.source == *source).cloned())
            .chain([None])
            .collect();
        let facts: Vec<Facts> = sources
            .iter()
            .zip(&kept)
            .map(|(source, old)| old.as_ref().map_or_else(|| Facts::of(source), |old| old.facts.clone()))
            .collect();
        let running = shape.working.as_ref().and_then(|_| {
            match facts.iter().rev().find_map(|facts| facts.turn)? {
                LastTurn::Open(prompt) => Some(prompt),
                LastTurn::Ended => None,
            }
        });
        let seams = seams(&facts, shape, running);

        // Kept: the same Blocks, between the same neighbours, under a shape
        // that differs in nothing they hold.
        let change = ShapeChange::between(&before.shape, shape);
        for ((old, seam), facts) in kept.iter_mut().zip(&seams).zip(&facts) {
            let stands = |old: &Rc<Stretch>| {
                before.reading == reading
                    && old.seam.stands_for(seam, facts)
                    && !change.reaches(&old.source)
            };
            *old = old.take().filter(stands);
        }
        let mut loose = Loose::default();
        for old in &before.stretches {
            if !kept.iter().flatten().any(|kept| Rc::ptr_eq(kept, old)) {
                loose.add(&old.rows, Some(&old.context));
            }
        }
        let heads = |row: &&Rc<TranscriptRow>| matches!(row.kind, RowKind::Boundary | RowKind::Parent | RowKind::Working);
        loose.add(self.rows.iter().take_while(heads), None);
        loose.add(self.rows.iter().rev().take_while(|row| row.kind.trails()), None);

        let mut rows = Assembly { rows: Vec::new(), shape, reading, loose: &loose };
        rows.head(running);
        let mut visuals = Vec::new();
        let mut stretches: Vec<Rc<Stretch>> = Vec::with_capacity(sources.len());
        for (((source, mut seam), facts), kept) in sources.into_iter().zip(seams).zip(facts).zip(kept) {
            if seam.last && !matches!(facts.turn, Some(LastTurn::Open(_))) {
                seam.agent_above = working_agent_above(&stretches);
            }
            let mut stretch = kept.unwrap_or_else(|| {
                Rc::new(Stretch::project(source, seam, facts, shape, reading, &newest, &loose))
            });
            visuals.extend(stretch.visuals.iter().map(|at| rows.rows.len() + at));
            rows.stretch(&mut stretch);
            stretches.push(stretch);
        }
        rows.tail(stretches.last().map_or(&[], |last| last.live_blocks()));

        let next = rows.rows;
        let delta = RowDelta::between(&self.rows, &next);
        self.rows = next.into();
        self.visuals = visuals.into();
        self.projected = Rc::new(Projected {
            pages,
            shape: shape.clone(),
            reading,
            stretches,
            running,
        });
        delta
    }
}

/// What the rows are projected from: pages, or (in tests) one slice of
/// Blocks.
pub(crate) trait Pages {
    fn into_pages(self) -> Vec<Arc<[Block]>>;
}

impl Pages for Vec<Arc<[Block]>> {
    fn into_pages(self) -> Vec<Arc<[Block]>> {
        self
    }
}

#[cfg(test)]
impl Pages for &[Block] {
    fn into_pages(self) -> Vec<Arc<[Block]>> {
        vec![self.into()]
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::transcript::runs::gated;
    use crate::transcript::splice::RowSplice;
    use ferrite_core::{
        transcript::{Input, Transcript},
        SessionEvent,
    };

    /// Answers at the Standard reading size.
    pub(crate) const READING: f32 = ferrite_ui::theme::T_MD;

    pub(crate) fn shape() -> RowShape {
        RowShape::default()
    }

    pub(crate) fn open(id: DisclosureId) -> Open {
        Open::These([id].into())
    }

    /// A pending Decision after the last row, `key` its draw's.
    pub(crate) fn decision(key: u64) -> TranscriptTail {
        use gpui::IntoElement as _;
        TranscriptTail {
            key,
            render: Rc::new(|_, _| gpui::div().into_any_element()),
        }
    }

    pub(crate) fn text(transcript: &mut Transcript, text: &str) {
        transcript.apply(Input::Event(SessionEvent::TextDelta { text: text.into() }));
    }

    pub(crate) fn prompt(transcript: &mut Transcript, text: &str) {
        transcript.apply(Input::Prompt(text.into()));
    }

    fn tool(transcript: &mut Transcript, id: &str) {
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: "Read".into(),
            input: serde_json::json!({}),
        }));
    }

    fn edit(transcript: &mut Transcript, id: &str, path: &str) {
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: "Edit".into(),
            input: serde_json::json!({ "file_path": path }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: id.into(),
            output: String::new(),
            is_error: false,
            result: ferrite_core::ToolResult::FileEdit {
                path: path.into(),
                hunks: vec![ferrite_core::Hunk {
                    old_start: 1,
                    old_lines: 1,
                    new_start: 1,
                    new_lines: 1,
                    lines: vec!["-a".into(), "+b".into()],
                    section: None,
                }],
            },
        }));
    }

    pub(crate) fn bash(transcript: &mut Transcript, id: &str) {
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "cargo test" }),
        }));
    }

    fn kinds(transcript: &Transcript, shape: &RowShape) -> Vec<RowKind> {
        TranscriptRows::new(transcript.blocks(), shape, READING)
            .rows()
            .iter()
            .map(|row| row.kind())
            .collect()
    }

    /// Earlier history the window does not hold is said above its first
    /// row, and only then.
    #[test]
    fn a_boundary_row_heads_a_window_that_starts_after_the_thread_did() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "Done.\n\n");
        let earlier = RowShape {
            earlier: Some(crate::transcript::Earlier { copyable: true }),
            ..shape()
        };
        assert_eq!(kinds(&transcript, &earlier)[..2], [Boundary, Prompt]);
        assert_eq!(kinds(&transcript, &shape())[0], Prompt);
    }

    /// A Delegate's divider heads its rows, under the boundary when there
    /// is one (T3's header: the history control, then `Subagent of`).
    #[test]
    fn a_delegates_divider_heads_its_rows() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        let delegated = RowShape {
            parent: Some(crate::transcript::ParentLink {
                title: "Ship it".into(),
                machine: "pc".into(),
                opens: true,
            }),
            ..shape()
        };
        assert_eq!(kinds(&transcript, &delegated)[..2], [Parent, Prompt]);
        let both = RowShape {
            earlier: Some(crate::transcript::Earlier { copyable: false }),
            ..delegated
        };
        assert_eq!(kinds(&transcript, &both)[..3], [Boundary, Parent, Prompt]);
    }

    /// A `delegate_task` call folds with the calls that act until its
    /// Delegate answers for it, then with the agents.
    #[test]
    fn a_delegate_call_joins_the_agents_once_it_started_one() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        call(&mut transcript, "a", "mcp__ferrite__delegate_task");
        call(&mut transcript, "b", "mcp__ferrite__delegate_task");
        call(&mut transcript, "c", "Bash");
        assert_eq!(kinds(&transcript, &shape()), [Prompt, Group]);
        let mut started = shape();
        for call in ["a", "b"] {
            let face = crate::pane::AgentFace {
                run: crate::pane::AgentRun::Running,
                summary: None,
                result: None,
                clock: None,
                on: None,
            };
            started.agents.insert(call.into(), face);
        }
        assert_eq!(kinds(&transcript, &started), [Prompt, Agents, Activity]);
    }

    /// The running turn's shape: its header under its prompt, its live row
    /// at its tail.
    pub(crate) fn running() -> RowShape {
        RowShape {
            working: Some(TurnHeading::reading("1s")),
            live: Some(WorkingTail::starting(2)),
            ..shape()
        }
    }

    /// While a turn runs, its header stands under its prompt and the call
    /// in flight is one live row at its tail (the running call is no longer
    /// hidden: the live row is it), its settled run-mates over it. Opened,
    /// the work shows above the live row; prose ends the trailing work, and
    /// an agent keeps its own row.
    #[test]
    fn a_running_turn_heads_with_its_header_and_ends_on_its_live_row() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "first");
        settle(&mut transcript, "first", false);
        bash(&mut transcript, "run");
        let rows = TranscriptRows::new(transcript.blocks(), &running(), READING);
        let ids: Vec<_> = rows.rows().iter().map(|row| row.id().clone()).collect();
        assert_eq!(ids[1], RowId::Working);
        assert_eq!(ids[3], RowId::LiveTail);
        assert_eq!(kinds(&transcript, &running()), [Prompt, Working, Activity, LiveTail]);
        assert_eq!(
            calls(&rows)[2..],
            [
                (Activity, vec!["first".to_string()]),
                (LiveTail, vec!["run".to_string()]),
            ],
            "the live row stands for the call in flight"
        );
        assert_eq!(
            TranscriptRows::new(transcript.blocks(), &running(), READING).live_anchor(),
            Some(&DisclosureId::Group("run".into()))
        );
        let opened = RowShape {
            open: open(DisclosureId::Group("run".into())),
            ..running()
        };
        assert_eq!(kinds(&transcript, &opened), [Prompt, Working, Group, LiveTail]);
        // With no turn running (a Session starting), the work shows.
        let idle = RowShape {
            live: Some(WorkingTail::starting(2)),
            ..shape()
        };
        assert_eq!(kinds(&transcript, &idle), [Prompt, Group, LiveTail]);
        text(&mut transcript, "Looking.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        call(&mut transcript, "agent", "Agent");
        let rows = TranscriptRows::new(transcript.blocks(), &running(), READING);
        assert_eq!(
            calls(&rows),
            [
                (Prompt, vec![]),
                (Working, vec![]),
                (Group, vec!["first".to_string(), "run".into()]),
                (Answer { narration: true }, vec![]),
                (Activity, vec!["agent".to_string()]),
                (LiveTail, vec!["agent".to_string()]),
            ],
            "with no work after it, the live row names the agent still working"
        );
    }

    /// The live row stands for the run still going: the runs before it in
    /// the trailing work keep their rows, as the prototype's `Read 3 files`
    /// stands over `Editing theme.rs`. Prose before running work is
    /// narration, the live row's work with the rest.
    #[test]
    fn the_live_row_stands_for_the_run_still_going() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "Looking.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        bash(&mut transcript, "first");
        let rows = TranscriptRows::new(transcript.blocks(), &running(), READING);
        assert_eq!(
            calls(&rows)[2..],
            [
                (Answer { narration: true }, vec![]),
                (LiveTail, vec!["first".to_string()]),
            ]
        );
        settle(&mut transcript, "first", false);
        for id in ["a", "b"] {
            call(&mut transcript, id, "Read");
        }
        let rows = TranscriptRows::new(transcript.blocks(), &running(), READING);
        assert_eq!(
            calls(&rows)[2..],
            [
                (Answer { narration: true }, vec![]),
                (Activity, vec!["first".to_string()]),
                (LiveTail, vec!["a".to_string(), "b".into()]),
            ]
        );
    }

    /// The live row's reach: a suite counting its tests keeps its own row
    /// (its bar in view), an earlier turn's work is not the running
    /// turn's, and thinking alone still opens (by its first thought).
    #[test]
    fn the_live_row_stops_at_a_counting_suite_and_an_earlier_turn() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "suite");
        transcript.apply(Input::Event(SessionEvent::ToolOutputDelta {
            id: "suite".into(),
            text: "running 4 tests\ntest a ... ok\n".into(),
        }));
        assert_eq!(kinds(&transcript, &running()), [Prompt, Working, Activity, LiveTail]);

        // The running turn's prompt gone from the window, an earlier turn
        // still in it: the live row reaches back to that turn's end, no
        // further.
        let mut earlier = Transcript::default();
        prompt(&mut earlier, "one");
        bash(&mut earlier, "a");
        settle(&mut earlier, "a", false);
        complete(&mut earlier, 2_000);
        prompt(&mut earlier, "two");
        earlier.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "next".into(),
        }));
        let window: Vec<Block> = earlier
            .blocks()
            .iter()
            .filter(|block| !matches!(&block.body, Body::Prompt(text) if text == "two"))
            .cloned()
            .collect();
        let shape = running();
        let rows = TranscriptRows::new(window.as_slice(), &shape, READING);
        assert_eq!(
            calls(&rows),
            [
                (Working, vec![]),
                (Prompt, vec![]),
                (TurnFold, vec![]),
                (LiveTail, vec![]),
            ]
        );
        let thought = window
            .iter()
            .find(|block| matches!(block.body, Body::Thinking(_)))
            .unwrap()
            .id;
        assert_eq!(rows.live_anchor(), Some(&DisclosureId::Live(thought)));
    }

    /// The turn's end as the engine records it: its result, then the time
    /// it took, observed live and kept for replay.
    pub(crate) fn complete(transcript: &mut Transcript, ms: u64) {
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }));
        transcript.apply(Input::CompletionObservation {
            elapsed_ms: ms,
            completed_at: "2026-11-09T20:01:30+00:00".into(),
            input_tokens: None,
            output_tokens: None,
            account: None,
        });
    }

    fn folds(transcript: &Transcript, shape: &RowShape) -> Vec<String> {
        TranscriptRows::new(transcript.blocks(), shape, READING)
            .rows()
            .iter()
            .filter_map(|row| row.fold().map(|fold| fold.label.clone()))
            .collect()
    }

    /// A settled turn's header becomes its fold, shut: every call, thought
    /// and interim message folds away under it, its final answer stays.
    /// Opened, the work stands in place under it, in its order.
    #[test]
    fn a_settled_turn_folds_its_work_under_its_header() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "a");
        settle(&mut transcript, "a", false);
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "checking".into(),
        }));
        text(&mut transcript, "Looking.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        tool(&mut transcript, "r");
        settle(&mut transcript, "r", false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 2_000);
        assert_eq!(kinds(&transcript, &shape()), [Prompt, TurnFold, Answer { narration: false }]);
        assert_eq!(folds(&transcript, &shape()), ["Worked for 2s"]);
        let prompt = transcript.blocks()[0].id;
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        assert_eq!(rows.get(1).unwrap().id(), &RowId::TurnFold(prompt));
        let opened = RowShape {
            open: open(DisclosureId::Turn(prompt)),
            ..shape()
        };
        assert_eq!(
            kinds(&transcript, &opened),
            [
                Prompt,
                TurnFold,
                Activity,
                Reasoning,
                Answer { narration: true },
                Activity,
                Answer { narration: false },
            ]
        );
        // The work stands a block's gap under the fold.
        let gaps: Vec<_> = rows.rows().iter().map(|row| row.gap()).collect();
        assert_eq!(gaps[2], ferrite_ui::theme::S7);
    }

    /// A settled turn keeps its whole answer in view with its next-steps box
    /// under it: a plan update or a thought between the report and a
    /// closing line folds away with the work and takes no prose with it.
    #[test]
    fn a_settled_turn_keeps_its_whole_answer_over_its_next_steps() {
        const REPORT: &str = "Fixed the parser.";
        const POSTSCRIPT: &str = "The buttons below commit it.";
        fn report(transcript: &mut Transcript) {
            text(transcript, REPORT);
        }
        fn postscript(transcript: &mut Transcript) {
            text(transcript, POSTSCRIPT);
        }
        fn next_steps(transcript: &mut Transcript) {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: "w".into(),
                name: ferrite_core::next_steps::CLAUDE_NAME.into(),
                input: serde_json::json!({ "next": ["Commit these changes"] }),
            }));
        }
        fn plan(transcript: &mut Transcript) {
            call(transcript, "p", "TodoWrite");
            settle(transcript, "p", false);
        }
        fn thought(transcript: &mut Transcript) {
            transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
                text: "Say what the buttons do.".into(),
            }));
        }
        let whole = format!("{REPORT}\n\n{POSTSCRIPT}");
        let shapes: [(&[fn(&mut Transcript)], Vec<&str>); 4] = [
            (&[report, next_steps, postscript], vec![whole.as_str()]),
            (&[report, plan, next_steps, postscript], vec![REPORT, POSTSCRIPT]),
            (&[report, next_steps, thought, postscript], vec![REPORT, POSTSCRIPT]),
            (&[report, plan, next_steps], vec![REPORT]),
        ];
        for (steps, answer) in shapes {
            let mut transcript = Transcript::default();
            prompt(&mut transcript, "go");
            bash(&mut transcript, "a");
            settle(&mut transcript, "a", false);
            for step in steps {
                step(&mut transcript);
            }
            complete(&mut transcript, 2_000);
            // The rows in view, an answer's as its words.
            let shown: Vec<String> = TranscriptRows::new(transcript.blocks(), &shape(), READING)
                .rows()
                .iter()
                .map(|row| match (row.kind(), row.source()) {
                    (RowKind::Answer { narration: false }, Some(source)) => source.trim().to_owned(),
                    (kind, _) => format!("{kind:?}"),
                })
                .collect();
            let mut expected = vec!["Prompt", "TurnFold"];
            expected.extend(answer);
            expected.push("NextSteps");
            assert_eq!(shown, expected);
        }
    }

    /// A compaction breaks the run of work it falls in and stands in view
    /// under its turn's shut fold.
    #[test]
    fn a_compaction_breaks_the_work_and_stays_out_of_the_fold() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "a");
        settle(&mut transcript, "a", false);
        transcript.apply(Input::Event(SessionEvent::Progress {
            event: ferrite_core::progress::ProgressEvent::Phase {
                phase: ferrite_core::progress::Phase::Compacting,
                detail: String::new(),
            },
        }));
        bash(&mut transcript, "b");
        settle(&mut transcript, "b", false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 2_000);
        assert_eq!(
            kinds(&transcript, &shape()),
            [Prompt, TurnFold, Compaction, Answer { narration: false }]
        );
        let prompt = transcript.blocks()[0].id;
        let opened = RowShape {
            open: open(DisclosureId::Turn(prompt)),
            ..shape()
        };
        assert_eq!(
            kinds(&transcript, &opened),
            [Prompt, TurnFold, Activity, Compaction, Activity, Answer { narration: false }]
        );
    }

    /// Any turn folds, however quick (no floor), in whole seconds.
    #[test]
    fn a_quick_turn_folds_too() {
        for (ms, label) in [(2_000, "Worked for 2s"), (4_100, "Worked for 4s"), (1_495_000, "Worked for 24m 55s")] {
            let mut transcript = Transcript::default();
            prompt(&mut transcript, "go");
            bash(&mut transcript, "a");
            settle(&mut transcript, "a", false);
            text(&mut transcript, "Done.");
            complete(&mut transcript, ms);
            assert_eq!(folds(&transcript, &shape()), [label]);
        }
    }

    /// No fold where nothing would fold (an answer alone), where the turn
    /// failed (its every step stays in view), or where its end was never
    /// written (an older log): its time is not known.
    #[test]
    fn a_turn_with_nothing_to_fold_failed_or_unended_has_no_fold() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "hi");
        text(&mut transcript, "Hello.");
        complete(&mut transcript, 2_000);
        assert!(folds(&transcript, &shape()).is_empty());

        let mut failed = Transcript::default();
        prompt(&mut failed, "go");
        bash(&mut failed, "a");
        settle(&mut failed, "a", false);
        failed.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Error("overloaded".into()),
            cost_usd: None,
        }));
        assert!(folds(&failed, &shape()).is_empty());
        assert!(kinds(&failed, &shape()).contains(&RowKind::Activity));

        let mut unended = Transcript::default();
        prompt(&mut unended, "go");
        bash(&mut unended, "a");
        settle(&mut unended, "a", false);
        unended.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        }));
        prompt(&mut unended, "again");
        assert!(folds(&unended, &shape()).is_empty());
    }

    /// A card stays whole until its last agent settles: one stopped early
    /// keeps its row beside its running sibling, then the card folds.
    #[test]
    fn a_stopped_agent_stays_on_its_card_while_a_sibling_runs() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        for id in ["a", "b"] {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: "Agent".into(),
                input: serde_json::json!({ "description": id, "run_in_background": true }),
            }));
            transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                id: id.into(),
                output: "launched".into(),
                is_error: false,
                result: ferrite_core::ToolResult::Background { task: id.into() },
            }));
        }
        text(&mut transcript, "Started.");
        complete(&mut transcript, 2_000);
        transcript.apply(Input::Event(SessionEvent::ToolDenied { id: "a".into() }));
        assert!(folds(&transcript, &shape()).is_empty());
        transcript.apply(Input::Event(SessionEvent::ToolDenied { id: "b".into() }));
        assert_eq!(folds(&transcript, &shape()), ["Worked for 2s"]);
    }

    /// What must stay in view stays, shut: a notice, a question put to the
    /// operator, work still running past the turn (a background call), and
    /// a call after the answer that failed; one after it that succeeded
    /// folds.
    #[test]
    fn notices_questions_live_work_and_late_failures_stay_in_view() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "a");
        settle(&mut transcript, "a", false);
        transcript.apply(Input::Notice("Model switched".into()));
        call(&mut transcript, "q", "AskUserQuestion");
        settle(&mut transcript, "q", false);
        bash(&mut transcript, "bg");
        text(&mut transcript, "Done.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        bash(&mut transcript, "late-ok");
        settle(&mut transcript, "late-ok", false);
        bash(&mut transcript, "late-bad");
        settle(&mut transcript, "late-bad", true);
        let running_bg = transcript
            .blocks()
            .iter()
            .any(|block| matches!(&block.body, Body::Tool(tool) if tool.call == "bg"));
        assert!(running_bg);
        complete(&mut transcript, 9_000);
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let shown: Vec<_> = calls(&rows)
            .into_iter()
            .map(|(kind, calls)| (kind, calls.join(",")))
            .collect();
        // The turn's end retired the foreground call `bg`: it settles to a
        // row the fold hides unless it ran in the background.
        assert!(shown.contains(&(Notice, String::new())), "{shown:?}");
        assert!(shown.contains(&(Activity, "q".into())), "{shown:?}");
        assert!(shown.contains(&(Activity, "late-bad".into())), "{shown:?}");
        assert!(!shown.iter().any(|(_, calls)| calls.contains("late-ok")), "{shown:?}");
        assert!(!shown.iter().any(|(_, calls)| calls == "a"), "{shown:?}");
        assert_eq!(shown[1].0, TurnFold);
    }

    /// What the agent has not read yet stands under the live row of the turn
    /// that is to take it, and over the line of an agent still starting,
    /// which the message waits on.
    #[test]
    fn unread_messages_follow_the_turn_and_lead_a_start() {
        use RowKind::*;
        let unread = |id: &str| crate::transcript::Unread {
            id: id.into(),
            text: "also this".into(),
            steer: true,
            takes_back: true,
            sends_now: false,
            uploading: false,
        };
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "On it.");
        let running = RowShape {
            unread: vec![unread("a"), unread("b")],
            ..self::running()
        };
        let rows = kinds(&transcript, &running);
        assert_eq!(rows[rows.len() - 3..], [LiveTail, Unread, Unread]);
        let starting = RowShape {
            unread: vec![unread("a")],
            working: None,
            ..running
        };
        let rows = kinds(&transcript, &starting);
        assert_eq!(rows[rows.len() - 2..], [Unread, LiveTail]);
    }

    /// A steer splits its turn's work: the top fold keeps the whole turn's
    /// time and folds the work before the steer; the work after it folds
    /// under a fold of its own under the steer's prompt, each opening on
    /// its own.
    #[test]
    fn a_steer_folds_its_own_segment() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        let sent = |transcript: &mut Transcript, text: &str, stamp: &str| {
            prompt(transcript, text);
            transcript.apply(Input::PromptObservation {
                sent_at: stamp.into(),
                prompt_id: None,
            });
        };
        sent(&mut transcript, "go", "2026-11-09T20:00:00+00:00");
        bash(&mut transcript, "a");
        settle(&mut transcript, "a", false);
        sent(&mut transcript, "and the docs", "2026-11-09T20:01:00+00:00");
        bash(&mut transcript, "b");
        settle(&mut transcript, "b", false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 90_000);
        assert_eq!(
            kinds(&transcript, &shape()),
            [Prompt, TurnFold, Prompt, TurnFold, Answer { narration: false }]
        );
        assert_eq!(folds(&transcript, &shape()), ["Worked for 1m 30s", "Continued for 30s"]);
        let steer = transcript.blocks()[2].id;
        let opened = RowShape {
            open: open(DisclosureId::Turn(steer)),
            ..shape()
        };
        assert_eq!(
            kinds(&transcript, &opened),
            [Prompt, TurnFold, Prompt, TurnFold, Activity, Answer { narration: false }]
        );
    }

    /// A turn the operator stopped says so on its fold, an earlier one
    /// too, as the prototype's does.
    #[test]
    fn a_stopped_turn_says_you_stopped() {
        let mut transcript = Transcript::default();
        let stop = |transcript: &mut Transcript, ms: u64| {
            transcript.apply(Input::Event(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Interrupted,
                cost_usd: None,
            }));
            transcript.apply(Input::CompletionObservation {
                elapsed_ms: ms,
                completed_at: "2026-11-09T20:01:30+00:00".into(),
                input_tokens: None,
                output_tokens: None,
                account: None,
            });
        };
        prompt(&mut transcript, "go");
        bash(&mut transcript, "a");
        stop(&mut transcript, 4_100);
        assert_eq!(folds(&transcript, &shape()), ["You stopped after 4s"]);
        prompt(&mut transcript, "again");
        bash(&mut transcript, "b");
        stop(&mut transcript, 3_000);
        assert_eq!(
            folds(&transcript, &shape()),
            ["You stopped after 4s", "You stopped after 3s"]
        );
    }

    /// A failed last turn says so once, in the failure strip at the tail;
    /// an earlier failed turn keeps its stamp.
    #[test]
    fn a_failure_shows_once_under_its_strip() {
        let mut transcript = Transcript::default();
        let fail = |transcript: &mut Transcript| {
            transcript.apply(Input::Event(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Error("API Error: 529 overloaded".into()),
                cost_usd: None,
            }));
        };
        prompt(&mut transcript, "one");
        text(&mut transcript, "Trying.");
        fail(&mut transcript);
        let strip = RowShape {
            tail: Some(decision(1)),
            ..shape()
        };
        let failed = RowKind::TurnEnd;
        assert!(!kinds(&transcript, &strip).contains(&failed));
        assert!(kinds(&transcript, &shape()).contains(&failed));
        prompt(&mut transcript, "two");
        text(&mut transcript, "Trying again.");
        fail(&mut transcript);
        assert_eq!(
            kinds(&transcript, &strip)
                .iter()
                .filter(|kind| **kind == failed)
                .count(),
            1
        );
    }

    /// A Session that closed mid-turn: the strip speaks for the unfinished
    /// turn and for the notice of why it closed, as the prototype's `.fail`
    /// stands alone under the turn's steps.
    #[test]
    fn a_session_closed_mid_turn_leaves_its_reason_to_the_strip() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "one");
        text(&mut transcript, "Trying.");
        transcript.apply(Input::Event(SessionEvent::Closed {
            reason: "claude CLI exited: exit status: 1".into(),
        }));
        let strip = RowShape {
            tail: Some(decision(1)),
            ..shape()
        };
        let struck = kinds(&transcript, &strip);
        assert!(!struck.contains(&RowKind::TurnEnd) && !struck.contains(&RowKind::Notice));
        let kept = kinds(&transcript, &shape());
        assert!(kept.contains(&RowKind::TurnEnd) && kept.contains(&RowKind::Notice));
    }

    /// A turn sent on another day than the one before it opens under its
    /// date; prompts with no stamp (an older log) never divide.
    #[test]
    fn a_new_day_opens_under_its_date() {
        let mut transcript = Transcript::default();
        let sent = |transcript: &mut Transcript, text: &str, stamp: &str| {
            prompt(transcript, text);
            transcript.apply(Input::PromptObservation {
                sent_at: stamp.into(),
                prompt_id: None,
            });
        };
        sent(&mut transcript, "one", "2026-11-03T10:00:00+00:00");
        sent(&mut transcript, "two", "2026-11-03T10:30:00+00:00");
        sent(&mut transcript, "three", "2026-11-05T10:00:00+00:00");
        sent(&mut transcript, "four", "7:18 pm");
        assert_eq!(
            kinds(&transcript, &shape()),
            [
                RowKind::Prompt,
                RowKind::Prompt,
                RowKind::Divider,
                RowKind::Prompt,
                RowKind::Prompt
            ]
        );
    }

    /// An answered request's record and the `opened in` note leave no row
    /// of their own; the thought stands on its own row, apart from the call.
    #[test]
    fn records_and_the_opened_note_draw_no_rows() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Notice(format!(
            "{}/work/repo",
            ferrite_core::transcript::OPENED_IN
        )));
        prompt(&mut transcript, "run it");
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "The user wants the tests run.".into(),
        }));
        bash(&mut transcript, "b1");
        transcript.apply(Input::Answered {
            allowed: true,
            tool_name: "Bash".into(),
        });
        assert_eq!(
            kinds(&transcript, &shape()),
            [RowKind::Prompt, RowKind::Reasoning, RowKind::Activity]
        );
    }

    /// Every thought keeps its own row: while the call after it runs, and
    /// inside its turn's fold once the turn settles.
    #[test]
    fn every_thought_keeps_its_row() {
        use RowKind::*;
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "Read the config first.".into(),
        }));
        bash(&mut transcript, "a");
        assert_eq!(
            calls(&TranscriptRows::new(transcript.blocks(), &running(), READING)),
            [
                (Prompt, vec![]),
                (Working, vec![]),
                (Reasoning, vec![]),
                (LiveTail, vec!["a".to_string()]),
            ],
            "the thought keeps its row once the call after it draws"
        );
        settle(&mut transcript, "a", false);
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "Now the tests.".into(),
        }));
        bash(&mut transcript, "b");
        settle(&mut transcript, "b", false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 2_000);
        assert_eq!(kinds(&transcript, &shape()), [Prompt, TurnFold, Answer { narration: false }]);
        let opened = RowShape {
            open: open(DisclosureId::Turn(transcript.blocks()[0].id)),
            ..shape()
        };
        assert_eq!(
            kinds(&transcript, &opened),
            [
                Prompt,
                TurnFold,
                Reasoning,
                Activity,
                Reasoning,
                Activity,
                Answer { narration: false },
            ]
        );
    }

    #[test]
    fn contiguous_markdown_blocks_share_one_native_answer_row() {
        let mut transcript = Transcript::default();
        text(&mut transcript, "first");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        text(&mut transcript, "second");

        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows.get(0).unwrap().id(), RowId::Markdown(_)));
        assert_eq!(rows.get(0).unwrap().blocks().len(), 2);
        // Each item's prose closes its paragraph: `first` and `second`
        // read as two, never `firstsecond`.
        assert_eq!(rows.get(0).unwrap().source(), Some("first\n\nsecond"));
    }

    #[test]
    fn append_keeps_prior_row_rcs_and_splices_the_tail() {
        let mut transcript = Transcript::default();
        text(&mut transcript, "first");
        prompt(&mut transcript, "next");
        let mut rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let first = rows.get(0).unwrap().clone();

        text(&mut transcript, "second");
        let delta = rows.reconcile(transcript.blocks(), &shape(), READING);
        assert!(Rc::ptr_eq(&first, rows.get(0).unwrap()));
        assert_eq!(
            delta.splices,
            vec![RowSplice {
                old_range: 2..2,
                new_count: 1
            }]
        );
    }

    #[test]
    fn front_eviction_deletes_the_head_before_appending_the_tail() {
        let mut transcript = Transcript::default();
        for text_part in ["a", "b", "c"] {
            prompt(&mut transcript, text_part);
            text(&mut transcript, text_part);
        }
        let mut rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let old = rows.rows().to_vec();

        prompt(&mut transcript, "d");
        text(&mut transcript, "d");
        let delta = rows.reconcile(&transcript.blocks()[2..], &shape(), READING);
        assert_eq!(
            delta.splices,
            vec![
                RowSplice {
                    old_range: 0..2,
                    new_count: 0
                },
                RowSplice {
                    old_range: 4..4,
                    new_count: 2
                }
            ]
        );
        // The new head is a prompt that already stood flush under the
        // answer before it (an answer carries its space at its foot), so
        // it is the same row: every row kept keeps its Rc and none is
        // re-measured.
        assert!(Rc::ptr_eq(&old[2], rows.get(0).unwrap()));
        assert_eq!(rows.get(0).unwrap().gap(), 0.);
        assert!(delta.remeasure.is_empty());
        assert!(Rc::ptr_eq(&old[3], rows.get(1).unwrap()));
    }

    /// A long transcript's oldest row is a group of calls named for its
    /// oldest one: when that call falls off the far end while a row
    /// arrives, the group takes a new name, and only it and the arrival
    /// splice. The rows between keep their place, so the list never redraws
    /// whole.
    #[test]
    fn a_renamed_head_and_an_arrival_splice_only_themselves() {
        let shape = shape();
        let mut transcript = Transcript::default();
        for id in ["r1", "r2", "r3"] {
            tool(&mut transcript, id);
        }
        for text_part in ["a", "b"] {
            prompt(&mut transcript, text_part);
            text(&mut transcript, text_part);
        }
        let mut rows = TranscriptRows::new(transcript.blocks(), &shape, READING);
        let old = rows.rows().to_vec();
        assert_eq!(old[0].kind(), RowKind::Group);

        prompt(&mut transcript, "c");
        let delta = rows.reconcile(&transcript.blocks()[1..], &shape, READING);
        assert_ne!(
            old[0].id(),
            rows.get(0).unwrap().id(),
            "the group took a new name"
        );
        assert_eq!(
            delta.splices,
            vec![
                RowSplice {
                    old_range: 0..1,
                    new_count: 1
                },
                RowSplice {
                    old_range: old.len()..old.len(),
                    new_count: 1
                }
            ]
        );
        assert!(Rc::ptr_eq(&old[1], rows.get(1).unwrap()));
    }

    #[test]
    fn prepend_preserves_the_existing_suffix_rows() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "a");
        text(&mut transcript, "a");
        prompt(&mut transcript, "b");
        text(&mut transcript, "b");

        let head = RowShape {
            top_pad: ferrite_ui::theme::S7,
            ..shape()
        };
        let mut rows = TranscriptRows::new(&transcript.blocks()[2..], &head, READING);
        let old = rows.rows().to_vec();
        let delta = rows.reconcile(transcript.blocks(), &head, READING);
        assert_eq!(
            delta.splices,
            vec![RowSplice {
                old_range: 0..0,
                new_count: 2
            }]
        );
        // The old head is now a later turn's prompt: it lost the body's
        // top padding to stand on the answer's foot, so only it is
        // re-measured.
        assert_eq!(rows.get(2).unwrap().gap(), 0.);
        assert_eq!(delta.remeasure, vec![2]);
        assert!(Rc::ptr_eq(&old[1], rows.get(3).unwrap()));
    }

    pub(crate) fn settle(transcript: &mut Transcript, id: &str, is_error: bool) {
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: id.into(),
            output: "done".into(),
            is_error,
            result: ferrite_core::ToolResult::Opaque,
        }));
    }

    /// Adjacent calls of one kind of work (here, calls that act: commands
    /// and edits) fold into one group row, named by its first call's
    /// block, holding every call in order.
    #[test]
    fn adjacent_routine_calls_fold_into_one_group() {
        let mut transcript = Transcript::default();
        bash(&mut transcript, "first");
        edit(&mut transcript, "second", "src/lib.rs");
        bash(&mut transcript, "third");
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        assert_eq!(rows.len(), 1);
        let group = rows.get(0).unwrap();
        assert_eq!(group.kind(), RowKind::Group);
        assert_eq!(group.id(), &RowId::Group(transcript.blocks()[0].id));
        let calls: Vec<_> = group
            .blocks()
            .iter()
            .map(|block| match &block.body {
                Body::Tool(tool) => tool.call.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(calls, ["first", "second", "third"]);
    }

    /// A lone call stays its own row; the second turns it into a group
    /// under the same first block, and a third joins it without renaming
    /// the row — a group grows in place.
    #[test]
    fn a_group_forms_at_the_second_call_and_grows_in_place() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "a");
        let mut rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let first = transcript.blocks()[1].id;
        assert_eq!(rows.get(1).unwrap().id(), &RowId::Block(first));
        bash(&mut transcript, "b");
        rows.reconcile(transcript.blocks(), &shape(), READING);
        assert_eq!(rows.get(1).unwrap().id(), &RowId::Group(first));
        bash(&mut transcript, "c");
        let delta = rows.reconcile(transcript.blocks(), &shape(), READING);
        assert!(delta.splices.is_empty(), "{delta:?}");
        assert_eq!(delta.remeasure, vec![1]);
        assert_eq!(rows.get(1).unwrap().blocks().len(), 3);
    }

    /// Visible rows split groups: prose, a prompt, a turn's end, and work
    /// of another kind (the prototype's `Thought (×3)`, `Read 3 files`, `Ran
    /// 4 commands and changed 9 files`): reads apart from edits and
    /// commands, a thought apart from both. Prose with more work
    /// after it in its turn narrates.
    #[test]
    fn prose_prompts_and_kinds_of_work_split_groups() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        tool(&mut transcript, "r1");
        tool(&mut transcript, "r2");
        edit(&mut transcript, "e1", "src/lib.rs");
        bash(&mut transcript, "b1");
        bash(&mut transcript, "b2");
        text(&mut transcript, "Now the tests.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        bash(&mut transcript, "b3");
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "checking the output".into(),
        }));
        bash(&mut transcript, "b4");
        assert_eq!(
            kinds(&transcript, &shape()),
            vec![
                RowKind::Prompt,
                RowKind::Group,
                RowKind::Group,
                RowKind::Answer { narration: true },
                RowKind::Activity,
                RowKind::Reasoning,
                RowKind::Activity,
            ]
        );
    }

    /// A failed call stands as its own row (T3's), so the routine calls
    /// either side of it read as two runs.
    #[test]
    fn a_failed_call_breaks_its_group() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        for id in ["a", "b"] {
            tool(&mut transcript, id);
            settle(&mut transcript, id, false);
        }
        bash(&mut transcript, "bad");
        settle(&mut transcript, "bad", true);
        for id in ["c", "d"] {
            tool(&mut transcript, id);
            settle(&mut transcript, id, false);
        }
        assert_eq!(
            kinds(&transcript, &shape()),
            [RowKind::Prompt, RowKind::Group, RowKind::Activity, RowKind::Group]
        );
    }

    /// The turn's last prose — no work after it — is its answer; prose
    /// before more work is narration, and a new prompt starts afresh.
    #[test]
    fn prose_before_more_work_narrates_and_the_last_prose_answers() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "Looking.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        tool(&mut transcript, "a");
        text(&mut transcript, "Done.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        prompt(&mut transcript, "again");
        text(&mut transcript, "Sure.");
        let kinds: Vec<_> = TranscriptRows::new(transcript.blocks(), &shape(), READING)
            .rows()
            .iter()
            .map(|row| row.kind())
            .collect();
        assert_eq!(
            kinds,
            vec![
                RowKind::Prompt,
                RowKind::Answer { narration: true },
                RowKind::Activity,
                RowKind::Answer { narration: false },
                RowKind::Prompt,
                RowKind::Answer { narration: false },
            ]
        );
    }

    /// An answered request's record and the gated call draw nothing, so a
    /// group reads across them; the gated call is no member while it waits.
    #[test]
    fn a_group_reads_across_rows_that_draw_nothing() {
        let mut transcript = Transcript::default();
        bash(&mut transcript, "b1");
        settle(&mut transcript, "b1", false);
        transcript.apply(Input::Answered {
            allowed: true,
            tool_name: "Bash".into(),
        });
        bash(&mut transcript, "b2");
        bash(&mut transcript, "gated");
        let pending = RowShape {
            pending_call: Some("gated".into()),
            ..RowShape::default()
        };
        let rows = TranscriptRows::new(transcript.blocks(), &pending, READING);
        assert_eq!(rows.len(), 1);
        let group = rows.get(0).unwrap();
        assert_eq!(group.kind(), RowKind::Group);
        assert_eq!(
            group.blocks().len(),
            2,
            "the gated call waits in the Decision"
        );
        // A gated call alone beside one call leaves no group.
        let mut lone = Transcript::default();
        bash(&mut lone, "b1");
        bash(&mut lone, "gated");
        let rows = TranscriptRows::new(lone.blocks(), &pending, READING);
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows.get(0).unwrap().id(), RowId::Block(_)));
    }

    /// Edits fold as other calls do (`Edited 2 files`); subagents fold
    /// apart, into their own `Ran 2 agents` group, even running: a call never
    /// leaves a group when its result lands. A lone agent keeps a row.
    #[test]
    fn edits_fold_and_subagents_fold_apart() {
        let mut transcript = Transcript::default();
        for (id, name) in [
            ("w", "Write"),
            ("e", "Edit"),
            ("t", "Task"),
            ("a", "Agent"),
            ("r", "Read"),
            ("lone", "Agent"),
        ] {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: name.into(),
                input: serde_json::json!({ "file_path": "src/lib.rs" }),
            }));
        }
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        assert_eq!(
            calls(&rows),
            [
                (RowKind::Group, vec!["w".to_string(), "e".into()]),
                (RowKind::Agents, vec!["t".into(), "a".into()]),
                (RowKind::Activity, vec!["r".into()]),
                (RowKind::Activity, vec!["lone".into()]),
            ]
        );
    }

    /// A failed agent stays on its card, which counts it (T3 groups agents
    /// by their run alone); a failed routine call still stands apart.
    #[test]
    fn a_failed_agent_stays_on_its_card() {
        let mut transcript = Transcript::default();
        for id in ["a", "b"] {
            call(&mut transcript, id, "Agent");
        }
        settle(&mut transcript, "a", true);
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        assert_eq!(
            calls(&rows),
            [(RowKind::Agents, vec!["a".to_string(), "b".into()])]
        );
    }

    pub(crate) fn call(transcript: &mut Transcript, id: &str, name: &str) {
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: name.into(),
            input: serde_json::json!({ "subject": "x" }),
        }));
    }

    fn calls(rows: &TranscriptRows) -> Vec<(RowKind, Vec<String>)> {
        rows.rows()
            .iter()
            .map(|row| {
                let calls = row
                    .blocks()
                    .iter()
                    .filter_map(|block| match &block.body {
                        Body::Tool(tool) => Some(tool.call.clone()),
                        _ => None,
                    })
                    .collect();
                (row.kind(), calls)
            })
            .collect()
    }

    /// A checklist call draws no row (the plan shows what it did), and a
    /// group reads across it; one that failed keeps a row of its own and
    /// ends the group before it.
    #[test]
    fn checklist_calls_draw_a_row_only_when_they_fail() {
        let mut transcript = Transcript::default();
        bash(&mut transcript, "a");
        call(&mut transcript, "t1", "TaskCreate");
        settle(&mut transcript, "t1", false);
        bash(&mut transcript, "b");
        call(&mut transcript, "t2", "TodoWrite");
        settle(&mut transcript, "t2", true);
        bash(&mut transcript, "c");
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let owned = |kind: RowKind, ids: &[&str]| -> (RowKind, Vec<String>) {
            (kind, ids.iter().map(|id| id.to_string()).collect())
        };
        assert_eq!(
            calls(&rows),
            [
                owned(RowKind::Group, &["a", "b"]),
                owned(RowKind::Activity, &["t2"]),
                owned(RowKind::Activity, &["c"]),
            ]
        );
    }

    /// A question put to the operator stands alone: the group before it
    /// ends, another starts after it.
    #[test]
    fn a_question_breaks_the_group_around_it() {
        let mut transcript = Transcript::default();
        bash(&mut transcript, "a");
        bash(&mut transcript, "b");
        call(&mut transcript, "q", "AskUserQuestion");
        bash(&mut transcript, "c");
        bash(&mut transcript, "d");
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let owned = |kind: RowKind, ids: &[&str]| -> (RowKind, Vec<String>) {
            (kind, ids.iter().map(|id| id.to_string()).collect())
        };
        assert_eq!(
            calls(&rows),
            [
                owned(RowKind::Group, &["a", "b"]),
                owned(RowKind::Activity, &["q"]),
                owned(RowKind::Group, &["c", "d"]),
            ]
        );
    }

    /// The prototype's rhythm (at Standard): blocks stand `S7` apart, a
    /// prompt and an answer carrying it at their foot (so the row after
    /// them stands flush); a turn's steps touch, and inside an opened fold
    /// its narration, visuals, agents started together and steps stand
    /// `S5` apart; a row that answers the one above it hangs flush; the
    /// first row stands on the body's top padding alone.
    #[test]
    fn the_gap_table_lists_the_work_and_spaces_the_blocks() {
        use ferrite_ui::theme::{S5, S7};
        use RowKind::*;
        let answer = Answer { narration: false };
        let narration = Answer { narration: true };
        for (previous, kind, gap) in [
            (None, Prompt, 0.),
            (None, Activity, 0.),
            (Some(Prompt), TurnFold, 0.),
            (Some(Prompt), Prompt, 0.),
            (Some(Prompt), Working, 0.),
            (Some(answer), Prompt, 0.),
            (Some(answer), NextSteps, 0.),
            (Some(TurnFold), Prompt, S7),
            (Some(TurnFold), answer, S7),
            (Some(Working), Group, S7),
            (Some(Working), narration, S7),
            (Some(Activity), Prompt, S7),
            (Some(Activity), LiveTail, S7),
            (Some(narration), LiveTail, S7),
            (Some(Activity), answer, S7),
            (Some(Activity), Tail, S7),
            (Some(NextSteps), Prompt, S7),
            (Some(Activity), Activity, 0.),
            (Some(Group), Activity, 0.),
            (Some(Activity), Reasoning, 0.),
            (Some(narration), Activity, S5),
            (Some(Activity), narration, S5),
            (Some(Visual), Group, S5),
            (Some(Group), Agents, S5),
            (Some(Agents), LiveTail, S7),
            (Some(answer), TurnEnd, 0.),
            (Some(Activity), Meta, 0.),
            (Some(Meta), Tail, S7),
        ] {
            assert_eq!(
                gap_before(previous, kind, true, READING),
                gap,
                "{previous:?} -> {kind:?}"
            );
        }
        // The running turn's work, in no fold: blocks of the column.
        for (previous, kind) in [(narration, Activity), (Activity, narration), (Group, Agents)] {
            assert_eq!(
                gap_before(Some(previous), kind, false, READING),
                S7,
                "{previous:?} -> {kind:?}"
            );
        }
    }

    /// Two of the operator's prompts in a row stand as any two blocks do:
    /// the upper's foot between them, no gap over the lower.
    #[test]
    fn two_prompts_in_a_row_stand_on_the_upper_foot() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "one");
        prompt(&mut transcript, "two");
        text(&mut transcript, "done");
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let prompts: Vec<_> = rows
            .rows()
            .iter()
            .filter(|row| row.kind() == RowKind::Prompt)
            .map(|row| row.gap())
            .collect();
        assert_eq!(prompts, vec![0., 0.]);
    }

    #[test]
    fn the_gaps_scale_with_the_reading_size() {
        use ferrite_core::settings::ReadingSize;
        use ferrite_ui::theme::{answer_text_size, tx_scaled, S5, S7};
        use RowKind::*;
        let narration = Answer { narration: true };
        let call = Activity;
        for size in [
            ReadingSize::STANDARD,
            ReadingSize::nearest(14),
            ReadingSize::nearest(16),
            ReadingSize::nearest(18),
        ] {
            let reading = answer_text_size(size);
            // The type table's line for the size (`TX_LINE_RATIO`).
            let line = ferrite_ui::theme::prose_line_height(reading);
            assert_eq!(
                gap_before(Some(call), Prompt, false, reading),
                tx_scaled(S7, reading),
                "{size:?}"
            );
            assert_eq!(
                gap_before(Some(narration), call, true, reading),
                tx_scaled(S5, reading),
                "{size:?}"
            );
            assert_eq!(gap_before(Some(call), call, false, reading), 0.);
            assert_eq!(
                line,
                ferrite_ui::theme::answer_line_height(size),
                "{size:?}"
            );
        }
    }

    #[test]
    fn a_reading_size_change_respaces_the_rows_whose_gap_scales() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "Looking first.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        tool(&mut transcript, "a");
        tool(&mut transcript, "b");
        let mut rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let first = rows.get(0).unwrap().clone();
        let large =
            ferrite_ui::theme::answer_text_size(ferrite_core::settings::ReadingSize::nearest(18));
        let delta = rows.reconcile(transcript.blocks(), &shape(), large);
        assert!(delta.splices.is_empty());
        assert_eq!(delta.remeasure, vec![2]);
        assert!(
            Rc::ptr_eq(&first, rows.get(0).unwrap()),
            "the body padding does not scale"
        );
        assert_eq!(
            rows.get(2).unwrap().gap(),
            ferrite_ui::theme::tx_scaled(ferrite_ui::theme::S7, large)
        );
    }

    #[test]
    fn a_row_is_classified_and_spaced_by_its_neighbour_at_projection() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "Looking first.");
        transcript.apply(Input::Event(SessionEvent::ContentBoundary));
        tool(&mut transcript, "a");
        tool(&mut transcript, "b");
        tool(&mut transcript, "t");
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let kinds: Vec<_> = rows.rows().iter().map(|row| row.kind()).collect();
        assert_eq!(
            kinds,
            vec![
                RowKind::Prompt,
                RowKind::Answer { narration: true },
                RowKind::Group,
            ]
        );
        let gaps: Vec<_> = rows.rows().iter().map(|row| row.gap()).collect();
        assert_eq!(
            gaps,
            vec![0., 0., ferrite_ui::theme::S7],
            "the narration stands on the prompt's foot, and the running turn's work a block off it"
        );
    }

    /// CT-34/41: the first row stands on the body's top padding, the
    /// Decision closes the rows under the answer's padding, and a changed
    /// tail key is a changed row.
    #[test]
    fn the_top_padding_heads_the_rows_and_the_tail_closes_them() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        text(&mut transcript, "answer");
        let solo = RowShape {
            top_pad: ferrite_ui::theme::S7,
            tail: Some(decision(7)),
            ..RowShape::default()
        };
        let mut rows = TranscriptRows::new(transcript.blocks(), &solo, READING);
        let ids: Vec<_> = rows.rows().iter().map(|row| row.id().clone()).collect();
        assert_eq!(ids.last(), Some(&RowId::Tail));
        assert_eq!(rows.get(0).unwrap().gap(), ferrite_ui::theme::S7);
        assert_eq!(rows.rows().last().unwrap().gap(), 0., "on the answer's foot");
        let board = RowShape {
            top_pad: 0.,
            tail: Some(decision(8)),
            ..solo.clone()
        };
        let delta = rows.reconcile(transcript.blocks(), &board, READING);
        assert!(delta.remeasure.contains(&0), "the top padding changed");
        assert!(
            delta.remeasure.contains(&(rows.len() - 1)),
            "the tail's key changed"
        );
        assert_eq!(
            rows.rows().last().unwrap().held(),
            Some(&Held::Tail(decision(8)))
        );
        // An empty Thread has only its tail.
        let empty = TranscriptRows::new([].as_slice(), &solo, READING);
        assert_eq!(empty.len(), 1);
    }

    /// CT-40: the call a pending Decision gates stays out of the rows until
    /// it is answered.
    #[test]
    fn the_gated_call_hides_while_its_decision_pends() {
        let mut transcript = Transcript::default();
        bash(&mut transcript, "call_gh");
        let pending = RowShape {
            pending_call: Some("call_gh".into()),
            ..RowShape::default()
        };
        assert!(TranscriptRows::new(transcript.blocks(), &pending, READING).is_empty());
        assert!(gated("[\"turn\",\"item_1\"]", "item_1"));
        assert!(!gated("item_10", "item_1"));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "call_gh".into(),
            output: "closed".into(),
            is_error: false,
            result: ferrite_core::ToolResult::Opaque,
        }));
        assert_eq!(
            TranscriptRows::new(transcript.blocks(), &pending, READING).len(),
            1
        );
    }

    #[test]
    fn blank_thinking_is_not_a_row() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "   ".into(),
        }));
        assert!(TranscriptRows::new(transcript.blocks(), &shape(), READING).is_empty());
    }

    /// A failed call before the answer stays in view under the shut fold
    /// (ADR 0007: failures are never hidden); the clean work around it folds.
    #[test]
    fn a_failed_call_before_the_answer_stays_in_view() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "go");
        bash(&mut transcript, "bad");
        settle(&mut transcript, "bad", true);
        bash(&mut transcript, "ok");
        settle(&mut transcript, "ok", false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 2_000);
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let shown: Vec<String> = calls(&rows).into_iter().flat_map(|(_, calls)| calls).collect();
        assert_eq!(shown, ["bad"], "the failure stays, the clean call folds");
    }

    /// A steer into a turn that had drawn nothing yet (its thought blank):
    /// the turn's first segment hides nothing that draws, so it has no
    /// fold; the steer's segment keeps its own.
    #[test]
    fn a_fold_that_hides_nothing_is_no_fold() {
        let mut transcript = Transcript::default();
        let sent = |transcript: &mut Transcript, text: &str, stamp: &str| {
            prompt(transcript, text);
            transcript.apply(Input::PromptObservation {
                sent_at: stamp.into(),
                prompt_id: None,
            });
        };
        sent(&mut transcript, "go", "2026-11-09T20:00:00+00:00");
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta { text: "\n".into() }));
        sent(&mut transcript, "and the docs", "2026-11-09T20:01:00+00:00");
        bash(&mut transcript, "b");
        settle(&mut transcript, "b", false);
        text(&mut transcript, "Done.");
        complete(&mut transcript, 90_000);
        assert_eq!(folds(&transcript, &shape()), ["Continued for 30s"]);
    }

    /// An answer's time is when its turn finished; a turn never observed to
    /// finish has none.
    #[test]
    fn an_answer_is_timed_by_its_turn_end() {
        let mut transcript = Transcript::default();
        prompt(&mut transcript, "one");
        text(&mut transcript, "First.\n\n");
        complete(&mut transcript, 1_000);
        prompt(&mut transcript, "two");
        text(&mut transcript, "Second.\n\n");
        let rows = TranscriptRows::new(transcript.blocks(), &shape(), READING);
        let answers = rows.rows().iter().filter(|row| row.source().is_some());
        assert_eq!(
            answers.map(|row| row.finished()).collect::<Vec<_>>(),
            [Some("2026-11-09T20:01:30+00:00"), None]
        );
    }
}

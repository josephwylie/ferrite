//! Stable, owned semantic rows for the transcript virtual list.
//!
//! The Pane supplies the pages of Blocks it holds. This module neither
//! decides history retention nor renders a row; it only preserves the
//! identities a `ListState` needs to reconcile changing transcript content.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    hash::Hash,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use ferrite_core::transcript::tools::{self, ToolKind};
use ferrite_core::transcript::{Block, BlockId, Body, ToolBlock, ToolState};
use gpui::SharedString;

use super::pages::{self, Page, Source};
use super::turns::{self, Fold};
use super::{ParentLink, TranscriptTail, Unread};
use crate::file_links::{self, TargetContext};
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

    fn of(block: &Block) -> Self {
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
    fn holds(&self, id: &DisclosureId) -> bool {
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
    id: RowId,
    blocks: Rc<[Block]>,
    source: Option<Rc<str>>,
    /// An answer's `source` with its path targets made links
    /// (`file_links::link_targets`).
    linked: Option<SharedString>,
    /// When the turn an answer ends finished, when core observed it.
    finished: Option<String>,
    kind: RowKind,
    gap: f32,
    /// What a row the presentation adds draws.
    held: Option<Held>,
    /// A fold row's label and hover time.
    fold: Option<Rc<Fold>>,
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
    fn new(id: RowId, blocks: Vec<Block>, kind: RowKind) -> Self {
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
    fn added(id: RowId, kind: RowKind, held: Held) -> Self {
        Self {
            held: Some(held),
            ..Self::new(id, Vec::new(), kind)
        }
    }

    fn working(heading: &TurnHeading) -> Self {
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
    projected: Rc<Projected>,
}

/// What the rows were projected from, and the stretches of it they came in,
/// top down (`pages`).
#[derive(Debug, Default)]
struct Projected {
    pages: Vec<Page>,
    shape: RowShape,
    reading: f32,
    stretches: Vec<Rc<Stretch>>,
    /// The running turn's prompt, when it is held.
    running: Option<BlockId>,
}

/// The rows of one stretch of the pages, kept while nothing they read
/// changes.
#[derive(Clone, Debug)]
struct Stretch {
    source: Source,
    seam: Seam,
    facts: Facts,
    rows: Vec<Rc<TranscriptRow>>,
    visuals: Vec<usize>,
    folds: Vec<Fold>,
    /// The running turn's trailing work, in the last stretch.
    live: Option<Live>,
    /// The newest agent still working here, in the turn left open if one is.
    agent: Option<Block>,
    /// What its answers' links were resolved against.
    context: Rc<TargetContext>,
}

/// What a stretch's Blocks say of the stretches beside it.
#[derive(Clone, Debug)]
struct Facts {
    /// It starts at a call, so the prose over it is narration.
    opens_on_work: bool,
    turn: Option<LastTurn>,
    /// It holds a prompt or a turn's end.
    turns: bool,
    /// It holds a prompt or a next-steps box.
    offers: bool,
    /// The first and last stamps of its prompts that name a day.
    sent: Option<(String, String)>,
}

/// How the last turn a stretch touches stands at its end.
#[derive(Clone, Copy, Debug)]
enum LastTurn {
    Open(BlockId),
    Ended,
}

/// What the rows of a stretch take from the pages around it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Seam {
    /// The running turn's header, in the stretch that holds its prompt.
    heading: Option<TurnHeading>,
    /// The next stretch starts at a call.
    work_below: bool,
    /// No prompt or turn's end follows: the failure strip speaks for the
    /// last turn here.
    last_turn: bool,
    /// No prompt or next-steps box follows: the box here may be on offer.
    last_offer: bool,
    /// It is the last stretch, which the running turn's trailing work is in.
    last: bool,
    /// The stamp of the last prompt above that names a day.
    sent_above: Option<String>,
    /// The agent the live row names when it has no work of its own.
    agent_above: Option<Block>,
}

/// The running turn's trailing work, which its live row stands for.
#[derive(Clone, Debug)]
struct Live {
    work: Vec<Block>,
    anchor: Option<DisclosureId>,
}

impl Facts {
    fn of(source: &Source) -> Self {
        let mut facts = Self {
            opens_on_work: source.iter().next().is_some_and(|block| !matches!(block.body, Body::Prompt(_))),
            turn: None,
            turns: false,
            offers: false,
            sent: None,
        };
        for block in source.iter() {
            match &block.body {
                Body::Prompt(_) => {
                    (facts.turns, facts.offers) = (true, true);
                    if !block.steer {
                        facts.turn = Some(LastTurn::Open(block.id));
                    }
                    if let Some(sent) = block.sent_at.as_ref().filter(|sent| day_of(sent).is_some()) {
                        let first = facts.sent.take().map_or_else(|| sent.clone(), |(first, _)| first);
                        facts.sent = Some((first, sent.clone()));
                    }
                }
                Body::TurnEnd(_) => {
                    facts.turns = true;
                    facts.turn = Some(LastTurn::Ended);
                }
                Body::NextSteps(_) => facts.offers = true,
                _ => {}
            }
        }
        facts
    }

    /// Whether its first prompt opens under its date, `above` the stamp of
    /// the prompt before it.
    fn opens_a_day(&self, above: Option<&str>) -> bool {
        let first = self.sent.as_ref().map(|(first, _)| day_of(first));
        above.zip(first).is_some_and(|(above, first)| day_of(above) != first)
    }
}

/// What two shapes differ in that a stretch holds or does not.
struct ShapeChange<'a> {
    /// Every row reads it.
    all: bool,
    folds: HashSet<&'a DisclosureId>,
    /// Calls whose agent or whose next-steps box stands otherwise.
    calls: HashSet<&'a str>,
    pending: Vec<&'a str>,
}

impl<'a> ShapeChange<'a> {
    fn between(before: &'a RowShape, after: &'a RowShape) -> Self {
        let (all_opened, folds) = match (&before.open, &after.open) {
            (Open::These(before), Open::These(after)) => (false, before.symmetric_difference(after).collect()),
            (before, after) => (before != after, HashSet::new()),
        };
        let pending = match before.pending_call == after.pending_call {
            true => Vec::new(),
            false => before.pending_call.iter().chain(&after.pending_call).map(String::as_str).collect(),
        };
        Self {
            all: all_opened || before.workspace != after.workspace,
            folds,
            calls: before
                .agents
                .differ(&after.agents)
                .chain(before.spent.symmetric_difference(&after.spent).map(String::as_str))
                .collect(),
            pending,
        }
    }

    /// Whether the rows of `source` read any of it.
    fn reaches(&self, source: &Source) -> bool {
        if self.all {
            return true;
        }
        if self.folds.is_empty() && self.calls.is_empty() && self.pending.is_empty() {
            return false;
        }
        source.iter().any(|block| match &block.body {
            Body::Prompt(_) => self.folds.contains(&DisclosureId::Turn(block.id)),
            Body::Tool(tool) => {
                self.calls.contains(tool.call.as_str())
                    || self.pending.iter().any(|pending| gated(&tool.call, pending))
            }
            Body::NextSteps(steps) => self.calls.contains(steps.call.as_str()),
            _ => false,
        })
    }
}

/// The rows of stretches that are not kept, by name: a row that comes out
/// as it was keeps its identity.
#[derive(Default)]
struct Loose<'a>(HashMap<&'a RowId, (&'a Rc<TranscriptRow>, Option<&'a Rc<TargetContext>>)>);

impl<'a> Loose<'a> {
    fn add(
        &mut self,
        rows: impl IntoIterator<Item = &'a Rc<TranscriptRow>>,
        context: Option<&'a Rc<TargetContext>>,
    ) {
        self.0.extend(rows.into_iter().map(|row| (&row.id, (row, context))));
    }

    fn settle(&self, row: TranscriptRow) -> Rc<TranscriptRow> {
        match self.0.get(&row.id) {
            Some((old, _)) if ***old == row => (*old).clone(),
            _ => Rc::new(row),
        }
    }

    /// `context`, as a stretch let go of had it if one did.
    fn context(&self, context: TargetContext) -> Rc<TargetContext> {
        let mut seen: Option<&Rc<TargetContext>> = None;
        for (_, had) in self.0.values() {
            let Some(had) = had.filter(|had| seen.is_none_or(|seen| !Rc::ptr_eq(seen, had))) else {
                continue;
            };
            if **had == context {
                return had.clone();
            }
            seen = Some(had);
        }
        Rc::new(context)
    }

    /// The answer `id` reading `source`, linked: again only when its source
    /// or what it is resolved against changed.
    fn linked(&self, id: &RowId, source: &str, context: &Rc<TargetContext>) -> SharedString {
        self.0
            .get(id)
            .filter(|(old, had)| old.source() == Some(source) && had.is_some_and(|had| Rc::ptr_eq(had, context)))
            .and_then(|(old, _)| old.linked.clone())
            .unwrap_or_else(|| file_links::link_targets(source, context).into())
    }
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

/// What each stretch takes from the others, but for the agent above the
/// last.
fn seams(facts: &[Facts], shape: &RowShape, running: Option<BlockId>) -> Vec<Seam> {
    let below = |at: usize| &facts[at + 1..];
    let mut sent_above: Option<String> = None;
    facts
        .iter()
        .enumerate()
        .map(|(at, own)| {
            let seam = Seam {
                heading: shape
                    .working
                    .clone()
                    .filter(|_| matches!(own.turn, Some(LastTurn::Open(prompt)) if Some(prompt) == running)),
                work_below: below(at).first().is_some_and(|next| next.opens_on_work),
                last_turn: own.turns && shape.tail.is_some() && !below(at).iter().any(|facts| facts.turns),
                last_offer: own.offers && !below(at).iter().any(|facts| facts.offers),
                last: below(at).is_empty(),
                sent_above: sent_above.clone(),
                agent_above: None,
            };
            if let Some((_, last)) = &own.sent {
                sent_above = Some(last.clone());
            }
            seam
        })
        .collect()
}

impl Seam {
    /// Whether rows of `facts` projected under this seam are those `now`
    /// gives.
    fn stands_for(&self, now: &Seam, facts: &Facts) -> bool {
        let day = |seam: &Seam| facts.opens_a_day(seam.sent_above.as_deref());
        day(self) == day(now)
            && Self { sent_above: None, ..self.clone() } == Self { sent_above: None, ..now.clone() }
    }
}

/// The agent the live row names when the last stretch has none: the newest
/// one still working above, in the turn left open if one is.
fn working_agent_above(stretches: &[Rc<Stretch>]) -> Option<Block> {
    for stretch in stretches.iter().rev() {
        if stretch.agent.is_some() || matches!(stretch.facts.turn, Some(LastTurn::Open(_))) {
            return stretch.agent.clone();
        }
    }
    None
}

/// The rows under construction, top down, each spaced from the one before
/// it.
struct Assembly<'a> {
    rows: Vec<Rc<TranscriptRow>>,
    shape: &'a RowShape,
    reading: f32,
    loose: &'a Loose<'a>,
}

impl Assembly<'_> {
    /// The gap over a row of `kind` that comes next, no fold's.
    fn gap(&self, kind: RowKind) -> f32 {
        match self.rows.last() {
            None => self.shape.top_pad,
            Some(above) => gap_before(Some(above.kind), kind, false, self.reading),
        }
    }

    fn push(&mut self, mut row: TranscriptRow) {
        row.gap = self.gap(row.kind);
        self.rows.push(self.loose.settle(row));
    }

    /// What heads the rows.
    fn head(&mut self, running: Option<BlockId>) {
        if self.shape.earlier.is_some() {
            self.push(TranscriptRow::new(RowId::Boundary, Vec::new(), RowKind::Boundary));
        }
        if let Some(parent) = &self.shape.parent {
            self.push(TranscriptRow::added(RowId::Parent, RowKind::Parent, Held::Parent(parent.clone())));
        }
        // The running turn's prompt was evicted: its header heads the window.
        if let (Some(heading), None) = (&self.shape.working, running) {
            self.push(TranscriptRow::working(heading));
        }
    }

    /// The rows of `stretch`, its first spaced from what is above it here.
    fn stretch(&mut self, stretch: &mut Rc<Stretch>) {
        if let Some(first) = stretch.rows.first() {
            let gap = self.gap(first.kind);
            if first.gap != gap {
                let row = self.loose.settle(TranscriptRow { gap, ..(**first).clone() });
                Rc::make_mut(stretch).rows[0] = row;
            }
        }
        self.rows.extend(stretch.rows.iter().cloned());
    }

    /// What follows the rows, `live` what the live row stands for.
    fn tail(&mut self, live: &[Block]) {
        let shape = self.shape;
        let unread = |rows: &mut Self| {
            for unread in &shape.unread {
                let id = RowId::Unread(unread.id.clone());
                rows.push(TranscriptRow::added(id, RowKind::Unread, Held::Unread(unread.clone())));
            }
        };
        if shape.working.is_none() {
            unread(self);
        }
        if let Some(working) = &shape.live {
            self.push(TranscriptRow {
                blocks: live.into(),
                ..TranscriptRow::added(RowId::LiveTail, RowKind::LiveTail, Held::Live(working.clone()))
            });
        }
        if shape.working.is_some() {
            unread(self);
        }
        if let Some(tail) = &shape.tail {
            self.push(TranscriptRow::added(RowId::Tail, RowKind::Tail, Held::Tail(tail.clone())));
        }
    }
}

/// One structural replacement in a [`gpui::ListState`].
///
/// Apply splices in their stored order. Each `old_range` is relative to the
/// list after preceding splices have run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowSplice {
    pub(crate) old_range: Range<usize>,
    pub(crate) new_count: usize,
}

/// A list reconciliation plan for one new [`TranscriptRows`] snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowDelta {
    pub(crate) splices: Vec<RowSplice>,
    /// Final row indices whose existing content changed and need measuring.
    pub(crate) remeasure: Vec<usize>,
}

impl RowDelta {
    fn between(previous: &[Rc<TranscriptRow>], next: &[Rc<TranscriptRow>]) -> Self {
        // Whole stretches of rows are the same rows: only what lies between
        // those at either end is compared by name.
        let same = |(left, right): &(&Rc<TranscriptRow>, &Rc<TranscriptRow>)| Rc::ptr_eq(left, right);
        let start = previous.iter().zip(next).take_while(same).count();
        let (previous, next) = (&previous[start..], &next[start..]);
        let end = previous.iter().rev().zip(next.iter().rev()).take_while(same).count();
        let (previous, next) = (&previous[..previous.len() - end], &next[..next.len() - end]);

        let ids = |rows: &[Rc<TranscriptRow>]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        let mut splices = splices(&ids(previous), &ids(next));
        for splice in &mut splices {
            splice.old_range = start + splice.old_range.start..start + splice.old_range.end;
        }

        let previous_by_id: HashMap<_, _> = previous.iter().map(|row| (&row.id, row)).collect();
        let remeasure = next
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                previous_by_id
                    .get(&row.id)
                    .is_some_and(|old| !Rc::ptr_eq(old, row) && old != row)
            })
            .map(|(index, _)| start + index)
            .collect();

        Self { splices, remeasure }
    }
}

/// Whether `call` is the call a pending Decision gates: the same id, or the
/// provider's item id inside an attributed key (`["turn","item"]`).
pub fn gated(call: &str, pending: &str) -> bool {
    call == pending || call.ends_with(&format!("\"{pending}\"]"))
}

/// The run a step folds into with the steps beside it: the prototype's
/// work groups, one per kind of work. Steps of different runs never share
/// a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Run {
    /// Thoughts: `Thought (×3)`.
    Thoughts,
    /// Routine calls that look: reads, listings, searches, fetches — `Read
    /// 3 files`.
    Looks,
    /// Routine calls that act: commands, edits, an MCP call — `Ran 4
    /// commands and changed 9 files`.
    Acts,
    /// Agent calls: Claude's `Ran 2 agents` card.
    Agents,
}

/// The run a call folds into, by its policy. A question, a visual or a
/// checklist call that failed has none: it keeps a row of its own and ends
/// the group before it. Decided by the tool's policy, never by a result
/// still to come; a `delegate_task` call joins the agents' once its
/// Delegate answers for it (`RowShape::agents`).
fn run_of(tool: &ToolBlock, shape: &RowShape) -> Option<Run> {
    if shape.agents.draws(tool) {
        return Some(Run::Agents);
    }
    let policy = tools::policy(&tool.name);
    (policy.grouping == tools::Grouping::RollsUp).then_some(match policy.kind {
        ToolKind::Read | ToolKind::List | ToolKind::Search | ToolKind::Fetch | ToolKind::WebSearch => Run::Looks,
        _ => Run::Acts,
    })
}

/// A block that projects to no row: blank thinking, an answered
/// request's record, the `opened in` note, the call a pending Decision
/// gates, a checklist call that did not fail (`ToolBlock::draws_row`) and
/// a completed turn's end (its fold says how long it worked). A group of
/// calls reads across it.
pub(super) fn draws_nothing(block: &Block, shape: &RowShape) -> bool {
    if block.markdown.is_some() {
        return false;
    }
    match &block.body {
        Body::Thinking(text) => text.trim().is_empty(),
        Body::Meta(text) => ferrite_core::transcript::is_decision_record(text),
        Body::Notice(text) => ferrite_core::transcript::is_opened_notice(text),
        Body::Tool(tool) => is_gated(tool, shape) || !tool.draws_row(),
        Body::TurnEnd(end) => end.completed(),
        _ => false,
    }
}

/// What one projection reads besides the shape: the blocks it draws no
/// row for this time — those a shut fold hides, and the running turn's
/// trailing work its live row stands for. A group reads across them as it
/// does across a block that draws nothing.
struct Projection<'a> {
    shape: &'a RowShape,
    skipped: HashSet<BlockId>,
}

impl Projection<'_> {
    fn skips(&self, block: &Block) -> bool {
        self.skipped.contains(&block.id) || draws_nothing(block, self.shape)
    }
}

/// Where the live row's work starts, while a turn runs and its live row
/// stands (`None` else): the newest step of the turn's trailing work
/// (`turns::trailing_work`) and the steps of its run (`run_at`) still going
/// beside it. The runs that ended before it keep their rows over the live
/// row, as the prototype's `Read 3 files` stands over `Editing theme.rs`,
/// and so do the calls of its own run that settled, as its `Ran 2 commands
/// and changed 1 file` stands over `Editing shelf.rs`.
fn live_start(blocks: &[Block], shape: &RowShape) -> Option<usize> {
    shape.working.as_ref()?;
    shape.live.as_ref()?;
    let from = turns::open_turn(blocks).map_or(0, |prompt| prompt + 1);
    let draws = |block: &Block| !draws_nothing(block, shape);
    let start = turns::trailing_work(blocks, from, draws);
    let Some(last) = (start..blocks.len()).rev().find(|at| draws(&blocks[*at])) else {
        return Some(start);
    };
    let settled =
        |block: &Block| matches!(&block.body, Body::Tool(tool) if tool.state != ToolState::Running);
    let run = run_at(&blocks[last], shape);
    let mut first = last;
    for at in (start..last).rev().filter(|at| draws(&blocks[*at])) {
        if run.is_none() || run_at(&blocks[at], shape) != run || settled(&blocks[at]) {
            break;
        }
        first = at;
    }
    Some(first)
}

/// With no work trailing the running turn, the agent call still working in
/// it, which the live row names as the prototype's live row names its
/// working subagent.
fn running_agent<'a>(blocks: &'a [Block], shape: &RowShape) -> Option<&'a Block> {
    let from = turns::open_turn(blocks).map_or(0, |prompt| prompt + 1);
    blocks[from..].iter().rfind(|block| {
        matches!(&block.body, Body::Tool(tool)
            if tool.state == ToolState::Running && run_of(tool, shape) == Some(Run::Agents))
    })
}

/// What a press on the live row opens of its `work`
/// (`TranscriptRows::live_anchor`).
fn anchor_of(work: &[Block]) -> Option<DisclosureId> {
    work.iter()
        .find_map(|block| match &block.body {
            Body::Tool(tool) => Some(DisclosureId::Group(tool.call.clone())),
            _ => None,
        })
        .or_else(|| {
            work.iter()
                .find(|block| matches!(block.body, Body::Thinking(_)))
                .map(|block| DisclosureId::Live(block.id))
        })
}

impl RowShape {
    /// The folds these blocks draw under this shape.
    fn folds(&self, blocks: &[Block]) -> Vec<Fold> {
        turns::folds(
            blocks,
            |block| !draws_nothing(block, self),
            |block| run_at(block, self) == Some(Run::Agents),
        )
    }
}

/// The call a pending Decision gates waits in the Decision itself; it
/// shows once answered.
fn is_gated(tool: &ToolBlock, shape: &RowShape) -> bool {
    tool.state == ToolState::Running
        && shape
            .pending_call
            .as_deref()
            .is_some_and(|pending| gated(&tool.call, pending))
}


/// The failed turn end the failure strip speaks for: the last turn's,
/// when it failed and the strip stands at the tail, so the failure shows
/// once (`CockpitView::failure_tail`), and with it the notice of why its
/// Session closed when the turn ended unfinished, which the strip carries
/// as its words' tip. An earlier failed turn keeps its stamp.
fn struck_failure(blocks: &[Block]) -> Option<Range<usize>> {
    use ferrite_core::{transcript::TurnEnd, TurnOutcome};
    let at = blocks
        .iter()
        .rposition(|block| matches!(block.body, Body::TurnEnd(_) | Body::Prompt(_)))?;
    let Body::TurnEnd(end) = &blocks[at].body else {
        return None;
    };
    let TurnOutcome::Error(message) = &end.outcome else {
        return None;
    };
    let closing = message == TurnEnd::UNFINISHED
        && matches!(blocks.get(at + 1).map(|block| &block.body), Some(Body::Notice(_)));
    Some(at..at + 1 + usize::from(closing))
}

/// The day a stamp names, when it does (`clock::parse_local`).
fn day_of(sent: &str) -> Option<impl PartialEq + Copy> {
    ferrite_core::clock::parse_local(sent).map(|at| at.date_naive())
}

/// The calls that fold with the one at `blocks[start]`: it and every call
/// of its run (`run_of`) after it up to the first row that is not one,
/// reading across blocks that draw nothing. Returns the members' indices
/// and the index after the run.
fn group_at(blocks: &[Block], start: usize, projection: &Projection) -> (Vec<usize>, usize) {
    let run = run_at(&blocks[start], projection.shape);
    let mut members = vec![start];
    let mut end = start + 1;
    let mut index = end;
    while let Some(block) = blocks.get(index) {
        match run_at(block, projection.shape) {
            _ if projection.skips(block) => index += 1,
            joins if run.is_some() && joins == run => {
                members.push(index);
                index += 1;
                end = index;
            }
            _ => break,
        }
    }
    (members, end)
}

/// The run a block folds into with its neighbours (`Run`): a call's
/// (`run_of`), though a routine call that failed stands on a row of its
/// own while a failed agent stays on its card, which counts it; a
/// thought, the thoughts'.
pub(super) fn run_at(block: &Block, shape: &RowShape) -> Option<Run> {
    if block.markdown.is_some() {
        return None;
    }
    match &block.body {
        Body::Tool(tool) => run_of(tool, shape)
            .filter(|run| *run == Run::Agents || !matches!(tool.state, ToolState::Failed(_))),
        Body::Thinking(_) => Some(Run::Thoughts),
        _ => None,
    }
}

/// Whether `stand` changes `block`.
fn stands_otherwise(block: &Block, shape: &RowShape) -> bool {
    matches!(&block.body, Body::Tool(tool) if shape.agents.get(&tool.call).is_some()
        || shape.workspace.as_deref().is_some_and(|root| super::relative_argument(tool, root).is_some()))
}

/// `block` as its rows read it: an agent's call with its agent's standing,
/// a path under the checkout relative to it.
pub(super) fn stand(block: &mut Block, shape: &RowShape) {
    let Body::Tool(tool) = &mut block.body else {
        return;
    };
    shape.agents.stand(tool);
    if let Some(root) = &shape.workspace {
        super::relative_call(tool, root);
    }
}

/// What prose path targets resolve against: the checkout, and every path the
/// calls in `blocks` named (their arguments and their diffs).
fn target_context(blocks: &[Block], shape: &RowShape) -> TargetContext {
    let mut known: Vec<String> = Vec::new();
    for block in blocks {
        let Body::Tool(tool) = &block.body else {
            continue;
        };
        let argument = crate::pane::tools::argument_is_path(tool).then_some(&tool.summary);
        for path in argument.into_iter().chain(tool.diffs.iter().map(|diff| &diff.path)) {
            if !known.contains(path) {
                known.push(path.clone());
            }
        }
    }
    TargetContext {
        workspace: shape.workspace.clone(),
        known,
    }
}

/// When each turn's answer finished, by the turn's last prose block: its
/// turn end's `completed_at` (`7:31 pm`), when core observed one.
fn answer_times(blocks: &[Block]) -> HashMap<BlockId, &String> {
    let mut times = HashMap::new();
    let mut prose = None;
    for block in blocks {
        match &block.body {
            Body::Prompt(_) => prose = None,
            Body::TurnEnd(end) => {
                if let (Some(id), Some(at)) = (prose.take(), &end.completed_at) {
                    times.insert(id, at);
                }
            }
            Body::Paragraph { .. }
            | Body::Heading { .. }
            | Body::Bullet { .. }
            | Body::Code { .. } => prose = Some(block.id),
            _ => {}
        }
    }
    times
}

impl Stretch {
    fn project(
        source: Source,
        seam: Seam,
        facts: Facts,
        shape: &RowShape,
        reading: f32,
        newest: &Arc<[Block]>,
        loose: &Loose,
    ) -> Self {
        let blocks = source.blocks(shape, newest);
        let blocks = blocks.as_ref();
        let folds = shape.folds(blocks);
        let context = loose.context(target_context(blocks, shape));
        let agent = running_agent(blocks, shape);
        let live_at = live_start(blocks, shape).filter(|_| seam.last);
        let live = live_at.map(|at| Live {
            work: blocks[at..].to_vec(),
            anchor: anchor_of(&blocks[at..]),
        });
        let stretch = Self {
            agent: agent.cloned(),
            folds,
            live,
            context,
            rows: Vec::new(),
            visuals: Vec::new(),
            seam,
            facts,
            source: source.clone(),
        };
        let rows = stretch.rows_of(blocks, live_at, shape, reading, loose);
        Self {
            visuals: (0..rows.len()).filter(|at| rows[*at].kind == RowKind::Visual).collect(),
            rows: rows.into_iter().map(|row| loose.settle(row)).collect(),
            ..stretch
        }
    }

    /// What the live row stands for: the running turn's trailing work, else
    /// the agent still working.
    fn live_blocks(&self) -> &[Block] {
        match &self.live {
            Some(live) if !live.work.is_empty() => &live.work,
            _ => self.agent.as_ref().or(self.seam.agent_above.as_ref()).map_or(&[], std::slice::from_ref),
        }
    }

    fn rows_of(
        &self,
        blocks: &[Block],
        live: Option<usize>,
        shape: &RowShape,
        reading: f32,
        loose: &Loose,
    ) -> Vec<TranscriptRow> {
        let is_open = |fold: &Fold| shape.open.holds(&DisclosureId::Turn(fold.prompt));
        let hidden = |open: bool| {
            let folds = self.folds.iter().filter(move |fold| is_open(fold) == open);
            folds.flat_map(|fold| fold.hidden.iter().copied()).collect::<HashSet<BlockId>>()
        };
        let mut projection = Projection {
            shape,
            skipped: hidden(false),
        };
        if let (Some(at), Some(live)) = (live, &self.live) {
            if !live.anchor.as_ref().is_some_and(|anchor| shape.open.holds(anchor)) {
                projection.skipped.extend(blocks[at..].iter().map(|block| block.id));
            }
        }
        // A next-steps box draws only while its steps are on offer and none of them
        // was pressed.
        let offered = ferrite_core::next_steps::offered(blocks)
            .filter(|_| self.seam.last_offer)
            .map(|steps| steps.call.as_str());
        projection.skipped.extend(
            blocks
                .iter()
                .filter(|block| {
                    matches!(&block.body, Body::NextSteps(steps)
                        if Some(steps.call.as_str()) != offered || shape.spent.contains(&steps.call))
                })
                .map(|block| block.id),
        );
        let projection = &projection;
        // The running turn's prompt, its header under it.
        let running = self.seam.heading.as_ref().zip(turns::open_turn(blocks));
        let struck = self.seam.last_turn.then(|| struck_failure(blocks)).flatten();
        let times = answer_times(blocks);
        let mut rows: Vec<TranscriptRow> = Vec::new();
        let mut day = self.seam.sent_above.as_deref().and_then(day_of);
        let mut index = 0;
        while index < blocks.len() {
            let block = &blocks[index];
            if projection.skipped.contains(&block.id) {
                index += 1;
                continue;
            }
            if block.markdown.is_some() {
                let first = block.markdown_run.unwrap_or(block.id);
                let start = index;
                let mut source = String::new();
                while let Some(markdown) = blocks
                    .get(index)
                    .filter(|block| !projection.skipped.contains(&block.id))
                    .and_then(|block| block.markdown.as_ref())
                {
                    // A section still open when its item ended (its last, with
                    // no newline of its own) closes its paragraph before the next
                    // item's prose: two messages read `…hello.` and `The
                    // workspace…`, never `hello.The workspace`.
                    if !source.is_empty() && !source.ends_with('\n') {
                        source.push_str("\n\n");
                    }
                    source.push_str(markdown);
                    index += 1;
                }
                let run = &blocks[start..index];
                let id = RowId::Markdown(first);
                rows.push(TranscriptRow {
                    linked: Some(loose.linked(&id, &source, &self.context)),
                    source: Some(source.into()),
                    finished: run.iter().find_map(|block| times.get(&block.id)).map(|at| at.to_string()),
                    ..TranscriptRow::new(id, run.to_vec(), RowKind::Answer { narration: false })
                });
                continue;
            }
            index += 1;
            match &block.body {
                Body::Prompt(_) => {
                    // A turn on another day than the one before it opens
                    // under its date.
                    if let Some(sent) = block.sent_at.as_deref().and_then(day_of) {
                        if day.is_some_and(|day| day != sent) {
                            rows.push(TranscriptRow::new(
                                RowId::Divider(block.id),
                                vec![block.clone()],
                                RowKind::Divider,
                            ));
                        }
                        day = Some(sent);
                    }
                    rows.push(TranscriptRow::new(
                        RowId::Block(block.id),
                        vec![block.clone()],
                        if block.wake.is_some() { RowKind::Wake } else { RowKind::Prompt },
                    ));
                    if let Some(fold) = self.folds.iter().find(|fold| fold.prompt == block.id) {
                        let face = Fold {
                            hidden: Vec::new(),
                            ..fold.clone()
                        };
                        rows.push(TranscriptRow {
                            fold: Some(Rc::new(face)),
                            ..TranscriptRow::new(RowId::TurnFold(block.id), Vec::new(), RowKind::TurnFold)
                        });
                    }
                    if let Some((heading, _)) = running.filter(|(_, prompt)| *prompt == index - 1) {
                        rows.push(TranscriptRow::working(heading));
                    }
                }
                Body::Tool(_) | Body::Thinking(_) if !projection.skips(block) => {
                    if let Some(joined) = run_at(block, shape) {
                        let (members, end) = group_at(blocks, index - 1, projection);
                        if members.len() > 1 {
                            let run = members.iter().map(|at| blocks[*at].clone()).collect();
                            let kind = if joined == Run::Agents {
                                RowKind::Agents
                            } else {
                                RowKind::Group
                            };
                            rows.push(TranscriptRow::new(RowId::Group(block.id), run, kind));
                            index = end;
                            continue;
                        }
                    }
                    rows.push(TranscriptRow::new(RowId::Block(block.id), vec![block.clone()], RowKind::of(block)));
                }
                // Blank thinking; an answered request's record (`allowed
                // Bash`), whose call's own row is its account, as the approved
                // transcript draws it; where the Thread works, which the head
                // and the Panel say; and a completed turn's end.
                _ if projection.skips(block) || struck.as_ref().is_some_and(|struck| struck.contains(&(index - 1))) => {}
                _ => rows.push(TranscriptRow::new(RowId::Block(block.id), vec![block.clone()], RowKind::of(block))),
            }
        }
        // Prose with more work after it in its turn is narration, the live
        // row's running work with the rest.
        let live_work = self.seam.last && shape.live.is_some() && !self.live_blocks().is_empty();
        let mut work_after = self.seam.work_below || live_work;
        for row in rows.iter_mut().rev() {
            match row.kind {
                RowKind::Activity | RowKind::Group | RowKind::Agents | RowKind::Visual => work_after = true,
                RowKind::Prompt | RowKind::Wake | RowKind::TurnEnd => work_after = false,
                RowKind::Answer { .. } => {
                    row.kind = RowKind::Answer {
                        narration: work_after,
                    };
                    row.finished = row.finished.take().filter(|_| !work_after);
                }
                _ => {}
            }
        }
        let opened = hidden(true);
        // The first row's gap is its neighbour's to say (`Assembly::stretch`).
        let mut previous = None;
        for row in rows.iter_mut() {
            let folded = row.blocks.first().is_some_and(|block| opened.contains(&block.id));
            row.gap = gap_before(previous, row.kind, folded, reading);
            previous = Some(row.kind);
        }
        rows
    }
}

fn common_prefix<T: Eq>(left: &[T], right: &[T]) -> usize {
    left.iter()
        .zip(right)
        .take_while(|(left, right)| left == right)
        .count()
}

fn common_suffix_after_prefix<T: Eq>(left: &[T], right: &[T], prefix: usize) -> usize {
    left[prefix..]
        .iter()
        .rev()
        .zip(right[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count()
}

/// The splices that turn `previous` into `next`. Past their common start
/// (any rows before the first change), they align on the first previous
/// row `next` still holds: the head before it on either side is one splice
/// — history evicted from the far end, rows prepended, or a group renamed
/// for a new oldest call — and the rest a common prefix, one splice and a
/// common suffix. So the rows between keep their place in the list,
/// whatever changes at both ends in one update.
fn splices<T: Eq + Hash>(previous: &[T], next: &[T]) -> Vec<RowSplice> {
    let start = common_prefix(previous, next);
    let (previous, next) = (&previous[start..], &next[start..]);
    let at_in_next: HashMap<&T, usize> = next.iter().enumerate().map(|(at, id)| (id, at)).collect();
    // With no previous row left, the whole remainder is the head.
    let (kept, at) = previous
        .iter()
        .enumerate()
        .find_map(|(index, id)| Some((index, *at_in_next.get(id)?)))
        .unwrap_or((previous.len(), next.len()));
    let mut splices = Vec::new();
    if kept > 0 || at > 0 {
        splices.push(RowSplice {
            old_range: start..start + kept,
            new_count: at,
        });
    }
    // After the head splice, `previous[kept]` sits at `start + at`.
    let (old, new) = (&previous[kept..], &next[at..]);
    let prefix = common_prefix(old, new);
    let suffix = common_suffix_after_prefix(old, new, prefix);
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    if prefix != old_end || prefix != new_end {
        let from = start + at;
        splices.push(RowSplice {
            old_range: from + prefix..from + old_end,
            new_count: new_end - prefix,
        });
    }
    splices
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::{
        transcript::{Input, Transcript},
        SessionEvent,
    };

    /// Answers at the Standard reading size.
    const READING: f32 = ferrite_ui::theme::T_MD;

    fn shape() -> RowShape {
        RowShape::default()
    }

    fn open(id: DisclosureId) -> Open {
        Open::These([id].into())
    }

    /// A pending Decision after the last row, `key` its draw's.
    fn decision(key: u64) -> TranscriptTail {
        use gpui::IntoElement as _;
        TranscriptTail {
            key,
            render: Rc::new(|_, _| gpui::div().into_any_element()),
        }
    }

    fn text(transcript: &mut Transcript, text: &str) {
        transcript.apply(Input::Event(SessionEvent::TextDelta { text: text.into() }));
    }

    fn prompt(transcript: &mut Transcript, text: &str) {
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

    fn bash(transcript: &mut Transcript, id: &str) {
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
    fn running() -> RowShape {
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
    fn complete(transcript: &mut Transcript, ms: u64) {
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

    fn settle(transcript: &mut Transcript, id: &str, is_error: bool) {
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

    fn call(transcript: &mut Transcript, id: &str, name: &str) {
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

    /// The next of a fixed run of numbers: the same histories every time.
    fn roll(seed: &mut u64, sides: u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed % sides) as usize
    }

    /// One more thing said or done, of every kind that shapes rows.
    fn happen(transcript: &mut Transcript, seed: &mut u64, at: usize) {
        let id = format!("call-{at}");
        let apply = |transcript: &mut Transcript, event| {
            transcript.apply(Input::Event(event));
        };
        match roll(seed, 16) {
            0 | 1 => {
                prompt(transcript, &format!("prompt {at}"));
                transcript.apply(Input::PromptObservation {
                    sent_at: format!("2026-11-{:02}T10:00:00+00:00", 1 + at / 25),
                    prompt_id: None,
                });
            }
            2 | 3 => complete(transcript, 1_000),
            4 => apply(
                transcript,
                SessionEvent::TurnEnded {
                    outcome: match roll(seed, 2) {
                        0 => ferrite_core::TurnOutcome::Interrupted,
                        _ => ferrite_core::TurnOutcome::Error("broke".into()),
                    },
                    cost_usd: None,
                },
            ),
            5 | 6 | 7 => text(transcript, ["Said. ", "Said.\n\n", "- a point\n"][roll(seed, 3)]),
            8 => apply(transcript, SessionEvent::ThinkingDelta { text: ["Hm.", " "][roll(seed, 2)].into() }),
            9 => {
                transcript.apply(Input::Notice("noted".into()));
            }
            10 => apply(
                transcript,
                SessionEvent::ToolStarted {
                    id,
                    name: ferrite_core::next_steps::CLAUDE_NAME.into(),
                    input: serde_json::json!({ "next": ["Go on"] }),
                },
            ),
            _ => {
                let names = ["Read", "Read", "Bash", "Bash", "Agent", "TodoWrite", "AskUserQuestion"];
                call(transcript, &id, names[roll(seed, names.len() as u64)]);
                match roll(seed, 6) {
                    0 => {}
                    ends => settle(transcript, &id, ends == 1),
                }
            }
        }
    }

    fn cut(blocks: &[Block], seed: &mut u64) -> Vec<Arc<[Block]>> {
        let mut pages = Vec::new();
        let mut rest = blocks;
        while !rest.is_empty() {
            let (page, after) = rest.split_at((1 + roll(seed, 24)).min(rest.len()));
            pages.push(page.into());
            rest = after;
        }
        pages
    }

    /// The rows but for an answer's links, which are its own stretch's.
    fn unlinked(rows: &TranscriptRows) -> Vec<TranscriptRow> {
        rows.rows()
            .iter()
            .map(|row| TranscriptRow {
                linked: None,
                ..(**row).clone()
            })
            .collect()
    }

    /// Wherever the pages' edges fall the rows are those of the Blocks end
    /// to end: projected at once, as each older page comes above, or again
    /// as folds open, a Decision waits and a turn starts.
    #[test]
    fn the_rows_do_not_depend_on_where_the_pages_are_cut() {
        for history in 1..400u64 {
            let mut seed = history.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut transcript = Transcript::default();
            for at in 0..90 {
                happen(&mut transcript, &mut seed, at);
            }
            let blocks = transcript.blocks();
            let prompts = blocks.iter().filter(|block| matches!(block.body, Body::Prompt(_)));
            let some = prompts.step_by(2).map(|block| DisclosureId::Turn(block.id)).collect();
            let mut kept = TranscriptRows::default();
            let pages = cut(blocks, &mut seed);
            let live = |shape: RowShape| RowShape { earlier: Some(crate::transcript::Earlier { copyable: true }), ..shape };
            for shape in [
                RowShape { tail: Some(decision(1)), ..shape() },
                RowShape { open: Open::These(some), live: Some(WorkingTail::starting(2)), ..shape() },
                live(running()),
                RowShape { open: Open::All, pending_call: Some("call-88".into()), ..running() },
            ] {
                let whole = TranscriptRows::new(blocks, &shape, READING);
                kept.reconcile(pages.clone(), &shape, READING);
                assert_eq!(unlinked(&kept), unlinked(&whole), "history {history}");
                let paged = TranscriptRows::new(pages.clone(), &shape, READING);
                assert_eq!(unlinked(&paged), unlinked(&whole), "history {history}");
                assert_eq!(paged.live_anchor(), whole.live_anchor());
                assert_eq!(paged.hidden_by(), whole.hidden_by());
                assert_eq!(paged.visual_rows(), whole.visual_rows());

                let mut held = TranscriptRows::default();
                for from in (0..pages.len()).rev() {
                    held.reconcile(pages[from..].to_vec(), &shape, READING);
                    let whole = TranscriptRows::new(&*pages[from..].concat(), &shape, READING);
                    assert_eq!(unlinked(&held), unlinked(&whole), "history {history}, from page {from}");
                }
            }
        }
    }

    /// Pages of settled turns, and the running turn after them.
    fn paged_turns(pages: usize) -> (Transcript, Vec<Arc<[Block]>>) {
        let mut transcript = Transcript::default();
        for turn in 0..pages * 5 {
            prompt(&mut transcript, "go");
            bash(&mut transcript, &format!("run-{turn}"));
            settle(&mut transcript, &format!("run-{turn}"), false);
            text(&mut transcript, "Done.");
            complete(&mut transcript, 1_000);
        }
        let blocks = transcript.blocks();
        let pages = blocks.chunks(blocks.len() / pages).map(Arc::from).collect();
        prompt(&mut transcript, "stream");
        (transcript, pages)
    }

    fn stretches(rows: &TranscriptRows) -> Vec<Rc<Stretch>> {
        rows.projected.stretches.clone()
    }

    /// The rows of an older page are projected once: not again as words
    /// stream into the newest, nor as another page comes above it. A fold
    /// opened in one page projects that page alone.
    #[test]
    fn an_unchanged_page_is_not_projected_again() {
        let (mut transcript, pages) = paged_turns(4);
        let settled = pages.iter().map(|page| page.len()).sum::<usize>();
        let held = |transcript: &Transcript, from: usize| {
            let newest = transcript.blocks()[settled..].into();
            pages[from..].iter().cloned().chain([newest]).collect::<Vec<_>>()
        };
        let mut rows = TranscriptRows::new(held(&transcript, 1), &running(), READING);
        let before = stretches(&rows);
        text(&mut transcript, "A word");
        rows.reconcile(held(&transcript, 1), &running(), READING);
        let after = stretches(&rows);
        assert_eq!(after.len(), 4);
        for (before, after) in before[..3].iter().zip(&after) {
            assert!(Rc::ptr_eq(before, after), "streamed");
        }

        rows.reconcile(held(&transcript, 0), &running(), READING);
        let above = stretches(&rows);
        // The page that was the first takes its first row's gap from the
        // page over it now; its other rows are the same.
        assert!(above[1].rows[1..].iter().zip(&after[0].rows[1..]).all(|(a, b)| Rc::ptr_eq(a, b)));
        assert!(Rc::ptr_eq(&above[2], &after[1]) && Rc::ptr_eq(&above[3], &after[2]), "a page above");

        let prompt = DisclosureId::Turn(pages[2][0].id);
        rows.reconcile(held(&transcript, 0), &RowShape { open: open(prompt), ..running() }, READING);
        let opened = stretches(&rows);
        let same: Vec<bool> = opened.iter().zip(&above).map(|(a, b)| Rc::ptr_eq(a, b)).collect();
        assert_eq!(same, [true, true, false, true, false]);
    }
}

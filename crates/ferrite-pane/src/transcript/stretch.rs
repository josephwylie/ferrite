//! The rows of one stretch of the pages (`pages`), and what they take from the
//! stretches beside it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use ferrite_core::transcript::{Block, BlockId, Body, ToolState};
use gpui::SharedString;

use super::pages::Source;
use super::rows::{gap_before, Held, Open, RowId, RowKind, RowShape, TranscriptRow};
use super::runs::{draws_nothing, gated, run_at, run_of, Run};
use super::turns::{self, Fold};
use crate::file_links::{self, TargetContext};
use crate::pane::{DisclosureId, TurnHeading};

/// The rows of one stretch of the pages, kept while nothing they read
/// changes.
#[derive(Clone, Debug)]
pub(super) struct Stretch {
    pub(super) source: Source,
    pub(super) seam: Seam,
    pub(super) facts: Facts,
    pub(super) rows: Vec<Rc<TranscriptRow>>,
    pub(super) visuals: Vec<usize>,
    pub(super) folds: Vec<Fold>,
    /// The running turn's trailing work, in the last stretch.
    pub(super) live: Option<Live>,
    /// The newest agent still working here, in the turn left open if one is.
    pub(super) agent: Option<Block>,
    /// What its answers' links were resolved against.
    pub(super) context: Rc<TargetContext>,
}

/// What a stretch's Blocks say of the stretches beside it.
#[derive(Clone, Debug)]
pub(super) struct Facts {
    /// It starts at a call, so the prose over it is narration.
    pub(super) opens_on_work: bool,
    pub(super) turn: Option<LastTurn>,
    /// It holds a prompt or a turn's end.
    pub(super) turns: bool,
    /// It holds a prompt or a next-steps box.
    pub(super) offers: bool,
    /// The first and last stamps of its prompts that name a day.
    pub(super) sent: Option<(String, String)>,
}

/// How the last turn a stretch touches stands at its end.
#[derive(Clone, Copy, Debug)]
pub(super) enum LastTurn {
    Open(BlockId),
    Ended,
}

/// What the rows of a stretch take from the pages around it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Seam {
    /// The running turn's header, in the stretch that holds its prompt.
    pub(super) heading: Option<TurnHeading>,
    /// The next stretch starts at a call.
    pub(super) work_below: bool,
    /// No prompt or turn's end follows: the failure strip speaks for the
    /// last turn here.
    pub(super) last_turn: bool,
    /// No prompt or next-steps box follows: the box here may be on offer.
    pub(super) last_offer: bool,
    /// It is the last stretch, which the running turn's trailing work is in.
    pub(super) last: bool,
    /// The stamp of the last prompt above that names a day.
    pub(super) sent_above: Option<String>,
    /// The agent the live row names when it has no work of its own.
    pub(super) agent_above: Option<Block>,
}

/// The running turn's trailing work, which its live row stands for.
#[derive(Clone, Debug)]
pub(super) struct Live {
    pub(super) work: Vec<Block>,
    pub(super) anchor: Option<DisclosureId>,
}

impl Facts {
    pub(super) fn of(source: &Source) -> Self {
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

/// What each stretch takes from the others, but for the agent above the
/// last.
pub(super) fn seams(facts: &[Facts], shape: &RowShape, running: Option<BlockId>) -> Vec<Seam> {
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
    pub(super) fn stands_for(&self, now: &Seam, facts: &Facts) -> bool {
        let day = |seam: &Seam| facts.opens_a_day(seam.sent_above.as_deref());
        day(self) == day(now)
            && Self { sent_above: None, ..self.clone() } == Self { sent_above: None, ..now.clone() }
    }
}

/// The agent the live row names when the last stretch has none: the newest
/// one still working above, in the turn left open if one is.
pub(super) fn working_agent_above(stretches: &[Rc<Stretch>]) -> Option<Block> {
    for stretch in stretches.iter().rev() {
        if stretch.agent.is_some() || matches!(stretch.facts.turn, Some(LastTurn::Open(_))) {
            return stretch.agent.clone();
        }
    }
    None
}

/// What two shapes differ in that a stretch holds or does not.
pub(super) struct ShapeChange<'a> {
    /// Every row reads it.
    all: bool,
    folds: HashSet<&'a DisclosureId>,
    /// Calls whose agent or whose next-steps box stands otherwise.
    calls: HashSet<&'a str>,
    pending: Vec<&'a str>,
}

impl<'a> ShapeChange<'a> {
    pub(super) fn between(before: &'a RowShape, after: &'a RowShape) -> Self {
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
    pub(super) fn reaches(&self, source: &Source) -> bool {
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
pub(super) struct Loose<'a>(HashMap<&'a RowId, (&'a Rc<TranscriptRow>, Option<&'a Rc<TargetContext>>)>);

impl<'a> Loose<'a> {
    pub(super) fn add(
        &mut self,
        rows: impl IntoIterator<Item = &'a Rc<TranscriptRow>>,
        context: Option<&'a Rc<TargetContext>>,
    ) {
        self.0.extend(rows.into_iter().map(|row| (&row.id, (row, context))));
    }

    pub(super) fn settle(&self, row: TranscriptRow) -> Rc<TranscriptRow> {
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

/// The rows under construction, top down, each spaced from the one before
/// it.
pub(super) struct Assembly<'a> {
    pub(super) rows: Vec<Rc<TranscriptRow>>,
    pub(super) shape: &'a RowShape,
    pub(super) reading: f32,
    pub(super) loose: &'a Loose<'a>,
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
    pub(super) fn head(&mut self, running: Option<BlockId>) {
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
    pub(super) fn stretch(&mut self, stretch: &mut Rc<Stretch>) {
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
    pub(super) fn tail(&mut self, live: &[Block]) {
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

impl Stretch {
    pub(super) fn project(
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
    pub(super) fn live_blocks(&self) -> &[Block] {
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

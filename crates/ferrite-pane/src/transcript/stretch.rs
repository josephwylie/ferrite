//! The rows of one stretch of the pages (`pages`), and what they take from the
//! stretches beside it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use ferrite_core::transcript::{Block, BlockId, Body, ToolState};

use super::pages::Source;
use super::project::Around;
use super::rows::{gap_before, RowId, RowKind, RowShape, TranscriptRow};
use super::runs::{drawn, draws_nothing, run_at, run_of, stood, Run};
use super::turns::{self, Fold};
use crate::pane::{DisclosureId, TurnHeading};

/// The rows of one stretch of the pages, kept while nothing they read
/// changes.
#[derive(Clone, Debug)]
pub(super) struct Stretch {
    pub(super) source: Source,
    pub(super) seam: Seam,
    pub(super) facts: Facts,
    pub(super) agent: Option<WorkingAgent>,
    pub(super) rows: Vec<Rc<TranscriptRow>>,
    pub(super) folds: Vec<Fold>,
    /// The running turn's trailing work, in the last stretch.
    pub(super) live: Option<Live>,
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
    /// The live row stands under it, in the last stretch.
    pub(super) live: Option<LiveRow>,
    /// The stamp of the last prompt above that names a day.
    pub(super) sent_above: Option<String>,
}

/// What the live row under the last stretch can stand for.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LiveRow {
    /// A turn runs, whose trailing work it stands for.
    pub(super) runs: bool,
    /// The agent it names with no such work.
    pub(super) agent: Option<Rc<Block>>,
}

/// The running turn's trailing work, which its live row stands for.
#[derive(Clone, Debug)]
pub(super) struct Live {
    pub(super) work: Vec<Block>,
    pub(super) anchor: Option<DisclosureId>,
}

/// The newest agent in a stretch that still works.
#[derive(Clone, Debug)]
pub(super) struct WorkingAgent {
    block: Rc<Block>,
    /// It started after the stretch's last prompt that opens a turn, or last
    /// turn's end.
    in_last_turn: bool,
}

impl WorkingAgent {
    pub(super) fn of(source: &Source, shape: &RowShape) -> Option<Self> {
        let mut in_last_turn = true;
        for block in source.iter().rev() {
            match &block.body {
                Body::Tool(tool) if shape.agents.running(tool) && run_of(tool, shape) == Some(Run::Agents) => {
                    let block = drawn(&stood(block, shape).unwrap_or_else(|| block.clone()), shape);
                    return Some(Self { block: Rc::new(block), in_last_turn });
                }
                Body::Prompt(_) if !block.steer => in_last_turn = false,
                Body::TurnEnd(_) => in_last_turn = false,
                _ => {}
            }
        }
        None
    }

    /// The agent the live row names when no work trails the running turn: the
    /// newest that still works in the turn left open, or, with none open, in
    /// all that is held.
    fn named<'a>(stretches: impl DoubleEndedIterator<Item = (&'a Facts, &'a Option<Self>)>) -> Option<Rc<Block>> {
        let mut ended = false;
        for (facts, agent) in stretches.rev() {
            if !ended && matches!(facts.turn, Some(LastTurn::Open(_))) {
                return agent.as_ref().filter(|agent| agent.in_last_turn).map(|agent| agent.block.clone());
            }
            ended |= facts.turn.is_some();
            if let Some(agent) = agent {
                return Some(agent.block.clone());
            }
        }
        None
    }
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

/// What each stretch takes from the others.
pub(super) fn seams(facts: &[Facts], agents: &[Option<WorkingAgent>], shape: &RowShape, running: Option<BlockId>) -> Vec<Seam> {
    let below = |at: usize| &facts[at + 1..];
    let live = |at: usize| {
        (below(at).is_empty() && shape.live.is_some()).then(|| LiveRow {
            runs: shape.working.is_some(),
            agent: WorkingAgent::named(facts.iter().zip(agents)),
        })
    };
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
                live: live(at),
                sent_above: sent_above.clone(),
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
    /// The rows of `source`, the stretch at `at` of those around it.
    pub(super) fn project(
        source: Source,
        seam: Seam,
        facts: Facts,
        agent: Option<WorkingAgent>,
        at: usize,
        around: &Around,
    ) -> Self {
        let shape = around.shape;
        let (said, unchanged): (Vec<&Block>, Vec<bool>) = around.blocks(&source).unzip();
        let stood: Vec<(usize, Block)> =
            said.iter().enumerate().filter_map(|(at, block)| Some((at, stood(block, shape)?))).collect();
        let mut blocks = said;
        for (at, block) in &stood {
            blocks[*at] = block;
        }
        let folds = shape.folds(&blocks);
        let live_at = seam.live.as_ref().filter(|live| live.runs).map(|_| live_start(&blocks, shape));
        let live = live_at.map(|at| {
            let work: Vec<Block> = blocks[at..].iter().map(|block| drawn(block, shape)).collect();
            Live { anchor: anchor_of(&work), work }
        });
        let mut stretch = Self {
            source: source.clone(),
            seam,
            facts,
            agent,
            rows: Vec::new(),
            folds,
            live,
        };
        let rows = stretch.rows_of(&blocks, &unchanged, live_at, at, around);
        stretch.rows = rows.into_iter().map(|row| around.loose.settle(row)).collect();
        stretch
    }

    /// Whether one of its answers looked up any of `names`.
    pub(super) fn looked_up(&self, names: &HashSet<String>) -> bool {
        let mut linked = self.rows.iter().filter_map(|row| row.linked.as_ref());
        !names.is_empty() && linked.any(|linked| linked.names.iter().any(|name| names.contains(name)))
    }

    /// What the live row stands for: the running turn's trailing work, else
    /// the agent still working.
    pub(super) fn live_blocks(&self) -> &[Block] {
        match &self.live {
            Some(live) if !live.work.is_empty() => &live.work,
            _ => {
                let agent = self.seam.live.as_ref().and_then(|live| live.agent.as_deref());
                agent.map_or(&[], std::slice::from_ref)
            }
        }
    }

    /// The rows of `blocks`; those `unchanged` read as they did in the rows
    /// before.
    fn rows_of(
        &self,
        blocks: &[&Block],
        unchanged: &[bool],
        live: Option<usize>,
        stretch: usize,
        around: &Around,
    ) -> Vec<TranscriptRow> {
        let Around { shape, reading, loose, .. } = *around;
        // The Blocks of the row `id`: the row's own from before, when they
        // are the same.
        let own = |id: &RowId, members: &[usize]| -> Rc<[Block]> {
            loose
                .row(id)
                .map(|row| &row.blocks)
                .filter(|held| {
                    held.len() == members.len()
                        && members.iter().zip(held.iter()).all(|(&at, held)| unchanged[at] && held.id == blocks[at].id)
                })
                .cloned()
                .unwrap_or_else(|| members.iter().map(|&at| drawn(blocks[at], shape)).collect())
        };
        let is_open = |fold: &Fold| shape.open.holds(&DisclosureId::Turn(fold.prompt));
        let hidden_in = |folds: &mut dyn Iterator<Item = &Fold>| -> HashSet<BlockId> {
            folds.flat_map(|fold| fold.hidden.iter().copied()).collect()
        };
        let mut projection = Projection {
            shape,
            skipped: hidden_in(&mut self.folds.iter().filter(|fold| !is_open(fold))),
        };
        if let (Some(at), Some(live)) = (live, &self.live) {
            if !live.anchor.as_ref().is_some_and(|anchor| shape.open.holds(anchor)) {
                projection.skipped.extend(blocks[at..].iter().map(|block| block.id));
            }
        }
        // A next-steps box draws only while its steps are on offer and none of them
        // was pressed.
        let offered = ferrite_core::next_steps::offered(blocks.iter().copied())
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
            let block = blocks[index];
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
                let own = own(&id, &(start..index).collect::<Vec<_>>());
                rows.push(TranscriptRow {
                    linked: Some(around.linked(&id, &source, (stretch, start))),
                    source: Some(source.into()),
                    finished: run.iter().find_map(|block| times.get(&block.id)).map(|at| at.to_string()),
                    ..TranscriptRow::new(id, own, RowKind::Answer { narration: false })
                });
                continue;
            }
            index += 1;
            let alone = |id: RowId, kind| {
                let own = own(&id, &[index - 1]);
                TranscriptRow::new(id, own, kind)
            };
            match &block.body {
                Body::Prompt(_) => {
                    // A turn on another day than the one before it opens
                    // under its date.
                    if let Some(sent) = block.sent_at.as_deref().and_then(day_of) {
                        let line = RowId::Divider(block.id);
                        if day.is_some_and(|day| day != sent) && !shape.withheld.contains(&line) {
                            rows.push(alone(line, RowKind::Divider));
                        }
                        day = Some(sent);
                    }
                    rows.push(alone(
                        RowId::Block(block.id),
                        if block.wake.is_some() { RowKind::Wake } else { RowKind::Prompt },
                    ));
                    let fold = self.folds.iter().find(|fold| fold.prompt == block.id);
                    if let Some(fold) = fold.filter(|_| !shape.withheld.contains(&RowId::TurnFold(block.id))) {
                        let face = Fold {
                            prompt: fold.prompt,
                            label: fold.label.clone(),
                            started: fold.started.clone(),
                            hidden: Vec::new(),
                        };
                        rows.push(TranscriptRow {
                            fold: Some(Rc::new(face)),
                            ..TranscriptRow::new(RowId::TurnFold(block.id), [], RowKind::TurnFold)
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
                            let id = RowId::Group(block.id);
                            let own = own(&id, &members);
                            let kind = if joined == Run::Agents {
                                RowKind::Agents
                            } else {
                                RowKind::Group
                            };
                            rows.push(TranscriptRow::new(id, own, kind));
                            index = end;
                            continue;
                        }
                    }
                    rows.push(alone(RowId::Block(block.id), RowKind::of(block)));
                }
                // Blank thinking; an answered request's record (`allowed
                // Bash`), whose call's own row is its account, as the approved
                // transcript draws it; where the Thread works, which the head
                // and the Panel say; and a completed turn's end.
                _ if projection.skips(block) || struck.as_ref().is_some_and(|struck| struck.contains(&(index - 1))) => {}
                _ => rows.push(alone(RowId::Block(block.id), RowKind::of(block))),
            }
        }
        // Prose with more work after it in its turn is narration, the live
        // row's running work with the rest.
        let mut work_after = self.seam.work_below || !self.live_blocks().is_empty();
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
        // A fold held open under the reader leaves its work spaced as it was.
        let opened = |fold: &&Fold| is_open(fold) && !shape.held_open.contains(&DisclosureId::Turn(fold.prompt));
        let opened = hidden_in(&mut self.folds.iter().filter(opened));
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
    fn folds(&self, blocks: &[&Block]) -> Vec<Fold> {
        turns::folds(
            blocks,
            |block| !draws_nothing(block, self),
            |block| run_at(block, self) == Some(Run::Agents),
        )
    }
}

/// Where the running turn's live row's work starts: the newest step of the turn's trailing work
/// (`turns::trailing_work`) and the steps of its run (`run_at`) still going
/// beside it. The runs that ended before it keep their rows over the live
/// row, as the prototype's `Read 3 files` stands over `Editing theme.rs`,
/// and so do the calls of its own run that settled, as its `Ran 2 commands
/// and changed 1 file` stands over `Editing shelf.rs`.
fn live_start(blocks: &[&Block], shape: &RowShape) -> usize {
    let from = turns::open_turn(blocks).map_or(0, |prompt| prompt + 1);
    let draws = |block: &Block| !draws_nothing(block, shape);
    let start = turns::trailing_work(blocks, from, draws);
    let Some(last) = (start..blocks.len()).rev().find(|at| draws(blocks[*at])) else {
        return start;
    };
    let settled =
        |block: &Block| matches!(&block.body, Body::Tool(tool) if tool.state != ToolState::Running);
    let run = run_at(blocks[last], shape);
    let mut first = last;
    for at in (start..last).rev().filter(|at| draws(blocks[*at])) {
        if run.is_none() || run_at(blocks[at], shape) != run || settled(blocks[at]) {
            break;
        }
        first = at;
    }
    first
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
fn struck_failure(blocks: &[&Block]) -> Option<Range<usize>> {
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
fn group_at(blocks: &[&Block], start: usize, projection: &Projection) -> (Vec<usize>, usize) {
    let run = run_at(blocks[start], projection.shape);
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

/// When each turn's answer finished, by the turn's last prose block: its
/// turn end's `completed_at` (`7:31 pm`), when core observed one.
fn answer_times<'a>(blocks: &[&'a Block]) -> HashMap<BlockId, &'a String> {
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

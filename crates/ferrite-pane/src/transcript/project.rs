//! Projecting the pages a transcript holds into its rows, stretch by stretch
//! (`pages`): what nothing changed for is kept.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use ferrite_core::transcript::{Block, BlockId, Body};

use super::named::{nearest, renamed, Named};
use super::pages::{self, Page, Source};
use super::rows::{gap_before, Held, Open, RowId, RowKind, RowShape, TranscriptRow};
use super::runs::gated;
use super::stretch::{seams, Facts, LastTurn, Stretch, WorkingAgent};
use crate::file_links::{link_targets, Linked, TargetContext};
use crate::pane::DisclosureId;

/// What the rows were projected from, and the stretches of it they came in,
/// top down.
#[derive(Debug, Default)]
pub(super) struct Projected {
    pub(super) pages: Vec<Page>,
    shape: RowShape,
    reading: f32,
    pub(super) stretches: Vec<Rc<Stretch>>,
    /// The paths each stretch's calls named.
    named: Vec<Rc<Named>>,
    /// The running turn's prompt, when it is held.
    pub(super) running: Option<BlockId>,
}

impl Projected {
    /// The rows of `pages` under `shape`, where `rows` are those of this.
    pub(super) fn again(
        &self,
        pages: Vec<Arc<[Block]>>,
        shape: &RowShape,
        reading: f32,
        rows: &[Rc<TranscriptRow>],
    ) -> (Self, Vec<Rc<TranscriptRow>>) {
        let pages = Page::read(pages, &self.pages);
        let sources = pages::stretches(&pages, shape);
        let change = ShapeChange::between(&self.shape, shape);
        let same_checkout = self.shape.workspace == shape.workspace;

        // The stretch each was before, when its Blocks are the same.
        let was: Vec<Option<usize>> =
            sources.iter().map(|source| self.stretches.iter().position(|old| old.source == *source)).collect();
        let of = |was: Option<usize>| was.map(|at| &self.stretches[at]);
        let facts: Vec<Facts> = sources
            .iter()
            .zip(&was)
            .map(|(source, was)| of(*was).map_or_else(|| Facts::of(source), |old| old.facts.clone()))
            .collect();
        let named: Vec<Rc<Named>> = sources
            .iter()
            .zip(&was)
            .map(|(source, was)| match was.filter(|_| same_checkout) {
                Some(at) => self.named[at].clone(),
                None => Rc::new(Named::of(source.iter(), shape.workspace.as_deref())),
            })
            .collect();
        let renamed = self.renamed(&pages, &sources, &named);

        // Kept: the same Blocks, between the same neighbours, under a shape
        // that differs in nothing they hold.
        let mut kept: Vec<Option<Rc<Stretch>>> = was
            .iter()
            .map(|was| of(*was).filter(|old| self.reading == reading && !change.reaches(old)).cloned())
            .collect();
        let agents: Vec<Option<WorkingAgent>> = sources
            .iter()
            .zip(&kept)
            .map(|(source, old)| {
                old.as_ref().map_or_else(|| WorkingAgent::of(source, shape), |old| old.agent.clone())
            })
            .collect();
        let running = shape.working.as_ref().and_then(|_| {
            match facts.iter().rev().find_map(|facts| facts.turn)? {
                LastTurn::Open(prompt) => Some(prompt),
                LastTurn::Ended => None,
            }
        });
        let seams = seams(&facts, &agents, shape, running);
        for ((kept, seam), facts) in kept.iter_mut().zip(&seams).zip(&facts) {
            *kept = kept.take().filter(|old| old.seam.stands_for(seam, facts) && !old.looked_up(&renamed));
        }

        let mut loose = Loose::default();
        for old in &self.stretches {
            if !kept.iter().flatten().any(|kept| Rc::ptr_eq(kept, old)) {
                loose.add(&old.rows);
            }
        }
        let heads = |row: &&Rc<TranscriptRow>| matches!(row.kind, RowKind::Above | RowKind::Parent | RowKind::Working);
        loose.add(rows.iter().take_while(heads));
        loose.add(rows.iter().rev().take_while(|row| row.kind.trails()));

        let around = Around {
            shape,
            reading,
            loose: &loose,
            named: &named,
            renamed: &renamed,
            change: &change,
            held: if same_checkout { &self.pages } else { &[] },
        };
        let mut rows = Assembly { rows: Vec::new(), shape, reading, loose: &loose };
        rows.head(running);
        let mut stretches: Vec<Rc<Stretch>> = Vec::with_capacity(sources.len());
        let parts = sources.into_iter().zip(seams).zip(facts).zip(agents).zip(kept).enumerate();
        for (at, ((((source, seam), facts), agent), kept)) in parts {
            let mut stretch =
                kept.unwrap_or_else(|| Rc::new(Stretch::project(source, seam, facts, agent, at, &around)));
            rows.stretch(&mut stretch);
            stretches.push(stretch);
        }
        rows.tail(stretches.last().map_or(&[], |last| last.live_blocks()));

        let rows = rows.rows;
        let projected = Self { pages, shape: shape.clone(), reading, stretches, named, running };
        (projected, rows)
    }

    /// The file names the answers held read otherwise with `named` in place
    /// of this one's.
    fn renamed(&self, pages: &[Page], sources: &[Source], named: &[Rc<Named>]) -> HashSet<String> {
        let gone = self.named.iter().filter(|old| !named.iter().any(|new| Rc::ptr_eq(old, new))).cloned();
        let gone: Vec<Rc<Named>> = gone.collect();
        // The pages above the one that was the oldest.
        let oldest = self.pages.iter().find_map(|page| page.blocks.first()).map(|block| block.id);
        let older = pages.iter().position(|page| page.blocks.first().map(|block| block.id) == oldest);
        let older = &pages[..older.unwrap_or(0)];
        let new = named.iter().zip(sources).filter(|(new, _)| !self.named.iter().any(|old| Rc::ptr_eq(old, new)));
        let new: Vec<(Rc<Named>, usize)> = new
            .map(|(new, source)| (new.clone(), source.within(older).take_while(|(_, older)| *older).count()))
            .collect();
        renamed(&gone, &new)
    }
}

/// What a stretch is projected among.
pub(super) struct Around<'a> {
    pub(super) shape: &'a RowShape,
    pub(super) reading: f32,
    pub(super) loose: &'a Loose<'a>,
    named: &'a [Rc<Named>],
    renamed: &'a HashSet<String>,
    change: &'a ShapeChange<'a>,
    /// The pages the rows before were projected from.
    held: &'a [Page],
}

impl Around<'_> {
    /// The Blocks of `source`, each with whether its row, if it had one,
    /// read it as it does now.
    pub(super) fn blocks<'b>(&'b self, source: &'b Source) -> impl Iterator<Item = (&'b Block, bool)> {
        source.within(self.held).map(|(block, held)| (block, held && !self.change.touches(block)))
    }

    /// The answer `id` reading `source`, which starts at `at`, linked: again
    /// only when its source or what it looks up changed.
    pub(super) fn linked(&self, id: &RowId, source: &str, at: (usize, usize)) -> Linked {
        let was = self.loose.row(id).filter(|old| old.source() == Some(source)).and_then(|old| old.linked.as_ref());
        // Another checkout: no page is held as it was.
        let stands = |was: &&Linked| !self.held.is_empty() && !was.names.iter().any(|name| self.renamed.contains(name));
        was.filter(stands).cloned().unwrap_or_else(|| {
            let context = TargetContext {
                workspace: self.shape.workspace.as_deref(),
                named: &|name| nearest(self.named, at, name),
            };
            link_targets(source, &context)
        })
    }
}

/// What two shapes differ in that a stretch holds or does not.
struct ShapeChange<'a> {
    /// Every row reads it.
    all: bool,
    /// Folds, and the running turn's trailing work.
    folds: HashSet<&'a DisclosureId>,
    /// Prompts whose fold's row is drawn in one alone.
    prompts: HashSet<BlockId>,
    /// Calls whose agent or whose next-steps box stands otherwise.
    calls: HashSet<&'a str>,
    pending: Vec<&'a str>,
}

impl<'a> ShapeChange<'a> {
    fn between(before: &'a RowShape, after: &'a RowShape) -> Self {
        let (all_opened, mut folds): (bool, HashSet<_>) = match (&before.open, &after.open) {
            (Open::These(before), Open::These(after)) => (false, before.symmetric_difference(after).collect()),
            (before, after) => (before != after, HashSet::new()),
        };
        folds.extend(before.held_open.symmetric_difference(&after.held_open));
        let pending = match before.pending_call == after.pending_call {
            true => Vec::new(),
            false => before.pending_call.iter().chain(&after.pending_call).map(String::as_str).collect(),
        };
        Self {
            all: all_opened || before.workspace != after.workspace,
            folds,
            prompts: before.withheld.symmetric_difference(&after.withheld).filter_map(RowId::beside).collect(),
            calls: before
                .agents
                .differ(&after.agents)
                .chain(before.spent.symmetric_difference(&after.spent).map(String::as_str))
                .collect(),
            pending,
        }
    }

    /// Whether the rows of `stretch` read any of it.
    fn reaches(&self, stretch: &Stretch) -> bool {
        let anchor = stretch.live.as_ref().and_then(|live| live.anchor.as_ref());
        self.all
            || anchor.is_some_and(|anchor| self.folds.contains(anchor))
            || !(self.folds.is_empty()
                && self.prompts.is_empty()
                && self.calls.is_empty()
                && self.pending.is_empty())
                && stretch.source.iter().any(|block| self.touches(block))
    }

    fn touches(&self, block: &Block) -> bool {
        match &block.body {
            Body::Prompt(_) => {
                self.folds.contains(&DisclosureId::Turn(block.id)) || self.prompts.contains(&block.id)
            }
            Body::Tool(tool) => {
                self.calls.contains(tool.call.as_str())
                    || self.pending.iter().any(|pending| gated(&tool.call, pending))
            }
            Body::NextSteps(steps) => self.calls.contains(steps.call.as_str()),
            _ => false,
        }
    }
}

/// The rows of stretches that are not kept, by name: a row that comes out
/// as it was keeps its identity.
#[derive(Default)]
pub(super) struct Loose<'a>(HashMap<&'a RowId, &'a Rc<TranscriptRow>>);

impl<'a> Loose<'a> {
    fn add(&mut self, rows: impl IntoIterator<Item = &'a Rc<TranscriptRow>>) {
        self.0.extend(rows.into_iter().map(|row| (&row.id, row)));
    }

    pub(super) fn row(&self, id: &RowId) -> Option<&'a Rc<TranscriptRow>> {
        self.0.get(id).copied()
    }

    pub(super) fn settle(&self, row: TranscriptRow) -> Rc<TranscriptRow> {
        match self.row(&row.id) {
            Some(old) if **old == row => old.clone(),
            _ => Rc::new(row),
        }
    }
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
        if self.shape.above.is_some() {
            self.push(TranscriptRow::new(RowId::Above, [], RowKind::Above));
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
        if shape.below.is_some() {
            self.push(TranscriptRow::new(RowId::Below, [], RowKind::Below));
        }
        if let Some(tail) = &shape.tail {
            self.push(TranscriptRow::added(RowId::Tail, RowKind::Tail, Held::Tail(tail.clone())));
        }
    }
}

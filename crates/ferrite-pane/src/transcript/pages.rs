//! The Blocks a transcript draws, in pages, and where their rows are cut.
//!
//! The rows are those of the pages laid end to end, wherever a page's edge
//! falls: a turn's fold, a group and an answer cross edges. So rows are not
//! projected page by page but in stretches, and each page has one seam: the
//! first of its Blocks (`Page::seam`) whose rows depend on nothing above it
//! but the kind of the row there and the day. What stands before the seam
//! joins the stretch above. A page with no seam joins it whole.

use std::{ops::Range, sync::Arc};

use ferrite_core::transcript::{Block, Body};

use super::rows::RowShape;
use super::runs::{draws_nothing, run_at};

/// What a page does to the turn around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    /// A prompt opens a turn.
    Opens,
    /// A turn ends.
    Ends,
}

fn mark(block: &Block) -> Option<Mark> {
    match block.body {
        Body::Prompt(_) if !block.steer => Some(Mark::Opens),
        Body::TurnEnd(_) => Some(Mark::Ends),
        _ => None,
    }
}

/// One page and the marks a seam below or above it is decided by, read once.
#[derive(Clone, Debug)]
pub(super) struct Page {
    pub(super) blocks: Arc<[Block]>,
    first: Option<Mark>,
    last: Option<Mark>,
    /// Its first prompt that opens a turn.
    opening: Option<usize>,
}

/// The turn a page starts in, going down the pages.
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    /// No prompt above opens it: its work can have no fold.
    Unheaded,
    Open,
    Settled,
}

impl Page {
    fn new(blocks: Arc<[Block]>) -> Self {
        let mut marks = blocks.iter().filter_map(mark);
        let first = marks.next();
        Self {
            first,
            last: marks.next_back().or(first),
            opening: blocks.iter().position(|block| mark(block) == Some(Mark::Opens)),
            blocks,
        }
    }

    /// `pages` read, those `known` already as they were. A row is named by its
    /// Block, whatever page that is in, so no two Blocks have one id.
    pub(super) fn read(pages: Vec<Arc<[Block]>>, known: &[Page]) -> Vec<Page> {
        #[cfg(debug_assertions)]
        {
            let mut ids = std::collections::HashSet::new();
            let twice = pages.iter().flat_map(|page| page.iter()).find(|block| !ids.insert(block.id));
            assert!(twice.is_none(), "two Blocks are named {:?}", twice.map(|block| block.id));
        }
        pages
            .into_iter()
            .map(|blocks| {
                known
                    .iter()
                    .find(|page| Arc::ptr_eq(&page.blocks, &blocks))
                    .cloned()
                    .unwrap_or_else(|| Page::new(blocks))
            })
            .collect()
    }

    /// The turn the page after this one starts in.
    fn turn_after(&self, before: Turn) -> Turn {
        match self.last {
            None => before,
            Some(Mark::Opens) => Turn::Open,
            Some(Mark::Ends) if before == Turn::Unheaded && self.opening.is_none() => Turn::Unheaded,
            Some(Mark::Ends) => Turn::Settled,
        }
    }

    /// The first Block here to start a stretch at. A prompt that opens a
    /// turn always can. So can a call or a visual that draws, with two
    /// provisos: no fold reaches it (`turn` never settles under a prompt
    /// held here), and it does not join the calls `above` it in one group.
    /// Such a Block also says what the prose above it is: narration over a
    /// call, an answer over a prompt.
    fn seam<'a>(
        &'a self,
        turn: Turn,
        settles: bool,
        above: impl Iterator<Item = &'a Block> + Clone,
        shape: &RowShape,
    ) -> Option<usize> {
        if turn == Turn::Settled || (turn == Turn::Open && settles) {
            return self.opening;
        }
        let until = self.opening.unwrap_or(self.blocks.len());
        (0..until)
            .find(|&at| {
                is_work(&self.blocks[at], shape)
                    && !joins(&self.blocks[at], self.blocks[..at].iter().rev().chain(above.clone()), shape)
            })
            .or(self.opening)
    }
}

fn is_work(block: &Block, shape: &RowShape) -> bool {
    matches!(block.body, Body::Tool(_) | Body::Visual(_)) && !draws_nothing(block, shape)
}

/// Whether `block` folds into one group with the last row of `above`, which
/// runs upwards from it.
fn joins<'a>(block: &Block, mut above: impl Iterator<Item = &'a Block>, shape: &RowShape) -> bool {
    let Some(run) = run_at(block, shape) else {
        return false;
    };
    above
        // A next-steps box is read across once it is spent.
        .find(|block| !draws_nothing(block, shape) && !matches!(block.body, Body::NextSteps(_)))
        .is_some_and(|last| run_at(last, shape) == Some(run))
}

/// The Blocks of one stretch: parts of pages that follow each other.
#[derive(Clone, Debug)]
pub(super) struct Source(Vec<(Arc<[Block]>, Range<usize>)>);

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().zip(&other.0).all(|((page, range), (other, other_range))| {
                (Arc::ptr_eq(page, other) && range == other_range)
                    // From the end: what streams is there.
                    || page[range.clone()].iter().rev().eq(other[other_range.clone()].iter().rev())
            })
    }
}

impl Source {
    /// Its Blocks, each with whether its page is one of `pages`.
    pub(super) fn within<'a>(&'a self, pages: &'a [Page]) -> impl Iterator<Item = (&'a Block, bool)> {
        self.0.iter().flat_map(|(page, range)| {
            let within = pages.iter().any(|held| Arc::ptr_eq(&held.blocks, page));
            page[range.clone()].iter().map(move |block| (block, within))
        })
    }

    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &Block> {
        self.0.iter().flat_map(|(page, range)| &page[range.clone()])
    }
}

/// `pages` as the stretches their rows are projected in, top down. A lone
/// page is one stretch, and no pages one of no Blocks.
pub(super) fn stretches(pages: &[Page], shape: &RowShape) -> Vec<Source> {
    let mut stretches: Vec<Source> = Vec::new();
    let mut turn = Turn::Unheaded;
    let lone = pages.len() == 1;
    for (at, page) in pages.iter().enumerate() {
        let settles = pages[at..].iter().find_map(|page| page.first) == Some(Mark::Ends);
        let above = pages[..at].iter().rev().flat_map(|page| page.blocks.iter().rev());
        let seam = match page.seam(turn, settles, above, shape) {
            Some(seam) if !lone => seam,
            _ => page.blocks.len(),
        };
        turn = page.turn_after(turn);
        if seam > 0 {
            let head = (page.blocks.clone(), 0..seam);
            match stretches.last_mut() {
                Some(above) => above.0.push(head),
                None => stretches.push(Source(vec![head])),
            }
        }
        if seam < page.blocks.len() {
            stretches.push(Source(vec![(page.blocks.clone(), seam..page.blocks.len())]));
        }
    }
    if stretches.is_empty() {
        stretches.push(Source(Vec::new()));
    }
    stretches
}

#[cfg(test)]
mod tests;

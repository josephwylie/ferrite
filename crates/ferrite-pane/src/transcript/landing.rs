//! Landing on a message a search across past Threads found (ADR 0060):
//! what hides it opens, its row comes into view and the words looked for
//! are marked in it, as a Go to source marks a quote.

use std::rc::Rc;

use ferrite_core::search::Query;
use ferrite_core::transcript::BlockId;
use gpui::Context;

use super::{Navigate, TranscriptRows, TranscriptView};
use crate::find::Said;
use crate::pane::{DisclosureId, DisclosureState};
use crate::select::RunText;

pub(super) struct Landing {
    /// The Blocks of the message, in order.
    message: Vec<BlockId>,
    words: Rc<Query>,
    /// The disclosures already asked to open: a toggle is never asked twice.
    opening: Vec<DisclosureId>,
}

impl TranscriptView {
    /// Bring where `message` says `words` into view, marked.
    pub fn land_on(&mut self, message: Vec<BlockId>, words: Rc<Query>, cx: &mut Context<Self>) {
        self.landing = Some(Landing { message, words, opening: Vec::new() });
        self.land(cx);
        cx.notify();
    }

    /// Ask what hides the message to open, which comes back here, then go
    /// to the first text of it that says the words together, or else all of
    /// them, or else any. Words it holds only in its markup are not drawn,
    /// so none is marked and the message's top is brought to the top.
    pub(super) fn land(&mut self, cx: &mut Context<Self>) {
        let Some(mut landing) = self.landing.take() else {
            return;
        };
        let texts = self.texts_of(&landing.message);
        let words = &landing.words;
        let first = |says: &dyn Fn(&str) -> bool| texts.iter().find(|(_, text)| says(&text.find_text()));
        let together = first(&|text| text.lines().any(|line| !words.phrases(line).is_empty()));
        let holding = together
            .or_else(|| first(&|text| words.find(text).is_some()))
            .or_else(|| first(&|text| !words.words(text).is_empty()));
        let together = together.is_some();
        let Some((block, shown)) = holding.or(texts.first()) else {
            // Nothing of it is text: its row is what there is to go to.
            if let Some(row) = landing.message.iter().find_map(|block| self.row_holding(*block)) {
                self.navigate(Navigate::Cite { row }, cx);
            }
            return;
        };
        let mut shut = shown.reveals.clone();
        shut.retain(|id| self.tool_state(id) != DisclosureState::Expanded);
        if !shut.is_empty() {
            shut.retain(|id| !landing.opening.contains(id));
            landing.opening.extend(shut.iter().cloned());
            for id in shut {
                self.toggle_disclosure(id, cx);
            }
            self.landing = Some(landing);
            return;
        }
        let Some(row) = self.row_holding(*block) else {
            return;
        };
        match holding {
            Some((_, text)) => {
                let said = Said { words: landing.words, together };
                let query = crate::find::Query { said: Some(said), ..Default::default() };
                self.mark_passage(row, text.key.clone(), query, cx);
            }
            None => self.navigate(Navigate::Cite { row }, cx),
        }
    }

    /// The texts the rows of `message` draw once nothing hides them, each
    /// with the Block its row begins with.
    fn texts_of(&self, message: &[BlockId]) -> Vec<(BlockId, RunText)> {
        let blocks = &self.input.body.blocks;
        let shape = self.input.shape();
        let open = TranscriptRows::new(blocks, &shape.opened(blocks), self.grid().size);
        let mut rows: Vec<_> = message.iter().filter_map(|block| super::reply::row_of(&open, *block)).collect();
        rows.dedup();
        let runs = self.open_runs(&shape);
        rows.into_iter()
            .filter_map(|row| open.get(row).and_then(|row| Some((row.blocks().first()?.id, row))))
            .flat_map(|(block, row)| {
                let (_, texts) = runs.capture_members(|| {
                    runs.begin_row();
                    self.collect_row_text(row, &runs, true);
                });
                texts.into_iter().map(move |text| (block, text))
            })
            .collect()
    }
}

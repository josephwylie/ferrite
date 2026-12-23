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
    /// The Block the message begins with.
    block: BlockId,
    words: Rc<Query>,
    /// The disclosures already asked to open: a toggle is never asked twice.
    opening: Vec<DisclosureId>,
}

impl TranscriptView {
    /// Bring the message that begins with `block` into view, `words` marked
    /// in it.
    pub fn land_on(&mut self, block: BlockId, words: Rc<Query>, cx: &mut Context<Self>) {
        self.landing = Some(Landing { block, words, opening: Vec::new() });
        self.land(cx);
        cx.notify();
    }

    /// Ask what hides the message to open, which comes back here, then go
    /// to it. Words it holds only in its markup are not drawn, so none is
    /// marked and the message's top is brought to the top.
    pub(super) fn land(&mut self, cx: &mut Context<Self>) {
        let Some(mut landing) = self.landing.take() else {
            return;
        };
        let texts = self.texts_of(landing.block);
        let holding = texts.iter().find_map(|text| {
            let rendered = text.find_text();
            let found = landing.words.find(&rendered)?;
            let together = found.together && rendered.lines().any(|line| !landing.words.phrases(line).is_empty());
            Some((text, together))
        });
        let shown = holding.map(|(text, _)| text).or(texts.first());
        let mut shut: Vec<_> = shown.map(|text| text.reveals.clone()).unwrap_or_default();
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
        let Some(row) = self.row_holding(landing.block) else {
            return;
        };
        match holding {
            Some((text, together)) => {
                let said = Said { words: landing.words, together };
                let query = crate::find::Query { said: Some(said), ..Default::default() };
                self.mark_passage(row, text.key.clone(), query, cx);
            }
            None => self.navigate(Navigate::Cite { row }, cx),
        }
    }

    /// The texts the row of `block` draws once nothing hides it.
    fn texts_of(&self, block: BlockId) -> Vec<RunText> {
        let blocks = &self.input.body.blocks;
        let shape = self.input.shape();
        let open = TranscriptRows::new(blocks, &shape.opened(blocks), self.grid().size);
        let Some(row) = super::reply::row_of(&open, block).and_then(|row| open.get(row)) else {
            return Vec::new();
        };
        let runs = self.open_runs(&shape);
        let (_, texts) = runs.capture_members(|| {
            runs.begin_row();
            self.collect_row_text(row, &runs, true);
        });
        texts
    }
}

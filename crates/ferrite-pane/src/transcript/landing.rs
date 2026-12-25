//! Landing on a message a search across past Threads found (ADR 0060):
//! what hides it opens, its row comes into view and the words looked for
//! are marked in it, as a Go to source marks a quote.

use std::ops::Range;
use std::rc::Rc;

use ferrite_core::search::Query;
use ferrite_core::thread_log::page::Place;
use ferrite_core::transcript::{Block, BlockId, Body};
use gpui::Context;

use super::look::Goal;
use super::rows::joined;
use super::{Navigate, TranscriptEvent, TranscriptRows, TranscriptView};
use crate::find::Said;
use crate::pane::{DisclosureId, DisclosureState};
use crate::select::RunText;

pub(super) struct Landing {
    /// The lines of the log the message is on.
    pub(super) message: Range<Place>,
    words: Rc<Query>,
    /// The disclosures already asked to open: a toggle is never asked twice.
    opening: Vec<DisclosureId>,
    /// The rows with every fold, group, call, thought and clamp open.
    open: TranscriptRows,
}

/// One text of the message.
struct Part {
    /// The Block its row begins with.
    block: BlockId,
    text: RunText,
    /// What the message says in it, a line for each run.
    said: String,
    /// What a message before it says in the same text: two answers with
    /// nothing between them are drawn as one.
    before: String,
}

impl TranscriptView {
    /// Bring where the message on the lines of `message` says `words` into
    /// view, marked, once its rows are here.
    pub fn land_on(&mut self, message: Range<Place>, words: Rc<Query>, cx: &mut Context<Self>) {
        let landing = Landing { message, words, opening: Vec::new(), open: TranscriptRows::default() };
        self.go(Goal::Message(landing), cx);
        cx.notify();
    }

    /// Ask what hides the message to open, which comes back here, then go
    /// to the first text of it that says the words together, or else all of
    /// them, or else any. Words it holds only in its markup are not drawn,
    /// so none is marked and the message's top is brought to the top.
    pub(super) fn land(&mut self, mut landing: Landing, cx: &mut Context<Self>) {
        landing.open.reconcile(self.rows.pages(), &self.open_shape(), self.grid().size);
        // What was thought or done before the next message was not searched.
        let says = |block: &&Block| matches!(block.body, Body::Prompt(_)) || block.markdown.is_some();
        let of_it = |block: &&Block| landing.message.contains(&block.id.line());
        let message: Vec<_> = self.rows.blocks().filter(of_it).filter(says).map(|block| block.id).collect();
        let parts = self.parts_of(&message, &landing.open);
        let words = &landing.words;
        let first = |says: &dyn Fn(&str) -> bool| parts.iter().find(|part| says(&part.said));
        let together = first(&|text| text.lines().any(|line| !words.phrases(line).is_empty()));
        let holding = together
            .or_else(|| first(&|text| words.find(text).is_some()))
            .or_else(|| first(&|text| !words.words(text).is_empty()));
        let together = together.is_some();
        let Some(shown) = holding.or(parts.first()) else {
            // What stands there now is what there is to go to.
            cx.emit(TranscriptEvent::MessageGone);
            let after = self.rows.blocks().find(|block| block.id.line() >= landing.message.start);
            if let Some(row) = after.and_then(|block| self.row_holding(block.id)) {
                self.navigate(Navigate::Cite { row }, cx);
            }
            return;
        };
        let mut shut = shown.text.reveals.clone();
        shut.retain(|id| self.tool_state(id) != DisclosureState::Expanded);
        if !shut.is_empty() {
            shut.retain(|id| !landing.opening.contains(id));
            landing.opening.extend(shut.iter().cloned());
            for id in shut {
                self.toggle_disclosure(id, cx);
            }
            self.goal = Some(Goal::Message(landing));
            return;
        }
        let Some(row) = self.row_holding(shown.block) else {
            return;
        };
        match holding {
            Some(part) => {
                let said = Said { words: landing.words, together };
                let query = crate::find::Query { said: Some(said), ..Default::default() };
                let before = part.before.lines().map(|line| query.matches(line).len()).sum();
                self.mark_passage(row, (part.text.key.clone(), before), query, cx);
            }
            None => self.navigate(Navigate::Cite { row }, cx),
        }
    }

    /// The texts the rows of `message` draw in `open`, where nothing hides
    /// them.
    fn parts_of(&self, message: &[BlockId], open: &TranscriptRows) -> Vec<Part> {
        let mut rows: Vec<_> = message.iter().filter_map(|block| super::reply::row_of(open, *block)).collect();
        rows.dedup();
        let runs = self.open_runs(open);
        rows.into_iter()
            .filter_map(|row| open.get(row).and_then(|row| Some((row.blocks().first()?.id, row))))
            .flat_map(|(block, row)| {
                let (_, texts) = runs.capture_members(|| {
                    runs.begin_row();
                    self.collect_row_text(&self.input, row, &runs, true);
                });
                texts.into_iter().map(move |text| {
                    if row.source().is_none() {
                        return Part { block, said: text.find_text(), before: String::new(), text };
                    }
                    let of_it = |block: &Block| message.contains(&block.id);
                    let from = row.blocks().iter().position(of_it).unwrap_or(0);
                    let (before, rest) = row.blocks().split_at(from);
                    let rest = &rest[..rest.iter().take_while(|block| of_it(block)).count()];
                    let drawn = |blocks: &[Block]| gpui::base::text::TextView::markdown_find_text(&joined(blocks));
                    Part { block, said: drawn(rest), before: drawn(before), text }
                })
            })
            .collect()
    }
}

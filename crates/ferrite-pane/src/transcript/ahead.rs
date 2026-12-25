//! Long texts are parsed off the window's thread before the rows that draw them
//! come: a frame has no time to, and a row drawn before its text is parsed has
//! no height, so the wheel would run past it.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use ferrite_core::transcript::Block;
use gpui::base::text::ParsedMarkdown;
use gpui::{AppContext as _, Context, SharedString};

use super::rows::TranscriptRows;
use super::texts::TextChange;
use super::{TranscriptInput, TranscriptView};
use crate::select::{TextRuns, TranscriptText};

/// What a view was given to draw and does not draw yet.
pub(super) struct Coming {
    pub(super) input: TranscriptInput,
    pub(super) pages: Vec<Arc<[Block]>>,
    pub(super) selection_source: TranscriptText,
}

impl TranscriptView {
    /// Draw what is coming, or parse the long texts it waits for.
    pub(super) fn take_coming(&mut self, cx: &mut Context<Self>) {
        let Some(coming) = self.coming.take() else {
            return;
        };
        let continues = self.input.presentation.namespace == coming.input.presentation.namespace;
        let next = self.next_rows(&coming.input, coming.pages.clone(), continues);
        let unparsed = self.unparsed(&coming.input, &next.rows);
        if unparsed.is_empty() {
            return self.take(coming, next, cx);
        }
        self.coming = Some(coming);
        for (key, source) in unparsed {
            if self.parsing.get(&key) == Some(&source) {
                continue;
            }
            self.parsing.insert(key.clone(), source.clone());
            let parse = cx.background_spawn(async move { ParsedMarkdown::parse(source) });
            cx.spawn(async move |view, cx| {
                let parsed = parse.await;
                let _ = view.update(cx, |view, cx| view.parsed(key, parsed, cx));
            })
            .detach();
        }
    }

    fn parsed(&mut self, key: SharedString, parsed: ParsedMarkdown, cx: &mut Context<Self>) {
        if self.parsing.get(&key) != Some(parsed.source()) {
            return;
        }
        self.parsing.remove(&key);
        self.rich.add_parsed(key, parsed);
        if self.parsing.is_empty() {
            self.take_coming(cx);
        }
    }

    /// The texts `rows` would draw under `input` that no frame has the time to
    /// parse, by id.
    fn unparsed(&self, input: &TranscriptInput, rows: &TranscriptRows) -> Vec<(SharedString, SharedString)> {
        let change = TextChange::between(&self.input, input);
        let held: HashSet<_> = self.rows.rows().iter().map(Rc::as_ptr).collect();
        let runs = TextRuns::new(input.presentation.namespace.clone(), self.rich.clone());
        let (_, texts) = runs.capture_members(|| {
            for row in rows.rows() {
                if !held.contains(&Rc::as_ptr(row)) || change.reaches(row) {
                    runs.begin_row();
                    self.collect_row_text(input, row, &runs, false);
                }
            }
        });
        texts.into_iter().filter_map(|text| Some((text.key.clone(), self.rich.unparsed(&text)?))).collect()
    }

    /// Let go of the parsed texts no row holds any more.
    pub(super) fn keep_parsed(&self) {
        self.rich.keep_parsed(&self.input.presentation.namespace, || {
            self.texts.rows().iter().flat_map(|row| &row.texts).map(|text| text.key.clone()).collect()
        });
    }
}

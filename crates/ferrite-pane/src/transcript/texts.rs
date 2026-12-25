//! The texts of the rows, which copy and find read laid out or not.

use std::cell::{Ref, RefCell};
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use ferrite_core::transcript::{Block, Body};
use gpui::Context;

use super::rows::{RowKind, TranscriptRow};
use super::{TranscriptInput, TranscriptView};
use crate::pane::{self, DisclosureId};
use crate::select::{RunText, TextRuns};

/// The texts one row draws, as they were collected from it.
pub(crate) struct RowTexts {
    row: Rc<TranscriptRow>,
    /// How many of them are members of the selection document.
    members: usize,
    pub(crate) texts: Vec<RunText>,
}

/// Every row's texts, in row order.
#[derive(Clone, Default)]
pub(crate) struct Texts(Rc<RefCell<Vec<RowTexts>>>);

impl Texts {
    pub(crate) fn rows(&self) -> Ref<'_, [RowTexts]> {
        Ref::map(self.0.borrow(), Vec::as_slice)
    }

    /// The row that draws the text named `key`.
    pub(super) fn row_of(&self, key: &str) -> Option<usize> {
        self.rows().iter().position(|row| row.texts.iter().any(|text| text.key == key))
    }
}

/// What changed of what a row's texts are collected with besides the row.
#[derive(Default)]
pub(super) struct TextChange {
    /// Every text is named anew.
    every: bool,
    /// The commands a sent prompt's `/name` is read against.
    skills: bool,
    disclosures: HashSet<DisclosureId>,
    /// The calls whose agent stands otherwise.
    agents: HashSet<String>,
}

impl TextChange {
    pub(super) fn every() -> Self {
        Self { every: true, ..Self::default() }
    }

    pub(super) fn between(before: &TranscriptInput, after: &TranscriptInput) -> Self {
        let (was, is) = (&before.presentation, &after.presentation);
        Self {
            every: was.namespace != is.namespace,
            skills: was.skills != is.skills,
            disclosures: before.expanded.symmetric_difference(&after.expanded).cloned().collect(),
            agents: was.agents.differ(&is.agents).map(str::to_owned).collect(),
        }
    }

    pub(super) fn reaches(&self, row: &TranscriptRow) -> bool {
        if self.every || (self.skills && row.kind() == RowKind::Prompt) {
            return true;
        }
        // Most changes name no Block: then no row's are looked through.
        let names = |block: &Block| {
            self.disclosures.iter().any(|id| id.named_by(block))
                || matches!(&block.body, Body::Tool(tool) if self.agents.contains(tool.call.as_str()))
        };
        !(self.disclosures.is_empty() && self.agents.is_empty()) && row.blocks().iter().any(names)
    }
}

impl TranscriptView {
    pub(super) fn text_runs(&self) -> TextRuns {
        TextRuns::new(self.input.presentation.namespace.clone(), self.rich.clone())
            .with_document(self.document.clone())
            .with_find(self.find_marks())
    }

    /// Collect the texts of the rows that changed, and of those that read
    /// `change`, and give copy theirs.
    /// This runs outside a draw, including while the window is occluded.
    /// Never construct elements here: GPUI's fallback element arena retains
    /// them indefinitely. Only plain text wrappers may be made and dropped.
    pub(super) fn sync_texts(&mut self, change: &TextChange, cx: &mut Context<Self>) {
        let rows = self.rows.rows();
        let held = self.texts.rows();
        let same = |(held, row): &(&RowTexts, &Rc<TranscriptRow>)| Rc::ptr_eq(&held.row, row);
        let start = held.iter().zip(rows).take_while(same).count();
        let end = held[start..].iter().rev().zip(rows[start..].iter().rev()).take_while(same).count();
        let (old, new) = (start..held.len() - end, start..rows.len() - end);
        let named = |(held, row): (&RowTexts, &Rc<TranscriptRow>)| held.row.id() == row.id();
        let in_place = old.len() == new.len() && held[old.clone()].iter().zip(&rows[new.clone()]).all(named);
        // Rows that came and went may hand a text on to one another, so they
        // are replaced together.
        let replaced = if in_place { new.start..new.start } else { new.clone() };
        let reads = |at: usize| {
            let changed = in_place && new.contains(&at) && !Rc::ptr_eq(&held[at].row, &rows[at]);
            changed || (!replaced.contains(&at) && change.reaches(&rows[at]))
        };
        let stale: Vec<usize> = (0..rows.len()).filter(|&at| reads(at)).collect();
        drop(held);
        if !in_place {
            self.collect_texts(old, new, cx);
        }
        for run in stale.chunk_by(|a, b| a + 1 == *b) {
            let run = run[0]..run[0] + run.len();
            self.collect_texts(run.clone(), run, cx);
        }
        #[cfg(any(test, feature = "test-support"))]
        self.selection_source.register(self.input.presentation.thread, &self.texts);
        self.keep_parsed();
        if let Some(find) = self.find.as_mut() {
            find.stale = true;
            self.refind(cx);
        }
    }

    /// Put the texts of the rows at `new` in place of those held at `old`.
    fn collect_texts(&self, old: Range<usize>, new: Range<usize>, cx: &mut Context<Self>) {
        let selection = self.text_runs();
        let mut members = Vec::new();
        let texts: Vec<RowTexts> = self.rows.rows()[new]
            .iter()
            .map(|row| {
                #[cfg(test)]
                COLLECTED.with(|collected| collected.set(collected.get() + 1));
                let (copied, texts) = selection.capture_members(|| {
                    selection.begin_row();
                    self.collect_row_text(&self.input, row, &selection, false);
                });
                let texts = RowTexts {
                    row: row.clone(),
                    members: copied.len(),
                    texts,
                };
                members.extend(copied);
                texts
            })
            .collect();
        let mut held = self.texts.0.borrow_mut();
        let count = |rows: &[RowTexts]| rows.iter().map(|row| row.members).sum::<usize>();
        let from = count(&held[..old.start]);
        let replaced = from..from + count(&held[old.clone()]);
        held.splice(old, texts);
        drop(held);
        self.document.splice_members(replaced, members, cx);
    }

    /// One row's copy fragments, as it draws them under `input`; `open`, as it
    /// would with every disclosure open (what a find searches).
    pub(super) fn collect_row_text(&self, input: &TranscriptInput, row: &TranscriptRow, selection: &TextRuns, open: bool) {
        if matches!(
            row.kind(),
            RowKind::Tail
                | RowKind::Unread
                | RowKind::Working
                | RowKind::LiveTail
                | RowKind::TurnFold
                | RowKind::Divider
                | RowKind::Above
                | RowKind::Below
                | RowKind::Parent
        ) {
            return;
        }
        let shown = |id: DisclosureId| open || input.expanded.contains(&id);
        if let Some(linked) = row.linked() {
            let _ = selection.answer(super::actions::answer_first(row.blocks()), linked.clone());
        } else if matches!(row.kind(), RowKind::Group | RowKind::Agents) {
            let Some(group) = DisclosureId::of_group(row.blocks()) else {
                return;
            };
            pane::collect_group_text(
                row.blocks(),
                &group,
                shown(group.clone()),
                |block| shown(self.member_id(block)),
                &input.presentation.agents,
                selection,
            );
        } else if let Some(block) = row.blocks().first() {
            let expanded = match &block.body {
                Body::Tool(tool) => shown(DisclosureId::Tool(tool.call.clone())),
                Body::Thinking(_) => shown(DisclosureId::Reasoning(block.id)),
                Body::Prompt(_) if block.wake.is_some() => shown(DisclosureId::Prompt(block.id)),
                _ => false,
            };
            pane::collect_block_text(
                block,
                expanded,
                &input.presentation.skills,
                &input.presentation.agents,
                &pane::LONE_FILE,
                selection,
            );
        }
    }

    /// Run only inside a test draw, where GPUI owns the temporary elements.
    /// Compare every logical fragment (including offscreen rows) against the
    /// actual renderer, so disclosure and copy projections cannot drift.
    #[cfg(test)]
    pub(crate) fn assert_text_projection(&self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let selection = self.text_runs();
        let logical = self.texts.rows();
        let texts = |row: &RowTexts| {
            let texts = row.texts.iter();
            texts.map(|text| (text.block, text.ordinal, text.source.clone())).collect::<Vec<_>>()
        };
        for (row, logical) in self.rows.rows().iter().zip(logical.iter()) {
            let (members, drawn) = selection.capture_members(|| {
                selection.begin_row();
                let _ = self.render_row(row, &selection, None, window, cx);
            });
            let drawn = RowTexts { row: row.clone(), members: members.len(), texts: drawn };
            assert_eq!(
                texts(logical),
                texts(&drawn),
                "logical copy fragments must match rendered row identities and text"
            );
        }
        assert_eq!(logical.len(), self.rows.len());
    }
}

#[cfg(test)]
thread_local! {
    static COLLECTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many rows' texts have been collected on this thread.
#[cfg(test)]
pub(super) fn collected() -> usize {
    COLLECTED.with(std::cell::Cell::get)
}

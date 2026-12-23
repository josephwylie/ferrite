//! The texts of the rows, which copy and find read laid out or not.

use std::cell::{Ref, RefCell};
use std::rc::Rc;

use ferrite_core::transcript::Body;
use gpui::Context;

use super::rows::{RowKind, TranscriptRow};
use super::TranscriptView;
use crate::pane::{self, DisclosureId, DisclosureState};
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

impl TranscriptView {
    pub(super) fn text_runs(&self) -> TextRuns {
        TextRuns::new(self.input.presentation.namespace.clone(), self.rich.clone())
            .with_document(self.document.clone())
            .with_find(self.find_marks())
    }

    /// Collect the texts of the rows that changed, or of `every` row when
    /// what changed is what they read besides themselves, and give copy
    /// theirs.
    /// This runs outside a draw, including while the window is occluded.
    /// Never construct elements here: GPUI's fallback element arena retains
    /// them indefinitely. Only plain text wrappers may be made and dropped.
    pub(super) fn sync_texts(&mut self, every: bool, cx: &mut Context<Self>) {
        let selection = self.text_runs();
        let rows = self.rows.rows();
        let mut held = self.texts.0.borrow_mut();
        let same = |(held, row): &(&RowTexts, &Rc<TranscriptRow>)| !every && Rc::ptr_eq(&held.row, row);
        let start = held.iter().zip(rows).take_while(same).count();
        let end = held[start..].iter().rev().zip(rows[start..].iter().rev()).take_while(same).count();
        let (old, new) = (start..held.len() - end, start..rows.len() - end);
        let count = |rows: &[RowTexts]| rows.iter().map(|row| row.members).sum::<usize>();
        let from = count(&held[..start]);
        let replaced = from..from + count(&held[old.clone()]);
        let mut members = Vec::new();
        let changed: Vec<RowTexts> = rows[new]
            .iter()
            .map(|row| {
                let (copied, texts) = selection.capture_members(|| {
                    selection.begin_row();
                    self.collect_row_text(row, &selection, false);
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
        held.splice(old, changed);
        drop(held);
        #[cfg(any(test, feature = "test-support"))]
        self.selection_source.register(self.input.presentation.thread, &self.texts);
        self.document.splice_members(replaced, members, cx);
        if let Some(find) = self.find.as_mut() {
            find.stale = true;
            self.refind(cx);
        }
    }

    /// One row's copy fragments, as it draws them; `open`, as it would with
    /// every disclosure open (what a find searches).
    pub(super) fn collect_row_text(&self, row: &TranscriptRow, selection: &TextRuns, open: bool) {
        if matches!(
            row.kind(),
            RowKind::Tail
                | RowKind::Unread
                | RowKind::Working
                | RowKind::LiveTail
                | RowKind::TurnFold
                | RowKind::Divider
                | RowKind::Boundary
                | RowKind::Parent
        ) {
            return;
        }
        let shown = |id: DisclosureId| open || self.tool_state(id) == DisclosureState::Expanded;
        if let Some(linked) = row.linked() {
            let _ = selection.answer(super::actions::answer_first(row.blocks()), linked.clone());
        } else if matches!(row.kind(), RowKind::Group | RowKind::Agents) {
            let Some(group) = Self::group_id(row) else {
                return;
            };
            pane::collect_group_text(
                row.blocks(),
                &group,
                shown(group.clone()),
                |block| shown(self.member_id(block)),
                &self.input.presentation.agents,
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
                &self.input.presentation.skills,
                &self.input.presentation.agents,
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

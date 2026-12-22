//! Each row as a cached view, so a streamed word draws one row.
//!
//! Conservative by default, as the Cockpit's parts are (ADR 0012): a row
//! reads the transcript, so the transcript's own notify draws every row
//! again. Only a delta that changes rows in place notifies those rows alone
//! (`TranscriptView::reconcile`).

use std::rc::Rc;

use gpui::{div, prelude::*, px, Context, Entity, IntoElement, Render, SharedString, WeakEntity, Window};

use super::rows::{RowKind, TranscriptRow};
use super::{arrival, fold_away, TranscriptView};
use ferrite_ui::theme;

pub(super) struct RowView {
    transcript: WeakEntity<TranscriptView>,
    row: Rc<TranscriptRow>,
}

impl Render for RowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ferrite_ui::loops_overlay::begin(window, cx.entity_id());
        let row = self.row.clone();
        let Ok(drawn) = self
            .transcript
            .update(cx, |transcript, cx| transcript.draw_row(&row, window, cx))
        else {
            return div().into_any_element();
        };
        // A path underline mid-fade: draw again next frame.
        if crate::file_links::take_fading() {
            cx.notify();
        }
        drawn
    }
}

impl TranscriptView {
    /// The view of `row`, drawing it as it is now.
    pub(super) fn row_view(&mut self, row: &Rc<TranscriptRow>, cx: &mut Context<Self>) -> Entity<RowView> {
        let transcript = cx.entity().downgrade();
        let view = self
            .row_views
            .entry(row.id().clone())
            .or_insert_with(|| {
                cx.new(|_| RowView {
                    transcript,
                    row: row.clone(),
                })
            })
            .clone();
        view.update(cx, |view, _| view.row = row.clone());
        view
    }

    /// Draw the rows at `changed` again, and no other. One without a view is
    /// not drawn, and is new when it is.
    pub(super) fn notify_rows(&self, changed: &[usize], cx: &mut Context<Self>) {
        for view in changed
            .iter()
            .filter_map(|&index| self.row_views.get(self.rows.get(index)?.id()))
        {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// One row in its place: the column's side padding, the row's gap, and
    /// how it comes in or folds away.
    fn draw_row(&mut self, row: &TranscriptRow, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.streams_into(row, cx) {
            window.request_animation_frame();
        }
        let selection = self.text_runs();
        let view = cx.entity();
        let element = self.render_row(row, &selection, Some(view), window, cx);
        // A list item is laid out as its own root, where a bare row's
        // `w_full` has no parent width to resolve against and shrinks to its
        // text. The wrapper holds the column's side padding (`S6`), centres
        // the text column (`TX_TEXT_W` at most, the prototype's 672 `.tx`
        // less its padding), and holds the row's own gap above it (the first
        // row's is the body's top padding: the list's own top padding
        // flickers mid-scroll).
        let wrapper = div().w_full().pt(px(row.gap())).px(px(theme::S6));
        // A row appended live comes in where it stands (its frames come from
        // the transcript's render, `fading`): the sent bubble pops from its
        // right edge, a step and what a turn's end brings rise, the rest fade.
        let column = div()
            .w_full()
            .max_w(px(theme::TX_TEXT_W))
            .mx_auto()
            .child(element);
        let wrapper = match (self.arrival(row.id(), cx), arrival::Entrance::of(row.kind())) {
            (Some(t), arrival::Entrance::Pop) => wrapper.child(ferrite_ui::motion::bubble_face(column, t)),
            (Some(t), arrival::Entrance::Rise(_)) => wrapper.child(ferrite_ui::motion::rise_face(column, t)),
            (Some(t), arrival::Entrance::Fade) => wrapper.opacity(t).child(column),
            (None, _) => wrapper.child(column),
        };
        // A turn's work folding away under its fold shuts, its gap with it.
        match self.folding(row.id(), cx) {
            None => wrapper.into_any_element(),
            Some(fold_away::Folding::Hidden) => div().into_any_element(),
            Some(fold_away::Folding::Shutting(t)) => ferrite_ui::motion::fold_body(
                SharedString::from(format!("fold-away-{:?}", row.id())),
                1. - t,
                wrapper,
            )
            .into_any_element(),
        }
    }

    /// Whether `row` is the streaming answer, its newest words still fading.
    fn streams_into(&self, row: &TranscriptRow, cx: &gpui::App) -> bool {
        matches!(row.kind(), RowKind::Answer { .. })
            && !ferrite_ui::motion::reduced_motion(cx)
            && self.streaming_fade(cx.background_executor().now())
            && self.newest_content().is_some_and(|newest| newest.id() == row.id())
    }
}

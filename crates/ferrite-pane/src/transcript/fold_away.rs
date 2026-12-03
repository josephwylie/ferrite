//! A turn's work folding away under its `Worked for` at its end (the
//! prototype's `.work.folding`): the rows on screen when the turn ended
//! stay in the list, each shutting with `motion::fold_body`, its gap with
//! it, over `FOLD_AWAY`; only then do the rows go. The fold itself and the
//! wrap-up rise in meanwhile (`arrival.rs`).

use std::collections::HashSet;

use ferrite_core::transcript::BlockId;
use gpui::App;

use super::arrival::Arrival;
use super::rows::{RowId, RowKind, RowShape, TranscriptRows};
use super::TranscriptView;

/// A turn's work on its way under its fold.
pub(super) struct FoldAway {
    /// The prompt the fold stands under (`DisclosureId::Turn`): its fold is
    /// held open in the rows' shape until the work has shut.
    prompt: BlockId,
    /// The rows the fold leaves standing.
    kept: HashSet<RowId>,
    /// The rows it took that were on screen: they shut. The rest it holds
    /// open (work the live row stood for) draw nothing.
    shutting: HashSet<RowId>,
    clock: Arrival,
}

/// How a row under a folding turn draws.
pub(super) enum Folding {
    /// Shut this far (0 open, 1 shut).
    Shutting(f32),
    /// Not at all.
    Hidden,
}

impl TranscriptView {
    /// The rows' shape: the input's, with a folding turn's fold held open.
    pub(super) fn row_shape(&self) -> RowShape {
        let mut shape = self.input.shape();
        if let Some(fold) = &self.fold_away {
            shape.open_folds.insert(fold.prompt);
        }
        shape
    }

    /// The fold a running turn just took at its end: the newest, where
    /// `previous` (the rows until now) had the turn's `Working for` and
    /// not it. Its row and the prompt it stands under.
    pub(super) fn new_fold(&self, previous: &TranscriptRows) -> Option<(RowId, BlockId)> {
        let ran = previous.rows().iter().any(|row| row.kind() == RowKind::Working);
        let (id, prompt) = self.rows.rows().iter().rev().find_map(|row| match row.id() {
            RowId::TurnFold(prompt) => Some((row.id().clone(), *prompt)),
            _ => None,
        })?;
        (ran && !previous.rows().iter().any(|row| *row.id() == id)).then_some((id, prompt))
    }

    /// A turn ended and its fold took rows that were on screen (in
    /// `previous`): hold them, shutting, in a shape that keeps the fold
    /// open. Whether the rows want projecting again.
    pub(super) fn start_fold_away(&mut self, previous: &TranscriptRows, cx: &App) -> bool {
        if ferrite_ui::motion::reduced_motion(cx) {
            return false;
        }
        let Some((_, prompt)) = self.new_fold(previous) else {
            return false;
        };
        let kept: HashSet<RowId> = self.rows.rows().iter().map(|row| row.id().clone()).collect();
        let shutting: HashSet<RowId> = previous
            .rows()
            .iter()
            .filter(|row| {
                !matches!(row.kind(), RowKind::Working | RowKind::LiveTail | RowKind::Tail)
                    && !kept.contains(row.id())
            })
            .map(|row| row.id().clone())
            .collect();
        if shutting.is_empty() {
            return false;
        }
        let now = cx.background_executor().now();
        self.fold_away = Some(FoldAway {
            prompt,
            kept,
            shutting,
            clock: Arrival::new(ferrite_ui::motion::FOLD_AWAY, now),
        });
        true
    }

    /// The fold is opened from the input after all (the operator opened
    /// it): its work stays as it stands.
    pub(super) fn drop_fold_away(&mut self) {
        if self
            .fold_away
            .as_ref()
            .is_some_and(|fold| self.input.shape().open_folds.contains(&fold.prompt))
        {
            self.fold_away = None;
        }
    }

    /// How `row` draws while a turn's work folds away, if it is under the
    /// fold. The first draw starts the clock.
    pub(super) fn folding(&mut self, row: &RowId, cx: &App) -> Option<Folding> {
        let fold = self.fold_away.as_mut()?;
        if fold.kept.contains(row) {
            return None;
        }
        if !fold.shutting.contains(row) {
            return Some(Folding::Hidden);
        }
        let now = cx.background_executor().now();
        Some(Folding::Shutting(fold.clock.drawn(now).unwrap_or(1.)))
    }

    /// The work has shut: the fold is shut in the rows' shape too.
    pub(super) fn settle_fold_away(&mut self, cx: &App) {
        let now = cx.background_executor().now();
        if self.fold_away.as_ref().is_none_or(|fold| fold.clock.moving(now)) {
            return;
        }
        self.fold_away = None;
        let delta = self.rows.reconcile(
            &self.input.body.blocks,
            &self.row_shape(),
            self.grid().size,
        );
        self.scroll.reconcile(&delta);
    }

    /// Whether a turn's work is folding away (`folding`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn work_folding_away(&self) -> bool {
        self.fold_away.is_some()
    }
}

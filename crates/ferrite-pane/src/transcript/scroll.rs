//! The transcript's small scroll facade over GPUI's lazy variable-height list.

use ferrite_core::activity::Look;
use ferrite_ui::motion::{MotionSpec, Tween, EASE_STANDARD};
#[cfg(any(test, feature = "test-support"))]
use gpui::Point;
use gpui::{px, Bounds, FollowMode, ListAlignment, ListOffset, ListState, Pixels};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

use super::rows::{RowId, RowKind, TranscriptRow, TranscriptRows};
use super::splice::RowDelta;

/// GPUI measures the viewport plus this small buffer, not the full transcript.
const OVERDRAW: Pixels = px(200.);

/// One transcript viewport's native scroll state.
#[derive(Clone, Debug)]
pub struct TranscriptScroll {
    list: ListState,
    // The passage the reader holds, sampled from native layout for width reflow.
    reading: Rc<RefCell<Option<ReadingPlace>>>,
    // A programmatic scroll easing to its target (`ease_to`).
    ease: Rc<RefCell<Option<ScrollEase>>>,
    // How many scrollbar gestures the list had counted when last asked
    // (`take_scrollbar_gesture`).
    gestures_seen: Rc<Cell<u64>>,
    /// Whether the live end is among the rows.
    live: Rc<Cell<bool>>,
}

/// Where in the readable view the held passage is read: a third of the way
/// down, where Find sets a hit it reveals.
const READING_LINE: f32 = 1. / 3.;

/// This near its line a held passage stands on it.
const THERE: Pixels = px(0.5);

/// The passage the reader holds while the layout reflows: the point `along`
/// of the way down row `row` (0 its top, 1 its foot) sits `line` below the
/// viewport's top, as measured at `width`. The row is named by identity, so a
/// row spliced in or out above it cannot aim the restore at another row, and
/// the point is a fraction of the row, so a tall answer that rewraps taller
/// or shorter keeps the same passage under the reader's eye instead of the
/// same pixel depth.
#[derive(Clone, Debug)]
pub(crate) struct ReadingPlace {
    row: RowId,
    along: f32,
    /// The same point in pixels from the row's top, which a row that grows
    /// at its foot (an answer still streaming) leaves where it was.
    depth: Pixels,
    /// The same point in pixels up from the row's end, while that is what
    /// stays: Blocks came or went at the row's head, and its new text may not
    /// be drawn yet.
    up: Option<Pixels>,
    line: Pixels,
    width: Pixels,
    /// The view was brought to it, or its rows are drawn afresh: it is kept
    /// there until the reader moves, whatever grows above it (a long answer
    /// is parsed off the window, and drawn some frames after its row).
    kept: bool,
    /// How far off its line the last move toward it began, and how far the
    /// rows then scrolled. A layout measures only the rows near the viewport,
    /// so a way through unmeasured ones takes several.
    due: Option<(Pixels, Pixels)>,
}

/// How much of the way down a row `height` tall `depth` is.
fn along(depth: Pixels, height: Pixels) -> f32 {
    depth / height.max(px(1.))
}

impl ReadingPlace {
    /// Hold it from the row's top again, once the row is drawn down to it: the
    /// row is about to change in what keeps its top.
    fn hold_from_top(&mut self) {
        self.up.take_if(|_| self.depth >= px(0.));
    }
}

/// What a layout did to the viewport (`TranscriptScroll::settle_layout`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Settled {
    /// The reader's passage was put back after a reflow: lay out again.
    pub anchored: bool,
    pub ease: EaseStep,
}

/// Where a programmatic scroll eases to: a row's offset (a send's prompt),
/// or the tail (Scroll to end). A row is named by its identity, not its
/// index: rows spliced in or out above it move the index, not the row.
#[derive(Clone, Debug)]
pub(crate) enum EaseTarget {
    Row { id: RowId, offset: Pixels },
    End,
}

/// A programmatic scroll on its way: a tween on the distance still to go,
/// re-measured every frame, so rows growing under it are absorbed (T3's
/// settle loop). Its tween starts on the first frame that can measure the
/// target.
#[derive(Clone, Debug)]
struct ScrollEase {
    target: EaseTarget,
    tween: Option<Tween>,
}

/// What a frame did with the ease (`TranscriptScroll::step_ease`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EaseStep {
    /// No ease is running.
    Idle,
    /// It moved and wants the next frame.
    Moving,
    /// It reached its target: the offset is exact from here.
    Landed,
    /// The operator took the scroll, or its row left the transcript: it
    /// stopped where it stands.
    Cancelled,
}

/// A programmatic scroll's motion for a move of `distance` px: Chromium's
/// smooth scroll, `min(√|Δ|, 12) / 60` s (at most `MOTION_SCROLL_MAX_MS`,
/// reached from 144px), on `EASE_STANDARD` (T3's smooth `scrollTo`).
pub(crate) fn scroll_spec(distance: f32) -> MotionSpec {
    let distance = distance.abs();
    let ms = if distance < 0.5 {
        0
    } else {
        ((distance.sqrt().min(12.) / 60. * 1000.).round() as u64)
            .min(ferrite_ui::theme::MOTION_SCROLL_MAX_MS)
    };
    MotionSpec::new(ms, EASE_STANDARD)
}

impl TranscriptScroll {
    /// Start at the live tail, top-aligned: rows shorter than the viewport
    /// read down from its top, as a new conversation does. A
    /// user scroll away suspends tail following until they return to the
    /// end; GPUI owns that transition.
    pub(crate) fn new(row_count: usize) -> Self {
        let list = ListState::new(row_count, ListAlignment::Top, OVERDRAW);
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            reading: Default::default(),
            ease: Default::default(),
            gestures_seen: Rc::new(Cell::new(0)),
            live: Rc::new(Cell::new(true)),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn offset(&self) -> Point<Pixels> {
        self.list.scroll_px_offset_for_scrollbar()
    }

    /// Sets a list-native pixel offset, used by scrollbar gestures and tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_offset(&self, offset: Point<Pixels>) {
        self.list.set_offset_from_scrollbar(offset);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn max_offset(&self) -> Point<Pixels> {
        self.list.max_offset_for_scrollbar()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    /// Whether the live end is among the rows: only then is there an end to
    /// follow, or to come back to.
    pub(crate) fn set_live(&self, live: bool) {
        if self.live.replace(live) == live {
            return;
        }
        if live {
            let stands = self.list.logical_scroll_top();
            self.list.set_follow_mode(FollowMode::Tail);
            self.list.scroll_to(stands);
            self.list.pause_following_tail();
        } else {
            self.list.set_follow_mode(FollowMode::Normal);
        }
    }

    /// Where the reader looks in `rows`, as the list was last laid out: `None`
    /// while nothing of the history is in view.
    pub(crate) fn look(&self, rows: &TranscriptRows) -> Option<Look> {
        if self.is_following_tail() {
            return Some(Look::End);
        }
        let mut blocks = self.rows_in_view(rows).flat_map(|(_, row)| row.blocks()).map(|block| block.id);
        let first = blocks.next()?;
        let (first, last) = blocks.fold((first, first), |(first, last), row| (first.min(row), last.max(row)));
        Some(Look::Rows(first..=last))
    }

    /// Whether the reader used the scrollbar (a thumb grab or move, a track
    /// click) since this was last asked. The scrollbar writes the offset
    /// itself, so this is how the transcript learns it lost the scroll.
    pub(crate) fn take_scrollbar_gesture(&self) -> bool {
        let now = self.list.scrollbar_gestures();
        self.gestures_seen.replace(now) != now
    }

    /// Resume native tail following and reveal the newest row. Going to the
    /// end lets go of the passage held on the way there, so the next layout
    /// cannot take it for one a reflow lost.
    pub(crate) fn scroll_to_bottom(&self) {
        self.ease.take();
        self.reading.take();
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
    }

    /// Hold the list at `item_ix`, `offset` into it (a scene's turn prompt, a
    /// cited row): tail following pauses until the reader returns to the
    /// end.
    pub(crate) fn scroll_to(&self, item_ix: usize, offset: Pixels) {
        self.ease.take();
        self.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: offset,
        });
    }

    /// Bring row `index`'s top to the top of the view, unless its top is
    /// already in view.
    pub(crate) fn reveal_top(&self, index: usize) {
        let viewport = self.list.viewport_bounds();
        let placed = self.list.bounds_for_item(index).is_some_and(|bounds| {
            bounds.top() >= viewport.top() && bounds.top() < viewport.bottom()
        });
        if !placed {
            self.scroll_to(index, px(0.));
        }
    }

    /// Scroll a page up or down: the viewport less the line kept in view of
    /// the page before. Reaching the end resumes following it.
    pub(crate) fn scroll_page(&self, down: bool, keep: Pixels) {
        self.ease.take();
        let page = (self.list.viewport_bounds().size.height - keep).max(keep);
        self.list.scroll_by(if down { page } else { -page });
    }

    /// Ease to `target` over the frames to come (`step_ease` moves it),
    /// replacing any ease on its way. Tail following pauses meanwhile: the
    /// ease, not the list, moves the offset, and landing on the end resumes
    /// it.
    pub(crate) fn ease_to(&self, target: EaseTarget) {
        self.list.pause_following_tail();
        *self.ease.borrow_mut() = Some(ScrollEase {
            target,
            tween: None,
        });
    }

    /// Whether an ease is on its way.
    pub fn easing(&self) -> bool {
        self.ease.borrow().is_some()
    }

    /// Stop an ease where it stands (the operator scrolled): whether one
    /// was running.
    pub(crate) fn cancel_ease(&self) -> bool {
        self.ease.take().is_some()
    }

    /// One frame of the ease, after a layout: re-measure what is left to
    /// go, and scroll so that what is left is the tween's value now. A
    /// target the list has not measured is snapped to; one whose row has
    /// left the transcript ends the ease where it stands.
    pub(crate) fn step_ease(&self, now: Instant, rows: &TranscriptRows) -> EaseStep {
        let Some(mut ease) = self.ease.borrow().clone() else {
            return EaseStep::Idle;
        };
        if self.list.is_scrollbar_dragging() {
            self.ease.take();
            return EaseStep::Cancelled;
        }
        let viewport = self.list.viewport_bounds();
        let mut row = None;
        let left = match &ease.target {
            EaseTarget::Row { id, offset } => {
                let Some(item_ix) = rows.position(id) else {
                    self.ease.take();
                    return EaseStep::Cancelled;
                };
                row = Some((item_ix, *offset));
                // The end can reach the offset before the room under it is
                // laid out: the list would follow it, and the ease moves it.
                self.list.pause_following_tail();
                self.list
                    .bounds_for_item(item_ix)
                    .map(|bounds| bounds.top() + *offset - viewport.top())
            }
            EaseTarget::End if self.list.is_following_tail() => Some(px(0.)),
            EaseTarget::End => Some(
                self.list.max_offset_for_scrollbar().y
                    + self.list.scroll_px_offset_for_scrollbar().y,
            ),
        };
        let Some(mut left) = left else {
            self.land(row);
            return EaseStep::Landed;
        };
        let tween = match ease.tween {
            Some(tween) => tween,
            None => {
                // A far end: the rows between are not measured, so come
                // within a viewport of it before easing the rest.
                let reach = viewport.size.height.max(px(1.));
                if left.abs() > reach {
                    let jump = left - reach * left.signum();
                    self.list.scroll_by(jump);
                    left -= jump;
                }
                let tween = Tween::new(f32::from(left), 0., scroll_spec(f32::from(left)), now);
                ease.tween = Some(tween);
                tween
            }
        };
        if !tween.running(now, false) {
            self.land(row);
            return EaseStep::Landed;
        }
        self.list.scroll_by(left - px(tween.value(now, false)));
        *self.ease.borrow_mut() = Some(ease);
        EaseStep::Moving
    }

    /// The ease is done: its target exactly (`row`, an index and offset;
    /// the end when there is none), and at the end following it.
    fn land(&self, row: Option<(usize, Pixels)>) {
        match row {
            Some((item_ix, offset)) => self.scroll_to(item_ix, offset),
            None => self.scroll_to_bottom(),
        }
    }

    pub fn is_following_tail(&self) -> bool {
        self.list.is_following_tail()
    }

    pub fn item_is_visible(&self, index: usize) -> bool {
        let viewport = self.list.viewport_bounds();
        self.list.bounds_for_item(index).is_some_and(|bounds| {
            bounds.bottom() > viewport.top() && bounds.top() < viewport.bottom()
        })
    }

    /// What this layout moves of the viewport on its own, in one place: the
    /// reader's passage put back after a reflow, then the ease on its way.
    pub(crate) fn settle_layout(&self, now: Instant, rows: &TranscriptRows) -> Settled {
        let anchored = self.hold_reading_place(rows);
        Settled {
            anchored,
            ease: self.step_ease(now, rows),
        }
    }

    /// The navigation took the viewport: no passage is held until the next
    /// layout samples one.
    pub(crate) fn release_reading_place(&self) {
        self.reading.take();
    }

    /// The passage the reader stands at, if they are not at the end.
    pub(crate) fn reading_place(&self) -> Option<ReadingPlace> {
        self.reading.borrow().clone()
    }

    /// Keep the reader at `place` until they move: the rows are all drawn
    /// afresh, the long ones some frames later.
    pub(crate) fn keep_at(&self, place: ReadingPlace) {
        self.reading.replace(Some(ReadingPlace { kept: true, ..place }));
    }

    /// How far below the viewport's top a passage is read.
    fn reading_line(&self) -> Pixels {
        self.list.viewport_bounds().size.height * READING_LINE
    }

    /// The passage drawn at window height `y`, as the place to hold it at
    /// the reading line.
    fn place_at(&self, y: Pixels, rows: &TranscriptRows) -> Option<ReadingPlace> {
        let top = self.list.logical_scroll_top();
        (top.item_ix..self.list.item_count()).find_map(|index| {
            let bounds = self.list.bounds_for_item(index)?;
            let depth = y - bounds.top();
            if depth < px(0.) || depth >= bounds.size.height {
                return None;
            }
            Some(ReadingPlace {
                row: rows.get(index)?.id().clone(),
                along: along(depth, bounds.size.height),
                depth,
                up: None,
                line: self.reading_line(),
                width: self.list.viewport_bounds().size.width,
                kept: false,
                due: None,
            })
        })
    }

    /// Bring the passage drawn at window height `y` to the reading line and
    /// hold it there. The move is a place in the passage's row as well as a
    /// distance: `y` was painted by the frame before, and a layout that
    /// rewraps the row before the move shows (a column sliding in or out)
    /// would land that distance on another passage.
    pub(crate) fn settle_at_reading_line(&self, y: Pixels, rows: &TranscriptRows) {
        let Some(place) = self.place_at(y, rows) else {
            return;
        };
        let mut place = ReadingPlace { kept: true, ..place };
        self.bring(&mut place, rows);
        self.reading.replace(Some(place));
    }

    /// Move `place` toward its line as far as the measured rows go, and say
    /// whether that moved the view. Not once it stands there, nor when the
    /// last move changed nothing: an end of the rows is in the way, until
    /// they grow.
    fn bring(&self, place: &mut ReadingPlace, rows: &TranscriptRows) -> bool {
        let Some(index) = rows.position(&place.row) else {
            return false;
        };
        let viewport = self.list.viewport_bounds();
        let Some(bounds) = self.list.bounds_for_item(index) else {
            // Reflow can move the held row beyond native overdraw. Measure
            // it before restoring the original place.
            self.list.scroll_to_reveal_item(index);
            return true;
        };
        let height = bounds.size.height;
        let rewrapped = place.width != viewport.size.width;
        if rewrapped {
            place.hold_from_top();
            place.width = viewport.size.width;
            place.due = None;
        }
        if let Some(up) = place.up {
            place.depth = height - up;
        } else if rewrapped {
            place.depth = height * place.along;
        }
        place.along = along(place.depth, height);
        let into = place.depth - place.line;
        let left = bounds.top() + into - viewport.top();
        let extent = self.list.max_offset_for_scrollbar().y;
        let stuck = place.due.replace((left, extent)).is_some_and(|(last, before)| {
            (left - last).abs() <= THERE && extent == before
        });
        if left.abs() <= THERE || stuck {
            return false;
        }
        // From its own row: a distance from the top of the list would count
        // the unmeasured rows between as nothing.
        self.list.scroll_to(ListOffset { item_ix: index, offset_in_item: into });
        true
    }

    /// Put the passage the reader holds back where it was when wrapping
    /// changes it, then sample the passage now held. GPUI still owns every
    /// offset, measurement and tail-follow transition.
    fn hold_reading_place(&self, rows: &TranscriptRows) -> bool {
        let viewport = self.list.viewport_bounds();
        let place = self.reading.borrow().clone();
        let away = place
            .filter(|place| place.kept || place.due.is_some() || place.width != viewport.size.width);
        if self.list.is_following_tail() {
            if away.is_none() {
                self.reading.take();
                return false;
            }
            // Rows rewrapped shorter than the held offset: the list clamped
            // to its end and took that as the reader returning to it.
            self.list.pause_following_tail();
        }
        if let Some(mut place) = away.filter(|place| rows.position(&place.row).is_some()) {
            let moved = self.bring(&mut place, rows);
            if moved || place.kept {
                self.reading.replace(Some(place));
                return moved;
            }
        }
        let top = self.list.logical_scroll_top();
        let place = (top.item_ix != 0 || top.offset_in_item > px(0.))
            .then(|| self.place_at(viewport.top() + self.reading_line(), rows))
            .flatten();
        self.reading.replace(place);
        false
    }

    /// Freeze tail following while retaining its automatic re-engagement rule.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_following_tail(&self) {
        self.list.pause_following_tail();
    }

    /// The native state passed to `gpui::list` and the existing scrollbar.
    pub fn list_state(&self) -> &ListState {
        &self.list
    }

    /// Disclosure changes invalidate heights while preserving the pixel anchor.
    pub(crate) fn remeasure_all(&self) {
        self.list.remeasure_items(0..self.list.item_count());
    }

    /// The rows of `rows` in view as the list was last laid out, with their
    /// places in it.
    pub(crate) fn rows_in_view<'a>(
        &self,
        rows: &'a TranscriptRows,
    ) -> impl Iterator<Item = (Bounds<Pixels>, &'a Rc<TranscriptRow>)> + use<'_, 'a> {
        let viewport = self.list.viewport_bounds();
        (self.list.logical_scroll_top().item_ix..rows.len())
            .map_while(move |index| Some((self.list.bounds_for_item(index)?, rows.get(index)?)))
            .take_while(move |(bounds, _)| bounds.top() < viewport.bottom())
            .filter(move |(bounds, _)| bounds.bottom() > viewport.top())
    }

    /// Where to hold the list so that what the reader sees of `before` stays
    /// where it is once the rows are `after`: an item, and how far its top
    /// is below the viewport's. It is held by the first row in view that is
    /// still there, so what was pressed stays under the pointer. What heads
    /// the rows moves with the history over it.
    fn place_kept(&self, before: &TranscriptRows, after: &TranscriptRows) -> Option<(usize, Pixels)> {
        let top = self.list.viewport_bounds().top();
        self.rows_in_view(before).find_map(|(bounds, row)| {
            if matches!(row.kind(), RowKind::Above | RowKind::Below | RowKind::Parent | RowKind::Working) {
                return None;
            }
            let first = |row: &TranscriptRow| row.blocks().first().map(|block| block.id);
            if let Some(at) = after.position(row.id()) {
                let now = after.get(at)?;
                if first(now) == first(row) {
                    // Its own top, under the gap its new neighbour gives it.
                    return Some((at, bounds.top() - top + px(row.gap() - now.gap())));
                }
            }
            // More of it came above, under another name for a group: its end
            // stays.
            Some((ending_as(row, after)? + 1, bounds.bottom() - top))
        })
    }

    /// `place` once the rows it was held in, `before`, are `after`. In a row
    /// that changed at its head it is no longer as far down, and is held from
    /// the row's end.
    fn carry(&self, mut place: ReadingPlace, before: &TranscriptRows, after: &TranscriptRows) -> Option<ReadingPlace> {
        let was = before.position(&place.row)?;
        let row = before.get(was)?;
        let first = |row: &TranscriptRow| row.blocks().first().map(|block| block.id);
        if let Some(now) = after.position(&place.row).and_then(|at| after.get(at)).filter(|now| first(now) == first(row)) {
            if !Rc::ptr_eq(now, row) {
                place.hold_from_top();
            }
            return Some(place);
        }
        let up = match place.up {
            Some(up) => up,
            None => self.list.bounds_for_item(was)?.size.height - place.depth,
        };
        let row = after.get(ending_as(row, after)?)?.id().clone();
        // None of it is drawn yet.
        Some(ReadingPlace { row, up: Some(up), depth: -up, ..place })
    }

    /// Apply the row changes that make `before` `after`, keeping what the
    /// reader sees where it is unless the list follows its tail.
    pub(crate) fn reconcile(&self, delta: &RowDelta, before: &TranscriptRows, after: &TranscriptRows) {
        // History can come above with no row of its own: all of it more of the
        // answer at the top.
        let moved = !delta.splices.is_empty() || before.oldest() != after.oldest();
        let kept = (moved && !self.is_following_tail())
            .then(|| self.place_kept(before, after))
            .flatten();
        let held = self.reading.take();
        self.reading.replace(held.and_then(|place| self.carry(place, before, after)));
        for splice in &delta.splices {
            self.list.splice(splice.old_range.clone(), splice.new_count);
        }
        for &index in &delta.remeasure {
            if index < self.list.item_count() {
                self.list.remeasure_items(index..index + 1);
            }
        }
        if let Some((at, below)) = kept {
            self.list.hold_item(at, below);
        }
        // Nothing else moves: a row's gap is part of the row (see
        // `rows::gap_before`), so a neighbour's arrival or eviction reaches
        // the list as that row's own change in `remeasure`.
    }
}

/// The row of `rows` that ends with the Block `row` ends with.
fn ending_as(row: &TranscriptRow, rows: &TranscriptRows) -> Option<usize> {
    let last = row.blocks().last()?.id;
    rows.rows().iter().position(|row| row.blocks().last().is_some_and(|block| block.id == last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::rows::{RowKind, RowShape};
    use ferrite_core::transcript::{Input, Transcript};

    fn rows_of(prompts: &[&str]) -> TranscriptRows {
        let mut transcript = Transcript::default();
        for prompt in prompts {
            transcript.apply(Input::Prompt((*prompt).into()));
        }
        TranscriptRows::new(
            transcript.blocks(),
            &RowShape::default(),
            ferrite_ui::theme::T_MD,
        )
    }

    /// A prompt's ease on its way when the prompt leaves the transcript (a
    /// rewind): the ease ends where it stands and nothing takes the viewport
    /// later, not even the tail.
    #[test]
    fn an_ease_whose_row_left_the_transcript_ends_where_it_stands() {
        let scroll = TranscriptScroll::new(2);
        let before = rows_of(&["one", "two"]);
        let id = before
            .rows()
            .iter()
            .rfind(|row| row.kind() == RowKind::Prompt)
            .unwrap()
            .id()
            .clone();
        scroll.ease_to(EaseTarget::Row { id, offset: px(0.) });
        assert!(scroll.easing());
        let stood = scroll.offset();
        let after = rows_of(&["one"]);
        assert_eq!(
            scroll.step_ease(Instant::now(), &after),
            EaseStep::Cancelled
        );
        assert!(!scroll.easing());
        assert_eq!(scroll.step_ease(Instant::now(), &after), EaseStep::Idle);
        assert_eq!(scroll.offset(), stood);
        assert!(!scroll.is_following_tail(), "the tail did not take it");
    }

    /// An ease lands on the end while the passage sampled on its way is
    /// still held from another width (a column sliding as it lands): the end
    /// keeps the viewport, and the next layout puts nothing back.
    #[test]
    fn landing_on_the_end_lets_go_of_the_passage_held_on_the_way() {
        let scroll = TranscriptScroll::new(2);
        let rows = rows_of(&["one", "two"]);
        *scroll.reading.borrow_mut() = Some(ReadingPlace {
            row: rows.rows()[0].id().clone(),
            along: 0.5,
            depth: px(0.),
            up: None,
            line: px(100.),
            width: px(320.),
            kept: false,
            due: None,
        });
        scroll.land(None);
        assert!(scroll.is_following_tail(), "the premise: at the end");
        assert!(!scroll.hold_reading_place(&rows), "nothing is put back");
        assert!(scroll.is_following_tail(), "the end keeps the viewport");
    }

    #[test]
    fn a_programmatic_scroll_takes_chromiums_smooth_scroll_length() {
        assert_eq!(scroll_spec(0.).duration_ms, 0);
        assert_eq!(scroll_spec(36.).duration_ms, 100);
        assert_eq!(scroll_spec(-36.).duration_ms, 100);
        assert_eq!(scroll_spec(144.).duration_ms, 200);
        assert_eq!(scroll_spec(2000.).duration_ms, 200);
        assert_eq!(scroll_spec(144.).curve, ferrite_ui::motion::EASE_STANDARD);
    }
}

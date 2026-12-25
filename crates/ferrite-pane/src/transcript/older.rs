//! More of the history coming above what is read, or below it: the rows are
//! projected again, and what is read stays where it is.

use std::collections::HashSet;
use std::sync::Arc;

use ferrite_core::transcript::{Block, BlockId};
use gpui::Context;

use super::rows::{Open, RowId, RowKind, RowShape, TranscriptRows};
use super::splice::RowDelta;
use super::texts::TextChange;
use super::{Grid, Runway, TranscriptEvent, TranscriptInput, TranscriptView};
use crate::pane::DisclosureId;

/// The rows more pages make of those held.
#[derive(Default)]
pub(super) struct NextRows {
    /// What they were projected with, before the folds held open.
    shape: RowShape,
    pub(super) rows: TranscriptRows,
    delta: RowDelta,
    /// The folds that stand open over work in view.
    folds: Vec<DisclosureId>,
    /// The rows not drawn yet.
    between: Vec<RowId>,
}

impl TranscriptView {
    /// Project the rows of the pages they hold again, the view's own state
    /// having changed.
    pub(super) fn reproject(&mut self, cx: &mut Context<Self>) {
        self.project(self.rows.pages(), true, None, cx);
    }

    /// Project the rows of `pages` from the input and the view's own state;
    /// `continues` whether they are more of the history drawn until now, and
    /// `next` those rows if they were projected already. The rows that changed,
    /// when one of them is in view and none came or went.
    pub(super) fn project(
        &mut self,
        pages: Vec<Arc<[Block]>>,
        continues: bool,
        next: Option<NextRows>,
        cx: &mut Context<Self>,
    ) -> Option<Vec<usize>> {
        let next = next.filter(|next| next.shape == self.shape_of(&self.input));
        let next = next.unwrap_or_else(|| self.next_rows(&self.input, pages, continues));
        let before = std::mem::replace(&mut self.rows, next.rows);
        self.input.expanded.extend(next.folds.iter().cloned());
        self.held_open.extend(next.folds.iter().cloned());
        self.withheld.extend(next.between);
        next.folds.into_iter().for_each(|fold| cx.emit(TranscriptEvent::HoldOpen(fold)));
        let delta = next.delta;
        // Rows above the one a prompt jump sizes its room from move it.
        let runway = self.runway.get();
        if let Some(index) = before.get(runway.index).and_then(|row| self.rows.position(row.id())) {
            self.runway.set(Runway { index, ..runway });
        }
        let in_view = delta.remeasure.iter().any(|&index| self.row_in_view(index));
        self.scroll.reconcile(&delta, &before, &self.rows);
        (in_view && delta.splices.is_empty()).then_some(delta.remeasure)
    }

    /// The rows of `pages` under `input`, in place of those held.
    pub(super) fn next_rows(&self, input: &TranscriptInput, pages: Vec<Arc<[Block]>>, continues: bool) -> NextRows {
        let (mut shape, reading) = (self.shape_of(input), Grid::of(input.presentation.reading_size).size);
        let mut next = NextRows { shape: shape.clone(), rows: self.rows.clone(), ..NextRows::default() };
        next.delta = next.rows.reconcile(pages.clone(), &shape, reading);
        if !continues || !self.reaches_further(&next.rows) {
            return next;
        }
        next.folds = self.folds_over_view(&next.rows, &input.expanded);
        shape.held_open.extend(next.folds.iter().cloned());
        if let Open::These(open) = &mut shape.open {
            open.extend(next.folds.iter().cloned());
        }
        next.between = self.rows_between_read(&next.rows, &shape.held_open);
        if !(next.folds.is_empty() && next.between.is_empty()) {
            shape.withheld.extend(next.between.iter().cloned());
            next.rows = self.rows.clone();
            next.delta = next.rows.reconcile(pages, &shape, reading);
        }
        next
    }

    /// Whether more of the history came at an end of the rows until now. A
    /// rewind shows older Blocks too, as the newest go, and what a turn that
    /// runs says is not on its way in: it happens.
    fn reaches_further(&self, next: &TranscriptRows) -> bool {
        let before = &self.rows;
        let holds = |id: Option<BlockId>| id.is_some_and(|id| next.blocks().any(|block| block.id == id));
        let newest = |rows: &TranscriptRows| rows.blocks().next_back().map(|block| block.id);
        let before_read = before.oldest() > next.oldest() && holds(before.oldest()) && holds(newest(before));
        let after_read = before.position(&RowId::Below).is_some() && newest(before) < newest(next);
        before_read || after_read
    }

    /// The folds the rows that came would shut over work in view: a turn's,
    /// whose prompt or whose end came, and those of the steers held under it.
    fn folds_over_view(&self, next: &TranscriptRows, expanded: &HashSet<DisclosureId>) -> Vec<DisclosureId> {
        let before = &self.rows;
        let in_view = self.scroll.rows_in_view(before);
        let read: HashSet<BlockId> = in_view.flat_map(|(_, row)| row.blocks()).map(|block| block.id).collect();
        // A turn that ran until now folds because it ended.
        let ran = before.running().and_then(|prompt| before.position(&RowId::Block(prompt)));
        let ended = |prompt| ran.zip(before.position(&RowId::Block(prompt))).is_some_and(|(ran, at)| at >= ran);
        next.folds()
            .filter(|fold| fold.hidden.iter().any(|block| read.contains(block)))
            .map(|fold| fold.prompt)
            .filter(|prompt| before.position(&RowId::TurnFold(*prompt)).is_none() && !ended(*prompt))
            .map(DisclosureId::Turn)
            .filter(|fold| !expanded.contains(fold))
            .collect()
    }

    /// The rows of the steers' folds held open that came under a prompt in
    /// view, which would move what is read below them.
    fn rows_between_read(&self, next: &TranscriptRows, held_open: &HashSet<DisclosureId>) -> Vec<RowId> {
        let before = &self.rows;
        let came = |row: &RowId| before.position(row).is_none() && next.position(row).is_some();
        let held = |prompt: &BlockId| held_open.contains(&DisclosureId::Turn(*prompt));
        let prompts = self.prompts_in_view(before).into_iter().filter(held);
        prompts.map(RowId::TurnFold).filter(came).collect()
    }

    fn prompts_in_view(&self, rows: &TranscriptRows) -> HashSet<BlockId> {
        let in_view = self.scroll.rows_in_view(rows);
        in_view
            .filter_map(|(_, row)| match (row.kind(), row.id()) {
                (RowKind::Prompt | RowKind::Wake, RowId::Block(prompt)) => Some(*prompt),
                _ => None,
            })
            .collect()
    }

    /// Draw the rows withheld whose prompt has left the view as last laid out:
    /// they move nothing that is read any more.
    pub(super) fn draw_withheld(&mut self, cx: &mut Context<Self>) {
        let in_view = self.prompts_in_view(&self.rows);
        let withheld = self.withheld.len();
        self.withheld.retain(|row| row.beside().is_some_and(|prompt| in_view.contains(&prompt)));
        if self.withheld.len() < withheld {
            self.reproject(cx);
            self.sync_texts(&TextChange::default(), cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::transcript::tests::{finish, linking_view, read, say};
    use crate::transcript::{More, ScrollTarget, TranscriptBody, TranscriptPresentation};
    use crate::pane::{AgentFace, AgentRun};
    use ferrite_core::activity::Look;
    use ferrite_core::thread_log::page::Place;
    use ferrite_core::transcript::{Body, Input, Transcript};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Show those of `pages`, a whole history's, that `shown` counts, as the
    /// Pane does while the rest is not here.
    pub(in crate::transcript) fn show(
        view: &gpui::Entity<TranscriptView>,
        pages: &[Arc<[Block]>],
        shown: std::ops::Range<usize>,
        cx: &mut gpui::VisualTestContext,
    ) {
        let mut above = pages[..shown.start].iter().rev().flat_map(|page| page.iter().rev());
        let sent_above = above.find_map(|block| block.sent_at.clone());
        view.update(cx, |view, cx| {
            let (revision, ..) = view.input.presentation.content_revision;
            let presentation = TranscriptPresentation {
                content_revision: (revision + 1, 0, 0),
                above: (shown.start > 0).then_some(More::Coming),
                below: (shown.end < pages.len()).then_some(More::Coming),
                newest: pages.last().and_then(|page| page.last()).map(|block| block.id),
                sent_above,
                ..view.input.presentation.clone()
            };
            let body = TranscriptBody {
                pages: pages[shown].to_vec(),
                preview: view.input.preview.clone(),
                expanded: view.input.expanded.clone(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
    }

    /// A row in view, by the end of it that stays where it is.
    struct Read {
        /// Its last Block, as more of it may come above. Its first, where it is
        /// the last row before a later page: more of it comes below.
        by: BlockId,
        first: bool,
        bounds: gpui::Bounds<gpui::Pixels>,
    }

    impl Read {
        fn is(&self, row: &crate::transcript::rows::TranscriptRow) -> bool {
            let mut blocks = row.blocks().iter();
            let end = if self.first { blocks.next() } else { blocks.next_back() };
            // A date line stands for the prompt under it.
            row.kind() != RowKind::Divider && end.is_some_and(|end| end.id == self.by)
        }

        fn stands(&self, bounds: gpui::Bounds<gpui::Pixels>) -> gpui::Pixels {
            if self.first { bounds.top() } else { bounds.bottom() }
        }
    }

    fn read_in_view(view: &gpui::Entity<TranscriptView>, cx: &mut gpui::VisualTestContext) -> Vec<Read> {
        view.read_with(cx, |view, _| {
            let last = view.input.presentation.below.and_then(|_| view.rows.blocks().next_back());
            let rows = view.scroll.rows_in_view(&view.rows).filter(|(_, row)| row.kind() != RowKind::Divider);
            rows.filter_map(|(bounds, row)| {
                let (from, to) = (row.blocks().first()?.id, row.blocks().last()?.id);
                let first = last.is_some_and(|last| last.id == to);
                Some(Read { by: if first { from } else { to }, first, bounds })
            })
            .collect()
        })
    }

    /// Every row of `before` stands `by` lower than it did, or has left the
    /// view.
    fn assert_stand(
        view: &gpui::Entity<TranscriptView>,
        before: &[Read],
        by: f32,
        case: &str,
        cx: &mut gpui::VisualTestContext,
    ) {
        assert!(!before.is_empty(), "{case}: no content row in view");
        view.read_with(cx, |view, _| {
            let list = view.scroll.list_state();
            let area = list.viewport_bounds();
            for read in before {
                let now = view.rows.rows().iter().position(|row| read.is(row));
                let now = now.and_then(|at| list.bounds_for_item(at));
                let by = gpui::px(by);
                if read.bounds.top() + by >= area.bottom() || read.bounds.bottom() + by <= area.top() {
                    continue;
                }
                let now = now.unwrap_or_else(|| panic!("{case}: {:?} left the view", read.by));
                let off = read.stands(now) - read.stands(read.bounds) - by;
                assert!(off.abs() < gpui::px(0.01), "{case}: {:?} is {off} off", read.by);
            }
        });
    }

    fn wheel_up(by: f32, cx: &mut gpui::VisualTestContext) {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(gpui::px(400.), gpui::px(300.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(by))),
            ..Default::default()
        });
    }

    /// 36 turns, each sent on a day of its own, of what a page's `edge` is to
    /// fall in.
    fn history(edge: &str) -> Vec<Block> {
        let mut transcript = Transcript::default();
        for turn in 0..36 {
            send(&mut transcript, &format!("Step {turn}"), turn);
            match edge {
                "turns" => say(&mut transcript, "Done.\n\nAs asked."),
                "group" => {
                    for call in 0..8 {
                        read(&mut transcript, &format!("read-{turn}-{call}"), "src/nav.rs");
                    }
                    say(&mut transcript, "Read.\n\n");
                }
                "answer" => {
                    for point in 0..8 {
                        say(&mut transcript, &format!("## Point {point}\n\nAbout it.\n\n"));
                    }
                }
                _ => {
                    for step in 0..8 {
                        say(&mut transcript, &format!("Now step {step}.\n\n"));
                        read(&mut transcript, &format!("read-{turn}-{step}"), "src/nav.rs");
                    }
                    say(&mut transcript, "Done.");
                }
            }
            finish(&mut transcript);
        }
        transcript.blocks().to_vec()
    }

    /// Where the Pane is told the reader looks, from now on.
    pub(in crate::transcript) fn looks(view: &gpui::Entity<TranscriptView>, cx: &mut gpui::VisualTestContext) -> Rc<RefCell<Vec<Look>>> {
        let looks = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let looks = looks.clone();
            cx.subscribe(view, move |_, event, _| {
                if let TranscriptEvent::Look(look) = event {
                    looks.borrow_mut().push(look.clone());
                }
            })
            .detach();
        });
        looks
    }

    /// Older pages come above, at rest or between a wheel event and its
    /// frame: what the reader sees moves by the wheel and no more. The page's
    /// edge may fall between turns, inside a group of calls, inside an
    /// answer or inside a settled turn, and the reader may be at the very
    /// top, on the row that says there is more. Each prompt was sent on a day
    /// of its own.
    #[gpui::test]
    fn a_page_added_above_leaves_what_is_read_where_it_is(cx: &mut gpui::TestAppContext) {
        for edge in ["turns", "group", "answer", "settled turn"] {
            for at_top in [false, true] {
                for (wheel, added_first) in [(0., false), (37., false), (37., true), (420., false), (420., true)] {
                    let case = format!("edge in {edge}, at top {at_top}, wheel {wheel}, added first {added_first}");
                    let (view, cx) = linking_view("paged-transcript", cx);
                    let blocks = history(edge);
                    // Off the turns' own length, so an edge falls inside one.
                    let turn = blocks.len() / 36;
                    let page = if edge == "turns" { turn * 12 } else { turn * 11 + 5 };
                    let mut pages: Vec<std::sync::Arc<[Block]>> = blocks.rchunks(page).map(Into::into).collect();
                    pages.reverse();
                    let newest = pages.len() - 1;
                    show(&view, &pages, newest..pages.len(), cx);
                    cx.run_until_parked();
                    view.update(cx, |view, cx| {
                        view.scroll_to(ScrollTarget::Top, cx);
                        if !at_top {
                            view.scroll.list_state().scroll_by(gpui::px(90.));
                        }
                    });
                    cx.run_until_parked();
                    for from in (0..newest).rev() {
                        let mut expected = read_in_view(&view, cx);
                        if !added_first && wheel > 0. {
                            wheel_up(wheel, cx);
                            expected = read_in_view(&view, cx);
                        }
                        show(&view, &pages, from..pages.len(), cx);
                        if added_first && wheel > 0. {
                            wheel_up(wheel, cx);
                        }
                        cx.run_until_parked();
                        let by = if added_first { wheel } else { 0. };
                        assert_stand(&view, &expected, by, &format!("{case}, page {from}"), cx);
                    }
                }
            }
        }
    }

    /// The reader goes from the live end to the first row and back, by the
    /// wheel, past pages that come at one end as others go at the other. What
    /// they see moves by the wheel and no more, whatever a page's edge falls
    /// in, and what stands at an edge says that more is coming.
    #[gpui::test]
    fn pages_that_come_and_go_at_either_end_move_nothing_that_is_read(cx: &mut gpui::TestAppContext) {
        for edge in ["turns", "group", "answer", "settled turn"] {
            let (view, cx) = linking_view("sliding-transcript", cx);
            let blocks = history(edge);
            let turn = blocks.len() / 36;
            let pages: Vec<Arc<[Block]>> = blocks.chunks(turn * 5 + 3).map(Into::into).collect();
            let last = pages.len();
            show(&view, &pages, last - 4..last, cx);
            cx.run_until_parked();
            view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
            cx.run_until_parked();
            wheel_up(-200., cx);
            cx.run_until_parked();
            let down = (0..last - 4).map(|from| (from, -1.));
            for (from, way) in (0..last - 4).rev().map(|from| (from, 1.)).chain(down) {
                // On to the edge the next page comes at.
                for _ in 0..200 {
                    let near = view.read_with(cx, |view, _| {
                        let list = view.scroll.list_state();
                        let (first, end) = (list.logical_scroll_top().item_ix, view.rows.len());
                        if way > 0. { first <= 4 } else { view.scroll.item_is_visible(end - 5) }
                    });
                    if near {
                        break;
                    }
                    wheel_up(400. * way, cx);
                    cx.run_until_parked();
                }
                for wheel in [0., 37. * way] {
                    let case = format!("edge in {edge}, page {from}, wheel {wheel}");
                    let expected = read_in_view(&view, cx);
                    // One more first, then the one far off goes.
                    for shown in [from..from + 5, if way > 0. { from..from + 4 } else { from + 1..from + 5 }] {
                        show(&view, &pages, shown.clone(), cx);
                        if shown.len() == 5 && wheel != 0. {
                            wheel_up(wheel, cx);
                        }
                        cx.run_until_parked();
                        assert_stand(&view, &expected, wheel, &case, cx);
                        let drawn = |cx: &mut gpui::VisualTestContext, id| view.read_with(cx, |view, _| view.rows.position(&id).is_some());
                        assert_eq!(drawn(cx, RowId::Above), shown.start > 0, "{case}");
                        assert_eq!(drawn(cx, RowId::Below), shown.end < last, "{case}");
                    }
                }
            }
            assert!(!view.read_with(cx, |view, _| view.is_following_tail()), "{edge}: it came back as far as it read");
        }
    }

    /// The wheel over long answers that were never drawn passes over none: each
    /// is as tall as all it says when it is first measured.
    #[gpui::test]
    fn the_wheel_passes_over_no_answer_that_was_never_drawn(cx: &mut gpui::TestAppContext) {
        let (view, cx) = linking_view("long-answers", cx);
        let mut transcript = Transcript::default();
        for turn in 0..8 {
            send(&mut transcript, &format!("Step {turn}"), turn);
            say(&mut transcript, &format!("{}\n\n", "long ago ".repeat(100)).repeat(6));
            finish(&mut transcript);
        }
        let sent: Vec<_> = transcript.blocks().iter().filter(|block| matches!(block.body, Body::Prompt(_))).map(|block| block.id).collect();
        show(&view, &[transcript.blocks().into()], 0..1, cx);
        cx.run_until_parked();
        let mut seen = Vec::new();
        for _ in 0..60 {
            wheel_up(400., cx);
            cx.run_until_parked();
            let prompts = view.read_with(cx, |view, _| view.prompts_in_view(&view.rows));
            seen.extend(prompts.into_iter().filter(|prompt| !seen.contains(prompt)).collect::<Vec<_>>());
        }
        seen.reverse();
        assert_eq!(seen, sent);
    }

    /// A page that brings answers too long to parse within a frame is drawn
    /// once they are parsed, each as tall as all it says, above what is read.
    #[gpui::test]
    fn long_answers_are_parsed_before_their_rows_come(cx: &mut gpui::TestAppContext) {
        let (view, cx) = linking_view("parsed-ahead", cx);
        let mut transcript = Transcript::default();
        for turn in 0..4 {
            send(&mut transcript, &format!("Step {turn}"), turn);
            say(&mut transcript, &format!("{}\n\n", "long ago ".repeat(100)).repeat(20));
            finish(&mut transcript);
        }
        let edge = transcript.blocks().len();
        for turn in 4..20 {
            send(&mut transcript, &format!("Step {turn}"), turn);
            say(&mut transcript, "Done.");
            finish(&mut transcript);
        }
        let pages: [Arc<[Block]>; 2] = [transcript.blocks()[..edge].into(), transcript.blocks()[edge..].into()];
        show(&view, &pages, 1..2, cx);
        cx.run_until_parked();
        view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
        cx.run_until_parked();
        let before = read_in_view(&view, cx);
        let first = |cx: &mut gpui::VisualTestContext| view.read_with(cx, |view, _| view.pages()[0][0].id);

        show(&view, &pages, 0..2, cx);
        assert_eq!(first(cx), pages[1][0].id, "drawn before its answers were parsed");
        assert_stand(&view, &before, 0., "while they are parsed", cx);
        cx.run_until_parked();
        assert_eq!(first(cx), pages[0][0].id);
        assert_stand(&view, &before, 0., "the page came", cx);

        let answers: Vec<_> = pages[0].iter().filter(|block| matches!(block.body, Body::Prompt(_))).map(|block| block.id).collect();
        let mut tall = 0.;
        while view.read_with(cx, |view, _| !view.prompts_in_view(&view.rows).contains(&answers[3])) {
            wheel_up(400., cx);
            tall += 400.;
            assert!(tall < 100_000., "the wheel ran past them");
        }
        assert!(tall > 2_000., "20 paragraphs are only {tall} px tall");
    }

    /// The live end is not among the rows a reader far back has: what comes at
    /// their end is no end to follow, and the pill goes to the live one, as End
    /// does, once that is here.
    #[gpui::test]
    fn the_live_end_is_gone_to_once_its_rows_are_here(cx: &mut gpui::TestAppContext) {
        let pages: Vec<Arc<[Block]>> = history("turns").chunks(20).map(Into::into).collect();
        let last = pages.len();
        let (view, cx) = linking_view("far-back", cx);
        let looks = looks(&view, cx);
        show(&view, &pages, 0..2, cx);
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.scroll.list_state().scroll_to_end();
            cx.notify();
        });
        cx.run_until_parked();
        let expected = read_in_view(&view, cx);
        show(&view, &pages, 0..3, cx);
        cx.run_until_parked();
        assert_stand(&view, &expected, 0., "more below the last row in view", cx);
        assert!(!view.read_with(cx, |view, _| view.is_following_tail()));

        looks.take();
        view.update(cx, |view, cx| view.page(crate::transcript::Page::Bottom, cx));
        cx.run_until_parked();
        assert_stand(&view, &expected, 0., "until they come", cx);
        assert_eq!(looks.take(), [Look::End], "once, and nowhere else meanwhile");
        show(&view, &pages, last - 2..last, cx);
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.is_following_tail()));

        view.update(cx, |view, cx| view.page(crate::transcript::Page::Top, cx));
        cx.run_until_parked();
        assert_eq!(looks.take(), [Look::To(BlockId::first(Place::at(0)))]);
        show(&view, &pages, 0..2, cx);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let first = view.scroll.rows_in_view(&view.rows).next().and_then(|(_, row)| row.blocks().first());
            assert_eq!(first.map(|block| block.id), Some(pages[0][0].id));
        });
    }

    /// A prompt sent from far back: the live end comes first, then the prompt,
    /// which goes to the top of the view.
    #[gpui::test]
    fn a_prompt_sent_from_far_back_is_gone_to_when_it_comes(cx: &mut gpui::TestAppContext) {
        let mut transcript = Transcript::default();
        for turn in 0..36 {
            send(&mut transcript, &format!("Step {turn}"), turn);
            say(&mut transcript, "Done.");
            finish(&mut transcript);
        }
        let before: Vec<Arc<[Block]>> = transcript.blocks().chunks(20).map(Into::into).collect();
        let last = before.len();
        transcript.apply(Input::Prompt("Carry on".into()));
        let after: Vec<Arc<[Block]>> = transcript.blocks().chunks(20).map(Into::into).collect();
        let (view, cx) = linking_view("sent-far-back", cx);
        for with_the_end in [false, true] {
            show(&view, &before, 0..2, cx);
            cx.run_until_parked();
            view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
            cx.run_until_parked();
            view.update(cx, |view, cx| view.scroll_to_new_prompt(cx));
            if !with_the_end {
                show(&view, &before, last - 2..last, cx);
                cx.run_until_parked();
                assert!(view.read_with(cx, |view, _| view.is_following_tail()), "the live end");
            }
            show(&view, &after, last - 2..after.len(), cx);
            cx.run_until_parked();
            assert!(view.read_with(cx, |view, _| view.send_anchored()), "with the end: {with_the_end}");
        }
    }

    /// The end of a turn comes from below while its work is read: its fold is
    /// held open over what is read.
    #[gpui::test]
    fn a_turns_end_that_comes_below_shuts_nothing_that_is_read(cx: &mut gpui::TestAppContext) {
        let (transcript, prompt, _) = steered();
        let blocks = transcript.blocks();
        let edge = at(blocks, prompt) + 40;
        let pages: [Arc<[Block]>; 2] = [blocks[..edge].into(), blocks[edge..].into()];
        let (view, cx) = linking_view("ends-below", cx);
        show(&view, &pages, 0..1, cx);
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.scroll.list_state().scroll_to_end();
            cx.notify();
        });
        cx.run_until_parked();
        let before = read_in_view(&view, cx);
        show(&view, &pages, 0..2, cx);
        cx.run_until_parked();
        assert_stand(&view, &before, 0., "its end came", cx);
        assert!(view.read_with(cx, |view, _| view.input.expanded.contains(&DisclosureId::Turn(prompt))));
    }

    /// What could not be read is said where it would stand, with a Retry that
    /// asks again, and no row moves for what the words say.
    #[gpui::test]
    fn rows_that_could_not_be_read_are_asked_for_again(cx: &mut gpui::TestAppContext) {
        let pages: Vec<Arc<[Block]>> = history("turns").chunks(20).map(Into::into).collect();
        let (view, cx) = linking_view("unread-history", cx);
        let asked = Rc::new(RefCell::new(0));
        cx.update(|_, cx| {
            let asked = asked.clone();
            cx.subscribe(&view, move |_, event, _| {
                *asked.borrow_mut() += u32::from(matches!(event, TranscriptEvent::ReadAgain));
            })
            .detach();
        });
        show(&view, &pages, 1..3, cx);
        cx.run_until_parked();
        view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("history-retry").is_none());
        let before = read_in_view(&view, cx);
        view.update(cx, |view, cx| {
            let presentation = TranscriptPresentation {
                above: Some(More::Unread),
                below: Some(More::Unread),
                ..view.input.presentation.clone()
            };
            let body = TranscriptBody {
                pages: view.pages(),
                preview: view.input.preview.clone(),
                expanded: view.input.expanded.clone(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
        cx.run_until_parked();
        assert_stand(&view, &before, 0., "the words changed", cx);
        let retry = cx.debug_bounds("history-retry").expect("Retry");
        cx.simulate_click(retry.center(), gpui::Modifiers::none());
        assert_eq!(*asked.borrow(), 1);
    }

    /// Six short turns, then an answer of 60 points: the Blocks, and where
    /// the answer starts in them.
    fn long_answer() -> (Vec<Block>, usize) {
        let mut transcript = Transcript::default();
        for turn in 0..6 {
            transcript.apply(Input::Prompt(format!("Step {turn}")));
            say(&mut transcript, "Done.");
            finish(&mut transcript);
        }
        transcript.apply(Input::Prompt("Go".into()));
        let answer = transcript.blocks().len();
        for point in 0..60 {
            say(&mut transcript, &format!("## Point {point}\n\nAbout it.\n\n"));
        }
        (transcript.blocks().to_vec(), answer)
    }

    /// A find or a landing brought the view to a passage and holds it there.
    /// The page above brings the start of the answer it is in, which keeps
    /// its name and grows at its head.
    #[gpui::test]
    fn a_held_passage_stays_as_the_start_of_its_answer_comes_above(cx: &mut gpui::TestAppContext) {
        let (blocks, answer) = long_answer();
        let edge = answer + 40;
        for (case, from) in [("with rows over it", 1), ("alone", answer)] {
            let pages: [Arc<[Block]>; 3] = [blocks[..from].into(), blocks[from..edge].into(), blocks[edge..].into()];
            let (view, cx) = linking_view("held-passage", cx);
            show(&view, &pages, 2..3, cx);
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                view.scroll_to(ScrollTarget::Top, cx);
                view.scroll.list_state().scroll_by(gpui::px(90.));
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                let at = view.scroll.bounds().center().y;
                view.navigate(crate::transcript::Navigate::Settle { at }, cx);
            });
            cx.run_until_parked();
            let before = read_in_view(&view, cx);
            show(&view, &pages, 1..3, cx);
            cx.run_until_parked();
            assert_stand(&view, &before, 0., case, cx);
        }
    }

    /// A search lands on words in the older part of an answer that two pages
    /// hold.
    #[gpui::test]
    fn a_search_lands_in_an_answer_two_pages_hold(cx: &mut gpui::TestAppContext) {
        let (blocks, answer) = long_answer();
        let edge = answer + 40;
        let pages: [Arc<[Block]>; 2] = [blocks[..edge].into(), blocks[edge..].into()];
        let (view, cx) = linking_view("landed-pages", cx);
        show(&view, &pages, 0..pages.len(), cx);
        cx.run_until_parked();
        let message = blocks[answer].id.line()..Place::LAST;
        let words = ferrite_core::search::Query::of("Point 7").expect("words");
        view.update(cx, |view, cx| view.land_on(message, Rc::new(words), cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let found = view.cited_painted().expect("its words are marked");
            assert!(found.intersects(&view.scroll.bounds()), "{found:?} is in view");
        });
    }

    /// The operator sends `text`, `day` days into October.
    fn send(transcript: &mut Transcript, text: &str, day: usize) {
        transcript.apply(Input::Prompt(text.into()));
        transcript.apply(Input::PromptObservation {
            sent_at: format!("2026-{:02}-{:02}T10:00:00+00:00", 10 + day / 28, 1 + day % 28),
            prompt_id: None,
        });
    }

    /// One turn, steered: the work before the steer, the steer, the work
    /// after it, an answer. The page's edge is under the turn's prompt.
    fn steered() -> (Transcript, BlockId, BlockId) {
        let mut transcript = Transcript::default();
        for turn in 0..4 {
            transcript.apply(Input::Prompt(format!("Step {turn}")));
            say(&mut transcript, "Done.");
            finish(&mut transcript);
        }
        let work = |transcript: &mut Transcript, name: &str| {
            for step in 0..30 {
                say(transcript, &format!("Now {name} {step}.\n\n"));
                read(transcript, &format!("{name}-{step}"), "src/nav.rs");
            }
        };
        transcript.apply(Input::Prompt("Go".into()));
        work(&mut transcript, "before");
        transcript.apply(Input::Prompt("And the docs".into()));
        work(&mut transcript, "after");
        say(&mut transcript, "All done.");
        finish(&mut transcript);
        let mut prompts = transcript.blocks().iter().filter(|block| matches!(block.body, Body::Prompt(_))).rev();
        let steer = prompts.next().expect("the steer");
        assert!(steer.steer);
        let (steer, prompt) = (steer.id, prompts.next().expect("the prompt").id);
        (transcript, prompt, steer)
    }

    fn at(blocks: &[Block], id: BlockId) -> usize {
        blocks.iter().position(|block| block.id == id).expect("a Block held")
    }

    /// A steered turn's work is under two folds, its prompt's and its
    /// steer's, and both come with the prompt's page. Those over what is read
    /// stand open.
    #[gpui::test]
    fn a_page_that_brings_a_steered_turns_prompt_shuts_nothing_that_is_read(cx: &mut gpui::TestAppContext) {
        let (transcript, prompt, steer) = steered();
        let blocks = transcript.blocks();
        let edge = at(blocks, prompt) + 1;
        let pages: [Arc<[Block]>; 2] = [blocks[..edge].into(), blocks[edge..].into()];
        let (steer_id, prompt, steer) = (steer, DisclosureId::Turn(prompt), DisclosureId::Turn(steer));
        for (from, held) in [(20, vec![&prompt]), (50, vec![&prompt, &steer]), (90, vec![&steer])] {
            let case = format!("read from Block {from} of the page");
            let (view, cx) = linking_view("steered-transcript", cx);
            let events = Rc::new(RefCell::new(Vec::new()));
            cx.update(|_, cx| {
                let events = events.clone();
                cx.subscribe(&view, move |_, event, _| {
                    if let TranscriptEvent::HoldOpen(fold) = event {
                        events.borrow_mut().push(fold.clone());
                    }
                })
                .detach();
            });
            show(&view, &pages, 1..2, cx);
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                let row = crate::transcript::reply::row_of(&view.rows, pages[1][from].id).expect("its row");
                view.scroll.list_state().scroll_to(gpui::ListOffset { item_ix: row, offset_in_item: gpui::px(0.) });
                cx.notify();
            });
            cx.run_until_parked();
            let before = read_in_view(&view, cx);
            show(&view, &pages, 0..pages.len(), cx);
            cx.run_until_parked();
            assert_stand(&view, &before, 0., &case, cx);
            assert_eq!(events.borrow().iter().collect::<Vec<_>>(), held, "{case}");

            // The steer leaving the view is enough for its fold to have its row.
            view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
            cx.run_until_parked();
            let marked = view.read_with(cx, |view, _| view.rows.position(&RowId::TurnFold(steer_id)).is_some());
            assert!(marked, "{case}");
        }
    }

    /// A rewind drops the newest Blocks, so the window reaches further back:
    /// that is no page of history coming above what is read, and the folds it
    /// brings are shut like any other.
    #[gpui::test]
    fn a_rewind_holds_no_fold_open(cx: &mut gpui::TestAppContext) {
        let (mut transcript, prompt, _) = steered();
        let edge = at(transcript.blocks(), prompt) + 1;
        let (view, cx) = linking_view("rewound-transcript", cx);
        let left = transcript.blocks().to_vec();
        transcript.apply(Input::Prompt("Later".into()));
        let after = transcript.blocks();
        show(&view, &[after[..edge].into(), after[edge..].into()], 1..2, cx);
        cx.run_until_parked();
        view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
        cx.run_until_parked();
        show(&view, &[left.into()], 0..1, cx);
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.input.expanded, HashSet::new());
            assert!(view.rows.position(&RowId::TurnFold(prompt)).is_some(), "the turn has its fold");
        });
    }

    /// Texts are collected again for the rows a change reaches, however many
    /// pages are held.
    #[gpui::test]
    fn a_change_collects_the_texts_of_the_rows_it_reaches(cx: &mut gpui::TestAppContext) {
        let (mut transcript, ..) = steered();
        let settled = transcript.blocks().len();
        transcript.apply(Input::Event(ferrite_core::SessionEvent::ToolStarted {
            id: "atlas".into(),
            name: "Agent".into(),
            input: serde_json::json!({ "description": "Atlas" }),
        }));
        let blocks = transcript.blocks();
        let pages = [0..70, 70..settled, settled..blocks.len()].map(|page| Arc::<[Block]>::from(&blocks[page]));
        let (view, cx) = linking_view("collected-transcript", cx);
        show(&view, &pages, 0..pages.len(), cx);
        cx.run_until_parked();

        let collected = |cx: &mut gpui::VisualTestContext, change: &dyn Fn(&mut TranscriptPresentation, &mut TranscriptBody)| {
            let before = crate::transcript::texts::collected();
            view.update(cx, |view, cx| {
                let mut presentation = view.input.presentation.clone();
                presentation.display_revision += 1;
                let mut body = TranscriptBody {
                    pages: pages.to_vec(),
                    preview: view.input.preview.clone(),
                    expanded: view.input.expanded.clone(),
                    target: None,
                };
                change(&mut presentation, &mut body);
                view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
            });
            crate::transcript::texts::collected() - before
        };
        let progress = collected(cx, &|presentation, _| {
            let face = AgentFace {
                run: AgentRun::Running,
                summary: Some("Reading".into()),
                result: None,
                clock: None,
                on: None,
            };
            presentation.agents.insert("atlas".into(), face);
        });
        assert_eq!(progress, 1, "a Subagent's progress line");
        let opened = collected(cx, &|_, body| {
            body.expanded.insert(DisclosureId::Tool("atlas".into()));
        });
        assert_eq!(opened, 1, "a call opened");
    }

    /// The words of a thought in a shut group are not on screen, so copy has
    /// none of them, and has them again once the group is open.
    #[gpui::test]
    fn a_shut_group_of_thoughts_gives_copy_none_of_its_words(cx: &mut gpui::TestAppContext) {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("Fix the nav".into()));
        for thought in 0..3 {
            transcript.apply(Input::Event(ferrite_core::SessionEvent::ReasoningSummaryPart {
                item_id: format!("thought-{thought}"),
                summary_index: 0,
                text: format!("Thought number {thought}"),
                snapshot: false,
            }));
        }
        say(&mut transcript, "Fixed.");
        let page: Arc<[Block]> = transcript.blocks().into();
        let (view, cx) = linking_view("thoughts-transcript", cx);
        show(&view, std::slice::from_ref(&page), 0..1, cx);
        let shown = |cx: &mut gpui::VisualTestContext, page: &[Block], expanded: &[DisclosureId]| {
            view.update(cx, |view, cx| {
                let mut presentation = view.input.presentation.clone();
                presentation.content_revision.0 += 1;
                let body = TranscriptBody {
                    pages: vec![page.into()],
                    preview: view.input.preview.clone(),
                    expanded: expanded.iter().cloned().collect(),
                    target: None,
                };
                view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                let rows = view.texts.rows();
                rows.iter().flat_map(|row| &row.texts).any(|text| text.source.contains("Thought number 1"))
            })
        };
        let stops = view.read_with(cx, |view, _| view.disclosures());
        let [group] = &stops[..] else { panic!("one group: {stops:?}") };
        let thought = DisclosureId::Reasoning(page[2].id);
        let open = [group.clone(), thought.clone()];
        assert!(!shown(cx, &[], &open), "nothing said");
        assert!(shown(cx, &page, &open), "it comes open");
        assert!(!shown(cx, &page, &[thought]), "shut");
        assert!(shown(cx, &page, &open), "open again");
    }
}

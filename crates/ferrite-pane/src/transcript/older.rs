//! Older history coming above what is read: the rows are projected again, and
//! what is read stays where it is.

use std::collections::HashSet;
use std::sync::Arc;

use ferrite_core::transcript::{Block, BlockId};
use gpui::Context;

use super::rows::{RowId, RowKind, TranscriptRows};
use super::texts::TextChange;
use super::{Runway, TranscriptEvent, TranscriptView};
use crate::pane::DisclosureId;

impl TranscriptView {
    /// Project the rows of the pages they hold again, the view's own state
    /// having changed.
    pub(super) fn reproject(&mut self, cx: &mut Context<Self>) {
        self.project(self.rows.pages(), true, cx);
    }

    /// Project the rows of `pages` from the input and the view's own state;
    /// `continues` whether they are more of the history drawn until now. The
    /// rows that changed, when one of them is in view and none came or went.
    pub(super) fn project(&mut self, pages: Vec<Arc<[Block]>>, continues: bool, cx: &mut Context<Self>) -> Option<Vec<usize>> {
        let before = self.rows.clone();
        let mut delta = self.rows.reconcile(pages.clone(), &self.row_shape(), self.grid().size);
        if continues && self.reaches_further_back(&before) {
            let folds = self.folds_over_view(&before);
            self.input.expanded.extend(folds.iter().cloned());
            self.held_open.extend(folds.iter().cloned());
            let between = self.rows_between_read(&before);
            if !(folds.is_empty() && between.is_empty()) {
                self.withheld.extend(between);
                folds.into_iter().for_each(|fold| cx.emit(TranscriptEvent::HoldOpen(fold)));
                self.rows = before.clone();
                delta = self.rows.reconcile(pages, &self.row_shape(), self.grid().size);
            }
        }
        // Rows above the one a prompt jump sizes its room from move it.
        let runway = self.runway.get();
        if let Some(index) = before.get(runway.index).and_then(|row| self.rows.position(row.id())) {
            self.runway.set(Runway { index, ..runway });
        }
        let in_view = delta.remeasure.iter().any(|&index| self.row_in_view(index));
        self.scroll.reconcile(&delta, &before, &self.rows);
        (in_view && delta.splices.is_empty()).then_some(delta.remeasure)
    }

    /// Whether history came over what was held, all of which still is. A
    /// rewind shows older Blocks too, as the newest go.
    fn reaches_further_back(&self, before: &TranscriptRows) -> bool {
        let holds = |id: Option<BlockId>| id.is_some_and(|id| self.rows.blocks().any(|block| block.id == id));
        let newest = before.blocks().next_back().map(|block| block.id);
        before.oldest() != self.rows.oldest() && holds(before.oldest()) && holds(newest)
    }

    /// The folds older pages just brought that would shut over work in view: a
    /// turn's, whose prompt came, and those of the steers held under it.
    fn folds_over_view(&self, before: &TranscriptRows) -> Vec<DisclosureId> {
        let in_view = self.scroll.rows_in_view(before);
        let read: HashSet<BlockId> = in_view.flat_map(|(_, row)| row.blocks()).map(|block| block.id).collect();
        // A turn that ran until now folds because it ended.
        let ran = before.running().and_then(|prompt| before.position(&RowId::Block(prompt)));
        let ended = |prompt| ran.zip(before.position(&RowId::Block(prompt))).is_some_and(|(ran, at)| at >= ran);
        self.rows
            .folds()
            .filter(|fold| fold.hidden.iter().any(|block| read.contains(block)))
            .map(|fold| fold.prompt)
            .filter(|prompt| before.position(&RowId::TurnFold(*prompt)).is_none() && !ended(*prompt))
            .map(DisclosureId::Turn)
            .filter(|fold| !self.input.expanded.contains(fold))
            .collect()
    }

    /// The rows older pages just brought beside a prompt in view, which would
    /// move what is read below them: its date line, and the row of a steer's
    /// fold held open.
    fn rows_between_read(&self, before: &TranscriptRows) -> Vec<RowId> {
        let came = |row: &RowId| before.position(row).is_none() && self.rows.position(row).is_some();
        self.prompts_in_view(before)
            .into_iter()
            .flat_map(|prompt| {
                let fold = self.held_open.contains(&DisclosureId::Turn(prompt)).then_some(RowId::TurnFold(prompt));
                [Some(RowId::Divider(prompt)), fold]
            })
            .flatten()
            .filter(came)
            .collect()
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

    /// The Blocks of the pages over the newest, which core does not hold.
    pub fn older_blocks(&self) -> impl Iterator<Item = &Block> {
        self.rows.older_blocks()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::tests::{finish, linking_view, read, say};
    use crate::transcript::{Earlier, ScrollTarget, TranscriptBody, TranscriptPresentation};
    use crate::pane::{AgentFace, AgentRun};
    use ferrite_core::transcript::{Body, Input, Transcript};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Show `pages` of older history over the newest, and say whether more
    /// stands over them.
    fn show_pages(
        view: &gpui::Entity<TranscriptView>,
        pages: &[std::sync::Arc<[Block]>],
        more: bool,
        cx: &mut gpui::VisualTestContext,
    ) {
        view.update(cx, |view, cx| {
            let (revision, ..) = view.input.presentation.content_revision;
            let presentation = TranscriptPresentation {
                content_revision: (revision + 1, 0, 0),
                earlier: more.then_some(Earlier { copyable: true, unread: false, latest: true }),
                ..view.input.presentation.clone()
            };
            let body = TranscriptBody {
                pages: pages.to_vec(),
                preview: view.input.preview.clone(),
                expanded: view.input.expanded.clone(),
                target: None,
            };
            view.reconcile(presentation, || body, crate::select::TranscriptText::default(), cx);
        });
    }

    /// The row that ends with `block`. A date line stands for the prompt under
    /// it, so it is not the row of one.
    fn row_ending(rows: &TranscriptRows, block: BlockId) -> Option<usize> {
        rows.rows()
            .iter()
            .position(|row| row.kind() != RowKind::Divider && row.blocks().last().is_some_and(|last| last.id == block))
    }

    /// Where each row in view ends, by its last Block: more of a row coming
    /// above does not move its end.
    fn ends_in_view(view: &gpui::Entity<TranscriptView>, cx: &mut gpui::VisualTestContext) -> Vec<(BlockId, gpui::Bounds<gpui::Pixels>)> {
        view.read_with(cx, |view, _| {
            let rows = view.scroll.rows_in_view(&view.rows).filter(|(_, row)| row.kind() != RowKind::Divider);
            rows.filter_map(|(bounds, row)| Some((row.blocks().last()?.id, bounds))).collect()
        })
    }

    /// Every row of `before` ends `by` lower than it did, or has left the
    /// view.
    fn assert_ends(
        view: &gpui::Entity<TranscriptView>,
        before: &[(BlockId, gpui::Bounds<gpui::Pixels>)],
        by: f32,
        case: &str,
        cx: &mut gpui::VisualTestContext,
    ) {
        assert!(!before.is_empty(), "{case}: no content row in view");
        view.read_with(cx, |view, _| {
            let list = view.scroll.list_state();
            for (block, was) in before {
                let at = row_ending(&view.rows, *block);
                let now = at.and_then(|at| list.bounds_for_item(at));
                let expected = was.bottom() + gpui::px(by);
                let view = list.viewport_bounds();
                if expected - was.size.height >= view.bottom() || expected <= view.top() {
                    continue;
                }
                let off = now.unwrap_or_else(|| panic!("{case}: {block:?} left the view")).bottom() - expected;
                assert!(off.abs() < gpui::px(0.01), "{case}: {block:?} is {off} off");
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

    /// Older pages come above, at rest or between a wheel event and its
    /// frame: what the reader sees moves by the wheel and no more. The page's
    /// edge may fall between turns, inside a group of calls, inside an
    /// answer or inside a settled turn, and the reader may be at the very
    /// top, on the row that says there is more. Each prompt was sent on a day
    /// of its own.
    #[gpui::test]
    fn a_page_added_above_leaves_what_is_read_where_it_is(cx: &mut gpui::TestAppContext) {
        let history = |edge: &str| {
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
        };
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
                    show_pages(&view, &pages[newest..], true, cx);
                    cx.run_until_parked();
                    view.update(cx, |view, cx| {
                        view.scroll_to(ScrollTarget::Top, cx);
                        if !at_top {
                            view.scroll.list_state().scroll_by(gpui::px(90.));
                        }
                    });
                    cx.run_until_parked();
                    for from in (0..newest).rev() {
                        let mut expected = ends_in_view(&view, cx);
                        if !added_first && wheel > 0. {
                            wheel_up(wheel, cx);
                            expected = ends_in_view(&view, cx);
                        }
                        show_pages(&view, &pages[from..], from > 0, cx);
                        if added_first && wheel > 0. {
                            wheel_up(wheel, cx);
                        }
                        cx.run_until_parked();
                        let by = if added_first { wheel } else { 0. };
                        assert_ends(&view, &expected, by, &format!("{case}, page {from}"), cx);
                    }
                }
            }
        }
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
        for (case, from) in [("with rows over it", 0), ("alone", answer)] {
            let pages: [Arc<[Block]>; 2] = [blocks[from..edge].into(), blocks[edge..].into()];
            let (view, cx) = linking_view("held-passage", cx);
            show_pages(&view, &pages[1..], true, cx);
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
            let before = ends_in_view(&view, cx);
            show_pages(&view, &pages, true, cx);
            cx.run_until_parked();
            assert_ends(&view, &before, 0., case, cx);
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
        show_pages(&view, &pages, false, cx);
        cx.run_until_parked();
        let message = blocks[answer..].iter().map(|block| block.id).collect();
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

    /// The oldest page held starts inside a turn, and the next prompt was sent
    /// a day later: its date line is known only once the page above comes. It
    /// is drawn as soon as the prompt has left the view, whichever way, and
    /// that moves nothing in view either.
    #[gpui::test]
    fn a_date_line_comes_once_its_prompt_is_out_of_view(cx: &mut gpui::TestAppContext) {
        let mut transcript = Transcript::default();
        for turn in 0..6 {
            send(&mut transcript, &format!("Step {turn}"), turn);
            for point in 0..12 {
                say(&mut transcript, &format!("## Point {point}\n\nAbout it.\n\n"));
            }
            finish(&mut transcript);
        }
        let blocks = transcript.blocks();
        let prompts: Vec<usize> =
            (0..blocks.len()).filter(|at| matches!(blocks[*at].body, Body::Prompt(_))).collect();
        let (first, later) = (blocks[prompts[3]].id, blocks[prompts[5]].id);
        let edge = prompts[3] - 5;
        let pages: [Arc<[Block]>; 2] = [blocks[..edge].into(), blocks[edge..].into()];
        for away in ["up", "down"] {
            let (view, cx) = linking_view("dated-transcript", cx);
            let dated = |cx: &mut gpui::VisualTestContext, prompt| {
                view.read_with(cx, |view, _| view.rows.position(&RowId::Divider(prompt)).is_some())
            };
            show_pages(&view, &pages[1..], true, cx);
            cx.run_until_parked();
            view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
            cx.run_until_parked();
            let before = ends_in_view(&view, cx);
            assert!(before.iter().any(|(block, _)| *block == first), "{away}: the prompt is in view");
            show_pages(&view, &pages, false, cx);
            cx.run_until_parked();
            assert_ends(&view, &before, 0., away, cx);
            assert!(!dated(cx, first), "{away}: its date line waits");
            assert!(dated(cx, later), "{away}: a prompt out of view has its own");

            let by = if away == "up" { 700. } else { -500. };
            wheel_up(by, cx);
            cx.run_until_parked();
            assert!(dated(cx, first), "{away}: its date line has come");
            assert_ends(&view, &before, by, away, cx);
        }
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
            show_pages(&view, &pages[1..], true, cx);
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                let row = crate::transcript::reply::row_of(&view.rows, pages[1][from].id).expect("its row");
                view.scroll.list_state().scroll_to(gpui::ListOffset { item_ix: row, offset_in_item: gpui::px(0.) });
                cx.notify();
            });
            cx.run_until_parked();
            let before = ends_in_view(&view, cx);
            show_pages(&view, &pages, false, cx);
            cx.run_until_parked();
            assert_ends(&view, &before, 0., &case, cx);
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
        show_pages(&view, &[transcript.blocks()[edge..].into()], true, cx);
        cx.run_until_parked();
        view.update(cx, |view, cx| view.scroll_to(ScrollTarget::Top, cx));
        cx.run_until_parked();
        show_pages(&view, &[left.into()], false, cx);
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
        show_pages(&view, &pages, false, cx);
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
        show_pages(&view, std::slice::from_ref(&page), false, cx);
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

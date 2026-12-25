//! Find in the transcript (⌘F, `crate::find`).
//!
//! The bar searches everything the conversation says, laid out or not, shown
//! or folded: the texts the rows would draw with every disclosure open (a
//! shut turn's work, a shut group's calls, a call's output, a thought, a
//! long prompt's clamp), each with the disclosures that hide it while shut.
//! Where the history goes on past the rows here, its Server counts the hits in
//! all of it (`TranscriptEvent::Find`, `found`), and those are the ones the bar
//! counts and steps through: rows coming and going renumber none.
//! Stepping to a hit opens what hides it (`reveal_found`), and the row it
//! then draws on is brought in by scrolling to it; once its text has
//! painted, the active occurrence reports where (`FindReport::revealed`) and
//! the view settles it a third of the way down.

use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};

use ferrite_core::search::{Needle, Occurrences};
use ferrite_core::thread_log::page::Place;
use ferrite_core::transcript::BlockId;
use gpui::{prelude::*, AnyElement, Context, Window};

use super::look::Goal;
use super::rows::Open;
use super::{Navigate, RowShape, TranscriptEvent, TranscriptRows, TranscriptView};
use crate::pane::{DisclosureId, DisclosureState};
use crate::select::{FindMarks, RunText, TextRuns};

/// The bar's count, its hit's row, and where that occurrence last painted.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub struct FindState {
    pub count: Option<gpui::SharedString>,
    pub row: Option<usize>,
    pub painted: Option<gpui::Bounds<gpui::Pixels>>,
}

/// Where an occurrence a host waits on has painted: it waits `reveal`
/// frames for it (a hit in text that is not drawn never reports), and 0 when
/// none is due.
pub(super) fn painted(
    reveal: &mut u8,
    report: &gpui::base::text::FindReport,
    window: &mut Window,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    if *reveal == 0 {
        return None;
    }
    let found = report.revealed.get();
    if found.is_some() {
        *reveal = 0;
    } else {
        *reveal -= 1;
        if *reveal > 0 {
            window.request_animation_frame();
        }
    }
    found
}

/// What a bar asks its Server to count. No two are alike, so an answer says
/// which one it is to, whatever the bar has looked for since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindQuestion {
    number: u64,
    needle: Needle,
}

static ASKED: AtomicU64 = AtomicU64::new(0);

impl FindQuestion {
    fn new(needle: Needle) -> Self {
        Self { number: ASKED.fetch_add(1, Ordering::Relaxed), needle }
    }

    pub fn needle(&self) -> &Needle {
        &self.needle
    }
}

/// The open bar and what it needs between frames.
pub(super) struct TranscriptFind {
    bar: crate::find::Find,
    /// The rows with every fold, group, call, thought and clamp open.
    open: TranscriptRows,
    /// What those say, in reading order.
    drawn: Vec<Said>,
    /// What the whole history says of the query, where not all of it is here.
    whole: Whole,
    /// The rows the bar counts in, in reading order, and how often each says
    /// the query.
    units: Vec<(BlockId, usize)>,
    /// `drawn` is out of date: the blocks changed since it was read.
    pub(super) stale: bool,
    /// Disclosures a step has asked to open and the Pane has not yet opened:
    /// a toggle is never asked twice.
    opening: Vec<DisclosureId>,
    /// Frames left to bring the active hit into view; 0 when none is due.
    reveal: u8,
}

/// What one row says, as drawn open.
struct Said {
    /// Its first Block and its last.
    row: RangeInclusive<BlockId>,
    texts: Vec<SaidText>,
}

/// One text of a row, and as a find counts in it (`RunText::find_text`). A
/// text whose source is unchanged keeps its rendering, so a keystroke parses
/// only what changed.
struct SaidText {
    text: RunText,
    rendered: String,
    /// How often it holds the query.
    count: usize,
}

impl Said {
    fn count(&self) -> usize {
        self.texts.iter().map(|text| text.count).sum()
    }
}

/// The search of a history not all of which is here, which its Server makes.
enum Whole {
    /// Not asked for: all of it is here, or nothing is looked for.
    Unasked,
    Coming(FindQuestion),
    Told(Told),
    Unread(Needle),
}

/// What the Server counted, and what the rows drawn here said after that.
struct Told {
    needle: Needle,
    said: Occurrences,
    /// By its first Block, the last Block of each row said since and how often
    /// it says the needle: kept once the row is let go of.
    since: BTreeMap<BlockId, (BlockId, usize)>,
    /// All to here is counted.
    to: Place,
}

/// The Blocks drawn here, and whether they go on to the last there is.
struct Here {
    blocks: RangeInclusive<BlockId>,
    ends: bool,
}

impl Told {
    fn new(needle: Needle, said: Occurrences) -> Self {
        Self { needle, to: said.read, said, since: BTreeMap::new() }
    }

    /// Count what `drawn`, the rows of `here`, say that the Server did not.
    fn hear(&mut self, drawn: &[Said], here: &Here) {
        let (first, last) = (here.blocks.start(), here.blocks.end());
        self.since.retain(|start, (end, _)| *end < *first || (*start > *last && !here.ends));
        let since = drawn.partition_point(|said| said.row.end().line() <= self.said.read);
        self.since.extend(drawn[since..].iter().map(|said| (*said.row.start(), (*said.row.end(), said.count()))));
        if first.line() <= self.to {
            self.to = self.to.max(last.line());
        }
    }

    fn units(&self) -> impl Iterator<Item = (BlockId, usize)> + '_ {
        let rows = &self.said.rows;
        let since = self.since.first_key_value();
        let told = since.map_or(rows.len(), |(first, _)| rows.partition_point(|(row, _)| row < first));
        rows[..told].iter().copied().chain(self.since.iter().map(|(row, (_, count))| (*row, *count)))
    }
}

impl Whole {
    /// What is known of `needle`, or on its way.
    fn is_of(&self, needle: &Needle) -> bool {
        match self {
            Self::Unasked => false,
            Self::Coming(FindQuestion { needle: of, .. }) | Self::Told(Told { needle: of, .. }) | Self::Unread(of) => {
                of == needle
            }
        }
    }
}

impl TranscriptFind {
    /// The rows to count in: those here, or where `whole` is told, its own and
    /// after those what was said since, which are the same however many of them
    /// are here.
    fn count(&mut self, here: Option<&Here>) {
        self.units = match &mut self.whole {
            Whole::Told(told) => {
                if let Some(here) = here {
                    told.hear(&self.drawn, here);
                }
                told.units().collect()
            }
            _ => self.drawn.iter().map(|said| (*said.row.start(), said.count())).collect(),
        };
    }

    /// The row here that holds `block`.
    fn row_of(&self, block: BlockId) -> Option<&Said> {
        let at = self.drawn.partition_point(|said| *said.row.end() < block);
        self.drawn.get(at).filter(|said| said.row.contains(&block))
    }

    /// The hit the bar is on, as the row here that holds it says it: that row,
    /// and which it is among the hits in it. Else its unit's row, and which it
    /// is there.
    fn on(&self) -> Option<(BlockId, usize)> {
        let hit = self.bar.active()?;
        let (row, _) = self.units[hit.unit];
        let Some(said) = self.row_of(row) else {
            return Some((row, hit.ordinal));
        };
        let before = self.units[..hit.unit].iter().rev().take_while(|(row, _)| said.row.contains(row));
        Some((*said.row.start(), before.map(|(_, count)| count).sum::<usize>() + hit.ordinal))
    }

    /// The hit that is the `nth` in the row here that begins with `row`, or in
    /// that unit.
    fn nth_in(&self, row: BlockId, mut nth: usize) -> crate::find::Hit {
        let end = self.row_of(row).map_or(row, |said| *said.row.end());
        let mut unit = self.units.partition_point(|(at, _)| *at < row);
        while let Some((_, count)) = self.units.get(unit).filter(|(at, count)| *at <= end && *count <= nth) {
            nth -= count;
            unit += 1;
        }
        crate::find::Hit { unit, ordinal: nth }
    }

    /// The text that draws the hit the bar is on, and which it is in that.
    /// Where a row was counted otherwise than it is drawn, the nearest of its.
    fn active(&self) -> Option<(&RunText, usize)> {
        let (row, nth) = self.on()?;
        let said = self.row_of(row)?;
        let mut nth = nth.min(said.count().checked_sub(1)?);
        said.texts.iter().find_map(|text| {
            if nth < text.count {
                return Some((&text.text, nth));
            }
            nth -= text.count;
            None
        })
    }
}

impl TranscriptView {
    /// Open the bar (or take the keyboard back to it).
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.find = Some(TranscriptFind {
                bar: crate::find::Find::new(cx, |view: &mut Self, cx| view.refind(cx)),
                open: TranscriptRows::default(),
                drawn: Vec::new(),
                whole: Whole::Unasked,
                units: Vec::new(),
                stale: true,
                opening: Vec::new(),
                reveal: 0,
            });
            cx.notify();
        }
        if let Some(find) = &self.find {
            find.bar.focus(window, cx);
        }
    }

    /// Put `text` on the open bar's line, as typed (a reference scene).
    #[cfg(any(test, feature = "visual-reference"))]
    pub fn type_find(&self, text: &str, cx: &mut gpui::App) {
        if let Some(find) = &self.find {
            find.bar.type_query(text, cx);
        }
    }

    pub(crate) fn close_find(&mut self, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the bar is open over the transcript's top right.
    pub fn find_open(&self) -> bool {
        self.find.is_some()
    }

    /// Search again: the line changed, or the texts under it did. A new
    /// query is brought into view; the same query keeps its place.
    pub(super) fn refind(&mut self, cx: &mut Context<Self>) {
        let first_shown = self.scroll.rows_in_view(&self.rows).find_map(|(_, row)| row.blocks().first().map(|block| block.id));
        let more = self.input.presentation.above.is_some() || self.input.presentation.below.is_some();
        let newest = self.input.presentation.newest;
        let here = self.here();
        if self.find.as_ref().is_some_and(|find| find.stale) {
            self.find_texts();
        }
        let Some(find) = self.find.as_mut() else {
            return;
        };
        // The hit the bar is on, by its row: rows gained or lost ahead of it
        // must not move the bar to another occurrence.
        let on = find.on();
        let query = find.bar.asked(cx);
        let changed = query != *find.bar.query();
        for text in find.drawn.iter_mut().flat_map(|said| &mut said.texts) {
            text.count = query.matches(&text.rendered).len();
        }
        let needle = Needle { text: query.needle.to_string(), match_case: query.case_sensitive };
        if !find.whole.is_of(&needle) {
            find.whole = match more && !needle.text.is_empty() {
                true => {
                    let question = FindQuestion::new(needle);
                    cx.emit(TranscriptEvent::Find(question.clone()));
                    Whole::Coming(question)
                }
                false => Whole::Unasked,
            };
        }
        find.count(here.as_ref());
        find.bar.rest = match &find.whole {
            Whole::Coming(_) => crate::find::Rest::Coming,
            Whole::Unread(_) => crate::find::Rest::Unread,
            Whole::Told(told) if newest.is_some_and(|newest| newest.line() > told.to) => crate::find::Rest::More,
            _ => crate::find::Rest::None,
        };
        let from = first_shown.map_or(0, |shown| find.units.partition_point(|(row, _)| *row < shown));
        find.bar.take(query, find.units.iter().map(|(_, count)| *count), from);
        if let Some((row, nth)) = on.filter(|_| !changed) {
            find.bar.keep(find.nth_in(row, nth));
        }
        if changed || !find.opening.is_empty() {
            self.reveal_found(cx);
        }
        cx.notify();
    }

    fn here(&self) -> Option<Here> {
        let mut blocks = self.rows.blocks().map(|block| block.id);
        let first = blocks.next()?;
        Some(Here { blocks: first..=blocks.next_back().unwrap_or(first), ends: self.input.presentation.below.is_none() })
    }

    /// These are the rows of another history: what was asked is of the last.
    pub(super) fn forget_search(&mut self) {
        if let Some(find) = &mut self.find {
            find.whole = Whole::Unasked;
        }
    }

    /// The Server's answer to `question`; `None` where it could not search. One
    /// to a question the bar no longer asks changes nothing.
    pub fn found(&mut self, question: &FindQuestion, answer: Option<Occurrences>, cx: &mut Context<Self>) {
        let waits = |find: &&mut TranscriptFind| matches!(&find.whole, Whole::Coming(asked) if asked == question);
        let Some(find) = self.find.as_mut().filter(waits) else {
            return;
        };
        let needle = question.needle.clone();
        find.whole = match answer {
            Some(said) => Whole::Told(Told::new(needle, said)),
            None => Whole::Unread(needle),
        };
        let on_none = find.bar.active().is_none();
        self.refind(cx);
        if on_none {
            self.reveal_found(cx);
        }
    }

    /// Read again everything the rows here say, in reading order, with every
    /// fold, group, call, thought and clamp open, each text with what hides
    /// it. Its keys are those the shut rows draw, so a hit already in view is
    /// found by its key.
    fn find_texts(&mut self) {
        let (pages, shape, reading) = (self.rows.pages(), self.open_shape(), self.grid().size);
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.open.reconcile(pages, &shape, reading);
        find.stale = false;
        let old = std::mem::take(&mut find.drawn).into_iter().flat_map(|said| said.texts);
        let mut old: HashMap<_, _> = old.map(|text| (text.text.key.clone(), text)).collect();
        let open = find.open.clone();
        let selection = self.open_runs(&open);
        let said = open.rows().iter().filter_map(|row| {
            let (_, texts) = selection.capture_members(|| {
                selection.begin_row();
                self.collect_row_text(&self.input, row, &selection, true);
            });
            if texts.is_empty() {
                return None;
            }
            let texts = texts.into_iter().map(|text| {
                let rendered = match old.remove(&text.key) {
                    Some(old) if old.text.source == text.source => old.rendered,
                    _ => text.find_text(),
                };
                SaidText { text, rendered, count: 0 }
            });
            let ids = || row.blocks().iter().map(|block| block.id);
            Some(Said { row: ids().min()?..=ids().max()?, texts: texts.collect() })
        });
        let drawn = said.collect();
        if let Some(find) = self.find.as_mut() {
            find.drawn = drawn;
        }
    }

    /// The rows' shape with every disclosure open.
    pub(super) fn open_shape(&self) -> RowShape {
        RowShape {
            open: Open::All,
            ..self.input.shape()
        }
    }

    /// What collects the texts of `open`, rows of `open_shape`, each with
    /// what hides it while shut.
    pub(super) fn open_runs(&self, open: &TranscriptRows) -> TextRuns {
        TextRuns::new(self.input.presentation.namespace.clone(), self.rich.clone()).with_hidden(open.hidden_by())
    }

    /// ⏎ / ⇧⏎: the next occurrence (or the previous), wrapping.
    pub(super) fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(find) = self.find.as_mut() {
            find.opening.clear();
            if matches!(find.whole, Whole::Unread(_)) {
                find.whole = Whole::Unasked;
                self.refind(cx);
            }
        }
        if self
            .find
            .as_mut()
            .is_some_and(|find| find.bar.step(forward).is_some())
        {
            self.reveal_found(cx);
            cx.notify();
        }
    }

    /// Bring the active hit into view: its rows, where they are not here;
    /// then open what hides it (the Pane opens each and syncs the rows, which
    /// asks again), scroll to its row and settle its occurrence once it
    /// paints (`settle_found`).
    pub(super) fn reveal_found(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        let Some((row, _)) = find.bar.active().map(|hit| find.units[hit.unit]) else {
            return;
        };
        if !self.covers(row) {
            return self.go(Goal::Hit(row), cx);
        }
        let Some((text, _)) = find.active() else {
            // It is counted there, and drawn nowhere: its row is what there is
            // to go to.
            if let Some(row) = self.row_holding(row) {
                self.navigate(Navigate::Reveal { row }, cx);
            }
            return;
        };
        let key = text.key.clone();
        let shut: Vec<DisclosureId> = text
            .reveals
            .iter()
            .filter(|id| self.tool_state(*id) != DisclosureState::Expanded)
            .cloned()
            .collect();
        if !shut.is_empty() {
            let find = self.find.as_mut().expect("the bar is open");
            let ask: Vec<_> = shut
                .into_iter()
                .filter(|id| !find.opening.contains(id))
                .collect();
            find.opening.extend(ask.iter().cloned());
            for id in ask {
                self.toggle_disclosure(id, cx);
            }
            return;
        }
        let Some(row) = self.texts.row_of(&key) else {
            return;
        };
        let find = self.find.as_mut().expect("the bar is open");
        find.opening.clear();
        find.bar.report().revealed.set(None);
        self.navigate(Navigate::Reveal { row }, cx);
        if let Some(find) = self.find.as_mut() {
            find.reveal = crate::find::REVEAL_FRAMES;
        }
    }

    /// The reader took the scroll: the settle that was due no longer is.
    pub(super) fn drop_pending_reveal(&mut self) {
        if let Some(find) = self.find.as_mut() {
            find.reveal = 0;
        }
    }

    /// Each render while a reveal is due: once the active occurrence has
    /// painted, scroll it a third of the way down the view if it lies
    /// outside it.
    pub(super) fn settle_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let found = painted(&mut find.reveal, find.bar.report(), window);
        if let Some(found) = found {
            self.settle_hit(found, cx);
        }
    }

    /// Scroll an occurrence that painted at `found` to the reading line, if
    /// it lies outside the view.
    pub(super) fn settle_hit(&mut self, found: gpui::Bounds<gpui::Pixels>, cx: &mut Context<Self>) {
        let viewport = self.scroll.list_state().viewport_bounds();
        if found.top() < viewport.top() || found.bottom() > viewport.bottom() {
            self.navigate(Navigate::Settle { at: found.top() }, cx);
        }
    }

    /// What the runs mark: the query, and the occurrence the bar is on.
    pub(super) fn find_marks(&self) -> Option<FindMarks> {
        let Some(find) = self.find.as_ref() else {
            return self.cited.as_ref().map(|cited| cited.marks.clone());
        };
        Some(FindMarks {
            query: find.bar.query().clone(),
            active: find.active().map(|(text, nth)| (text.key.clone(), nth)),
            report: find.bar.report().clone(),
        })
    }

    /// The bar over the transcript (`Find::bar`).
    pub(super) fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pressed = cx.listener(|_, _, _, cx| cx.emit(TranscriptEvent::FindPressed));
        Some(self.find.as_ref()?.bar.bar_pressed(pressed, cx).into_any_element())
    }

    /// What the bar reads and where its hit is — what the tests read.
    #[cfg(any(test, feature = "test-support"))]
    pub fn find_state(&self) -> Option<FindState> {
        let find = self.find.as_ref()?;
        Some(FindState {
            count: find.bar.count(),
            row: find.active().and_then(|(text, _)| self.texts.row_of(&text.key)),
            painted: find.bar.report().revealed.get(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::older::tests::{looks, show};
    use crate::transcript::tests::{finish, linking_view, say};
    use ferrite_core::activity::Look;
    use ferrite_core::thread_log::page::Place;
    use ferrite_core::transcript::{Block, Input, Transcript};
    use ferrite_core::{SessionEvent, ToolResult};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    /// What its Server tells of `needle` in `rows`.
    fn told(rows: &[Block], needle: &Needle) -> Occurrences {
        let counted = rows.iter().map(|row| (row.id, needle.count(row))).filter(|(_, count)| *count > 0);
        Occurrences { read: Place::at(0), rows: counted.collect() }
    }

    fn asked(view: &gpui::Entity<TranscriptView>, cx: &mut gpui::VisualTestContext) -> Rc<RefCell<Vec<FindQuestion>>> {
        let asked = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let asked = asked.clone();
            cx.subscribe(view, move |_, event, _| {
                if let TranscriptEvent::Find(question) = event {
                    asked.borrow_mut().push(question.clone());
                }
            })
            .detach();
        });
        asked
    }

    fn look_for(view: &gpui::Entity<TranscriptView>, text: &str, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_find(window, cx);
                view.type_find(text, cx);
            });
        });
        cx.run_until_parked();
    }

    fn count(view: &gpui::Entity<TranscriptView>, cx: &mut gpui::VisualTestContext) -> String {
        view.read_with(cx, |view, _| view.find_state().and_then(|find| find.count)).unwrap_or_default().to_string()
    }

    /// 40 turns; the word is said in four of them, twice in the first.
    fn harbours() -> Vec<Block> {
        let mut transcript = Transcript::default();
        for turn in 0..40 {
            transcript.apply(Input::Prompt(format!("Step {turn}")));
            say(&mut transcript, match turn {
                1 => "The harbour, and the harbour gate.",
                12 | 25 | 38 => "A harbour.",
                _ => "Done.",
            });
            finish(&mut transcript);
        }
        transcript.blocks().to_vec()
    }

    /// The bar counts the whole history once its Server has, and a hit keeps
    /// its number whichever pages are here. Stepping to one that is not here
    /// goes to its row, and marks it once its page comes.
    #[gpui::test]
    fn hits_keep_their_numbers_as_pages_come_and_go(cx: &mut gpui::TestAppContext) {
        let blocks = harbours();
        let pages: Vec<Arc<[Block]>> = blocks.chunks(20).map(Into::into).collect();
        let last = pages.len();
        let (view, cx) = linking_view("whole-find", cx);
        let (asked, looks) = (asked(&view, cx), looks(&view, cx));
        show(&view, &pages, last - 2..last, cx);
        cx.run_until_parked();
        look_for(&view, "harbour", cx);
        assert_eq!(count(&view, cx), "1 of 1\u{2026}", "those here, until all are counted");
        let question = asked.take().pop().expect("it asks");
        assert_eq!(question.needle, Needle { text: "harbour".into(), match_case: false });
        let whole = told(&blocks, &question.needle);
        let rows: Vec<_> = whole.rows.iter().map(|(row, _)| *row).collect();
        view.update(cx, |view, cx| view.found(&question, Some(whole), cx));
        cx.run_until_parked();
        assert_eq!(count(&view, cx), "5 of 5");

        for (to, row, shown) in [(4, rows[2], 2..5), (3, rows[1], 1..4), (2, rows[0], 0..3)] {
            looks.take();
            view.update(cx, |view, cx| view.find_step(false, cx));
            cx.run_until_parked();
            assert_eq!(count(&view, cx), format!("{to} of 5"));
            assert_eq!(looks.take(), [Look::To(row)], "hit {to}");
            show(&view, &pages, shown, cx);
            cx.run_until_parked();
            for _ in 0..4 {
                view.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
            assert_eq!(count(&view, cx), format!("{to} of 5"), "its page came");
            let (painted, area) = view.read_with(cx, |view, _| {
                (view.find_state().and_then(|find| find.painted), view.scroll.bounds())
            });
            assert!(painted.is_some_and(|hit| hit.intersects(&area)), "hit {to} at {painted:?} in {area:?}");
        }
        assert_eq!(asked.take(), [], "counted once");
        show(&view, &pages, 0..last, cx);
        cx.run_until_parked();
        assert_eq!(count(&view, cx), "2 of 5", "with all of them here");
    }

    /// A search the bar no longer asks for tells it nothing of what it looks
    /// for now, though the bar was shut and opened again since.
    #[gpui::test]
    fn an_answer_to_an_earlier_question_is_dropped(cx: &mut gpui::TestAppContext) {
        let blocks = harbours();
        let pages: Vec<Arc<[Block]>> = blocks.chunks(20).map(Into::into).collect();
        let last = pages.len();
        let (view, cx) = linking_view("stale-find", cx);
        let (asked, looks) = (asked(&view, cx), looks(&view, cx));
        show(&view, &pages, last - 2..last, cx);
        cx.run_until_parked();
        look_for(&view, "harbour", cx);
        let first = asked.take().pop().expect("it asks");
        view.update(cx, |view, cx| view.close_find(cx));
        look_for(&view, "Step 3", cx);
        let here = count(&view, cx);
        let second = asked.take().pop().expect("it asks again");
        looks.take();
        view.update(cx, |view, cx| view.found(&first, Some(told(&blocks, &first.needle)), cx));
        cx.run_until_parked();
        assert_eq!(count(&view, cx), here, "nothing is known of it yet");
        assert_eq!(looks.take(), [], "the view stays");
        view.update(cx, |view, cx| view.found(&second, Some(told(&blocks, &second.needle)), cx));
        cx.run_until_parked();
        assert!(count(&view, cx).ends_with("of 11"), "{}", count(&view, cx));
        assert_eq!(asked.take(), [], "each was asked for once");
    }

    /// What is said after the search is counted once it was drawn here, whether
    /// it still is, and what was not says that there may be more.
    #[gpui::test]
    fn what_was_said_since_the_search_stays_counted(cx: &mut gpui::TestAppContext) {
        let mut blocks = harbours();
        for (line, block) in (1..).zip(&mut blocks) {
            block.id = BlockId::first(Place::at(line));
        }
        let pages: Vec<Arc<[Block]>> = blocks.chunks(20).map(Into::into).collect();
        let last = pages.len();
        let (view, cx) = linking_view("since-find", cx);
        let asked = asked(&view, cx);
        show(&view, &pages[..last - 2], last - 4..last - 2, cx);
        cx.run_until_parked();
        look_for(&view, "harbour", cx);
        let question = asked.take().pop().expect("it asks");
        let known = pages[..last - 2].concat();
        let read = known.last().expect("rows").id.line();
        let said = Occurrences { read, ..told(&known, &question.needle) };
        let before: usize = said.rows.iter().map(|(_, count)| count).sum();
        let after = told(&pages[last - 2..].concat(), &question.needle);
        assert_eq!(after.rows.len(), 1, "the premise");
        view.update(cx, |view, cx| view.found(&question, Some(said), cx));
        cx.run_until_parked();
        let total = |cx: &mut gpui::VisualTestContext| count(&view, cx).split(" of ").nth(1).map(str::to_owned);
        assert_eq!(total(cx), Some(before.to_string()));
        // More is said while the reader looks elsewhere.
        show(&view, &pages, last - 4..last - 2, cx);
        cx.run_until_parked();
        assert_eq!(total(cx), Some(format!("{before}+")));
        for shown in [last - 3..last, 0..2, last - 3..last - 1, last - 2..last] {
            show(&view, &pages, shown.clone(), cx);
            cx.run_until_parked();
            assert_eq!(total(cx), Some((before + 1).to_string()), "at {shown:?}");
        }
        assert_eq!(asked.take(), []);
    }

    /// A Server that could not search leaves the hits here, and says that they
    /// are no more than those. A step asks again.
    #[gpui::test]
    fn a_search_that_failed_is_asked_for_again_by_a_step(cx: &mut gpui::TestAppContext) {
        let pages: Vec<Arc<[Block]>> = harbours().chunks(20).map(Into::into).collect();
        let last = pages.len();
        let (view, cx) = linking_view("failed-find", cx);
        let asked = asked(&view, cx);
        show(&view, &pages, last - 2..last, cx);
        cx.run_until_parked();
        look_for(&view, "harbour", cx);
        let question = asked.take().pop().expect("it asks");
        view.update(cx, |view, cx| view.found(&question, None, cx));
        cx.run_until_parked();
        assert_eq!(count(&view, cx), "1 of 1 here");
        view.update(cx, |view, cx| view.find_step(true, cx));
        cx.run_until_parked();
        assert_eq!(asked.take().len(), 1);
    }

    /// What a Server counts of a row it draws none of is what the bar counts of
    /// the row drawn, for every kind of row.
    #[gpui::test]
    fn a_server_counts_the_hits_the_bar_would(cx: &mut gpui::TestAppContext) {
        let mut transcript = Transcript::default();
        let event = |transcript: &mut Transcript, event| {
            transcript.apply(Input::Event(event));
        };
        let call = |transcript: &mut Transcript, id: &str, name: &str, input: serde_json::Value| {
            event(transcript, SessionEvent::ToolStarted { id: id.into(), name: name.into(), input });
        };
        let done = |transcript: &mut Transcript, id: &str, output: &str, is_error: bool| {
            let (id, output, result) = (id.into(), output.into(), ToolResult::Opaque);
            event(transcript, SessionEvent::ToolCompleted { id, output, is_error, result });
        };
        transcript.apply(Input::Prompt("> a quoted needle\n\nFind the needle, *needle* and `needle`".into()));
        event(&mut transcript, SessionEvent::ThinkingDelta { text: "A needle to think of.".into() });
        call(&mut transcript, "ls", "Bash", serde_json::json!({ "command": "grep needle hay && echo needle" }));
        done(&mut transcript, "ls", "one needle\nmore needle needle\n", false);
        call(&mut transcript, "no", "Bash", serde_json::json!({ "command": "cat needle.txt" }));
        done(&mut transcript, "no", "needle.txt: no such file", true);
        call(&mut transcript, "read", "Read", serde_json::json!({ "file_path": "src/needle.rs" }));
        done(&mut transcript, "read", "fn needle() {}", false);
        call(&mut transcript, "edit", "Edit", serde_json::json!({ "file_path": "src/needle.rs" }));
        let hunks = vec![ferrite_core::Hunk {
            old_start: 1,
            old_lines: 2,
            new_start: 1,
            new_lines: 2,
            lines: vec![" the needle stays".into(), "-old needle".into(), "+new needle, needle".into()],
            section: None,
        }];
        let edits = vec![ferrite_core::FileEdit { path: "src/needle.rs".into(), hunks }];
        event(&mut transcript, SessionEvent::FileChanges { id: "edit".into(), edits });
        done(&mut transcript, "edit", "ok", false);
        say(
            &mut transcript,
            "# A needle\n\nThe **needle** and [needle](https://x.test/needle).\n\n- one needle\n- two\n\n```rust\nlet needle = 1; // needle\n```\n\n| needle | b |\n|---|---|\n| 1 | needle |\n\n",
        );
        transcript.apply(Input::Notice("A notice of a needle".into()));
        finish(&mut transcript);
        let page: Arc<[Block]> = transcript.blocks().into();
        let (view, cx) = linking_view("counted-find", cx);
        show(&view, std::slice::from_ref(&page), 0..1, cx);
        cx.run_until_parked();
        look_for(&view, "needle", cx);
        let needle = Needle { text: "needle".into(), match_case: false };
        view.read_with(cx, |view, _| {
            let find = view.find.as_ref().expect("the bar");
            for said in &find.drawn {
                let rows = page.iter().filter(|row| said.row.contains(&row.id));
                let server: usize = rows.clone().map(|row| needle.count(row)).sum();
                let words: Vec<_> = said.texts.iter().map(|text| &text.rendered).collect();
                let bodies: Vec<_> = rows.map(|row| &row.body).collect();
                assert_eq!(server, said.count(), "drawn {words:?} of {bodies:?}");
            }
            let drawn: usize = find.drawn.iter().map(Said::count).sum();
            assert_eq!(told(&page, &needle).rows.iter().map(|(_, count)| count).sum::<usize>(), drawn);
            assert!(drawn > 20, "{drawn} of them");
        });
    }
}

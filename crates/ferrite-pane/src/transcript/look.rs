//! Where the reader looks in a history of which only the rows around there are
//! drawn: what stands past them, telling the Pane where that is, and going to
//! a place whose rows are not here.

use ferrite_core::activity::Look;
use ferrite_core::thread_log::page::Place;
use ferrite_core::transcript::BlockId;
use gpui::Context;

use super::landing::Landing;
use super::{Navigate, TranscriptEvent, TranscriptView};

/// What stands past an end of the rows, where the history goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum More {
    /// Rows on their way.
    Coming,
    /// Rows that could not be read.
    Unread,
}

/// Where the reader goes, once the rows there are here.
pub(super) enum Goal {
    /// The first row there is.
    Start,
    /// The live end, which it follows from there.
    End { eased: bool },
    /// A message a search found.
    Message(Landing),
    /// The passage of a row a quote was cited from.
    Passage { row: BlockId, quote: String },
    /// The row of the hit the find bar is on.
    Hit(BlockId),
}

impl Goal {
    fn look(&self) -> Look {
        match self {
            Self::Start => Look::To(BlockId::first(Place::at(0))),
            Self::End { .. } => Look::End,
            Self::Message(landing) => Look::To(BlockId::first(landing.message.start)),
            Self::Passage { row, .. } | Self::Hit(row) => Look::To(*row),
        }
    }
}

impl TranscriptView {
    /// Go to `goal`: at once where its rows are here, else when they come. The
    /// rows stay as they are until then.
    pub(super) fn go(&mut self, goal: Goal, cx: &mut Context<Self>) {
        if self.is_here(&goal) {
            return self.arrive_at(goal, cx);
        }
        let look = goal.look();
        self.goal = Some(goal);
        self.look_at(look, cx);
    }

    /// Arrive where the reader was to go, if its rows are here.
    pub(super) fn arrive(&mut self, cx: &mut Context<Self>) {
        if let Some(goal) = self.goal.take() {
            match self.is_here(&goal) {
                true => self.arrive_at(goal, cx),
                false => self.goal = Some(goal),
            }
        }
    }

    fn is_here(&self, goal: &Goal) -> bool {
        let presentation = &self.input.presentation;
        match goal.look() {
            Look::End => presentation.below.is_none(),
            _ if matches!(goal, Goal::Start) => presentation.above.is_none(),
            Look::To(row) => self.covers(row),
            Look::Rows(_) => unreachable!("no goal is rows in view"),
        }
    }

    /// Whether `row` would be among the rows here if there is such a row.
    pub(super) fn covers(&self, row: BlockId) -> bool {
        let presentation = &self.input.presentation;
        let mut rows = self.rows.blocks().map(|block| block.id);
        let (oldest, newest) = (rows.next(), rows.next_back());
        let newest = newest.or(oldest);
        (presentation.above.is_none() || oldest.is_some_and(|oldest| oldest <= row))
            && (presentation.below.is_none() || newest.is_some_and(|newest| row <= newest))
    }

    fn arrive_at(&mut self, goal: Goal, cx: &mut Context<Self>) {
        match goal {
            Goal::Start => self.navigate(Navigate::Top, cx),
            Goal::End { eased } => self.navigate(Navigate::Tail { eased }, cx),
            Goal::Message(landing) => self.land(landing, cx),
            Goal::Passage { row, quote } => self.show_cited(row, &quote, cx),
            Goal::Hit(_) => self.reveal_found(cx),
        }
    }

    /// Say where the reader looks, as the rows were last laid out, if that is
    /// another place than was said last. Nowhere, while they go to one.
    pub(super) fn say_look(&mut self, cx: &mut Context<Self>) {
        let look = self.scroll.look(&self.rows).filter(|look| self.goal.is_none() && self.looked.as_ref() != Some(look));
        if let Some(look) = look {
            self.look_at(look, cx);
        }
    }

    pub(super) fn look_at(&mut self, look: Look, cx: &mut Context<Self>) {
        self.looked = Some(look.clone());
        cx.emit(TranscriptEvent::Look(look));
    }

    /// The reader goes nowhere any more.
    pub(super) fn drop_goal(&mut self) {
        if self.goal.take().is_some() {
            self.looked = None;
        }
    }
}

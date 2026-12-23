//! A Thread as a window reads it: an Activity that lives on, and above each
//! Subject it shows, the older pages scrolled back to. It holds no log. It
//! says what it lacks (`ask`), the log's side answers (`LogPages::answer`), and
//! it takes the answer (`take`), in this process or over a link.
//!
//! What it shows is what a reload of the log would, if its caller
//!
//! - has it `hear` all its Thread hears, once and in order, each by the place
//!   `Thread::take` answered;
//! - gives it an answer in its turn among those: after the lines heard before
//!   it was made, and before any that came later;
//! - tells it where the window looks (`look`).
//!
//! It checks the second. An answer belongs to one question, and only the
//! latest one's is taken, whole or not at all; one out of its turn is dropped
//! and asked for again. So a late, early or lost answer costs a round trip
//! and never a row.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::RangeInclusive;

use super::{
    Activity, ActivityInput, ActivityLimits, ActivityUpdate, ActivityView, AgentKey, Subject,
    SubjectView, ToolTiming,
};
use crate::thread_log::page::{
    Answer, Held, Kept, Lacked, Older, Opening, Page, Place, Question, Span,
};
use crate::transcript::{Block, BlockId, Input, Update};
use crate::SessionEvent;

pub struct Reader {
    activity: Activity,
    shown: BTreeMap<Subject, Shown>,
    /// How many Blocks a newest page may hold before it is asked to start
    /// later.
    most: usize,
    /// How many questions it asked.
    asks: u64,
    /// The one whose answer is on its way.
    asked: Option<u64>,
    /// It may lack something that no question under way says.
    due: bool,
}

/// What a window shows of one Subject beside its newest page, which the
/// Activity lives on from.
#[derive(Default)]
struct Shown {
    /// The last line its newest page was read from; `None` until one that
    /// goes on from all its history comes.
    read: Option<Place>,
    /// The first line it was shown from.
    from: Option<Place>,
    /// The pages before it, newest first.
    older: Vec<Past>,
    /// The first and the last row the window shows of it.
    looks: Option<RangeInclusive<BlockId>>,
}

/// A page before the newest.
struct Past {
    span: Span,
    rows: Vec<BlockId>,
    /// `None` while the window looks elsewhere.
    drawn: Option<Drawn>,
}

struct Drawn {
    blocks: Vec<Block>,
    timings: HashMap<String, ToolTiming>,
}

impl Reader {
    /// The Thread as its log leaves it, showing Main's newest page.
    pub fn open(opening: Opening) -> Self {
        let span = opening.newest.span;
        let main = Shown {
            read: Some(span.read),
            from: Some(span.start),
            ..Shown::default()
        };
        Self {
            activity: Activity::open(opening),
            shown: [(Subject::Main, main)].into(),
            most: ActivityLimits::default().blocks_per_subject,
            asks: 0,
            asked: None,
            due: false,
        }
    }

    /// Who is in the Thread and how each Subject stands. Of a Subject that is
    /// shown, its newest page's rows are its Transcript's; `rows` has all.
    pub fn view(&self) -> ActivityView<'_> {
        self.activity.view()
    }

    /// Hear `input`, the line at `place` when the log keeps it. The update
    /// names rows of `rows`: those `evicted` are gone, but for the ones that
    /// are `dirty` too, which are there to draw.
    pub fn hear(&mut self, place: Option<Place>, input: ActivityInput) -> ActivityUpdate {
        self.due |= place.is_some();
        if let ActivityInput::Main {
            input: Input::Event(SessionEvent::ConversationReset { .. }),
            ..
        } = &input
        {
            return self.start_over(place, input);
        }
        let mut update = self.activity.hear(place, input);
        for (from, to) in update.redirects.clone() {
            self.join(&from, &to, &mut update);
        }
        for subject in &update.changed {
            let landed = self.activity.landed(subject);
            let Some(shown) = self.shown.get(subject) else {
                continue;
            };
            let dirty: Vec<_> = landed.into_iter().filter(|row| shown.has(*row)).collect();
            if !dirty.is_empty() {
                let blocks = Update {
                    dirty,
                    ..Update::default()
                };
                update.blocks.push((subject.clone(), blocks));
            }
        }
        update
    }

    /// One conversation ends and another begins: nothing of the first shows.
    fn start_over(&mut self, place: Option<Place>, input: ActivityInput) -> ActivityUpdate {
        let shown = self.shown.keys().cloned();
        let had: Vec<_> = shown
            .map(|subject| (self.names(&subject), subject))
            .collect();
        let mut update = self.activity.hear(place, input);
        self.shown.retain(|subject, _| *subject == Subject::Main);
        for shown in self.shown.values_mut() {
            shown.older.clear();
            shown.from = Some(Place::at(0));
            shown.looks = None;
        }
        self.void();
        for (evicted, subject) in had {
            let blocks = Update {
                evicted,
                ..Update::default()
            };
            update.blocks.insert(0, (subject, blocks));
        }
        update
    }

    /// Two names are one Subject. What was shown of either shows of it, once
    /// the pages that hold both come.
    fn join(&mut self, from: &AgentKey, to: &AgentKey, update: &mut ActivityUpdate) {
        let [from, to] = [from, to].map(|key| Subject::Subagent(key.clone()));
        let was = [&from, &to].map(|name| self.shown.remove(name));
        if was.iter().all(Option::is_none) {
            return;
        }
        self.void();
        let mut shown = Shown::default();
        for (was, name) in was.into_iter().zip([&from, &to]) {
            let Some(was) = was else { continue };
            let evicted = was.older.iter().flat_map(|page| &page.rows);
            let blocks = Update {
                evicted: evicted.copied().collect(),
                ..Update::default()
            };
            update.blocks.insert(0, (name.clone(), blocks));
            shown.from = shown.from.into_iter().chain(was.from).min();
            shown.looks = was.looks.or(shown.looks);
        }
        self.shown.insert(to, shown);
    }

    /// Show `subject`, from its newest page once that comes.
    pub fn show(&mut self, subject: &Subject) {
        let subject = self.now(subject);
        self.shown.entry(subject).or_default();
        self.due = true;
    }

    /// Let go of every row of `subject`, a Subagent.
    pub fn hide(&mut self, subject: &Subject) {
        let subject = self.now(subject);
        if subject != Subject::Main && self.shown.remove(&subject).is_some() {
            self.activity.hide(&subject);
            self.void();
        }
    }

    /// The window shows `rows` of `subject`, the first of them to the last.
    /// The rows a page above them and a page below stay or come (`ask`), and
    /// those further off go, but for the newest page.
    pub fn look(&mut self, subject: &Subject, rows: RangeInclusive<BlockId>) {
        let subject = self.now(subject);
        let Some(shown) = self.shown.get_mut(&subject) else {
            return;
        };
        shown.looks = Some(rows);
        self.let_go(&subject);
        self.due |= self.lacks(&subject);
    }

    /// Whether the first row it shows of `subject` is the first there is.
    pub fn starts_the_log(&self, subject: &Subject) -> bool {
        let shown = self.shown.get(&self.now(subject));
        shown.is_some_and(|shown| shown.read.is_some() && shown.from == Some(Place::at(0)))
    }

    /// What it lacks, for the log's side to answer. `None` while an answer is
    /// on its way, and when there is nothing to ask. Worth calling whenever
    /// it heard, was told where to look, or took an answer.
    pub fn ask(&mut self) -> Option<Question> {
        if self.asked.is_some() || !std::mem::take(&mut self.due) {
            return None;
        }
        self.asks += 1;
        self.asked = Some(self.asks);
        Some(Question {
            number: self.asks,
            held: self.held(),
        })
    }

    /// The answer on its way will not come: its link went, or the log could
    /// not be read.
    pub fn unanswered(&mut self) {
        self.void();
    }

    /// Whatever answer is on its way is to what it no longer holds.
    fn void(&mut self) {
        self.asked = None;
        self.due = true;
    }

    fn held(&self) -> Vec<Held> {
        let held = self.shown.iter().map(|(subject, shown)| {
            let newest = shown.read.zip(self.activity.starts_at(subject));
            let view = self.activity.view().subject(subject);
            // Where a call is still being written no page has its row, so the
            // one it is on stays.
            let long = view.is_some_and(|view| {
                let transcript = view.transcript();
                transcript.blocks().len() > self.most && transcript.drafts().is_empty()
            });
            let near = self.near(subject, shown);
            let older = shown.older.iter().zip(1..).map(|(page, at)| Kept {
                span: page.span,
                again: page.drawn.is_none() && near.contains(&at),
            });
            Held {
                subject: subject.clone(),
                newest: newest.map(|(read, start)| Span {
                    start,
                    end: None,
                    read,
                }),
                long,
                older: older.collect(),
                from: shown.from,
                more: self.wants_more(subject, shown),
            }
        });
        held.collect()
    }

    /// The pages whose rows it is to have, counted back from the newest:
    /// those that show, and on either side as many as it takes to have a row.
    fn near(&self, subject: &Subject, shown: &Shown) -> RangeInclusive<usize> {
        let newest = self.activity.starts_at(subject);
        let page_of = |row: BlockId| match newest {
            Some(start) if start <= row.line() => 0,
            _ => {
                let mut older = shown.older.iter();
                let at = older.position(|page| page.span.start <= row.line());
                at.map_or(shown.older.len(), |at| at + 1)
            }
        };
        let looks = shown.looks.as_ref();
        let (first, last) = looks.map_or((0, 0), |rows| {
            (page_of(*rows.start()), page_of(*rows.end()))
        });
        let has_rows = |page: &usize| !shown.older[page - 1].rows.is_empty();
        let above = (first + 1..=shown.older.len()).find(has_rows);
        let below = (1..last).rev().find(has_rows);
        below.unwrap_or(0)..=above.unwrap_or(shown.older.len() + 1)
    }

    /// Whether a page before all it has is among those.
    fn wants_more(&self, subject: &Subject, shown: &Shown) -> bool {
        let more = *self.near(subject, shown).end() > shown.older.len();
        shown.read.is_some() && shown.from != Some(Place::at(0)) && more
    }

    /// Whether it lacks what is sure to come: rows of `subject` near where
    /// the window looks.
    fn lacks(&self, subject: &Subject) -> bool {
        let Some(shown) = self.shown.get(subject) else {
            return false;
        };
        let near = self.near(subject, shown);
        let mut older = shown.older.iter().zip(1..);
        self.wants_more(subject, shown)
            || shown.read.is_some()
                && older.any(|(page, at)| page.drawn.is_none() && near.contains(&at))
    }

    fn let_go(&mut self, subject: &Subject) {
        let near = self.near(subject, &self.shown[subject]);
        let shown = self.shown.get_mut(subject).expect("just read");
        for (page, at) in shown.older.iter_mut().zip(1..) {
            if !near.contains(&at) {
                page.drawn = None;
            }
        }
    }

    /// Take the answer to what it asked last, and say which rows changed, as
    /// `hear` does. `None` when nothing was taken.
    pub fn take(&mut self, answer: Answer) -> Option<ActivityUpdate> {
        if self.asked != Some(answer.number) {
            return None;
        }
        self.asked = None;
        let read = answer.read;
        let early = self.activity.said < read.offset();
        let late = |lacked: &Lacked| {
            lacked.newest.is_some() && self.activity.heard(&lacked.subject) > Some(read)
        };
        if early || answer.lacked.iter().any(late) {
            self.due = true;
            return None;
        }
        let mut update = ActivityUpdate::default();
        for lacked in answer.lacked {
            let subject = lacked.subject.clone();
            let blocks = self.fill(lacked, read);
            self.due |= self.lacks(&subject);
            update.changed.push(subject.clone());
            update.blocks.push((subject, blocks));
        }
        Some(update)
    }

    /// Have what of `lacked` it did not. Nothing changed the pages it had
    /// since it asked, or that question is not its latest (`void`).
    fn fill(&mut self, lacked: Lacked, read: Place) -> Update {
        let subject = lacked.subject;
        let had = self.names(&subject);
        let mut dirty = Vec::new();
        let newest = lacked.newest.map(|page| {
            let shown = self.activity.show(page);
            debug_assert!(!shown.rejected, "read after the last line it heard");
            dirty.extend(self.activity.here(&subject).iter().map(|row| row.id));
        });
        let shown = self.shown.get_mut(&subject).expect("as when it asked");
        if newest.is_some() {
            shown.read = Some(read);
        }
        let mut pages = std::mem::take(&mut shown.older);
        shown
            .older
            .extend(lacked.older.into_iter().map(|older| match older {
                Older::Held(span) => {
                    let at = pages.iter().position(|page| page.span == span);
                    pages.swap_remove(at.expect("as when it asked"))
                }
                Older::Read(page) => {
                    let page = Past::from(page);
                    dirty.extend(&page.rows);
                    page
                }
            }));
        let oldest = shown.older.last().map(|page| page.span.start);
        shown.from = oldest.or(self.activity.starts_at(&subject));
        self.let_go(&subject);
        let has: BTreeSet<_> = self.names(&subject).into_iter().collect();
        let evicted = had.into_iter().filter(|row| !has.contains(row));
        Update {
            evicted: evicted.collect(),
            dirty,
            ..Update::default()
        }
    }

    /// Every row of `subject`, oldest first, by name. `None` for one that was
    /// let go of: it has its place among the rest, and comes back when the
    /// window looks there.
    pub fn rows(&self, subject: &Subject) -> Vec<(BlockId, Option<&Block>)> {
        let subject = self.now(subject);
        let Some(shown) = self.shown.get(&subject) else {
            return Vec::new();
        };
        // One that a line may still land on is the Activity's own, wherever
        // it stands, so that it is drawn as it is now.
        let live = self.activity.unseen(&subject).iter();
        let live: BTreeMap<_, _> = live.map(|row| (row.id, row)).collect();
        let live = &live;
        let older = shown.older.iter().rev().flat_map(|page| {
            let drawn = page.drawn.as_ref();
            let rows = page.rows.iter().enumerate();
            rows.map(move |(at, row)| {
                let block = drawn.map(|drawn| &drawn.blocks[at]);
                (*row, block.map(|block| *live.get(row).unwrap_or(&block)))
            })
        });
        let here = self.activity.here(&subject).iter();
        older.chain(here.map(|row| (row.id, Some(row)))).collect()
    }

    fn names(&self, subject: &Subject) -> Vec<BlockId> {
        self.rows(subject).into_iter().map(|(row, _)| row).collect()
    }

    /// How long `call` of `subject` took, or since when it runs.
    pub fn timing(&self, subject: &Subject, call: &str) -> Option<ToolTiming> {
        let subject = self.now(subject);
        let lives = self.activity.view().subject(&subject)?;
        let older = || {
            let older = self.shown.get(&subject)?.older.iter();
            let mut drawn = older.filter_map(|page| page.drawn.as_ref());
            drawn.find_map(|drawn| drawn.timings.get(call))
        };
        lives.timings().get(call).or_else(older).copied()
    }

    /// The Subjects it shows.
    pub fn shown(&self) -> BTreeSet<&Subject> {
        self.shown.keys().collect()
    }

    fn now(&self, subject: &Subject) -> Subject {
        self.activity.view().canonical_subject(subject)
    }
}

impl Shown {
    fn has(&self, row: BlockId) -> bool {
        let mut older = self.older.iter();
        older.any(|page| page.rows.binary_search(&row).is_ok())
    }
}

impl From<Page> for Past {
    fn from(page: Page) -> Self {
        let span = page.span;
        let (blocks, timings) = page.rows();
        Self {
            span,
            rows: blocks.iter().map(|row| row.id).collect(),
            drawn: Some(Drawn { blocks, timings }),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Reader {
    /// Let a newest page hold `most` Blocks before it is asked to start later.
    pub fn grow_to(&mut self, most: usize) {
        self.most = most;
    }

    /// Where each page of `subject` starts that it has rows of or let go of,
    /// newest first.
    pub fn starts(&self, subject: &Subject) -> Vec<Place> {
        let shown = self.shown.get(subject);
        let older = shown.into_iter().flat_map(|shown| &shown.older);
        let newest = self.activity.starts_at(subject).into_iter();
        newest.chain(older.map(|page| page.span.start)).collect()
    }

    /// Whether `block`, a row of `subject`, is a call still being written, of
    /// which no line says anything.
    pub fn is_draft(&self, subject: &Subject, block: &Block) -> bool {
        let drafts = |view: SubjectView| {
            let call = block.body.call();
            call.is_some_and(|call| view.transcript().drafts().contains(call))
        };
        self.view().subject(subject).is_some_and(drafts)
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }
}

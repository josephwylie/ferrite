//! A Thread as a window reads it: an Activity that lives on, and above each
//! Subject it shows, the older pages scrolled back to. It holds no log. It
//! says what it lacks (`ask`), the log's side answers (`LogPages::answer`), and
//! it takes the answer (`take`), in this process or over a link.
//!
//! What it shows is what a reload of the log would, if its caller has it
//! `hear` all its Thread hears after it opened, once and in order, and tells
//! it where the window looks (`look`).
//!
//! An answer may come at any time. Each says the last line of the log it was
//! read to. One read to before the last line heard has the lines heard since
//! told again on top of it (`since`); one read to after it waits until that
//! line is heard (`early`). Only the answer to its latest question is taken,
//! and no two questions of one process are alike, so one that is lost, comes
//! twice, or is to another Reader's question costs a round trip at most and
//! never a row.
//!
//! It asks only where it may lack something: rows near where the window
//! looks, a shorter newest page once that grows long, or what a line changed
//! that is not on the pages here (`Activity::reaches_back`). Of a Subagent
//! nobody reads that is what its rows say, and none of them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{
    Activity, ActivityInput, ActivityLimits, ActivityRuntime, ActivityUpdate, ActivityView,
    AgentKey, Live, Subject, SubjectView, ToolTiming,
};
use crate::thread_log::heard::{lines, Heard};
use crate::thread_log::page::{
    Answer, Held, Kept, Lacked, Line, Older, Opening, Page, Place, Question, Rows, Span,
};
use crate::transcript::{Block, BlockId, Input, Update};
use crate::SessionEvent;

/// How many questions this process asked.
static ASKED: AtomicU64 = AtomicU64::new(0);

pub struct Reader {
    activity: Activity,
    shown: BTreeMap<Subject, Shown>,
    /// How much a newest page may hold before it is asked to start later.
    most: Extent,
    /// The question whose answer is on its way.
    asked: Option<Asked>,
    /// It may lack something that no question under way says.
    due: bool,
}

struct Asked {
    number: u64,
    /// The lines heard since, each with the Subjects it is of.
    since: Vec<(Vec<Subject>, Line)>,
    /// The answer, read to a line not heard yet.
    early: Option<Answer>,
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
    /// How much its newest page had when it was last answered.
    grown: Extent,
}

/// How much of a Subject a page holds.
#[derive(Clone, Copy, Default)]
struct Extent {
    blocks: usize,
    bytes: usize,
}

impl Extent {
    /// Whether this is over `most` in either: where `grown`, the least there
    /// could be of it, was too, by a quarter of `most` more than that.
    fn is_over(self, most: Self, grown: Self) -> bool {
        let over = |held: usize, most: usize, grown: usize| match grown > most {
            true => held > grown.saturating_add(most / 4),
            false => held > most,
        };
        over(self.blocks, most.blocks, grown.blocks) || over(self.bytes, most.bytes, grown.bytes)
    }
}

/// A page before the newest.
struct Past {
    span: Span,
    rows: Vec<BlockId>,
    /// `None` while the window looks elsewhere.
    drawn: Option<Drawn>,
}

/// What a window draws of a Subject: the end of its transcript.
pub struct Last<'a> {
    pub rows: Vec<&'a Block>,
    /// Whether the first of them is the first there is.
    pub starts: bool,
}

struct Drawn {
    blocks: Vec<Block>,
    timings: HashMap<String, ToolTiming>,
}

impl Reader {
    /// A Thread that nothing happened in since its log ended at `end`.
    pub fn starting(end: Place) -> Self {
        let mut activity = Activity::unheard();
        // Within the last line: where the next will stand is for that to name.
        activity.said = end.offset().saturating_sub(2);
        Self::showing(activity, Place::at(0), end)
    }

    /// The Thread as `opening` has it, showing Main's newest page.
    pub fn open(opening: Opening) -> Self {
        let Span { start, read, .. } = opening.newest.span;
        Self::showing(Activity::open(opening), start, read)
    }

    fn showing(activity: Activity, start: Place, read: Place) -> Self {
        let main = Shown {
            read: Some(read),
            from: Some(start),
            ..Shown::default()
        };
        let limits = ActivityLimits::default();
        Self {
            activity,
            shown: [(Subject::Main, main)].into(),
            most: Extent {
                blocks: limits.blocks_per_subject,
                bytes: limits.content_bytes_per_subject,
            },
            asked: None,
            due: false,
        }
    }

    /// Who is in the Thread and how each Subject stands. Of a Subject that is
    /// shown, its newest page's rows are its Transcript's; `rows` has all.
    pub fn view(&self) -> ActivityView<'_> {
        self.activity.view()
    }

    /// `Activity::runtime`.
    pub fn runtime(&self) -> ActivityRuntime {
        self.activity.runtime()
    }

    /// What the Thread is beside its log, which ends at `end`: for an
    /// `Opening` of it as it is now.
    pub fn live(&self, end: Place) -> Live {
        Live::of(&self.activity, end)
    }

    /// `Activity::set_watching`.
    pub fn set_watching(&mut self, watching: crate::pull_request::Watching) -> bool {
        self.activity.set_watching(watching)
    }

    /// `Activity::set_delegating`.
    pub fn set_delegating(&mut self, delegating: crate::delegate::Delegating) -> bool {
        self.activity.set_delegating(delegating)
    }

    /// Hear what the Thread did. The update names rows of `rows`: those
    /// `evicted` are gone, but for the ones that are `dirty` too, which are
    /// there to draw. A line it has already changes nothing.
    pub fn hear(&mut self, heard: Heard) -> ActivityUpdate {
        let place = heard.place();
        if place.is_some_and(|place| place.offset() <= self.activity.said) {
            return ActivityUpdate::default();
        }
        if let Some(subject) = self.reached_back(heard.input()) {
            self.activity.set_stale(&subject);
            self.due = true;
        }
        let input = heard.input().clone();
        let mut update = self.hear_by(&input, |activity| activity.hear(heard));
        self.heard(place, &input, &mut update);
        update
    }

    /// Hear `input` as it happens, in the process that logs it. The log ends
    /// at `end`, and `log` has it say what came of this (`Activity::happen`).
    pub fn happen(
        &mut self,
        input: ActivityInput,
        end: Place,
        log: impl FnOnce(ActivityInput, &ActivityUpdate) -> Heard,
    ) -> (Heard, ActivityUpdate) {
        if let Some(subject) = self.reached_back(&input) {
            self.activity.set_stale(&subject);
            self.due = true;
        }
        let mut heard = None;
        let mut update = self.hear_by(&input, |activity| {
            let (told, update) = activity.happen(input.clone(), end, log);
            heard = Some(told);
            update
        });
        let heard = heard.expect("it was logged");
        self.heard(heard.place(), &input, &mut update);
        (heard, update)
    }

    fn hear_by(
        &mut self,
        input: &ActivityInput,
        hear: impl FnOnce(&mut Activity) -> ActivityUpdate,
    ) -> ActivityUpdate {
        let resets = matches!(
            input,
            ActivityInput::Main {
                input: Input::Event(SessionEvent::ConversationReset { .. }),
                ..
            }
        );
        match resets {
            true => self.start_over(hear),
            false => self.hear_on(hear),
        }
    }

    /// `input`, at `place`, came to `update`.
    fn heard(&mut self, place: Option<Place>, input: &ActivityInput, update: &mut ActivityUpdate) {
        self.note(place, input, update);
        let grew = update.changed.iter().any(|subject| {
            let shown = self.shown.get(subject);
            shown.is_some_and(|shown| self.is_long(subject, shown))
        });
        self.due |= grew;
        if let Some(late) = self.early() {
            follow(update, late);
        }
    }

    /// The Subject whose rows, here or gone, may say otherwise than `input`
    /// leaves them.
    fn reached_back(&self, input: &ActivityInput) -> Option<Subject> {
        let input = match input {
            ActivityInput::Main { input, .. } | ActivityInput::Replay(input) => input.clone(),
            ActivityInput::Observe { event, .. } => {
                Input::Event(SessionEvent::Activity(event.clone()))
            }
            _ => return None,
        };
        let effect = self.activity.effect(input)?;
        self.activity.reaches_back(&effect).then_some(effect.subject)
    }

    /// Keep the lines of `input` for an answer read to before them.
    fn note(&mut self, place: Option<Place>, input: &ActivityInput, update: &ActivityUpdate) {
        let Some((asked, place)) = self.asked.as_mut().zip(place) else {
            return;
        };
        if update.rejected {
            return;
        }
        let lines = lines(input, update).into_iter();
        asked
            .since
            .extend(lines.map(|record| (update.changed.clone(), Line { place, record })));
    }

    fn hear_on(&mut self, hear: impl FnOnce(&mut Activity) -> ActivityUpdate) -> ActivityUpdate {
        let mut update = hear(&mut self.activity);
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

    /// Have the colours that code got since last asked.
    pub fn colour(&mut self) -> ActivityUpdate {
        self.hear_on(|activity| activity.hear(Heard::unlogged(ActivityInput::DrainHighlights)))
    }

    /// One conversation ends and another begins: nothing of the first shows.
    fn start_over(&mut self, hear: impl FnOnce(&mut Activity) -> ActivityUpdate) -> ActivityUpdate {
        let shown = self.shown.keys().cloned();
        let had: Vec<_> = shown
            .map(|subject| (self.names(&subject), subject))
            .collect();
        let mut update = hear(&mut self.activity);
        self.shown.retain(|subject, _| *subject == Subject::Main);
        for shown in self.shown.values_mut() {
            shown.older.clear();
            shown.from = Some(Place::at(0));
            shown.looks = None;
            shown.grown = Extent::default();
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
            if self.activity.is_stale(&to) {
                self.void();
            }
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

    /// Show `subject`, from its newest page once that comes. The update that
    /// comes with it has every row. One it shows already is not asked for again.
    pub fn show(&mut self, subject: &Subject) {
        let subject = self.now(subject);
        if self.activity.is_stale(&subject) {
            // What is on its way may be of one nobody reads.
            self.void();
        }
        if !self.shown.contains_key(&subject) {
            self.shown.insert(subject, Shown::default());
            self.due = true;
        }
    }

    /// Let go of every row of `subject`, a Subagent.
    pub fn hide(&mut self, subject: &Subject) {
        let subject = self.now(subject);
        if subject != Subject::Main && self.shown.remove(&subject).is_some() {
            self.activity.hide(&subject);
            if self.due || self.asked.is_some() {
                self.activity.set_stale(&subject);
            }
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

    /// The window draws the last `most` rows of each Subject (`last`): have as
    /// many as the log does.
    pub fn look_at_last(&mut self, most: usize) {
        let shown = self.shown.iter().filter(|(_, shown)| shown.read.is_some());
        let looks: Vec<_> = shown
            .filter_map(|(subject, _)| {
                let here = self.activity.here(subject);
                let rows = self.last(subject, most).rows;
                let start = || self.activity.starts_at(subject).map(BlockId::first);
                let first = rows.first().map(|row| row.id).or_else(start)?;
                let last = rows.last().map_or(first, |row| row.id);
                Some((subject.clone(), (here.len() < most).then_some(first..=last)))
            })
            .collect();
        for (subject, looks) in looks {
            let shown = self.shown.get_mut(&subject).expect("it shows");
            if shown.looks == looks {
                continue;
            }
            shown.looks = looks;
            self.let_go(&subject);
            self.due |= self.lacks(&subject);
        }
    }

    /// The last rows of `subject`, at most `most`, with none between them
    /// missing.
    pub fn last(&self, subject: &Subject, most: usize) -> Last<'_> {
        let subject = self.now(subject);
        let here = self.activity.here(&subject);
        let older = || self.shown.get(&subject).into_iter().flat_map(|shown| &shown.older);
        let live = self.activity.unseen(&subject);
        let mut rows: Vec<_> = here.iter().rev().take(most).collect();
        for page in older() {
            let drawn = match &page.drawn {
                Some(drawn) => drawn.blocks.as_slice(),
                None if page.rows.is_empty() => &[],
                None => break,
            };
            let last = drawn.iter().rev().take(most - rows.len());
            rows.extend(last.map(|row| live.iter().find(|live| live.id == row.id).unwrap_or(row)));
        }
        rows.reverse();
        let all = here.len() + older().map(|page| page.rows.len()).sum::<usize>();
        let starts = self.starts_the_log(&subject) && rows.len() == all;
        Last { rows, starts }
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
        let number = ASKED.fetch_add(1, Ordering::Relaxed);
        self.asked = Some(Asked {
            number,
            since: Vec::new(),
            early: None,
        });
        Some(Question {
            number,
            held: self.held(),
        })
    }

    /// A line of Main's it heard says nothing after all: its row goes as the
    /// page that had it is read again.
    pub fn take_back(&mut self) {
        let main = self.shown.get_mut(&Subject::Main).expect("it always shows");
        main.read = None;
        self.void();
    }

    /// Whether it lacks something: it is to be asked, or was.
    pub fn is_lacking(&self) -> bool {
        self.due || self.asked.is_some()
    }

    /// The answer on its way will not come: its link went, or the log could
    /// not be read. It asks again: a caller whose log cannot be read waits
    /// before it does.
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
            let near = self.near(subject, shown);
            let older = shown.older.iter().zip(1..).map(|(page, at)| Kept {
                span: page.span,
                rows: match page.drawn {
                    Some(_) => Rows::Here,
                    None if near.contains(&at) => Rows::Wanted,
                    None => Rows::Named,
                },
            });
            Held {
                subject: subject.clone(),
                newest: newest.map(|(read, start)| Span {
                    start,
                    end: None,
                    read,
                }),
                long: self.is_long(subject, shown),
                older: older.collect(),
                from: shown.from,
                more: self.wants_more(subject, shown),
                unread: false,
            }
        });
        let stale = self.activity.stale();
        let unread = stale.filter(|subject| !self.shown.contains_key(subject));
        let unread = unread.map(|subject| Held {
            subject,
            newest: None,
            long: false,
            older: Vec::new(),
            from: None,
            more: false,
            unread: true,
        });
        held.chain(unread).collect()
    }

    /// Whether its newest page is to start later, where it can. Where a call is
    /// still being written no page has its row, so the one it is on stays.
    fn is_long(&self, subject: &Subject, shown: &Shown) -> bool {
        let view = self.activity.view().subject(subject);
        let transcript = view.filter(|_| shown.read.is_some()).map(SubjectView::transcript);
        transcript.is_some_and(|transcript| transcript.drafts().is_empty())
            && self.holds(subject).is_over(self.most, shown.grown)
    }

    /// How much the newest page of `subject` holds.
    fn holds(&self, subject: &Subject) -> Extent {
        Extent {
            blocks: self.activity.here(subject).len(),
            bytes: self.activity.weighs(subject),
        }
    }

    /// The pages whose rows it is to have, counted back from the newest:
    /// those that show, and on either side as many as it takes to have a row.
    /// The newest alone while no window looks.
    fn near(&self, subject: &Subject, shown: &Shown) -> RangeInclusive<usize> {
        let Some(looks) = &shown.looks else {
            return 0..=0;
        };
        let newest = self.activity.starts_at(subject);
        let page_of = |row: BlockId| match newest {
            Some(start) if start <= row.line() => 0,
            _ => {
                let mut older = shown.older.iter();
                let at = older.position(|page| page.span.start <= row.line());
                at.map_or(shown.older.len(), |at| at + 1)
            }
        };
        let (first, last) = (page_of(*looks.start()), page_of(*looks.end()));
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
    /// `hear` does. `None` when nothing did: it answers another question, or
    /// it was read to a line still to be heard, and `hear` says what it
    /// changed.
    pub fn take(&mut self, answer: Answer) -> Option<ActivityUpdate> {
        let asked = self.asked.as_mut();
        let asked = asked.filter(|asked| asked.number == answer.number)?;
        asked.early = Some(answer);
        self.early()
    }

    /// Take the answer that waits, once all it was read to is heard.
    fn early(&mut self) -> Option<ActivityUpdate> {
        let said = self.activity.said;
        let ready = |asked: &mut Asked| {
            let early = asked.early.as_ref();
            early.is_some_and(|answer| answer.read.offset() <= said)
        };
        let Asked { since, early, .. } = self.asked.take_if(ready)?;
        let Answer { read, lacked, .. } = early?;
        let mut update = ActivityUpdate::default();
        for lacked in lacked {
            let subject = lacked.subject.clone();
            let since = since.iter().filter(|(of, line)| line.place > read && of.contains(&subject));
            let since: Vec<Line> = since.map(|(_, line)| line.clone()).collect();
            // It holds what it asked for, or it would have asked anew
            // (`void`); an answer that says otherwise is of a broken log.
            let Some(blocks) = self.fill(lacked, read, since) else {
                self.due = true;
                continue;
            };
            self.due |= self.lacks(&subject);
            update.changed.push(subject.clone());
            update.blocks.push((subject, blocks));
        }
        let grown: Vec<_> = self.shown.keys().map(|subject| self.holds(subject)).collect();
        for (shown, grown) in self.shown.values_mut().zip(grown) {
            shown.grown = grown;
        }
        Some(update)
    }

    /// Have what of `lacked` it did not. `since`: the lines of its Subject
    /// heard after it was read. `None` when it names a page not held.
    fn fill(&mut self, lacked: Lacked, read: Place, since: Vec<Line>) -> Option<Update> {
        let subject = lacked.subject;
        if !self.shown.contains_key(&subject) {
            self.due |= self.activity.refresh(lacked.newest?, since)?;
            return Some(Update::default());
        }
        let had = self.names(&subject);
        let mut dirty = Vec::new();
        let shown = self.shown.get_mut(&subject)?;
        let holds = |older: &Older| match older {
            Older::Held(span) => shown.older.iter().any(|page| page.span == *span),
            _ => true,
        };
        if !lacked.older.iter().all(holds) {
            return None;
        }
        let mut held = std::mem::take(&mut shown.older).into_iter();
        for older in lacked.older {
            shown.older.push(match older {
                // Both are newest first.
                Older::Held(span) => held.find(|page| page.span == span)?,
                Older::Named(span, rows) => Past {
                    span,
                    rows,
                    drawn: None,
                },
                Older::Read(page) => {
                    let page = Past::from(page);
                    dirty.extend(&page.rows);
                    page
                }
            });
        }
        if let Some(page) = lacked.newest {
            shown.read = Some(read);
            self.due |= self.activity.show(page, since)?;
            dirty.extend(self.activity.here(&subject).iter().map(|row| row.id));
        }
        let oldest = self.shown[&subject].older.last().map(|page| page.span.start);
        let from = oldest.or(self.activity.starts_at(&subject));
        self.shown.get_mut(&subject)?.from = from;
        self.let_go(&subject);
        let has: BTreeSet<_> = self.names(&subject).into_iter().collect();
        let evicted = had.into_iter().filter(|row| !has.contains(row));
        Some(Update {
            evicted: evicted.collect(),
            dirty,
            ..Update::default()
        })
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

    /// The rows of `subject` that `names` spans, where it has every one of
    /// them. `None` is no answer: only the log can say what stands there.
    pub fn rows_of(&self, subject: &Subject, names: &RangeInclusive<BlockId>) -> Option<Vec<&Block>> {
        let rows = self.rows(subject);
        let from = rows.partition_point(|(row, _)| row < names.start());
        // What stands before the first it knows of it cannot tell.
        let known = from > 0 || rows.first().is_some_and(|(row, _)| row == names.start());
        let spanned = rows[from..].iter().take_while(|(row, _)| row <= names.end());
        known.then(|| spanned.map(|(_, row)| *row).collect())?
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

/// Have `update` say what `next` changed after it.
fn follow(update: &mut ActivityUpdate, next: ActivityUpdate) {
    for (subject, blocks) in &next.blocks {
        let gone: BTreeSet<_> = blocks.evicted.iter().collect();
        let before = update.blocks.iter_mut().filter(|(of, _)| of == subject);
        before.for_each(|(_, before)| before.dirty.retain(|row| !gone.contains(row)));
    }
    update.changed.extend(next.changed);
    update.blocks.extend(next.blocks);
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
        self.most.blocks = most;
        self.due = true;
    }

    /// Let one hold `most` bytes before it is.
    pub fn weigh_to(&mut self, most: usize) {
        self.most.bytes = most;
        self.due = true;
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

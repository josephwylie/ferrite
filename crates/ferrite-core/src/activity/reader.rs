//! A Thread as a window reads it: an Activity that lives on from each shown
//! Subject's newest page, and the older pages around where the window looks.
//! It holds no log. It says what it lacks (`ask`), the log's side answers
//! (`LogPages::answer`), and it takes the answer (`take`), in this process or
//! over a link.
//!
//! The older pages of a Subject are one stretch of its history with no hole in
//! it. It ends where the newest page starts, or, once the window went far back
//! or jumped there, before that. A few hundred rows on either side of the
//! window are held, and those further off are let go of, so what a Reader
//! holds is bounded however long the Thread is and wherever its window looks.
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
//! It asks only where it may lack something: rows around where the window
//! looks, the page it jumps to, a shorter newest page once that grows long, or what a line changed
//! that is not on the pages here (`Activity::reaches_back`). Of a Subagent
//! nobody reads that is what its rows say, and none of them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::{Range, RangeInclusive};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::{
    Activity, ActivityInput, ActivityLimits, ActivityRuntime, ActivityUpdate, ActivityView,
    AgentKey, Live, Subject, SubjectView, ToolTiming,
};
use crate::thread_log::heard::{lines, Heard};
use crate::thread_log::page::{
    Answer, Held, Lacked, Line, Older, Opening, Page, Place, Question, Reach, Span,
};
use crate::transcript::{Block, BlockId, Body, Input, Update};
use crate::SessionEvent;

/// How many questions this process asked.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// How many rows a window has drawn above those it shows, and below them:
/// what a turn of the wheel uncovers before the next are drawn.
pub const DRAWN: usize = 100;
/// How much those may say. Rows as long as a book are drawn one at a time.
const DRAWN_BYTES: usize = 1024 * 1024;
/// How much of the log a turn that ended may be to be drawn whole or not at
/// all. Its work folds away under its prompt, and that takes all of it: one
/// drawn in part would shut and open as the window goes by.
const WHOLE: u64 = 2 * 1024 * 1024;
/// How many times `DRAWN` there is to be before more is asked for, and how
/// many before a page is let go of. What lies between is why a window that
/// turns back asks for nothing.
const ASKS: usize = 2;
const KEEPS: usize = 4;

pub struct Reader {
    activity: Activity,
    shown: BTreeMap<Subject, Shown>,
    /// `DRAWN`; none where no window draws what this reads.
    draws: usize,
    /// `WHOLE`.
    whole: u64,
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
    /// The pages held before it, newest first, each ending where the one
    /// before it here starts.
    older: Vec<Past>,
    /// The first and the last row the window shows of it; `None` while it
    /// stays at the last there is, whatever comes.
    looks: Option<RangeInclusive<BlockId>>,
    /// The row it goes to, once the page that has it comes. What it shows
    /// until then stays.
    lands: Option<BlockId>,
    /// How much its newest page had when it was last answered.
    grown: Extent,
}

/// Where a window is to look in a Subject's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    /// At its last rows, and at those that come after them.
    End,
    /// At these: the first that shows to the last. Where they are not here, as
    /// in a window opened anew that draws them still, it goes to the first.
    Rows(RangeInclusive<BlockId>),
    /// At this one, wherever it is, once it is here, unless the window looks
    /// elsewhere before that. A row that is no more stands for the next there
    /// is.
    To(BlockId),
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
    /// Its rows, some at a time, as they are drawn.
    rows: Vec<Arc<[Block]>>,
    timings: HashMap<String, ToolTiming>,
}

/// Rows of one page that are drawn together or not at all (`in_parts`).
struct Part<'a> {
    /// Its page, counted back from the newest, which is 0.
    page: usize,
    rows: &'a [Block],
}

/// The parts of a Subject that lie around where its window looks.
struct Around {
    parts: Range<usize>,
    /// Whether there are as many rows above and below as there are to be.
    enough: (bool, bool),
}

/// What a window draws of a Subject: rows with none between them missing.
#[derive(Default)]
pub struct Drawn<'a> {
    /// Those of older pages. One is the same `Arc` for as long as its rows
    /// are.
    pub older: Vec<&'a Arc<[Block]>>,
    /// Those of its newest page, cut where `DRAWN` of them end.
    pub newest: Vec<&'a [Block]>,
    /// Whether the first of them is the first there is.
    pub starts: bool,
    /// Whether the last of them is the last there is.
    pub ends: bool,
}

impl<'a> Drawn<'a> {
    pub fn rows(&self) -> impl DoubleEndedIterator<Item = &'a Block> + use<'a, '_> {
        let older = self.older.iter().flat_map(|rows| rows.iter());
        older.chain(self.newest.iter().flat_map(|rows| rows.iter()))
    }
}

impl Reader {
    /// A Thread that nothing happened in since its log ended at `end`.
    pub fn starting(end: Place) -> Self {
        let mut activity = Activity::unheard();
        // Within the last line: where the next will stand is for that to name.
        activity.said = end.offset().saturating_sub(2);
        Self::showing(activity, end)
    }

    /// The Thread as `opening` has it, showing Main's newest page.
    pub fn open(opening: Opening) -> Self {
        let read = opening.newest.span.read;
        Self::showing(Activity::open(opening), read)
    }

    /// The same for a window that draws `rows` on either side of those it
    /// shows (`DRAWN`).
    pub fn drawing(mut self, rows: usize) -> Self {
        self.draws = rows;
        self.due |= self.lacks(&Subject::Main);
        self
    }

    fn showing(activity: Activity, read: Place) -> Self {
        let main = Shown {
            read: Some(read),
            ..Shown::default()
        };
        let limits = ActivityLimits::default();
        Self {
            activity,
            shown: [(Subject::Main, main)].into(),
            draws: 0,
            whole: WHOLE,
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
        let went = update.blocks.iter().filter(|(_, blocks)| !blocks.evicted.is_empty());
        let ended = update.changed.iter().filter(|subject| {
            let last = self.activity.here(subject).last();
            last.is_some_and(|row| matches!(row.body, Body::TurnEnd(_)))
        });
        let mut moved = went.map(|(subject, _)| subject).chain(ended);
        self.due |= grew || moved.any(|subject| self.lacks(subject));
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
            let Some(shown) = self.shown.get_mut(subject) else {
                continue;
            };
            let unseen = self.activity.unseen(subject).iter();
            let landed = unseen.filter(|row| landed.contains(&row.id));
            let dirty: Vec<_> = landed.filter(|row| shown.put(row)).map(|row| row.id).collect();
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
            *shown = Shown { read: shown.read, ..Shown::default() };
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
            let evicted = was.older.iter().flat_map(Past::blocks);
            let blocks = Update {
                evicted: evicted.map(|row| row.id).collect(),
                ..Update::default()
            };
            update.blocks.insert(0, (name.clone(), blocks));
            shown.looks = was.looks.or(shown.looks);
            shown.lands = was.lands.or(shown.lands);
        }
        shown.lands = shown.lands.or(shown.looks.as_ref().map(|looks| *looks.start()));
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

    /// The window looks elsewhere in `subject` now. Answers whether `drawn`
    /// has other rows for it.
    pub fn look(&mut self, subject: &Subject, look: Look) -> bool {
        let subject = self.now(subject);
        if !self.shown.contains_key(&subject) {
            return false;
        }
        let before = self.outline(&subject);
        let lands = match &look {
            Look::End => None,
            Look::Rows(rows) => Some(*rows.start()).filter(|row| !self.covers(&subject, *row)),
            Look::To(row) => Some(*row),
        };
        let scrolls = matches!(look, Look::Rows(_)) && lands.is_some();
        let shown = self.shown.get_mut(&subject).expect("just seen");
        match look {
            Look::End => shown.looks = None,
            Look::Rows(rows) => shown.looks = Some(rows),
            Look::To(_) => {}
        }
        let went = std::mem::replace(&mut shown.lands, lands);
        self.land(&subject);
        if self.shown[&subject].lands != went {
            match scrolls && went.is_some() {
                // Each step over rows not here yet names another. The answer
                // on its way comes first, or none would until they end.
                true => self.due = true,
                // It is to another jump, or to none.
                false => self.void(),
            }
        }
        self.let_go(&subject);
        self.due |= self.lacks(&subject);
        self.outline(&subject) != before
    }

    /// Look at the row it was to go to, once that is here.
    fn land(&mut self, subject: &Subject) {
        let lands = self.shown[subject].lands;
        if let Some(row) = lands.filter(|row| self.covers(subject, *row)) {
            let shown = self.shown.get_mut(subject).expect("just read");
            (shown.looks, shown.lands) = (Some(row..=row), None);
        }
    }

    /// Go on looking where `before` did, a Reader of the same Thread that this
    /// one replaces.
    pub(crate) fn look_as(&mut self, before: &Self) {
        for (subject, was) in &before.shown {
            let Some(shown) = self.shown.get_mut(subject) else { continue };
            shown.looks.clone_from(&was.looks);
            shown.lands = was.lands.or(was.looks.as_ref().map(|looks| *looks.start()));
            self.land(subject);
            self.due |= self.lacks(subject);
        }
    }

    /// Whether the page `row` is on, or would be, is here.
    fn covers(&self, subject: &Subject, row: BlockId) -> bool {
        let shown = &self.shown[subject];
        let newest = self.activity.starts_at(subject).filter(|_| shown.read.is_some());
        newest.is_some_and(|start| start <= row.line()) || shown.older.iter().any(|page| page.span.has(row.line()))
    }

    /// The rows around where the window looks in `subject`. `None` while none
    /// of those are here: what it drew last stands until they come.
    pub fn drawn(&self, subject: &Subject) -> Option<Drawn<'_>> {
        let subject = self.now(subject);
        let shown = self.shown.get(&subject)?;
        let parts = self.parts(&subject, shown);
        let is_here = |looks: &RangeInclusive<BlockId>| self.covers(&subject, *looks.start());
        let waits = parts.is_empty() || !shown.looks.as_ref().is_none_or(is_here);
        if waits && shown.lands.is_some() {
            return None;
        }
        let around = self.around(&subject, &parts, shown, 1);
        let drawn = &parts[around.parts.clone()];
        let older = shown.older.iter().rev().flat_map(|page| &page.rows);
        let away = parts.iter().take(around.parts.start).filter(|part| part.page > 0).count();
        let older = older.skip(away).take(drawn.iter().filter(|part| part.page > 0).count());
        Some(Drawn {
            older: older.collect(),
            newest: drawn.iter().filter(|part| part.page == 0).map(|part| part.rows).collect(),
            starts: around.parts.start == 0 && self.starts_the_log(&subject),
            ends: around.parts.end == parts.len() && self.has_end(&subject, shown),
        })
    }

    /// What tells one `drawn` from another while nothing is heard.
    fn outline(&self, subject: &Subject) -> Option<(Option<BlockId>, Option<BlockId>, bool, bool)> {
        let drawn = self.drawn(subject)?;
        let mut rows = drawn.rows();
        let first = rows.next().map(|row| row.id);
        let last = rows.next_back().map(|row| row.id).or(first);
        Some((first, last, drawn.starts, drawn.ends))
    }

    /// The parts of `subject` here with nothing missing between them, around
    /// where the window looks, oldest first.
    fn parts<'a>(&'a self, subject: &Subject, shown: &'a Shown) -> Vec<Part<'a>> {
        let has_end = self.has_end(subject, shown);
        let mut parts = Vec::new();
        if !(has_end && self.is_apart(subject, shown)) {
            for (page, past) in shown.older.iter().enumerate().rev() {
                parts.extend(past.rows.iter().map(|rows| Part { page: page + 1, rows }));
            }
        }
        if has_end {
            let here = in_parts(self.activity.here(subject), self.draws);
            parts.extend(here.into_iter().map(|rows| Part { page: 0, rows }));
        }
        parts
    }

    /// Whether the older pages here end before the newest starts.
    fn is_apart(&self, subject: &Subject, shown: &Shown) -> bool {
        let end = shown.older.first().map(|page| page.span.end);
        end.is_some_and(|end| end != self.activity.starts_at(subject))
    }

    /// Whether the rows around where the window looks go on to the last there
    /// is.
    fn has_end(&self, subject: &Subject, shown: &Shown) -> bool {
        let Some(start) = self.activity.starts_at(subject) else {
            return false;
        };
        let on_newest = shown.looks.as_ref().is_none_or(|looks| start <= looks.end().line());
        on_newest || !shown.older.is_empty() && !self.is_apart(subject, shown)
    }

    /// Which of `parts` have `times` as many rows of `subject` on either side
    /// of those the window shows as are drawn, and no turn cut short (`WHOLE`).
    fn around(&self, subject: &Subject, parts: &[Part], shown: &Shown, times: usize) -> Around {
        let reach = |parts: &mut dyn Iterator<Item = &Part>, rows: usize, bytes: usize| {
            let (mut taken, mut has) = (0, Extent::default());
            let enough = |has: Extent| has.blocks >= rows || has.bytes >= bytes;
            for part in parts {
                if enough(has) {
                    return (taken, true);
                }
                taken += 1;
                has.blocks += part.rows.len();
                has.bytes += part.rows.iter().map(Block::weighs).sum::<usize>();
            }
            (taken, enough(has))
        };
        let looks = match &shown.looks {
            None => {
                let (last, _) = reach(&mut parts.iter().rev(), self.draws, DRAWN_BYTES);
                parts.len() - last..parts.len()
            }
            Some(_) if parts.is_empty() => 0..0,
            Some(rows) => {
                let ends = |part: &Part| part.rows[part.rows.len() - 1].id;
                let first = parts.partition_point(|part| ends(part) < *rows.start()).min(parts.len() - 1);
                let end = parts.partition_point(|part| part.rows[0].id <= *rows.end());
                first..end.max(first + 1)
            }
        };
        // Turns that are folded away show in a line each. A window that sees
        // many rows at once goes on to as many more, or it would fill a few
        // lines at a time.
        let sees = match &shown.looks {
            None => self.draws,
            Some(_) => parts[looks.clone()].iter().map(|part| part.rows.len()).sum(),
        };
        let rows = sees.clamp(self.draws, 10 * self.draws) * times;
        let bytes = DRAWN_BYTES * times;
        let (above, enough_above) = reach(&mut parts[..looks.start].iter().rev(), rows, bytes);
        let (below, enough_below) = reach(&mut parts[looks.end..].iter(), rows, bytes);
        let (mut start, mut end) = (looks.start - above, looks.end + below);
        let mut enough = (enough_above, enough_below);
        let view = self.activity.view().subject(subject).filter(|_| self.draws > 0);
        let turn = |row: BlockId| view?.turn_of(row, self.whole);
        while let Some(from) = parts.get(start).and_then(|part| {
            let first = part.rows[0].id;
            turn(first).map(|turn| *turn.start()).filter(|from| *from < first)
        }) {
            let opens = parts[..start].iter().rposition(|part| part.rows[0].id <= from);
            start = opens.unwrap_or(0);
            if opens.is_none() {
                enough.0 = false;
                break;
            }
        }
        while let Some(until) = parts[..end].last().and_then(|part| {
            let last = part.rows[part.rows.len() - 1].id;
            turn(last).map(|turn| *turn.end()).filter(|until| *until > last)
        }) {
            let ends = parts[end..].iter().position(|part| part.rows[part.rows.len() - 1].id >= until);
            end = ends.map_or(parts.len(), |ends| end + ends + 1);
            if ends.is_none() {
                enough.1 = false;
                break;
            }
        }
        Around { parts: start..end, enough }
    }

    /// Whether the first row it has of `subject` around where the window looks
    /// is the first there is.
    pub fn starts_the_log(&self, subject: &Subject) -> bool {
        let subject = self.now(subject);
        let Some(shown) = self.shown.get(&subject).filter(|shown| shown.read.is_some()) else {
            return false;
        };
        let apart = self.has_end(&subject, shown) && self.is_apart(&subject, shown);
        let oldest = shown.older.last().filter(|_| !apart).map(|page| page.span.start);
        oldest.or(self.activity.starts_at(&subject)) == Some(Place::at(0))
    }

    /// What it lacks, for the log's side to answer. `None` while an answer is
    /// on its way, and when there is nothing to ask. Worth calling whenever
    /// it heard, was told where to look, or took an answer.
    pub fn ask(&mut self) -> Option<Question> {
        if self.asked.is_some() || !std::mem::take(&mut self.due) {
            return None;
        }
        for subject in self.shown.keys().cloned().collect::<Vec<_>>() {
            self.let_go(&subject);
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
            Held {
                subject: subject.clone(),
                newest: newest.map(|(read, start)| Span {
                    start,
                    end: None,
                    read,
                }),
                long: self.is_long(subject, shown),
                older: shown.older.iter().map(|page| page.span).collect(),
                reach: self.reaches(subject, shown),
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
            reach: Reach::default(),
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

    /// How far the older pages of `subject` are to go.
    fn reaches(&self, subject: &Subject, shown: &Shown) -> Reach {
        if let Some(row) = shown.lands {
            return Reach::To(row.line());
        }
        let parts = self.parts(subject, shown);
        let around = self.around(subject, &parts, shown, ASKS);
        let (above, below) = around.enough;
        let oldest = shown.older.last().map(|page| page.span.start);
        // Once the newest page starts later, what of it shows is on an older.
        let first = parts.get(around.parts.start).filter(|_| above).map(|part| part.rows[0].id.line());
        let has_end = self.has_end(subject, shown);
        Reach::Around {
            from: oldest.or(first).or(self.activity.starts_at(subject)).filter(|_| shown.read.is_some()),
            apart: self.is_apart(subject, shown),
            before: shown.read.is_some() && !above && !self.starts_the_log(subject),
            after: !below && !has_end,
        }
    }

    /// Whether it lacks what is sure to come: rows of `subject` around where
    /// the window looks, or those it goes to.
    fn lacks(&self, subject: &Subject) -> bool {
        let shown = self.shown.get(subject);
        shown.is_some_and(|shown| match self.reaches(subject, shown) {
            Reach::To(_) => true,
            Reach::Around { before, after, .. } => before || after,
        })
    }

    /// Let go of the older pages of `subject` far from where the window looks,
    /// at either end. While an answer is on its way they stay: it goes on from
    /// them.
    fn let_go(&mut self, subject: &Subject) {
        if self.asked.is_some() {
            return;
        }
        let shown = &self.shown[subject];
        let parts = self.parts(subject, shown);
        let Around { parts: near, enough } = self.around(subject, &parts, shown, KEEPS);
        let has_end = self.has_end(subject, shown);
        let kept = match (parts.get(near.clone()), has_end && self.is_apart(subject, shown)) {
            (_, true) => 0..0,
            (Some([first, .., last]), _) => {
                let newest = if enough.1 { last.page.saturating_sub(1) } else { 0 };
                newest..if enough.0 { first.page } else { shown.older.len() }
            }
            (Some([only]), _) => {
                let newest = if enough.1 { only.page.saturating_sub(1) } else { 0 };
                newest..if enough.0 { only.page } else { shown.older.len() }
            }
            _ => 0..shown.older.len(),
        };
        let shown = self.shown.get_mut(subject).expect("just read");
        shown.older.truncate(kept.end);
        shown.older.drain(..kept.start.min(kept.end));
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
            Older::Read(_) => true,
        };
        if !lacked.older.iter().all(holds) {
            return None;
        }
        let mut held = std::mem::take(&mut shown.older).into_iter();
        for older in lacked.older {
            shown.older.push(match older {
                // Both are newest first.
                Older::Held(span) => held.find(|page| page.span == span)?,
                Older::Read(page) => {
                    let page = Past::of(page, self.draws);
                    dirty.extend(page.blocks().map(|row| row.id));
                    page
                }
            });
        }
        if let Some(page) = lacked.newest {
            shown.read = Some(read);
            self.due |= self.activity.show(page, since)?;
            dirty.extend(self.activity.here(&subject).iter().map(|row| row.id));
        }
        // One that a line may still land on is the Activity's own, wherever it
        // stands.
        let shown = self.shown.get_mut(&subject)?;
        for row in self.activity.unseen(&subject) {
            if shown.put(row) {
                dirty.push(row.id);
            }
        }
        self.land(&subject);
        self.let_go(&subject);
        let has: BTreeSet<_> = self.names(&subject).into_iter().collect();
        let evicted = had.into_iter().filter(|row| !has.contains(row));
        Some(Update {
            evicted: evicted.collect(),
            dirty,
            ..Update::default()
        })
    }

    /// The rows it has of `subject` around where the window looks, none between
    /// them missing.
    pub fn rows(&self, subject: &Subject) -> Vec<&Block> {
        let subject = self.now(subject);
        let shown = self.shown.get(&subject);
        let parts = shown.map_or(Vec::new(), |shown| self.parts(&subject, shown));
        parts.iter().flat_map(|part| part.rows).collect()
    }

    /// The rows of `subject` that `names` spans, where it has every one of
    /// them. `None` is no answer: only the log can say what stands there.
    pub fn rows_of(&self, subject: &Subject, names: &RangeInclusive<BlockId>) -> Option<Vec<&Block>> {
        let subject = self.now(subject);
        let shown = self.shown.get(&subject)?;
        let covers = self.covers(&subject, *names.start()) && self.covers(&subject, *names.end());
        let start = self.activity.starts_at(&subject);
        let parted = self.is_apart(&subject, shown)
            && start.is_some_and(|start| names.start().line() < start && start <= names.end().line());
        if !covers || parted {
            return None;
        }
        let spanned = self.held_rows(&subject).filter(|row| names.contains(&row.id));
        Some(spanned.collect())
    }

    /// Every row here of `subject`, which it shows, oldest first.
    fn held_rows<'a>(&'a self, subject: &Subject) -> impl Iterator<Item = &'a Block> + use<'a> {
        let older = self.shown[subject].older.iter().rev().flat_map(Past::blocks);
        older.chain(self.activity.here(subject))
    }

    fn names(&self, subject: &Subject) -> Vec<BlockId> {
        self.held_rows(subject).map(|row| row.id).collect()
    }

    /// How long `call` of `subject` took, or since when it runs.
    pub fn timing(&self, subject: &Subject, call: &str) -> Option<ToolTiming> {
        let subject = self.now(subject);
        let lives = self.activity.view().subject(&subject)?;
        let older = || {
            let mut older = self.shown.get(&subject)?.older.iter();
            older.find_map(|page| page.timings.get(call))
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
    /// Have `row` as it is now, where it is on an older page here and is
    /// another than that has.
    fn put(&mut self, row: &Block) -> bool {
        let page = self.older.iter_mut().find(|page| page.span.has(row.id.line()));
        page.is_some_and(|page| page.put(row))
    }
}

/// `rows` in parts of no more than `most`, or in one where that is 0. A part
/// starts at the prompt that opens a turn, or in a turn too long for one, whose
/// rows it has alone.
fn in_parts(rows: &[Block], most: usize) -> Vec<&[Block]> {
    let opens = |row: &Block| matches!(row.body, Body::Prompt(_)) && !row.steer;
    let most = if most == 0 { usize::MAX } else { most };
    let mut parts = Vec::new();
    let (mut start, mut end) = (0, 0);
    for turn in rows.chunk_by(|_, next| !opens(next)) {
        let joins = opens(&rows[start]) && end - start + turn.len() <= most;
        if start < end && !joins {
            parts.push(&rows[start..end]);
            start = end;
        }
        end += turn.len();
        while end - start > most {
            parts.push(&rows[start..start + most]);
            start += most;
        }
    }
    if start < end {
        parts.push(&rows[start..end]);
    }
    parts
}

impl Past {
    /// `page`, drawn `most` rows at a time.
    fn of(page: Page, most: usize) -> Self {
        let span = page.span;
        let (blocks, timings) = page.rows();
        Self {
            span,
            rows: in_parts(&blocks, most).into_iter().map(Arc::from).collect(),
            timings,
        }
    }

    fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.rows.iter().flat_map(|rows| rows.iter())
    }

    fn put(&mut self, row: &Block) -> bool {
        for rows in &mut self.rows {
            if let Ok(at) = rows.binary_search_by_key(&row.id, |has| has.id) {
                let other = rows[at] != *row;
                if other {
                    let mut now = rows.to_vec();
                    now[at] = row.clone();
                    *rows = now.into();
                }
                return other;
            }
        }
        false
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Reader {
    /// Let a newest page hold `most` Blocks before it is asked to start later.
    pub fn grow_to(&mut self, most: usize) {
        self.most.blocks = most;
        self.due = true;
    }

    /// Draw `rows` on either side of those a window shows (`drawing`), and no
    /// turn of up to `whole` bytes in part.
    pub fn draw(&mut self, rows: usize, whole: u64) {
        (self.draws, self.whole) = (rows, whole);
        self.due |= self.shown.keys().any(|subject| self.lacks(subject));
    }

    /// Let one hold `most` bytes before it is.
    pub fn weigh_to(&mut self, most: usize) {
        self.most.bytes = most;
        self.due = true;
    }

    /// Where each page of `subject` that it has starts, newest first.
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

    /// Whether the window goes to a row of `subject` that is not here yet.
    pub fn is_landing(&self, subject: &Subject) -> bool {
        let shown = self.shown.get(&self.now(subject));
        shown.is_some_and(|shown| shown.lands.is_some())
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }
}

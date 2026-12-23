//! A Thread opened from its pages goes on living: whatever it hears, however
//! far behind, whatever becomes of the answers it is sent, and wherever its
//! window looks, it shows what a Thread that has all of its log shows, and
//! what a reload of that log would.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::rc::Rc;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, ActivityUpdate, Reader, Subject,
};
use ferrite_core::clock::{self, ThreadFixture};
use ferrite_core::thread_log::page::{Answer, Place, Question};
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::{Block, BlockId, Input, Status};
use ferrite_core::{Decision, DecisionDelivery, SessionEvent, ThreadId};

use super::check::{linked, roster, subjects, Report};
use super::tests::{read, WAYS};
use super::{Cuts, LogPages};
use crate::store::compat_tests::scratch;
use crate::store::{Store, ThreadWriter};

/// What happens to a Thread. One is opened where the first `Open` stands: the
/// lines before are its log then, and what comes after is heard live.
#[derive(Clone)]
pub(super) enum Step {
    /// A line of the log, or what it says when the Thread is open.
    Line(String),
    /// Something no line says as it is.
    Hear(Input),
    Open,
    /// A Session starts, or starts again.
    Connect,
    Disconnect,
    /// The Subject at this place asks the operator.
    Ask(usize, DecisionDelivery),
    /// The Decision that waits longest is allowed, denied or withdrawn.
    Answer(Option<bool>),
    /// It is told how long all that runs has run, as a window that attaches is.
    Running,
    /// What was logged so far reaches the disk.
    Flush,
    /// The operator shows the Subject at this place, or scrolls it up.
    Load(usize),
    /// The operator goes back down to its last row.
    Down(usize),
    /// The operator is done with that Subagent.
    Hide(usize),
    /// Compare all there is to see.
    Look,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Line(line) => write!(f, "{}", line.trim_end()),
            Self::Hear(input) => write!(f, "-- hear {input:?}"),
            Self::Open => write!(f, "-- open"),
            Self::Connect => write!(f, "-- connect"),
            Self::Disconnect => write!(f, "-- disconnect"),
            Self::Ask(at, delivery) => write!(f, "-- ask {at} {delivery:?}"),
            Self::Answer(allowed) => write!(f, "-- answer {allowed:?}"),
            Self::Running => write!(f, "-- running"),
            Self::Flush => write!(f, "-- flush"),
            Self::Load(at) => write!(f, "-- load {at}"),
            Self::Down(at) => write!(f, "-- down {at}"),
            Self::Hide(at) => write!(f, "-- hide {at}"),
            Self::Look => write!(f, "-- look"),
        }
    }
}

/// How often a Reader took an answer, and dropped one.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Answers {
    pub taken: usize,
    pub dropped: usize,
}

/// A Thread that showed the same all along.
pub(super) struct Lived {
    pub answers: Answers,
    /// What the rows of Main hold in the end.
    pub rows: Vec<String>,
    pub status: Status,
}

/// What becomes of what a Reader is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
    /// It comes in its turn, this many messages behind.
    InTurn(usize),
    /// As `InTurn`, but for the answers: they overtake what was sent before
    /// them, wait for what is sent after, come twice, or are lost.
    Astray(usize),
}

/// Those that lose no answer: each has to be taken.
pub(super) const IN_TURN: [Link; 3] = [Link::InTurn(0), Link::InTurn(3), Link::InTurn(17)];

pub(super) const LINKS: [Link; 5] = [
    Link::InTurn(0),
    Link::Astray(0),
    Link::InTurn(3),
    Link::Astray(6),
    Link::InTurn(17),
];

enum Sent {
    /// When it was said, which is what a clock reads as it is heard.
    Heard(Duration, Option<Place>, ActivityInput),
    Answered(Answer),
}

/// How many rows a window shows at once.
const VIEWPORT: usize = 3;

/// The rows a window drew of each Subject: it knows what its Reader's
/// updates tell it and no more.
type Window = BTreeMap<Subject, BTreeMap<BlockId, Option<Block>>>;

/// One Reader and its window, and the Store's side that answers it.
struct Paged {
    cuts: Cuts,
    most: usize,
    link: Link,
    clock: Rc<ThreadFixture>,
    history: LogPages,
    reader: Reader,
    window: Window,
    /// The first row the window looks at, of each Subject it scrolled.
    looks: BTreeMap<Subject, BlockId>,
    /// On its way, the oldest first.
    sent: VecDeque<Sent>,
    /// An answer that comes when more was sent.
    late: Option<Answer>,
    /// How many answers on their way are to a question it asked again since.
    stale: usize,
    asked: usize,
    answers: Answers,
    /// For each Subject that shows, how many rows were not here then. Whatever
    /// it hears later, no more than those may be missing.
    missing: BTreeMap<Subject, usize>,
}

impl Paged {
    fn open(
        store: &Store,
        id: ThreadId,
        writer: &ThreadWriter,
        clock: &Rc<ThreadFixture>,
        (cuts, most): (Cuts, usize),
        link: Link,
    ) -> Self {
        let mut history = store.log_pages_cut(id, writer, cuts).unwrap();
        let mut reader = Reader::open(linked(history.opening().unwrap()).unwrap());
        reader.grow_to(most);
        let mut paged = Self {
            cuts,
            most,
            link,
            clock: clock.clone(),
            history,
            reader,
            window: BTreeMap::new(),
            looks: BTreeMap::new(),
            sent: VecDeque::new(),
            late: None,
            stale: 0,
            asked: 0,
            answers: Answers::default(),
            missing: BTreeMap::new(),
        };
        paged.redraw(&Subject::Main);
        paged
    }

    fn way(&self) -> String {
        let (cuts, link) = (self.cuts, self.link);
        format!("{cuts:?}, {} Blocks at most, {link:?}", self.most)
    }

    /// Draw `subject` for the first time.
    fn redraw(&mut self, subject: &Subject) {
        let rows = self.reader.rows(subject).into_iter();
        let rows = rows.map(|(row, block)| (row, block.cloned()));
        self.window.insert(subject.clone(), rows.collect());
    }

    /// Its Thread heard `input`, whose line stands at `place`.
    fn hear(&mut self, place: Option<Place>, input: ActivityInput) -> Result<(), String> {
        let said = self.clock.elapsed();
        self.sent.push_back(Sent::Heard(said, place, input));
        self.ask();
        let (Link::InTurn(behind) | Link::Astray(behind)) = self.link;
        while self.sent.len() > behind {
            self.receive()?;
        }
        Ok(())
    }

    /// Ask what it lacks, if anything. The answer is made at once, and sent.
    fn ask(&mut self) -> bool {
        let Some(question) = self.reader.ask() else {
            return false;
        };
        let question: Question = linked(question).unwrap();
        let answer = linked(self.history.answer(&question).unwrap()).unwrap();
        self.asked += 1;
        let answers = self
            .sent
            .iter()
            .filter(|sent| matches!(sent, Sent::Answered(_)));
        self.stale = answers.count();
        let becomes = match self.link {
            Link::InTurn(_) => 4,
            Link::Astray(_) => self.asked % 5,
        };
        match becomes {
            0 => self.sent.push_front(Sent::Answered(answer)),
            1 => self.late = Some(answer),
            2 => {
                self.sent.push_back(Sent::Answered(answer.clone()));
                self.late = Some(answer);
            }
            3 => self.reader.unanswered(),
            _ => self.sent.push_back(Sent::Answered(answer)),
        }
        true
    }

    /// The first of what is on its way comes.
    fn receive(&mut self) -> Result<(), String> {
        let update = match self.sent.pop_front() {
            None => return Ok(()),
            Some(Sent::Heard(said, place, input)) => {
                let now = self.clock.elapsed();
                self.clock.turn_to(said);
                let update = self.reader.hear(place, input);
                self.clock.turn_to(now);
                self.sent.extend(self.late.take().map(Sent::Answered));
                update
            }
            Some(Sent::Answered(answer)) => match self.reader.take(answer) {
                Some(update) => {
                    self.answers.taken += 1;
                    update
                }
                None => {
                    self.answers.dropped += 1;
                    if self.stale == 0 && matches!(self.link, Link::InTurn(_)) {
                        return Err("it dropped an answer that came in its turn".into());
                    }
                    self.stale = self.stale.saturating_sub(1);
                    return Ok(());
                }
            },
        };
        self.draw(update)?;
        self.ask();
        Ok(())
    }

    /// Draw what `update` says changed.
    fn draw(&mut self, update: ActivityUpdate) -> Result<(), String> {
        for (from, _) in update.redirects {
            self.window.remove(&Subject::Subagent(from));
        }
        for (subject, blocks) in update.blocks {
            if !self.reader.shown().contains(&subject) {
                self.window.remove(&subject);
                continue;
            }
            let rows: BTreeMap<_, _> = self.reader.rows(&subject).into_iter().collect();
            let window = self.window.entry(subject).or_default();
            for row in &blocks.evicted {
                window.remove(row);
            }
            for row in blocks.dirty {
                match rows.get(&row) {
                    Some(block) => drop(window.insert(row, block.cloned())),
                    None if blocks.evicted.contains(&row) => {}
                    None => return Err("an update names a row that is not there".into()),
                }
            }
        }
        Ok(())
    }

    /// Have all it was sent, and all it asks for.
    fn settle(&mut self) -> Result<(), String> {
        for _ in 0..1000 {
            self.sent.extend(self.late.take().map(Sent::Answered));
            if !self.ask() && self.sent.is_empty() && self.late.is_none() {
                return Ok(());
            }
            self.receive()?;
        }
        Err("it asks for ever".into())
    }

    /// Look at the rows of `subject` from the one at `first` on.
    fn look(&mut self, subject: &Subject, first: usize) {
        let rows = self.reader.rows(subject);
        let last = (first + VIEWPORT).min(rows.len());
        let Some(shown) = rows.get(first..last).filter(|rows| !rows.is_empty()) else {
            return;
        };
        let (first, last) = (shown[0].0, shown[shown.len() - 1].0);
        self.reader.look(subject, first..=last);
        self.looks.insert(subject.clone(), first);
    }

    /// Where the window looks in `subject`.
    fn at(&self, subject: &Subject) -> usize {
        let rows = self.reader.rows(subject);
        let looks = self.looks.get(subject);
        looks.map_or(rows.len(), |first| {
            rows.partition_point(|(row, _)| row < first)
        })
    }

    fn load(&mut self, subject: &Subject) {
        if self.reader.shown().contains(subject) {
            let up = self.at(subject).saturating_sub(VIEWPORT);
            return self.look(subject, up);
        }
        self.reader.show(subject);
        self.redraw(subject);
    }

    fn down(&mut self, subject: &Subject) {
        let rows = self.reader.rows(subject).len();
        self.look(subject, rows.saturating_sub(VIEWPORT));
    }

    fn hide(&mut self, subject: &Subject) {
        if *subject != Subject::Main {
            self.missing.remove(subject);
            self.window.remove(subject);
            self.looks.remove(subject);
            self.reader.hide(subject);
        }
    }

    /// Compare it with `whole`, which lived through the same, and with
    /// `reloaded`, a replay of the log.
    fn compare(&mut self, whole: &Activity, reloaded: &Activity, joined: &[Subject]) -> Report {
        let mut report = Report::default();
        let reader = &self.reader;
        report.states("roster", roster(whole.view()), roster(reader.view()));
        // One line orders two histories anew, which only a page of the two
        // tells: nobody reads the rows it puts between their last words.
        let joined = joined.iter().map(|name| whole.view().canonical_subject(name));
        let unread = joined.filter(|subject| !reader.shown().contains(subject));
        report.facts(whole, reader.view(), &unread.collect());
        for subject in subjects(whole.view()) {
            report.subject(whole, reader, &subject);
            report.reloads(reloaded, reader, &subject);
            if !reader.shown().contains(&subject) {
                continue;
            }
            let rows = reader.rows(&subject);
            let drawn = self.window.get(&subject).into_iter().flatten();
            let drawn: Vec<_> = drawn.collect();
            let names = |rows: &[(BlockId, Option<&Block>)]| -> Vec<_> {
                rows.iter().map(|(row, _)| *row).collect()
            };
            let drawn_names: Vec<_> = drawn.iter().map(|(row, _)| **row).collect();
            if names(&rows) != drawn_names {
                let what = "a row came or went and no update said so";
                report.differ(what.into(), names(&rows), drawn_names);
            }
            for ((_, has), (_, drawn)) in rows.iter().zip(drawn) {
                if has.is_some() && *has != drawn.as_ref() {
                    report.differ("a row changed and no update said so".into(), has, drawn);
                }
            }
            let whole = whole.view().subject(&subject).expect("listed");
            let now = whole.transcript().blocks().len().saturating_sub(rows.len());
            let missing = self.missing.entry(subject).or_insert(now);
            if now > *missing {
                report.differ("rows that showed went".into(), *missing, now);
            }
            *missing = now;
        }
        report
    }
}

/// The first thing an opened Activity shows otherwise.
pub(super) struct Differs {
    pub what: String,
    pub detail: String,
}

/// A Thread as the Engine holds it, all of it and its log, and Readers of it.
struct Lives {
    id: ThreadId,
    store: Store,
    writer: ThreadWriter,
    whole: Activity,
    paged: Vec<Paged>,
    /// Each Subagent that was two, by the name it was given.
    joined: Vec<Subject>,
    /// How many questions the Thread asked.
    asked: usize,
    clock: Rc<ThreadFixture>,
}

impl Lives {
    /// `log`: the lines it has when it opens, its header the first.
    fn open(log: String, links: &[Link]) -> Self {
        let clock = Rc::new(ThreadFixture::install(chrono::Local::now()));
        let dir = scratch("lived");
        let id = ThreadId::new(1);
        // Only a boundary and `Step::Flush` write what was logged.
        let store = Store::with_flush_interval(&dir, Duration::from_secs(3600)).unwrap();
        std::fs::create_dir_all(dir.join(id.to_string())).unwrap();
        let length = log.len();
        std::fs::write(store.log_path(id), log).unwrap();
        let writer = store.writer(id).unwrap();
        let links = links.iter().cycle().skip(length % links.len());
        let ways = WAYS.iter().flat_map(|&(piece, page)| {
            let few = (page == 1).then_some(12);
            [usize::MAX]
                .into_iter()
                .chain(few)
                .map(move |most| (Cuts { page, piece }, most))
        });
        let open = |(cuts, link): (_, &Link)| Paged::open(&store, id, &writer, &clock, cuts, *link);
        let paged: Vec<_> = ways.zip(links).map(open).collect();
        Self {
            whole: whole(&paged[0].history),
            paged,
            joined: Vec::new(),
            asked: 0,
            id,
            store,
            writer,
            clock,
        }
    }

    /// Hear `live` as the Engine does: its Activity takes it, the log is told
    /// what that took, and the Readers hear it by its line's place.
    fn hear(&mut self, live: ActivityInput) -> Result<(), String> {
        let told = self.whole.apply(live.clone());
        let (place, written) = self.writer.log(&live, &told);
        written.unwrap();
        let mut heard = self.paged.iter_mut();
        heard.try_for_each(|paged| paged.hear(place, live.clone()))
    }

    fn input(&mut self, input: Input) -> Result<(), String> {
        self.clock.advance(Duration::from_millis(1));
        if let Input::Event(
            SessionEvent::ConversationReset { .. }
            | SessionEvent::Activity(ActivityEvent::Alias { .. }),
        ) = &input
        {
            // One history ends, or two become one in another order.
            self.paged.iter_mut().for_each(|it| it.missing.clear());
        }
        if let Input::Event(SessionEvent::Activity(ActivityEvent::Alias { to, .. })) = &input {
            self.joined.push(Subject::Subagent(to.clone()));
        }
        self.hear(as_heard(input))
    }

    fn event(&mut self, event: ActivityEvent) -> Result<(), String> {
        self.input(Input::Event(SessionEvent::Activity(event)))
    }

    fn subject(&self, at: usize) -> Subject {
        let mut subjects = subjects(self.whole.view());
        subjects.swap_remove(at % subjects.len())
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Line(line) => match serde_json::from_str::<LogRecord>(line).unwrap().input() {
                Some(input) => self.input(input),
                None => Ok(()),
            },
            Step::Hear(input) => self.input(input.clone()),
            Step::Connect => self.hear(ActivityInput::Connect { generation: 1 }),
            Step::Disconnect => self.hear(ActivityInput::Disconnect),
            Step::Ask(at, delivery) => {
                let subject = Some(self.subject(*at));
                self.asked += 1;
                let decision = decision(self.asked, *delivery);
                self.event(ActivityEvent::Decision { subject, decision })
            }
            Step::Answer(allowed) => {
                let pending = self.whole.view().pending_decisions().first();
                let Some(handle) = pending.map(|pending| pending.handle.clone()) else {
                    return Ok(());
                };
                let id = handle.request_id.clone();
                match *allowed {
                    Some(allowed) => self.hear(ActivityInput::Answered {
                        handle,
                        allowed,
                        at: clock::instant(),
                    }),
                    None => self.event(ActivityEvent::DecisionCancelled { id }),
                }
            }
            Step::Running => {
                self.clock.advance(Duration::from_secs(1));
                let mut now = self.whole.view().now(clock::instant()).into_iter();
                let running =
                    |input: &ActivityInput| matches!(input, ActivityInput::Running { .. });
                now.try_for_each(|input| match running(&input) {
                    true => self.hear(input),
                    false => Ok(()),
                })
            }
            Step::Flush => {
                self.writer.flush().unwrap();
                Ok(())
            }
            Step::Load(at) => {
                let subject = self.subject(*at);
                for paged in &mut self.paged {
                    paged.load(&subject);
                }
                Ok(())
            }
            Step::Down(at) => {
                let subject = self.subject(*at);
                self.paged.iter_mut().for_each(|it| it.down(&subject));
                Ok(())
            }
            Step::Hide(at) => {
                let subject = self.subject(*at);
                self.paged.iter_mut().for_each(|it| it.hide(&subject));
                Ok(())
            }
            Step::Open | Step::Look => Ok(()),
        }
    }

    fn settle(&mut self, whence: &str) -> Result<(), Differs> {
        for paged in &mut self.paged {
            paged.settle().map_err(|what| Differs {
                what,
                detail: format!("{whence}, {}", paged.way()),
            })?;
        }
        Ok(())
    }

    /// Go up to the first row of `subject` and down to its last, looking at
    /// each on the way.
    fn scroll_through(&mut self, subject: &Subject) -> Result<(), Differs> {
        let whence = format!("with every page of {subject:?}");
        for paged in &mut self.paged {
            let way = paged.way();
            let differs = |what: String| Differs {
                what,
                detail: format!("{whence}, {way}"),
            };
            paged.load(subject);
            paged.settle().map_err(differs)?;
            while !paged.reader.starts_the_log(subject) {
                let pages = paged.reader.starts(subject).len();
                paged.look(subject, 0);
                paged.settle().map_err(differs)?;
                if paged.reader.starts(subject).len() == pages {
                    return Err(differs("no more pages come".into()));
                }
            }
        }
        self.look(&whence)?;
        for paged in &mut self.paged {
            let way = paged.way();
            for first in (0..paged.reader.rows(subject).len()).step_by(VIEWPORT) {
                let went = |what: String| Differs {
                    what,
                    detail: format!("{whence}, down to row {first}, {way}"),
                };
                paged.look(subject, first);
                paged.settle().map_err(went)?;
                let rows = paged.reader.rows(subject);
                let mut looked_at = rows[first..].iter().take(VIEWPORT);
                if looked_at.any(|(_, block)| block.is_none()) {
                    return Err(went("a row it looks at does not come back".into()));
                }
            }
        }
        self.look(&format!("{whence}, back down"))
    }

    fn look(&mut self, whence: &str) -> Result<(), Differs> {
        self.settle(whence)?;
        self.writer.flush().unwrap();
        for paged in &mut self.paged {
            let coloured = paged.reader.hear(None, ActivityInput::DrainHighlights);
            paged.draw(coloured).expect("rows that are there");
        }
        self.whole.apply(ActivityInput::DrainHighlights);
        let cuts = Cuts { page: 1, piece: 1 };
        let reloaded = read(&self.store, self.id, cuts).reload().unwrap();
        for paged in &mut self.paged {
            let report = paged.compare(&self.whole, &reloaded, &self.joined);
            if let Some(first) = report.differences.into_iter().next() {
                return Err(Differs {
                    what: first.what,
                    detail: format!("{whence}, {}\n{}", paged.way(), first.detail),
                });
            }
        }
        Ok(())
    }
}

/// `input` as the Session connected first says it.
pub(super) fn as_heard(input: Input) -> ActivityInput {
    let at = clock::instant();
    match input {
        Input::Event(SessionEvent::Activity(event)) => ActivityInput::Observe {
            generation: 1,
            event,
            at,
        },
        input => ActivityInput::Main { input, at },
    }
}

/// The Thread as a reopen without limits holds it, with no places: the Engine
/// applies what it hears before that has any.
fn whole(history: &LogPages) -> Activity {
    let mut whole = Activity::new(ActivityLimits::NONE);
    for (_, input) in history.replayed().unwrap() {
        whole.apply(input);
    }
    whole
}

fn decision(nth: usize, delivery: DecisionDelivery) -> Decision {
    Decision {
        delivery,
        kind: Default::default(),
        policy: Default::default(),
        id: format!("decision {nth}"),
        tool_use_id: "call".into(),
        tool_name: "Write".into(),
        description: "May it?".into(),
        input: serde_json::Value::Null,
        suggestions: Vec::new(),
    }
}

/// Live through `steps` in every way, over `links`, then load all there is.
/// `steps` start with the log's header.
pub(super) fn live(steps: &[Step], links: &[Link]) -> Result<Lived, Differs> {
    let open = steps.iter().position(|step| matches!(step, Step::Open));
    let open = open.expect("a Thread that opens");
    let lines = steps[..open].iter().filter_map(|step| match step {
        Step::Line(line) => Some(&line[..]),
        _ => None,
    });
    let mut lives = Lives::open(lines.collect(), links);
    lives.look("as it opens")?;
    for (at, step) in steps.iter().enumerate().skip(open + 1) {
        let whence = format!("after step {at}, {step}");
        lives.step(step).map_err(|what| Differs {
            what,
            detail: whence.clone(),
        })?;
        if matches!(step, Step::Look) {
            lives.look(&whence)?;
        }
    }
    lives.look("in the end")?;
    for subject in subjects(lives.whole.view()) {
        lives.scroll_through(&subject)?;
    }
    let mut answers = Answers::default();
    for paged in &lives.paged {
        answers.taken += paged.answers.taken;
        answers.dropped += paged.answers.dropped;
    }
    let main = lives.whole.view().main().transcript();
    let rows = main.blocks().iter();
    Ok(Lived {
        answers,
        rows: rows.map(|block| format!("{:?}", block.body)).collect(),
        status: main.status(),
    })
}

/// `live`, with a panic as one more way to differ.
pub(super) fn outcome(steps: &[Step], links: &[Link]) -> Result<Lived, Differs> {
    catch_unwind(AssertUnwindSafe(|| live(steps, links))).unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().cloned();
        let text = text.or_else(|| panic.downcast_ref::<&str>().map(|it| it.to_string()));
        Err(Differs {
            what: format!("panic: {}", text.unwrap_or_default()),
            detail: String::new(),
        })
    })
}

/// The fewest of `steps` that still differ in `what`, as far as a short while
/// finds them.
pub(super) fn shrink(mut steps: Vec<Step>, links: &[Link], what: &str) -> Vec<Step> {
    let until = Instant::now() + Duration::from_secs(15);
    let mut size = steps.len() / 2;
    while size > 0 {
        let (mut at, before) = (1, steps.len());
        while at < steps.len() {
            if Instant::now() > until {
                return steps;
            }
            let mut fewer = steps.clone();
            fewer.drain(at..(at + size).min(steps.len()));
            let opens = fewer.iter().any(|step| matches!(step, Step::Open));
            if opens && outcome(&fewer, links).is_err_and(|it| it.what == what) {
                steps = fewer;
            } else {
                at += size;
            }
        }
        if size > 1 {
            size /= 2;
        } else if steps.len() == before {
            size = 0;
        }
    }
    steps
}

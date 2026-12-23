//! A Thread opened from its pages goes on living: whatever it hears, however
//! late or early the Store answers it, and whatever is scrolled back to, it
//! shows what a Thread that has all of its log shows, and what a reload of
//! that log would.

use std::collections::BTreeMap;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, ActivityUpdate, Reader, Subject,
};
use ferrite_core::clock::{self, ThreadFixture};
use ferrite_core::thread_log::page::{Answer, Place};
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::{BlockId, Input, Status};
use ferrite_core::{Decision, DecisionDelivery, SessionEvent, ThreadId};

use super::check::{roster, subjects, Reloaded, Report};
use super::tests::{read, WAYS};
use super::{Cuts, History};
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
    /// The operator shows the Subject at this place, or scrolls it back.
    Load(usize),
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
            Self::Hide(at) => write!(f, "-- hide {at}"),
            Self::Look => write!(f, "-- look"),
        }
    }
}

/// How often a Reader took an answer, and refused one.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Answers {
    pub taken: usize,
    pub refused: usize,
}

/// One Reader, and the Store's side that answers it.
struct Paged {
    cuts: Cuts,
    most: usize,
    history: History,
    reader: Reader,
    /// Answers under way: read before what is heard next.
    asked: Vec<Answer>,
    answers: Answers,
    /// For each Subject scrolled back in, how many of its rows were not here
    /// then. Whatever it hears later, no more than those may be missing.
    missing: BTreeMap<Subject, usize>,
}

impl Paged {
    fn open(store: &Store, id: ThreadId, cuts: Cuts, most: usize) -> Self {
        let mut history = read(store, id, cuts);
        let mut reader = Reader::open(history.opening().unwrap());
        reader.grow_to(most);
        Self {
            cuts,
            most,
            history,
            reader,
            asked: Vec::new(),
            answers: Answers::default(),
            missing: BTreeMap::new(),
        }
    }

    /// What it lacks of the log on disk.
    fn ask(&mut self) -> Vec<Answer> {
        self.history.catch_up().unwrap();
        let held = self.reader.held();
        let answers = held.iter().map(|held| self.history.answer(held).unwrap());
        answers.flatten().collect()
    }

    fn take(&mut self, answers: Vec<Answer>) {
        for answer in answers {
            match self.reader.take(answer).newest.rejected {
                true => self.answers.refused += 1,
                false => self.answers.taken += 1,
            }
        }
    }

    /// Hear `input`. The disk may have its line already, and answers may be
    /// under way that do not know it yet.
    fn hear(&mut self, place: Option<Place>, input: ActivityInput) -> Result<(), String> {
        let ahead = self.ask();
        self.take(ahead);
        let update = self.reader.hear(place, input);
        self.names_what_shows(&update)?;
        let behind = std::mem::take(&mut self.asked);
        self.take(behind);
        self.asked = self.ask();
        Ok(())
    }

    fn names_what_shows(&self, update: &ActivityUpdate) -> Result<(), String> {
        for (subject, blocks) in &update.blocks {
            let rows = self.reader.rows(subject);
            let gone = |row: &BlockId| blocks.evicted.contains(row);
            let shows = |row: &BlockId| rows.iter().any(|(_, block)| block.id == *row);
            if !blocks.dirty.iter().all(|row| shows(row) || gone(row)) {
                return Err("an update names a row that is not shown".into());
            }
        }
        Ok(())
    }

    /// Have all the disk has. Nothing it lacks is refused now.
    fn settle(&mut self) {
        let behind = std::mem::take(&mut self.asked);
        self.take(behind);
        for _ in 0..3 {
            let answers = self.ask();
            if answers.is_empty() {
                return;
            }
            let refused = self.answers.refused;
            self.take(answers);
            assert_eq!(self.answers.refused, refused, "it heard all of the log");
        }
        panic!("it asks for ever");
    }

    /// `false` once all of `subject` shows.
    fn load(&mut self, subject: &Subject) -> bool {
        self.missing.remove(subject);
        if self.reader.shown().contains(subject) {
            return self.reader.scroll_back(subject);
        }
        self.reader.show(subject);
        true
    }

    fn hide(&mut self, subject: &Subject) {
        self.missing.remove(subject);
        self.reader.hide(subject);
    }

    /// Compare it with `whole`, which lived through the same, and with
    /// `reloaded`, a replay of the log.
    fn compare(&mut self, whole: &Activity, reloaded: &Reloaded) -> Report {
        let mut report = Report::default();
        let reader = &self.reader;
        report.states("roster", roster(whole.view()), roster(reader.view()));
        for subject in subjects(whole.view()) {
            report.subject(whole, reader, &subject);
            report.reloads(reloaded, reader, &subject);
            let held = reader.held();
            let mut held = held.iter().filter(|held| held.subject == subject);
            if held.all(|held| held.older.is_empty()) {
                continue;
            }
            let now = whole.keys(&subject).len() - reader.rows(&subject).len();
            let missing = self.missing.entry(subject).or_insert(now);
            if now > *missing {
                let what = "rows loaded by scrolling back went";
                report.differ(what.into(), *missing, now);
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
    clock: ThreadFixture,
}

impl Lives {
    /// `log`: the lines it has when it opens, its header the first.
    fn open(log: String) -> Self {
        let clock = ThreadFixture::install(chrono::Local::now());
        let dir = scratch("lived");
        let id = ThreadId::new(1);
        // Only a boundary and `Step::Flush` write what was logged.
        let store = Store::with_flush_interval(&dir, Duration::from_secs(3600)).unwrap();
        std::fs::create_dir_all(dir.join(id.to_string())).unwrap();
        std::fs::write(store.log_path(id), log).unwrap();
        let writer = store.writer(id).unwrap();
        let ways = WAYS.iter().flat_map(|&(piece, page)| {
            let few = (page == 1).then_some(12);
            [usize::MAX]
                .into_iter()
                .chain(few)
                .map(move |most| (Cuts { page, piece }, most))
        });
        let open = |(cuts, most)| Paged::open(&store, id, cuts, most);
        let paged: Vec<_> = ways.map(open).collect();
        Self {
            whole: whole(&paged[0].history),
            paged,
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
        let said = match &live {
            ActivityInput::Main { input, .. } => Some(input.clone()),
            _ => None,
        };
        let accepted = told.accepted.iter().cloned();
        let accepted = accepted.map(|event| Input::Event(SessionEvent::Activity(event)));
        let mut place = None;
        for input in told.over.into_iter().chain(said).chain(accepted) {
            let took = told.completed_tool_duration;
            if LogRecord::of(&input, took).is_none() {
                continue;
            }
            let recorded = match &input {
                Input::Event(event) => self.writer.record_event(event, took),
                input => self.writer.record_input(input),
            };
            recorded.unwrap();
            place = Some(self.writer.place());
        }
        let mut heard = self.paged.iter_mut();
        heard.try_for_each(|paged| paged.hear(place, live.clone()))
    }

    fn input(&mut self, input: Input) -> Result<(), String> {
        self.clock.advance(Duration::from_millis(1));
        let at = clock::instant();
        if let Input::Event(
            SessionEvent::ConversationReset { .. }
            | SessionEvent::Activity(ActivityEvent::Alias { .. }),
        ) = &input
        {
            // One history ends, or two become one in another order.
            self.paged.iter_mut().for_each(|it| it.missing.clear());
        }
        self.hear(match input {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::Observe {
                generation: 1,
                event,
                at,
            },
            input => ActivityInput::Main { input, at },
        })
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
                // It holds a call that runs.
                let view = subject
                    .as_ref()
                    .and_then(|it| self.whole.view().subject(it));
                let runs = view.is_some_and(|view| view.transcript().status() == Status::Streaming);
                if *delivery == DecisionDelivery::Blocking && !runs {
                    return Ok(());
                }
                let waiting = self.whole.view().pending_decisions().len();
                let decision = decision(waiting, *delivery);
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
                let running = |input: &ActivityInput| matches!(input, ActivityInput::Running { .. });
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
            Step::Hide(at) => {
                let subject = self.subject(*at);
                self.paged.iter_mut().for_each(|it| it.hide(&subject));
                Ok(())
            }
            Step::Open | Step::Look => Ok(()),
        }
    }

    fn look(&mut self, whence: &str) -> Result<(), Differs> {
        self.writer.flush().unwrap();
        for paged in &mut self.paged {
            paged.settle();
            paged.reader.hear(None, ActivityInput::DrainHighlights);
        }
        self.whole.apply(ActivityInput::DrainHighlights);
        let cuts = Cuts { page: 1, piece: 1 };
        let reloaded = read(&self.store, self.id, cuts).reload().unwrap();
        for paged in &mut self.paged {
            let report = paged.compare(&self.whole, &reloaded);
            if let Some(first) = report.differences.into_iter().next() {
                return Err(Differs {
                    what: first.what,
                    detail: format!(
                        "{whence}, {:?}, {} Blocks at most\n{}",
                        paged.cuts, paged.most, first.detail
                    ),
                });
            }
        }
        Ok(())
    }
}

/// The Thread as a reopen without limits holds it, with no places: the Engine
/// applies what it hears before that has any.
fn whole(history: &History) -> Activity {
    let mut whole = Activity::new(ActivityLimits::NONE);
    for (_, input) in history.replayed().unwrap() {
        whole.apply(input);
    }
    whole
}

fn decision(waiting: usize, delivery: DecisionDelivery) -> Decision {
    Decision {
        delivery,
        kind: Default::default(),
        policy: Default::default(),
        id: format!("decision {waiting}"),
        tool_use_id: "call".into(),
        tool_name: "Write".into(),
        description: "May it?".into(),
        input: serde_json::Value::Null,
        suggestions: Vec::new(),
    }
}

/// Live through `steps` in every way, then load all there is. `steps` start
/// with the log's header.
pub(super) fn live(steps: &[Step]) -> Result<Answers, Differs> {
    let open = steps.iter().position(|step| matches!(step, Step::Open));
    let open = open.expect("a Thread that opens");
    let lines = steps[..open].iter().filter_map(|step| match step {
        Step::Line(line) => Some(&line[..]),
        _ => None,
    });
    let mut lives = Lives::open(lines.collect());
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
        for paged in &mut lives.paged {
            while paged.load(&subject) {
                paged.settle();
            }
        }
        lives.look(&format!("with every page of {subject:?}"))?;
    }
    let mut answers = Answers::default();
    for paged in &lives.paged {
        answers.taken += paged.answers.taken;
        answers.refused += paged.answers.refused;
    }
    Ok(answers)
}

/// `live`, with a panic as one more way to differ.
pub(super) fn outcome(steps: &[Step]) -> Result<Answers, Differs> {
    catch_unwind(AssertUnwindSafe(|| live(steps))).unwrap_or_else(|panic| {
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
pub(super) fn shrink(mut steps: Vec<Step>, what: &str) -> Vec<Step> {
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
            if opens && outcome(&fewer).is_err_and(|it| it.what == what) {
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

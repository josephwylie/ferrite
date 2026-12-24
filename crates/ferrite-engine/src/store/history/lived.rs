//! A Thread opened from its pages goes on living: whatever it hears, however
//! far behind, whatever becomes of the answers it is sent, and wherever its
//! window looks, it shows what a Thread that has all of its log shows, and
//! what a reload of that log would.

use std::collections::BTreeSet;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentInfo, AgentKey, Reader, Subject,
    ToolTiming,
};
use ferrite_core::clock::{self, ThreadFixture};
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::heard::{lines, Heard};
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::{LogRecord, Record};
use ferrite_core::transcript::{plain_text, Block, Body, Input, Status};
use ferrite_core::{Decision, DecisionDelivery, SessionEvent, ThreadId};

use super::check::{linked, roster, subjects, Report};
use super::tests::{read, WAYS};
use super::window::{beside, Answers, Link, Paged, Serves, VIEWPORT};
use super::{Cuts, LogPages, END};
use crate::pr_watch::Commands;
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
    /// The operator answers the one that waits longest, and the provider
    /// refuses to take the answer.
    Refuse,
    /// The agent took a prompt while nobody listened to it, and no turn ran.
    Unheard(String),
    /// The Thread goes on with another provider.
    HandOver,
    /// Its Server is replaced by another, its Session running on.
    HandOff,
    /// It goes back to before a prompt, this many back, whatever runs.
    Rewind(usize),
    /// The Subject at this place starts a Subagent.
    Nest(usize),
    /// The disk takes no more, or does again.
    Stick(bool),
    /// Of every two windows, the one at this place opens anew.
    Attach(usize),
    /// A second passes.
    Wait,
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
            Self::Refuse => write!(f, "-- refuse"),
            Self::Unheard(text) => write!(f, "-- unheard {text}"),
            Self::HandOver => write!(f, "-- hand over"),
            Self::HandOff => write!(f, "-- hand off"),
            Self::Rewind(back) => write!(f, "-- rewind {back}"),
            Self::Nest(at) => write!(f, "-- nest {at}"),
            Self::Wait => write!(f, "-- wait"),
            Self::Stick(stuck) => write!(f, "-- stick {stuck}"),
            Self::Attach(at) => write!(f, "-- attach {at}"),
            Self::Flush => write!(f, "-- flush"),
            Self::Load(at) => write!(f, "-- load {at}"),
            Self::Down(at) => write!(f, "-- down {at}"),
            Self::Hide(at) => write!(f, "-- hide {at}"),
            Self::Look => write!(f, "-- look"),
        }
    }
}

/// A Thread that showed the same all along.
pub(super) struct Lived {
    pub answers: Answers,
    /// What the rows of Main hold in the end.
    pub rows: Vec<String>,
    pub status: Status,
}

/// The first thing an opened Activity shows otherwise.
pub(super) struct Differs {
    pub what: String,
    pub detail: String,
}

/// A Thread as its Server holds it: the newest page of its log, and what
/// reads that.
struct Server {
    reader: Reader,
    pages: LogPages,
    /// The merge and close commands it saw run and end, and those one that has
    /// all of the log saw.
    commands: [Commands; 2],
}

/// How it cuts the log, and the most Blocks it holds: few, so that what it is
/// asked is seldom here.
const SERVES: (Cuts, usize) = (Cuts { page: 1, piece: 1 }, 12);

impl Server {
    fn open(mut pages: LogPages, live: Option<ferrite_core::activity::Live>) -> Self {
        let mut reader = Reader::open(linked(pages.opening(live).unwrap()).unwrap());
        reader.grow_to(SERVES.1);
        Self {
            reader,
            pages,
            commands: Default::default(),
        }
    }

    fn serves(&self, end: Place) -> Serves<'_> {
        Serves { reader: &self.reader, end }
    }

    /// Hold what it says of its Thread, wherever that comes from, to what one
    /// that has all of the log does: `whole`, and `reloaded` from it.
    fn compare(&mut self, whole: &Activity, reloaded: &Activity) -> Report {
        let mut report = Report::default();
        let view = self.reader.view();
        report.states("roster", roster(whole.view()), roster(view));
        report.states("beside the log", beside(whole.view()), beside(view));
        report.facts(whole, view);
        for subject in subjects(whole.view()) {
            report.subject(whole, &self.reader, &subject);
            report.reloads(reloaded, &self.reader, &subject);
        }

        let [all, main] = [whole.view(), view].map(|view| view.main().transcript());
        let running = [all, main].map(|main| {
            let tools = main.running_tools();
            tools.map(|tool| tool.call.clone()).collect::<Vec<_>>()
        });
        if running[0] != running[1] {
            report.differ("the calls that run".into(), &running[0], &running[1]);
        }
        let prompts = self.pages.reopening().unwrap().prompts;
        let last = prompts.last().map(String::as_str);
        let [asks, asks_paged] = [all, main].map(|main| crate::suggest::context(main, last));
        // Of a turn longer than what is here it has the end, and what was
        // asked last.
        let asked = |row: &Block| matches!(row.body, Body::Prompt(_));
        let here = self.reader.starts(&Subject::Main).len() == 1;
        let has_all = here && self.reader.starts_the_log(&Subject::Main);
        let has_all = has_all || main.blocks().iter().any(asked);
        if has_all && asks != asks_paged {
            report.differ("what a suggestion is asked for".into(), asks, asks_paged);
        }

        let logged = reloaded.view().main().transcript();
        let [ended, read] = [logged.turn_result(), self.pages.turn_result().unwrap()];
        if ended != read {
            report.differ("how its last turn ended".into(), ended, read);
        }
        let rows = logged.blocks();
        for enough in [1, 5, usize::MAX] {
            let read = self.pages.last_rows(END, |rows| rows.len() >= enough).unwrap();
            let last = &rows[rows.len().saturating_sub(read.len())..];
            if read.len() < enough.min(rows.len()) || plain_text(last) != plain_text(&read) {
                report.differ("the last rows of its log".into(), last, &read);
            }
        }
        report
    }
}

/// A Thread and its log, one that has all of it, and windows on it.
struct Lives {
    id: ThreadId,
    store: Store,
    /// `None` only while one Server hands over to the next.
    writer: Option<ThreadWriter>,
    server: Server,
    whole: Activity,
    paged: Vec<Paged>,
    /// How many questions the Thread asked, and Subagents it was started here.
    asked: usize,
    nested: usize,
    stuck: bool,
    clock: Rc<ThreadFixture>,
}

impl Lives {
    /// `log`: the lines it has when it opens, its header the first.
    fn open(log: String, links: &[Link]) -> Self {
        let clock = Rc::new(ThreadFixture::install(chrono::Local::now()));
        // What the one before still writes goes on where that one was.
        static NTH: AtomicUsize = AtomicUsize::new(0);
        let nth = NTH.fetch_add(1, Ordering::Relaxed);
        let dir = scratch(&format!("lived-{nth}"));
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
        let server = Server::open(store.log_pages_cut(id, &writer, SERVES.0), None);
        let open = |(nth, ((cuts, most), link)): (usize, ((Cuts, usize), &Link))| {
            let history = store.log_pages_cut(id, &writer, cuts);
            let pane = (length / 8 + nth) % 2 == 0;
            Paged::open(history, (cuts, most), pane, *link, &server.serves(writer.end()))
        };
        let paged: Vec<_> = ways.zip(links).enumerate().map(open).collect();
        Self {
            whole: whole(paged[0].pages()),
            server,
            paged,
            asked: 0,
            nested: 0,
            stuck: false,
            id,
            store,
            writer: Some(writer),
            clock,
        }
    }

    /// Hear `live` as the Engine does: its Reader takes it, the log is told
    /// what that took, and the windows hear it by its line's place.
    fn hear(&mut self, live: ActivityInput) -> Result<(), String> {
        self.hear_as(live, None)
    }

    /// `hear`, for a prompt that was held under `sent` if it was held.
    fn hear_as(&mut self, live: ActivityInput, sent: Option<&str>) -> Result<(), String> {
        // How long these took a line says: one that says it again may not,
        // where that line is not held.
        let view = self.whole.view();
        let done = subjects(view).into_iter().flat_map(|subject| {
            let timings = view.subject(&subject).expect("one of them").timings().iter();
            let done = timings.filter(|(_, timing)| matches!(timing, ToolTiming::Done(_)));
            done.map(|(call, _)| call.clone())
        });
        let done: BTreeSet<String> = done.collect();
        let told = self.whole.apply(live.clone());
        let expected = lines(&live, &told);
        let line = self.writer.as_mut().expect("a Server runs").next_line();
        let line = match sent {
            Some(id) => line.sends(id),
            None => line,
        };
        let (end, mut logged) = (line.place(), Vec::new());
        let (heard, _) = self.server.reader.happen(live, end, |input, applied| {
            logged = lines(&input, applied);
            line.log(input, applied)
        });
        let [logged, expected] = [logged, expected].map(|lines| {
            let mut lines = serde_json::to_value(lines).unwrap();
            for line in lines.as_array_mut().unwrap() {
                let said = &mut line["observation"];
                let call = said["event"]["id"].as_str();
                if call.is_some_and(|call| done.contains(call)) {
                    said.as_object_mut().unwrap().remove("duration_ms");
                }
            }
            lines
        });
        if logged != expected {
            return Err(format!("its log says {logged} for {expected}"));
        }
        self.tell(heard)
    }

    /// The Server reads what it lacks, and looks for commands.
    fn serve(&mut self) -> Result<(), String> {
        let end = self.writer().end();
        while let Some(question) = self.server.reader.ask() {
            let answer = self.server.pages.answer(&question, end).unwrap();
            self.server.reader.take(answer);
        }
        let [paged, all] = &mut self.server.commands;
        let ended = paged.scan(self.server.reader.view().main());
        let expected = all.scan(self.whole.view().main());
        match ended == expected {
            true => Ok(()),
            false => Err(format!("it saw {ended:?} end for {expected:?}")),
        }
    }

    fn writer(&mut self) -> &mut ThreadWriter {
        self.writer.as_mut().expect("a Server runs")
    }

    fn tell(&mut self, heard: Heard) -> Result<(), String> {
        self.serve()?;
        let serves = self.server.serves(self.writer.as_ref().expect("a Server runs").end());
        let mut windows = self.paged.iter_mut();
        windows.try_for_each(|paged| paged.hear(heard.clone(), &serves))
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
        self.hear(as_heard(input))
    }

    fn event(&mut self, event: ActivityEvent) -> Result<(), String> {
        self.input(Input::Event(SessionEvent::Activity(event)))
    }

    fn subject(&self, at: usize) -> Subject {
        let mut subjects = subjects(self.whole.view());
        subjects.swap_remove(at % subjects.len())
    }

    /// What `line` says of the prompts no agent has read, if it does. The
    /// disk may refuse it.
    fn queue(&mut self, line: Record) -> Result<(), String> {
        let writer = self.writer();
        match line {
            Record::PromptHeld { id, text, replaces, to } => drop(writer.hold_prompt(&id, &text, replaces, to)),
            Record::PromptHanded { id, to } => drop(writer.hand_prompt(&id, to)),
            Record::PromptsLetGo { ids, from } => writer.let_go_prompts(ids, from),
            _ => {}
        }
        Ok(())
    }

    fn step(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Line(line) => {
                let line: LogRecord = serde_json::from_str(line).unwrap();
                match (line.input(), line.into()) {
                    (Some(input), Record::Prompt { id: Some(id), .. }) => self.hear_as(as_heard(input), Some(&id)),
                    (Some(input), _) => self.input(input),
                    (None, line) => self.queue(line),
                }
            }
            Step::Hear(input) => self.input(input.clone()),
            Step::Connect => self.hear(ActivityInput::connect(1)),
            Step::Disconnect => self.hear(ActivityInput::disconnect()),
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
            Step::Refuse => {
                let pending = self.whole.view().pending_decisions().first();
                let Some(handle) = pending.map(|pending| pending.handle.clone()) else {
                    return Ok(());
                };
                let (id, error) = (handle.request_id.clone(), Some("not now".into()));
                self.hear(ActivityInput::AnswerSubmitted { handle })?;
                self.event(ActivityEvent::DecisionReply { id, error })
            }
            // Said inside a turn, a reload draws it as a steer and no Activity
            // that hears it does.
            Step::Unheard(_) if self.whole.view().main().transcript().status() != Status::Idle => {
                Ok(())
            }
            Step::Unheard(text) => self.hear(ActivityInput::Replay(Input::Prompt(text.clone()))),
            Step::HandOver => {
                let writer = self.writer.as_mut().expect("a Server runs");
                let to = Provider::Codex;
                let (_, heard, saved) = writer.commit_handover(to, None, Vec::new()).unwrap();
                let _ = writer.write_now();
                if saved.wait().is_err() {
                    assert!(self.stuck);
                    writer.withdrawn().expect("it says why");
                    return Ok(());
                }
                self.whole.apply(heard.input().clone());
                self.server.reader.hear(heard.clone());
                self.tell(heard)
            }
            Step::HandOff => {
                self.stick(false);
                self.writer().write_now().unwrap();
                let end = self.writer().end();
                let live = linked(self.server.reader.live(end)).unwrap();
                self.writer = None;
                let writer = self.store.writer(self.id).unwrap();
                let runtime = linked(self.whole.runtime()).unwrap();
                self.whole = whole(&read(&self.store, self.id, Cuts { page: 1, piece: 1 }));
                self.whole.restore_runtime(runtime);
                let pages = self.store.log_pages_cut(self.id, &writer, SERVES.0);
                self.server = Server::open(pages, Some(live));
                for paged in &mut self.paged {
                    let history = self.store.log_pages_cut(self.id, &writer, paged.cuts);
                    paged.continue_on(history, &self.server.serves(writer.end()));
                }
                self.writer = Some(writer);
                Ok(())
            }
            Step::Rewind(back) => {
                let main = self.whole.view().main().transcript();
                let prompts = main.blocks().iter().rev();
                let mut prompts = prompts.filter_map(|block| block.prompt_id.clone());
                let Some(prompt) = prompts.nth(*back) else {
                    return Ok(());
                };
                let dropped = *back as u64 + 1;
                self.input(Input::Rewind { prompt, dropped })
            }
            Step::Nest(at) => {
                self.nested += 1;
                let name = format!("nested {}", self.nested);
                let mut info = AgentInfo::new(AgentKey::new(Provider::Claude, "root", &name));
                info.parent = Some(self.subject(*at));
                self.event(ActivityEvent::Discovered(info))
            }
            Step::Stick(stuck) => {
                self.stick(*stuck);
                Ok(())
            }
            Step::Attach(at) => {
                let serves = self.server.serves(self.writer.as_ref().expect("a Server runs").end());
                let windows = self.paged.iter_mut().skip(at % 2).step_by(2);
                windows.for_each(|window| window.attach(&serves));
                Ok(())
            }
            Step::Wait => {
                self.clock.advance(Duration::from_secs(1));
                Ok(())
            }
            Step::Flush => {
                let written = self.writer().write_now();
                assert!(self.stuck || written.is_ok());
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

    /// Have the disk take no more, or take all again.
    fn stick(&mut self, stuck: bool) {
        self.stuck = stuck;
        self.writer().stick(stuck);
    }

    fn settle(&mut self, whence: &str) -> Result<(), Differs> {
        let serves = self.server.serves(self.writer.as_ref().expect("a Server runs").end());
        for paged in &mut self.paged {
            paged.settle(&serves).map_err(|what| Differs {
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
        let serves = self.server.serves(self.writer.as_ref().expect("a Server runs").end());
        for paged in &mut self.paged {
            let way = paged.way();
            let differs = |what: String| Differs {
                what,
                detail: format!("{whence}, {way}"),
            };
            paged.load(subject);
            paged.settle(&serves).map_err(differs)?;
            while !paged.pane && !paged.reader().starts_the_log(subject) {
                let first = paged.reader().starts(subject).pop();
                paged.look(subject, 0);
                paged.settle(&serves).map_err(differs)?;
                if paged.reader().starts(subject).pop() >= first {
                    return Err(differs("no more pages come".into()));
                }
            }
        }
        self.look(&whence)?;
        let serves = self.server.serves(self.writer.as_ref().expect("a Server runs").end());
        for paged in self.paged.iter_mut().filter(|paged| !paged.pane) {
            let way = paged.way();
            for first in (0..paged.reader().rows(subject).len()).step_by(VIEWPORT) {
                let went = |what: String| Differs {
                    what,
                    detail: format!("{whence}, down to row {first}, {way}"),
                };
                paged.look(subject, first);
                paged.settle(&serves).map_err(went)?;
                let rows = paged.reader().rows(subject);
                let mut looked_at = rows[first..].iter().take(VIEWPORT);
                if looked_at.any(|(_, block)| block.is_none()) {
                    return Err(went("a row it looks at does not come back".into()));
                }
            }
        }
        self.look(&format!("{whence}, back down"))
    }

    fn look(&mut self, whence: &str) -> Result<(), Differs> {
        self.stick(false);
        self.settle(whence)?;
        self.writer().write_now().unwrap();
        for paged in &mut self.paged {
            let coloured = paged.reader().colour();
            paged.draw(coloured).expect("rows that are there");
        }
        self.server.reader.colour();
        self.whole.apply(ActivityInput::DrainHighlights);
        let cuts = Cuts { page: 1, piece: 1 };
        let reloaded = read(&self.store, self.id, cuts).reload().unwrap();
        let report = self.server.compare(&self.whole, &reloaded);
        first(report, whence, "its Server")?;
        self.paged.iter_mut().try_for_each(|paged| {
            let report = paged.compare(&self.whole, &reloaded);
            first(report, whence, &paged.way())
        })
    }
}

impl Drop for Lives {
    fn drop(&mut self) {
        self.writer = None;
        let log = self.store.log_path(self.id);
        let threads = log.ancestors().nth(2).expect("a Thread has a place");
        let _ = std::fs::remove_dir_all(threads);
    }
}

/// The first thing `report` says differs.
fn first(report: Report, whence: &str, way: &str) -> Result<(), Differs> {
    match report.differences.into_iter().next() {
        Some(first) => Err(Differs {
            what: first.what,
            detail: format!("{whence}, {way}\n{}", first.detail),
        }),
        None => Ok(()),
    }
}

impl ThreadWriter {
    /// Have its disk take no more, or take all again.
    pub(crate) fn stick(&self, stuck: bool) {
        let mut log = std::fs::OpenOptions::new();
        let log = if stuck { log.read(true) } else { log.append(true) };
        let log = log.open(self.log.path()).unwrap();
        self.disk(|disk| disk.file = log);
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
    for heard in history.replayed().unwrap() {
        whole.apply(heard.into_input());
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

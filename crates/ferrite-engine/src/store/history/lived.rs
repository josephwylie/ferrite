//! A Thread opened from its pages goes on living: whatever it hears then and
//! whatever older pages load, it shows what a replay of the whole log that
//! went on to hear the same shows.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::time::Duration;

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentKey, ExecutionEvent, Subject,
};
use ferrite_core::clock::{self, ThreadFixture};
use ferrite_core::progress::ProgressEvent;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::page::PageAt;
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::{Input, Status};
use ferrite_core::{SessionEvent, ThreadId, ToolResult, TurnOutcome};

use super::check::{roster, Report};
use super::tests::World;
use super::{Cuts, History};
use crate::store::compat_tests::scratch;
use crate::store::revive_tests::Rng;
use crate::store::Store;

/// What happens to a Thread. One is opened where the first `Open` stands: the
/// lines before are its log then, and those after are heard live.
#[derive(Clone)]
enum Step {
    Line(String),
    Open,
    /// A Session starts, or starts again after a crash. No line says so.
    Connect,
    /// The reader scrolls back by one page of the Subject at this place.
    Load(usize),
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Line(line) => write!(f, "{}", line.trim_end()),
            Self::Open => write!(f, "-- open"),
            Self::Connect => write!(f, "-- connect"),
            Self::Load(at) => write!(f, "-- load {at}"),
        }
    }
}

/// The ways one log is cut: how long a piece is, and a page. Only the small
/// pages are held under limits too: a page is never longer than those.
const WAYS: [(u64, u64); 4] = [(1, 1), (300, 1), (300, 2_000), (2_000, 9_000)];

fn few() -> ActivityLimits {
    ActivityLimits {
        max_children: 3,
        blocks_per_subject: 12,
        content_bytes_per_subject: 64 * 1024,
        dedup_ids_per_subject: 256,
    }
}

/// One Activity opened from pages.
struct Paged {
    cuts: Cuts,
    limits: ActivityLimits,
    history: History,
    /// How long the log was when `history` read it.
    read: usize,
    activity: Activity,
    /// For each Subject scrolled back in, how many of its rows were not here
    /// then. Whatever it hears later, no more than those may be missing.
    missing: BTreeMap<Subject, usize>,
}

impl Paged {
    fn limited(&self) -> bool {
        self.limits.blocks_per_subject < usize::MAX
    }

    fn load(&mut self, log: &Log, subject: &Subject) -> bool {
        let Some(at) = self.activity.next_page(subject) else {
            return false;
        };
        if self.read != log.len {
            (self.history, self.read) = (log.history(self.cuts), log.len);
        }
        match self.history.page(subject, at).unwrap() {
            Some(page) => {
                assert!(!self.activity.prepend(page).rejected, "the page joins");
                if at != PageAt::Newest {
                    self.missing.insert(subject.clone(), usize::MAX);
                }
            }
            // What came since joined the history on both sides of the place.
            None => {
                self.activity.let_go(subject);
                self.missing.remove(subject);
                let newest = self.history.page(subject, PageAt::Newest).unwrap();
                let newest = newest.unwrap_or_else(|| panic!("no page of {subject:?}"));
                assert!(!self.activity.prepend(newest).rejected, "it starts over");
                if let Some(at) = self.activity.next_page(subject) {
                    let older = self.history.page(subject, at).unwrap();
                    assert!(older.is_some(), "the log has {at:?}");
                }
            }
        }
        true
    }
}

struct Log {
    path: PathBuf,
    len: usize,
}

impl Log {
    fn write(&mut self, line: &str) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.path)
            .unwrap();
        file.write_all(line.as_bytes()).unwrap();
        self.len += line.len();
    }

    fn history(&self, cuts: Cuts) -> History {
        let file = std::fs::File::open(&self.path).unwrap();
        History::read(ThreadId::new(1), file, cuts).unwrap()
    }
}

/// The first thing an opened Activity shows otherwise.
struct Differs {
    what: String,
    detail: String,
}

/// `input` as its Subject takes it.
fn said(input: &Input) -> Input {
    match input.clone() {
        Input::Event(SessionEvent::Activity(
            ActivityEvent::MainContent { event, .. }
            | ActivityEvent::Content { event, .. }
            | ActivityEvent::HistoryContent { event, .. },
        )) if !matches!(event, ExecutionEvent::Retract { .. }) => event.into_input(),
        input => input,
    }
}

/// The calls a Thread runs. One that a Connect cut off ran in a Session that
/// is gone: the next can say how it went, and nothing else of it.
#[derive(Default)]
struct Calls {
    running: BTreeSet<String>,
    cut_off: BTreeSet<String>,
}

impl Calls {
    fn connect(&mut self) {
        self.cut_off.append(&mut self.running);
    }

    /// Whether a Session can say `input`.
    fn hear(&mut self, input: &Input) -> bool {
        let Input::Event(event) = said(input) else {
            return true;
        };
        match event {
            SessionEvent::ToolCompleted { id, result, .. }
                if !matches!(result, ToolResult::Background { .. }) =>
            {
                self.running.remove(&id);
                self.cut_off.remove(&id);
                true
            }
            SessionEvent::ToolStarted { id, .. } => {
                let runs = !self.cut_off.contains(&id);
                if runs {
                    self.running.insert(id);
                }
                runs
            }
            SessionEvent::ToolCompleted { id, .. }
            | SessionEvent::ToolOutputDelta { id, .. }
            | SessionEvent::FileChanges { id, .. }
            | SessionEvent::ToolDenied { id }
            | SessionEvent::Progress {
                event: ProgressEvent::Tool { id, .. },
            } => !self.cut_off.contains(&id),
            _ => true,
        }
    }
}

/// A Thread replayed whole, and others opened from its pages, all living on.
struct Lives {
    log: Log,
    /// Without limits, then with few.
    whole: [Activity; 2],
    paged: Vec<Paged>,
    calls: Calls,
    clock: ThreadFixture,
}

impl Lives {
    fn open(log: Log, calls: Calls) -> Self {
        let clock = ThreadFixture::install(chrono::Local::now());
        let limits = [ActivityLimits::NONE, few()];
        let any = log.history(Cuts { page: 1, piece: 1 });
        let paged = WAYS.iter().flat_map(|&(piece, page)| {
            let (log, held) = (&log, if page == 1 { 2 } else { 1 });
            limits.into_iter().take(held).map(move |limits| {
                let cuts = Cuts { page, piece };
                let history = log.history(cuts);
                let activity = Activity::open(limits, history.opening().unwrap());
                let read = log.len;
                Paged {
                    cuts,
                    limits,
                    history,
                    read,
                    activity,
                    missing: BTreeMap::new(),
                }
            })
        });
        Self {
            paged: paged.collect(),
            whole: limits.map(|limits| any.replay(limits).unwrap()),
            log,
            calls,
            clock,
        }
    }

    /// A Session starts. Answers whose turn that cut off.
    fn connect(&mut self) -> Vec<Subject> {
        let mut turns = self.subjects();
        turns.retain(|subject| {
            let view = self.whole[0].view().subject(subject).expect("known");
            matches!(
                view.transcript().status(),
                Status::Streaming | Status::Blocked
            )
        });
        self.calls.connect();
        for activity in self.all() {
            activity.apply(ActivityInput::Connect { generation: 1 });
        }
        turns
    }

    fn all(&mut self) -> impl Iterator<Item = &mut Activity> {
        let paged = self.paged.iter_mut().map(|paged| &mut paged.activity);
        self.whole.iter_mut().chain(paged)
    }

    /// Hear `line` live, and log it as the Engine would.
    fn hear(&mut self, line: &str) {
        let record: LogRecord = serde_json::from_str(line).unwrap();
        let Some(input) = record.input() else {
            return self.log.write(line);
        };
        if self.replays_otherwise(&input) || !self.calls.hear(&input) {
            return;
        }
        self.clock.advance(Duration::from_millis(1));
        let at = clock::instant();
        let live = match input.clone() {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::Observe {
                generation: 1,
                event,
                at,
            },
            input => ActivityInput::Main { input, at },
        };
        let told = self.whole[0].apply(live.clone());
        for activity in self.all().skip(1) {
            activity.apply(live.clone());
        }
        if let Input::Event(
            SessionEvent::ConversationReset { .. }
            | SessionEvent::Activity(ActivityEvent::Alias { .. }),
        ) = &input
        {
            // One history ends, or two become one in another order.
            self.paged
                .iter_mut()
                .for_each(|paged| paged.missing.clear());
        }
        let logged = !matches!(live, ActivityInput::Observe { .. }) || !told.accepted.is_empty();
        if let Some(record) = LogRecord::of(&input, told.completed_tool_duration) {
            if logged {
                let line = serde_json::to_string(&record).unwrap();
                self.log.write(&(line + "\n"));
            }
        }
    }

    /// Whether the Thread replayed whole under limits says what the one
    /// without does of all it still shows. What a row it let go did to
    /// others it cannot, and then the pages have no one answer to give.
    fn limits_agree(&self, subjects: &[Subject]) -> bool {
        let [whole, few] = &self.whole;
        let mut report = Report::default();
        for subject in subjects {
            if few
                .view()
                .subject(subject)
                .is_some_and(|view| view.retained())
            {
                report.shows([whole, few, few], subject, None);
            }
        }
        report.differences.is_empty()
    }

    /// Whether a live Thread that has all of its log takes `input` otherwise
    /// than a replay of the log does. The pages can only show the replay's.
    fn replays_otherwise(&self, input: &Input) -> bool {
        let Input::Event(SessionEvent::Activity(event)) = input else {
            return false;
        };
        let view = self.whole[0].view();
        let known = |key: &AgentKey| view.subject(&Subject::Subagent(key.clone())).is_some();
        match event {
            // Only a live Thread knows that the operator's turn runs on.
            ActivityEvent::BackgroundTurnEnded { .. } => view.main_operator_turn(),
            // A replay meets no Subagent by these.
            ActivityEvent::Status { key, .. }
            | ActivityEvent::CompletionObservation {
                subject: Subject::Subagent(key),
                ..
            } => !known(key),
            // A second join ends again what the first one did, by another end.
            ActivityEvent::Alias { from, to } => {
                let names = |key: &AgentKey| {
                    let now = view.canonical_subject(&Subject::Subagent(key.clone()));
                    let names = view.invocations();
                    names.filter(|(_, agent)| agent.subject() == now).count()
                };
                known(from) && known(to) && names(from).max(names(to)) > 1
            }
            _ => false,
        }
    }

    /// The turn of `subject` that a Connect cut off is told to be over. With
    /// no such line a replay of the log takes the next prompt for a steer,
    /// in a Thread that has all of it too.
    fn end_turn(&mut self, subject: Subject) {
        let outcome = TurnOutcome::Interrupted;
        let event = match subject {
            Subject::Main => SessionEvent::TurnEnded {
                outcome,
                cost_usd: None,
            },
            Subject::Subagent(key) => SessionEvent::Activity(ActivityEvent::Content {
                key,
                id: None,
                event: ExecutionEvent::TurnEnded {
                    outcome,
                    cost_usd: None,
                },
            }),
        };
        let line = LogRecord::of(&Input::Event(event), None).expect("a line of a log");
        self.hear(&(serde_json::to_string(&line).unwrap() + "\n"));
    }

    fn subjects(&self) -> Vec<Subject> {
        let known: BTreeSet<_> = self.whole[0]
            .view()
            .invocations()
            .map(|(_, agent)| agent.subject())
            .collect();
        [Subject::Main].into_iter().chain(known).collect()
    }

    fn load(&mut self, at: usize) {
        let subjects = self.subjects();
        let subject = &subjects[at % subjects.len()];
        for paged in &mut self.paged {
            paged.load(&self.log, subject);
        }
    }

    fn compare(&mut self, whence: &str) -> Result<(), Differs> {
        for activity in self.all() {
            activity.apply(ActivityInput::DrainHighlights);
        }
        let subjects = self.subjects();
        if !self.limits_agree(&subjects) {
            self.paged.retain(|paged| !paged.limited());
        }
        for paged in &mut self.paged {
            let mut report = Report::default();
            let least = &self.whole[usize::from(paged.limited())];
            let whole = &self.whole[0];
            report.states("roster", roster(whole), roster(&paged.activity));
            for subject in &subjects {
                report.shows([whole, least, &paged.activity], subject, None);
                if let Some(missing) = paged.missing.get_mut(subject) {
                    let rows = [whole, &paged.activity].map(|activity| {
                        let view = activity.view().subject(subject).expect("compared");
                        view.transcript().blocks().len()
                    });
                    let now = rows[0].saturating_sub(rows[1]);
                    if now > *missing {
                        report.differ("rows loaded by scrolling back went".into(), *missing, now);
                    }
                    *missing = now;
                }
            }
            if let Some(first) = report.differences.into_iter().next() {
                return Err(Differs {
                    what: first.what,
                    detail: format!(
                        "{whence}, {:?}, {} Blocks at most\n{}",
                        paged.cuts, paged.limits.blocks_per_subject, first.detail
                    ),
                });
            }
        }
        Ok(())
    }
}

/// Live through `steps` in every way, then load all there is. `steps` start
/// with the log's header.
fn live(steps: &[Step]) -> Result<(), Differs> {
    let open = steps
        .iter()
        .position(|step| matches!(step, Step::Open))
        .expect("a Thread that opens");
    let dir = scratch("lived");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("log.jsonl");
    std::fs::write(&path, "").unwrap();
    let mut log = Log { path, len: 0 };
    let mut calls = Calls::default();
    for step in &steps[..open] {
        let Step::Line(line) = step else {
            continue;
        };
        // The header is no record.
        let record = serde_json::from_str::<LogRecord>(line).ok();
        if let Some(input) = record.and_then(|record| record.input()) {
            calls.hear(&input);
        }
        log.write(line);
    }
    let mut lives = Lives::open(log, calls);
    lives.compare("as it opens")?;
    for (at, step) in steps.iter().enumerate().skip(open + 1) {
        match step {
            Step::Line(line) => lives.hear(line),
            Step::Open => {}
            Step::Connect => {
                let turns = lives.connect();
                lives.compare(&format!("after step {at}, {step}"))?;
                turns
                    .into_iter()
                    .for_each(|subject| lives.end_turn(subject));
            }
            Step::Load(at) => lives.load(*at),
        }
        let quiet = matches!(step, Step::Line(_));
        if !quiet || !matches!(steps.get(at + 1), Some(Step::Line(_))) {
            lives.compare(&format!("after step {at}, {step}"))?;
        }
    }
    for subject in lives.subjects() {
        for paged in &mut lives.paged {
            let view = paged.activity.view().subject(&subject).expect("known");
            if view.transcript().earlier_dropped() && paged.activity.next_page(&subject).is_none() {
                paged.activity.let_go(&subject);
                paged.missing.remove(&subject);
            }
            while paged.load(&lives.log, &subject) {}
        }
        lives.compare(&format!("with every page of {subject:?}"))?;
    }
    Ok(())
}

/// `live`, with a panic as one more way to differ.
fn outcome(steps: &[Step]) -> Option<Differs> {
    catch_unwind(AssertUnwindSafe(|| live(steps)))
        .unwrap_or_else(|panic| {
            let text = panic.downcast_ref::<String>().cloned();
            let text = text.or_else(|| panic.downcast_ref::<&str>().map(|it| it.to_string()));
            let what = format!("panic: {}", text.unwrap_or_default());
            let detail = String::new();
            Err(Differs { what, detail })
        })
        .err()
}

/// The fewest of `steps` that still differ in `what`.
fn shrink(mut steps: Vec<Step>, what: &str) -> Vec<Step> {
    let mut size = steps.len() / 2;
    while size > 0 {
        let (mut at, before) = (1, steps.len());
        while at < steps.len() {
            let mut fewer = steps.clone();
            fewer.drain(at..(at + size).min(steps.len()));
            let opens = fewer.iter().any(|step| matches!(step, Step::Open));
            if opens && outcome(&fewer).is_some_and(|it| it.what == what) {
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

/// A made-up Thread of seed `seed`, opened somewhere in it.
fn made_up(seed: u64) -> Vec<Step> {
    let store = Store::open(scratch("made-up")).unwrap();
    let id = World::write(&store, seed, 1 + seed as usize % 9);
    let log = std::fs::read_to_string(store.log_path(id)).unwrap();
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let lines: Vec<&str> = log.split_inclusive('\n').collect();
    let open = 1 + rng.below(lines.len() as u64 - 1) as usize;
    let mut steps = Vec::new();
    for (at, line) in lines.into_iter().enumerate() {
        if at == open {
            steps.push(Step::Open);
            steps.extend((0..rng.below(4)).map(|_| Step::Load(rng.below(5) as usize)));
            steps.push(Step::Connect);
        }
        steps.push(Step::Line(line.to_owned()));
        if at >= open {
            match rng.below(40) {
                0..=3 => steps.push(Step::Load(rng.below(5) as usize)),
                4 => steps.push(Step::Connect),
                _ => {}
            }
        }
    }
    steps
}

/// Live through each seed's Thread. Each kind of difference is told once, by
/// the fewest steps that still show it.
fn every_seed_lives(seeds: std::ops::Range<u64>) {
    let mut kinds: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for seed in seeds {
        if let Some(differs) = outcome(&made_up(seed)) {
            kinds.entry(differs.what).or_insert((0, seed)).0 += 1;
        }
    }
    let told: Vec<String> = kinds
        .iter()
        .map(|(what, (seeds, first))| {
            let steps = shrink(made_up(*first), what);
            let detail = outcome(&steps).map(|it| it.detail).unwrap_or_default();
            let steps: Vec<_> = steps.iter().map(Step::to_string).collect();
            format!(
                "==== {what}: {seeds} seeds, the first {first}\n{}\n{detail}",
                steps.join("\n")
            )
        })
        .collect();
    std::panic::set_hook(hook);
    assert!(told.is_empty(), "{}", told.join("\n\n"));
}

#[test]
fn a_thread_opened_from_pages_lives_as_one_replayed_whole() {
    every_seed_lives(0..10);
}

/// The same property over more seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn a_thread_opened_from_pages_lives_as_one_replayed_whole_across_many_seeds() {
    every_seed_lives(0..500);
}

/// A Thread told step by step.
struct Story(Vec<Step>);

impl Story {
    fn new() -> Self {
        let store = Store::open(scratch("story")).unwrap();
        let binding = ferrite_core::checkout::WorkspaceBinding::Main {
            checkout: "/fixture/repo".into(),
        };
        let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
        writer.flush_fully().unwrap();
        let log = std::fs::read_to_string(store.log_path(id)).unwrap();
        Self(
            log.split_inclusive('\n')
                .map(|line| Step::Line(line.into()))
                .collect(),
        )
    }

    fn input(mut self, input: Input) -> Self {
        let line = LogRecord::of(&input, None).expect("a line of a log");
        let line = serde_json::to_string(&line).unwrap() + "\n";
        self.0.push(Step::Line(line));
        self
    }

    fn main(self, id: Option<&str>, event: ExecutionEvent) -> Self {
        let id = id.map(str::to_owned);
        self.activity(ActivityEvent::MainContent { id, event })
    }

    fn agent(self, id: Option<&str>, event: ExecutionEvent) -> Self {
        let id = id.map(str::to_owned);
        let key = named("agent");
        self.activity(ActivityEvent::Content { key, id, event })
    }

    fn activity(self, event: ActivityEvent) -> Self {
        self.input(Input::Event(SessionEvent::Activity(event)))
    }

    fn prompt(self, text: &str) -> Self {
        self.input(Input::Prompt(text.into()))
            .input(Input::PromptObservation {
                sent_at: "7:31 pm".into(),
                prompt_id: Some(text.into()),
            })
    }

    fn says(self, item: &str) -> Self {
        let text = item.to_owned();
        self.main(Some(item), ExecutionEvent::TextDelta { text })
    }

    fn turns(self, count: usize) -> Self {
        (0..count).fold(self, |story, at| {
            story
                .prompt(&format!("ask {at}"))
                .says(&format!("answer {at}"))
        })
    }

    fn then(mut self, steps: impl IntoIterator<Item = Step>) -> Self {
        self.0.extend(steps);
        self
    }

    /// It shows at each point what a Thread replayed whole and kept live does.
    #[track_caller]
    fn lives(self) {
        if let Err(differs) = live(&self.0) {
            panic!("{}: {}", differs.what, differs.detail);
        }
    }
}

fn named(agent: &str) -> AgentKey {
    AgentKey::new(Provider::Claude, "root", agent)
}

fn started(call: &str) -> ExecutionEvent {
    ExecutionEvent::ToolStarted {
        id: call.into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "ls" }),
    }
}

#[test]
fn rows_loaded_by_scrolling_back_stay_after_the_next_event() {
    Story::new()
        .turns(20)
        .then([Step::Open, Step::Connect])
        .then((0..15).map(|_| Step::Load(0)))
        .says("live")
        .then((0..2).map(|_| Step::Load(0)))
        .lives();
}

#[test]
fn rows_loaded_by_scrolling_back_stay_as_code_gets_its_colours() {
    let text = "```rust\nlet x = 1;\n```\n".to_owned();
    Story::new()
        .prompt("ask for code")
        .main(Some("code"), ExecutionEvent::TextDelta { text })
        .turns(10)
        .then([Step::Open, Step::Connect])
        .then((0..15).map(|_| Step::Load(0)))
        .lives();
}

#[test]
fn a_rewind_to_a_prompt_loaded_by_scrolling_back_leaves_what_came_before_it() {
    let text = "whole".to_owned();
    let prompt = "ask 2".to_owned();
    Story::new()
        .turns(5)
        .then([Step::Open, Step::Connect])
        .then((0..4).map(|_| Step::Load(0)))
        .input(Input::Rewind { prompt, dropped: 3 })
        .prompt("again")
        .says("part")
        .main(Some("part"), ExecutionEvent::TextSnapshot { text })
        .lives();
}

#[test]
fn a_message_that_a_rewind_dropped_unloaded_shows_when_told_again() {
    let text = "told again".to_owned();
    let prompt = "ask 2".to_owned();
    Story::new()
        .turns(5)
        .then([Step::Open, Step::Connect])
        .input(Input::Rewind { prompt, dropped: 3 })
        .prompt("again")
        .main(Some("answer 3"), ExecutionEvent::TextSnapshot { text })
        .lives();
}

#[test]
fn a_subagents_call_that_a_crash_cut_off_has_ended_when_its_page_loads() {
    Story::new()
        .prompt("ask")
        .agent(Some("call"), started("call"))
        .then([Step::Open, Step::Connect, Step::Load(1)])
        .lives();
}

#[test]
fn a_subagent_goes_on_while_no_page_of_it_is_loaded() {
    let (outcome, cost_usd) = (TurnOutcome::Completed, None);
    Story::new()
        .prompt("ask")
        .agent(
            None,
            ExecutionEvent::Prompt {
                text: "look".into(),
            },
        )
        .then([Step::Open, Step::Connect])
        .agent(
            Some("found"),
            ExecutionEvent::TextDelta {
                text: "found".into(),
            },
        )
        .agent(None, ExecutionEvent::TurnEnded { outcome, cost_usd })
        .lives();
}

#[test]
fn a_message_sent_again_from_a_page_not_loaded_shows_once() {
    let text = ExecutionEvent::Text {
        text: "hello".into(),
    };
    Story::new()
        .prompt("ask")
        .main(Some("hello"), text.clone())
        .prompt("ask more")
        .then([Step::Open, Step::Connect])
        .main(Some("hello"), text)
        .then([Step::Load(0)])
        .lives();
}

#[test]
fn a_message_told_whole_from_a_page_not_loaded_shows_once() {
    let text = "hello, all of it".to_owned();
    Story::new()
        .prompt("ask")
        .says("hello")
        .prompt("ask more")
        .then([Step::Open, Step::Connect])
        .main(Some("hello"), ExecutionEvent::TextSnapshot { text })
        .then([Step::Load(0)])
        .lives();
}

#[test]
fn a_message_taken_back_before_the_thread_opened_stays_gone() {
    let text = "hello".to_owned();
    let ids = vec!["hello".to_owned()];
    Story::new()
        .prompt("ask")
        .says("hello")
        .main(None, ExecutionEvent::Retract { ids })
        .prompt("ask more")
        .then([Step::Open, Step::Connect])
        .main(Some("hello"), ExecutionEvent::TextDelta { text })
        .lives();
}

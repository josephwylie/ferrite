//! What a caller of pages does: an Activity that lives on, and above it the
//! older pages scrolled back to, read again whenever a later line lands in
//! them. A prototype of the view's side, for the check to live through.

use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityEvent, ActivityInput, ActivityLimits, AgentKey, AgentStatus, Rows, Subject,
    ToolTiming,
};
use ferrite_core::thread_log::page::{PageAt, Place};
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;

use super::History;

/// What reaching back cost.
#[derive(Debug, Default, Clone)]
pub struct Cost {
    pub shown_first: Vec<Duration>,
    pub shown_again: Vec<Duration>,
    pub read_again: Vec<Duration>,
    pub recut: usize,
    pub folded: Vec<Duration>,
    pub indexed: Vec<Duration>,
}

pub struct Reader {
    pub history: History,
    pub activity: Activity,
    /// For each Subject, the older pages scrolled back to, newest first.
    /// They end where the Activity starts.
    pub older: BTreeMap<Subject, Vec<Rows>>,
    /// How long the log was when each Subject last showed its newest page.
    shown: BTreeMap<Subject, Place>,
    /// How many Subagents may hold rows while none of them needs to.
    most: usize,
    /// How many Blocks the live end may hold before it is cut again.
    rows: usize,
    /// How long each call took that ended with no result. No line says so.
    pub took: BTreeMap<String, ToolTiming>,
    pub cost: Cost,
}

/// The Subagents `event` says something of.
fn names(input: &ActivityInput) -> Vec<&AgentKey> {
    let event = match input {
        ActivityInput::Observe { event, .. } => event,
        ActivityInput::Main {
            input: Input::Event(SessionEvent::Activity(event)),
            ..
        } => event,
        _ => return Vec::new(),
    };
    match event {
        ActivityEvent::Content { key, .. }
        | ActivityEvent::HistoryContent { key, .. }
        | ActivityEvent::Status { key, .. }
        | ActivityEvent::Detached { key }
        | ActivityEvent::CompletionObservation {
            subject: Subject::Subagent(key),
            ..
        } => vec![key],
        ActivityEvent::Alias { from, to } => vec![from, to],
        _ => Vec::new(),
    }
}

impl Reader {
    pub fn open(history: History, limits: ActivityLimits) -> io::Result<Self> {
        // The fold drops nothing: a row that falls away takes with it what
        // later lines need of it. A page begins where nothing does, so past
        // the limits the newest page is shown again.
        let (most, rows) = (limits.max_children, limits.blocks_per_subject);
        let activity = Activity::open(ActivityLimits::NONE, history.opening()?);
        Ok(Self {
            shown: [(Subject::Main, history.end())].into(),
            history,
            activity,
            older: BTreeMap::new(),
            most,
            rows,
            took: BTreeMap::new(),
            cost: Cost::default(),
        })
    }

    /// Hear `input` live, before it is logged. A Subagent that shows nothing
    /// shows its newest page first: the fold keeps nothing of one that does
    /// not.
    pub fn hear(
        &mut self,
        input: ActivityInput,
    ) -> io::Result<ferrite_core::activity::ActivityUpdate> {
        let named: Vec<_> = names(&input).into_iter().cloned().collect();
        for key in named {
            let subject = self.now(&Subject::Subagent(key));
            let view = self.activity.view().subject(&subject);
            if view.is_some_and(|view| !view.retained()) {
                let began = Instant::now();
                self.show(&subject)?;
                self.cost.shown_first.push(began.elapsed());
            }
        }
        let began = Instant::now();
        let update = self.activity.apply(input);
        self.cost.folded.push(began.elapsed());
        for subject in &update.changed {
            self.time(subject);
        }
        Ok(update)
    }

    /// The log holds all the Activity heard. Read again what that changed.
    pub fn logged(&mut self) -> io::Result<()> {
        let began = Instant::now();
        self.history.catch_up()?;
        self.cost.indexed.push(began.elapsed());
        let shown = std::mem::take(&mut self.shown);
        for (subject, read) in shown {
            let now = self.now(&subject);
            if self.activity.view().subject(&now).is_some() {
                let last = self.shown.entry(now).or_insert(read);
                *last = read.min(*last);
            }
        }
        let mut retained = self.subjects();
        retained.retain(|subject| self.activity.starts_at(subject).is_some());
        // Main is one of them.
        let over = retained.len().saturating_sub(self.most.saturating_add(1));
        let idle = |subject: &Subject| {
            let view = self.activity.view().subject(subject).expect("held");
            *subject != Subject::Main
                && !self.older.contains_key(subject)
                && !(view.fresh() && view.status() == AgentStatus::Working)
        };
        let idle: Vec<_> = retained
            .iter()
            .filter(|it| idle(it))
            .take(over)
            .cloned()
            .collect();
        for subject in idle {
            self.hide(&subject);
        }
        for subject in retained {
            let Some(start) = self.activity.starts_at(&subject) else {
                continue;
            };
            let read = *self
                .shown
                .entry(subject.clone())
                .or_insert(self.history.end());
            let view = self.activity.view().subject(&subject).expect("held");
            let recut = view.transcript().blocks().len() > self.rows
                && self.history.newest_start(&subject) > start;
            self.cost.recut += usize::from(recut);
            if recut || !self.history.goes_on_from(&subject, start, read) {
                let began = Instant::now();
                self.show(&subject)?;
                self.cost.shown_again.push(began.elapsed());
            }
        }
        let mut older: BTreeMap<Subject, Vec<Rows>> = BTreeMap::new();
        for (subject, rows) in std::mem::take(&mut self.older) {
            older.entry(self.now(&subject)).or_default().extend(rows);
        }
        for (subject, rows) in older {
            if self.activity.view().subject(&subject).is_some() {
                self.tile(subject, rows)?;
            }
        }
        Ok(())
    }

    /// A Session starts. The caller logs it.
    pub fn connect(&mut self, generation: u64) {
        self.activity.apply(ActivityInput::Connect { generation });
        for subject in self.subjects() {
            self.time(&subject);
        }
    }

    fn now(&self, subject: &Subject) -> Subject {
        self.activity.view().canonical_subject(subject)
    }

    pub fn subjects(&self) -> Vec<Subject> {
        let view = self.activity.view();
        let mut subjects: Vec<_> = view
            .invocations()
            .map(|(_, agent)| agent.subject())
            .collect();
        subjects.push(Subject::Main);
        subjects.sort();
        subjects.dedup();
        subjects
    }

    pub fn show(&mut self, subject: &Subject) -> io::Result<()> {
        let page = self.history.page(subject, PageAt::Newest)?;
        let page = page.expect("a page of a Subject the log names");
        self.time(subject);
        self.activity.show(page);
        self.shown.insert(subject.clone(), self.history.end());
        Ok(())
    }

    /// Cover again all that `rows` did, up to where the Activity starts: with
    /// those that still stand, and pages for the rest.
    fn tile(&mut self, subject: Subject, rows: Vec<Rows>) -> io::Result<()> {
        let first = rows.iter().map(|rows| rows.start).min();
        let (Some(mut end), Some(first)) = (self.activity.starts_at(&subject), first) else {
            return Ok(());
        };
        let first = self.history.start_before(&subject, first);
        let mut standing: BTreeMap<Place, Rows> = rows
            .into_iter()
            .filter(|rows| rows.subject == subject && self.history.is_current(rows))
            .filter_map(|rows| Some((rows.end?, rows)))
            .collect();
        let mut tiles = Vec::new();
        while end > first {
            let rows = match standing.remove(&end) {
                Some(rows) => rows,
                None => {
                    let began = Instant::now();
                    let page = self.history.page(&subject, PageAt::Before(end))?;
                    let mut rows = page.expect("the Activity starts at a page").rows().unwrap();
                    // Do not read again what still stands.
                    let next = standing.range(..end).next_back().map(|(at, _)| *at);
                    if let Some(next) = next.filter(|next| *next > rows.start) {
                        let page = self.history.span(&subject, next, Some(end))?;
                        rows = page.expect("both are places").rows().unwrap();
                    }
                    self.cost.read_again.push(began.elapsed());
                    rows
                }
            };
            end = rows.start;
            tiles.push(rows);
        }
        self.older.insert(subject, tiles);
        Ok(())
    }

    /// Keep how long the calls of `subject` took, for when it holds no rows.
    fn time(&mut self, subject: &Subject) {
        let view = self.activity.view().subject(subject);
        for (call, timing) in view.iter().flat_map(|view| view.tool_timings()) {
            if matches!(timing, ToolTiming::Done(_)) {
                self.took.insert(call.clone(), *timing);
            }
        }
    }

    /// Hold no rows of the Subagent `subject` any more, unless a clock runs on
    /// one of them.
    pub fn hide(&mut self, subject: &Subject) {
        self.time(subject);
        let view = self
            .activity
            .view()
            .subject(subject)
            .expect("a Subject it knows");
        let mut timings = view.tool_timings().values();
        let runs = timings.any(|timing| matches!(timing, ToolTiming::Running(_)));
        if *subject != Subject::Main && !runs {
            self.activity.hide(subject);
            self.older.remove(subject);
            self.shown.remove(subject);
        }
    }

    /// Scroll back by one page. `false` where the conversation begins.
    pub fn scroll_back(&mut self, subject: &Subject) -> io::Result<bool> {
        let subject = self.now(subject);
        let Some(start) = self.activity.starts_at(&subject) else {
            self.show(&subject)?;
            return Ok(true);
        };
        let older = self.older.entry(subject.clone()).or_default();
        let end = older.last().map_or(start, |rows| rows.start);
        let page = self.history.page(&subject, PageAt::Before(end))?;
        if end == Place::at(0) {
            return Ok(false);
        }
        let page = page.unwrap_or_else(|| panic!("no page of {subject:?} before {end:?}"));
        older.push(page.rows().expect("rows of a Subject it names"));
        Ok(true)
    }
}

/// Open the first `share` of a log under today's limits, scroll every Subject
/// back by `pages`, then hear the rest live, line by line. Prints counts and
/// times, never content. `copy` is where the growing log is written.
pub fn live_through(
    log: &std::path::Path,
    copy: &std::path::Path,
    share: f64,
    pages: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{BufRead, Write};
    let mut lines = std::io::BufReader::new(std::fs::File::open(log)?);
    let whole = std::fs::metadata(log)?.len();
    let mut out = std::fs::File::create(copy)?;
    let (mut line, mut written) = (Vec::new(), 0);
    while written < (whole as f64 * share) as u64 && lines.read_until(b'\n', &mut line)? > 0 {
        out.write_all(&line)?;
        written += line.len() as u64;
        line.clear();
    }
    let file = std::fs::File::open(copy)?;
    let began = Instant::now();
    let history = History::read(ferrite_core::ThreadId::new(0), file, super::CUTS)?;
    println!(
        "indexed         {:.1} MB in {:?}",
        written as f64 / 1e6,
        began.elapsed()
    );
    let began = Instant::now();
    let mut reader = Reader::open(history, ActivityLimits::default())?;
    println!("opened          in {:?}", began.elapsed());
    for subject in reader.subjects().into_iter().filter(|_| pages > 0) {
        for _ in 0..pages {
            reader.scroll_back(&subject)?;
        }
    }
    reader.connect(1);
    let mut heard = 0;
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let record: ferrite_core::thread_log::LogRecord = serde_json::from_slice(&line)?;
        let at = Instant::now();
        match record.input() {
            Some(Input::Event(SessionEvent::Activity(event))) => {
                reader.hear(ActivityInput::Observe {
                    generation: 1,
                    event,
                    at,
                })?;
            }
            Some(input) => {
                reader.hear(ActivityInput::Main { input, at })?;
            }
            None => {}
        }
        out.write_all(&line)?;
        reader.logged()?;
        heard += 1;
    }
    println!("heard           {heard} lines live, {pages} older pages of each Subject held");
    let mut cost = std::mem::take(&mut reader.cost);
    for (what, times) in [
        ("fold a line", &mut cost.folded),
        ("index a line", &mut cost.indexed),
        ("show first", &mut cost.shown_first),
        ("show again", &mut cost.shown_again),
        ("read page again", &mut cost.read_again),
    ] {
        times.sort();
        let at = |share: f64| {
            let last = times.len().saturating_sub(1) as f64;
            times
                .get((last * share) as usize)
                .copied()
                .unwrap_or_default()
        };
        println!(
            "{what:<15} {} times, median {:?}, p99 {:?}, most {:?}",
            times.len(),
            at(0.5),
            at(0.99),
            at(1.0)
        );
    }
    println!("cut again       {}", cost.recut);
    Ok(())
}

//! Proof that pages are the log: every page of a log, folded alone and then
//! joined, against one replay of the whole of it. `history-check` prints the
//! report, which holds counts, sizes and the names of what differs, never
//! what was said.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek};
use std::path::Path;
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, Subject, SubjectView, ToolTiming,
};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::PageAt;
use ferrite_core::thread_log::Record;
use ferrite_core::transcript::{Block, Body};
use ferrite_core::ThreadId;

use super::track::Piece;
use super::{History, Run, CUTS};

/// The calls that draw a row in `blocks`.
fn calls(blocks: &[Block]) -> HashSet<&str> {
    let tools = blocks.iter().filter_map(|block| match &block.body {
        Body::Tool(tool) => Some(tool.call.as_str()),
        _ => None,
    });
    tools.collect()
}

/// Everything a reader sees of one Subject that no Block holds. A call's
/// timing shows on its row, so only those of `calls` count.
///
/// Left out: `published`, how many calls so far may have moved the
/// workspace, is read for whether it moved since, never for its value;
/// `turn_started` and `turn_elapsed` read this process's clock; `revision`
/// counts what this process did.
pub(super) fn state(subject: SubjectView, calls: &HashSet<&str>) -> Vec<(&'static str, String)> {
    let mut state = standing(subject);
    state.extend(on_rows(subject, calls));
    state.extend([
        ("coverage", format!("{:?}", subject.coverage())),
        ("retained", format!("{:?}", subject.retained())),
        (
            "earlier_dropped",
            format!("{:?}", subject.transcript().earlier_dropped()),
        ),
    ]);
    state
}

/// The part of it that shows on the rows of `calls`.
fn on_rows(subject: SubjectView, calls: &HashSet<&str>) -> [(&'static str, String); 2] {
    let transcript = subject.transcript();
    let timings: BTreeMap<&String, Duration> = subject
        .tool_timings()
        .iter()
        .filter(|(call, _)| calls.contains(call.as_str()))
        // One still running tells this process's clock.
        .map(|(call, timing)| match timing {
            ToolTiming::Running(_) => (call, Duration::MAX),
            ToolTiming::Done(took) => (call, *took),
        })
        .collect();
    [
        ("timings", format!("{timings:?}")),
        (
            "background",
            format!(
                "{:?}",
                transcript
                    .background_calls()
                    .filter(|call| call.in_background())
                    .map(|call| &call.call)
                    .filter(|call| calls.contains(call.as_str()))
                    .collect::<Vec<_>>()
            ),
        ),
    ]
}

/// What a Subject says once Blocks fell away from its front, and only then.
pub(super) fn say_dropped(state: &mut [(&'static str, String)]) {
    for (name, value) in state {
        match *name {
            "earlier_dropped" => *value = "true".into(),
            "coverage" if value != "Unavailable" => *value = "Partial".into(),
            _ => {}
        }
    }
}

/// The part of it a Subject shows with none of its content loaded.
fn standing(subject: SubjectView) -> Vec<(&'static str, String)> {
    let transcript = subject.transcript();
    vec![
        ("status", format!("{:?}", subject.status())),
        ("fresh", format!("{:?}", subject.fresh())),
        ("busy", format!("{:?}", subject.busy())),
        ("last_outcome", format!("{:?}", subject.last_outcome())),
        ("transcript_status", format!("{:?}", transcript.status())),
        ("model", format!("{:?}", transcript.model())),
        ("session_id", format!("{:?}", transcript.session_id())),
        ("last_cost", format!("{:?}", transcript.last_cost())),
        ("turn_outcome", format!("{:?}", transcript.turn_outcome())),
        ("usage", format!("{:?}", transcript.usage())),
        (
            "turn_tokens",
            format!(
                "{} {}",
                transcript.turn_input_tokens(),
                transcript.turn_output_tokens()
            ),
        ),
        ("usage_details", format!("{:?}", transcript.usage_details())),
        (
            "context_details",
            format!("{:?}", transcript.context_details()),
        ),
        ("turn_diff", format!("{:?}", transcript.turn_diff())),
        ("clock", format!("{:?}", transcript.clock())),
        ("progress", format!("{:?}", transcript.progress())),
    ]
}

/// Who the Subagents are, in the order they list: the order they were
/// discovered in. That number itself (`AgentView::discovered`) counts what
/// this Activity heard, and only its order means anything.
pub(super) fn roster(activity: &Activity) -> Vec<(&'static str, String)> {
    let view = activity.view();
    let mut roster = vec![
        (
            "invocations",
            format!(
                "{:?}",
                view.invocations()
                    .map(|(call, agent)| (call, agent.key().clone()))
                    .collect::<BTreeMap<_, _>>()
            ),
        ),
        (
            "running",
            format!(
                "{:?}",
                view.running_agents()
                    .map(|(names, _)| names)
                    .collect::<Vec<_>>()
            ),
        ),
    ];
    for agent in view.children() {
        roster.push(("agent", format!("{:?} {:?}", agent.info(), agent.ran())));
        let subject = view.subject(&agent.subject()).expect("a listed agent");
        roster.extend(standing(subject));
    }
    roster
}

/// A Block with what a second fold cannot repeat taken out: its id, a run's
/// id for how far back the run began, and when this process saw work start.
fn shape(blocks: &[Block], at: usize) -> Block {
    let mut block = blocks[at].clone();
    let run = block.markdown_run.take();
    let began = run.map(|run| {
        blocks[..at]
            .iter()
            .rev()
            .take_while(|other| other.markdown_run == Some(run))
            .count()
    });
    if let Some(markdown) = &mut block.markdown {
        markdown.push_str(&format!("\0{began:?}"));
    }
    block.id = blocks[0].id;
    if let Body::Tool(tool) = &mut block.body {
        if let Some(background) = &mut tool.background {
            background.launched = ferrite_core::clock::instant();
        }
    }
    block
}

/// What differs between two Blocks that should be one.
fn difference(whole: &Block, paged: &Block) -> Option<String> {
    let mut paged = paged.clone();
    paged.id = whole.id;
    if let (Body::Tool(whole), Body::Tool(paged)) = (&whole.body, &mut paged.body) {
        if let (Some(whole), Some(paged)) = (&whole.background, &mut paged.background) {
            paged.launched = whole.launched;
        }
    }
    if *whole == paged {
        return None;
    }
    let name = |body: &Body| {
        let name = format!("{body:?}");
        let end = name
            .find(|c: char| !c.is_alphanumeric())
            .unwrap_or(name.len());
        name[..end].to_owned()
    };
    let (is, was) = (name(&paged.body), name(&whole.body));
    if is != was {
        return Some(format!("{was} drawn as {is}"));
    }
    let mut fields = Vec::new();
    if whole.body != paged.body {
        fields.push("body");
    }
    if whole.markdown != paged.markdown {
        fields.push("markdown");
    }
    if whole.at != paged.at {
        fields.push("at");
    }
    if (&whole.sent_at, &whole.prompt_id) != (&paged.sent_at, &paged.prompt_id) {
        fields.push("sent");
    }
    if whole.steer != paged.steer {
        fields.push("steer");
    }
    if whole.wake != paged.wake {
        fields.push("wake");
    }
    Some(format!("{was}: {}", fields.join(", ")))
}

/// How `shown` differs from the Blocks of `whole` from `left` on. `fell`:
/// what comes before them is gone, so a run that began there begins, in what
/// shows, where the rest of it does. Nothing else about them may differ.
pub(super) fn differences(
    whole: &[Block],
    left: usize,
    shown: &[Block],
    fell: bool,
) -> Vec<(String, Block, Block)> {
    let from = if fell { left } else { 0 };
    (0..shown.len())
        .filter_map(|at| {
            let whole = shape(&whole[from..], left - from + at);
            let paged = shape(shown, at);
            difference(&whole, &paged).map(|what| (what, whole, paged))
        })
        .collect()
}

/// One thing the pages show otherwise than the whole log does.
#[derive(Debug)]
pub struct Difference {
    /// What differs, in words that quote nothing.
    pub what: String,
    /// The two readings, for a test's failure.
    #[cfg(test)]
    pub detail: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub bytes: u64,
    pub subjects: usize,
    pub turns: usize,
    pub pages: usize,
    pub blocks: usize,
    /// The most of its own Subject's log one piece holds.
    pub longest_piece: u64,
    /// What opening the Thread costs, once it is indexed.
    pub read: Duration,
    pub folded: Duration,
    pub differences: Vec<Difference>,
}

impl Report {
    pub(super) fn differ(
        &mut self,
        what: String,
        _whole: impl fmt::Debug,
        _paged: impl fmt::Debug,
    ) {
        self.differences.push(Difference {
            what,
            #[cfg(test)]
            detail: format!("--- whole\n{_whole:#?}\n--- paged\n{_paged:#?}"),
        });
    }

    /// Compare the first `new` rows that `paged` shows of `subject` with
    /// those of `whole`, and all it says of the rest. What is not loaded yet
    /// is missing from the front, and so is what fell away to the limits,
    /// though no more of it than in `least`, one replay under those limits.
    pub(super) fn shows(
        &mut self,
        [whole, least, paged]: [&Activity; 3],
        subject: &Subject,
        new: Option<usize>,
    ) {
        let who = match subject {
            Subject::Main => "Main",
            Subject::Subagent(_) => "Subagent",
        };
        let views = [whole, paged].map(|activity| activity.view().subject(subject));
        let [Some(whole), Some(shown)] = views else {
            let knows = views.map(|view| view.is_some());
            return self.differ(format!("{who}: who knows it"), knows[0], knows[1]);
        };
        let [all, rows] = [whole, shown].map(|view| view.transcript().blocks());
        let new = new.unwrap_or(rows.len());
        // Nothing before these Blocks is left to load.
        let done = paged.next_page(subject).is_none();
        let Some(left) = all.len().checked_sub(rows.len()) else {
            let what = format!("{who}: more Blocks than the log");
            return self.differ(what, all.len(), rows.len());
        };
        self.blocks += new;
        for (what, whole, paged) in differences(all, left, &rows[..new], done) {
            self.differ(format!("{who} {what}"), whole, paged);
        }
        let calls = calls(rows);
        if !done {
            self.states(who, standing(whole), standing(shown));
            let [whole, shown] = [whole, shown].map(|view| on_rows(view, &calls).to_vec());
            return self.states(who, whole, shown);
        }
        let mut expected = state(whole, &calls);
        if left > 0 {
            say_dropped(&mut expected);
        }
        self.states(who, expected, state(shown, &calls));
        let least = least.view().subject(subject);
        let fewest = least.map_or(0, |least| least.transcript().blocks().len());
        if rows.len() < fewest {
            let what = format!("{who}: fewer Blocks than the log");
            self.differ(what, fewest, rows.len());
        }
    }

    pub(super) fn states(
        &mut self,
        who: &str,
        whole: Vec<(&'static str, String)>,
        paged: Vec<(&'static str, String)>,
    ) {
        if whole.len() != paged.len() {
            self.differ(format!("{who}: how many"), &whole, &paged);
        }
        for ((name, whole), (_, paged)) in whole.into_iter().zip(paged) {
            if whole != paged {
                self.differ(format!("{who}: {name}"), whole, paged);
            }
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mb = |bytes: u64| bytes as f64 / 1e6;
        let ms = |took: Duration| took.as_secs_f64() * 1e3;
        let kb = |bytes: u64| bytes as f64 / 1e3;
        writeln!(f, "log             {:.1} MB", mb(self.bytes))?;
        writeln!(
            f,
            "opening         read {:.1} ms, fold {:.1} ms, {} turns",
            ms(self.read),
            ms(self.folded),
            self.turns
        )?;
        writeln!(
            f,
            "pages           {} of {} Subjects, longest piece {:.0} KB",
            self.pages,
            self.subjects,
            kb(self.longest_piece)
        )?;
        writeln!(f, "Blocks compared {}", self.blocks)?;
        writeln!(f, "differences     {}", self.differences.len())?;
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for difference in &self.differences {
            *kinds.entry(&difference.what).or_default() += 1;
        }
        for (what, count) in kinds {
            writeln!(f, "  {count:>6}  {what}")?;
        }
        Ok(())
    }
}

/// A log's index, before anything else is read of it: what
/// `History::check` compares.
pub fn index(log: &Path) -> Result<(History, Duration), LoadError> {
    let began = Instant::now();
    let history = History::read(ThreadId::new(0), File::open(log)?, CUTS)?;
    Ok((history, began.elapsed()))
}

impl History {
    /// Fold every page of every Subject and compare with one whole replay.
    pub fn check(&self) -> Result<Report, LoadError> {
        let whole = self.replay(ActivityLimits::NONE)?;
        Ok(Report {
            bytes: self.outline.end.offset(),
            longest_piece: self.pieces().map(Piece::bytes).max().unwrap_or_default(),
            ..self.compare(&whole, &whole, ActivityLimits::NONE)?
        })
    }

    fn pieces(&self) -> impl Iterator<Item = &Piece> {
        let agents = self.tracks.agents.values();
        let tracks = [&self.tracks.main].into_iter().chain(agents);
        tracks.flat_map(|track| &track.pieces)
    }

    /// Every record of the log, in order.
    fn each(&self, mut heard: impl FnMut(Run, Record) -> io::Result<()>) -> io::Result<()> {
        let mut lines = BufReader::with_capacity(256 * 1024, &self.file);
        lines.rewind()?;
        let mut bytes = Vec::new();
        let mut at = lines.read_until(b'\n', &mut bytes)? as u64;
        while let Some((line, record)) = super::next::<Record>(&mut lines, &mut bytes, at)? {
            at = line.end();
            heard(line, record)?;
        }
        Ok(())
    }

    /// One replay of the whole log, as a reopen that holds `limits` does it.
    pub(super) fn replay(&self, limits: ActivityLimits) -> Result<Activity, LoadError> {
        let mut whole = Activity::new(limits);
        whole.apply(ActivityInput::Disconnect);
        let mut timings = Vec::new();
        self.each(|_, record| {
            timings.extend(record.tool_duration());
            if !record.is_bookkeeping() && !matches!(record, Record::ResumeAt { .. }) {
                whole.apply(ActivityInput::Replay(record.input()));
            }
            Ok(())
        })?;
        for (subject, call, took) in timings {
            whole.apply(ActivityInput::RestoreTimings {
                subject,
                timings: [(call, took)].into(),
            });
        }
        Ok(whole)
    }

    /// Load every page into an Activity that holds `limits`, and compare
    /// what it shows with `whole`. What falls away to the limits is gone from
    /// the front, and the rest is as it was. It keeps no fewer Blocks than
    /// `least`, one replay under those limits.
    pub(super) fn compare(
        &self,
        whole: &Activity,
        least: &Activity,
        limits: ActivityLimits,
    ) -> Result<Report, LoadError> {
        let mut report = Report::default();
        let began = Instant::now();
        let opening = self.opening()?;
        report.read = began.elapsed();
        report.turns = opening.outline().turns.len();
        let began = Instant::now();
        let mut paged = Activity::open(limits, opening);
        report.folded = began.elapsed();

        report.states("roster", roster(whole), roster(&paged));
        let mut subjects = vec![Subject::Main];
        subjects.extend(whole.view().children().iter().map(|agent| agent.subject()));
        // An agent no parent claims is known, and unlisted.
        for key in self.outline.roster.agents() {
            let subject = Subject::Subagent(key.clone());
            if !subjects.contains(&subject) {
                subjects.push(subject);
            }
        }
        report.subjects = subjects.len();
        for subject in &subjects {
            let known = paged.view().subject(subject);
            let mut held = known.map_or(0, |view| view.transcript().blocks().len());
            if held > 0 {
                report.pages += 1;
                report.shows([whole, least, &paged], subject, None);
            }
            while let Some(at) = paged.next_page(subject) {
                self.load(&mut paged, subject, at)?;
                let shown = paged.view().subject(subject).expect("known to the outline");
                let shown = shown.transcript().blocks().len();
                report.pages += 1;
                // Once every page is there, the rows of each are read again.
                let new = paged.next_page(subject).map(|_| shown - held);
                report.shows([whole, least, &paged], subject, new);
                held = shown;
            }
        }
        Ok(report)
    }

    fn load(&self, paged: &mut Activity, subject: &Subject, at: PageAt) -> Result<(), LoadError> {
        let page = self.page(subject, at)?.expect("a page of this very log");
        assert!(!paged.prepend(page).rejected, "the page asked for joins");
        Ok(())
    }
}

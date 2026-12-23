//! Proof that pages are the log: every page of a log, folded alone and then
//! joined, against one replay of the whole of it. `history-check` prints the
//! report, which holds counts, sizes and the names of what differs, never
//! what was said.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek};
use std::path::Path;
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, Subject, SubjectView, ToolTiming,
};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::Record;
use ferrite_core::transcript::{Block, Body};
use ferrite_core::ThreadId;

use super::reader::Reader;
use super::track::Piece;
use super::{History, Run, CUTS};

/// What shows on the rows of `blocks` and no Block holds: how long each call
/// took, and which run on in the background.
fn on_rows<'a>(
    blocks: impl Iterator<Item = &'a Block>,
    timing: impl Fn(&str) -> Option<ToolTiming>,
) -> [(&'static str, String); 2] {
    let tools = blocks.filter_map(|block| match &block.body {
        Body::Tool(tool) => Some(tool),
        _ => None,
    });
    let tools: Vec<_> = tools.collect();
    let timings: BTreeMap<&String, Duration> = tools
        .iter()
        .filter_map(|tool| {
            // One still running tells this process's clock.
            let took = match timing(&tool.call)? {
                ToolTiming::Running(_) => Duration::MAX,
                ToolTiming::Done(took) => took,
            };
            Some((&tool.call, took))
        })
        .collect();
    let mut background: Vec<_> = tools
        .iter()
        .filter(|tool| tool.in_background())
        .map(|tool| &tool.call)
        .collect();
    background.sort();
    [
        ("timings", format!("{timings:?}")),
        ("background", format!("{background:?}")),
    ]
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
/// Code has its colours in both: each is asked to `DrainHighlights` first.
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

/// How `shown` differs from the Blocks of `whole` from `left` on.
pub(super) fn differences(
    whole: &[Block],
    left: usize,
    shown: &[Block],
) -> Vec<(String, Block, Block)> {
    (0..shown.len())
        .filter_map(|at| {
            let whole = shape(whole, left + at);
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

    /// Compare what `reader` draws of `subject`, the older pages above the
    /// rows its Activity lives on with, with the end of what `whole` does.
    pub(super) fn stitched(&mut self, whole: &Activity, reader: &Reader, subject: &Subject) {
        let who = match subject {
            Subject::Main => "Main",
            Subject::Subagent(_) => "Subagent",
        };
        let views = [whole, &reader.activity].map(|activity| activity.view().subject(subject));
        let [Some(whole), Some(live)] = views else {
            let knows = views.map(|view| view.is_some());
            return self.differ(format!("{who}: who knows it"), knows[0], knows[1]);
        };
        self.states(who, standing(whole), standing(live));
        let Some(start) = reader.activity.starts_at(subject) else {
            return;
        };
        let coverage = [whole, live].map(|view| view.coverage());
        if coverage[0] != coverage[1] {
            self.differ(format!("{who}: coverage"), coverage[0], coverage[1]);
        }
        let older = reader.older.get(subject).map_or(&[][..], Vec::as_slice);
        let all = whole.transcript().blocks();
        let mut left = all.len();
        let parts = [live.transcript().blocks()];
        let parts = parts
            .into_iter()
            .chain(older.iter().map(|rows| &rows.blocks[..]));
        for (at, rows) in parts.enumerate() {
            let Some(before) = left.checked_sub(rows.len()) else {
                let what = format!("{who}: more Blocks than the log");
                return self.differ(what, left, rows.len());
            };
            left = before;
            self.blocks += rows.len();
            let part = if at == 0 { "live" } else { "page" };
            for (what, whole, paged) in differences(all, left, rows) {
                self.differ(format!("{who} {part} {what}"), whole, paged);
            }
        }
        let begins = older.last().map_or(start, |rows| rows.start);
        if begins.offset() == 0 && left > 0 {
            self.differ(format!("{who}: fewer Blocks than the log"), all.len(), left);
        }
        let on_whole = on_rows(all[left..].iter(), |call| {
            whole.tool_timings().get(call).copied()
        });
        let shown = older.iter().flat_map(|rows| &rows.blocks);
        let shown = shown.chain(live.transcript().blocks());
        let on_paged = on_rows(shown, |call| {
            let held = live.tool_timings().get(call);
            let read = || older.iter().find_map(|rows| rows.timings.get(call));
            held.or_else(read)
                .or_else(|| reader.took.get(call))
                .copied()
        });
        self.states(who, on_whole.to_vec(), on_paged.to_vec());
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
    pub fn check(self) -> Result<Report, LoadError> {
        let whole = self.replay()?;
        let bytes = self.end;
        let longest_piece = self.pieces().map(Piece::bytes).max().unwrap_or_default();
        Ok(Report {
            bytes,
            longest_piece,
            ..self.compare(&whole, ActivityLimits::NONE)?.1
        })
    }

    fn pieces(&self) -> impl Iterator<Item = &Piece> {
        let agents = self.index.tracks.agents.values();
        let tracks = [&self.index.tracks.main].into_iter().chain(agents);
        tracks.flat_map(|track| &track.pieces)
    }

    /// Every record of the log, in order.
    fn each(&self, mut heard: impl FnMut(Run, Record) -> io::Result<()>) -> io::Result<()> {
        let mut lines = BufReader::with_capacity(256 * 1024, &self.index.file);
        lines.rewind()?;
        let mut bytes = Vec::new();
        let mut at = lines.read_until(b'\n', &mut bytes)? as u64;
        while let Some((line, record)) = super::next::<Record>(&mut lines, &mut bytes, at)? {
            at = line.end();
            heard(line, record)?;
        }
        Ok(())
    }

    /// One replay of the whole log, as a reopen without limits does it.
    pub(super) fn replay(&self) -> Result<Activity, LoadError> {
        let mut whole = Activity::new(ActivityLimits::NONE);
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
        whole.apply(ActivityInput::DrainHighlights);
        Ok(whole)
    }

    /// Open the Thread under `limits`, read every page, and compare all it
    /// shows and all it goes on from with `whole`.
    pub(super) fn compare(
        self,
        whole: &Activity,
        limits: ActivityLimits,
    ) -> Result<(Self, Report), LoadError> {
        let mut report = Report::default();
        let mut started = std::collections::BTreeSet::new();
        self.each(|_, record| {
            let line = serde_json::to_value(&record)?;
            let event = ["observation", "event"]
                .iter()
                .fold(&line, |at, within| at.get(within).unwrap_or(at));
            if [event.get("kind"), event.get("type")]
                .iter()
                .flatten()
                .any(|kind| *kind == "tool_started")
            {
                started.extend(event["id"].as_str().map(str::to_owned));
            }
            Ok(())
        })?;
        let began = Instant::now();
        let opening = self.opening()?;
        report.read = began.elapsed();
        report.turns = opening.outline().turns.len();
        let began = Instant::now();
        drop(Activity::open(limits, opening));
        report.folded = began.elapsed();

        let mut reader = Reader::open(self, limits)?;
        report.states("roster", roster(whole), roster(&reader.activity));
        let subjects = reader.subjects();
        report.subjects = subjects.len();
        for subject in &subjects {
            if reader.activity.starts_at(subject).is_none() {
                reader.show(subject)?;
            }
            let who = if *subject == Subject::Main {
                "Main carries"
            } else {
                "Subagent carries"
            };
            let live = &reader.activity;
            let carried = [whole, live].map(|it| it.carried(subject, live, &started));
            let [expected, carried] = carried;
            report.states(who, expected, carried);
            report.pages += 1;
            while reader.scroll_back(subject)? {
                report.pages += 1;
            }
            reader.activity.apply(ActivityInput::DrainHighlights);
            report.stitched(whole, &reader, subject);
        }
        Ok((reader.history, report))
    }
}

//! Proof that pages are the log: every page of a log, folded alone and then
//! joined, against one replay of the whole of it. `history-check` prints the
//! report, which holds counts, sizes and the names of what differs, never
//! what was said.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek};
use std::path::Path;
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, ActivityView, Reader, RowKey, Subject, SubjectView,
    ToolTiming,
};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::Record;
use ferrite_core::transcript::{Block, Body};
use ferrite_core::ThreadId;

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
    let timings: BTreeMap<&String, String> = tools
        .iter()
        .filter_map(|tool| {
            let took = match timing(&tool.call)? {
                ToolTiming::Running(since) => format!("since {}", clock(since)),
                ToolTiming::Done(took) => format!("{took:?}"),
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

/// When something began. Only a test holds the clock still, so that two folds
/// of one log can agree on it.
fn clock(began: Instant) -> String {
    if cfg!(test) {
        format!("{began:?}")
    } else {
        "some time".into()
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
        (
            "turn_started",
            format!("{:?}", transcript.turn_started().map(clock)),
        ),
        ("progress", format!("{:?}", transcript.progress())),
    ]
}

/// Who the Subagents are, in the order they list: the order they were
/// discovered in. That number itself (`AgentView::discovered`) counts what
/// this Activity heard, and only its order means anything.
pub(super) fn roster(view: ActivityView) -> Vec<(&'static str, String)> {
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

/// A Block with what a second fold cannot repeat taken out: its id, and
/// a run's id for how far back the run began.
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
    block
}

type Row = (RowKey, Block);

/// The rows `reader` shows of `subject`, page by page, newest first. A Block's
/// ids mean something in its own page alone.
fn pages(reader: &Reader, subject: &Subject) -> Vec<Vec<Row>> {
    let held = reader.held().into_iter();
    let Some(held) = held.into_iter().find(|held| held.subject == *subject) else {
        return Vec::new();
    };
    let mut rows = reader.rows(subject);
    let starts = held.newest.iter().chain(&held.older).map(|span| span.start);
    let pages = starts.map(|start| {
        let at = rows.partition_point(|(key, _)| key.line() < start);
        let page = rows.split_off(at).into_iter();
        page.map(|(key, block)| (key, block.clone())).collect()
    });
    let pages: Vec<Vec<Row>> = pages.collect();
    assert!(rows.is_empty(), "{} rows of no page", rows.len());
    pages
}

/// Whether it shows all there is of `subject`.
fn reaches_back(reader: &Reader, subject: &Subject) -> bool {
    let held = reader.held().into_iter();
    let first = held.filter(|held| held.subject == *subject);
    let mut first = first.filter_map(|held| held.older.last().copied().or(held.newest));
    first.any(|span| span.start == Place::at(0))
}

fn who(subject: &Subject) -> &'static str {
    match subject {
        Subject::Main => "Main",
        Subject::Subagent(_) => "Subagent",
    }
}

/// Every Subject `view` lists, Main first.
pub(super) fn subjects(view: ActivityView) -> Vec<Subject> {
    let agents = view.invocations().map(|(_, agent)| agent.subject());
    let agents: BTreeSet<_> = agents.collect();
    [Subject::Main].into_iter().chain(agents).collect()
}

/// What differs between two Blocks that should be one.
fn difference(whole: &Block, paged: &Block) -> Option<String> {
    let mut paged = paged.clone();
    paged.id = whole.id;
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

    /// How `reader` says `subject` stands and what it shows of it, against
    /// what `whole` says and the last of what it shows.
    pub(super) fn subject(&mut self, whole: &Activity, reader: &Reader, subject: &Subject) {
        let who = who(subject);
        let [Some(whole), Some(live)] = [whole.view(), reader.view()].map(|it| it.subject(subject))
        else {
            return self.differ(format!("{who}: who knows it"), whole.keys(subject), "");
        };
        self.states(who, standing(whole), standing(live));
        let coverage = [whole, live].map(|view| view.coverage());
        if coverage[0] != coverage[1] {
            self.differ(format!("{who}: coverage"), coverage[0], coverage[1]);
        }
        let all = whole.transcript().blocks();
        let pages = pages(reader, subject);
        let Some(left) = self.rows(who, all, &pages) else {
            return;
        };
        if left > 0 && reaches_back(reader, subject) {
            self.differ(format!("{who}: fewer Blocks than the log"), all.len(), left);
        }
        let on_whole = on_rows(all[left..].iter(), |call| {
            whole.tool_timings().get(call).copied()
        });
        let shown = pages.iter().rev().flatten().map(|(_, block)| block);
        let on_paged = on_rows(shown, |call| reader.timing(subject, call));
        self.states(who, on_whole.to_vec(), on_paged.to_vec());
    }

    /// `pages` of `who` against the last of `all`. Answers how many of those
    /// come before.
    fn rows(&mut self, who: &str, all: &[Block], pages: &[Vec<Row>]) -> Option<usize> {
        let mut left = all.len();
        for (at, rows) in pages.iter().enumerate() {
            let Some(before) = left.checked_sub(rows.len()) else {
                let what = format!("{who}: more Blocks than the log");
                self.differ(what, left, rows.len());
                return None;
            };
            left = before;
            self.blocks += rows.len();
            let part = if at == 0 { "live" } else { "page" };
            let rows: Vec<_> = rows.iter().map(|(_, block)| block.clone()).collect();
            for (what, whole, paged) in differences(all, left, &rows) {
                self.differ(format!("{who} {part} {what}"), whole, paged);
            }
        }
        Some(left)
    }

    /// The rows `reader` shows of `subject`, and what names them, against
    /// those `reloaded`, a replay of the log, draws. A call still being
    /// written is of no line yet.
    pub(super) fn reloads(&mut self, reloaded: &Reloaded, reader: &Reader, subject: &Subject) {
        let who = who(subject);
        let Some(view) = reloaded.activity.view().subject(subject) else {
            let what = format!("{who}: a reload does not know it");
            return self.differ(what, "", subject);
        };
        let mut pages = pages(reader, subject);
        for page in &mut pages {
            page.retain(|(key, _)| reloaded.lines.contains(&key.line()));
        }
        let reloaded_as = format!("{who} reloaded");
        let Some(left) = self.rows(&reloaded_as, view.transcript().blocks(), &pages) else {
            return;
        };
        let names = &reloaded.activity.keys(subject)[left..];
        if !names.is_sorted_by(|name, next| name < next) {
            self.differ(format!("{who}: names out of row order"), names, "");
        }
        let shown: Vec<_> = pages.iter().rev().flatten().map(|(key, _)| *key).collect();
        if names != shown {
            self.differ(format!("{who}: row names"), names, shown);
        }
    }

    /// What `reader` goes on from in `subject`, against what `whole` does.
    /// `started`: the calls whose start the log has.
    fn carries(
        &mut self,
        whole: &Activity,
        reader: &Reader,
        subject: &Subject,
        started: &BTreeSet<String>,
    ) {
        let live = reader.activity();
        // The row it went on writing is no concern of one that nobody reads.
        let shown = reader.shown().contains(subject);
        let of_a_row = |name| ["summary_index", "thinking_open", "open section"].contains(&name);
        let [expected, carried] = [whole, live].map(|it| {
            let mut carried = it.carried(subject, live, started);
            carried.retain(|(name, _)| shown || !of_a_row(*name));
            carried
        });
        self.states(&format!("{} carries", who(subject)), expected, carried);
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

/// One replay of a whole log.
pub(super) struct Reloaded {
    activity: Activity,
    lines: BTreeSet<Place>,
}

impl History {
    /// Fold every page of every Subject and compare with one whole replay.
    pub fn check(&mut self) -> Result<Report, LoadError> {
        let whole = self.reload()?;
        let compared = self.compare(&whole, usize::MAX)?;
        Ok(Report {
            bytes: self.end,
            longest_piece: self.pieces().map(Piece::bytes).max().unwrap_or_default(),
            ..compared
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

    /// What a reopen makes of the log, in order: each line, by its place, then
    /// what they timed.
    pub(super) fn replayed(&self) -> io::Result<Vec<(Option<Place>, ActivityInput)>> {
        let mut inputs = vec![(None, ActivityInput::Disconnect)];
        let mut timed = Vec::new();
        self.each(|line, record| {
            timed.extend(record.tool_duration());
            if !record.is_bookkeeping() && !matches!(record, Record::ResumeAt { .. }) {
                let place = Some(Place::at(line.at));
                inputs.push((place, ActivityInput::Replay(record.input())));
            }
            Ok(())
        })?;
        inputs.extend(timed.into_iter().map(|(subject, call, took)| {
            let timings = [(call, took)].into();
            (None, ActivityInput::RestoreTimings { subject, timings })
        }));
        inputs.push((None, ActivityInput::DrainHighlights));
        Ok(inputs)
    }

    /// One replay of the whole log, as a reopen without limits does it.
    pub(super) fn reload(&self) -> io::Result<Reloaded> {
        let mut whole = Reloaded {
            activity: Activity::new(ActivityLimits::NONE),
            lines: BTreeSet::new(),
        };
        for (place, input) in self.replayed()? {
            whole.activity.hear(place, input);
            whole.lines.extend(place);
        }
        Ok(whole)
    }

    /// The calls whose start the log has.
    fn started(&self) -> io::Result<BTreeSet<String>> {
        let mut started = BTreeSet::new();
        self.each(|_, record| {
            let line = serde_json::to_value(&record)?;
            let event = ["observation", "event"]
                .iter()
                .fold(&line, |at, within| at.get(within).unwrap_or(at));
            let kinds = [event.get("kind"), event.get("type")];
            if kinds.iter().flatten().any(|kind| *kind == "tool_started") {
                started.extend(event["id"].as_str().map(str::to_owned));
            }
            Ok(())
        })?;
        Ok(started)
    }

    /// Give `reader` what it lacks.
    pub fn serve(&mut self, reader: &mut Reader) -> io::Result<()> {
        for held in reader.held() {
            if let Some(answer) = self.answer(&held)? {
                let taken = reader.take(answer);
                assert!(!taken.newest.rejected, "it heard just what the log says");
            }
        }
        Ok(())
    }

    /// Open the Thread in a Reader that holds `most` Blocks of a newest page,
    /// read every page, and compare all it shows and all it goes on from
    /// with `whole`.
    pub(super) fn compare(&mut self, whole: &Reloaded, most: usize) -> Result<Report, LoadError> {
        let mut report = Report::default();
        let reloaded = whole;
        let whole = &reloaded.activity;
        let started = self.started()?;
        let began = Instant::now();
        let opening = self.opening()?;
        report.read = began.elapsed();
        report.turns = opening.outline().turns.len();
        let began = Instant::now();
        let mut reader = Reader::open(opening);
        report.folded = began.elapsed();
        reader.grow_to(most);

        report.states("roster", roster(whole.view()), roster(reader.view()));
        let subjects = subjects(reader.view());
        report.subjects = subjects.len();
        for subject in &subjects {
            // As it goes on unread, and from its page.
            report.carries(whole, &reader, subject, &started);
            reader.show(subject);
            self.serve(&mut reader)?;
            report.carries(whole, &reader, subject, &started);
            report.pages += 1;
            while reader.scroll_back(subject) {
                self.serve(&mut reader)?;
                report.pages += 1;
            }
            reader.hear(None, ActivityInput::DrainHighlights);
            report.subject(whole, &reader, subject);
            report.reloads(reloaded, &reader, subject);
        }
        Ok(report)
    }
}

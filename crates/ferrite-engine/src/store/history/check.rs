//! Proof that pages are the log: every page of a log, folded alone and then
//! joined, against one replay of the whole of it. `history-check` prints the
//! report, which holds counts, sizes and the names of what differs, never
//! what was said.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek};
use std::path::Path;
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, Subject, SubjectView, ToolTiming,
};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::page::{Outline, Page, Place};
use ferrite_core::thread_log::Record;
use ferrite_core::transcript::{Block, Body};
use ferrite_core::ThreadId;

use super::subject::{Piece, Run};
use super::{History, Index, CUTS};

const WHOLE: ActivityLimits = ActivityLimits {
    max_children: usize::MAX,
    blocks_per_subject: usize::MAX,
    content_bytes_per_subject: usize::MAX,
    dedup_ids_per_subject: usize::MAX,
};

/// Everything a reader sees of one Subject that no Block holds.
fn state(subject: SubjectView) -> Vec<(&'static str, String)> {
    let transcript = subject.transcript();
    let calls: HashSet<&str> = transcript
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            Body::Tool(tool) => Some(tool.call.as_str()),
            _ => None,
        })
        .collect();
    let timings: BTreeMap<&String, Duration> = subject
        .tool_timings()
        .iter()
        .filter(|(call, _)| calls.contains(call.as_str()))
        .map(|(call, timing)| match timing {
            ToolTiming::Running(_) => (call, Duration::MAX),
            ToolTiming::Done(took) => (call, *took),
        })
        .collect();
    let mut state = standing(subject);
    state.extend([
        ("timings", format!("{timings:?}")),
        ("coverage", format!("{:?}", subject.coverage())),
        ("retained", format!("{:?}", subject.retained())),
        (
            "earlier_dropped",
            format!("{:?}", transcript.earlier_dropped()),
        ),
        (
            "turn_tokens",
            format!(
                "{} {}",
                transcript.turn_input_tokens(),
                transcript.turn_output_tokens()
            ),
        ),
        (
            "background",
            format!(
                "{:?}",
                transcript
                    .background_calls()
                    .filter(|call| call.in_background())
                    .map(|call| &call.call)
                    .collect::<Vec<_>>()
            ),
        ),
    ]);
    state
}

/// The part of it a Subject shows with none of its content loaded.
fn standing(subject: SubjectView) -> Vec<(&'static str, String)> {
    let transcript = subject.transcript();
    vec![
        ("status", format!("{:?}", subject.status())),
        ("last_outcome", format!("{:?}", subject.last_outcome())),
        ("transcript_status", format!("{:?}", transcript.status())),
        ("model", format!("{:?}", transcript.model())),
        ("session_id", format!("{:?}", transcript.session_id())),
        ("last_cost", format!("{:?}", transcript.last_cost())),
        ("turn_outcome", format!("{:?}", transcript.turn_outcome())),
        ("usage", format!("{:?}", transcript.usage())),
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

/// Who the Subagents are, in the order they list.
fn roster(activity: &Activity) -> Vec<(&'static str, String)> {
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
    match &mut block.body {
        Body::Code { tokens, .. } => *tokens = None,
        Body::Tool(tool) => {
            if let Some(background) = &mut tool.background {
                background.launched = ferrite_core::clock::instant();
            }
        }
        _ => {}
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

/// One thing the pages show otherwise than the whole log does.
#[derive(Debug)]
pub struct Difference {
    /// What differs, in words that quote nothing.
    pub what: String,
    /// The two readings, for a test's failure.
    #[cfg(test)]
    pub detail: String,
}

/// What the newest page costs to read, compact and fold.
#[derive(Debug, Default, Clone, Copy)]
pub struct Opened {
    pub read: Duration,
    pub compacted: Duration,
    pub folded: Duration,
    pub lines: usize,
    pub lines_kept: usize,
    /// Lines from outside the page, which it needs to fold alone.
    pub carried: usize,
}

/// What storing the index in the log's marks would come to.
#[derive(Debug, Default, Clone, Copy)]
pub struct Marks {
    pub marks: usize,
    pub bytes: u64,
    pub newest: u64,
    /// The marks an open parses to reach Main's newest page.
    pub opened: usize,
    pub opened_bytes: u64,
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
    pub outline_lines: usize,
    pub outline_took: Duration,
    pub newest: Opened,
    pub marks: Marks,
    pub differences: Vec<Difference>,
}

impl Report {
    fn differ(&mut self, what: String, _whole: impl fmt::Debug, _paged: impl fmt::Debug) {
        self.differences.push(Difference {
            what,
            #[cfg(test)]
            detail: format!("--- whole\n{_whole:#?}\n--- paged\n{_paged:#?}"),
        });
    }

    fn states(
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
            "outline         {} lines, {} turns, {:.1} ms",
            self.outline_lines,
            self.turns,
            ms(self.outline_took)
        )?;
        let newest = &self.newest;
        writeln!(
            f,
            "newest page     {} lines and {} carried, {} after compact",
            newest.lines, newest.carried, newest.lines_kept
        )?;
        writeln!(
            f,
            "                read {:.1} ms, compact {:.1} ms, fold {:.1} ms",
            ms(newest.read),
            ms(newest.compacted),
            ms(newest.folded)
        )?;
        let marks = &self.marks;
        writeln!(
            f,
            "marks           {} of {:.0} KB in all, newest {:.0} KB; an open parses {} of {:.0} KB",
            marks.marks,
            kb(marks.bytes),
            kb(marks.newest),
            marks.opened,
            kb(marks.opened_bytes)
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
        let mut report = Report {
            bytes: self.end,
            marks: self.marks()?,
            longest_piece: self.pieces().map(Piece::bytes).max().unwrap_or_default(),
            ..Report::default()
        };
        self.compare(&mut report, true)?;
        Ok(report)
    }

    fn pieces(&self) -> impl Iterator<Item = &Piece> {
        let agents = self.agents.values().flat_map(|agent| &agent.pieces);
        self.main.pieces.iter().chain(agents)
    }

    /// Every record of the log, in order.
    fn each(&self, mut heard: impl FnMut(Run, Record) -> io::Result<()>) -> io::Result<()> {
        let mut lines = BufReader::with_capacity(256 * 1024, &self.file);
        lines.rewind()?;
        let mut bytes = Vec::new();
        let mut at = lines.read_until(b'\n', &mut bytes)? as u64;
        while let Some((line, record)) = super::next(&mut lines, &mut bytes, at)? {
            at = line.end();
            heard(line, record)?;
        }
        Ok(())
    }

    /// One replay of the whole log, as a reopen without limits does it.
    fn replay(&self) -> Result<Activity, LoadError> {
        let mut whole = Activity::new(WHOLE);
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

    pub(super) fn compare(&self, report: &mut Report, compact: bool) -> Result<(), LoadError> {
        let whole = self.replay()?;
        let began = Instant::now();
        let outline = self.outline()?;
        report.outline_took = began.elapsed();
        report.outline_lines = outline.agents.len();
        report.turns = outline.turns.len();

        let mut opened = Opened::default();
        let newest = self.open_page(compact, &mut opened)?;
        let began = Instant::now();
        std::hint::black_box(Activity::open(
            WHOLE,
            Outline {
                agents: Vec::new(),
                turns: Vec::new(),
            },
            newest.clone(),
        ));
        opened.folded = began.elapsed();
        report.newest = opened;
        let mut paged = Activity::open(WHOLE, outline, newest);

        report.states("roster", roster(&whole), roster(&paged));
        let mut subjects = vec![Subject::Main];
        subjects.extend(whole.view().children().iter().map(|agent| agent.subject()));
        // An agent no parent claims is known, and unlisted.
        for key in self.agents.keys() {
            let subject = Subject::Subagent(key.clone());
            if !subjects.contains(&subject) {
                subjects.push(subject);
            }
        }
        report.subjects = subjects.len();
        for subject in &subjects {
            self.subject(report, &whole, &mut paged, subject, compact)?;
        }
        Ok(())
    }

    fn open_page(&self, compact: bool, opened: &mut Opened) -> Result<Page, LoadError> {
        let began = Instant::now();
        let mut page = self
            .page(&Subject::Main, None)?
            .expect("every log has Main");
        opened.read = began.elapsed();
        opened.lines = page.lines.len();
        opened.carried = page.before.len() + page.owed.len();
        if compact {
            let began = Instant::now();
            page.compact();
            opened.compacted = began.elapsed();
        }
        opened.lines_kept = page.lines.len();
        Ok(page)
    }

    fn subject(
        &self,
        report: &mut Report,
        whole: &Activity,
        paged: &mut Activity,
        subject: &Subject,
        compact: bool,
    ) -> Result<(), LoadError> {
        let who = match subject {
            Subject::Main => "Main",
            Subject::Subagent(_) => "Subagent",
        };
        let Some(expected) = whole.view().subject(subject) else {
            report.differ(format!("{who}: not in the whole log"), subject, "");
            return Ok(());
        };
        let blocks = expected.transcript().blocks();
        let mut left = blocks.len();
        let mut held = 0;
        if *subject != Subject::Main {
            paged.prepend(subject, self.read_page(subject, None, compact)?);
        }
        loop {
            let shown = paged.view().subject(subject).expect("known to the outline");
            let shown = shown.transcript().blocks();
            let new = shown.len() - held;
            held = shown.len();
            report.pages += 1;
            report.blocks += new;
            if new > left {
                report.differ(format!("{who}: more Blocks than the log"), left, new);
                left = 0;
            } else {
                left -= new;
                for at in 0..new {
                    let (whole, paged) = (shape(blocks, left + at), shape(shown, at));
                    if let Some(what) = difference(&whole, &paged) {
                        report.differ(format!("{who} {what}"), whole, paged);
                    }
                }
            }
            let Some(older) = paged.older(subject) else {
                break;
            };
            let page = self.read_page(subject, Some(older), compact)?;
            paged.prepend(subject, page);
        }
        if left > 0 {
            report.differ(format!("{who}: fewer Blocks than the log"), left, 0);
        }
        let shown = paged.view().subject(subject).expect("known to the outline");
        report.states(who, state(expected), state(shown));
        Ok(())
    }

    fn read_page(
        &self,
        subject: &Subject,
        older: Option<Place>,
        compact: bool,
    ) -> Result<Page, LoadError> {
        let mut page = self.page(subject, older)?.expect("a Subject of this log");
        if compact {
            page.compact();
        }
        Ok(page)
    }

    /// Index the log again as a writer would, sizing the mark it would leave
    /// at each point one falls due (`ThreadWriter::mark_due`).
    fn marks(&self) -> Result<Marks, LoadError> {
        let mut index = Index::new(&self.file, CUTS.piece);
        let mut marks: Vec<(u64, u64)> = Vec::new();
        let mut from = 0;
        self.each(|line, record| {
            let last = marks.last().map_or(0, |(_, bytes)| *bytes);
            if line.at - from >= (16 * last).max(super::super::MARK_SPACING) {
                marks.push((from, index.stored(from)));
                from = line.at;
            }
            index.take(line, record)
        })?;
        marks.push((from, index.stored(from)));
        let newest = self.main.pieces.last().map_or(0, |last| {
            let mut bytes = 0;
            self.main
                .pieces
                .iter()
                .rev()
                .take_while(|piece| {
                    bytes += piece.bytes();
                    bytes <= CUTS.page
                })
                .last()
                .map_or(last.start, |piece| piece.start)
        });
        let opened = marks
            .iter()
            .rev()
            .take_while({
                let mut reached = false;
                move |(from, _)| !std::mem::replace(&mut reached, *from <= newest)
            })
            .map(|(_, bytes)| *bytes)
            .collect::<Vec<_>>();
        Ok(Marks {
            marks: marks.len(),
            bytes: marks.iter().map(|(_, bytes)| bytes).sum(),
            newest: marks.last().map_or(0, |(_, bytes)| *bytes),
            opened: opened.len(),
            opened_bytes: opened.iter().sum(),
        })
    }
}

impl Index<'_> {
    /// What a mark written now would hold: every Subject's lines since
    /// `from` as gap and length, what its pieces carry and are owed, and the
    /// outline as the log's own records.
    fn stored(&self, from: u64) -> u64 {
        let runs = |runs: &mut dyn Iterator<Item = &Run>| -> u64 {
            let mut last = from;
            runs.filter(|run| run.at >= from)
                .map(|run| {
                    let gap = run.at.abs_diff(last);
                    last = run.end();
                    format!("[{gap},{}],", run.len).len() as u64
                })
                .sum()
        };
        let subject = |subject: &super::Subject| -> u64 {
            let pieces = subject
                .pieces
                .iter()
                .filter(|piece| piece.lines.last().is_some_and(|run| run.end() > from));
            pieces
                .map(|piece| {
                    runs(&mut piece.lines.iter())
                        + runs(&mut piece.owed.iter())
                        + format!(
                            "{:?}",
                            piece.before.iter().map(|run| run.at).collect::<Vec<_>>()
                        )
                        .len() as u64
                })
                .sum()
        };
        let records = |lines: BTreeSet<Run>| -> u64 {
            lines.iter().map(|line| u64::from(line.len) + 12).sum()
        };
        let mut agents: BTreeSet<Run> = self.identities.iter().copied().collect();
        agents.extend(self.agents.values().flat_map(super::Subject::outline));
        subject(&self.main)
            + self.agents.values().map(subject).sum::<u64>()
            + records(agents)
            + records(self.main.complete(self.main.before_newest(), u64::MAX))
            + self.main.turns.len() as u64 * 60
    }
}

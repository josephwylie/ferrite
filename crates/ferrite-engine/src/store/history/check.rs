//! Proof that pages are the log: every page of a log, folded alone and then
//! joined, against one replay of the whole of it. `history-check` prints the
//! report, which holds counts, sizes and the names of what differs, never
//! what was said.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Weak;
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    Activity, ActivityInput, ActivityLimits, AgentStatus, ActivityView, Look, Reader, Subject, SubjectView,
    ToolTiming,
};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::Record;
#[cfg(test)]
use ferrite_core::transcript::BlockId;
use ferrite_core::transcript::{Block, Body};

use super::saved::IndexFile;
use super::track::Piece;
use super::{LogPages, Run, CUTS, END};
use crate::store::LogFile;

mod facts;

/// What shows on the row of `block` and no Block holds: how long its call
/// took, and whether it runs on in the background.
fn on_row(
    block: &Block,
    timing: impl Fn(&str) -> Option<ToolTiming>,
) -> Option<(Option<String>, bool)> {
    let took = timing(call_of(block)?).map(|took| match took {
        ToolTiming::Running(since) => format!("since {}", clock(since)),
        ToolTiming::Done(took) => format!("{took:?}"),
    });
    let Body::Tool(tool) = &block.body else {
        return None;
    };
    Some((took, tool.in_background()))
}

fn call_of(block: &Block) -> Option<&str> {
    match &block.body {
        Body::Tool(tool) => Some(&tool.call),
        _ => None,
    }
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
fn status_of(subject: SubjectView) -> Vec<(&'static str, String)> {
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
        roster.extend(status_of(subject));
    }
    roster
}

/// The Block of `rows[at]` with its names told by how far apart its rows are,
/// which a fold that counts its rows and one that names them agree on.
fn shape(rows: &[&Block], at: usize) -> Block {
    let mut block = rows[at].clone();
    if let Some(run) = block.markdown_run.take() {
        let began = rows[..=at].iter().rposition(|row| row.id == run);
        let began = began.map(|began| at - began);
        block
            .at
            .get_or_insert_default()
            .push_str(&format!(" run {began:?}"));
    }
    block.id = rows[0].id;
    block
}

fn who(subject: &Subject) -> &'static str {
    match subject {
        Subject::Main => "Main",
        Subject::Subagent(_) => "Subagent",
    }
}

/// Every Subject `view` lists, Main first.
pub(crate) fn subjects(view: ActivityView) -> Vec<Subject> {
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
    /// what `whole` says, which has `after` rows after those.
    pub(super) fn subject(&mut self, whole: &Activity, reader: &Reader, subject: &Subject, after: usize) {
        let who = who(subject);
        let [Some(whole), Some(live)] = [whole.view(), reader.view()].map(|it| it.subject(subject))
        else {
            return self.differ(format!("{who}: who knows it"), subject, "");
        };
        self.states(who, status_of(whole), status_of(live));
        let coverage = [whole, live].map(|view| view.coverage());
        if coverage[0] != coverage[1] {
            self.differ(format!("{who}: coverage"), coverage[0], coverage[1]);
        }
        self.rows(whole, reader, subject, after);
    }

    /// The rows `reader` has of `subject` against `whole`'s, of which `after`
    /// come after them. A call still being written is of no line, and `after`
    /// does not count it.
    fn rows(&mut self, whole: SubjectView, reader: &Reader, subject: &Subject, after: usize) {
        let who = who(subject);
        let is_draft = |block: &&Block| reader.is_draft(subject, block);
        let (drafts, mut all): (Vec<_>, Vec<_>) = whole.transcript().blocks().iter().partition(is_draft);
        let (shown_drafts, mut shown): (Vec<_>, Vec<_>) = reader.rows(subject).into_iter().partition(is_draft);
        all.truncate(all.len().saturating_sub(after));
        // A window that opens has a call still being written after all that the
        // log says, wherever it began.
        if !shown_drafts.is_empty() {
            all.extend(drafts);
            shown.extend(shown_drafts);
        }
        let Some(left) = all.len().checked_sub(shown.len()) else {
            let what = format!("{who}: more Blocks than the log");
            return self.differ(what, &all, &shown);
        };
        if left > 0 && reader.starts_the_log(subject) {
            self.differ(format!("{who}: fewer Blocks than the log"), all.len(), left);
        }
        let on_whole = |call: &str| whole.timings().get(call).copied();
        for at in 0..shown.len() {
            let paged = shape(&shown, at);
            self.blocks += 1;
            let whole = shape(&all, left + at);
            if let Some(what) = difference(&whole, &paged) {
                self.differ(format!("{who} {what}"), &whole, &paged);
            }
            let times = [
                on_row(&whole, on_whole),
                on_row(&paged, |call| reader.timing(subject, call)),
            ];
            if times[0] != times[1] {
                self.differ(format!("{who}: how long a call ran"), &times[0], &times[1]);
            }
        }
    }

    /// What a window draws of `subject` with `most` rows on either side of
    /// those it shows, the first of which is `looks`, or of the last there are:
    /// a stretch of what `reader` has of it, long enough, that says where the
    /// history starts and ends, and has all or nothing of a turn that ended and
    /// is `whole` bytes long or less.
    #[cfg(test)]
    pub(super) fn drawn(
        &mut self,
        reloaded: &Activity,
        reader: &Reader,
        subject: &Subject,
        looks: Option<BlockId>,
        (most, whole): (usize, u64),
    ) {
        let who = who(subject);
        let has = reader.rows(subject);
        let Some(drawn) = reader.drawn(subject) else {
            return self.differ(format!("{who}: nothing to draw"), &has, "");
        };
        let rows: Vec<&Block> = drawn.rows().collect();
        let at = rows.first().and_then(|first| has.iter().position(|row| row.id == first.id));
        let at = at.unwrap_or(has.len());
        if has.get(at..at + rows.len()) != Some(&rows[..]) {
            self.differ(format!("{who}: a hole in what is drawn"), &has, &rows);
        }
        let all = reloaded.view().subject(subject).map_or(&[][..], |view| view.transcript().blocks());
        let ends = [all.first(), all.last()].map(|row| row.map(|row| row.id));
        let names = || rows.iter().filter(|row| !reader.is_draft(subject, row)).map(|row| row.id);
        if drawn.starts && names().next() != ends[0] {
            self.differ(format!("{who}: where its history starts"), ends[0], names().next());
        }
        if drawn.ends && names().last() != ends[1] {
            self.differ(format!("{who}: where its history ends"), ends[1], names().last());
        }
        let mut opened = None;
        for row in all {
            match &row.body {
                Body::Prompt(_) => opened = opened.or(Some(row.id)),
                Body::TurnEnd(_) => {
                    let Some(from) = opened.take() else { continue };
                    let is_whole = row.id.line().offset() - from.line().offset() <= whole;
                    let of_it = |at: BlockId| from <= at && at <= row.id;
                    let there = |at: BlockId| names().any(|name| name == at);
                    if is_whole && names().any(of_it) && !(there(from) && there(row.id)) {
                        self.differ(format!("{who}: a turn drawn in part"), (from, row.id), &rows);
                    }
                }
                _ => {}
            }
        }
        let first = looks.map(|looks| rows.iter().take_while(|row| row.id < looks).count());
        let above = first.unwrap_or(rows.len().saturating_sub(most));
        if above < most && !drawn.starts {
            self.differ(format!("{who}: how many rows are drawn above"), most, above);
        }
        if first.is_some_and(|first| rows.len() - first < most) && !drawn.ends {
            self.differ(format!("{who}: how many rows are drawn below"), most, rows.len() - above);
        }
    }

    /// The rows `reader` has of `subject`, names and all, against those
    /// `reloaded`, a replay of the log, draws. Answers how many of those come
    /// after them. A call still being written is of no line yet.
    pub(crate) fn reloads(&mut self, reloaded: &Activity, reader: &Reader, subject: &Subject) -> usize {
        let who = who(subject);
        let Some(view) = reloaded.view().subject(subject) else {
            let what = format!("{who}: a reload does not know it");
            self.differ(what, "", subject);
            return 0;
        };
        let shown = reader.rows(subject).into_iter();
        let shown: Vec<&Block> = shown.filter(|block| !reader.is_draft(subject, block)).collect();
        let all: Vec<&Block> = view.transcript().blocks().iter().collect();
        self.status_reloaded(view, reader, subject);
        let names = |rows: &[&Block]| -> Vec<_> { rows.iter().map(|row| row.id).collect() };
        let (all_names, shown_names) = (names(&all), names(&shown));
        if !all_names.is_sorted_by(|name, next| name < next) {
            self.differ(format!("{who}: names out of row order"), &all_names, "");
        }
        let left = shown_names.first().map_or(all.len(), |first| all_names.partition_point(|name| name < first));
        let until = left + shown.len();
        if all_names.get(left..until) != Some(&shown_names[..]) {
            self.differ(format!("{who}: row names"), all_names, shown_names);
            return 0;
        }
        let ended = |timing: Option<ToolTiming>| match timing {
            Some(ToolTiming::Done(took)) => Some(took),
            _ => None,
        };
        for call in shown.iter().filter_map(|row| call_of(row)) {
            let whole = ended(view.timings().get(call).copied());
            let now = ended(reader.timing(subject, call));
            if whole != now {
                let what = format!("{who}: how long a call ran, reloaded");
                self.differ(what, whole, now);
            }
        }
        for (reloaded, shown) in all[left..].iter().zip(&shown) {
            if shown != reloaded {
                self.differ(
                    format!("{who}: a row otherwise than reloaded"),
                    reloaded,
                    shown,
                );
            }
        }
        all.len() - until
    }

    /// How `reader` says `subject` stands against what `reloaded` says, in all
    /// that a log can tell: not whether a Session is there, nor since when it
    /// runs, nor that a question waits. A replay reads nothing as working, so
    /// what works is held to its Transcript's status alone.
    fn status_reloaded(&mut self, reloaded: SubjectView, reader: &Reader, subject: &Subject) {
        let pending = reader.view().pending_decisions().iter();
        let asks = pending
            .filter(|pending| pending.decision.blocks_execution())
            .any(|pending| pending.subject.as_ref() == Some(subject));
        let now = reader.view().subject(subject).expect("it shows");
        let runs = matches!(
            now.status(),
            AgentStatus::Working | AgentStatus::Waiting | AgentStatus::Pending
        );
        let untold = runs || reloaded.status() == AgentStatus::Unknown;
        let drafts = reader.rows(subject).into_iter().any(|block| reader.is_draft(subject, block));
        let live = |name: &str| match name {
            "fresh" | "busy" | "turn_started" => true,
            // A call still being written has a phase, and no line.
            "progress" => drafts,
            "status" => untold,
            "transcript_status" | "turn_outcome" => asks,
            _ => false,
        };
        let [reloaded, now] = [reloaded, now].map(|view| {
            let mut says = status_of(view);
            says.retain(|(name, _)| !live(name));
            says
        });
        self.states(&format!("{} reloaded", who(subject)), reloaded, now);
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
            "opening         read {:.1} ms, fold {:.1} ms",
            ms(self.read),
            ms(self.folded)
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
/// `LogPages::check` compares.
pub fn index(log: &Path) -> Result<(LogPages, Duration), LoadError> {
    let began = Instant::now();
    let mut history = LogPages::of(LogFile::at(log), Weak::new(), CUTS);
    history.read_on(END)?;
    Ok((history, began.elapsed()))
}

/// `log`, opened by the index beside it, which is made if there is none that is
/// good. How long it took to be read and to be written, if it was, and its size.
pub fn kept(log: &Path) -> Result<(LogPages, [Duration; 2], u64), LoadError> {
    let open = || LogPages {
        file: Some(IndexFile::beside(log, 1, None)),
        ..LogPages::of(LogFile::at(log), Weak::new(), CUTS)
    };
    let mut history = open();
    history.read_on(END)?;
    let began = Instant::now();
    history.save();
    let written = began.elapsed();
    let mut history = open();
    let began = Instant::now();
    history.read_on(END)?;
    let read = began.elapsed();
    if !history.from_file {
        return Err(io::Error::other("its index was not good").into());
    }
    let len = std::fs::metadata(log.with_file_name("log.index"))?.len();
    Ok((history, [read, written], len))
}

/// What it costs to keep the index of a log while that grows.
#[derive(Debug, Default)]
pub struct Growth {
    /// How much longer the log is.
    pub grew: u64,
    /// How long it took to read on, and each save.
    pub read: Duration,
    pub saves: Vec<Duration>,
    /// How much was written of the index.
    pub written: u64,
}

/// Have the log at `copy`, which has the first `from` bytes of `log`, grow by
/// the rest of its lines, and its index be saved as a desk does.
pub fn grow(log: &Path, copy: &Path, from: u64) -> io::Result<Growth> {
    ferrite_core::disk::pump::waits();
    let whole = std::fs::read(log)?;
    let ends = whole.split_inclusive(|byte| *byte == b'\n').scan(0, |end, line| {
        *end += line.len();
        Some(*end)
    });
    // About what a stream writes between two passes of the pump.
    let mut ends = ends.filter(|end| *end as u64 >= from).step_by(8);
    let mut at = ends.next().unwrap_or(whole.len());
    std::fs::write(copy, &whole[..at])?;
    let mut grown = std::fs::OpenOptions::new().append(true).open(copy)?;
    let mut history = LogPages {
        file: Some(IndexFile::beside(copy, crate::store::INDEX_STEP, None)),
        ..LogPages::of(LogFile::at(copy), Weak::new(), CUTS)
    };
    history.read_on(END)?;
    history.save();
    let mut growth = Growth::default();
    for end in ends {
        io::Write::write_all(&mut grown, &whole[at..end])?;
        growth.grew += (end - at) as u64;
        at = end;
        let began = Instant::now();
        history.read_on(END)?;
        growth.read += began.elapsed();
        if Place::at(history.end) < history.save_due() {
            continue;
        }
        let began = Instant::now();
        history.save();
        growth.saves.push(began.elapsed());
        growth.written += std::fs::metadata(copy.with_file_name("log.index"))?.len();
    }
    Ok(growth)
}

/// `sent` as it comes out of a link.
#[cfg(test)]
pub(super) fn linked<T: serde::Serialize + serde::de::DeserializeOwned>(sent: T) -> io::Result<T> {
    Ok(serde_json::from_slice(&serde_json::to_vec(&sent)?)?)
}

#[cfg(not(test))]
fn linked<T>(sent: T) -> io::Result<T> {
    Ok(sent)
}

impl LogPages {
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
        let agents = self.index.tracks.agents.values().map(|track| &**track);
        let tracks = [&self.index.tracks.main].into_iter().chain(agents);
        tracks.flat_map(|track| &track.pieces)
    }

    /// Every record of the log, in order.
    fn each(&self, mut heard: impl FnMut(Run, Record) -> io::Result<()>) -> io::Result<()> {
        let mut at = Place::FIRST.offset();
        let mut lines = self.index.log.lines_from(at)?;
        let mut bytes = Vec::new();
        while let Some((line, record)) = super::next::<Record>(&mut lines, &mut bytes, at)? {
            at = line.end();
            if let Some(record) = record {
                heard(line, record)?;
            }
        }
        Ok(())
    }

    /// What a reopen makes of the log, in order: each line, by its place, then
    /// what they timed.
    pub(super) fn replayed(&self) -> io::Result<Vec<Heard>> {
        let mut inputs = vec![Heard::unlogged(ActivityInput::disconnect())];
        let mut timed = Vec::new();
        self.each(|line, record| {
            timed.extend(record.durations());
            if record.replays() {
                let place = Some(Place::at(line.at));
                inputs.push(Heard::new(place, ActivityInput::Replay(record.input())));
            }
            Ok(())
        })?;
        inputs.extend(timed.into_iter().map(|(subject, call, took)| {
            let timings = [(call, took)].into();
            Heard::unlogged(ActivityInput::RestoreTimings { subject, timings })
        }));
        inputs.push(Heard::unlogged(ActivityInput::DrainHighlights));
        Ok(inputs)
    }

    /// One replay of the whole log, as a reopen without limits does it.
    pub(super) fn reload(&self) -> io::Result<Activity> {
        let mut whole = Activity::placed(ActivityLimits::NONE);
        for heard in self.replayed()? {
            whole.hear(heard);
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

    /// Give `reader` what it lacks, which has heard all the log says.
    pub fn serve(&mut self, reader: &mut Reader) -> io::Result<()> {
        while let Some(question) = reader.ask() {
            let answer = self.answer(&linked(question)?, END).map_err(io::Error::other)?;
            let taken = reader.take(linked(answer)?);
            assert!(taken.is_some(), "it came in its turn");
        }
        Ok(())
    }

    /// Have the window of `reader` show the first row of `subject` it has.
    pub fn scroll_back(&mut self, reader: &mut Reader, subject: &Subject) -> io::Result<()> {
        if let Some(first) = reader.rows(subject).first().map(|row| row.id) {
            reader.look(subject, Look::Rows(first..=first));
        }
        self.serve(reader)
    }

    /// Open the Thread in a Reader that holds `most` Blocks of a newest page,
    /// read every page, and compare all it shows and all it goes on from
    /// with `whole`.
    pub(super) fn compare(&mut self, whole: &Activity, most: usize) -> Result<Report, LoadError> {
        let mut report = Report::default();
        let started = self.started()?;
        let began = Instant::now();
        let opening = linked(self.opening(None)?)?;
        report.read = began.elapsed();
        let began = Instant::now();
        let mut reader = Reader::open(opening).drawing(1);
        report.folded = began.elapsed();
        reader.grow_to(most);

        report.states("roster", roster(whole.view()), roster(reader.view()));
        // As it opens, and below with a page of each Subject here.
        report.facts(whole, reader.view());
        self.check_reopening(whole, &mut report)?;
        let subjects = subjects(reader.view());
        report.subjects = subjects.len();
        for subject in &subjects {
            // As it goes on unread, and from its page.
            report.carries(whole, &reader, subject, &started);
            reader.show(subject);
            self.serve(&mut reader)?;
            report.carries(whole, &reader, subject, &started);
            reader.colour();
            let after = report.reloads(whole, &reader, subject);
            report.subject(whole, &reader, subject, after);
            let mut pages: BTreeSet<Place> = reader.starts(subject).into_iter().collect();
            while !reader.starts_the_log(subject) {
                let read = pages.len();
                self.scroll_back(&mut reader, subject)?;
                pages.extend(reader.starts(subject));
                if pages.len() == read {
                    report.differ(format!("{}: no more pages come", who(subject)), "", read);
                    break;
                }
                let after = report.reloads(whole, &reader, subject);
                report.rows(
                    whole.view().subject(subject).expect("listed"),
                    &reader,
                    subject,
                    after,
                );
            }
            report.pages += pages.len();
        }
        report.facts(whole, reader.view());
        Ok(report)
    }
}

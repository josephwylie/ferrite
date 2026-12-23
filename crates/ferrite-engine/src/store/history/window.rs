//! A window on a Thread as the app has one: apart from it. The Thread's lines
//! come over a link, some way behind; its log is read by a worker, some way
//! behind that; and it may open at any moment of the Thread's life, and open
//! again while an answer to the one before is still on its way.

use std::collections::{BTreeMap, VecDeque};

use ferrite_core::activity::{Activity, ActivityUpdate, ActivityView, Live, Reader, Subject};
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::thread_log::page::{Answer, Opening, Place, Question};
use ferrite_core::transcript::{Block, BlockId};

use super::check::{linked, roster, subjects, Report};
use super::{Cuts, LogPages, END};

/// How far apart a Thread, what reads its log, and a window are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Link {
    /// How many messages wait on their way to the window.
    pub behind: usize,
    /// How many more things the Thread hears before the worker comes to a
    /// question.
    pub worker: usize,
    /// Answers overtake what was sent before them, wait for what is sent
    /// after, come twice, or are lost.
    pub astray: bool,
}

const fn link(behind: usize, worker: usize) -> Link {
    Link {
        behind,
        worker,
        astray: false,
    }
}

/// Those that lose no answer: each has to be taken.
pub(super) const IN_TURN: [Link; 5] =
    [link(0, 0), link(3, 0), link(2, 4), link(17, 9), link(0, 1)];

pub(super) const LINKS: [Link; 7] = [
    link(0, 0),
    Link {
        astray: true,
        ..link(0, 0)
    },
    link(2, 4),
    Link {
        astray: true,
        ..link(6, 2)
    },
    link(17, 9),
    link(3, 0),
    link(0, 1),
];

/// How often a Reader took an answer, and dropped one.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Answers {
    pub taken: usize,
    pub dropped: usize,
}

enum Sent {
    Heard(Heard),
    Opened(Opening),
    Answered(Answer),
}

enum Job {
    /// Open the Thread, which stood so as it was asked.
    Open(Live),
    /// Answer what was asked where the log ended there.
    Answer(Question, Place),
}

/// How many rows a window shows at once.
pub(super) const VIEWPORT: usize = 3;

/// The rows a window drew of each Subject: it knows what its Reader's
/// updates tell it and no more.
type Drawn = BTreeMap<Subject, BTreeMap<BlockId, Option<Block>>>;

/// One window, and the Store's side that answers it.
pub(super) struct Paged {
    pub cuts: Cuts,
    most: usize,
    link: Link,
    history: LogPages,
    /// `None` until what opens it comes.
    reader: Option<Reader>,
    /// What it heard until then.
    waits: Vec<Heard>,
    window: Drawn,
    /// The first row the window looks at, of each Subject it scrolled.
    looks: BTreeMap<Subject, BlockId>,
    /// What the worker has still to do, each with how much the Thread hears
    /// before it does.
    jobs: VecDeque<(usize, Job)>,
    /// On its way, the oldest first.
    sent: VecDeque<Sent>,
    /// An answer that comes when more was sent.
    late: Option<Answer>,
    /// How many answers on their way are to a question it asked again since.
    stale: usize,
    asked: usize,
    pub answers: Answers,
    /// For each Subject that shows, how many rows were not here then. Whatever
    /// it hears later, no more than those may be missing.
    pub missing: BTreeMap<Subject, usize>,
    /// Each Subagent that was two until this window was there, by the name it
    /// was given.
    pub joined: Vec<Subject>,
}

impl Paged {
    pub fn open(
        mut history: LogPages,
        (cuts, most): (Cuts, usize),
        link: Link,
    ) -> Self {
        let opening = linked(history.opening(None).unwrap()).unwrap();
        let mut paged = Self {
            cuts,
            most,
            link,
            history,
            reader: None,
            waits: Vec::new(),
            window: BTreeMap::new(),
            looks: BTreeMap::new(),
            jobs: VecDeque::new(),
            sent: VecDeque::new(),
            late: None,
            stale: 0,
            asked: 0,
            answers: Answers::default(),
            missing: BTreeMap::new(),
            joined: Vec::new(),
        };
        paged.opened(opening).unwrap();
        paged
    }

    pub fn way(&self) -> String {
        let (cuts, link) = (self.cuts, self.link);
        format!("{cuts:?}, {} Blocks at most, {link:?}", self.most)
    }

    pub fn reader(&mut self) -> &mut Reader {
        self.reader.as_mut().expect("it opened")
    }

    pub fn pages(&self) -> &LogPages {
        &self.history
    }

    /// Another window opens on the same link, on a Thread that is `live` now.
    /// What was sent to the one before still comes.
    pub fn attach(&mut self, live: Live) {
        self.sent.retain(|sent| !matches!(sent, Sent::Heard(_)));
        self.jobs.retain(|(_, job)| !matches!(job, Job::Open(_)));
        self.sent.retain(|sent| !matches!(sent, Sent::Opened(_)));
        self.reader = None;
        self.waits.clear();
        self.window.clear();
        self.looks.clear();
        self.missing.clear();
        self.joined.clear();
        self.stale = self.under_way();
        self.jobs.push_back((self.link.worker, Job::Open(live)));
        self.work();
    }

    /// Its Server is another process now, which reads the log by `history`.
    /// What the old one was asked is lost with it.
    pub fn continue_on(&mut self, history: LogPages, live: Live) {
        self.history = history;
        self.jobs.clear();
        self.sent.retain(|sent| !matches!(sent, Sent::Answered(_)));
        self.late = None;
        self.stale = 0;
        let opens = self.sent.iter().any(|sent| matches!(sent, Sent::Opened(_)));
        match &mut self.reader {
            Some(reader) => reader.unanswered(),
            None if opens => {}
            None => self.attach(live),
        }
    }

    fn opened(&mut self, opening: Opening) -> Result<(), String> {
        let mut reader = Reader::open(opening);
        reader.grow_to(self.most);
        self.reader = Some(reader);
        let rows = self.reader().rows(&Subject::Main).into_iter();
        let rows = rows.map(|(row, block)| (row, block.cloned())).collect();
        self.window.insert(Subject::Main, rows);
        for heard in std::mem::take(&mut self.waits) {
            self.heard(heard)?;
        }
        Ok(())
    }

    /// Its Thread heard this.
    pub fn hear(&mut self, heard: Heard) -> Result<(), String> {
        // The worker may read a line before that is sent.
        let first = self.asked % 2 == 0;
        if first {
            self.work();
        }
        self.sent.push_back(Sent::Heard(heard));
        if !first {
            self.work();
        }
        self.ask();
        while self.sent.len() > self.link.behind {
            self.receive()?;
        }
        Ok(())
    }

    /// The worker does what it has come to.
    fn work(&mut self) {
        while let Some((left, _)) = self.jobs.front_mut() {
            if *left > 0 {
                *left -= 1;
                return;
            }
            let (_, job) = self.jobs.pop_front().expect("just seen");
            self.do_job(job);
        }
    }

    fn do_job(&mut self, job: Job) {
        match job {
            Job::Open(live) => {
                let opening = self.history.opening(Some(live)).unwrap();
                self.sent.push_back(Sent::Opened(linked(opening).unwrap()));
            }
            Job::Answer(question, end) => {
                let answer = self.history.answer(&question, end).unwrap();
                self.answered(linked(answer).unwrap());
            }
        }
    }

    fn answered(&mut self, answer: Answer) {
        let becomes = if self.link.astray { self.asked % 5 } else { 4 };
        match becomes {
            0 => self.sent.push_front(Sent::Answered(answer)),
            1 => self.late = Some(answer),
            2 => {
                self.sent.push_back(Sent::Answered(answer.clone()));
                self.late = Some(answer);
            }
            3 => {
                if let Some(reader) = &mut self.reader {
                    reader.unanswered();
                }
            }
            _ => self.sent.push_back(Sent::Answered(answer)),
        }
    }

    /// How many answers are still to come.
    fn under_way(&self) -> usize {
        let asked = self.jobs.iter();
        let asked = asked.filter(|(_, job)| matches!(job, Job::Answer(..)));
        let sent = self.sent.iter();
        let sent = sent.filter(|sent| matches!(sent, Sent::Answered(_)));
        asked.count() + sent.count()
    }

    /// Ask what it lacks, if anything.
    fn ask(&mut self) -> bool {
        let Some(question) = self.reader.as_mut().and_then(Reader::ask) else {
            return false;
        };
        let question: Question = linked(question).unwrap();
        self.stale = self.under_way();
        self.asked += 1;
        let writer = self.history.writer.upgrade();
        let end = writer.map_or(END, |writer| writer.lock().unwrap().end());
        self.jobs
            .push_back((self.link.worker, Job::Answer(question, end)));
        if self.link.worker == 0 {
            self.work();
        }
        true
    }

    /// The first of what is on its way comes.
    fn receive(&mut self) -> Result<(), String> {
        match self.sent.pop_front() {
            None => return Ok(()),
            Some(Sent::Opened(opening)) => self.opened(opening)?,
            Some(Sent::Heard(heard)) if self.reader.is_none() => self.waits.push(heard),
            Some(Sent::Heard(heard)) => {
                self.heard(heard)?;
                self.sent.extend(self.late.take().map(Sent::Answered));
            }
            Some(Sent::Answered(answer)) => {
                let took = self.reader.as_mut().and_then(|reader| reader.take(answer));
                let anothers = self.stale > 0;
                self.stale = self.stale.saturating_sub(1);
                match took {
                    Some(_) if anothers && !self.link.astray => {
                        return Err("it took the answer to another question".into());
                    }
                    Some(update) => {
                        self.answers.taken += 1;
                        self.stale = 0;
                        self.draw(update)?;
                    }
                    None => {
                        self.answers.dropped += 1;
                        if !anothers && !self.link.astray {
                            return Err("it dropped an answer that came in its turn".into());
                        }
                    }
                }
            }
        }
        self.ask();
        Ok(())
    }

    fn heard(&mut self, heard: Heard) -> Result<(), String> {
        let update = self.reader().hear(heard);
        self.draw(update)
    }

    /// Draw what `update` says changed.
    pub fn draw(&mut self, update: ActivityUpdate) -> Result<(), String> {
        for (from, _) in update.redirects {
            self.window.remove(&Subject::Subagent(from));
        }
        for (subject, blocks) in update.blocks {
            if !self.reader().shown().contains(&subject) {
                self.window.remove(&subject);
                continue;
            }
            let reader = self.reader.as_ref().expect("it opened");
            let rows: BTreeMap<_, _> = reader.rows(&subject).into_iter().collect();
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
    pub fn settle(&mut self) -> Result<(), String> {
        for _ in 0..1000 {
            while let Some((_, job)) = self.jobs.pop_front() {
                self.do_job(job);
            }
            self.sent.extend(self.late.take().map(Sent::Answered));
            if !self.ask() && self.sent.is_empty() && self.jobs.is_empty() && self.late.is_none() {
                return Ok(());
            }
            self.receive()?;
        }
        Err("it asks for ever".into())
    }

    /// Look at the rows of `subject` from the one at `first` on.
    pub fn look(&mut self, subject: &Subject, first: usize) {
        let rows = self.reader().rows(subject);
        let last = (first + VIEWPORT).min(rows.len());
        let Some(shown) = rows.get(first..last).filter(|rows| !rows.is_empty()) else {
            return;
        };
        let (first, last) = (shown[0].0, shown[shown.len() - 1].0);
        self.reader().look(subject, first..=last);
        self.looks.insert(subject.clone(), first);
    }

    /// Where the window looks in `subject`.
    fn at(&mut self, subject: &Subject) -> usize {
        let looks = self.looks.get(subject).copied();
        let rows = self.reader().rows(subject);
        looks.map_or(rows.len(), |first| {
            rows.partition_point(|(row, _)| *row < first)
        })
    }

    pub fn load(&mut self, subject: &Subject) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        if reader.shown().contains(subject) {
            let up = self.at(subject).saturating_sub(VIEWPORT);
            return self.look(subject, up);
        }
        reader.show(subject);
    }

    pub fn down(&mut self, subject: &Subject) {
        if let Some(reader) = &self.reader {
            let rows = reader.rows(subject).len();
            self.look(subject, rows.saturating_sub(VIEWPORT));
        }
    }

    pub fn hide(&mut self, subject: &Subject) {
        if let Some(reader) = self.reader.as_mut().filter(|_| *subject != Subject::Main) {
            reader.hide(subject);
            self.missing.remove(subject);
            self.window.remove(subject);
            self.looks.remove(subject);
        }
    }

    /// Compare it with `whole`, which lived through the same, and with
    /// `reloaded`, a replay of the log.
    pub fn compare(&mut self, whole: &Activity, reloaded: &Activity) -> Report {
        let mut report = Report::default();
        let reader = self.reader.as_ref().expect("it opened");
        report.states("roster", roster(whole.view()), roster(reader.view()));
        report.states("beside the log", beside(whole.view()), beside(reader.view()));
        // One line orders two histories anew, which only a page of the two
        // tells: nobody reads the rows it puts between their last words.
        let joined = self.joined.iter().map(|name| whole.view().canonical_subject(name));
        let unread = joined.filter(|subject| !reader.shown().contains(subject));
        report.facts(whole, reader.view(), &unread.collect());
        let reopens = self.history.check_reopening(reloaded, &mut report);
        reopens.expect("a log that reads");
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

/// What a Thread is now that its log does not say.
fn beside(view: ActivityView) -> Vec<(&'static str, String)> {
    let main = view.main().transcript();
    vec![
        ("generation", format!("{:?}", view.generation())),
        ("connected", format!("{:?}", view.connected())),
        ("decisions", format!("{:#?}", view.pending_decisions())),
        ("MCP servers", format!("{:?}", main.mcp_servers())),
        ("limits", format!("{:?}", main.rate_limits())),
        ("plan", format!("{:?}", main.plan())),
        ("prompted", format!("{:?}", view.main_operator_turn())),
    ]
}

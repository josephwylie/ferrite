//! A window on a Thread as the app has one: apart from it. The Thread's lines
//! come over a link, some way behind; its log is read by a worker, some way
//! behind that; and it may open at any moment of the Thread's life, and open
//! again while an answer to the one before is still on its way.
//!
//! It is the app's own: what the Server sends waits in a `Connection`, each
//! message crosses as the line it is encoded in, and the window is a `Follower`.
//! Only the socket and the pump are played.

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use ferrite_core::activity::{Activity, ActivityUpdate, ActivityView, Live, Reader, Subject};
use ferrite_core::clock;
use ferrite_core::protocol::{self, ClientMessage, Follower, ServerMessage, Told};
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::thread_log::page::{Place, Question};
use ferrite_core::transcript::{Block, BlockId};
use ferrite_core::ThreadId;

use super::check::{roster, subjects, Report};
use super::{Cuts, LogPages};
use crate::connection::{Connection, Owed, Ring};
use crate::engine::{answer, opening, tell};

const THREAD: ThreadId = ThreadId::new(1);
const BOOT: &str = "a boot";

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
    /// Now and then what the Thread heard never comes, and the window has to
    /// see that it did not.
    pub loses: bool,
}

const fn link(behind: usize, worker: usize) -> Link {
    Link {
        behind,
        worker,
        astray: false,
        loses: false,
    }
}

/// Those that lose no answer: each has to be taken.
pub(super) const IN_TURN: [Link; 5] =
    [link(0, 0), link(3, 0), link(2, 4), link(17, 9), link(0, 1)];

pub(super) const LINKS: [Link; 9] = [
    link(0, 0),
    Link {
        loses: true,
        ..link(4, 1)
    },
    Link {
        loses: true,
        astray: true,
        ..link(0, 3)
    },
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

/// The Server's end, as a window asks something of it.
pub(super) struct Serves<'a> {
    pub reader: &'a Reader,
    /// Where its log ends.
    pub end: Place,
}

enum Job {
    /// Open the Thread, which was so at that `seq`.
    Open(Live, u64, Owed),
    /// Answer what was asked where the log ended there.
    Answer(Question, Place, Owed),
}

/// How many rows a window that scrolls shows at once.
pub(super) const VIEWPORT: usize = 3;

/// How many rows a Pane draws: the last, wherever its window looks.
const DRAWS: usize = 7;

/// The rows a window drew of each Subject: it knows what its Reader's
/// updates tell it and no more.
type Drawn = BTreeMap<Subject, BTreeMap<BlockId, Option<Block>>>;

/// One window, and the Server's side that answers it.
pub(super) struct Paged {
    pub cuts: Cuts,
    most: usize,
    /// It draws the last rows of each Subject, as a Pane does. Any other goes
    /// through all of them, a few at a time.
    pub pane: bool,
    link: Link,
    history: LogPages,
    follower: Follower,
    window: Drawn,
    /// The first row the window looks at, of each Subject it scrolled.
    looks: BTreeMap<Subject, BlockId>,
    /// The Server's clock zero.
    boot: Instant,
    /// That of the last input the Thread was told as.
    seq: u64,
    /// What a window that comes back missed.
    ring: Ring,
    sends: Connection,
    /// What the worker has still to do, each with how much the Thread hears
    /// before it does.
    jobs: VecDeque<(usize, Job)>,
    /// An answer that overtook all that waits.
    early: Option<ServerMessage>,
    /// One that comes when more was sent.
    late: Option<ServerMessage>,
    /// An input the link lost. A line is lost once another comes after it: the
    /// last of all is only late.
    lost: Option<ServerMessage>,
    /// The question whose answer it waits for.
    last: Option<u64>,
    asked: usize,
    came: usize,
    pub answers: Answers,
    /// For each Subject that shows, how many rows were not here then. Whatever
    /// it hears later, no more than those may be missing.
    pub missing: BTreeMap<Subject, usize>,
}

impl Paged {
    pub fn open(
        history: LogPages,
        (cuts, most): (Cuts, usize),
        pane: bool,
        link: Link,
        serves: &Serves,
    ) -> Self {
        let mut follower = Follower::default();
        follower.watch();
        let mut paged = Self {
            cuts,
            most,
            pane,
            link,
            history,
            follower,
            window: BTreeMap::new(),
            looks: BTreeMap::new(),
            boot: clock::instant(),
            seq: 0,
            ring: Ring::default(),
            sends: Connection::unserved(),
            jobs: VecDeque::new(),
            early: None,
            late: None,
            lost: None,
            last: None,
            asked: 0,
            came: 0,
            answers: Answers::default(),
            missing: BTreeMap::new(),
        };
        paged.settle(serves).unwrap();
        paged
    }

    pub fn way(&self) -> String {
        let (cuts, link) = (self.cuts, self.link);
        let shows = if self.pane { "a Pane" } else { "scrolls" };
        format!("{cuts:?}, {} Blocks at most, {shows}, {link:?}", self.most)
    }

    pub fn reader(&mut self) -> &mut Reader {
        self.follower.reader_mut()
    }

    pub fn pages(&self) -> &LogPages {
        &self.history
    }

    /// Another window opens on the same link. What was sent to the one before
    /// still comes.
    pub fn attach(&mut self, serves: &Serves) {
        self.follower.unwatch();
        self.follower.watch();
        self.forget();
        self.last = None;
        self.ask(serves);
    }

    /// Its Server is another process now, which reads the log by `history`.
    /// What was on its way is lost with the old one.
    pub fn continue_on(&mut self, history: LogPages, serves: &Serves) {
        self.history = history;
        self.jobs.clear();
        self.sends = Connection::unserved();
        (self.early, self.late, self.lost, self.last) = (None, None, None, None);
        self.follower.attached(true);
        self.ask(serves);
    }

    /// The window has yet to draw the Thread.
    fn forget(&mut self) {
        self.window.clear();
        self.looks.clear();
        self.missing.clear();
    }

    /// Its Thread heard this.
    pub fn hear(&mut self, heard: Heard, serves: &Serves) -> Result<(), String> {
        // The worker may read a line before that is sent.
        let first = self.asked % 2 == 0;
        if first {
            self.work();
        }
        let now = protocol::ms_since(clock::instant(), self.boot);
        if let Some(told) = tell(THREAD, heard, &mut self.seq, self.boot, now) {
            if let ServerMessage::Input { heard, .. } = &told {
                self.ring.push(heard.seq, told.clone());
            }
            self.sends.send(told).unwrap();
        }
        if !first {
            self.work();
        }
        self.ask(serves);
        while self.sends.waiting() > self.link.behind && self.receive(serves)? {}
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
            Job::Open(live, seq, owed) => {
                owed.say(opening(&mut self.history, THREAD, seq, live, self.boot));
            }
            Job::Answer(question, end, owed) => {
                let answer = answer(&mut self.history, THREAD, &question, end);
                self.answered(answer, question.number(), owed);
            }
        }
    }

    fn answered(&mut self, answer: ServerMessage, number: u64, owed: Owed) {
        let again = ServerMessage::Unread {
            thread: THREAD,
            number: Some(number),
            error: None,
        };
        let becomes = if self.link.astray { self.asked % 5 } else { 4 };
        match becomes {
            0 => {
                self.early = Some(answer.clone());
                owed.say(answer);
            }
            1 => {
                self.late = Some(answer);
                owed.say(again);
            }
            2 => {
                self.late = Some(answer.clone());
                owed.say(answer);
            }
            3 => owed.say(again),
            _ => owed.say(answer),
        }
    }

    /// Tell the Server what the window has to, if anything.
    fn ask(&mut self, serves: &Serves) -> bool {
        if self.pane {
            self.reader().look_at_last(DRAWS);
        }
        let Some(says) = self.follower.say(THREAD, Some(BOOT)) else {
            return false;
        };
        let line = protocol::encode(&says);
        let job = match protocol::decode(&line).unwrap() {
            ClientMessage::Watch { resume, .. } => {
                let missed = resume.and_then(|resume| self.ring.since(resume.after));
                if let Some(missed) = missed {
                    missed.into_iter().for_each(|told| self.sends.send(told).unwrap());
                    return true;
                }
                let owed = self.sends.owe(THREAD, None).unwrap();
                Job::Open(serves.reader.live(serves.end), self.seq, owed)
            }
            ClientMessage::ReadHistory { question, .. } => {
                self.last = Some(question.number());
                self.asked += 1;
                let owed = self.sends.owe(THREAD, Some(question.number())).unwrap();
                Job::Answer(question, serves.end, owed)
            }
            other => unreachable!("it says {other:?}"),
        };
        self.jobs.push_back((self.link.worker, job));
        if self.link.worker == 0 {
            self.work();
        }
        true
    }

    /// The first of what can come comes, if anything can.
    fn receive(&mut self, serves: &Serves) -> Result<bool, String> {
        let early = self.early.take();
        let Some(message) = early.or_else(|| self.sends.pop()) else {
            return Ok(false);
        };
        self.came += 1;
        if let ServerMessage::Input { .. } = &message {
            let late = self.late.take();
            self.lost = None;
            match self.link.loses && self.came % 11 == 0 {
                true => self.lost = Some(message),
                false => self.take(message)?,
            }
            if let Some(late) = late {
                self.take(late)?;
            }
        } else {
            self.take(message)?;
        }
        self.ask(serves);
        Ok(true)
    }

    fn take(&mut self, message: ServerMessage) -> Result<(), String> {
        let message = protocol::decode(&protocol::encode(&message)).unwrap();
        let answers = match &message {
            ServerMessage::Answer { answer, .. } => Some(answer.number()),
            _ => None,
        };
        let mut told = Vec::new();
        self.follower.hear(message, self.boot, &mut |change| told.push(change));
        if let Some(number) = answers {
            self.count(self.last == Some(number), !told.is_empty())?;
        }
        for change in told {
            match change {
                Told::Opened => self.opened(),
                Told::Changed { update, .. } => self.draw(update)?,
            }
        }
        Ok(())
    }

    fn opened(&mut self) {
        self.forget();
        let most = self.most;
        self.reader().grow_to(most);
        let rows = self.reader().rows(&Subject::Main).into_iter();
        let rows = rows.map(|(row, block)| (row, block.cloned())).collect();
        self.window.insert(Subject::Main, rows);
    }

    /// An answer came, to `its` latest question or another, and the window
    /// `took` it or did not.
    fn count(&mut self, its: bool, took: bool) -> Result<(), String> {
        let in_turn = !self.link.astray && !self.link.loses;
        if took {
            self.answers.taken += 1;
            return match its {
                true => Ok(()),
                false => Err("it took the answer to another question".into()),
            };
        }
        self.answers.dropped += 1;
        match its && in_turn {
            true => Err("it dropped an answer that came in its turn".into()),
            false => Ok(()),
        }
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
            let reader = self.follower.reader();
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
    pub fn settle(&mut self, serves: &Serves) -> Result<(), String> {
        for _ in 0..1000 {
            while let Some((_, job)) = self.jobs.pop_front() {
                self.do_job(job);
            }
            let asks = self.ask(serves);
            let comes = self.receive(serves)?;
            if comes {
                continue;
            }
            if let Some(late) = self.late.take().or_else(|| self.lost.take()) {
                self.take(late)?;
            } else if !asks && self.jobs.is_empty() {
                return Ok(());
            }
        }
        Err("it asks for ever".into())
    }

    /// Look at the rows of `subject` from the one at `first` on.
    pub fn look(&mut self, subject: &Subject, first: usize) {
        if self.pane {
            return;
        }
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
        if self.reader().shown().contains(subject) {
            let up = self.at(subject).saturating_sub(VIEWPORT);
            return self.look(subject, up);
        }
        self.follower.show(subject);
    }

    pub fn down(&mut self, subject: &Subject) {
        let rows = self.reader().rows(subject).len();
        self.look(subject, rows.saturating_sub(VIEWPORT));
    }

    pub fn hide(&mut self, subject: &Subject) {
        if *subject != Subject::Main {
            self.follower.hide(subject);
            self.missing.remove(subject);
            self.window.remove(subject);
            self.looks.remove(subject);
        }
    }

    /// Compare it with `whole`, which lived through the same, and with
    /// `reloaded`, a replay of the log.
    pub fn compare(&mut self, whole: &Activity, reloaded: &Activity) -> Report {
        let mut report = Report::default();
        let reader = self.follower.reader();
        report.states("roster", roster(whole.view()), roster(reader.view()));
        report.states("beside the log", beside(whole.view()), beside(reader.view()));
        report.facts(whole, reader.view());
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
            let all = whole.transcript().blocks().len();
            if self.pane {
                report.last_rows(reader, &subject, DRAWS, all);
            }
            let now = all.saturating_sub(rows.len());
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
pub(super) fn beside(view: ActivityView) -> Vec<(&'static str, String)> {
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

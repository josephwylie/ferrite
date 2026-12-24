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

use ferrite_core::activity::{Activity, ActivityUpdate, ActivityView, Live, Look, Reader, Subject};
use ferrite_core::clock;
use ferrite_core::protocol::{self, ClientMessage, Follower, ServerMessage, Told};
use ferrite_core::search::Needle;
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::thread_log::page::{Place, Question};
use ferrite_core::transcript::{Block, BlockId};
use ferrite_core::ThreadId;

use super::check::{roster, subjects, Report};
use super::{Cuts, LogPages};
use crate::connection::{Connection, Owed, Ring};
use crate::engine::{answer, occurrences, opening, tell};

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
const VIEWPORT: usize = 3;

/// How many rows a window has drawn on either side of those.
const DRAWS: usize = 5;

/// How long in the log a turn is that it draws whole.
const WHOLE: u64 = 3000;

/// What a window drew of a Subject, and whether that was from the first row
/// there is, and to the last.
#[derive(Debug, PartialEq)]
struct Drawn {
    rows: Vec<Block>,
    starts: bool,
    ends: bool,
}

/// One window, and the Server's side that answers it.
pub(super) struct Paged {
    pub cuts: Cuts,
    most: usize,
    /// It stays at the end of each Subject. Any other goes through all of its
    /// rows, a few at a time.
    pub stays: bool,
    link: Link,
    history: LogPages,
    follower: Follower,
    /// What it drew of each Subject: again only where it was told to.
    window: BTreeMap<Subject, Drawn>,
    /// The first row the window looks at, or went to, of each Subject it
    /// scrolled.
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
}

impl Paged {
    pub fn open(
        history: LogPages,
        (cuts, most): (Cuts, usize),
        stays: bool,
        link: Link,
        serves: &Serves,
    ) -> Self {
        let mut follower = Follower::default();
        follower.watch();
        let mut paged = Self {
            cuts,
            most,
            stays,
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
        };
        paged.settle(serves).unwrap();
        paged
    }

    pub fn way(&self) -> String {
        let (cuts, link) = (self.cuts, self.link);
        let shows = if self.stays { "stays" } else { "scrolls" };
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
        self.window.clear();
        for subject in std::mem::take(&mut self.looks).into_keys() {
            self.follower.look(&subject, Look::End);
        }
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
                Told::Changed { update, .. } => self.draw(update),
            }
        }
        Ok(())
    }

    fn opened(&mut self) {
        let most = self.most;
        self.reader().grow_to(most);
        self.reader().draw(DRAWS, WHOLE);
        let shown: Vec<_> = self.reader().shown().into_iter().cloned().collect();
        shown.iter().for_each(|subject| self.redraw(subject));
    }

    /// Draw `subject` as it is now. Where nothing is there to draw yet, what
    /// was drawn stays.
    fn redraw(&mut self, subject: &Subject) {
        let Some(drawn) = self.follower.reader().drawn(subject) else {
            return;
        };
        let rows = drawn.rows().cloned().collect();
        let drawn = Drawn { rows, starts: drawn.starts, ends: drawn.ends };
        self.window.insert(subject.clone(), drawn);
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
    pub fn draw(&mut self, update: ActivityUpdate) {
        for (from, to) in update.redirects {
            let [from, to] = [from, to].map(Subject::Subagent);
            self.window.remove(&from);
            if let Some(looks) = self.looks.remove(&from) {
                self.looks.entry(to).or_insert(looks);
            }
        }
        for (subject, _) in update.blocks {
            match self.reader().shown().contains(&subject) {
                true => self.redraw(&subject),
                false => drop(self.window.remove(&subject)),
            }
        }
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

    /// Look at the rows it drew of `subject` from the one at `first` on.
    fn look(&mut self, subject: &Subject, first: usize) {
        let rows = self.window.get(subject).map_or(&[][..], |drawn| &drawn.rows);
        let last = (first + VIEWPORT).min(rows.len());
        if let (Some([first, .., last]), false) = (rows.get(first..last), self.stays) {
            let looks = first.id..=last.id;
            self.looks.insert(subject.clone(), first.id);
            self.go(subject, Look::Rows(looks));
        }
    }

    /// Look at every row of `subject` above where the window looks, or below,
    /// a few at a time and none between them passed over. Answers them.
    pub fn through(&mut self, subject: &Subject, up: bool, serves: &Serves) -> Result<Vec<Block>, String> {
        let mut seen: VecDeque<Block> = VecDeque::new();
        loop {
            self.settle(serves)?;
            let drawn = self.window.get(subject).ok_or("it draws nothing")?;
            let next: Vec<Block> = match up {
                true => {
                    let above = drawn.rows.iter().rev().filter(|row| seen.front().is_none_or(|seen| row.id < seen.id));
                    above.take(VIEWPORT).cloned().collect()
                }
                false => {
                    let below = drawn.rows.iter().filter(|row| seen.back().is_none_or(|seen| row.id > seen.id));
                    below.take(VIEWPORT).cloned().collect()
                }
            };
            let ends = if up { drawn.starts } else { drawn.ends };
            let ids = next.iter().map(|row| row.id);
            let Some((first, last)) = ids.clone().min().zip(ids.max()) else {
                let stops = Err("no more rows come, and there are more".into());
                return if ends { Ok(seen.into()) } else { stops };
            };
            self.looks.insert(subject.clone(), first);
            self.go(subject, Look::Rows(first..=last));
            match up {
                true => next.into_iter().for_each(|row| seen.push_front(row)),
                false => seen.extend(next),
            }
        }
    }

    /// Go to the row `at` in `subject`, wherever that is.
    pub fn jump(&mut self, subject: &Subject, at: BlockId) {
        if !self.stays && self.reader().shown().contains(subject) {
            self.looks.insert(subject.clone(), at);
            self.go(subject, Look::To(at));
        }
    }

    fn go(&mut self, subject: &Subject, look: Look) {
        if self.follower.look(subject, look) {
            self.redraw(subject);
        }
    }

    /// Where in what it drew of `subject` the window looks.
    fn at(&self, subject: &Subject) -> usize {
        let rows = self.window.get(subject).map_or(&[][..], |drawn| &drawn.rows);
        let looks = self.looks.get(subject);
        looks.map_or(rows.len(), |first| rows.partition_point(|row| row.id < *first))
    }

    pub fn load(&mut self, subject: &Subject) {
        if self.reader().shown().contains(subject) {
            let up = self.at(subject).saturating_sub(VIEWPORT);
            self.look(subject, up);
            return;
        }
        self.follower.show(subject);
    }

    pub fn down(&mut self, subject: &Subject) {
        self.looks.remove(subject);
        self.go(subject, Look::End);
    }

    pub fn hide(&mut self, subject: &Subject) {
        if *subject != Subject::Main {
            self.follower.hide(subject);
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
        let end = Place::at(self.history.end);
        for subject in subjects(whole.view()) {
            let after = report.reloads(reloaded, reader, &subject);
            report.subject(whole, reader, &subject, after);
            if !reader.shown().contains(&subject) {
                continue;
            }
            let all = reloaded.view().subject(&subject).expect("listed").transcript().blocks();
            let needle = Needle { text: "a".into(), match_case: false };
            let pages = |before| self.history.page_before(&subject, before, end).map_err(|why| why.to_string());
            let found = occurrences(pages, &needle).map(|found| found.rows);
            let says = all.iter().map(|row| (row.id, needle.count(row))).filter(|(_, times)| *times > 0);
            let says = Ok(says.collect::<Vec<_>>());
            if found != says {
                report.differ("a search finds other rows".into(), found, says);
            }
            let looks = self.looks.get(&subject).copied();
            report.drawn(reloaded, reader, &subject, looks, (DRAWS, WHOLE));
            // A rewind may have dropped it.
            let looks = looks.filter(|looks| all.iter().any(|row| row.id == *looks));
            let drawn = reader.drawn(&subject);
            let drawn = drawn.map(|it| Drawn { rows: it.rows().cloned().collect(), starts: it.starts, ends: it.ends });
            let window = self.window.get(&subject);
            if drawn.as_ref() != window {
                report.differ("it draws something else and nothing said so".into(), drawn, window);
            }
            if looks.is_some_and(|looks| !reader.rows(&subject).iter().any(|row| row.id == looks)) {
                report.differ("the row it looks at went".into(), looks, "");
            }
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

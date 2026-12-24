//! One pass of the fold over a log (`Pass`), which cuts each Subject's lines
//! into pieces, and the pages those pieces make.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use ferrite_core::activity::{ActivityEvent, AgentKey, Effect, Pass, Subject};
use ferrite_core::thread_log::page::{Line, Page, Place, Span, Stretch};
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;

use super::log::Log;
use super::saved::{sorted, Filed, Saved};
use super::track::{Piece, Track};
use super::Run;
use crate::store::resumption::{Exchanges, Resumption};

/// Every Subject's history, by the name it goes by where the log ends.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Tracks {
    pub main: Track,
    pub agents: BTreeMap<AgentKey, Filed>,
    /// Each line that gave a Subagent another name, or was the first to use
    /// one of the two, with the name it gave.
    aliases: Vec<(Run, AgentKey)>,
    /// The line that first used a name, where it said nothing else.
    #[serde(serialize_with = "sorted")]
    met: HashMap<AgentKey, Run>,
}

impl Tracks {
    fn new() -> Self {
        Self {
            main: Track::new(Subject::Main),
            agents: BTreeMap::new(),
            aliases: Vec::new(),
            met: HashMap::new(),
        }
    }

    pub fn of(&self, subject: &Subject) -> Option<&Track> {
        match subject {
            Subject::Main => Some(&self.main),
            Subject::Subagent(key) => self.agents.get(key).map(|track| &**track),
        }
    }

    fn of_mut(&mut self, subject: &Subject) -> &mut Track {
        match subject {
            Subject::Main => &mut self.main,
            Subject::Subagent(key) => {
                let track = self.agents.entry(key.clone());
                track.or_insert_with(|| Track::new(subject.clone()).into())
            }
        }
    }
}

/// The log so far, line by line.
pub(super) struct Index {
    /// Read again where a line reaches back past a cut.
    pub log: Log,
    /// How long a piece grows before the next begins.
    pub piece: u64,
    pub pass: Pass,
    pub tracks: Tracks,
    pub resumption: Resumption,
    /// The last line that says anything.
    pub last: Place,
}

impl Index {
    pub fn new(log: Log, piece: u64) -> Self {
        Self {
            log,
            piece,
            pass: Pass::default(),
            tracks: Tracks::new(),
            resumption: Resumption::default(),
            last: Place::at(0),
        }
    }

    /// Forget all that was read.
    pub fn clear(&mut self) {
        self.pass = Pass::default();
        self.tracks = Tracks::new();
        self.resumption = Resumption::default();
        self.last = Place::at(0);
    }

    /// All of it that its log does not say, where that ends at `end`.
    pub fn at_rest(&self, end: u64) -> io::Result<Saved<&Tracks, &Resumption>> {
        Ok(Saved {
            roster: self.pass.roster(|subject| self.rest(&subject, end))?,
            main: self.rest(&Subject::Main, end)?,
            tracks: &self.tracks,
            resumption: &self.resumption,
            last: self.last,
        })
    }

    /// Be what `saved` was taken of. A Subject that has nothing open rests: its
    /// last piece is held once a line is of it (`wake`).
    pub fn go_on_from(&mut self, saved: Saved<Tracks, Resumption>) -> io::Result<()> {
        self.pass = Pass::at_rest(saved.roster, saved.main);
        self.tracks = saved.tracks;
        self.resumption = saved.resumption;
        self.last = saved.last;
        // What is open may go on, or end with its Session.
        self.pass.open().iter().try_for_each(|subject| self.resume(subject))
    }

    pub fn take(&mut self, mut line: Run, record: LogRecord) -> io::Result<()> {
        let place = Place::at(line.at);
        line.spoken = Exchanges::hears(record.as_ref());
        self.resumption.observe(line, record.as_ref());
        let Some(input) = record.input() else {
            return Ok(());
        };
        self.last = place;
        let record = Line { place, record };
        match &input {
            Input::Event(SessionEvent::ConversationReset { .. }) => {
                self.tracks = Tracks::new();
                self.pass.hear(record, None);
                self.tracks.main.take(line);
                self.tracks.main.pieces[0].changed = line.at;
                return Ok(());
            }
            Input::Event(SessionEvent::Activity(ActivityEvent::Alias { from, to })) => {
                return self.alias(line, record, from, to);
            }
            Input::Retired | Input::Revived | Input::Event(SessionEvent::Closed { .. }) => {
                let effect = self.pass.effect(input).expect("Main hears it");
                self.reach(&effect, line)?;
                self.part(&effect, place);
                self.pass.hear(record, None);
                for (subject, landed) in self.pass.landed() {
                    match subject {
                        Subject::Main => self.tracks.main.hear(line, effect.clone(), landed),
                        _ => self.tracks.of_mut(&subject).connected(line, landed),
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        if let Some(name) = self.pass.introduces(&input) {
            self.tracks.met.insert(name, line);
        }
        let Some(effect) = self.pass.effect(input) else {
            self.pass.hear(record, None);
            return Ok(());
        };
        self.reach(&effect, line)?;
        self.part(&effect, place);
        let heard = self.pass.hear(record, Some(&effect.subject));
        if heard.taken {
            let track = self.tracks.of_mut(&effect.subject);
            track.hear(line, effect, heard.landed);
        }
        Ok(())
    }

    /// Hold the last piece of `subject`, which a line is of.
    fn wake(&mut self, subject: &Subject) -> io::Result<()> {
        match self.pass.rests(subject) {
            true => self.resume(subject),
            false => Ok(()),
        }
    }

    /// Hold whole again the pieces that `effect` changes something in.
    fn reach(&mut self, effect: &Effect, line: Run) -> io::Result<()> {
        let subject = &effect.subject;
        self.wake(subject)?;
        let track = self.tracks.of_mut(subject);
        let home = track.reaches(effect, |call| self.pass.has_call(subject, call));
        match home {
            Some(home) if home + 1 < track.pieces.len() => {
                track.fuse(home, line.at);
                self.resume(subject)
            }
            _ => Ok(()),
        }
    }

    /// Start a piece at `place`, where the line that has `effect` stands, if
    /// the last is long enough and the fold can be cut there.
    fn part(&mut self, effect: &Effect, place: Place) {
        let track = self.tracks.of_mut(&effect.subject);
        if track.bytes < self.piece || !self.pass.begins(effect) {
            return;
        }
        if let Some(carried) = self.pass.cut(&effect.subject, place) {
            track.cut(place.offset(), carried);
        }
    }

    /// Pieces `pieces` of `subject`, whose track is `track`.
    pub fn page(&self, subject: &Subject, track: &Track, pieces: Range<usize>) -> io::Result<Page> {
        let next = track.pieces.get(pieces.end).map(|piece| piece.start);
        self.page_of(subject, track, &track.pieces[pieces], next)
    }

    /// What `subject` goes on from while nobody reads it: a page with no line
    /// in it, where the log ends at `end`. While its last row is unfinished it
    /// is the last piece, which has what the next line joins.
    pub fn rest(&self, subject: &Subject, end: u64) -> io::Result<Page> {
        let met = Track::new(subject.clone());
        let track = self.tracks.of(subject).unwrap_or(&met);
        if self.pass.unfinished(subject) {
            let last = track.pieces.len() - 1;
            return self.page(subject, track, last..last + 1);
        }
        let carried = self.pass.carried(subject);
        let rest = track.piece_from(end, carried.expect("a Subject the fold knows"));
        self.page_of(subject, track, &[rest], None)
    }

    /// The page that holds `held`, pieces that end where the one at `next`
    /// starts, or where the log does.
    fn page_of(
        &self,
        subject: &Subject,
        track: &Track,
        held: &[Piece],
        next: Option<u64>,
    ) -> io::Result<Page> {
        let end = next.unwrap_or(u64::MAX);
        let first = &held[0];

        let mut before = first.before.clone();
        let lines = held.iter().flat_map(|piece| &piece.lines);
        let mut lines: Vec<Run> = lines.copied().collect();
        let mut owed = Vec::new();
        let landed = held.iter().flat_map(|piece| &piece.owed);
        // A line names its Subagent as it was known then.
        let named = !before.is_empty() || !lines.is_empty();
        let aliases = self.tracks.aliases.iter().filter(|(_, to)| match subject {
            Subject::Subagent(key) if named => self.pass.resolve(to) == *key,
            _ => false,
        });
        // How the Subject stood is known where the page starts.
        let landed = landed.map(|owed| owed.line);
        let landed = landed.filter(|line| line.at >= first.start);
        for line in landed.chain(aliases.map(|(line, _)| *line)) {
            match line.at {
                at if at < first.start => before.push(line),
                at if at < end => lines.push(line),
                _ => owed.push(line),
            }
        }
        let read = |mut runs: Vec<Run>| -> io::Result<Vec<Line>> {
            runs.sort_unstable();
            runs.dedup();
            self.log.lines(&runs)
        };
        let stretch = Stretch {
            standing: first.standing.clone(),
            before: read(before)?,
            lines: read(lines)?,
            owed: read(owed)?,
        };
        let start = Place::at(first.start);
        let gone = next.is_none().then(|| self.pass.gone_before(subject, start));
        let span = Span {
            start,
            end: next.map(Place::at),
            read: self.last,
        };
        let known_as = track.known_as(first.start).clone();
        Ok(Page::new(
            subject.clone(),
            known_as,
            span,
            gone.flatten(),
            stretch,
        ))
    }

    /// Hold the last piece of `subject` whole again.
    fn resume(&mut self, subject: &Subject) -> io::Result<()> {
        let met = Track::new(subject.clone());
        let track = self.tracks.of(subject).unwrap_or(&met);
        let last = track.pieces.len() - 1;
        let page = self.page(subject, track, last..last + 1)?;
        self.pass.resume(page);
        Ok(())
    }

    /// `record`, at `line`, says `from` is another name of `to`.
    fn alias(&mut self, line: Run, record: Line, from: &AgentKey, to: &AgentKey) -> io::Result<()> {
        let (from, to) = (self.pass.resolve(from), self.pass.resolve(to));
        let subject = Subject::Subagent(to.clone());
        for name in [&from, &to] {
            self.wake(&Subject::Subagent(name.clone()))?;
        }
        // Both names known, the fold draws the two as one.
        let joins = self.pass.knows(&subject);
        if from == to || !self.pass.hear(record, None).taken {
            return Ok(());
        }
        // Whether the two become one depends on what was known of either.
        let met = [&from, &to].map(|name| self.tracks.met.remove(name));
        let lines = met.into_iter().flatten().chain([line]);
        self.tracks
            .aliases
            .extend(lines.map(|line| (line, to.clone())));
        let Some(mut track) = self.tracks.agents.remove(&from) else {
            return Ok(());
        };
        track.names.push((line.at, subject.clone()));
        if let Some(other) = self.tracks.agents.remove(&to) {
            track.join(other.into_track(), line.at);
        }
        self.tracks.agents.insert(to, track);
        if joins {
            self.resume(&subject)?;
        }
        Ok(())
    }
}

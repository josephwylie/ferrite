//! One pass of the fold over a log (`Pass`), which cuts each Subject's lines
//! into pieces, and the pages those pieces make.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Seek, SeekFrom};

use ferrite_core::activity::{ActivityEvent, AgentKey, Pass, Rest, Roster, Subject, Told};
use ferrite_core::thread_log::page::{Line, Page, PageAt, Place, Stretch};
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;

use super::track::Track;
use super::{read, Run};

/// Every Subject's history, by the name it goes by where the log ends.
#[derive(Debug)]
pub(super) struct Tracks {
    pub main: Track,
    pub agents: BTreeMap<AgentKey, Track>,
    /// Each line that gave a Subagent another name, or was the first to use
    /// one of the two, with the name it gave.
    aliases: Vec<(Run, AgentKey)>,
    /// The line that first used a name, where it said nothing else.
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
            Subject::Subagent(key) => self.agents.get(key),
        }
    }

    fn of_mut(&mut self, subject: &Subject) -> &mut Track {
        match subject {
            Subject::Main => &mut self.main,
            Subject::Subagent(key) => {
                let track = self.agents.entry(key.clone());
                track.or_insert_with(|| Track::new(subject.clone()))
            }
        }
    }

    /// The page of `subject` that holds pieces `pieces`. `resolve` names a
    /// Subagent as it is now.
    pub fn page(
        &self,
        file: &File,
        subject: Subject,
        track: &Track,
        pieces: std::ops::Range<usize>,
        resolve: impl Fn(&AgentKey) -> AgentKey,
    ) -> io::Result<Page> {
        let next = track.pieces.get(pieces.end).map(|piece| piece.start);
        let at = next.map_or(PageAt::Newest, |next| PageAt::Before(Place::at(next)));
        let end = next.unwrap_or(u64::MAX);
        let goes_on = pieces.start > 0;
        let held = &track.pieces[pieces];
        let first = &held[0];

        let mut before = first.before.clone();
        let mut lines: Vec<Run> = held
            .iter()
            .flat_map(|piece| &piece.lines)
            .copied()
            .collect();
        let mut owed = Vec::new();
        let landed = held.iter().flat_map(|piece| &piece.owed);
        // A line names its Subagent as it was known then.
        let aliases = match &subject {
            Subject::Main => None,
            Subject::Subagent(key) => Some(self.named(key, resolve)),
        };
        // How the Subject stood is known where the page starts.
        let landed = landed.map(|owed| owed.line);
        let landed = landed.filter(|line| line.at >= first.start);
        for line in landed.chain(aliases.into_iter().flatten()) {
            match line.at {
                at if at < first.start => before.push(line),
                at if at < end => lines.push(line),
                _ => owed.push(line),
            }
        }
        let stretch = Stretch {
            standing: first.standing.clone(),
            before: in_order(file, before)?,
            lines: in_order(file, lines)?,
            owed: in_order(file, owed)?,
        };
        let known_as = track.known_as(first.start).clone();
        let start = Place::at(first.start);
        let names = track.named.clone();
        Ok(Page::new(
            subject, known_as, at, start, stretch, goes_on, names,
        ))
    }

    /// The lines that gave the Subagent now called `key` a name.
    fn named<'a>(
        &'a self,
        key: &'a AgentKey,
        resolve: impl Fn(&AgentKey) -> AgentKey + 'a,
    ) -> impl Iterator<Item = Run> + 'a {
        let lines = self.aliases.iter();
        lines
            .filter(move |(_, to)| resolve(to) == *key)
            .map(|(line, _)| *line)
    }
}

/// Read `runs`, in no order yet.
fn in_order(file: &File, mut runs: Vec<Run>) -> io::Result<Vec<Line>> {
    runs.sort_unstable();
    runs.dedup();
    read(file, &runs)
}

/// The log so far, line by line.
pub(super) struct Index<'a> {
    /// Read again where a line reaches back past a cut.
    file: &'a File,
    /// How long a piece grows before the next begins.
    piece: u64,
    pass: Pass,
    tracks: Tracks,
}

impl<'a> Index<'a> {
    pub fn new(file: &'a File, piece: u64) -> Self {
        Self {
            file,
            piece,
            pass: Pass::default(),
            tracks: Tracks::new(),
        }
    }

    /// The log ends at `end`. Every Subject the fold knows has a history, if
    /// an empty one.
    pub fn finish(mut self, end: Place) -> io::Result<(Tracks, Roster)> {
        let tracks = &mut self.tracks;
        for track in tracks.agents.values_mut().chain([&mut tracks.main]) {
            track.name();
        }
        let roster = self.pass.roster(end, |pass, subject, carried| {
            let Some(track) = tracks.of(subject) else {
                return Ok(Rest::default());
            };
            let mut open = track.made(carried);
            if let (false, Subject::Subagent(key)) = (open.is_empty(), subject) {
                open.extend(tracks.named(key, |key| pass.resolve(key)));
            }
            let open = in_order(self.file, open)?;
            let names = track.named.clone();
            io::Result::Ok(Rest { open, names })
        })?;
        let mut told = std::mem::take(&mut self.tracks.agents);
        for key in roster.agents() {
            let track = told.remove(key);
            let track = track.unwrap_or_else(|| Track::new(Subject::Subagent(key.clone())));
            self.tracks.agents.insert(key.clone(), track);
        }
        Ok((self.tracks, roster))
    }

    pub fn take(&mut self, line: Run, record: LogRecord) -> io::Result<()> {
        let Some(input) = record.input() else {
            return Ok(());
        };
        let place = Place::at(line.at);
        let record = Line { place, record };
        match &input {
            Input::Event(SessionEvent::ConversationReset { .. }) => {
                self.tracks = Tracks::new();
                self.pass.hear(record, None);
                self.tracks.main.take(line);
                return Ok(());
            }
            Input::Event(SessionEvent::Activity(ActivityEvent::Alias { from, to })) => {
                return self.alias(line, record, from, to);
            }
            _ => {}
        }
        if let Some(name) = self.pass.introduces(&input) {
            self.tracks.met.insert(name, line);
        }
        let Some(told) = self.pass.told(input) else {
            self.pass.hear(record, None);
            return Ok(());
        };
        self.reach(&told)?;
        self.part(&told, place);
        let heard = self.pass.hear(record, Some(&told.subject));
        if heard.taken {
            let track = self.tracks.of_mut(&told.subject);
            track.hear(line, told, heard.landed);
        }
        Ok(())
    }

    /// Hold whole again the pieces that `told` changes something in.
    fn reach(&mut self, told: &Told) -> io::Result<()> {
        let subject = &told.subject;
        let track = self.tracks.of_mut(subject);
        let home = track.reaches(told, |call| self.pass.holds(subject, call));
        match home {
            Some(home) if home + 1 < track.pieces.len() => {
                track.fuse(home);
                self.resume(subject)
            }
            _ => Ok(()),
        }
    }

    /// Start a piece at `place`, where the line that says `told` stands, if
    /// the last is long enough and the fold can be cut there.
    fn part(&mut self, told: &Told, place: Place) {
        let track = self.tracks.of_mut(&told.subject);
        if track.bytes < self.piece || !self.pass.begins(told) {
            return;
        }
        if let Some(carried) = self.pass.cut(&told.subject, place) {
            track.cut(place.offset(), carried);
        }
    }

    /// Hold the last piece of `subject` whole again.
    fn resume(&mut self, subject: &Subject) -> io::Result<()> {
        let Some(track) = self.tracks.of(subject) else {
            return Ok(());
        };
        let last = track.pieces.len() - 1;
        // The pass over the log reads on from where it was.
        let mut file = self.file;
        let reading = file.stream_position()?;
        let resolve = |key: &AgentKey| self.pass.resolve(key);
        let page = self
            .tracks
            .page(file, subject.clone(), track, last..last + 1, resolve)?;
        file.seek(SeekFrom::Start(reading))?;
        self.pass.resume(page);
        Ok(())
    }

    /// `record`, at `line`, says `from` is another name of `to`.
    fn alias(&mut self, line: Run, record: Line, from: &AgentKey, to: &AgentKey) -> io::Result<()> {
        let (from, to) = (self.pass.resolve(from), self.pass.resolve(to));
        let subject = Subject::Subagent(to.clone());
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
            track.join(other);
        }
        self.tracks.agents.insert(to, track);
        if joins {
            self.resume(&subject)?;
        }
        Ok(())
    }
}

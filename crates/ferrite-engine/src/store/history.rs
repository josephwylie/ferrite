//! A Thread's log read by what is on screen: one forward pass indexes where
//! each Subject's lines lie, then any page of one Subject reads only its own
//! lines and those it needs from elsewhere. This module alone knows the
//! log's layout; a caller sees an `Opening`, then the older `Page`s an
//! `Activity` asks for.
//!
//! What a page draws is what a replay of the whole log draws there, however
//! the log is cut: `ferrite_core::Activity::open` and `prepend` fold them.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::hash::RandomState;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use ferrite_core::activity::{self, Activity, ActivityInput, AgentKey};
use ferrite_core::header::LoadError;
use ferrite_core::thread_log::activity::PersistedActivity;
use ferrite_core::thread_log::page::{Line, Opening, Outline, Page, PageAt, Place, Stretch, Turn};
use ferrite_core::thread_log::{Header, LogRecord, Record, SCHEMA_VERSION};
use ferrite_core::transcript::Input;
use ferrite_core::ThreadId;
use serde::de::DeserializeOwned;

use said::Said;
use subject::{Run, Subject};

#[cfg(any(test, feature = "test-support"))]
pub mod check;
mod said;
mod subject;

/// How much of a Subject's log one page aims to hold.
const PAGE_BYTES: u64 = 512 * 1024;
/// How long a piece of a page grows before the next begins.
const PIECE_BYTES: u64 = 32 * 1024;

/// How finely a log is cut.
#[derive(Debug, Clone, Copy)]
struct Cuts {
    page: u64,
    piece: u64,
}

const CUTS: Cuts = Cuts {
    page: PAGE_BYTES,
    piece: PIECE_BYTES,
};

/// An alias that holds.
struct Alias {
    line: Run,
    from: AgentKey,
    to: AgentKey,
    /// Both were Subagents already: how `to` stood is how both stand now.
    joins: bool,
}

/// One log as it stood when opened, ready to read a page of.
pub struct History {
    file: File,
    end: u64,
    page_bytes: u64,
    main: Subject,
    /// Every Subagent, by the key its aliases settle on.
    agents: BTreeMap<AgentKey, Subject>,
    /// The Subagents alone, folded: who each key is, and which introductions
    /// and aliases hold.
    roster: Activity,
    /// The lines that made `roster`.
    identities: Vec<Run>,
    aliases: Vec<Alias>,
    /// Subagents first named in a line that does not introduce them.
    unintroduced: Vec<(u64, LogRecord)>,
}

impl super::Store {
    /// Index `id`'s log, holding one line of it at a time.
    pub fn history(&self, id: ThreadId) -> Result<History, LoadError> {
        History::read(id, File::open(self.log_path(id))?, CUTS)
    }
}

impl History {
    fn read(id: ThreadId, file: File, cuts: Cuts) -> Result<Self, LoadError> {
        let mut lines = BufReader::with_capacity(256 * 1024, &file);
        let mut line = Vec::new();
        lines.read_until(b'\n', &mut line)?;
        let header: Header = serde_json::from_slice(&line).map_err(|_| LoadError::Corrupt {
            detail: format!("thread {id} has no readable header"),
        })?;
        if header.schema > SCHEMA_VERSION {
            return Err(LoadError::FutureSchema {
                found: header.schema,
                supported: SCHEMA_VERSION,
            });
        }
        let mut index = Index::new(&file, cuts.piece);
        let mut at = line.len() as u64;
        // The first line that does not parse is where the log ends.
        while let Some((line, record)) = next(&mut lines, &mut line, at)? {
            index.take(line, record)?;
            at = line.end();
        }
        let Index {
            main,
            agents,
            roster,
            identities,
            aliases,
            unintroduced,
            ..
        } = index;
        Ok(Self {
            file,
            end: at,
            page_bytes: cuts.page,
            main,
            agents,
            roster,
            identities,
            aliases,
            unintroduced,
        })
    }

    /// What opens the Thread.
    pub fn opening(&self) -> io::Result<Opening> {
        let newest = self.main.pieces.len();
        let newest = self.page_of(activity::Subject::Main, &self.main, newest)?;
        Ok(Opening::new(self.outline()?, newest))
    }

    /// Who the Thread's Subagents are and where each stands, and Main's
    /// turns.
    fn outline(&self) -> io::Result<Outline> {
        let mut runs = self.identities.clone();
        let mut made = self.unintroduced.clone();
        for (key, agent) in &self.agents {
            runs.extend(agent.outline());
            made.extend(
                agent
                    .thought_begins()
                    .map(|(at, key)| (at, LogRecord::content_break(key))),
            );
            if agent.began().is_some() {
                made.push((self.end, LogRecord::content_began(Some(key.as_str()))));
            }
        }
        Ok(Outline {
            end: Place::at(self.end),
            agents: self.lines(&runs, made)?,
            turns: self
                .main
                .turns
                .iter()
                .map(|turn| Turn {
                    prompt_id: turn.prompt_id.clone(),
                    wake: turn.wake,
                })
                .collect(),
        })
    }

    /// The page of `subject` at `at`. `None` when there is none: the log
    /// names no such Subject, or has grown since `at` was asked for and what
    /// came joined the history on both sides of it, or dropped it. Then what
    /// is loaded is out of date too, and the caller starts over from the
    /// newest.
    pub fn page(&self, subject: &activity::Subject, at: PageAt) -> io::Result<Option<Page>> {
        let subject = self.roster.view().canonical_subject(subject);
        let index = match &subject {
            activity::Subject::Main => &self.main,
            activity::Subject::Subagent(key) => match self.agents.get(key) {
                Some(agent) => agent,
                None => return Ok(None),
            },
        };
        let last = match at {
            PageAt::Newest => Ok(index.pieces.len()),
            PageAt::Before(place) => index
                .pieces
                .binary_search_by_key(&place.offset(), |piece| piece.start),
        };
        match last {
            Ok(last) => self.page_of(subject, index, last).map(Some),
            Err(_) => Ok(None),
        }
    }

    /// The page that ends with the piece before `last`.
    fn page_of(
        &self,
        subject: activity::Subject,
        index: &Subject,
        last: usize,
    ) -> io::Result<Page> {
        let at = match index.pieces.get(last) {
            Some(next) => PageAt::Before(Place::at(next.start)),
            None => PageAt::Newest,
        };
        let Some(newest) = last.checked_sub(1) else {
            let nothing = Stretch {
                before: Vec::new(),
                lines: Vec::new(),
                owed: Vec::new(),
            };
            return Ok(Page::new(subject, at, Place::at(self.end), nothing, false));
        };
        let mut first = newest;
        let mut bytes = index.pieces[newest].bytes();
        while first > 0 && !index.pieces[first].after_rewind {
            bytes += index.pieces[first - 1].bytes();
            if bytes > self.page_bytes {
                break;
            }
            first -= 1;
        }
        let pieces = &index.pieces[first..last];
        let start = pieces[0].start;
        let end = index.pieces.get(last).map_or(self.end, |next| next.start);

        let mut before: Vec<Run> = pieces
            .iter()
            .flat_map(|piece| &piece.before)
            .copied()
            .collect();
        let mut made = Vec::new();
        if at == PageAt::Newest {
            before.extend(index.before_newest());
            let thought = index.thought_begins().filter(|(at, _)| *at < start);
            made.extend(thought.map(|(at, key)| (at, LogRecord::content_break(key))));
            // After any coverage the log names, which stands all the same.
            if let Some((_, key)) = index.began().filter(|(at, _)| *at < start) {
                made.push((start - 1, LogRecord::content_began(key)));
            }
        }
        let mut lines: Vec<Run> = pieces
            .iter()
            .flat_map(|piece| &piece.lines)
            .copied()
            .collect();
        lines.sort_unstable();
        let mut owed: Vec<Run> = pieces
            .iter()
            .flat_map(|piece| &piece.owed)
            .copied()
            .collect();
        let within = |run: &Run| {
            lines
                .binary_search_by(|lines| {
                    if lines.end() <= run.at {
                        std::cmp::Ordering::Less
                    } else if lines.at > run.at {
                        std::cmp::Ordering::Greater
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok()
        };
        owed.retain(|run| !within(run));
        if let activity::Subject::Subagent(key) = &subject {
            // A line names its Subagent as it was known then.
            for alias in self
                .aliases
                .iter()
                .filter(|alias| self.resolve(&alias.to) == *key)
            {
                match alias.line.at {
                    at if at < start => {
                        before.push(alias.line);
                        if alias.joins {
                            let both = [&alias.from, &alias.to];
                            made.extend(both.map(|key| (at, LogRecord::first_seen(key.as_str()))));
                        }
                    }
                    at if at < end => lines.push(alias.line),
                    _ => owed.push(alias.line),
                }
            }
            lines.sort_unstable();
        }
        let before: Vec<Run> = index.complete(before, start).into_iter().collect();
        let stretch = Stretch {
            before: self.lines(&before, made)?,
            lines: self.lines(&lines, Vec::new())?,
            owed: self.lines(&owed, Vec::new())?,
        };
        let start = Place::at(start);
        Ok(Page::new(subject, at, start, stretch, first > 0))
    }

    fn resolve(&self, key: &AgentKey) -> AgentKey {
        resolve(&self.roster, key)
    }

    /// Read `runs`, with `made` among them, in the log's order. A line two
    /// of them hold comes once.
    fn lines(&self, runs: &[Run], mut made: Vec<(u64, LogRecord)>) -> io::Result<Vec<Line>> {
        let mut read = BTreeMap::new();
        for run in runs {
            for (line, record) in read_run::<LogRecord>(&self.file, *run)? {
                read.insert(line.at, record);
            }
        }
        made.sort_by_key(|(at, _)| *at);
        let mut made = made.into_iter().peekable();
        let mut lines = Vec::with_capacity(read.len() + made.len());
        let line = |(at, record)| Line {
            place: Place::at(at),
            record,
        };
        for (at, record) in read {
            while let Some(made) = made.next_if(|(made, _)| *made <= at) {
                lines.push(line(made));
            }
            lines.push(line((at, record)));
        }
        lines.extend(made.map(line));
        Ok(lines)
    }
}

/// The line at `at`, read into `bytes`.
fn next(
    lines: &mut impl BufRead,
    bytes: &mut Vec<u8>,
    at: u64,
) -> io::Result<Option<(Run, Record)>> {
    bytes.clear();
    let len = lines.read_until(b'\n', bytes)?;
    let len = u32::try_from(len).map_err(io::Error::other)?;
    let record = serde_json::from_slice(bytes).ok();
    Ok(record.map(|record| (Run { at, len }, record)))
}

/// The lines of `run`, each with what it says.
fn read_run<T: DeserializeOwned>(mut file: &File, run: Run) -> io::Result<Vec<(Run, T)>> {
    let mut bytes = vec![0; run.len as usize];
    file.seek(SeekFrom::Start(run.at))?;
    file.read_exact(&mut bytes)?;
    let mut at = run.at;
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .map(|bytes| {
            let len = bytes.len() as u32;
            let line = Run { at, len };
            at = line.end();
            Ok((line, serde_json::from_slice(bytes)?))
        })
        .collect()
}

fn resolve(roster: &Activity, key: &AgentKey) -> AgentKey {
    let subject = activity::Subject::Subagent(key.clone());
    match roster.view().canonical_subject(&subject) {
        activity::Subject::Subagent(key) => key,
        activity::Subject::Main => unreachable!("an alias joins two Subagents"),
    }
}

/// The log so far, line by line.
struct Index<'a> {
    /// Read again where two names' lines join.
    file: &'a File,
    piece: u64,
    hasher: RandomState,
    main: Subject,
    agents: BTreeMap<AgentKey, Subject>,
    roster: Activity,
    /// What each key a line used resolved to, until an alias moves it.
    keys: HashMap<String, AgentKey>,
    identities: Vec<Run>,
    aliases: Vec<Alias>,
    unintroduced: Vec<(u64, LogRecord)>,
}

impl<'a> Index<'a> {
    fn new(file: &'a File, piece: u64) -> Self {
        let hasher = RandomState::new();
        Self {
            file,
            piece,
            main: Subject::new(piece, hasher.clone()),
            hasher,
            agents: BTreeMap::new(),
            roster: Activity::default(),
            keys: HashMap::new(),
            identities: Vec::new(),
            aliases: Vec::new(),
            unintroduced: Vec::new(),
        }
    }

    fn take(&mut self, line: Run, record: Record) -> io::Result<()> {
        match &record {
            Record::ConversationReset { .. } => {
                *self = Self {
                    main: self.main.reset(line),
                    hasher: self.hasher.clone(),
                    ..Self::new(self.file, self.piece)
                };
            }
            Record::Activity {
                observation: PersistedActivity::Alias { from, to },
            } => {
                let (from, to) = (from.clone(), to.clone());
                self.alias(
                    line,
                    record,
                    AgentKey::from_stored(from),
                    AgentKey::from_stored(to),
                )?;
            }
            record => {
                let Some(said) = Said::of(record) else {
                    return Ok(());
                };
                match said.key {
                    None => self.main.take(line, &said),
                    Some(key) => {
                        if let Some(key) = self.agent(line, record, key) {
                            let agent = self.agents.entry(key);
                            agent
                                .or_insert_with(|| Subject::new(self.piece, self.hasher.clone()))
                                .take(line, &said);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The Subagent `record` speaks of under `name`, by the key it goes by
    /// now. A replay decides whether it is one: `None` when it took no such
    /// Subagent from this line, and knew none.
    fn agent(&mut self, line: Run, record: &Record, name: &str) -> Option<AgentKey> {
        let key = match self.keys.get(name) {
            Some(key) => key.clone(),
            None => resolve(&self.roster, &AgentKey::from_stored(name.to_owned())),
        };
        let identifies = matches!(
            record,
            Record::Activity {
                observation: PersistedActivity::Discovered { .. }
                    | PersistedActivity::Detached { .. }
            }
        );
        if identifies || !self.agents.contains_key(&key) {
            let subject = activity::Subject::Subagent(key.clone());
            if !self.identify(record.input()) || self.roster.view().subject(&subject).is_none() {
                return None;
            }
            if identifies {
                self.identities.push(line);
            } else {
                let first = LogRecord::first_seen(key.as_str());
                self.unintroduced.push((line.at, first));
            }
        }
        self.keys.insert(name.to_owned(), key.clone());
        Some(key)
    }

    /// Tell the roster, answering whether it took it.
    fn identify(&mut self, input: Input) -> bool {
        !self.roster.apply(ActivityInput::Replay(input)).rejected
    }

    fn alias(&mut self, line: Run, record: Record, from: AgentKey, to: AgentKey) -> io::Result<()> {
        let (from, to) = (resolve(&self.roster, &from), resolve(&self.roster, &to));
        if from == to || !self.identify(record.input()) {
            return Ok(());
        }
        self.keys.clear();
        self.identities.push(line);
        self.aliases.push(Alias {
            line,
            from: from.clone(),
            to: to.clone(),
            joins: self.agents.contains_key(&from) && self.agents.contains_key(&to),
        });
        if let Some(other) = self.agents.remove(&from) {
            match self.agents.get_mut(&to) {
                Some(agent) => {
                    // The pass over the log reads on from where it was.
                    let mut file = self.file;
                    let reading = file.stream_position()?;
                    agent.join(other, line, |run| read_run(self.file, run))?;
                    file.seek(SeekFrom::Start(reading))?;
                }
                None => {
                    self.agents.insert(to, other);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

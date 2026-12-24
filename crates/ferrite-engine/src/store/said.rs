//! What was said in every Thread, read from the logs and searched (ADR
//! 0060): the operator's prompts and Main's answers, as one replaying the
//! log would find them. Held in memory alone, and only while it is asked.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ferrite_core::attachment_transfer::file_name_any;
use ferrite_core::clock;
use ferrite_core::prompt_files;
use ferrite_core::protocol::WireRecord;
use ferrite_core::search::{self, Found, Hit, Passage, Query, Reply, Request, Who};
use ferrite_core::thread_log::activity::Execution as PersistedExecution;
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::plain_answer;

use super::read_mark::ReadMark;
use super::*;

/// How long what was read is kept after the last search.
const UNASKED: Duration = Duration::from_secs(10 * 60);
/// How many hits one Thread, and all of them, may list.
const PER_THREAD: usize = 3;
const LISTED: usize = 30;
/// What an answer round a message holds on each side of it, at most.
const MESSAGES_AROUND: usize = 20;
const BYTES_AROUND: usize = 512 * 1024;
/// How many logs are read at once.
const READERS: usize = 4;

/// The words said in a Store's Threads, for as long as they are searched.
#[derive(Default)]
pub struct Said {
    kept: Mutex<Kept>,
}

#[derive(Default)]
struct Kept {
    logs: HashMap<ThreadId, SaidLog>,
    asked: Option<Instant>,
}

impl Said {
    /// Reads what the logs gained since the last search, then answers. Slow
    /// the first time: never for the Server's pump.
    pub fn answer(&self, store: &Store, request: &Request) -> io::Result<Reply> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.asked = Some(clock::instant());
        match request {
            Request::Find { query } => {
                let Some(query) = Query::of(query) else {
                    return Ok(Reply::Found(Found::default()));
                };
                kept.read_all(store)?;
                Ok(Reply::Found(kept.find(&query)))
            }
            Request::Around { thread, at } => {
                let mut log = kept.logs.remove(thread).unwrap_or_default();
                let read = log.read_on(store, *thread)?;
                let passage = log.around(read, *at)?;
                kept.logs.insert(*thread, log);
                Ok(Reply::Around { passage })
            }
        }
    }

    /// Let go of it all once nobody has searched for `UNASKED`. The Server's
    /// pump calls this, so it waits for no search.
    pub fn expire(&self) {
        let Ok(mut kept) = self.kept.try_lock() else {
            return;
        };
        if kept.asked.is_some_and(|asked| clock::instant().saturating_duration_since(asked) >= UNASKED) {
            *kept = Kept::default();
        }
    }
}

impl Kept {
    /// Read on in every log, the longest unread first so that a short one
    /// never waits behind it.
    fn read_all(&mut self, store: &Store) -> io::Result<()> {
        let mut unread = Vec::new();
        let mut before = std::mem::take(&mut self.logs);
        for id in store.thread_ids()? {
            let log = before.remove(&id).unwrap_or_default();
            match store.log_stat(id) {
                Ok(stat) if log.stat == Some(stat) => {
                    self.logs.insert(id, log);
                }
                Ok(stat) => unread.push((stat.0, id, log)),
                // Deleted since it was listed.
                Err(_) => {}
            }
        }
        unread.sort_by_key(|(size, ..)| *size);
        let unread = Mutex::new(unread);
        let read = Mutex::new(&mut self.logs);
        std::thread::scope(|scope| {
            for _ in 0..READERS {
                scope.spawn(|| loop {
                    let next = unread.lock().unwrap_or_else(PoisonError::into_inner).pop();
                    let Some((_, id, mut log)) = next else {
                        return;
                    };
                    // One that fails is read from the start the next time.
                    if log.read_on(store, id).is_ok() {
                        read.lock().unwrap_or_else(PoisonError::into_inner).insert(id, log);
                    }
                });
            }
        });
        Ok(())
    }

    fn find(&self, query: &Query) -> Found {
        struct Matched<'a> {
            rank: search::Rank,
            thread: ThreadId,
            message: &'a Message,
            /// The message's name (`Hit::at`).
            name: u64,
            at: std::ops::Range<usize>,
        }
        let mut matched: Vec<_> = self
            .logs
            .iter()
            .filter(|(_, log)| !log.owned)
            .flat_map(|(thread, log)| {
                log.heard.messages.iter().filter_map(|message| {
                    let found = query.find(&message.text)?;
                    let rank = std::cmp::Reverse((found.together, message.said_ms));
                    Some(Matched { rank, thread: *thread, message, name: message.at - log.header, at: found.at })
                })
            })
            .collect();
        matched.sort_unstable_by_key(|hit| (hit.rank, hit.thread, std::cmp::Reverse(hit.message.at)));
        // A fork holds its Thread's messages again: the oldest Thread's stay.
        let mut seen = HashSet::new();
        matched.retain(|hit| hit.message.said_ms.is_none() || seen.insert(hit.message.likeness()));
        let total = matched.len();
        let mut listed: HashMap<ThreadId, usize> = HashMap::new();
        let hits = matched
            .into_iter()
            .filter(|hit| {
                let listed = listed.entry(hit.thread).or_default();
                *listed += 1;
                *listed <= PER_THREAD
            })
            .take(LISTED)
            .map(|hit| Hit {
                thread: hit.thread,
                at: hit.name,
                who: hit.message.who,
                line: hit.message.line(query, hit.at),
                said_ms: hit.message.said_ms,
                together: hit.rank.0 .0,
            })
            .collect();
        Found { hits, total }
    }
}

/// One Thread's messages and how far its log was read for them.
#[derive(Default)]
struct SaidLog {
    /// `None` until read.
    mark: Option<ReadMark>,
    /// The log's length and time of change as it was read.
    stat: Option<(u64, SystemTime)>,
    /// How long its first line is. An upgrade writes that line anew and
    /// keeps the bytes after it, so messages are named by where they begin
    /// past it.
    header: u64,
    /// The Factory's own Thread, which the operator's list does not hold.
    owned: bool,
    heard: Conversation,
}

impl SaidLog {
    /// Read what the log gained since the last time, or all of it when it is
    /// no longer the log that was read. Answers the file it now knows: an
    /// upgrade may put another in its place at any moment.
    fn read_on(&mut self, store: &Store, id: ThreadId) -> io::Result<LogRead> {
        ferrite_core::disk::pump::waits();
        let mut log = store.read_log(id)?;
        let file = log.file.metadata()?;
        let stat = (file.len(), file.modified()?);
        if self.stat == Some(stat) {
            return Ok(log);
        }
        let from = match &self.mark {
            Some(mark) if mark.still_marks(&mut log)? => mark.through,
            _ => {
                *self = Self::default();
                0
            }
        };
        log.seek(io::SeekFrom::Start(from))?;
        let through = each_line(&mut log, from, |at, line| {
            if at == 0 {
                self.header = line.len() as u64 + 1;
                self.owned = serde_json::from_slice::<Header>(line).is_ok_and(|header| header.owner.is_some());
                return true;
            }
            match Line::of(line) {
                Line::Passed => {}
                Line::Breaks => self.heard.open = None,
                Line::Heard => match serde_json::from_slice(line) {
                    Ok(record) => self.heard.hear(at, record),
                    Err(_) => self.heard.open = None,
                },
            }
            true
        })?;
        self.mark = Some(ReadMark::of(&mut log, through)?);
        self.stat = Some(stat);
        Ok(log)
    }

    /// The message named `at`, with what stood round it in `log`, the file
    /// `read_on` answered.
    fn around(&self, mut log: LogRead, at: u64) -> io::Result<Option<Passage>> {
        let messages = &self.heard.messages;
        let at = at.saturating_add(self.header);
        let Some(message) = messages
            .binary_search_by_key(&at, |message| message.at)
            .ok()
            .filter(|index| !messages[*index].text.is_empty())
        else {
            return Ok(None);
        };
        // From a prompt where one is near, so the first answer has its own.
        let from = message.saturating_sub(MESSAGES_AROUND);
        let from = (from..=message).find(|index| messages[*index].who == Who::You).unwrap_or(from);
        let next = messages.get(message + 1).map_or(u64::MAX, |next| next.at);
        let until = messages.get(message + 1 + MESSAGES_AROUND).map_or(u64::MAX, |last| last.at);

        let mut before = std::collections::VecDeque::new();
        let mut held = 0;
        let mut records = Vec::new();
        let mut own = 0;
        let mut after = 0;
        let mut earlier = from > 0;
        let mut later = false;
        log.seek(io::SeekFrom::Start(messages[from].at))?;
        each_line(&mut log, messages[from].at, |line_at, line| {
            if line_at >= until || after > BYTES_AROUND {
                later = true;
                return false;
            }
            let Some(record) = shown(line) else {
                return true;
            };
            if line_at < at {
                held += line.len();
                before.push_back((line_at, line.len(), record));
            } else {
                records.push(record);
                if line_at < next {
                    own += 1;
                } else {
                    after += line.len();
                }
            }
            true
        })?;
        // Cut where a message begins, never inside one.
        while held > BYTES_AROUND {
            earlier = true;
            loop {
                held -= before.pop_front().map_or(0, |(_, bytes, _)| bytes);
                let Some((begins, ..)) = before.front() else {
                    break;
                };
                if messages.binary_search_by_key(begins, |message| message.at).is_ok() {
                    break;
                }
            }
        }
        let first = before.len();
        let records = before.into_iter().map(|(.., record)| record).chain(records).collect();
        Ok(Some(Passage { records, message: first..first + own, earlier, later }))
    }
}

/// A line a transcript of Main replays; the Store's own and a Subagent's
/// are not.
fn shown(line: &[u8]) -> Option<WireRecord> {
    if kind_of(line) == Some(b"activity") && matches!(Line::of(line), Line::Passed) {
        return None;
    }
    let record: LogRecord = serde_json::from_slice(line).ok()?;
    record.input().is_some().then(|| WireRecord::Known(Box::new(record)))
}

/// Reads whole lines from `at` on, each with where it starts, until `hear`
/// has had enough or the log ends. Answers where the first line not heard
/// starts. A last line with no newline is not there yet.
fn each_line(log: &mut impl Read, mut at: u64, mut hear: impl FnMut(u64, &[u8]) -> bool) -> io::Result<u64> {
    let mut log = BufReader::with_capacity(1024 * 1024, log);
    // The beginning of a line that runs over the buffer's end.
    let mut begun = Vec::new();
    loop {
        let buffer = log.fill_buf()?;
        if buffer.is_empty() {
            return Ok(at);
        }
        let mut from = 0;
        while let Some(length) = memchr::memchr(b'\n', &buffer[from..]) {
            let piece = &buffer[from..from + length];
            let line = if begun.is_empty() {
                piece
            } else {
                begun.extend_from_slice(piece);
                &begun
            };
            if !hear(at, line) {
                return Ok(at);
            }
            at += line.len() as u64 + 1;
            from += length + 1;
            begun.clear();
        }
        begun.extend_from_slice(&buffer[from..]);
        let read = buffer.len();
        log.consume(read);
    }
}

/// What a line is to the words said, told from how it begins: most of a
/// long log is Subagents' work and tools' output, and is never parsed.
enum Line {
    /// Says nothing, and does not come between an answer's pieces.
    Passed,
    /// Says nothing, and ends the answer before it.
    Breaks,
    /// Worth parsing.
    Heard,
}

fn kind_of(line: &[u8]) -> Option<&[u8]> {
    let kind = line.strip_prefix(br#"{"type":""#)?;
    Some(&kind[..memchr::memchr(b'"', kind)?])
}

impl Line {
    fn of(line: &[u8]) -> Self {
        // Written by something that orders its keys otherwise.
        let Some(kind) = kind_of(line) else {
            return Self::Heard;
        };
        match kind {
            b"activity" => {
                let main: &[u8] = br#"{"type":"activity","observation":{"kind":"main_content""#;
                let any: &[u8] = br#"{"type":"activity","observation":{"kind":""#;
                if line.starts_with(main) || !line.starts_with(any) {
                    Self::Heard
                } else {
                    Self::Passed
                }
            }
            b"text" | b"prompt" | b"prompt_observation" | b"wake" | b"clock" | b"rewind" | b"conversation_reset" => {
                Self::Heard
            }
            b"content_boundary" | b"thinking" | b"reasoning_summary" | b"summary_part" | b"tool_started"
            | b"turn_ended" | b"handover" | b"closed" => Self::Breaks,
            _ => Self::Passed,
        }
    }
}

/// One prompt, or one answer joined from its pieces.
struct Message {
    /// Where in the log the line it began on starts.
    at: u64,
    who: Who,
    said_ms: Option<i64>,
    /// Empty once retracted.
    text: String,
}

impl Message {
    /// Its words round the match `at`: an answer's as they read on screen,
    /// unless what was looked for is in its markup.
    fn line(&self, query: &Query, at: std::ops::Range<usize>) -> String {
        if self.who == Who::Agent {
            let plain = plain_answer(&self.text);
            if let Some(found) = query.find(&plain) {
                return search::line(&plain, found.at);
            }
        }
        search::line(&self.text, at)
    }

    /// The same for a message and its copy in a fork's log, and for no
    /// other: said at one time, as long, and beginning alike.
    fn likeness(&self) -> (Option<i64>, Who, usize, &str) {
        (self.said_ms, self.who, self.text.len(), &self.text[..self.text.floor_char_boundary(64)])
    }
}

/// Joins a log's lines into messages, as `Activity` joins them into Blocks:
/// a rewind, a retraction and a finished item's own words count alike.
#[derive(Default)]
struct Conversation {
    /// In the order they began.
    messages: Vec<Message>,
    /// Each turn's prompt id, and the messages before it.
    turns: Vec<(Option<String>, usize)>,
    /// The messages an identified item wrote.
    items: HashMap<String, Vec<usize>>,
    /// The answer more words would join, and the item it is.
    open: Option<(usize, Option<String>)>,
    /// Items said once and for all, told again by an older log.
    told: HashSet<(Who, String)>,
    retracted: HashSet<String>,
    /// The minute it is in the log.
    now_ms: Option<i64>,
}

impl Conversation {
    fn hear(&mut self, at: u64, record: Record) {
        match record {
            Record::Clock { at } => self.now_ms = stamp_ms(&at).or(self.now_ms),
            Record::Prompt { text, .. } => self.prompt(at, None, text),
            // The Server's words, not the operator's.
            Record::Wake { .. } => self.turn(),
            Record::PromptObservation { sent_at, prompt_id } => {
                self.now_ms = stamp_ms(&sent_at).or(self.now_ms);
                let messages = self.messages.len();
                if let Some((id, before)) = self.turns.last_mut().filter(|(id, _)| id.is_none()) {
                    *id = prompt_id;
                    if *before + 1 == messages {
                        let prompt = &mut self.messages[*before];
                        prompt.said_ms = self.now_ms;
                    }
                }
            }
            Record::Rewind { prompt, dropped } => {
                // As `PromptIds::cut`: a prompt with no id is found by the count.
                let named = self.turns.iter().position(|(id, _)| id.as_deref() == Some(&*prompt));
                let turn = named.unwrap_or_else(|| self.turns.len().saturating_sub(dropped as usize));
                if let Some((_, before)) = self.turns.get(turn).cloned() {
                    self.messages.truncate(before);
                    self.items.retain(|_, wrote| {
                        wrote.retain(|message| *message < before);
                        !wrote.is_empty()
                    });
                }
                self.turns.truncate(turn);
                self.open = None;
            }
            Record::ConversationReset { .. } => *self = Self { now_ms: self.now_ms, ..Self::default() },
            Record::Text { text } => self.answer(at, None, &text),
            Record::Activity { observation: PersistedActivity::MainContent { id, event, .. }, .. } => {
                self.main(at, id, event)
            }
            // It stands between two parts of an answer that are one.
            record if !record.replays() => {}
            _ => self.open = None,
        }
    }

    fn main(&mut self, at: u64, id: Option<String>, event: PersistedExecution) {
        if let PersistedExecution::Retract { ids } = event {
            for id in ids {
                for message in self.items.remove(&id).unwrap_or_default() {
                    self.messages[message].text = String::new();
                }
                self.retracted.insert(id);
            }
            return;
        }
        if id.as_ref().is_some_and(|id| self.retracted.contains(id)) {
            return;
        }
        let mut told_before = |who| id.clone().is_some_and(|id| !self.told.insert((who, id)));
        match event {
            PersistedExecution::Prompt { text } => {
                if !told_before(Who::You) {
                    self.prompt(at, id, text);
                }
            }
            PersistedExecution::Text { text } => {
                if !told_before(Who::Agent) {
                    self.answer(at, id, &(text + "\n\n"));
                }
            }
            PersistedExecution::TextDelta { text } => self.answer(at, id, &text),
            PersistedExecution::TextSnapshot { text } => {
                let wrote = id.as_ref().and_then(|id| self.items.get_mut(id));
                match wrote.map(|wrote| (wrote[0], wrote.split_off(1))) {
                    Some((first, rest)) => {
                        self.messages[first].text = text;
                        for message in rest {
                            self.messages[message].text = String::new();
                        }
                    }
                    None => self.answer(at, id, &text),
                }
            }
            PersistedExecution::ToolCompleted { .. }
            | PersistedExecution::ToolOutputDelta { .. }
            | PersistedExecution::FileChanges { .. }
            | PersistedExecution::TurnDiff { .. }
            | PersistedExecution::Progress { .. }
            | PersistedExecution::TokenUsage { .. }
            | PersistedExecution::ContextUsage { .. }
            | PersistedExecution::UsageDetails { .. } => {}
            _ => self.open = None,
        }
    }

    fn turn(&mut self) {
        self.turns.push((None, self.messages.len()));
        self.open = None;
    }

    fn prompt(&mut self, at: u64, id: Option<String>, text: String) {
        self.turn();
        // A file sent with it goes by its name: where the Store keeps it is
        // nothing the operator said.
        let (mut text, files) = prompt_files::split(text);
        for name in files.iter().filter_map(|file| file_name_any(file)) {
            text.push('\n');
            text.push_str(name);
        }
        self.message(at, Who::You, id, text);
    }

    fn answer(&mut self, at: u64, id: Option<String>, text: &str) {
        match &self.open {
            Some((message, item)) if *item == id => self.messages[*message].text.push_str(text),
            _ => {
                self.message(at, Who::Agent, id.clone(), text.to_owned());
                self.open = Some((self.messages.len() - 1, id));
            }
        }
    }

    fn message(&mut self, at: u64, who: Who, item: Option<String>, text: String) {
        if let Some(item) = item {
            self.items.entry(item).or_default().push(self.messages.len());
        }
        self.messages.push(Message { at, who, said_ms: self.now_ms, text });
    }
}

fn stamp_ms(stamp: &str) -> Option<i64> {
    let since = clock::parse_stamp(stamp)?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

#[cfg(test)]
impl Said {
    pub(super) fn messages(&self, thread: ThreadId) -> Vec<String> {
        let kept = self.kept.lock().unwrap();
        let messages = kept.logs.get(&thread).into_iter().flat_map(|log| &log.heard.messages);
        messages.map(|message| message.text.trim().to_owned()).filter(|text| !text.is_empty()).collect()
    }
}

//! What this computer's Claude and Codex history files say was spent
//! (`ferrite_core::usage_history`). The files are read on a thread of their
//! own, a line at a time, and only the lines that name usage are parsed.
//! What was found is kept beside the store as it is found (`ledger`), with
//! how far into each file that was: a file that has not changed is never
//! opened again, one that grew is read from where it left off, and what a
//! file held outlasts the file.
//!
//! One request can stand in many places: Claude writes a message once for
//! each of its blocks, a resumed or forked session starts with a copy of
//! the one before it, and Codex moves a session it archives. So every
//! request is counted by a key of its own (`Request::key`), once.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrite_core::provider::Provider;
use ferrite_core::usage_history::{prices, Kind, Speed, Spent, Tokens, UsageHistory};
use serde::{Deserialize, Serialize};

mod claude;
mod codex;
mod ledger;

/// How far back the count goes: the page's longest range, and a day for
/// every computer's own midnight.
const KEPT: Duration = Duration::from_secs(92 * 24 * 60 * 60);
/// How long after the files were last looked at an ask has them looked at
/// again: longer than a page waits for what a read found, and short, so
/// Cost opens on what was just spent. An open page asks once a minute.
const FRESH_FOR: Duration = Duration::from_secs(10);
/// How often a long read puts what it has so far on the page.
const TELL_EVERY: Duration = Duration::from_secs(2);
const HALF_HOUR: i64 = 30 * 60;
/// How much of a file before where a read left off must be as it was for
/// the next to go on from there.
const GUARD: u64 = 64;

/// One request to a model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Request {
    /// Unix seconds.
    at: i64,
    model: String,
    #[serde(default)]
    speed: Speed,
    /// The same for every copy of it.
    key: u64,
    #[serde(flatten)]
    tokens: Tokens,
}

/// The first eight bytes of a SHA-256 of `parts`: the same in every build,
/// as what the ledger keeps must be.
fn key(parts: &[&[u8]]) -> u64 {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    let digest = hash.finalize();
    u64::from_le_bytes(digest[..8].try_into().unwrap_or_default())
}

/// How far into a file it was read, and what reading on needs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    size: u64,
    modified_ms: u64,
    #[serde(flatten)]
    end: End,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex: Option<codex::Session>,
}

/// Where a read of a file ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct End {
    /// The end of the last whole line read.
    read_to: u64,
    /// A key of the bytes before `read_to`.
    guard: u64,
}

/// What one read of a file found.
struct Found {
    place: Place,
    requests: Vec<Request>,
    /// Where it was read on from: `requests` are more of the file's. None
    /// where they are all of them.
    more: Option<End>,
}

struct HistoryFile {
    provider: Provider,
    path: PathBuf,
    size: u64,
    modified_ms: u64,
}

/// Where this computer's Claude and Codex keep their history: a session
/// Codex archives leaves the one folder for the other.
pub fn roots() -> Vec<(Provider, PathBuf)> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let home = var("HOME").or_else(|| var("USERPROFILE")).unwrap_or_else(|| ".".into());
    let claude = var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
    let codex = var("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
    vec![
        (Provider::Claude, claude.join("projects")),
        (Provider::Codex, codex.join("sessions")),
        (Provider::Codex, codex.join("archived_sessions")),
    ]
}

/// The Server's count, read by a thread that lives as long as a read.
#[derive(Clone)]
pub struct History {
    roots: Arc<Vec<(Provider, PathBuf)>>,
    ledger: Arc<PathBuf>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    count: UsageHistory,
    reading: bool,
    /// When the last read began.
    read: Option<SystemTime>,
    /// The files as `count` has them (`listing`).
    counted: Option<u64>,
}

impl History {
    /// The count of the history under `roots`, kept in `dir`.
    pub fn new(dir: &Path, roots: Vec<(Provider, PathBuf)>) -> Self {
        Self {
            roots: Arc::new(roots),
            ledger: Arc::new(dir.join("usage-history.jsonl")),
            state: Arc::default(),
        }
    }

    /// The count as it stands, at once. Asking for one that is not fresh
    /// starts a read, unless one is under way.
    pub fn count(&self) -> UsageHistory {
        let mut state = self.lock();
        let now = ferrite_core::clock::system_time();
        let fresh = |at: SystemTime| now.duration_since(at).is_ok_and(|age| age < FRESH_FOR);
        if !state.reading && !state.read.is_some_and(fresh) {
            state.reading = true;
            if state.read.is_none() {
                // Nothing is known yet: not a whole count of nothing.
                state.count.unread = 1;
            }
            state.read = Some(now);
            let history = self.clone();
            let started = std::thread::Builder::new().name("usage-history".into()).spawn(move || history.read());
            if let Err(error) = started {
                ferrite_core::log!("usage history: {error}");
                state.reading = false;
            }
        }
        UsageHistory { reading: state.reading, ..state.count.clone() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn read(&self) {
        let counted = self.lock().counted;
        let origin = origin(&self.roots);
        let read = scan(&self.roots, &self.ledger, SystemTime::now(), counted, |count| {
            self.lock().count = UsageHistory { origin, ..count };
        });
        let counted = read.unwrap_or_else(|error| {
            ferrite_core::log!("usage history: {error}");
            None
        });
        let mut state = self.lock();
        state.counted = counted;
        // Told here too: a scan that found no file changed tells nothing.
        state.count.origin = origin;
        state.count.unread = 0;
        state.reading = false;
    }
}

/// A key of the folders under `roots`: when each was made, which another
/// Server that counts them reads too, whatever path it has them at. 0 where
/// there is none.
fn origin(roots: &[(Provider, PathBuf)]) -> u64 {
    let made = |root: &PathBuf| Some(millis(std::fs::metadata(root).ok()?.created().ok()?).to_le_bytes());
    let made: Vec<_> = roots.iter().filter_map(|(_, root)| made(root)).collect();
    if made.is_empty() {
        return 0;
    }
    key(&made.iter().map(|made| made.as_slice()).collect::<Vec<_>>())
}

/// Bring the ledger up to date with the files under `roots` and count what
/// it holds. `tell` hears the count as it grows, then whole. The files are
/// answered as they were `counted`, for the next scan: where they are still
/// those, nothing is opened, and nothing told. None where one was not read.
fn scan(
    roots: &[(Provider, PathBuf)],
    ledger: &Path,
    now: SystemTime,
    counted: Option<u64>,
    mut tell: impl FnMut(UsageHistory),
) -> io::Result<Option<u64>> {
    let since = now.checked_sub(KEPT).unwrap_or(UNIX_EPOCH);
    let since_ms = millis(since);
    let mut files = Vec::new();
    for (provider, root) in roots {
        list(*provider, root, since_ms, &mut files);
    }
    let mut listed = Some(listing(&files));
    if listed == counted {
        return Ok(listed);
    }
    let mut kept = ledger::Ledger::open(ledger, (since_ms / 1000) as i64)?;
    files.retain(|file| {
        kept.place(&file.path).is_none_or(|place| (place.size, place.modified_ms) != (file.size, file.modified_ms))
    });
    // The newest first, so what the page shows first is what comes first.
    files.sort_by_key(|file| std::cmp::Reverse(file.modified_ms));
    let mut told = Instant::now();
    tell(kept.count(files.len()));
    let left = files.len();
    for (at, file) in files.iter().enumerate() {
        match read_file(file, kept.place(&file.path)) {
            Ok(found) => kept.keep(file, found)?,
            // Gone, or held by its CLI: the next read finds out.
            Err(error) => {
                ferrite_core::log!("usage history: a {} file was not read: {error}", file.provider);
                listed = None;
            }
        }
        if told.elapsed() >= TELL_EVERY {
            tell(kept.count(left - at - 1));
            told = Instant::now();
        }
    }
    kept.close()?;
    if left > 0 {
        tell(kept.count(0));
    }
    Ok(listed)
}

/// A key of `files` as they stand, in whatever order.
fn listing(files: &[HistoryFile]) -> u64 {
    files.iter().fold(0, |sum, file| {
        let path = file.path.as_os_str().as_encoded_bytes();
        sum.wrapping_add(key(&[path, &file.size.to_le_bytes(), &file.modified_ms.to_le_bytes()]))
    })
}

fn millis(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// The history files under `dir` written since `since_ms`. A folder that
/// cannot be read has none: that CLI was never run here.
fn list(provider: Provider, dir: &Path, since_ms: u64, into: &mut Vec<HistoryFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            list(provider, &path, since_ms, into);
        } else if path.extension().is_some_and(|extension| extension == "jsonl") {
            // The path's, not the entry's, which Windows leaves stale while
            // a CLI holds the file open.
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            let modified_ms = metadata.modified().map_or(0, millis);
            if metadata.is_file() && modified_ms >= since_ms {
                into.push(HistoryFile { provider, path, size: metadata.len(), modified_ms });
            }
        }
    }
}

/// Read what `file` holds past `place`, or all of it when what came before
/// is not what was read.
fn read_file(file: &HistoryFile, place: Option<&Place>) -> io::Result<Found> {
    let mut source = File::open(&file.path)?;
    let going_on = match place {
        Some(Place { end, .. }) if end.read_to <= file.size && guard(&mut source, end.read_to)? == end.guard => place,
        _ => None,
    };
    let mut codex = going_on.and_then(|place| place.codex.clone()).unwrap_or_default();
    let mut read_to = going_on.map_or(0, |place| place.end.read_to);
    source.seek(SeekFrom::Start(read_to))?;
    let mut lines = BufReader::with_capacity(256 * 1024, source);
    let (mut line, mut requests) = (Vec::new(), Vec::<Request>::new());
    let mut last: HashMap<u64, usize> = HashMap::new();
    loop {
        line.clear();
        let read = lines.read_until(b'\n', &mut line)?;
        // A line its CLI is still writing is the next read's.
        if read == 0 || line.last() != Some(&b'\n') {
            break;
        }
        read_to += read as u64;
        let mut keep = |request: Request| match last.get(&request.key) {
            Some(&at) => requests[at].tokens.merge(&request.tokens),
            None => {
                last.insert(request.key, requests.len());
                requests.push(request);
            }
        };
        match file.provider {
            Provider::Claude => claude::read(&line, &mut keep),
            Provider::Codex => codex.read(&line, &mut keep),
            Provider::Grok | Provider::Gemini => {}
        }
        // One pasted image can make a line of many megabytes.
        line.shrink_to(1024 * 1024);
    }
    let guard = guard(lines.get_mut(), read_to)?;
    Ok(Found {
        place: Place {
            size: file.size,
            modified_ms: file.modified_ms,
            end: End { read_to, guard },
            codex: (file.provider == Provider::Codex).then_some(codex),
        },
        requests,
        more: going_on.map(|place| place.end),
    })
}

/// A key of the last bytes of `source` before `end`.
fn guard(source: &mut File, end: u64) -> io::Result<u64> {
    let start = end.saturating_sub(GUARD);
    source.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    source.take(end - start).read_to_end(&mut bytes)?;
    Ok(key(&[&bytes]))
}

/// Whether `line` holds `word`: most lines are told apart by this alone.
fn holds(line: &[u8], word: &str) -> bool {
    memchr::memmem::find(line, word.as_bytes()).is_some()
}

fn unix_seconds(stamp: &str) -> Option<i64> {
    Some(millis(ferrite_core::clock::parse_stamp(stamp)?) as i64 / 1000)
}

#[cfg(test)]
mod tests;

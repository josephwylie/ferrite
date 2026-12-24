//! What the history files were found to hold, one line for each read of a
//! file, added as it is read: a scan that is cut short loses nothing but
//! the file it was on. A line that cannot be read takes no request with it
//! while its file is there: the file is read from before it, or whole where
//! a later line went on from it. The lines that others replaced, and what is
//! too old to count, go when they are most of it.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use super::*;

/// The meaning of a line. A ledger of another one is counted afresh.
const SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Entry {
    schema: u32,
    provider: Provider,
    /// A key of the file's path, which may name what it is about.
    file: u64,
    place: Place,
    /// Where these go on from, being more of the file's; else they replace
    /// what it had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    more: Option<End>,
    requests: Vec<Request>,
}

pub(super) struct Ledger {
    path: PathBuf,
    add: BufWriter<File>,
    files: BTreeMap<u64, (Provider, Place, Vec<Request>)>,
    /// Unix seconds from which requests count.
    since: i64,
    /// The lines still in the file and the requests on them, and how many
    /// of the two a new one would leave out.
    lines: usize,
    dead: usize,
}

fn name(path: &Path) -> u64 {
    key(&[path.as_os_str().as_encoded_bytes()])
}

impl Ledger {
    pub(super) fn open(path: &Path, since: i64) -> io::Result<Self> {
        ferrite_core::disk::pump::waits();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut torn = false;
        let mut files = BTreeMap::new();
        let (mut lines, mut dead) = (0, 0);
        match File::open(path) {
            Ok(file) => {
                let mut file = BufReader::new(file);
                let mut line = Vec::new();
                while { line.clear(); file.read_until(b'\n', &mut line)? } > 0 {
                    torn = line.last() != Some(&b'\n');
                    let Some(entry) = serde_json::from_slice::<Entry>(&line).ok().filter(|entry| entry.schema == SCHEMA) else {
                        dead += 1;
                        lines += 1;
                        continue;
                    };
                    lines += 1 + entry.requests.len();
                    dead += put(&mut files, entry, since);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut add = BufWriter::new(OpenOptions::new().create(true).append(true).open(path)?);
        if torn {
            add.write_all(b"\n")?;
        }
        Ok(Self { path: path.to_path_buf(), add, files, since, lines, dead })
    }

    /// Where the last read of the file at `path` left off.
    pub(super) fn place(&self, path: &Path) -> Option<&Place> {
        self.files.get(&name(path)).map(|(_, place, _)| place)
    }

    pub(super) fn keep(&mut self, file: &HistoryFile, found: Found) -> io::Result<()> {
        let entry = Entry {
            schema: SCHEMA,
            provider: file.provider,
            file: name(&file.path),
            place: found.place,
            more: found.more,
            requests: found.requests,
        };
        write(&mut self.add, &entry)?;
        self.add.flush()?;
        self.lines += 1 + entry.requests.len();
        self.dead += put(&mut self.files, entry, self.since);
        Ok(())
    }

    /// Write the ledger anew once half of it counts for nothing.
    pub(super) fn close(&mut self) -> io::Result<()> {
        ferrite_core::disk::pump::waits();
        if self.dead * 2 <= self.lines {
            return Ok(());
        }
        let aside = self.path.with_extension("new");
        let mut whole = BufWriter::new(File::create(&aside)?);
        for (&file, (provider, place, requests)) in &self.files {
            let entry = Entry {
                schema: SCHEMA,
                provider: *provider,
                file,
                place: place.clone(),
                more: None,
                requests: requests.clone(),
            };
            write(&mut whole, &entry)?;
        }
        whole.into_inner().map_err(|error| error.into_error())?.sync_all()?;
        std::fs::rename(&aside, &self.path)?;
        self.add = BufWriter::new(OpenOptions::new().append(true).open(&self.path)?);
        Ok(())
    }

    /// Every request once, by the half hour and what prices it.
    pub(super) fn count(&self, unread: usize) -> UsageHistory {
        let mut requests: HashMap<u64, (Provider, &Request, Tokens)> = HashMap::new();
        for (provider, _, held) in self.files.values() {
            for request in held {
                requests
                    .entry(request.key)
                    .and_modify(|(_, first, tokens)| {
                        tokens.merge(&request.tokens);
                        // The first of its copies says when it was made.
                        if request.at < first.at {
                            *first = request;
                        }
                    })
                    .or_insert((*provider, request, request.tokens));
            }
        }
        let mut spent: BTreeMap<(i64, Kind), Tokens> = BTreeMap::new();
        for (provider, request, tokens) in requests.into_values() {
            let kind = Kind {
                provider,
                model: request.model.clone(),
                speed: request.speed,
                long: prices::long(provider, &request.model, tokens.prompt()),
            };
            spent.entry((request.at.div_euclid(HALF_HOUR) * HALF_HOUR, kind)).or_default().add(&tokens);
        }
        UsageHistory {
            spent: spent.into_iter().map(|((at, kind), tokens)| Spent { at, kind, tokens }).collect(),
            unread,
            ..UsageHistory::default()
        }
    }
}

fn write(into: &mut impl Write, entry: &Entry) -> io::Result<()> {
    serde_json::to_writer(&mut *into, entry)?;
    into.write_all(b"\n")
}

/// Take a line in, and say how much of the file counts for nothing by it.
fn put(files: &mut BTreeMap<u64, (Provider, Place, Vec<Request>)>, entry: Entry, since: i64) -> usize {
    let read = entry.requests.len();
    let recent = entry.requests.into_iter().filter(|request| request.at >= since);
    let again = usize::from(files.contains_key(&entry.file));
    let held = files.entry(entry.file).or_insert_with(|| (entry.provider, Place::default(), Vec::new()));
    let before = held.2.len();
    // The line it goes on from is lost: from no place, it is read whole.
    let whole = entry.more.is_none_or(|end| end == held.1.end);
    held.1 = if whole { entry.place } else { Place::default() };
    if entry.more.is_some() {
        held.2.extend(recent);
        again + read - (held.2.len() - before)
    } else {
        held.2 = recent.collect();
        again + before + read - held.2.len()
    }
}

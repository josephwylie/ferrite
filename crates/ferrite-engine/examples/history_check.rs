//! `history-check <log>...`: whether every page of a Thread's log shows what
//! one replay of the whole log shows, and what indexing it costs.
//! `history-check live <log> <copy> <share> <pages>`: what living on costs a
//! Reader. It opens the first `share` of the log, which it writes to `copy`,
//! scrolls `pages` back in each Subject, then hears the rest line by line.
//! Reads the log only, and prints counts and sizes, never what was said.
//!
//!     cargo run --release -p ferrite-engine --features test-support \
//!         --example history-check -- <log.jsonl>

use std::alloc::{GlobalAlloc, Layout, System};
use std::error::Error;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use ferrite_core::activity::{ActivityInput, Reader, Subject};
use ferrite_core::thread_log::page::{Older, Place};
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;
use ferrite_engine::store::history::{check, History};

/// The heap, and the most it has held since `PEAK` was last set.
struct Counted;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static HEAP: Counted = Counted;

unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(held, Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        System.dealloc(at, layout)
    }
}

fn megabytes(bytes: usize) -> f64 {
    bytes as f64 / 1e6
}

/// What each of `what` took: how often, and how long.
fn print(what: &str, mut took: Vec<Duration>) {
    took.sort();
    let at = |share: f64| {
        let last = took.len().saturating_sub(1) as f64;
        let took = took.get((last * share) as usize).copied();
        took.unwrap_or_default().as_secs_f64() * 1e3
    };
    println!(
        "{what:<15} {} times, median {:.3} ms, p99 {:.3} ms, most {:.3} ms",
        took.len(),
        at(0.5),
        at(0.99),
        at(1.0)
    );
}

/// Index `log`, then compare all its pages with one replay of it.
fn compare(log: &Path) -> Result<bool, Box<dyn Error>> {
    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);
    let (mut history, took) = check::index(log)?;
    println!(
        "index           {:.0} ms, {:.1} MB held, {:.1} MB at most",
        took.as_secs_f64() * 1e3,
        megabytes(HELD.load(Relaxed) - before),
        megabytes(PEAK.load(Relaxed) - before),
    );
    let opens = (0..20).map(|_| {
        let began = Instant::now();
        let reader = history.opening().map(Reader::open);
        let took = began.elapsed();
        reader.map(|_| took)
    });
    print("open", opens.collect::<Result<_, _>>()?);
    let before = HELD.load(Relaxed);
    let opening = history.opening()?;
    let held = HELD.load(Relaxed) - before;
    println!("an opening      {:.2} MB held", megabytes(held));
    drop(opening);
    let report = history.check()?;
    println!("{report}");
    Ok(report.differences.is_empty())
}

fn live(log: &Path, copy: &Path, share: f64, pages: usize) -> Result<(), Box<dyn Error>> {
    let mut lines = BufReader::new(File::open(log)?);
    let opens_at = (std::fs::metadata(log)?.len() as f64 * share) as usize;
    let mut out = File::create(copy)?;
    let (mut line, mut written) = (Vec::new(), 0);
    while written < opens_at && lines.read_until(b'\n', &mut line)? > 0 {
        out.write_all(&line)?;
        written += line.len();
        line.clear();
    }
    let (mut history, _) = check::index(copy)?;
    let mut reader = Reader::open(history.opening()?);
    let agents = reader.view().children().into_iter();
    let agents: Vec<Subject> = agents.map(|agent| agent.subject()).collect();
    for subject in [Subject::Main].iter().chain(&agents) {
        reader.show(subject);
        history.serve(&mut reader)?;
        for _ in 0..pages {
            reader.scroll_back(subject);
            history.serve(&mut reader)?;
        }
    }
    reread(&mut history, &mut reader)?;
    reader.hear(None, ActivityInput::Connect { generation: 1 });
    let [mut heard, mut indexed, mut asked, mut newest, mut older] = [const { Vec::new() }; 5];
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let record: LogRecord = serde_json::from_slice(&line)?;
        let place = Place::at(written as u64);
        let at = Instant::now();
        let input = record.input().map(|input| match input {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::Observe {
                generation: 1,
                event,
                at,
            },
            input => ActivityInput::Main { input, at },
        });
        out.write_all(&line)?;
        written += line.len();
        if let Some(input) = input {
            let began = Instant::now();
            reader.hear(Some(place), input);
            heard.push(began.elapsed());
        }
        let began = Instant::now();
        history.catch_up()?;
        indexed.push(began.elapsed());
        let began = Instant::now();
        let held = reader.held();
        let answers = held.iter().map(|held| history.answer(held));
        let answers = answers.collect::<Result<Vec<_>, _>>()?;
        let lacked = began.elapsed();
        let mut nothing = true;
        for answer in answers.into_iter().flatten() {
            nothing = false;
            let read = |older: &Older| matches!(older, Older::Read(_));
            let read = answer.older.iter().filter(|older| read(older)).count();
            let cut = answer.newest.is_some();
            reader.take(answer);
            if cut {
                newest.push(began.elapsed());
            }
            if read > 0 {
                older.push(began.elapsed());
            }
        }
        if nothing {
            asked.push(lacked);
        }
    }
    println!(
        "Subjects shown  {}, {pages} older pages each",
        agents.len() + 1
    );
    print("hear a line", heard);
    print("index a line", indexed);
    print("ask, for none", asked);
    print("newest again", newest);
    print("older again", older);
    Ok(())
}

/// Read each older page again, as when a line had changed it.
fn reread(history: &mut History, reader: &mut Reader) -> Result<(), Box<dyn Error>> {
    let mut took = Vec::new();
    for mut held in reader.held() {
        for at in 0..held.older.len() {
            let read = std::mem::replace(&mut held.older[at].read, Place::at(0));
            let began = Instant::now();
            let answer = history.answer(&held)?.ok_or("a page still stands")?;
            let taken = reader.take(answer);
            took.push(began.elapsed());
            assert!(taken.older && !taken.newest.rejected);
            held.older[at].read = read;
        }
    }
    print("force a re-read", took);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match &args[..] {
        [] => Err("usage: history-check [live] <log.jsonl>...".into()),
        [mode, log, copy, share, pages] if mode == "live" => {
            let [log, copy] = [log, copy].map(Path::new);
            let (share, pages) = (share.parse().unwrap(), pages.parse().unwrap());
            live(log, copy, share, pages).map(|()| true)
        }
        logs => {
            let mut same = logs.iter().map(|log| compare(Path::new(log)));
            same.try_fold(true, |all, same| Ok(all & same?))
        }
    };
    match done {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("history-check: {error}");
            ExitCode::from(2)
        }
    }
}

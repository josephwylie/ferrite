//! `history-check <log>...`: whether every page of a Thread's log shows what
//! one replay of the whole log shows, and what indexing it costs.
//! `history-check live <log> <copy> <share> <pages>`: what living on costs a
//! Reader. It opens the first `share` of the log, which it writes to `copy`,
//! scrolls `pages` back in each Subject, then hears the rest line by line.
//! `history-check scroll <log>`: what a window's Reader holds as it goes up
//! through all of Main and down again, and what each page costs.
//! `history-check kept <copy>`: the first again, of a log opened by the index
//! kept beside it, which it writes there: give it a copy.
//! `history-check grow <log> <copy> <from>`: what it costs to keep the index
//! beside a log as that grows. It writes the first `from` MB to `copy`, then
//! the rest line by line.
//! Prints counts and sizes, never what was said.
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

use ferrite_core::activity::{ActivityInput, Look, Reader, Subject, DRAWN};
use ferrite_core::thread_log::heard::Heard;
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::LogRecord;
use ferrite_core::transcript::Input;
use ferrite_core::SessionEvent;
use ferrite_engine::store::history::{check, LogPages};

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
    let (history, took) = check::index(log)?;
    println!(
        "index           {:.0} ms, {:.1} MB held, {:.1} MB at most",
        took.as_secs_f64() * 1e3,
        megabytes(HELD.load(Relaxed) - before),
        megabytes(PEAK.load(Relaxed) - before),
    );
    pages(history)
}

/// The same of `log` as the index beside it has it.
fn kept(log: &Path) -> Result<bool, Box<dyn Error>> {
    let (history, [read, written], len) = check::kept(log)?;
    println!(
        "its index       {:.2} MB of {:.1} MB, read in {:.1} ms, written in {:.1} ms",
        megabytes(len as usize),
        megabytes(std::fs::metadata(log)?.len() as usize),
        read.as_secs_f64() * 1e3,
        written.as_secs_f64() * 1e3,
    );
    pages(history)
}

fn grow(log: &Path, copy: &Path, from: f64) -> Result<(), Box<dyn Error>> {
    let check::Growth { grew, read, saves, written } = check::grow(log, copy, (from * 1e6) as u64)?;
    let grew_mib = grew as f64 / f64::from(1 << 20);
    let took: Duration = saves.iter().sum();
    println!(
        "a MiB of log    {:.3} MiB of index written, {:.2} ms to save it, {:.2} ms to read on ({grew_mib:.1} MiB)",
        written as f64 / grew as f64,
        took.as_secs_f64() * 1e3 / grew_mib,
        read.as_secs_f64() * 1e3 / grew_mib,
    );
    print("a save", saves);
    Ok(())
}

fn pages(mut history: LogPages) -> Result<bool, Box<dyn Error>> {
    let opens = (0..20).map(|_| {
        let began = Instant::now();
        let reader = history.opening(None).map(Reader::open);
        let took = began.elapsed();
        reader.map(|_| took)
    });
    print("open", opens.collect::<Result<_, _>>()?);
    let before = HELD.load(Relaxed);
    let opening = history.opening(None)?;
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
    let (mut line, mut header, mut written) = (Vec::new(), 0, 0);
    while written < opens_at && lines.read_until(b'\n', &mut line)? > 0 {
        out.write_all(&line)?;
        if written == 0 {
            header = line.len();
        }
        written += line.len();
        line.clear();
    }
    let (mut history, _) = check::index(copy)?;
    let mut reader = Reader::open(history.opening(None)?).drawing(DRAWN);
    let agents = reader.view().children().into_iter();
    let agents: Vec<Subject> = agents.map(|agent| agent.subject()).collect();
    for subject in [Subject::Main].iter().chain(&agents) {
        if *subject != Subject::Main {
            reader.show(subject);
        }
        history.serve(&mut reader)?;
        for _ in 0..pages {
            history.scroll_back(&mut reader, subject)?;
        }
    }
    reread(&mut history, &mut reader)?;
    reader.hear(Heard::unlogged(ActivityInput::connect(1)));
    let [mut heard, mut nothing, mut something] = [const { Vec::new() }; 3];
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let record: LogRecord = serde_json::from_slice(&line)?;
        let place = Place::at(Place::FIRST.offset() + (written - header) as u64);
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
            reader.hear(Heard::new(Some(place), input));
            heard.push(began.elapsed());
        }
        let Some(question) = reader.ask() else {
            continue;
        };
        let began = Instant::now();
        let answer = history.answer(&question, Place::LAST)?;
        let answered = began.elapsed();
        let update = reader.take(answer).ok_or("an answer in its turn")?;
        if update.changed.is_empty() {
            nothing.push(answered);
        } else {
            something.push(began.elapsed());
        }
    }
    println!(
        "Subjects shown  {}, {pages} older pages each",
        agents.len() + 1
    );
    print("hear a line", heard);
    print("ask, for none", nothing);
    print("ask, for pages", something);
    Ok(())
}

/// What a window's Reader holds as it goes up through all of Main and down
/// again.
fn scroll(log: &Path) -> Result<(), Box<dyn Error>> {
    let main = &Subject::Main;
    let (mut history, _) = check::index(log)?;
    let before = HELD.load(Relaxed);
    let mut reader = Reader::open(history.opening(None)?).drawing(DRAWN);
    let print = |what: &str, held: usize, reader: &Reader| {
        println!(
            "{what:<15} {:.2} MB held, {} rows here, {} pages",
            megabytes(held),
            reader.rows(main).len(),
            reader.starts(main).len()
        );
    };
    print("opened", HELD.load(Relaxed) - before, &reader);
    for up in [true, false] {
        let (mut took, mut most) = (Vec::new(), 0);
        loop {
            let began = Instant::now();
            let question = reader.ask();
            if let Some(question) = &question {
                let answer = history.answer(question, Place::LAST)?;
                reader.take(answer).ok_or("an answer in its turn")?;
                took.push(began.elapsed());
            }
            most = most.max(HELD.load(Relaxed) - before);
            let drawn = reader.drawn(main).ok_or("a Thread with no row")?;
            let row = if up { drawn.rows().next() } else { drawn.rows().next_back() };
            let ends = if up { drawn.starts } else { drawn.ends };
            let row = row.ok_or("a Thread with no row")?.id;
            if ends && question.is_none() {
                break;
            }
            reader.look(main, Look::Rows(row..=row));
        }
        print(if up { "at the start" } else { "at the end" }, HELD.load(Relaxed) - before, &reader);
        println!("on the way      {:.2} MB at most", megabytes(most));
        crate::print(if up { "a page back" } else { "a page on" }, took);
    }
    Ok(())
}

/// Read each older page again, as when a line had changed it.
fn reread(history: &mut LogPages, reader: &mut Reader) -> Result<(), Box<dyn Error>> {
    let mut took = Vec::new();
    let ask = |reader: &mut Reader| {
        reader.unanswered();
        reader.ask().ok_or("it asks when told no answer comes")
    };
    let held = ask(reader)?.held.into_iter().enumerate();
    let pages = held.flat_map(|(of, held)| (0..held.older.len()).map(move |at| (of, at)));
    for (of, at) in pages {
        let mut question = ask(reader)?;
        question.held[of].older[at].read = Place::at(0);
        let began = Instant::now();
        let answer = history.answer(&question, Place::LAST)?;
        let update = reader.take(answer).ok_or("an answer in its turn")?;
        took.push(began.elapsed());
        assert!(!update.changed.is_empty(), "it was read again");
    }
    print("force a re-read", took);
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match &args[..] {
        [] => Err("usage: history-check [live|kept|scroll|grow] <log.jsonl>...".into()),
        [mode, log, copy, share, pages] if mode == "live" => {
            let [log, copy] = [log, copy].map(Path::new);
            let (share, pages) = (share.parse().unwrap(), pages.parse().unwrap());
            live(log, copy, share, pages).map(|()| true)
        }
        [mode, log, copy, from] if mode == "grow" => {
            grow(Path::new(log), Path::new(copy), from.parse().unwrap()).map(|()| true)
        }
        [mode, log] if mode == "kept" => kept(Path::new(log)),
        [mode, log] if mode == "scroll" => scroll(Path::new(log)).map(|()| true),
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

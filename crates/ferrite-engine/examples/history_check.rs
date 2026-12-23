//! `history-check <log>...`: whether every page of a Thread's log shows what
//! one replay of the whole log shows, and what indexing it costs. Reads the
//! log only, and prints counts and sizes, never what was said.
//!
//!     cargo run --release -p ferrite-engine --features test-support \
//!         --example history-check -- <log.jsonl>

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ferrite_engine::store::history::check;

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

fn main() -> ExitCode {
    let logs: Vec<String> = std::env::args().skip(1).collect();
    if let [live, log, copy, share, pages] = &logs[..] {
        assert_eq!(
            live, "live",
            "usage: history-check live <log> <copy> <share> <pages>"
        );
        let (share, pages) = (share.parse().unwrap(), pages.parse().unwrap());
        let lived = ferrite_engine::store::history::reader::live_through(
            Path::new(log),
            Path::new(copy),
            share,
            pages,
        );
        return lived.map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS);
    }
    if logs.is_empty() {
        eprintln!("usage: history-check <log.jsonl>...");
        return ExitCode::from(2);
    }
    let mut same = true;
    for log in logs {
        let before = HELD.load(Relaxed);
        PEAK.store(before, Relaxed);
        let read = check::index(Path::new(&log)).and_then(|(history, took)| {
            println!(
                "index           {:.0} ms, {:.1} MB held, {:.1} MB at most",
                took.as_secs_f64() * 1e3,
                (HELD.load(Relaxed) - before) as f64 / 1e6,
                (PEAK.load(Relaxed) - before) as f64 / 1e6,
            );
            history.check()
        });
        match read {
            Ok(report) => {
                println!("{report}");
                same &= report.differences.is_empty();
            }
            Err(error) => {
                eprintln!("history-check: {error}");
                same = false;
            }
        }
    }
    if same {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

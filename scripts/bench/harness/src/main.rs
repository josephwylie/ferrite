mod fixture;
mod pump_disk;
mod lines;
mod pages;
mod scenarios;
mod scroll_back;
mod threads;
mod window;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use scenarios::{Agent, Before, Composer, Transcript};

#[global_allocator]
static ALLOCATOR: lines::Counting = lines::Counting;

#[derive(Default)]
pub struct Sample {
    pub values: BTreeMap<String, f64>,
    pub errors: u64,
    pub work: String,
}

impl Sample {
    pub fn set(&mut self, name: &str, value: f64) {
        self.values.insert(name.to_string(), value);
    }

    fn print(&self) {
        let line = serde_json::json!({
            "values": self.values,
            "errors": self.errors,
            "work": self.work,
        });
        println!("BENCH {line}");
    }

    fn parse(line: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(line.strip_prefix("BENCH ")?).ok()?;
        Some(Self {
            values: value["values"]
                .as_object()?
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), value.as_f64()?)))
                .collect(),
            errors: value["errors"].as_u64()?,
            work: value["work"].as_str()?.to_string(),
        })
    }
}

pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

struct Metric {
    name: &'static str,
    what: &'static str,
    cases: &'static [Case],
}

struct Case {
    name: &'static str,
    what: &'static str,
    run: fn() -> Sample,
}

const METRICS: &[Metric] = &[
    Metric {
        name: "stream-delta",
        what: "window-thread time per stream delta on the focused Pane",
        cases: &[
            Case {
                name: "heavy",
                what: "after 200 Blocks: 100 Reads and 100 long answer paragraphs, interleaved",
                run: || scenarios::stream(Transcript::Heavy, 0),
            },
            Case {
                name: "easy",
                what: "after one short answer",
                run: || scenarios::stream(Transcript::Easy, 0),
            },
            Case {
                name: "long-answer",
                what: "into one answer that already holds 40 KB of Markdown prose",
                run: || scenarios::stream(Transcript::LongAnswer, 0),
            },
            Case {
                name: "tail1k",
                what: "into one paragraph that already holds 1 KB after its only file chip",
                run: || scenarios::stream(Transcript::Tail(1_000), 0),
            },
            Case {
                name: "tail2k",
                what: "the same, 2 KB",
                run: || scenarios::stream(Transcript::Tail(2_000), 0),
            },
            Case {
                name: "tail4k",
                what: "the same, 4 KB",
                run: || scenarios::stream(Transcript::Tail(4_000), 0),
            },
            Case {
                name: "plain2k",
                what: "into one paragraph of 2 KB with inline code and no file chip",
                run: || scenarios::stream(Transcript::Plain(2_000), 0),
            },
            Case {
                name: "unbroken",
                what: "into one line of 18 KB in a code block, with no place for a word to break",
                run: || scenarios::stream(Transcript::Unbroken(18_000), 0),
            },
        ],
    },
    Metric {
        name: "resize",
        what: "window-thread time per frame while the Panel's edge is dragged beside a long answer",
        cases: &[
            Case {
                name: "chips",
                what: "40 KB of paragraphs with inline code and file chips",
                run: || scenarios::resize(Transcript::LongAnswer),
            },
            Case {
                name: "plain",
                what: "40 KB of paragraphs with inline code and no file chip",
                run: || scenarios::resize(Transcript::LongPlain),
            },
        ],
    },
    Metric {
        name: "pages",
        what: "window-thread time per stream delta in a transcript, by how many older pages it holds",
        cases: &[
            Case {
                name: "older20",
                what: "20 older pages of 200 Blocks each",
                run: || pages::stream(20),
            },
            Case {
                name: "older1",
                what: "1 older page of 200 Blocks",
                run: || pages::stream(1),
            },
        ],
    },
    Metric {
        name: "agents",
        what: "window-thread time per progress line of a running Subagent, by how much history is held",
        cases: &[
            Case {
                name: "agents20",
                what: "20 older pages of 200 Blocks each, every turn of which started a Subagent",
                run: || pages::agents(20),
            },
            Case {
                name: "agents1",
                what: "1 such page",
                run: || pages::agents(1),
            },
            Case {
                name: "turn20",
                what: "one settled turn over 21 pages, which left the Subagents running",
                run: || pages::turn(20),
            },
            Case {
                name: "turn1",
                what: "one settled turn over 2 pages",
                run: || pages::turn(1),
            },
        ],
    },
    Metric {
        name: "typing",
        what: "time from a key going down in the prompt box to the frame that shows its letter",
        cases: &[
            Case {
                name: "long",
                what: "under one finished reply of 3,000 lines of Markdown",
                run: || scenarios::typing(fixture::long_reply(), None),
            },
            Case {
                name: "short",
                what: "under one finished reply of 30 lines",
                run: || scenarios::typing(fixture::short_reply(), None),
            },
            Case {
                name: "beside",
                what: "as long, beside an open side chat that is idle",
                run: || scenarios::typing_beside(Agent::Idle, Composer::Thread),
            },
            Case {
                name: "inside",
                what: "as beside, typed in the side chat",
                run: || scenarios::typing_beside(Agent::Idle, Composer::SideChat),
            },
            Case {
                name: "beside-live",
                what: "as beside, the side chat's agent streaming",
                run: || scenarios::typing_beside(Agent::Streaming, Composer::Thread),
            },
            Case {
                name: "inside-live",
                what: "as inside, the side chat's agent streaming",
                run: || scenarios::typing_beside(Agent::Streaming, Composer::SideChat),
            },
        ],
    },
    Metric {
        name: "switch",
        what: "time from a click on a Thread's nav row to its transcript drawn",
        cases: &[
            Case {
                name: "4mb",
                what: "4 MB log, warm: another client had the Server revive it just before",
                run: || scenarios::switch(fixture::history(4_000_000), Before::Revived),
            },
            Case {
                name: "50kb",
                what: "50 KB log, warm",
                run: || scenarios::switch(fixture::history(50_000), Before::Revived),
            },
            Case {
                name: "child180mb",
                what: "180 MB log, 90% Subagent content, no replay base; cold: parked until the click",
                run: || scenarios::switch(fixture::delegating_history(), Before::Parked),
            },
            Case {
                name: "child180mb-unindexed",
                what: "the same log, cold, and with no index beside it",
                run: || scenarios::switch(fixture::delegating_history(), Before::Unindexed),
            },
            Case {
                name: "child180mb-indexing",
                what: "the same, clicked while the Server's sweep makes its index",
                run: || scenarios::switch(fixture::delegating_history(), Before::Indexing),
            },
            Case {
                name: "child180mb-warm",
                what: "the same log, warm: the Server has its index",
                run: || scenarios::switch(fixture::delegating_history(), Before::Revived),
            },
        ],
    },
    Metric {
        name: "open-subagent",
        what: "time from a click on a finished Subagent's row to its transcript drawn",
        cases: &[Case {
            name: "child180mb",
            what: "the last turn's, in `switch child180mb`'s log",
            run: || scenarios::open_subagent(fixture::delegating_history()),
        }],
    },
    Metric {
        name: "scroll-back",
        what: "the wheel from a Thread's live end to its first line and back, a notch a frame",
        cases: &[
            Case {
                name: "child180mb",
                what: "`switch child180mb-warm`'s Thread",
                run: || scroll_back::scroll_back(fixture::delegating_history()),
            },
            Case {
                name: "long-answers",
                what: "a Thread of 40 answers of 64 KB",
                run: || scroll_back::scroll_back(fixture::long_answers()),
            },
        ],
    },
    Metric {
        name: "link-bytes",
        what: "bytes a watching window is sent for 1,000 stream deltas",
        cases: &[
            Case {
                name: "singly",
                what: "each heard before the next is said",
                run: || scenarios::link_bytes(false),
            },
            Case {
                name: "behind",
                what: "none heard before all are said",
                run: || scenarios::link_bytes(true),
            },
        ],
    },
    Metric {
        name: "server-start",
        what: "time from starting `ferrited server` to its first reply",
        cases: &[
            Case {
                name: "n20",
                what: "20 open Threads, 2 MB logs each",
                run: || scenarios::server_start(fixture::open_threads(20)),
            },
            Case {
                name: "n1",
                what: "1 open Thread, 2 MB log",
                run: || scenarios::server_start(fixture::open_threads(1)),
            },
            Case {
                name: "big1",
                what: "1 open Thread, `switch child180mb`'s log",
                run: || scenarios::server_start(fixture::open_delegating_history()),
            },
        ],
    },
    Metric {
        name: "nav-parked",
        what: "window-thread time per stream delta, by how many Threads are parked",
        cases: &[
            Case {
                name: "parked500",
                what: "500 parked Threads",
                run: || scenarios::stream(Transcript::Easy, 500),
            },
            Case {
                name: "parked0",
                what: "none",
                run: || scenarios::stream(Transcript::Easy, 0),
            },
        ],
    },
    Metric {
        name: "pump-disk",
        what: "time the Server's pump spends in each call into the disk",
        cases: &[
            Case {
                name: "stream",
                what: "`stream-delta heavy`, from its first word on",
                run: || pump_disk::during_stream(),
            },
            Case {
                name: "turns",
                what: "50 prompts, each a turn of its own a second long",
                run: || pump_disk::during_prompts(false),
            },
            Case {
                name: "steers",
                what: "50 prompts, each sent into a running turn",
                run: || pump_disk::during_prompts(true),
            },
        ],
    },
    Metric {
        name: "idle",
        what: "10 s of a window nobody touches, its details card open, by its checkout's size",
        cases: &[
            Case {
                name: "files100k",
                what: "100k tracked files",
                run: || scenarios::idle(100_000),
            },
            Case {
                name: "files10",
                what: "10 tracked files",
                run: || scenarios::idle(10),
            },
        ],
    },
    Metric {
        name: "search",
        what: "words typed into the palette to the messages that say them, and the jump to one",
        cases: &[Case {
            name: "400mb",
            what: "`switch child180mb`'s Thread and 200 parked ones, 400 MB of logs; the Server just started",
            run: || scenarios::search(fixture::many_histories()),
        }],
    },
    Metric {
        name: "provider-lines",
        what: "a provider CLI's line to the events its Session sends, on the reader thread",
        cases: &[
            Case {
                name: "claude-stream",
                what: "4000 text deltas of a word each",
                run: || lines::claude(false),
            },
            Case {
                name: "claude-tool",
                what: "60 Bash and Read results, 16 KB to 1.5 MB of text each",
                run: || lines::claude(true),
            },
            Case {
                name: "codex-stream",
                what: "4000 text deltas of a word each",
                run: || lines::codex(false),
            },
            Case {
                name: "codex-tool",
                what: "60 command results, 16 KB to 1.5 MB of text each",
                run: || lines::codex(true),
            },
        ],
    },
];

/// One row of the report: `case` run by `exe`.
struct Side {
    label: &'static str,
    exe: PathBuf,
    case: &'static Case,
    samples: Vec<Sample>,
    failed: u64,
}

impl Side {
    fn new(label: &'static str, exe: &Path, case: &'static Case) -> Self {
        Self {
            label,
            exe: exe.to_path_buf(),
            case,
            samples: Vec::new(),
            failed: 0,
        }
    }

    fn run(&mut self, metric: &Metric) {
        let child = Command::new(&self.exe)
            .args([metric.name, "--case", self.case.name])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap_or_else(|error| panic!("start {}: {error}", self.exe.display()));
        let pid = child.id();
        let output = child.wait_with_output().expect("wait for a run");
        fixture::forget(pid);
        let sample = String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(Sample::parse);
        match sample {
            Some(sample) if output.status.success() => self.samples.push(sample),
            _ => self.failed += 1,
        }
    }

    fn report(&self) {
        let label = self.label;
        let errors = self.samples.iter().map(|run| run.errors).sum::<u64>() + self.failed;
        let Some(last) = self.samples.last() else {
            println!("{label:<12} (no run finished) errors {errors}");
            return;
        };
        for name in self.samples[0].values.keys() {
            let values: Vec<f64> = self
                .samples
                .iter()
                .filter_map(|run| run.values.get(name).copied())
                .collect();
            let min = values.iter().copied().fold(f64::INFINITY, f64::min);
            let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            println!(
                "{label:<12} {name:<26} {:>4} {:>10.3} {:>10.3} .. {:<8.3} {errors:>6}",
                values.len(),
                median(&values),
                min,
                max
            );
        }
        println!("{label:<12} work: {}", last.work);
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == name)?;
    args.get(at + 1).map(String::as_str)
}

fn isolate() {
    for name in ["FERRITE_SOCKET", "FERRITE_THREAD_ID", "FERRITE_BIN"] {
        std::env::remove_var(name);
    }
    let store = fixture::root()
        .join("default-store")
        .join(std::process::id().to_string())
        .join("threads");
    std::env::set_var("FERRITE_STORE", store);
}

fn usage() -> ! {
    eprintln!(
        "usage: ferrite-bench <metric> [--runs N]\n       \
         ferrite-bench <metric> --case <case> [--base <another ferrite-bench> [--runs N]]"
    );
    for metric in METRICS {
        eprintln!("{}: {}", metric.name, metric.what);
        for case in metric.cases {
            eprintln!("  {:<12} {}", case.name, case.what);
        }
    }
    std::process::exit(2);
}

fn main() {
    isolate();
    let args: Vec<String> = std::env::args().collect();
    if let [_, mode, store] = args.as_slice() {
        match mode.as_str() {
            "serve" => return window::ServerProcess::run(Path::new(store)),
            "index" => return fixture::index_here(Path::new(store)),
            _ => {}
        }
    }
    let Some(metric) = args
        .get(1)
        .and_then(|name| METRICS.iter().find(|metric| metric.name == name))
    else {
        usage()
    };
    let runs: usize = flag(&args, "--runs").and_then(|n| n.parse().ok()).unwrap_or(5);
    let case = flag(&args, "--case").map(|name| {
        let named = metric.cases.iter().find(|case| case.name == name);
        named.unwrap_or_else(|| usage())
    });
    let exe = std::env::current_exe().expect("the bench's own path");
    let mut sides: Vec<Side> = match (case, flag(&args, "--base")) {
        (Some(case), Some(base)) => {
            println!("\n{} {}: base {} against new {}", metric.name, case.name, base, exe.display());
            vec![Side::new("base", Path::new(base), case), Side::new("new", &exe, case)]
        }
        (Some(case), None) => {
            let _cleared = fixture::ForgetOnDrop;
            (case.run)().print();
            return;
        }
        (None, None) => metric.cases.iter().map(|case| Side::new(case.name, &exe, case)).collect(),
        (None, Some(_)) => usage(),
    };
    for run in 0..runs {
        for side in &mut sides {
            eprintln!("bench: {} {} run {}/{runs}", metric.name, side.label, run + 1);
            side.run(metric);
        }
    }
    println!("\n{}: {}", metric.name, metric.what);
    println!(
        "{:<12} {:<26} {:>4} {:>10} {:>21} {:>6}",
        "case", "value", "runs", "median", "range", "errors"
    );
    for side in &sides {
        side.report();
    }
}

//! `ferrite-bench <metric>`: Ferrite's perf baseline, one command per
//! metric. Each runs its heavy and its easy case in turn (A, B, A, B …),
//! each run in a fresh process on a fresh Store unless the metric is
//! measured in this process, and prints per case the median and range of
//! the runs, the errors and the work done. See `scripts/bench/README.md`.
//!
//! Never the operator's Ferrite: every Store is the bench's own, under the
//! temporary folder, and the variables that would reach a running one are
//! dropped before anything starts.

mod fixture;
mod scenarios;
mod window;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

/// One run's numbers, its errors and what it did.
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

/// The median of `values`, which must not be empty.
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

/// What a metric measures and its two cases, heavy first.
struct Metric {
    name: &'static str,
    what: &'static str,
    cases: [&'static str; 2],
    /// Measured in this process, alternating the cases itself.
    in_process: bool,
}

const METRICS: &[Metric] = &[
    Metric {
        name: "stream-delta",
        what: "suspect 1: window-thread time per stream delta on the focused Pane, 200 large Markdown Blocks against a near-empty transcript",
        cases: ["heavy", "easy"],
        in_process: false,
    },
    Metric {
        name: "switch",
        what: "suspect 2: time from a click on a Thread's nav row to its transcript drawn, 4 MB of history against 50 KB",
        cases: ["4mb", "50kb"],
        in_process: false,
    },
    Metric {
        name: "server-start",
        what: "suspect 3: time from starting `ferrited server` to its first reply, 20 open Threads against 1, ~2 MB logs each",
        cases: ["n20", "n1"],
        in_process: false,
    },
    Metric {
        name: "nav-parked",
        what: "suspect 4: window-thread time per stream delta, 500 parked Threads against none",
        cases: ["parked500", "parked0"],
        in_process: false,
    },
    Metric {
        name: "stamp",
        what: "suspect 5: one `checkout_stamp` of a 100k-file checkout against a 10-file one",
        cases: ["files100k", "files10"],
        in_process: true,
    },
];

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == name)?;
    args.get(at + 1).map(String::as_str)
}

/// Drop what would reach the operator's Ferrite, and point every default
/// Store lookup at the bench's own folder.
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

fn main() {
    isolate();
    let args: Vec<String> = std::env::args().collect();
    let Some(metric) = args
        .get(1)
        .and_then(|name| METRICS.iter().find(|metric| metric.name == name))
    else {
        eprintln!("usage: ferrite-bench <metric> [--runs N]\nmetrics:");
        for metric in METRICS {
            eprintln!("  {:<13} {}", metric.name, metric.what);
        }
        std::process::exit(2);
    };
    let runs: usize = flag(&args, "--runs").and_then(|n| n.parse().ok()).unwrap_or(5);
    if let Some(case) = flag(&args, "--case") {
        scenarios::run(metric.name, case).print();
        return;
    }
    let mut samples: BTreeMap<&str, Vec<Sample>> = BTreeMap::new();
    let mut failed: BTreeMap<&str, u64> = BTreeMap::new();
    if metric.in_process {
        for (case, sample) in scenarios::alternate(metric.name, &metric.cases, runs) {
            samples.entry(case).or_default().push(sample);
        }
    } else {
        let exe = std::env::current_exe().expect("the bench's own path");
        for run in 0..runs {
            for case in metric.cases {
                eprintln!("bench: {} {case} run {}/{runs}", metric.name, run + 1);
                let child = Command::new(&exe)
                    .args([metric.name, "--case", case])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::inherit())
                    .spawn()
                    .expect("start a run");
                let pid = child.id();
                let output = child.wait_with_output().expect("wait for a run");
                fixture::forget(pid);
                let sample = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .find_map(Sample::parse);
                match sample {
                    Some(sample) if output.status.success() => {
                        samples.entry(case).or_default().push(sample)
                    }
                    _ => *failed.entry(case).or_default() += 1,
                }
            }
        }
    }
    report(metric, &samples, &failed);
}

fn report(metric: &Metric, samples: &BTreeMap<&str, Vec<Sample>>, failed: &BTreeMap<&str, u64>) {
    println!("\n{}: {}", metric.name, metric.what);
    println!(
        "{:<10} {:<26} {:>4} {:>10} {:>21} {:>6}",
        "case", "value", "runs", "median", "range", "errors"
    );
    for case in metric.cases {
        let runs = samples.get(case).map(Vec::as_slice).unwrap_or_default();
        let errors: u64 = runs.iter().map(|run| run.errors).sum::<u64>()
            + failed.get(case).copied().unwrap_or(0);
        let names: Vec<&String> = runs.first().map(|run| run.values.keys().collect()).unwrap_or_default();
        if names.is_empty() {
            println!("{case:<10} (no run finished) errors {errors}");
        }
        for name in names {
            let values: Vec<f64> = runs.iter().filter_map(|run| run.values.get(name).copied()).collect();
            let min = values.iter().copied().fold(f64::INFINITY, f64::min);
            let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            println!(
                "{case:<10} {name:<26} {:>4} {:>10.3} {:>10.3} .. {:<8.3} {errors:>6}",
                values.len(),
                median(&values),
                min,
                max
            );
        }
        if let Some(last) = runs.last() {
            println!("{case:<10} work: {}", last.work);
        }
    }
}

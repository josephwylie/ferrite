//! The pages of a log are the log: for any log and any cut of it, the
//! outline and the pages, loaded newest first, show what one replay of the
//! whole log shows, in rows and their names, in the Subagents and in state.

use std::collections::BTreeSet;

use ferrite_core::clock::ThreadFixture;
use ferrite_core::ThreadId;

use super::world::World;
use super::*;
use crate::store::compat_tests::scratch;
use crate::store::revive_tests::write_thread;
use crate::store::{Store, ThreadWriter};

/// The ways a log is cut: how long a piece is, and a page.
pub(super) const WAYS: [(u64, u64); 4] = [(1, 1), (300, 1), (300, 2_000), (2_000, 9_000)];

/// Cut one log several ways.
fn check(store: &Store, id: ThreadId, seed: u64) -> usize {
    let _still = ThreadFixture::install(chrono::Local::now());
    let mut pages = 0;
    let mut whole = None;
    for (piece, page) in WAYS {
        let mut history = read(store, id, Cuts { page, piece });
        let whole = whole.get_or_insert_with(|| history.reload().unwrap());
        for most in [usize::MAX, 12] {
            let report = history.compare(whole, most).unwrap();
            if let Some(first) = report.differences.first() {
                let whats = report.differences.iter().map(|it| &it.what);
                panic!(
                    "seed {seed}, pieces of {piece}, pages of {page}, {most} Blocks at most: \
                     {:?}, the first\n{}",
                    whats.collect::<Vec<_>>(),
                    first.detail
                );
            }
            pages += report.pages;
        }
    }
    pages
}

/// What a real log holds, by the tags its lines carry: `Record`'s, then the
/// observation's, the execution's and the report's within it.
const KINDS: &[&str] = &[
    "init",
    "model_changed",
    "conversation_reset",
    "prompt",
    "wake",
    "prompt_observation",
    "clock",
    "rewind",
    "closed",
    "handover",
    "resume_at",
    "text",
    "thinking",
    "tool_started",
    "tool_output",
    "tool_completed",
    "tool_summary",
    "tool_denied",
    "turn_diff",
    "turn_ended",
    "run_state",
    "completion_observation",
    "token_usage",
    "context_usage",
    "usage_details",
    "context_details",
    "progress.phase",
    "progress.plan",
    "progress.plan_steps",
    "progress.plan_settled",
    "progress.task",
    "progress.tasks_snapshot",
    "progress.background",
    "progress.background_snapshot",
    "activity.discovered",
    "activity.status",
    "activity.coverage",
    "activity.detached",
    "activity.alias",
    "activity.background_turn_ended",
    "activity.completion_observation",
    "activity.main_content.text_delta",
    "activity.main_content.thinking_delta",
    "activity.main_content.reasoning_summary_delta",
    "activity.main_content.reasoning_summary_part",
    "activity.main_content.text",
    "activity.main_content.text_snapshot",
    "activity.main_content.thinking_snapshot",
    "activity.main_content.content_boundary",
    "activity.main_content.retract",
    "activity.main_content.tool_started",
    "activity.main_content.tool_output_delta",
    "activity.main_content.file_changes",
    "activity.main_content.tool_completed",
    "activity.main_content.token_usage",
    "activity.main_content.progress.tool",
    "activity.main_content.progress.compacted",
    "activity.content.text_delta",
    "activity.content.reasoning_summary_delta",
    "activity.content.prompt",
    "activity.content.tool_started",
    "activity.content.file_changes",
    "activity.content.tool_completed",
    "activity.content.turn_ended",
    "activity.content.retract",
    "activity.history_content.text",
];

fn kinds_in(store: &Store, id: ThreadId) -> Vec<String> {
    let log = std::fs::read_to_string(store.log_path(id)).unwrap();
    let lines = log.lines().skip(1);
    lines
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let mut kind = line["type"].as_str().unwrap().to_owned();
            let mut within = &line;
            while let Some(next) = ["observation", "event"]
                .iter()
                .find_map(|at| within.get(at))
            {
                kind = format!("{kind}.{}", next["kind"].as_str().unwrap());
                within = next;
            }
            kind
        })
        .collect()
}

pub(super) fn read(store: &Store, id: ThreadId, cuts: Cuts) -> LogPages {
    let mut pages = LogPages::of(store.log_file(id), Weak::new(), store.base_cost(), cuts);
    pages.read_on(END).unwrap();
    pages
}

/// However much of its last lines a read finds, the next goes on from there.
#[test]
fn a_log_is_read_on_from_wherever_its_writer_had_come_to() {
    let store = Store::open(scratch("history-written")).unwrap();
    let id = World::write(&store, 3, 4);
    let (path, cuts) = (store.log_path(id), Cuts { page: 1, piece: 1 });
    let log = std::fs::read(&path).unwrap();
    let last = read(&store, id, cuts).index.last;
    for written in log.len() - 300..log.len() {
        std::fs::write(&path, &log[..written]).unwrap();
        let mut history = read(&store, id, cuts);
        std::fs::write(&path, &log).unwrap();
        history.read_on(END).unwrap();
        let read = (history.end, history.index.last);
        assert_eq!(read, (log.len() as u64, last), "{written} bytes were there");
    }
}

fn pages_show_the_whole_log(seeds: std::ops::Range<u64>) {
    let mut pages = 0;
    let mut kinds = BTreeSet::new();
    for seed in seeds {
        let store = Store::open(scratch(&format!("history-{seed}"))).unwrap();
        let id = World::write(&store, seed, 4 + seed as usize % 24);
        pages += check(&store, id, seed);
        kinds.extend(kinds_in(&store, id));
        if seed % 8 == 0 {
            let id = write_thread(&store, seed, 60);
            pages += check(&store, id, seed);
            kinds.extend(kinds_in(&store, id));
        }
    }
    assert!(pages > 1000, "the logs were barely cut: {pages} pages");
    let missing: Vec<_> = KINDS
        .iter()
        .filter(|kind| !kinds.contains(**kind))
        .collect();
    assert!(missing.is_empty(), "no log has any {missing:?}");
}

#[test]
fn pages_loaded_newest_first_show_what_a_full_replay_shows() {
    pages_show_the_whole_log(0..10);
}

/// A Thread goes on with its provider as its whole log says, whichever line
/// was its last.
#[test]
fn a_reopen_takes_from_the_index_what_all_the_records_say() {
    let _still = ThreadFixture::install(chrono::Local::now());
    let mut owed = 0;
    for seed in 0..8 {
        let store = Store::open(scratch(&format!("history-reopen-{seed}"))).unwrap();
        let id = World::write(&store, seed, 20);
        let (path, cuts) = (store.log_path(id), Cuts { page: 1, piece: 300 });
        let log = std::fs::read_to_string(&path).unwrap();
        let mut end = 0;
        for line in log.split_inclusive('\n') {
            end += line.len();
            let turns = ["init", "handover", "resume_at", "conversation_reset", "rewind", "prompt"];
            let tag = |kind| line.starts_with(&format!("{{\"type\":\"{kind}\""));
            if !turns.into_iter().any(tag) {
                continue;
            }
            std::fs::write(&path, &log[..end]).unwrap();
            let mut history = read(&store, id, cuts);
            let whole = history.reload().unwrap();
            let mut report = check::Report::default();
            history.check_reopening(&whole, &mut report).unwrap();
            owed += usize::from(history.reopening().unwrap().owed.is_some());
            if let Some(first) = report.differences.first() {
                panic!("seed {seed}, after {line}{}\n{}", first.what, first.detail);
            }
        }
    }
    assert!(owed > 5, "hardly a switch was owed: {owed}");
}

/// The same property over more seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn pages_loaded_newest_first_show_what_a_full_replay_shows_across_many_seeds() {
    pages_show_the_whole_log(0..500);
}

impl Store {
    /// `log_pages`, cut otherwise.
    pub(super) fn log_pages_cut(&self, id: ThreadId, writer: &ThreadWriter, cuts: Cuts) -> LogPages {
        LogPages::of(self.log_file(id), writer.follow(), self.base_cost(), cuts)
    }
}

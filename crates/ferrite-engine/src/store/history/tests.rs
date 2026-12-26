//! The pages of a log are the log: for any log and any cut of it, the
//! outline and the pages, loaded newest first, show what one replay of the
//! whole log shows, in rows and their names, in the Subagents and in state.

use std::collections::BTreeSet;

use ferrite_core::activity::{Activity, Live, Reader};
use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::clock::ThreadFixture;
use ferrite_core::disk::slow;
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::Facts;
use ferrite_core::transcript::{Block, Body};
use ferrite_core::{SessionEvent, ThreadId};

use super::world::World;
use super::*;
use crate::store::compat_tests::{lines_from, plant, scratch, FIXTURES};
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
    "prompt_held",
    "prompt_handed",
    "prompts_let_go",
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
    let mut pages = LogPages::of(store.log_file(id), Weak::new(), cuts);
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
        assert_eq!(history.index.last, last, "{written} bytes were there");
        let unread = lines_from(Place::at(history.end), std::str::from_utf8(&log).unwrap());
        assert_eq!(unread, "", "{written} bytes were there");
    }
}

/// A line no reader understands costs itself alone: a Thread that is running
/// opens at any place after it.
#[test]
fn a_damaged_line_is_passed_over() {
    let store = Store::open(scratch("history-damaged")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, binding()).unwrap();
    for prompt in ["before", "damaged", "between"] {
        writer.record_prompt(prompt);
    }
    writer.ended().wait().unwrap();
    drop(writer);
    store.settle_all();
    let log = std::fs::read_to_string(store.log_path(id)).unwrap();
    std::fs::write(store.log_path(id), log.replace("\"damaged\"", "\0\0\0\0\0\0\0\0\0")).unwrap();
    let mut writer = store.writer(id).unwrap();
    writer.record_prompt("after");
    let mut pages = store.log_pages(id, &writer);
    let live = Live::of(&Activity::default(), writer.end());
    let reader = Reader::open(pages.opening(Some(live)).unwrap());
    let said = ["before", "between", "after"];
    assert_eq!(prompts(&reader), said);
    assert_eq!(pages.reopening().unwrap().prompts, said);
}

/// A log an earlier build wrote reads by pages as it replays, a torn last line
/// and one from before Subagents among them, and no row of it goes by another
/// name once it is brought up to date.
#[test]
fn an_older_schemas_log_is_read_by_pages() {
    for (name, log, _, _) in FIXTURES {
        let dir = scratch(&format!("history-{name}"));
        plant(&dir, 5, log);
        let store = Store::open(&dir).unwrap();
        let id = ThreadId::new(5);
        let names = || -> Vec<_> {
            let mut history = read(&store, id, CUTS);
            history.read_on(END).unwrap();
            let whole = history.reload().unwrap();
            whole.view().main().transcript().blocks().iter().map(|row| row.id).collect()
        };
        let before = names();
        // It is brought up to date before anybody reads it by pages.
        drop(store.writer(id).unwrap());
        store.settle_all();
        assert_eq!(names()[..before.len()], before, "{name}");
        assert!(check(&store, id, 0) > 0, "{name}");
    }
}

/// What a place counts from is said by no type, so nothing else ties it to the
/// versions of what names one: a window and a Server of two builds, or drafts
/// saved by the last one, would find another row there.
#[test]
fn a_place_counts_as_the_versions_that_name_it_say() {
    let dir = scratch("history-places");
    let log = [r#"{"schema":21,"provider":"claude"}"#, r#"{"type":"prompt","text":"one"}"#, r#"{"type":"prompt","text":"two"}"#, ""];
    plant(&dir, 5, &log.join("\n"));
    let opening = read(&Store::open(&dir).unwrap(), ThreadId::new(5), CUTS).opening(None).unwrap();
    let opening = serde_json::to_value(opening).unwrap();
    let lines = opening["newest"]["stretch"]["lines"].as_array().unwrap();
    let places: Vec<_> = lines.iter().map(|line| line["place"].as_u64().unwrap()).collect();
    assert_eq!(
        places,
        [1, 32],
        "a place counts from elsewhere: raise `pages` in HistoryShape::OURS, and VERSION in drafts.rs and in \
         cited_sources.rs, and say here where these lines stand now"
    );
}

#[test]
fn a_later_schemas_log_is_refused() {
    let dir = scratch("history-later");
    plant(&dir, 5, "{\"schema\":999,\"provider\":\"claude\"}\n");
    let store = Store::open(&dir).unwrap();
    let mut pages = LogPages::of(store.log_file(ThreadId::new(5)), Weak::new(), CUTS);
    let why = pages.opening(None).err().expect("nothing here can read it").to_string();
    assert!(why.contains("999"), "{why}");
}

/// Its lines wait for a file that is still to be made.
#[test]
fn a_new_thread_is_read_before_its_log_is_there() {
    let store = Store::open(scratch("history-unmade")).unwrap();
    slow::crash_after(Some(0));
    let facts = Facts::of(Provider::Claude);
    let (id, mut writer, made) = store.begin(facts, false, Vec::new()).unwrap();
    writer.record_prompt("at once");
    let mut pages = store.log_pages(id, &writer);
    let read = |pages: &mut LogPages| prompts(&Reader::open(pages.opening(None).unwrap()));
    assert!(!store.log_path(id).exists());
    assert_eq!(read(&mut pages), ["at once"]);

    slow::crash_after(None);
    made.wait().unwrap();
    writer.record_prompt("and later");
    writer.write_fully().unwrap();
    assert_eq!(read(&mut pages), ["at once", "and later"]);
}

/// A switch carries what was said, and reads nothing of what was done.
#[test]
fn an_owed_switch_reads_what_was_said_and_no_more() {
    let store = Store::open(scratch("history-carry")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, binding()).unwrap();
    writer.record_prompt("the ask");
    for call in 0..50 {
        let output = SessionEvent::ToolOutputDelta {
            id: call.to_string(),
            text: "z".repeat(20_000),
        };
        writer.record_event(&output, None);
    }
    let text = "the answer".into();
    writer.record_event(&SessionEvent::TextDelta { text }, None);
    writer.record_handover(Provider::Claude, Provider::Codex, None).unwrap();
    writer.write_fully().unwrap();
    let mut pages = store.log_pages(id, &writer);
    pages.read_on(END).unwrap();

    let before = store.bytes_read();
    let owed = pages.reopening().unwrap().owed.expect("nothing was sent since");
    let read = store.bytes_read() - before;
    assert_eq!(owed.exchanges, [("the ask".into(), "the answer".into())]);
    assert!(read < 10_000, "{read} bytes of a megabyte");
}

fn binding() -> WorkspaceBinding {
    WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    }
}

fn prompts(reader: &Reader) -> Vec<String> {
    let rows = reader.view().main().transcript().blocks();
    let prompt = |row: &Block| match &row.body {
        Body::Prompt(text) => Some(text.clone()),
        _ => None,
    };
    rows.iter().filter_map(prompt).collect()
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
        LogPages::of(self.log_file(id), writer.follow(), cuts)
    }

    /// Have each log cut into pieces of `piece` bytes, and pages of `page`.
    pub(crate) fn cut_into(mut self, piece: u64, page: u64) -> Self {
        self.cuts = Cuts { page, piece };
        self
    }

    /// What one replay of the whole log of `id` makes of it.
    pub(crate) fn reloaded(&self, id: ThreadId) -> Activity {
        read(self, id, Cuts { page: 1, piece: 1 }).reload().unwrap()
    }

    /// End the log of `id` after its first lines, and answer the others. Its
    /// header stays, and one line of its at least goes.
    pub(crate) fn split_log(&self, id: ThreadId, at: impl FnOnce(usize) -> usize) -> Vec<String> {
        let path = self.log_path(id);
        let log = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = log.split_inclusive('\n').map(str::to_owned).collect();
        let rest = lines.split_off(1 + at(lines.len() - 1));
        std::fs::write(&path, lines.concat()).unwrap();
        rest
    }
}

/// To have a log's pages costs nothing until one is asked for.
#[test]
fn no_byte_of_a_log_is_read_before_the_first_question() {
    let store = Store::open(scratch("pages-unasked")).unwrap();
    let binding = WorkspaceBinding::Main { checkout: store.dir().into() };
    let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
    writer.record_prompt("asked once");
    writer.write_fully().unwrap();
    let before = store.bytes_read();
    let mut pages = store.log_pages(id, &writer);
    assert_eq!(store.bytes_read(), before);
    pages.opening(None).unwrap();
    assert!(store.bytes_read() > before);
}

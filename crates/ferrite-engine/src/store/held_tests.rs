//! The operator's prompts in the log from the moment they are accepted
//! (schema 21): every reader finds the ones no agent has read, however
//! little of the log it reads, and nobody hears of one before a sync has it.

use super::compat_tests::{plant, scratch};
use super::*;
use ferrite_core::activity::ActivityLimits;
use ferrite_core::thread_log::{Handed, Went};
use std::sync::atomic::{AtomicBool, Ordering};

fn main() -> WorkspaceBinding {
    WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    }
}

/// The held prompts a revive finds, as `id: text`.
fn held(store: &Store, id: ThreadId) -> Vec<String> {
    let revival = store.revive(id).unwrap();
    let held = revival.snapshot().held_prompts();
    held.into_iter().map(|held| format!("{}: {}", held.id, held.text)).collect()
}

fn hold(writer: &mut ThreadWriter, id: &str, replaces: &[&str]) {
    let replaces = replaces.iter().map(ToString::to_string).collect();
    writer.hold_prompt(id, &format!("text of {id}"), replaces, None).unwrap().wait().unwrap();
}

/// Turns enough that a revive reads from a base, past what is before them.
fn long_turns(writer: &mut ThreadWriter) {
    for turn in 0..200 {
        writer.record_prompt(&format!("turn {turn}"));
        writer.record_event(&SessionEvent::TextDelta { text: "w".repeat(10_000) }, None);
        writer.record_event(
            &SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None },
            None,
        );
    }
}

/// Each prompt is held until the record that says what became of it.
#[test]
fn a_held_prompt_is_in_the_log_until_something_becomes_of_it() {
    let store = Store::open(scratch("held-until")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    for prompt in ["waits", "read", "taken-back", "joined-1", "joined-2"] {
        hold(&mut writer, prompt, &[]);
    }
    writer.record_sent("read", "text of read");
    writer.let_go_prompts(vec!["taken-back".into()], None);
    hold(&mut writer, "joined", &["joined-1", "joined-2"]);
    writer.park();

    assert_eq!(held(&store, id), ["waits: text of waits", "joined: text of joined"]);
    let read = store.load(id).unwrap();
    assert_eq!(read.prompt_texts(), ["text of read"], "only what an agent has is history");
    assert_eq!(read.inputs().len(), 1, "and only that is drawn");
}

/// A prompt's agent waits for its sync, which starts as soon as the line is
/// written: none is left for the worker's next look, half a second on.
#[test]
fn a_held_prompt_is_synced_as_soon_as_it_is_written() {
    let store = Store::open(scratch("held-at-once")).unwrap();
    let (_id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    // Whoever asks after the log meanwhile makes its writer hold it longer.
    let (log, over) = (writer.log.clone(), std::sync::Arc::new(AtomicBool::new(false)));
    let asking = over.clone();
    let asks = std::thread::spawn(move || {
        while !asking.load(Ordering::Relaxed) {
            log.wake();
        }
    });
    let late = (0..200)
        .filter(|prompt| {
            let asked = std::time::Instant::now();
            hold(&mut writer, &format!("prompt-{prompt}"), &[]);
            asked.elapsed() >= std::time::Duration::from_millis(400)
        })
        .count();
    over.store(true, Ordering::Relaxed);
    asks.join().unwrap();
    assert!(late <= 2, "{late} of 200 waited, which a busy drive does not explain");
}

/// A long Thread's revive reads from a base; a rewind and a reset take what
/// was said. A prompt held before all of it is still the operator's.
#[test]
fn a_held_prompt_outlives_a_short_replay_a_rewind_and_a_reset() {
    let limits = ActivityLimits {
        max_children: 3,
        blocks_per_subject: 40,
        content_bytes_per_subject: 4096,
        dedup_ids_per_subject: 256,
    };
    let store = Store::open(scratch("held-outlives")).unwrap().scaled(64 * 1024, limits);
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("cut");
    writer.record_prompt_observation("7:31 pm", Some("cut"));
    hold(&mut writer, "early", &[]);
    hold(&mut writer, "later", &[]);
    hold(&mut writer, "read", &[]);
    let to = Handed { provider: Provider::Codex, session: Some("conversation".into()) };
    writer.hand_prompt("early", to.clone()).unwrap().wait().unwrap();
    writer.record_rewind("cut", 1).wait().unwrap();
    writer.record_event(&SessionEvent::ConversationReset { session_id: "next".into() }, None);
    writer.record_sent("read", "text of read");
    long_turns(&mut writer);
    writer.park();
    store.settle_all();

    let before = store.bytes_read();
    let both = ["early: text of early", "later: text of later"];
    assert_eq!(held(&store, id), both, "in the order they were sent, not handed");
    let whole = fs::metadata(store.log_path(id)).unwrap().len();
    assert!(store.bytes_read() - before < whole / 2, "the revive read the whole log");

    // The next mark's base carries it too: it was only seeded this time.
    let mut writer = store.writer(id).unwrap();
    writer.record_event(&SessionEvent::TextDelta { text: "w".repeat(100_000) }, None);
    writer.park();
    store.settle_all();
    assert_eq!(held(&store, id), both);
    let revival = store.revive(id).unwrap();
    let handed: Vec<_> = revival.snapshot().held_prompts().into_iter().map(|held| held.went).collect();
    assert_eq!(handed, [Went::To(to), Went::Nowhere], "and whom each went to");
}

/// A fork is another conversation: what its source holds is still its
/// source's to send.
#[test]
fn a_fork_holds_none_of_its_sources_prompts() {
    let store = Store::open(scratch("held-fork")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("said");
    hold(&mut writer, "waits", &[]);
    let fork = store.fork(store.log_at(id, &mut writer), None, None).unwrap();
    assert_eq!(held(&store, fork), Vec::<String>::new());
    assert_eq!(store.load(fork).unwrap().prompt_texts(), ["said"]);
    writer.park();
    assert_eq!(held(&store, id), ["waits: text of waits"]);
}

/// Whoever waits for a held prompt hears nothing while the drive has not
/// taken it, and the disk's refusal of its line at once.
#[test]
fn a_held_prompt_is_told_of_once_a_sync_has_it() {
    use std::sync::atomic::Ordering;
    let store = Store::open(scratch("held-synced")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    store.faults().fail_sync.store(true, Ordering::SeqCst);
    let receipt = writer.hold_prompt("slow", "text", Vec::new(), None).unwrap();
    writer.write_now().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(receipt.poll(), None, "written, and no sync has it");
    store.faults().fail_sync.store(false, Ordering::SeqCst);
    receipt.wait().unwrap();

    store.faults().fail_commit.store(true, Ordering::SeqCst);
    let refused = writer.hold_prompt("refused", "text", Vec::new(), None).unwrap();
    assert!(refused.wait().is_err());
    store.faults().fail_commit.store(false, Ordering::SeqCst);
    writer.park();
    assert_eq!(held(&store, id), ["slow: text"]);
}

/// A log from before held prompts, with `queue.json` beside it.
fn planted(name: &str, queue: &str) -> (Store, ThreadId) {
    let dir = scratch(name);
    let header = r#"{"schema":20,"provider":"claude","workspace":null,"session_project_root":null,"model":null,"project_id":null,"title":null,"effort":null}"#;
    let prompt = r#"{"type":"prompt","text":"said"}"#;
    plant(&dir, 4, &format!("{header}\n{prompt}\n"));
    fs::write(dir.join("4").join("queue.json"), queue).unwrap();
    (Store::open(&dir).unwrap(), ThreadId::new(4))
}

/// Every place a prompt stood in `queue.json`.
const QUEUED: &str = r#"{"pending":{"b":"handed over"},"consumed":["x"],
    "after_turn":[{"id":"d","text":"after the turn"}],
    "awaiting":[{"id":"b","text":"handed over"},{"id":"c","text":"for the Session"}],
    "recovered":[["came back",false]]}"#;
const MOVED: [&str; 4] = ["came back", "handed over", "for the Session", "after the turn"];

fn texts(store: &Store, id: ThreadId) -> Vec<String> {
    let revival = store.revive(id).unwrap();
    revival.snapshot().held_prompts().into_iter().map(|held| held.text).collect()
}

/// The upgrade moves what `queue.json` held into the log, in the order it
/// was to go, and the file is gone.
#[test]
fn an_upgrade_moves_queue_json_into_the_log() {
    let (store, id) = planted("held-upgrade", QUEUED);
    let revival = store.revive(id).unwrap();
    let held = revival.snapshot().held_prompts();
    let handed: Vec<_> = held.iter().filter(|held| matches!(held.went, Went::To(_))).map(|held| held.text.as_str()).collect();
    assert_eq!(handed, ["handed over"], "the one an agent may have");
    drop(revival);
    assert_eq!(texts(&store, id), MOVED);
    assert_eq!(store.unread_queue(id), None);
    assert!(!store.dir().join("4").join("queue.json").exists());
    store.settle_all();
    assert_eq!(texts(&store, id), MOVED, "once");
}

/// What the upgrade moved is carried past a long Thread's short replay, as
/// what was sent since is.
#[test]
fn what_an_upgrade_moved_outlives_a_short_replay() {
    let limits = ActivityLimits {
        max_children: 3,
        blocks_per_subject: 40,
        content_bytes_per_subject: 4096,
        dedup_ids_per_subject: 256,
    };
    let (store, id) = planted("held-upgrade-carried", QUEUED);
    let store = store.scaled(64 * 1024, limits);
    let mut writer = store.writer(id).unwrap();
    long_turns(&mut writer);
    writer.park();
    store.settle_all();
    assert_eq!(texts(&store, id), MOVED);
}

/// An upgrade a crash cuts short is made again by the next: at every step
/// each prompt is there once.
#[test]
fn an_upgrade_cut_short_moves_each_prompt_once() {
    for step in [ReplaceStep::Write, ReplaceStep::Sync, ReplaceStep::Rename, ReplaceStep::Durable] {
        let (store, id) = planted(&format!("held-upgrade-{step:?}"), QUEUED);
        store.faults().fail_replace_at(Some(step));
        let _ = store.revive(id);
        store.faults().fail_replace_at(None);
        assert_eq!(texts(&store, id), MOVED, "{step:?}");
        assert_eq!(texts(&store, id), MOVED, "{step:?}, read again");
    }
    // Between the rename and the end of `queue.json`.
    let (store, id) = planted("held-upgrade-both", QUEUED);
    drop(store.revive(id).unwrap());
    fs::write(store.dir().join("4").join("queue.json"), QUEUED).unwrap();
    assert_eq!(texts(&store, id), MOVED, "the log has them");
    assert_eq!(store.unread_queue(id), None);
}

/// A `queue.json` nobody can read is left where it is, for the operator.
#[test]
fn an_upgrade_leaves_a_queue_json_it_cannot_read() {
    let (store, id) = planted("held-unreadable", "{ not json");
    assert_eq!(held(&store, id), Vec::<String>::new());
    assert_eq!(store.unread_queue(id), Some(store.dir().join("4").join("queue.json")));
}

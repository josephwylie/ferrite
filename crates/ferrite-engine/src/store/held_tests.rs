//! The operator's prompts in the log from the moment they are accepted
//! (schema 21): every reader finds the ones no agent has read, however
//! little of the log it reads, and nobody hears of one before a sync has it.

use super::compat_tests::{plant, scratch};
use super::*;
use ferrite_core::thread_log::{Handed, HeldPrompt, Went};
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn main() -> WorkspaceBinding {
    WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    }
}

/// The held prompts a reopening finds in the log's index.
fn found(store: &Store, id: ThreadId) -> Vec<HeldPrompt> {
    let writer = store.writer(id).unwrap();
    let held = store.log_pages(id, &writer).reopening().unwrap().held;
    writer.close();
    held
}

/// The same, as `id: text`.
fn held(store: &Store, id: ThreadId) -> Vec<String> {
    found(store, id).into_iter().map(|held| format!("{}: {}", held.id, held.text)).collect()
}

fn hold(writer: &mut ThreadWriter, id: &str, replaces: &[&str]) {
    let replaces = replaces.iter().map(ToString::to_string).collect();
    writer.hold_prompt(id, &format!("text of {id}"), replaces, None).unwrap().wait().unwrap();
}

/// Turns enough for many pages.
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
/// written: none is left for the worker's next look of its own, half a second
/// on. Here it takes none, so one that is left is never synced. One is late if
/// it took a quarter of a second in which the computer started a thread and
/// synced a file ten times over: a busy one does not.
#[test]
fn a_held_prompt_is_synced_as_soon_as_it_is_written() {
    let dir = scratch("held-at-once");
    let store = Store::open(dir.clone()).unwrap();
    store.faults().no_sweep.store(true, Ordering::Relaxed);
    let (_id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let over = AtomicBool::new(false);
    let syncs = AtomicUsize::new(0);
    let beside = std::fs::File::create(dir.join("beside")).unwrap();
    // Whoever asks after the log meanwhile makes its writer hold it longer.
    let log = writer.log.clone();
    let waits: Vec<_> = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                log.wake();
            }
        });
        scope.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                let sync = || (&beside).write_all(b"a line").and_then(|()| beside.sync_all());
                std::thread::scope(|scope| scope.spawn(sync).join()).unwrap().unwrap();
                syncs.fetch_add(1, Ordering::Relaxed);
            }
        });
        let waits = (0..200)
            .map_while(|prompt| {
                let (asked, before) = (Instant::now(), syncs.load(Ordering::Relaxed));
                let held = writer.hold_prompt(&format!("prompt-{prompt}"), "its text", Vec::new(), None).unwrap();
                while held.poll().is_none() && asked.elapsed() < Duration::from_secs(60) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                let synced = matches!(held.poll(), Some(Ok(())));
                synced.then(|| (asked.elapsed(), syncs.load(Ordering::Relaxed) - before))
            })
            .collect();
        over.store(true, Ordering::Relaxed);
        waits
    });
    assert_eq!(waits.len(), 200, "the next prompt was left for a look the worker takes unasked");
    let late: Vec<_> = waits.iter().filter(|(took, syncs)| *took >= Duration::from_millis(250) && *syncs >= 10).collect();
    assert!(late.len() <= 2, "{} of 200 waited, which a busy computer does not explain: {late:?}", late.len());
}

/// A long Thread opens at its newest page; a rewind and a reset take what was
/// said. A prompt held before all of it is still the operator's.
#[test]
fn a_held_prompt_outlives_its_page_a_rewind_and_a_reset() {
    let store = Store::open(scratch("held-outlives")).unwrap().scaled(64 * 1024);
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("cut");
    writer.record_prompt_observation("7:31 pm", Some("cut"));
    hold(&mut writer, "early", &[]);
    hold(&mut writer, "later", &[]);
    hold(&mut writer, "read", &[]);
    let to = Handed { provider: Provider::Codex, session: Some("conversation".into()) };
    writer.hand_prompt("early", to.clone()).unwrap().wait().unwrap();
    writer.record_input(&Input::Rewind { prompt: "cut".into(), dropped: 1 });
    writer.record_event(&SessionEvent::ConversationReset { session_id: "next".into() }, None);
    writer.record_sent("read", "text of read");
    long_turns(&mut writer);
    writer.park();
    store.settle_all();

    let both = ["early: text of early", "later: text of later"];
    assert_eq!(held(&store, id), both, "in the order they were sent, not handed");
    let handed: Vec<_> = found(&store, id).into_iter().map(|held| held.went).collect();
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
    found(store, id).into_iter().map(|held| held.text).collect()
}

/// The upgrade moves what `queue.json` held into the log, in the order it
/// was to go, and the file is gone.
#[test]
fn an_upgrade_moves_queue_json_into_the_log() {
    let (store, id) = planted("held-upgrade", QUEUED);
    let held = found(&store, id);
    let handed: Vec<_> = held.iter().filter(|held| matches!(held.went, Went::To(_))).map(|held| held.text.as_str()).collect();
    assert_eq!(handed, ["handed over"], "the one an agent may have");
    assert_eq!(texts(&store, id), MOVED);
    assert_eq!(store.unread_queue(id), None);
    assert!(!store.dir().join("4").join("queue.json").exists());
    store.settle_all();
    assert_eq!(texts(&store, id), MOVED, "once");
}

/// An upgrade a crash cuts short is made again by the next: at every step
/// each prompt is there once.
#[test]
fn an_upgrade_cut_short_moves_each_prompt_once() {
    for step in [ReplaceStep::Write, ReplaceStep::Sync, ReplaceStep::Rename, ReplaceStep::Durable] {
        let (store, id) = planted(&format!("held-upgrade-{step:?}"), QUEUED);
        store.faults().fail_replace_at(Some(step));
        let _ = store.writer(id);
        store.faults().fail_replace_at(None);
        assert_eq!(texts(&store, id), MOVED, "{step:?}");
        assert_eq!(texts(&store, id), MOVED, "{step:?}, read again");
    }
    // Between the rename and the end of `queue.json`.
    let (store, id) = planted("held-upgrade-both", QUEUED);
    store.writer(id).unwrap().close();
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

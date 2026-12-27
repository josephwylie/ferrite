//! ADR 0009's mechanics: one writing process per store, how syncs order
//! the log, and how repair and upgrade keep every committed byte.

use super::compat_tests::{amend, amend_parked, lines_from, plant, scratch};
use super::*;
use ferrite_core::thread_log::LogRecord;

fn main() -> WorkspaceBinding {
    WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    }
}

/// Another process's claim on the store: a lock on a separate open of the
/// claim file, exactly what a second Ferrite's `Store::open` would hold.
fn claimed_elsewhere(dir: &Path) -> File {
    let other = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(CLAIM))
        .unwrap();
    other.lock().unwrap();
    other
}

/// A dev build beside the installed app: the second Ferrite reads every
/// Thread and changes none of them, and says why. Once the other lets go,
/// a later open may write.
#[test]
fn a_second_process_reads_the_store_but_never_writes_it() {
    let dir = scratch("claim-second");
    plant(
        &dir,
        4,
        concat!(
            r#"{"schema":12,"provider":"claude","workspace":null,"session_project_root":null,"model":null,"project_id":null,"title":null,"effort":null}"#,
            "\n",
            r#"{"type":"prompt","text":"hello"}"#,
            "\n",
        ),
    );
    let id = ThreadId::new(4);
    let log = dir.join("4").join("log.jsonl");
    let before = fs::read(&log).unwrap();

    let other = claimed_elsewhere(&dir);
    let store = Store::open(&dir).unwrap();
    assert!(store.read_only().is_some());
    assert_eq!(store.peek(id).unwrap().provider, Provider::Claude);
    assert_eq!(store.load(id).unwrap().prompt_texts(), vec!["hello"]);
    assert!(store.create(Provider::Claude, None, main()).is_err());
    assert!(store.writer(id).is_err());
    assert!(amend_parked(&store, id, |facts| facts.title = Some("renamed".into())).is_err());
    assert!(store.mark_open(id).is_err());
    assert!(store.delete(id).is_err());
    assert_eq!(fs::read(&log).unwrap(), before, "a read-only store wrote");
    assert_eq!(store.thread_ids().unwrap(), vec![id]);

    // Other tests can fork while this descriptor is open. Closing our copy
    // alone need not release the lock until that child has exec'd; explicitly
    // release the simulated second process's claim before asserting it is free.
    other.unlock().unwrap();
    drop((other, store));
    let store = Store::open(&dir).unwrap();
    assert_eq!(store.read_only(), None, "the claim is free again");
    store.writer(id).unwrap();
}

/// A launch marks every Thread it reopens open, and each one is already.
#[test]
fn a_thread_marked_open_twice_is_synced_once() {
    let store = Store::open(scratch("marked-twice")).unwrap();
    let (id, _writer) = store.create(Provider::Claude, None, main()).unwrap();
    let (before, _) = store.syncs();
    store.mark_open(id).unwrap();
    let (marked, _) = store.syncs();
    assert!(marked > before);

    store.mark_open(id).unwrap();
    assert_eq!(store.syncs().0, marked);
    assert_eq!(store.open_threads().unwrap(), [id]);

    store.mark_parked(id).unwrap();
    assert_eq!(store.open_threads().unwrap(), []);
    store.mark_open(id).unwrap();
    assert_eq!(store.open_threads().unwrap(), [id], "a park is undone");
}

/// A marker made but not synced could be lost to a power cut, and would
/// pass for placed at the next try.
#[test]
fn a_marker_whose_sync_failed_is_synced_at_the_next_try() {
    use std::sync::atomic::Ordering;
    let store = Store::open(scratch("marker-sync-failed")).unwrap();
    let (id, _writer) = store.create(Provider::Claude, None, main()).unwrap();
    store.mark_parked(id).unwrap();

    store.faults().fail_marker.store(true, Ordering::SeqCst);
    assert!(store.mark_open(id).is_err());
    store.faults().fail_marker.store(false, Ordering::SeqCst);
    assert_eq!(store.open_threads().unwrap(), [], "not open: it was refused");

    let (before, _) = store.syncs();
    store.mark_open(id).unwrap();
    assert!(store.syncs().0 > before, "placed again, and synced");
    assert_eq!(store.open_threads().unwrap(), [id]);
}

/// Whoever is told a Thread is marked open finds it so, whatever becomes
/// of another's try at the same moment.
#[test]
fn a_marker_being_placed_is_told_to_nobody_before_it_is_synced() {
    use std::sync::atomic::Ordering;
    let store = Store::open(scratch("marker-raced")).unwrap();
    let (id, _writer) = store.create(Provider::Claude, None, main()).unwrap();
    store.mark_parked(id).unwrap();
    let marker = store.dir().join(id.to_string()).join(OPEN_MARKER);

    store.faults().fail_marker.store(true, Ordering::SeqCst);
    ferrite_core::disk::slow::delay(std::time::Duration::from_millis(300));
    std::thread::scope(|scope| {
        let first = scope.spawn(|| store.mark_open(id));
        while !marker.exists() {
            std::thread::yield_now();
        }
        let second = store.mark_open(id);
        let first = first.join().unwrap();
        assert_eq!((first.is_ok(), second.is_ok()), (false, marker.exists()));
    });
}

/// An open that may wait takes a claim another process lets go within its
/// wait; one that may not finds it taken.
#[test]
fn an_open_that_waits_takes_a_claim_let_go_meanwhile() {
    let dir = scratch("claim-wait");
    fs::create_dir_all(&dir).unwrap();
    let other = claimed_elsewhere(&dir);
    let store = Store::open_within(&dir, std::time::Duration::ZERO).unwrap();
    assert!(store.read_only().is_some(), "taken, and no wait");
    drop(store);
    let letting_go = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        other.unlock().unwrap();
        other
    });
    let store = Store::open_within(&dir, std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(store.read_only(), None, "let go within the wait");
    drop(letting_go.join().unwrap());
}

/// Within one process every spelling of a store shares one claim, so a
/// second handle on it (a reader thread, say) is not mistaken
/// for a second Ferrite.
#[test]
fn every_spelling_of_a_store_shares_one_claim() {
    let dir = scratch("claim-spellings");
    fs::create_dir_all(dir.join("sub")).unwrap();
    let plain = Store::open(&dir).unwrap();
    let dotted = Store::open(dir.join("sub").join("..")).unwrap();
    assert!(std::sync::Arc::ptr_eq(&plain.shared, &dotted.shared));
    assert_eq!(dotted.read_only(), None);
    #[cfg(unix)]
    {
        let link = scratch("claim-spellings-link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        let linked = Store::open(&link).unwrap();
        assert!(std::sync::Arc::ptr_eq(&plain.shared, &linked.shared));
        fs::remove_file(&link).unwrap();
    }
}

/// A file renamed over a log is written under a name no other writer
/// uses — not the fixed `log.jsonl.tmp` two Ferrites once shared.
#[test]
fn a_replaced_log_is_written_under_a_name_of_its_own() {
    let dir = scratch("unique-temp");
    let store = Store::open(&dir).unwrap();
    let (id, writer) = store.create(Provider::Claude, None, main()).unwrap();
    drop(writer);
    // Someone else's temp file, in the way of a shared name.
    fs::create_dir(dir.join(id.to_string()).join("log.jsonl.tmp")).unwrap();
    amend_parked(&store, id, |facts| facts.title = Some("renamed".into())).unwrap();
    assert_eq!(store.peek(id).unwrap().title.as_deref(), Some("renamed"));
}

fn turn_end() -> SessionEvent {
    SessionEvent::TurnEnded {
        outcome: ferrite_core::TurnOutcome::Completed,
        cost_usd: None,
    }
}

/// A Thread is durable through a power cut from the moment it exists.
#[test]
fn creating_a_thread_syncs_it_through_the_drive_cache() {
    let store = Store::open(scratch("sync-create")).unwrap();
    let (barriers, full) = store.syncs();
    store.create(Provider::Claude, None, main()).unwrap();
    assert_eq!(store.syncs(), (barriers, full + 1));
}

/// A turn's end orders the log behind a barrier — cheap enough that no
/// keystroke waits on it — and never empties the drive's cache.
#[test]
fn a_boundary_orders_the_log_without_a_full_sync() {
    let store = Store::open(scratch("sync-boundary")).unwrap();
    let (_, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let (barriers, full) = store.syncs();
    writer.record_event(&turn_end(), None);
    store.settle_all();
    assert_eq!(store.syncs(), (barriers + 1, full));
}

/// What the operator sent, and the Session it went to, are in the log at
/// once: the agent may say nothing more for an hour, and the Server die.
#[test]
fn a_sent_prompt_waits_for_no_later_record() {
    let dir = scratch("prompt-at-once");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let log = || {
        while store.saving() {
            std::thread::yield_now();
        }
        fs::read_to_string(dir.join(id.to_string()).join("log.jsonl")).unwrap()
    };
    writer.record_prompt("go");
    writer.record_prompt_observation("7:31 pm", Some("sent-1"));
    assert!(log().contains(r#""go""#) && log().contains("sent-1"), "{}", log());
    let init = SessionEvent::Init { session_id: "sess-1".into(), model: "haiku".into() };
    writer.record_event(&init, None);
    assert!(log().contains("sess-1"), "{}", log());
    let delta = SessionEvent::TextDelta { text: "said".into() };
    writer.record_event(&delta, None);
    assert!(!log().contains("said"), "what streams is still batched");
}

/// Barriers bound what a crash costs; the interval bounds what a power cut
/// costs. A log written and left alone is fully synced once the interval
/// passes — by the worker, with nothing more written.
#[test]
fn a_written_log_is_fully_synced_within_the_interval() {
    let store = Store::open(scratch("sync-interval"))
        .unwrap()
        .full_sync_every(std::time::Duration::from_millis(50));
    let (_, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_event(&turn_end(), None);
    let (_, full) = store.syncs();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while store.syncs().1 == full {
        assert!(std::time::Instant::now() < deadline, "never fully synced");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Parking leaves nothing behind a barrier only: everything written,
/// including what earlier boundaries only ordered, goes through the drive's
/// cache, even when the park itself has nothing new to write.
#[test]
fn a_full_flush_covers_what_barriers_only_ordered() {
    let store = Store::open(scratch("sync-park")).unwrap();
    let (_, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_event(&turn_end(), None);
    store.settle_all();
    let (barriers, full) = store.syncs();
    writer.write_fully().unwrap();
    // The store's own thread may find it due at the same time and sync it too.
    store.settle_all();
    let flushed = store.syncs();
    assert!(flushed.0 == barriers && flushed.1 > full, "{flushed:?} after {:?}", (barriers, full));
    writer.write_fully().unwrap();
    assert_eq!(store.syncs(), flushed, "nothing new to sync");
}

/// A current-schema log as some crash left it: its header and whole
/// records, then `tail`.
fn current_log(tail: &str) -> String {
    format!(
        "{}\n{}\n{}\n{tail}",
        format_args!(
            r#"{{"schema":{SCHEMA_VERSION},"provider":"codex","workspace":null,"session_project_root":null,"model":null,"project_id":null,"title":null,"effort":null}}"#
        ),
        r#"{"type":"prompt","text":"before the crash"}"#,
        r#"{"type":"turn_ended","outcome":"completed","cost_usd":null}"#,
    )
}

#[cfg(unix)]
fn inode(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).unwrap().ino()
}

/// A crash's fragment is cut off where it lies: the log keeps its inode and
/// every byte before the tear, is not parsed whole twice, and
/// the fragment itself is kept beside it.
#[test]
fn a_torn_tail_is_cut_off_in_place_and_read_once() {
    let dir = scratch("repair-torn");
    let planted = current_log(r#"{"type":"text","te"#);
    plant(&dir, 4, &planted);
    let log = dir.join("4").join("log.jsonl");
    #[cfg(unix)]
    let before = inode(&log);
    let store = Store::open(&dir).unwrap();
    let read = store.bytes_read();

    let mut writer = store.writer(ThreadId::new(4)).unwrap();

    assert!(
        store.bytes_read() - read <= 2 * planted.len() as u64,
        "the log was parsed whole more than once"
    );
    #[cfg(unix)]
    assert_eq!(inode(&log), before, "the log was rewritten, not repaired");
    let readable = planted.len() - r#"{"type":"text","te"#.len();
    assert_eq!(fs::read(&log).unwrap(), &planted.as_bytes()[..readable]);
    assert_eq!(
        fs::read_to_string(dir.join("4").join(format!("log.damaged-{readable}.jsonl"))).unwrap(),
        r#"{"type":"text","te"#
    );
    writer.record_prompt("after the crash");
    writer.write_now().unwrap();
    assert_eq!(
        store.load(ThreadId::new(4)).unwrap().prompt_texts(),
        vec!["before the crash", "after the crash"]
    );
}

/// A record torn between its last brace and its newline is whole: it keeps
/// its place and gets its newline.
#[test]
fn a_last_record_missing_only_its_newline_is_kept() {
    let dir = scratch("repair-newline");
    let planted = current_log(r#"{"type":"prompt","text":"last"}"#);
    plant(&dir, 4, &planted);
    let log = dir.join("4").join("log.jsonl");
    let store = Store::open(&dir).unwrap();
    drop(store.writer(ThreadId::new(4)).unwrap());
    assert_eq!(fs::read_to_string(&log).unwrap(), format!("{planted}\n"));
    assert_eq!(
        store.load(ThreadId::new(4)).unwrap().prompt_texts(),
        vec!["before the crash", "last"]
    );
}

/// Damage inside a log hides the records after it from every reader. They
/// are cut so appends can be read again — but kept, every byte, first.
#[test]
fn damaged_records_are_kept_before_they_are_cut() {
    let dir = scratch("repair-damaged");
    let damaged = concat!(
        "not a record\n",
        r#"{"type":"prompt","text":"hidden by the damage"}"#,
        "\n"
    );
    let planted = current_log(damaged);
    plant(&dir, 4, &planted);
    let store = Store::open(&dir).unwrap();
    drop(store.writer(ThreadId::new(4)).unwrap());
    let readable = planted.len() - damaged.len();
    assert_eq!(
        fs::read(dir.join("4").join("log.jsonl")).unwrap(),
        &planted.as_bytes()[..readable]
    );
    assert_eq!(
        fs::read_to_string(dir.join("4").join(format!("log.damaged-{readable}.jsonl"))).unwrap(),
        damaged
    );
}

/// If what would be cut cannot be kept, nothing is cut: the writer is
/// refused and the log is exactly as it was.
#[test]
fn a_repair_that_cannot_keep_the_damage_cuts_nothing() {
    let dir = scratch("repair-refused");
    let planted = current_log("not a record\n");
    plant(&dir, 4, &planted);
    let readable = planted.len() - "not a record\n".len();
    // Something already stands where the damage would be kept.
    fs::create_dir(dir.join("4").join(format!("log.damaged-{readable}.jsonl"))).unwrap();
    let store = Store::open(&dir).unwrap();
    assert!(store.writer(ThreadId::new(4)).is_err());
    assert_eq!(
        fs::read_to_string(dir.join("4").join("log.jsonl")).unwrap(),
        planted
    );
}

fn temps(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("log.jsonl.tmp-"))
        .collect()
}

/// An upgrade cut short at any step — a crash mid-write included — leaves
/// one whole log or the other, never a lost record; the next open finishes
/// it, sweeps what the crash left, and keeps every record byte for byte.
#[test]
fn an_interrupted_upgrade_never_loses_a_record() {
    use super::compat_tests::{history_of, observed, record_bytes, FIXTURES};
    for step in [
        ReplaceStep::Write,
        ReplaceStep::Sync,
        ReplaceStep::Rename,
        ReplaceStep::Durable,
    ] {
        for (name, fixture, _, _) in FIXTURES {
            let header: Header = serde_json::from_str(fixture.lines().next().unwrap()).unwrap();
            if header.schema == SCHEMA_VERSION {
                continue; // Nothing to upgrade.
            }
            let dir = scratch(&format!("upgrade-fault-{step:?}-{name}"));
            plant(&dir, 5, fixture);
            let id = ThreadId::new(5);
            let thread_dir = dir.join("5");
            let log = thread_dir.join("log.jsonl");
            let store = Store::open(&dir).unwrap();
            let before = observed(&store, id);

            store.faults().fail_replace_at(Some(step));
            assert!(store.writer(id).is_err(), "{step:?} {name}");
            match step {
                ReplaceStep::Write => {
                    assert_eq!(temps(&thread_dir).len(), 1, "a crash leaves its temp");
                    assert_eq!(fs::read_to_string(&log).unwrap(), *fixture);
                }
                ReplaceStep::Sync | ReplaceStep::Rename => {
                    assert!(temps(&thread_dir).is_empty());
                    assert_eq!(fs::read_to_string(&log).unwrap(), *fixture);
                }
                ReplaceStep::Durable => assert!(temps(&thread_dir).is_empty()),
            }
            // Whichever log is in place shows exactly what the old one did.
            let reopened = Store::open(&dir).unwrap();
            assert_eq!(
                history_of(&observed(&reopened, id)),
                history_of(&before),
                "{step:?} {name}"
            );

            store.faults().fail_replace_at(None);
            drop(reopened.writer(id).unwrap());
            assert!(temps(&thread_dir).is_empty(), "the crash's temp is swept");
            assert_eq!(observed(&reopened, id), before, "{step:?} {name}");
            assert!(record_bytes(&fs::read(&log).unwrap())
                .starts_with(&record_bytes(fixture.as_bytes())));
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// A Thread whose log runs to about `megabytes`, in turns of ~10 KB — long
/// enough that the writer has marked it every megabyte or so.
fn long_thread(store: &Store, megabytes: usize) -> (ThreadId, ThreadWriter) {
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    for turn in 0..megabytes * 100 {
        if turn % 25 == 0 {
            // Real turns pause; the worker syncs (and marks) in between.
            store.settle_all();
        }
        writer.record_prompt(&format!("turn {turn}"));
        writer.record_event(
            &SessionEvent::TextDelta {
                text: "w".repeat(10_000),
            },
            None,
        );
        writer.record_event(&turn_end(), None);
    }
    // The worker marks behind its barriers: let it catch up.
    store.settle_all();
    (id, writer)
}

fn lines(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Renaming a Thread appends one line. The log keeps its inode and every
/// byte it had — live or parked.
#[test]
fn an_amendment_appends_and_moves_no_earlier_byte() {
    let dir = scratch("amend-append");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("hello");
    writer.record_event(&turn_end(), None);
    writer.write_now().unwrap();
    let log = dir.join(id.to_string()).join("log.jsonl");
    let before = fs::read(&log).unwrap();
    #[cfg(unix)]
    let inode_before = inode(&log);

    amend(&mut writer, |facts| facts.title = Some("live".into())).unwrap();
    drop(writer);
    amend_parked(&store, id, |facts| facts.title = Some("parked".into())).unwrap();

    assert!(fs::read(&log).unwrap().starts_with(&before));
    #[cfg(unix)]
    assert_eq!(inode(&log), inode_before);
    assert!(lines(&log)
        .iter()
        .any(|line| line.starts_with(r#"{"type":"facts""#) && line.contains(r#""title":"live""#)));
    assert_eq!(store.peek(id).unwrap().title.as_deref(), Some("parked"));
    assert_eq!(store.load(id).unwrap().title(), Some("parked"));
    assert_eq!(
        lines(&log)[0],
        before
            .split(|b| *b == b'\n')
            .next()
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .unwrap(),
        "the header line is never rewritten"
    );
}

/// On a long log, a peek, a parked rename and a reopen read back only to
/// the newest mark — never the whole log.
#[test]
fn peeks_amendments_and_reopens_read_only_the_tail_of_a_long_log() {
    let dir = scratch("amend-tail");
    let store = Store::open(&dir).unwrap();
    let (id, writer) = long_thread(&store, 4);
    drop(writer);
    let size = fs::metadata(dir.join(id.to_string()).join("log.jsonl"))
        .unwrap()
        .len();
    assert!(size > 4_000_000);
    let bound = 2 * MARK_SPACING + 256 * 1024;
    let peek = || drop(store.peek(id).unwrap());
    let rename = || amend_parked(&store, id, |facts| facts.title = Some("renamed".into())).unwrap();
    let reopen = || drop(store.writer(id).unwrap());
    let acts: [(&str, &dyn Fn()); 3] = [
        ("peek", &peek),
        ("parked rename", &rename),
        ("reopen", &reopen),
    ];
    for (what, act) in acts {
        let start = store.bytes_read();
        act();
        let read = store.bytes_read() - start;
        assert!(
            read <= bound,
            "{what} read {read} bytes of a {size} byte log"
        );
    }
    assert_eq!(store.peek(id).unwrap().title.as_deref(), Some("renamed"));
}

/// Setters send changes, not restatements: whatever the caller believes
/// the provider is, a model change or a rename after a provider switch
/// keeps the switch (ADR 0009, review finding 3).
#[test]
fn a_change_after_a_provider_switch_never_undoes_it() {
    let dir = scratch("amend-after-switch");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("hello");
    writer.record_event(&turn_end(), None);
    store
        .hand_over(id, Provider::Codex, Some("gpt-5.4".into()), &mut writer)
        .unwrap();
    amend(&mut writer, |facts| facts.title = Some("after the switch".into())).unwrap();
    drop(writer);
    amend_parked(&store, id, |facts| {
        facts.model = Some("gpt-5.5".into());
        facts.effort = Some("high".into());
    })
    .unwrap();

    let meta = store.peek(id).unwrap();
    assert_eq!(meta.provider, Provider::Codex);
    assert_eq!(meta.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(meta.title.as_deref(), Some("after the switch"));
    let snapshot = store.load(id).unwrap();
    assert_eq!(snapshot.provider(), Provider::Codex);
    assert_eq!(snapshot.resume_target(), None, "the switch's carry is owed");
}

/// A switch commits in one line: the header still names the old provider,
/// and a log cut right after the switch already names the new one.
#[test]
fn a_handover_line_alone_commits_the_switch() {
    let dir = scratch("handover-line");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("hello");
    writer.record_event(&turn_end(), None);
    store
        .hand_over(id, Provider::Codex, None, &mut writer)
        .unwrap();
    drop(writer);
    let log = dir.join(id.to_string()).join("log.jsonl");
    let all = lines(&log);
    assert!(
        all[0].contains(r#""provider":"claude""#),
        "the header is never rewritten"
    );
    let switch = all
        .iter()
        .position(|line| line.starts_with(r#"{"type":"handover""#))
        .unwrap();
    assert!(all[switch].contains(r#""facts":{"provider":"codex""#));
    fs::write(&log, all[..=switch].join("\n") + "\n").unwrap();
    assert_eq!(store.peek(id).unwrap().provider, Provider::Codex);
    assert_eq!(store.load(id).unwrap().provider(), Provider::Codex);
}

/// An amendment reported as failed is taken back off the log, so it can
/// never land later with some other flush.
#[test]
fn a_failed_amendment_never_lands_later() {
    use std::sync::atomic::Ordering;
    let dir = scratch("amend-failed");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("hello");
    writer.record_event(&turn_end(), None);
    writer.write_now().unwrap();
    let log = dir.join(id.to_string()).join("log.jsonl");
    let before = fs::read(&log).unwrap();

    store.faults().fail_commit.store(true, Ordering::SeqCst);
    assert!(amend(&mut writer, |facts| facts.title = Some("refused".into())).is_err());
    store.faults().fail_commit.store(false, Ordering::SeqCst);
    let after = fs::read(&log).unwrap();
    assert!(after.starts_with(&before));

    let later = writer.record_prompt("later").unwrap();
    writer.record_event(&turn_end(), None);
    writer.write_fully().unwrap();
    let after = fs::read_to_string(&log).unwrap();
    assert!(!after.contains("refused"), "taken back off the log");
    assert!(lines_from(later, &after).starts_with(r#"{"type":"prompt","text":"later"#));
    // Where it would stand is a line that says nothing.
    assert_eq!(store.load(id).unwrap().activity_inputs().len(), 4);
    assert_eq!(store.peek(id).unwrap().title, None);
}

/// When even taking a failed amendment back fails, the writer refuses to
/// append after it until the Thread is reopened — and repaired.
#[test]
fn a_failed_rollback_closes_the_writer_until_reopened() {
    use std::sync::atomic::Ordering;
    let dir = scratch("amend-rollback-failed");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    store.faults().fail_commit.store(true, Ordering::SeqCst);
    store.faults().fail_rollback.store(true, Ordering::SeqCst);
    assert!(amend(&mut writer, |facts| facts.title = Some("stuck".into())).is_err());
    store.faults().fail_commit.store(false, Ordering::SeqCst);
    store.faults().fail_rollback.store(false, Ordering::SeqCst);
    writer.record_prompt("after");
    assert!(writer.write_now().is_err(), "closed to appends");
    drop(writer);
    let mut reopened = store.writer(id).unwrap();
    reopened.record_prompt("after the reopen");
    reopened.write_now().unwrap();
    assert_eq!(
        store.load(id).unwrap().prompt_texts(),
        vec!["after", "after the reopen"]
    );
}

/// A log that cannot be written keeps no other log from being written
/// when the whole Store is flushed, and its failure is the answer.
#[test]
fn flushing_the_store_writes_every_log_past_one_that_fails() {
    use std::sync::atomic::Ordering;
    let dir = scratch("flush-past-a-failure");
    let store = Store::open(&dir).unwrap();
    let (_, mut closed) = store.create(Provider::Claude, None, main()).unwrap();
    let (id, mut open) = store.create(Provider::Claude, None, main()).unwrap();
    store.faults().fail_commit.store(true, Ordering::SeqCst);
    store.faults().fail_rollback.store(true, Ordering::SeqCst);
    assert!(amend(&mut closed, |facts| facts.title = Some("stuck".into())).is_err());
    store.faults().fail_commit.store(false, Ordering::SeqCst);
    store.faults().fail_rollback.store(false, Ordering::SeqCst);
    let said = |text: &str| SessionEvent::TextDelta { text: text.into() };
    closed.record_event(&said("never written"), None);
    open.record_event(&said("buffered"), None);

    assert!(store.flush().is_err(), "the closed log's failure");
    let log = dir.join(id.to_string()).join("log.jsonl");
    assert!(fs::read_to_string(&log).unwrap().contains("buffered"));
}

/// Marks are bookkeeping: each restates the facts as the log has them at
/// that point, and a log with every mark removed reads exactly the same.
#[test]
fn marks_restate_the_facts_and_change_nothing_a_reader_sees() {
    use super::compat_tests::observed;
    let dir = scratch("marks-derived");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = long_thread(&store, 2);
    amend(&mut writer, |facts| facts.title = Some("midway".into())).unwrap();
    for turn in 0..150 {
        if turn % 25 == 0 {
            store.settle_all();
        }
        writer.record_prompt(&format!("more {turn}"));
        writer.record_event(
            &SessionEvent::TextDelta {
                text: "m".repeat(10_000),
            },
            None,
        );
        writer.record_event(&turn_end(), None);
    }
    writer.write_fully().unwrap();
    drop(writer);
    let log = dir.join(id.to_string()).join("log.jsonl");
    let all = lines(&log);
    let mut facts = serde_json::from_str::<Header>(&all[0]).unwrap().facts();
    let mut marks = 0;
    for line in &all[1..] {
        let record: Record = serde_json::from_str(line).unwrap();
        if let Record::Mark {
            facts: restated, ..
        } = &record
        {
            assert_eq!(restated, &facts, "a mark restates the fold");
            marks += 1;
        } else if let Some(changed) = record.facts() {
            facts = changed.clone();
        }
    }
    assert!(marks >= 3, "{marks} marks in a 3.5 MB log");

    let unmarked: Vec<&String> = all
        .iter()
        .filter(|line| !line.starts_with(r#"{"type":"mark""#))
        .collect();
    let bare = scratch("marks-derived-bare");
    super::compat_tests::plant(
        &bare,
        id.get(),
        &(unmarked
            .iter()
            .map(|line| line.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"),
    );
    assert_eq!(
        observed(&Store::open(&bare).unwrap(), id),
        observed(&store, id)
    );
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&bare);
}

/// After a crash, what follows the newest mark is all that is in doubt: a
/// hole there is kept and cut away, reading no further back than the mark.
#[test]
fn a_reopen_repairs_what_follows_the_newest_mark() {
    let dir = scratch("repair-after-mark");
    let store = Store::open(&dir).unwrap();
    let (id, writer) = long_thread(&store, 3);
    drop(writer);
    // Followed until it is synced: opened before that, it is not read again.
    store.settle_all();
    let log = dir.join(id.to_string()).join("log.jsonl");
    let good = fs::read(&log).unwrap();
    let damage =
        "\0\0\0\0 a hole a power cut left\n{\"type\":\"prompt\",\"text\":\"after the hole\"}\n";
    let mut file = OpenOptions::new().append(true).open(&log).unwrap();
    file.write_all(damage.as_bytes()).unwrap();
    drop(file);

    let start = store.bytes_read();
    drop(store.writer(id).unwrap());
    assert!(store.bytes_read() - start <= 2 * MARK_SPACING + 256 * 1024);
    assert_eq!(fs::read(&log).unwrap(), good);
    assert_eq!(
        fs::read_to_string(
            dir.join(id.to_string())
                .join(format!("log.damaged-{}.jsonl", good.len()))
        )
        .unwrap(),
        damage
    );
    let _ = fs::remove_dir_all(&dir);
}

/// An old log is upgraded once, ends in a mark of its facts, and is never
/// rewritten again.
#[test]
fn an_old_log_upgrades_once_and_ends_in_a_mark() {
    let dir = scratch("upgrade-mark");
    let (_, v8, _, _) = super::compat_tests::FIXTURES[1];
    plant(&dir, 6, v8);
    let store = Store::open(&dir).unwrap();
    let id = ThreadId::new(6);
    drop(store.writer(id).unwrap());
    let log = dir.join("6").join("log.jsonl");
    let all = lines(&log);
    assert!(all[0].starts_with(&format!(r#"{{"schema":{SCHEMA_VERSION},"#)));
    let last: Record = serde_json::from_str(all.last().unwrap()).unwrap();
    let Record::Mark { facts, .. } = last else {
        panic!("the upgrade ends in a mark: {}", all.last().unwrap());
    };
    assert_eq!(facts.provider, Provider::Codex);
    assert_eq!(
        facts.model.as_deref(),
        Some("gpt-5.4"),
        "the old handover is not refolded"
    );
    #[cfg(unix)]
    let before = inode(&log);
    drop(store.writer(id).unwrap());
    #[cfg(unix)]
    assert_eq!(inode(&log), before, "upgraded once");
}

/// A parked row's counts come off the log's tail: the newest mark, plus
/// whatever was written after it.
#[test]
fn a_parked_thread_s_counts_come_from_its_tail() {
    let dir = scratch("summary-tail");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    for text in ["one", "two", "three"] {
        writer.record_prompt(text);
    }
    writer.record_event(
        &SessionEvent::ConversationReset {
            session_id: "s-2".into(),
        },
        None,
    );
    writer.record_prompt("four");
    writer.note_subagents(4);
    writer.write_fully().unwrap();
    let summary = store.peek(id).unwrap().summary.unwrap();
    assert_eq!(
        (summary.turns, summary.prompted, summary.subagents),
        (1, true, Some(4))
    );

    // After the last mark: counted from the lines that follow it.
    writer.record_prompt("five");
    writer.record_event(&turn_end(), None);
    let summary = store.peek(id).unwrap().summary.unwrap();
    assert_eq!((summary.turns, summary.subagents), (2, Some(4)));
    assert_eq!(store.load(id).unwrap().prompt_texts().len(), 2);
}

/// The log of a long turn gets its mark as soon as it is synced, which may be
/// before anyone says how many subagents the turn left. A park says it all
/// the same.
#[test]
fn a_park_tells_of_the_subagents_noted_after_the_last_mark() {
    let store = Store::open(scratch("summary-noted-late")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("one");
    writer.record_event(&turn_end(), None);
    writer.write_fully().unwrap();
    writer.note_subagents(1);
    writer.park();
    assert_eq!(store.peek(id).unwrap().summary.unwrap().subagents, Some(1));

    let mut writer = store.writer(id).unwrap();
    writer.note_subagents(4);
    writer.park();
    assert_eq!(store.peek(id).unwrap().summary.unwrap().subagents, Some(4));
}

/// Whatever mix of prompts, resets and marks a log holds, its tail counts
/// agree with a full load.
#[test]
fn tail_counts_agree_with_a_full_load() {
    for seed in 0..24u64 {
        let dir = scratch(&format!("summary-property-{seed}"));
        let store = Store::open(&dir).unwrap();
        let (id, mut writer) = store.create(Provider::Codex, None, main()).unwrap();
        let mut state = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        for step in 0..60 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            match (state >> 33) % 7 {
                0 => writer
                    .record_event(
                        &SessionEvent::ConversationReset {
                            session_id: format!("s-{step}"),
                        },
                        None,
                    )
                    .map(drop),
                1 => Some(writer.write_fully().unwrap()),
                2 => writer.record_event(&turn_end(), None).map(drop),
                _ => writer.record_prompt(&format!("p{step}")).map(drop),
            }
            .unwrap();
        }
        writer.write_now().unwrap();
        let summary = store.peek(id).unwrap().summary.unwrap();
        let snapshot = store.load(id).unwrap();
        assert_eq!(summary.turns, snapshot.prompt_texts().len(), "seed {seed}");
        assert_eq!(
            summary.prompted,
            snapshot
                .inputs()
                .iter()
                .any(|input| matches!(input, Input::Prompt(_))),
            "seed {seed}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A parked pre-13 log is counted once, by its caller's replay, and
/// remembered beside the logs — and an upgrade keeps what was counted.
#[test]
fn an_old_parked_log_is_counted_once_and_the_count_survives_its_upgrade() {
    let dir = scratch("summary-old");
    let (_, v11, _, _) = super::compat_tests::FIXTURES[2];
    plant(&dir, 7, v11);
    let store = Store::open(&dir).unwrap();
    let id = ThreadId::new(7);
    let replays = std::cell::Cell::new(0);
    let count = |_: &ThreadSnapshot| {
        replays.set(replays.get() + 1);
        3
    };
    let first = store.summary(id, count).unwrap();
    assert_eq!((first.turns, first.subagents), (2, Some(3)));
    let read = store.bytes_read();
    let again = store.summary(id, count).unwrap();
    assert_eq!(again, first);
    assert_eq!(replays.get(), 1, "remembered, not replayed again");
    assert!(
        store.bytes_read() - read <= 64 * 1024,
        "only the header was read"
    );
    assert!(store.documents().read(&dir.join(SUMMARIES)).unwrap().is_some());

    // The first rename upgrades the log; its mark keeps the count.
    amend_parked(&store, id, |facts| facts.title = Some("renamed".into())).unwrap();
    let upgraded = store.summary(id, count).unwrap();
    assert_eq!((upgraded.turns, upgraded.subagents), (2, Some(3)));
    assert_eq!(replays.get(), 1);
}

/// Whether a parked Thread is locked — any prompt ever sent — is known
/// from the tail of a long log, not a full load.
#[test]
fn a_parked_lock_check_reads_only_the_tail() {
    let dir = scratch("summary-lock");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = long_thread(&store, 3);
    writer.write_fully().unwrap();
    drop(writer);
    let read = store.bytes_read();
    assert!(store.prompted(id).unwrap());
    assert!(store.bytes_read() - read <= 2 * MARK_SPACING + 256 * 1024);
    let _ = fs::remove_dir_all(&dir);
}

/// No caller waits on a drive: a turn's end is written at once and synced
/// by the store's worker, however slow the sync.
#[test]
fn a_boundary_never_waits_for_its_sync() {
    let dir = scratch("worker-boundary");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("go");
    store.settle_all();
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::from_millis(400);
    let (barriers, _) = store.syncs();
    let started = std::time::Instant::now();
    writer.record_event(&turn_end(), None);
    assert!(started.elapsed() < std::time::Duration::from_millis(150));
    assert_eq!(
        store.load(id).unwrap().prompt_texts(),
        vec!["go"],
        "written at once"
    );
    store.settle_all();
    assert_eq!(store.syncs().0, barriers + 1, "synced by the worker");
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::ZERO;
}

/// A disk that took half a record and refused the rest is written to again
/// from there: a mark put after the half would make one unreadable line of
/// both, where every reader stops.
#[test]
fn a_mark_never_follows_half_a_record() {
    use std::sync::atomic::Ordering;
    let store = Store::open(scratch("mark-torn")).unwrap().scaled(1);
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let whole = "whole ".repeat(4000);
    // The mark a long record earns waits for a sync, and the half gets there
    // first.
    store.faults().fail_sync.store(true, Ordering::SeqCst);
    writer.record_prompt(&whole);
    writer.write_now().unwrap();
    store.faults().tear_flush.store(true, Ordering::SeqCst);
    writer.record_prompt("torn");
    assert!(writer.write_now().is_err());
    store.faults().fail_sync.store(false, Ordering::SeqCst);
    while writer.disk(|disk| disk.next_sync()).is_some() {
        std::thread::sleep(std::time::Duration::from_millis(5));
        writer.log.sync();
    }

    store.faults().tear_flush.store(false, Ordering::SeqCst);
    writer.write_fully().unwrap();
    let read = store.load(id).unwrap().prompt_texts();
    assert_eq!(read.last().map(String::as_str), Some("torn"), "{} prompts were read", read.len());
}

/// A mark vouches for every line before it, so the worker writes one only
/// once a sync has covered all of them.
#[test]
fn a_mark_never_reaches_the_log_before_its_barrier() {
    let dir = scratch("worker-marks");
    let store = Store::open(&dir).unwrap();
    let (_, writer) = long_thread(&store, 3);
    drop(writer);
    store.settle_all();
    let journal = store.journal();
    let marks: Vec<u64> = journal
        .iter()
        .filter(|(what, _)| *what == "mark")
        .map(|(_, at)| *at)
        .collect();
    assert!(marks.len() >= 2, "{journal:?}");
    for (index, (what, at)) in journal.iter().enumerate() {
        if *what == "mark" {
            assert!(
                journal[..index]
                    .iter()
                    .any(|(what, synced)| *what == "synced" && synced >= at),
                "the mark at {at} came before a sync covered it: {journal:?}"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

/// A panic must not lose what a writer accepted and had not yet written.
#[test]
fn a_panic_rescue_writes_what_writers_hold() {
    let dir = scratch("rescue");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_event(
        &SessionEvent::TextDelta {
            text: "mid-turn".into(),
        },
        None,
    );
    assert!(store.load(id).unwrap().inputs().is_empty(), "only buffered");
    store.rescue();
    assert_eq!(
        store.load(id).unwrap().inputs(),
        vec![Input::Event(SessionEvent::TextDelta {
            text: "mid-turn".into()
        })]
    );
    drop(writer);
}

/// A restart's flush writes what every writer holds, and the Store goes
/// on. A writer that writes pokes the worker, so the flush must hold none
/// of the worker's locks while it asks.
#[test]
fn a_flush_writes_what_writers_hold() {
    let dir = scratch("flush");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let said = SessionEvent::TextDelta {
        text: "mid-turn".into(),
    };
    writer.record_event(&said, None);
    assert!(store.load(id).unwrap().inputs().is_empty(), "only buffered");
    let flushing = store.clone();
    let (done, flushed) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(flushing.flush()).unwrap());
    let flushed = flushed.recv_timeout(std::time::Duration::from_secs(10));
    flushed.expect("the flush ends").unwrap();
    assert_eq!(store.load(id).unwrap().inputs(), vec![Input::Event(said)]);
    writer.record_prompt("again");
    drop(writer);
}

/// Renaming a Thread — live or parked — never waits on the drive: the
/// line is written at once, the worker syncs it.
#[test]
fn an_amendment_never_waits_for_the_drive() {
    let dir = scratch("amend-async");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let (parked, parked_writer) = store.create(Provider::Codex, None, main()).unwrap();
    drop(parked_writer);
    store.settle_all();
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::from_millis(400);
    let started = std::time::Instant::now();
    amend(&mut writer, |facts| facts.title = Some("live".into())).unwrap();
    amend_parked(&store, parked, |facts| facts.title = Some("parked".into())).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_millis(250));
    assert_eq!(store.peek(id).unwrap().title.as_deref(), Some("live"));
    assert_eq!(store.peek(parked).unwrap().title.as_deref(), Some("parked"));
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::ZERO;
    store.settle_all();
}

/// Several Threads are written at once, in any interleaving, with syncs
/// under way, parks and reopens between, and another thread reading them:
/// each log holds what its Thread was handed, in that order, and nobody
/// waits for ever.
#[test]
fn each_log_holds_what_it_was_handed_in_that_order() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        (0..24).for_each(hand_over_in_some_order);
        let _ = done.send(());
    });
    let over = finished.recv_timeout(std::time::Duration::from_secs(60));
    over.expect("no lock is waited for in a circle, and every seed holds");
}

fn hand_over_in_some_order(seed: u64) {
    let dir = scratch(&format!("handed-{seed}"));
    let store = Store::open(&dir).unwrap();
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::from_millis(1);
    let mut rolled = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut roll = move |sides: u64| {
        rolled ^= rolled << 13;
        rolled ^= rolled >> 7;
        rolled ^= rolled << 17;
        rolled % sides
    };
    let mut threads: Vec<(ThreadId, Option<ThreadWriter>, Vec<String>)> = (0..3)
        .map(|_| {
            let (id, writer) = store.create(Provider::Claude, None, main()).unwrap();
            (id, Some(writer), Vec::new())
        })
        .collect();
    let ids: Vec<ThreadId> = threads.iter().map(|(id, ..)| *id).collect();
    let (reader, reading) = (store.clone(), std::sync::Arc::new(()));
    let read_on = std::sync::Arc::downgrade(&reading);
    let reads = std::thread::spawn(move || {
        while read_on.upgrade().is_some() {
            ids.iter().for_each(|id| drop(reader.peek(*id).unwrap()));
        }
    });
    let mut receipts = Vec::new();
    for step in 0..150 {
        let (id, writer, handed) = &mut threads[roll(3) as usize];
        let word = format!("<{step}>");
        let open = writer.get_or_insert_with(|| store.writer(*id).unwrap());
        match roll(8) {
            0 | 1 => drop(open.record_prompt(&word)),
            2..=4 => {
                open.record_event(&SessionEvent::TextDelta { text: word.clone() }, None);
            }
            5 => {
                let title = Some(word.clone());
                receipts.extend(open.amend(|facts| facts.title = title).unwrap());
            }
            6 => {
                open.record_event(&turn_end(), None);
                continue;
            }
            _ => {
                writer.take().expect("open").park();
                continue;
            }
        }
        handed.push(word);
    }
    drop(reading);
    reads.join().unwrap();
    let written: Vec<_> = threads
        .into_iter()
        .map(|(id, writer, handed)| {
            drop(writer);
            (id, handed)
        })
        .collect();
    store.settle_all();
    assert!(receipts.iter().all(|receipt| receipt.poll() == Some(Ok(()))), "seed {seed}");
    for (id, handed) in written {
        let log = fs::read_to_string(dir.join(id.to_string()).join("log.jsonl")).unwrap();
        let at: Vec<Option<usize>> = handed.iter().map(|word| log.find(word.as_str())).collect();
        assert!(
            at.iter().all(Option::is_some) && at.is_sorted(),
            "seed {seed}, Thread {id}: {handed:?} are at {at:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// Deleting a Thread the worker is still finishing lets go of its log
/// first: on Windows no directory with an open handle can be removed.
#[test]
fn deleting_a_parking_thread_lets_go_of_its_log() {
    let dir = scratch("delete-parking");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("hello");
    writer.record_event(&turn_end(), None);
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::from_millis(300);
    writer.park();
    store.delete(id).unwrap();
    *worker::lock(&store.faults().sync_delay) = std::time::Duration::ZERO;
    let path = store.log_path(id);
    let worker = store.shared.worker.get().unwrap();
    assert!(
        worker
            .held()
            .iter()
            .all(|log| log.path() != path),
        "a writer still holds the deleted Thread's log"
    );
    assert!(!dir.join(id.to_string()).exists());
}

/// The thinking estimate is the live line's alone: the log never keeps
/// it, so a reopened Thread's tokens are its usage reports.
#[test]
fn a_thinking_estimate_is_never_logged() {
    let dir = scratch("thinking-estimate");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("think");
    let thinking = SessionEvent::ThinkingTokens { estimated: 1_400 };
    assert_eq!(LogRecord::of(&Input::Event(thinking.clone()), None), None);
    writer.record_event(&thinking, None);
    writer.record_event(&turn_end(), None);
    writer.write_fully().unwrap();
    drop(writer);
    let log = lines(&dir.join(id.to_string()).join("log.jsonl"));
    assert!(log.iter().all(|line| !line.contains("1400")), "{log:?}");
    assert_eq!(store.load(id).unwrap().prompt_texts(), vec!["think"]);
}

/// The place a line was told at while it was buffered is where it stands,
/// whatever joined it, and whatever else was appended meanwhile: marks and
/// amendments.
#[test]
fn a_line_stands_where_the_writer_said_it_would() {
    let dir = scratch("place");
    let store = Store::with_flush_interval(&dir, std::time::Duration::from_secs(3600))
        .unwrap()
        .scaled(512);
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let mut told = Vec::new();
    for at in 0..400u64 {
        let text = format!("[{at}]");
        let event = match at % 7 {
            0 => SessionEvent::ToolOutputDelta {
                id: text.clone(),
                text: "out".into(),
            },
            6 if at % 3 == 0 => SessionEvent::Closed {
                reason: text.clone(),
            },
            _ => SessionEvent::TextDelta { text: text.clone() },
        };
        let place = writer.record_event(&event, None);
        told.push((place.unwrap(), text));
        match at % 41 {
            13 => writer.write_now().unwrap(),
            27 => {
                let title = format!("title {at}");
                writer.amend(|facts| facts.title = Some(title)).unwrap();
                let model = Some(format!("({at})"));
                let (_, heard, _) = writer
                    .commit_handover(Provider::Claude, model, vec![])
                    .unwrap();
                told.push((heard.place().unwrap(), format!("({at})")));
            }
            40 => writer.write_fully().unwrap(),
            _ => {}
        }
    }
    writer.write_fully().unwrap();
    let log = fs::read_to_string(dir.join(id.to_string()).join("log.jsonl")).unwrap();
    for (place, text) in told {
        let from = lines_from(place, &log);
        assert!(log[..log.len() - from.len()].ends_with('\n'), "{text} at {place:?}");
        let line = from.lines().next().unwrap();
        assert!(line.contains(&text), "{text} at {place:?}: {line}");
    }
    let marks = log.matches(r#"{"type":"mark""#).count();
    assert!(marks >= 5, "{marks} marks to stand among");
}

/// Words that no boundary follows are written once they have waited the
/// flush interval, though nothing more is ever said.
#[test]
fn the_last_words_before_a_silence_are_written_within_the_interval() {
    let dir = scratch("silence");
    let store = Store::with_flush_interval(&dir, std::time::Duration::from_millis(50)).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_event(&SessionEvent::TextDelta { text: "then silence".into() }, None);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let log = dir.join(id.to_string()).join("log.jsonl");
    while !fs::read_to_string(&log).unwrap().contains("then silence") {
        assert!(std::time::Instant::now() < deadline, "the words were never written");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// What `look` finds, which it must within the test's patience.
fn found<T>(look: impl Fn() -> Option<T>, missing: &str) -> T {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(std::time::Instant::now() < deadline, "{missing}");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// How `receipt` ended.
fn over(receipt: &Receipt) -> Saved {
    found(|| receipt.poll(), "nobody was told how the save ended")
}

/// A parked Thread is renamed at the very moment the worker looks at its
/// log: the log is opened for it all the same, and the name saved.
#[test]
fn a_parked_thread_renamed_while_its_log_is_looked_at_keeps_the_name() {
    let dir = scratch("amended-looked-at");
    let store = Store::open(&dir).unwrap();
    let id = ThreadId::new(4);
    plant(
        &dir,
        4,
        concat!(
            r#"{"schema":12,"provider":"claude","workspace":null,"session_project_root":null,"model":null,"project_id":null,"title":null,"effort":null}"#,
            "\n",
        ),
    );
    let log = store.log(id);
    let saved = log.looked_at(|| store.amend(id, |facts| facts.title = Some("renamed".into())));
    assert_eq!(over(&saved.unwrap().unwrap()), Ok(()));
    assert_eq!(store.peek(id).unwrap().title.as_deref(), Some("renamed"));
}

/// A save whose thread panics is refused, and the file's later saves are
/// made: nothing waits for a lane nobody serves.
#[test]
fn a_document_whose_save_panicked_is_saved_the_next_time() {
    let dir = scratch("panicked-save");
    let store = Store::open(&dir).unwrap();
    let path = dir.join("settings.json");
    let save = |change| store.documents().promise(path.clone(), change, Vec::new()).unwrap();
    let panicked = save(Change::Edit(Box::new(|_| panic!("a bug in the edit"))));
    let behind_it = save(Change::Whole(b"kept".to_vec()));
    assert!(over(&panicked).is_err());
    assert_eq!(over(&behind_it), Ok(()));
    assert_eq!(over(&save(Change::Whole(b"newer".to_vec()))), Ok(()));
    assert_eq!(fs::read(&path).unwrap(), b"newer");
    store.flush().unwrap();
}

/// A panic while a log is written refuses the change it was writing and
/// keeps the words: they are written, and the log synced, once that works.
#[test]
fn a_log_whose_writer_panicked_is_written_the_next_time() {
    use std::sync::atomic::Ordering;
    let dir = scratch("panicked-log");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let faults = store.faults();

    faults.panic_writer.store(true, Ordering::Relaxed);
    writer.record_prompt("said through a panic");
    let refused = writer.amend(|facts| facts.title = Some("lost".into())).unwrap().unwrap();
    assert!(over(&refused).is_err());
    found(|| writer.failure(), "its Session is not held back");
    assert!(writer.withdrawn().is_some());
    faults.panic_writer.store(false, Ordering::Relaxed);
    // A write already panicking refuses every change handed over before it
    // ends, and printing its backtrace takes a while.
    store.shared.lanes.wait(|_| true, None);

    faults.panic_sync.store(true, Ordering::Relaxed);
    let saved = writer.amend(|facts| facts.title = Some("kept".into()));
    assert_eq!(over(&saved.unwrap().unwrap()), Ok(()));
    // Once the write is over, only the sync can hold its Session back.
    store.shared.lanes.wait(|_| true, None);
    found(|| writer.failure(), "no sync panicked");
    faults.panic_sync.store(false, Ordering::Relaxed);
    store.settle_all();
    found(|| writer.failure().is_none().then_some(()), "its Session is still held back");
    let read = store.load(id).unwrap();
    assert_eq!(read.prompt_texts(), ["said through a panic"]);
    assert_eq!(read.title(), Some("kept"));
}

/// A virus scanner or a backup has the log to itself for a moment: a change
/// made meanwhile waits for that, and is not refused.
#[cfg(windows)]
#[test]
fn a_change_waits_for_a_program_that_has_the_log_for_a_moment() {
    let dir = scratch("scanned");
    let store = Store::open(&dir).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let scanner = Pinned::new(&dir, id).unwrap();
    let renamed = writer.amend(|facts| facts.title = Some("Renamed".into())).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    drop(scanner);
    renamed.expect("a change").wait().unwrap();
    assert_eq!(store.load(id).unwrap().title(), Some("Renamed"));
}

/// The process ends after this, so what a log keeps open for later is not
/// waited for.
#[test]
fn a_quit_waits_for_the_syncs_alone() {
    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
    let dir = scratch("quit-lingering");
    let store = Store::open(&dir).unwrap().lingering(std::time::Duration::from_secs(3600));
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.record_prompt("the last words");
    let started = std::time::Instant::now();
    store.quit(DEADLINE);
    let took = started.elapsed();
    assert!(took < DEADLINE / 2, "it took {took:?}");
    assert!(writer.disk(|disk| disk.next_sync()).is_none(), "all is synced");
    let open = ferrite_core::disk::slow::open_files(&dir.join(id.to_string())).unwrap();
    assert!(open.is_empty(), "{open:?}");
}

/// A log someone else took back is no longer the worker's to finish, though
/// its files stay open.
#[test]
fn a_log_with_an_owner_left_is_let_go_of_once_synced() {
    let store = Store::open(scratch("held-lingering")).unwrap();
    let store = store.lingering(std::time::Duration::from_secs(3600));
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    let _other = store.writer(id).unwrap();
    writer.record_prompt("hello");
    drop(writer);
    store.settle_all();
}

/// A share or a drive that went away and came back leaves the open file bad
/// for good: only the log opened again takes what waits.
#[test]
fn a_file_that_went_bad_is_opened_again_for_the_next_write() {
    let store = Store::open(scratch("bad-file")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.lose_file();
    writer.record_event(&SessionEvent::TextDelta { text: "kept".into() }, None);
    assert!(writer.write_now().is_err());
    writer.write_now().unwrap();
    let kept = Input::Event(SessionEvent::TextDelta { text: "kept".into() });
    assert_eq!(store.load(id).unwrap().inputs(), [kept]);
}

#[test]
fn a_file_that_went_bad_is_opened_again_for_the_next_change() {
    let store = Store::open(scratch("bad-file-change")).unwrap();
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    writer.lose_file();
    assert!(amend(&mut writer, |facts| facts.title = Some("refused".into())).is_err());
    assert!(writer.withdrawn().is_some());
    amend(&mut writer, |facts| facts.title = Some("taken".into())).unwrap();
    assert_eq!(store.load(id).unwrap().title(), Some("taken"));
}

/// A sync may take longer than a file stays open unused, and the time it is
/// unused starts after it.
#[test]
fn a_log_stays_open_after_a_sync_however_long_that_took() {
    const SYNC: std::time::Duration = std::time::Duration::from_millis(400);
    const LINGER: std::time::Duration = std::time::Duration::from_millis(300);
    let dir = scratch("slow-sync-lingering");
    let store = Store::open(&dir).unwrap().lingering(LINGER);
    let (id, mut writer) = store.create(Provider::Claude, None, main()).unwrap();
    store.settle_all();
    *worker::lock(&store.faults().sync_delay) = SYNC;
    let folder = dir.join(id.to_string());
    let started = std::time::Instant::now();
    writer.record_prompt("hello");
    writer.write_now().unwrap();
    while !ferrite_core::disk::slow::open_files(&folder).unwrap().is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let open = started.elapsed();
    assert!(open >= SYNC + LINGER, "it closed after {open:?}");
}

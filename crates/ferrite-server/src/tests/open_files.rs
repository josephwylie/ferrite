//! How many Thread logs a Server holds open. An operating system allows a
//! process only so many files (macOS 256, unless it asks for more), and a
//! Server that has them all can neither save nor open anything.

use super::*;
use ferrite_core::disk::slow;

const THREADS: usize = 12;

/// The logs under `store`, and their indexes, that this process holds open.
fn logs(store: &Path) -> usize {
    let open = slow::open_files(store).unwrap().into_iter();
    open.filter(|file| file.ends_with("log.jsonl") || file.ends_with("log.index")).count()
}

/// The Threads a Server has read or written, whatever became of them since,
/// cost it no open file.
#[test]
fn threads_that_do_nothing_hold_no_log_open() {
    let tuning = Tuning { linger: Some(Duration::from_millis(300)), ..Tuning::default() };
    let harness = serve_tuned(scratch("open-files"), None, tuning);
    let store = harness.dir.join("threads");
    let logs = || logs(&store);
    let at_rest = |when: &str| {
        let deadline = Instant::now() + PATIENCE;
        while logs() > 0 {
            assert!(Instant::now() < deadline, "{} logs are open, of {THREADS} Threads: {when}", logs());
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let mut window = attach(&harness.address);
    let mut threads = Vec::new();
    for _ in 0..THREADS {
        let (thread, provider) = open(&mut window, &harness);
        window.watch(thread);
        window.command(2, Op::Send { thread, text: "go".into(), prompt_id: None });
        provider.send(text("working")).unwrap();
        window.until(|window| window.said(thread).iter().any(|said| said.contains("working")));
        threads.push((thread, provider));
    }
    at_rest("their turns run, and they say nothing");
    let held = std::fs::File::open(store.join(threads[0].0.to_string()).join("log.jsonl")).unwrap();
    assert!(logs() > 0, "one that is open is counted");
    drop(held);

    for (_, provider) in &threads {
        let ended = SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None };
        provider.send(ended).unwrap();
    }
    at_rest("their turns ended");

    let read = |window: &mut Window| {
        for (thread, _) in &threads {
            window.watch(*thread);
            window.until(|window| window.said(*thread).iter().any(|said| said.contains("working")));
        }
    };
    let mut second = attach(&harness.address);
    read(&mut second);
    at_rest("a window has read them");
    drop(second);

    for (thread, _) in &threads {
        window.command(3, Op::Park { thread: *thread });
    }
    at_rest("they are parked");
    for (thread, _) in &threads {
        window.command(4, Op::Revive { thread: *thread });
    }
    let mut third = attach(&harness.address);
    read(&mut third);
    at_rest("they opened again");
}

/// A Server that starts with many Threads open reads and writes each of their
/// logs at one moment, and keeps few of them open after that.
#[test]
fn a_start_with_many_threads_open_keeps_few_logs_open() {
    const OPEN: usize = 40;
    const KEPT: usize = 32;
    let dir = scratch("open-files-start");
    let store = dir.join("threads");
    let (spawner, providers) = spawn();
    let mut first = engine(&store, spawner);
    let agents: Vec<_> = (0..OPEN)
        .map(|_| {
            let thread = open_in(&mut first, &dir);
            let agent = providers.recv().unwrap();
            spoken(&mut first, thread, &agent);
            (thread, agent)
        })
        .collect();
    first.halt_sessions();
    drop(first);

    let tuning = Tuning { linger: Some(Duration::from_secs(3600)), ..Tuning::default() };
    let harness = serve_tuned(dir, None, tuning);
    let mut window = attach(&harness.address);
    for (thread, _) in &agents {
        window.watch(*thread);
        window.until(|window| window.said(*thread).iter().any(|said| said.contains("first")));
    }
    let deadline = Instant::now() + PATIENCE;
    while logs(&store) > KEPT {
        assert!(Instant::now() < deadline, "{} logs are open, of {OPEN} Threads", logs(&store));
        std::thread::sleep(Duration::from_millis(20));
    }
}

//! What an Engine holds of a Thread's log, and for how long.

use std::sync::mpsc;

use super::disk_tests::{scratch, talking, until, until_shown};
use super::*;
use ferrite_core::clock::ThreadFixture;
use ferrite_core::transcript::plain_text;

type Said = mpsc::Sender<SessionEvent>;

/// An Engine whose Server has windows, on one Thread with a turn behind it.
fn served(name: &str) -> (ThreadFixture, Engine, ThreadId, Said) {
    let clock = ThreadFixture::install(chrono::Local::now());
    let (mut engine, thread, said) = talking(Store::open(scratch(name)).unwrap());
    turn(&mut engine, thread, &said, 0, "the first answer".into());
    engine.set_watched([thread].into());
    (clock, engine, thread, said)
}

fn prompt_id(nth: usize) -> String {
    format!("3f2b8c1e-5d4a-4c6b-9e7f-{nth:012}")
}

/// The `nth` turn, whole: a prompt and its answer.
fn turn(engine: &mut Engine, thread: ThreadId, said: &Said, nth: usize, answer: String) {
    let _ = engine.send_as(thread, format!("prompt {nth}"), Some(&prompt_id(nth)));
    said.send(SessionEvent::TextDelta { text: answer }).unwrap();
    let outcome = ferrite_core::TurnOutcome::Completed;
    said.send(SessionEvent::TurnEnded { outcome, cost_usd: None }).unwrap();
    settle(engine, thread, "the turn never ended");
}

/// Pump until the Thread rests and has all it lacked of its log.
fn settle(engine: &mut Engine, thread: ThreadId, never: &str) {
    let settled = || {
        engine.pump();
        engine.take_messages();
        let state = &engine.threads[&thread];
        !state.busy() && !state.activity.is_lacking()
    };
    until(settled, never);
}

/// What the Engine does `secs` from now, with nothing asked of it till then.
fn later(engine: &mut Engine, clock: &ThreadFixture, secs: u64) {
    clock.advance(Duration::from_secs(secs));
    engine.pump();
    engine.take_messages();
}

/// How many bytes of its log, all of it on the disk, a question about its
/// last row reads.
fn asked(engine: &mut Engine, thread: ThreadId) -> u64 {
    engine.threads.get_mut(&thread).unwrap().writer.write_now().unwrap();
    let before = engine.log_bytes_read();
    let rows = engine.read_log(thread, |pages, end| pages.last_rows(end, |rows| !rows.is_empty()));
    assert!(!rows.unwrap().recv().unwrap().unwrap().is_empty());
    engine.log_bytes_read() - before
}

/// A window left open on a Thread at rest does not keep what was read of its
/// log: that is let go a minute after the last question, and read again for
/// the next.
#[test]
fn an_idle_threads_index_is_let_go_while_a_window_watches_it() {
    let (clock, mut engine, thread, _said) = served("idle-watched");
    asked(&mut engine, thread);
    let goes_on = asked(&mut engine, thread);
    later(&mut engine, &clock, 59);
    assert_eq!(asked(&mut engine, thread), goes_on, "it was used a minute ago at most");
    later(&mut engine, &clock, 60);
    assert!(asked(&mut engine, thread) > goes_on, "it is read again");
}

/// A turn that asks something of its log after a long while goes on from
/// where the index stopped, whether a window watches or not.
#[test]
fn a_working_threads_index_is_kept_and_reads_on_from_where_it_stopped() {
    let (clock, mut engine, thread, said) = served("busy-unwatched");
    engine.set_watched(BTreeSet::new());
    let _ = engine.send(thread, "work".into());
    said.send(SessionEvent::TextDelta { text: "at work".into() }).unwrap();
    until_shown(&mut engine, thread, "at work");
    engine.threads[&thread].desk.let_go_unused(Duration::ZERO);
    let whole = asked(&mut engine, thread);
    let goes_on = asked(&mut engine, thread);
    assert!(goes_on < whole);
    later(&mut engine, &clock, 600);
    assert_eq!(asked(&mut engine, thread), goes_on);
    said.send(SessionEvent::TextDelta { text: ", still".into() }).unwrap();
    until_shown(&mut engine, thread, ", still");
    assert!(asked(&mut engine, thread) < whole, "only what is new is read");
}

/// A Server's start keeps nothing of the logs it read: twenty large Threads
/// are twenty indexes otherwise.
#[test]
fn a_thread_a_start_takes_in_keeps_no_index() {
    let (_clock, mut engine, thread, _said) = served("start");
    engine.set_watched(BTreeSet::new());
    engine.saved(io::Error::other, |engine| engine.park(thread)).unwrap();
    let read = engine.reopen_later(thread).unwrap().read().unwrap();
    engine.take_unwatched(read).unwrap();
    let first = asked(&mut engine, thread);
    assert!(first > asked(&mut engine, thread), "its log is read again when asked for");
}

/// A Thread whose few rows say much is held by its newest page too, and one
/// rewound to before that page still says what it last answered: its log
/// does, until the page that has it is here.
#[test]
fn a_rewind_to_an_older_page_still_says_what_was_last_answered() {
    let (_clock, mut engine, thread, said) = served("rewound");
    let answer = |nth: usize| format!("answer {nth} {}", "0123456789".repeat(60_000));
    for nth in 1..10 {
        turn(&mut engine, thread, &said, nth, answer(nth));
    }
    let view = engine.thread(thread).unwrap();
    let held = view.activity().main().transcript().blocks();
    assert!(held.len() < 16, "{} rows of six megabytes are held", held.len());
    assert_eq!(view.last_reply(), Some(Some(answer(9))));

    engine.rewind(thread, &prompt_id(2), false, false).unwrap();
    let mut asked_log = 0;
    let rewound = || {
        engine.pump();
        let view = engine.thread(thread).unwrap();
        let reply = view.last_reply().unwrap_or_else(|| {
            asked_log += 1;
            let read = engine.read_log(thread, |pages, _| pages.turn_result().unwrap().reply);
            read.unwrap().recv().unwrap()
        });
        let reply = reply.expect("it answered before the cut");
        assert!(reply == answer(9) || reply == answer(1), "{}", &reply[..10]);
        reply == answer(1) && !engine.threads[&thread].activity.is_lacking()
    };
    until(rewound, "it was never rewound");
    assert!(asked_log > 0, "the page that has it was away");
    let rows = engine.threads[&thread].transcript().blocks();
    assert!(plain_text(rows).contains("answer 1"));
}

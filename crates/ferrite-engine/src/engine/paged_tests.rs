//! What an Engine holds of a Thread's log, and for how long.

use std::sync::mpsc;

use super::disk_tests::{scratch, talking, until, until_shown, Talkers, PATIENCE};
use super::handoff_tests::{adopted, copy_dir, written};
use super::*;
use crate::connection::Connection;
use crate::store::history::check::{subjects, Report};
use crate::store::history::world::World;
use crate::store::revive_tests::Rng;
use ferrite_core::clock::ThreadFixture;
use ferrite_core::search::Needle;
use ferrite_core::thread_log::LogRecord;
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
    let went = || {
        engine.settle_saves();
        engine.pump();
        !engine.holds_prompt(thread)
    };
    until(went, "the disk never had the prompt");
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

/// A hand-off reads a Thread let go to its digest no further than its last
/// lines, and one it holds once, of which it keeps no index.
#[test]
fn a_hand_off_reads_whole_only_what_it_holds() {
    let (_clock, mut engine, thread, said) = served("handed-over");
    turn(&mut engine, thread, &said, 1, "0123456789".repeat(60_000));
    for held in [true, false] {
        engine.saved(io::Error::other, |engine| engine.park(thread)).unwrap();
        let read = engine.reopen_later(thread).unwrap().read().unwrap();
        engine.take_in(read).unwrap();
        if !held {
            engine.set_watched(BTreeSet::new());
            engine.threads.get_mut(&thread).unwrap().read_back_at = None;
            engine.publish();
        }
        assert_eq!(engine.threads[&thread].held, held);
        let handoff = written(&engine.freeze().handoff);
        let dir = engine.store.dir().to_path_buf();
        drop(engine);

        let store = Store::open(&dir).unwrap();
        let before = store.bytes_read();
        let (started, _sessions) = mpsc::channel();
        let given = Box::new(handoff::RefuseGiven);
        let (next, failures) =
            Engine::try_continue(store, Box::new(Talkers(started)), given, adopted(&handoff)).unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        engine = next;
        let read = engine.log_bytes_read() - before;
        assert_eq!(read > 600_000, held, "{read} bytes of the log were read");
        assert_eq!(engine.threads[&thread].prompt_history.entries().len(), 2);
        let first = asked(&mut engine, thread);
        assert!(first > asked(&mut engine, thread), "no index is kept");
        engine.set_watched([thread].into());
    }
}

/// A Thread whose log could not be read back is held as it is for as long as
/// one that was: what waited for the read finds it held, and its log is not
/// asked again at each step.
#[test]
fn a_thread_whose_log_cannot_be_read_back_stays_held() {
    let (_clock, mut engine, thread, _said) = served("unread-back");
    engine.saved(io::Error::other, |engine| engine.park(thread)).unwrap();
    let read = engine.reopen_later(thread).unwrap().read().unwrap();
    engine.take_in(read).unwrap();
    engine.set_watched(BTreeSet::new());
    engine.threads.get_mut(&thread).unwrap().read_back_at = None;
    engine.publish();
    engine.threads[&thread].desk.let_go_unused(Duration::ZERO);
    let log = engine.store.dir().join(thread.to_string()).join("log.jsonl");
    std::fs::rename(&log, log.with_extension("moved")).unwrap();

    let read = engine.ready(thread).expect("it was let go");
    let over = || {
        engine.settle_saves();
        read.poll().is_some()
    };
    until(over, "its log was never read");
    engine.publish();
    assert!(engine.ready(thread).is_none(), "its log is read once more");
}

/// A window that opens a Thread once a switch of it was refused is not shown
/// that switch, though nothing was published since the disk said no.
#[test]
fn a_window_is_not_shown_a_switch_the_disk_refused() {
    let (_clock, mut engine, thread, _said) = served("refused-switch");
    let state = engine.threads.get_mut(&thread).unwrap();
    let before = plain_text(state.transcript().blocks());
    let (told, saved) = Settles::pending();
    let end = state.writer.end();
    let notice = ActivityInput::Replay(Input::Notice("switched".into()));
    state.activity.hear_committed(Heard::new(Some(end), notice), saved);
    assert_ne!(plain_text(state.transcript().blocks()), before, "the premise: it is heard");
    told.settle(Err("the disk is full".into()));

    let link = Connection::unserved();
    let owed = link.owe(thread, None).unwrap();
    engine.open_for_window(thread, owed).unwrap();
    let told = format!("{:?}", engine.take_messages());
    assert!(!told.contains("switched"), "{told}");
    settle(&mut engine, thread, "its log was never read again");
    assert_eq!(plain_text(engine.threads[&thread].transcript().blocks()), before);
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

/// Whoever types faster than a search ends has the Server make the one that
/// runs, which it gives up, and the last. Another history's, and another
/// window's, take no part in that.
#[test]
fn a_window_that_asks_again_has_its_last_search_made_and_none_before() {
    let (_clock, mut engine, thread, _said) = served("find-again");
    let (go, waits) = mpsc::channel::<()>();
    // The disk is slow: nothing is read of the log for now.
    drop(engine.threads[&thread].desk.ask(move |_| drop(waits.recv())));
    let mut find = |window, subject, text: &str| {
        let needle = Needle { text: text.into(), match_case: false };
        engine.find_within(window, thread, subject, needle, |found| found.map(|found| found.rows.len()))
    };
    let agent = Subject::Subagent(AgentKey::new(Provider::Claude, "nobody", "nothing"));
    let other_window = find(2, Subject::Main, "a");
    let typed: Vec<_> = ["a", "an", "ans", "answ"].map(|text| find(1, Subject::Main, text)).into();
    let other_history = find(1, agent.clone(), "a");
    let last = find(1, Subject::Main, "answer");
    drop(go);
    let answered = |of: Receiver<Result<usize, String>>| of.recv_timeout(PATIENCE);
    assert_eq!(answered(last), Ok(Ok(1)));
    assert!(answered(other_history).is_ok());
    assert_eq!(answered(other_window), Ok(Ok(1)));
    for (at, one) in typed.into_iter().enumerate() {
        assert!(!matches!(answered(one), Ok(Ok(_))), "search {at} was made to its end");
    }
}

/// A made-up Thread as its Server lives it: opened off its log by a reopen,
/// read by its desk, and shown in a window.
struct Opened {
    engine: Engine,
    thread: ThreadId,
    sessions: mpsc::Receiver<Said>,
    said: Option<Said>,
    rng: Rng,
    _clock: ThreadFixture,
}

impl Opened {
    /// The Thread of `seed`, somewhere in its life. Answers what it does next.
    fn of(seed: u64) -> (Self, Vec<String>) {
        let clock = ThreadFixture::install(chrono::Local::now());
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let (piece, page) = [(1, 1), (300, 1), (300, 2_000)][seed as usize % 3];
        let made = Store::open(scratch(&format!("made-{seed}"))).unwrap();
        let thread = World::write(&made, seed, 1 + seed as usize % 9);
        let rest = made.split_log(thread, |lines| rng.below(lines as u64) as usize);
        // The Store that made it knows it whole.
        let dir = scratch(&format!("opened-{seed}"));
        copy_dir(made.dir(), &dir);
        let store = Store::open(dir).unwrap().cut_into(piece, page);
        let (started, sessions) = mpsc::channel();
        let mut opened = Self {
            engine: Engine::try_new(store, Box::new(Talkers(started))).unwrap(),
            thread,
            sessions,
            said: None,
            rng,
            _clock: clock,
        };
        opened.open();
        (opened, rest)
    }

    fn state(&self) -> &Thread {
        &self.engine.threads[&self.thread]
    }

    /// Once nothing keeps it from opening, as where its agent was when it
    /// parked is still being looked at.
    fn open(&mut self) {
        let free = || {
            self.engine.settle_saves();
            self.engine.waits_for(self.thread).is_none()
        };
        until(free, "it never could open");
        let read = self.engine.reopen_later(self.thread).unwrap().read().unwrap();
        self.engine.take_in(read).unwrap();
        self.watch();
    }

    /// A window opens on it.
    fn watch(&mut self) {
        self.settle();
        self.engine.set_watched([self.thread].into());
        let link = Connection::unserved();
        let owed = link.owe(self.thread, None).unwrap();
        self.engine.open_for_window(self.thread, owed).unwrap();
        until(|| link.pop().is_some(), "the Thread was never opened for it");
    }

    /// Pump until nothing more comes of what was said.
    fn settle(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        let mut still = 0;
        while still < 3 {
            assert!(Instant::now() < deadline, "it never settled");
            self.engine.pump();
            let told = self.engine.take_messages();
            self.said = self.sessions.try_iter().last().or(self.said.take());
            let state = self.state();
            let starting = state.session.as_ref().is_some_and(SessionLifecycle::is_starting);
            let waits = starting || state.activity.is_lacking() || state.activity.unsaved.is_some();
            still = if waits || !told.is_empty() { 0 } else { still + 1 };
            // A sleep is a sixtieth of a second on Windows.
            std::thread::yield_now();
        }
    }

    /// Do what `line` of its log says was done.
    fn live(&mut self, line: &str) {
        let thread = self.thread;
        match serde_json::from_str::<LogRecord>(line).unwrap().input() {
            Some(Input::Prompt(text)) => {
                let _ = self.engine.send(thread, text);
                self.settle();
            }
            Some(Input::Rewind { prompt, .. }) => {
                let _ = self.engine.rewind(thread, &prompt, false, false);
            }
            Some(Input::Event(event)) => {
                if self.state().session.is_none() {
                    let _ = self.engine.send(thread, "go on".into());
                    self.settle();
                }
                self.said.as_ref().expect("its Session runs").send(event).unwrap();
            }
            _ => {}
        }
    }

    /// Whatever becomes of what was read of its log.
    fn meanwhile(&mut self) {
        match self.rng.below(40) {
            0 => self.state().desk.let_go_unused(Duration::ZERO),
            1 => self.watch(),
            2 => {
                self.settle();
                self.engine.set_watched(BTreeSet::new());
                later(&mut self.engine, &self._clock, 3600);
                self.watch();
            }
            3 => {
                self.settle();
                self.engine.saved(io::Error::other, |engine| engine.park(self.thread)).unwrap();
                self.open();
            }
            4..=8 => self.compare(),
            _ => {}
        }
    }

    /// It holds what a reload of its log would.
    fn compare(&mut self) {
        self.settle();
        let state = self.engine.threads.get_mut(&self.thread).unwrap();
        state.writer.write_now().unwrap();
        let reloaded = self.engine.store.reloaded(self.thread);
        let reader = self.state().activity.reader();
        let mut report = Report::default();
        for subject in subjects(reader.view()) {
            report.reloads(&reloaded, reader, &subject);
        }
        if let Some(first) = report.differences.first() {
            panic!("{}\n{}", first.what, first.detail);
        }
    }
}

/// Each seed's Thread, opened by the Engine and lived on in it, holds what a
/// reload of its log would show. Answers how many had more in their log than
/// was held.
fn every_seed_opens(seeds: std::ops::Range<u64>) -> u64 {
    let seeds = std::sync::Mutex::new(seeds);
    let paged = AtomicU64::new(0);
    let live = || {
        while let Some(seed) = { seeds.lock().unwrap().next() } {
            let lived = std::panic::catch_unwind(|| {
                let (mut opened, rest) = Opened::of(seed);
                opened.compare();
                for line in &rest {
                    opened.live(line);
                    opened.meanwhile();
                }
                opened.compare();
                !opened.state().activity.reader().starts_the_log(&Subject::Main)
            });
            let more = lived.unwrap_or_else(|_| panic!("seed {seed}"));
            paged.fetch_add(more.into(), Ordering::Relaxed);
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(live);
        }
    });
    paged.into_inner()
}

#[test]
fn a_thread_the_engine_opens_lives_as_its_log_reads() {
    assert!(every_seed_opens(0..4) > 0, "every log fits one page");
}

/// The same property over more seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn a_thread_the_engine_opens_lives_as_its_log_reads_across_many_seeds() {
    every_seed_opens(0..500);
}

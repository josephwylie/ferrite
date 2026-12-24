//! What a slow or refusing disk does to a Thread, as its Engine shows it.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use super::*;
use crate::providers::{Cut, ForkAck, ForkRequest, Forked, RewindAck, RewindRequest, Rewound};
use ferrite_core::disk::slow;
use ferrite_core::protocol::Op;

/// A Session that hears nothing and says what the test sends it.
struct Talker(mpsc::Receiver<SessionEvent>);

impl Session for Talker {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.0
    }
    fn send(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn fork(&mut self, _: ForkRequest) -> io::Result<ForkAck> {
        let (told, answer) = mpsc::channel();
        told.send(Ok(Forked::Fresh)).unwrap();
        Ok(answer)
    }
    fn rewind(&mut self, _: RewindRequest) -> io::Result<RewindAck> {
        let (told, answer) = mpsc::channel();
        told.send(Ok(Rewound { cut: Cut::InPlace, files: None })).unwrap();
        Ok(answer)
    }
    fn respond_to_decision(&mut self, _: &str, _: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }
}

/// Starts Talkers, handing the test what each one says through.
pub(super) struct Talkers(pub(super) mpsc::Sender<mpsc::Sender<SessionEvent>>);

impl Spawner for Talkers {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let (said, events) = mpsc::channel();
        // A test that ends a Session may not want the next.
        let _ = self.0.send(said);
        Ok(Box::new(Talker(events)))
    }
}

/// How long a test waits for what must come.
pub(super) const PATIENCE: Duration = Duration::from_secs(30);

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-engine-disk-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// An Engine on `store` with one Thread open and its Session started, and
/// what that Session says through.
pub(super) fn talking(store: Store) -> (Engine, ThreadId, mpsc::Sender<SessionEvent>) {
    let checkout = store.dir().to_path_buf();
    let (started, sessions) = mpsc::channel();
    let mut engine = Engine::try_new(store, Box::new(Talkers(started))).unwrap();
    let main = WorkspaceChoice::Main { checkout };
    let thread = engine.saved(io::Error::other, |engine| engine.open(Provider::Claude, main)).unwrap();
    (engine, thread, sessions.recv_timeout(PATIENCE).unwrap())
}

pub(super) fn until(mut met: impl FnMut() -> bool, never: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !met() {
        assert!(Instant::now() < deadline, "{never}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Pump until the Thread's transcript shows `words`.
pub(super) fn until_shown(engine: &mut Engine, thread: ThreadId, words: &str) {
    let shown = || {
        engine.pump();
        format!("{:?}", engine.threads[&thread].transcript().blocks()).contains(words)
    };
    until(shown, &format!("{words:?} was never shown"));
}

/// A turn that says more, between two boundaries, than may wait for the
/// disk goes on: what waits is written, and the rest is heard.
#[test]
fn a_turn_longer_than_may_wait_for_the_disk_goes_on() {
    let store = Store::open(scratch("behind")).unwrap().holding_at_most(4_000);
    let (mut engine, thread, said) = talking(store);
    for _ in 0..200 {
        said.send(SessionEvent::TextDelta { text: "0123456789".repeat(4) }).unwrap();
    }
    said.send(SessionEvent::TextDelta { text: " and last".into() }).unwrap();
    until_shown(&mut engine, thread, "and last");
}

/// A Thread changed while it is being read to open keeps the change, and
/// what comes after it.
#[test]
fn a_thread_renamed_while_it_opens_keeps_its_name() {
    let store = Store::open(scratch("renamed-opening")).unwrap();
    let marker = |thread: ThreadId| store.dir().join(thread.to_string()).join(".open");
    let (mut engine, thread, said) = talking(store.clone());
    said.send(SessionEvent::TextDelta { text: "before the park".into() }).unwrap();
    until_shown(&mut engine, thread, "before the park");
    engine.saved(io::Error::other, |engine| engine.park(thread)).unwrap();
    store.settle_all();
    assert!(!marker(thread).exists());

    slow::delay(Duration::from_millis(500));
    engine.revive(thread, None).unwrap();
    until(|| marker(thread).exists(), "its read never got to marking it open");
    engine.rename_thread(thread, "renamed").unwrap();
    until(
        || {
            engine.settle_saves();
            engine.threads.contains_key(&thread)
        },
        "it never opened",
    );
    slow::delay(Duration::ZERO);
    assert_eq!(engine.threads[&thread].title.as_deref(), Some("renamed"));

    let later = std::time::SystemTime::now() + Duration::from_secs(3600);
    engine.saved(io::Error::other, |engine| engine.snooze_thread(thread, Some(later))).unwrap();
    drop(engine);
    store.settle_all();
    let said = store.peek(thread).unwrap();
    assert_eq!(said.title.as_deref(), Some("renamed"));
    assert!(said.snooze.is_some());
}

/// What waits for a prompt's root waits until the pump has heard of it: an
/// act in between, a Stop, would go ahead of the prompt.
#[test]
fn an_act_waits_behind_a_prompt_whose_root_was_just_looked_at() {
    let dir = scratch("root");
    let root = dir.join("root");
    fs::create_dir(&root).unwrap();
    let (mut engine, thread, _said) = talking(Store::open(dir.join("store")).unwrap());
    engine.saved(|why| LoadError::Io(io::Error::other(why)), |engine| engine.set_session_project_root(thread, Some(root.clone()))).unwrap();

    let turn = engine.ready_for_prompt(thread).expect("the disk is asked");
    // Long enough for the disk to answer.
    std::thread::sleep(Duration::from_millis(200));
    assert!(turn.poll().is_none() && engine.waits_for(thread).is_some(), "an act goes ahead of the prompt");
    let heard = |engine: &mut Engine| {
        engine.settle_saves();
        engine.waits_for(thread).is_none()
    };
    until(|| heard(&mut engine), "the root was never heard of");
    assert!(turn.poll().is_some());

    // Sent again under its id it changes nothing, and leaves no old answer
    // for the prompt after it.
    let id = "0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12";
    let sent = |admission| !matches!(admission, Admission::Refused(_) | Admission::NotSent(_));
    assert!(sent(engine.send_as(thread, "go".into(), Some(id))));
    engine.ready_for_prompt(thread);
    until(|| heard(&mut engine), "the root was never heard of");
    engine.send_as(thread, "go".into(), Some(id));
    fs::remove_dir(&root).unwrap();
    engine.ready_for_prompt(thread);
    until(|| heard(&mut engine), "the root was never heard of");
    assert!(!sent(engine.send_as(thread, "again".into(), None)), "its root is gone");
}

/// A fork ends where the agent forked: what the turn says while the disk
/// is slow to write the fork is the source's alone.
#[test]
fn a_fork_during_a_turn_ends_where_it_was_asked() {
    let store = Store::open(scratch("fork-mid-turn")).unwrap();
    let (mut engine, source, said) = talking(store);
    said.send(SessionEvent::TextDelta { text: "before the fork".into() }).unwrap();
    until_shown(&mut engine, source, "before the fork");

    slow::crash_after(Some(0));
    engine.rename_thread(source, "the source").unwrap();
    engine.fork(source, None, None).unwrap();
    engine.pump();
    said.send(SessionEvent::TextDelta { text: "after the fork".into() }).unwrap();
    until_shown(&mut engine, source, "after the fork");
    slow::crash_after(None);

    until(
        || {
            engine.pump();
            engine.threads.len() == 2
        },
        "the fork never opened",
    );
    let fork = *engine.threads.keys().find(|id| **id != source).unwrap();
    let shown = format!("{:?}", engine.threads[&fork].transcript().blocks());
    assert!(shown.contains("before the fork"), "{shown}");
    assert!(!shown.contains("after the fork"), "{shown}");
}

/// A fork on disk that has not opened yet is no parked Thread: nobody is
/// shown it to open or delete, and who names it waits for the one opening.
#[test]
fn a_fork_being_written_is_opened_once() {
    let store = Store::open(scratch("fork-listed")).unwrap();
    let (mut engine, source, said) = talking(store.clone());
    said.send(SessionEvent::TextDelta { text: "before the fork".into() }).unwrap();
    until_shown(&mut engine, source, "before the fork");

    engine.fork(source, None, None).unwrap();
    engine.pump();
    let written = || store.thread_ids().unwrap().into_iter().find(|id| *id != source);
    until(|| written().is_some(), "the fork was never written");
    let fork = written().unwrap();

    assert_eq!(engine.parked().unwrap(), []);
    let opened = engine.ready_for(&Op::Revive { thread: fork }).expect("it waits for the opening");
    assert!(engine.ready_for(&Op::Delete { thread: fork }).is_some());
    assert!(engine.revive(fork, None).is_err());

    until_shown(&mut engine, source, "forked into a new Thread");
    assert_eq!(opened.poll(), Some(Ok(())));
    assert!(engine.threads.contains_key(&fork));
    assert_eq!(engine.take_messages().iter().filter(|said| matches!(said, ServerMessage::Focus { .. })).count(), 1);
}

/// A Thread read twice opens once: the second read does not take the place
/// of the first, nor of the Session it has by then.
#[test]
fn a_thread_that_is_open_is_not_taken_in_again() {
    let store = Store::open(scratch("taken-twice")).unwrap();
    let (mut engine, thread, _said) = talking(store.clone());
    engine.saved(io::Error::other, |engine| engine.park(thread)).unwrap();
    store.settle_all();
    let [first, second] = [(); 2].map(|()| engine.reopen_later(thread).unwrap().read().unwrap());

    engine.take_in(first).unwrap();
    engine.saved(io::Error::other, |engine| engine.rename_thread(thread, "the first")).unwrap();
    assert!(engine.take_in(second).is_err());
    assert_eq!(engine.threads[&thread].title.as_deref(), Some("the first"));
    engine.saved(io::Error::other, |engine| engine.rename_thread(thread, "still open")).unwrap();
}

/// What the agent says after it cut its conversation stays, though the disk
/// was still busy with the cut when it was said.
#[test]
fn what_is_said_after_a_rewind_outlives_it() {
    const PROMPT: &str = "3f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
    let (mut engine, thread, said) = talking(Store::open(scratch("rewind-said")).unwrap());
    engine.saved(|_| (), |engine| Ok(engine.send_as(thread, "go".into(), Some(PROMPT)))).unwrap();
    let done = SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None };
    said.send(done).unwrap();
    until(
        || {
            engine.pump();
            !engine.threads[&thread].busy()
        },
        "the turn never ended",
    );

    slow::crash_after(Some(0));
    engine.rewind(thread, PROMPT, false, false).unwrap();
    engine.pump();
    said.send(SessionEvent::TextDelta { text: "after the cut".into() }).unwrap();
    engine.pump();
    slow::crash_after(None);

    until_shown(&mut engine, thread, "rewound to before");
    until_shown(&mut engine, thread, "after the cut");
}

/// What a parked Thread's log says is known while the disk is still busy
/// with its park.
#[test]
fn a_parked_threads_delegates_are_known_while_its_park_is_saved() {
    let (mut engine, thread, _said) = talking(Store::open(scratch("delegates-parking")).unwrap());
    slow::delay(Duration::from_secs(3));
    engine.park(thread).unwrap();
    let asked = Instant::now();
    assert!(engine.delegates(thread).unwrap().is_empty());
    assert!(asked.elapsed() < Duration::from_secs(1), "{:?}", asked.elapsed());
    slow::delay(Duration::ZERO);
}

/// Windows may not delete a file that is open: what reads it is done first.
#[test]
fn a_thread_deleted_while_its_log_is_read_leaves_nothing() {
    let store = Store::open(scratch("deleted-reading")).unwrap();
    let (mut engine, thread, said) = talking(store.clone());
    said.send(SessionEvent::TextDelta { text: "to be read".into() }).unwrap();
    until_shown(&mut engine, thread, "to be read");
    let (reading, begun) = mpsc::channel();
    let read = Arc::new(AtomicBool::new(false));
    let done = read.clone();
    let _answer = engine.threads[&thread].desk.ask(move |pages| {
        pages.reopening().unwrap();
        reading.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        done.store(true, Ordering::SeqCst);
    });
    begun.recv_timeout(PATIENCE).unwrap();

    engine.saved(io::Error::other, |engine| engine.delete(thread).map_err(io::Error::other)).unwrap();
    assert!(!store.dir().join(thread.to_string()).exists());
    assert!(read.load(Ordering::SeqCst));
}

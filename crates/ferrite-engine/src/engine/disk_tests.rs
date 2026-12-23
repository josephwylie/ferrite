//! What a slow or refusing disk does to a Thread, as its Engine shows it.

use std::fs;
use std::sync::mpsc;

use super::*;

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
    fn respond_to_decision(&mut self, _: &str, _: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }
}

/// Starts Talkers, handing the test what each one says through.
struct Talkers(mpsc::Sender<mpsc::Sender<SessionEvent>>);

impl Spawner for Talkers {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let (said, events) = mpsc::channel();
        self.0.send(said).unwrap();
        Ok(Box::new(Talker(events)))
    }
}

/// How long a test waits for what must come.
const PATIENCE: Duration = Duration::from_secs(30);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-engine-disk-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// An Engine on `store` with one Thread open and its Session started, and
/// what that Session says through.
fn talking(store: Store) -> (Engine, ThreadId, mpsc::Sender<SessionEvent>) {
    let checkout = store.dir().to_path_buf();
    let (started, sessions) = mpsc::channel();
    let mut engine = Engine::try_new(store, Box::new(Talkers(started))).unwrap();
    let main = WorkspaceChoice::Main { checkout };
    let thread = engine.saved(io::Error::other, |engine| engine.open(Provider::Claude, main)).unwrap();
    (engine, thread, sessions.recv_timeout(PATIENCE).unwrap())
}

/// Pump until the Thread's transcript shows `words`.
fn until_shown(engine: &mut Engine, thread: ThreadId, words: &str) {
    let deadline = Instant::now() + PATIENCE;
    while !format!("{:?}", engine.threads[&thread].transcript().blocks()).contains(words) {
        assert!(Instant::now() < deadline, "{words:?} was never shown");
        engine.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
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

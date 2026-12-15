use std::sync::atomic::{AtomicI64, AtomicUsize};
use std::sync::mpsc;
use std::time::Instant;

use super::*;

/// What a stub server does when its start command runs.
#[derive(Clone, Copy)]
enum Starting {
    /// It answers at once.
    Comes,
    /// The command ends with 1, saying `no GPU`.
    Fails,
    /// The command runs on and the server never answers.
    Hangs,
}

struct Stub {
    hosting: Mutex<Hosting>,
    home: AtomicBool,
    up: AtomicBool,
    starting: Mutex<Starting>,
    starts: AtomicUsize,
    stops: AtomicUsize,
    /// A stop waits until this is told, when it is set.
    held_stop: Mutex<Option<mpsc::Receiver<()>>>,
}

struct StubStarted(Option<Ended>);

impl Started for StubStarted {
    fn ended(&mut self) -> Option<Ended> {
        self.0.clone()
    }
}

impl Host for Arc<Stub> {
    fn hosting(&self, name: &EndpointName) -> Result<Hosting, String> {
        if !self.home.load(Ordering::SeqCst) {
            return Err(format!("{name} is no self-hosted server pc is home to."));
        }
        Ok(self.hosting.lock().unwrap().clone())
    }

    fn reach(&self, _: &EndpointName) -> Result<(Address, Withheld), String> {
        Ok((Address::parse("http://127.0.0.1:9").unwrap(), Withheld::new("not-a-real-key")))
    }

    fn answers(&self, name: &EndpointName, address: &Address, _: &Withheld) -> Result<(), String> {
        if self.up.load(Ordering::SeqCst) {
            return Ok(());
        }
        Err(format!("{name} did not answer at {address}: refused."))
    }

    fn start(&self, _: &EndpointName, _: &Command) -> io::Result<Box<dyn Started>> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        let ended = match *self.starting.lock().unwrap() {
            Starting::Comes => {
                self.up.store(true, Ordering::SeqCst);
                None
            }
            Starting::Fails => Some(Ended {
                code: Some(1),
                last: "no GPU".into(),
            }),
            Starting::Hangs => None,
        };
        Ok(Box::new(StubStarted(ended)))
    }

    fn stop(&self, _: &Command) -> Result<(), String> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        if let Some(released) = self.held_stop.lock().unwrap().take() {
            let _ = released.recv();
        }
        self.up.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct World {
    stub: Arc<Stub>,
    clock: Arc<AtomicI64>,
    places: Places,
}

/// Places on `gpu`, hosted as `hosting` says, whose server answers when
/// `up`, on a clock the test steps.
fn world(hosting: Hosting, up: bool) -> World {
    let stub = Arc::new(Stub {
        hosting: Mutex::new(hosting),
        home: AtomicBool::new(true),
        up: AtomicBool::new(up),
        starting: Mutex::new(Starting::Comes),
        starts: AtomicUsize::new(0),
        stops: AtomicUsize::new(0),
        held_stop: Mutex::new(None),
    });
    let clock = Arc::new(AtomicI64::new(0));
    let read = Arc::clone(&clock);
    let places = Places::polling(
        Box::new(Arc::clone(&stub)),
        Arc::new(move || read.load(Ordering::SeqCst)),
        "pc".into(),
        Duration::from_millis(5),
    );
    World { stub, clock, places }
}

/// `slots`, a start command when `start`, and a stop command after
/// `idle_minutes`.
fn hosting(slots: Option<u32>, start: bool, idle_minutes: Option<u32>) -> Hosting {
    let stop = idle_minutes.map(|_| "qwen4 stop");
    Hosting::parse(slots, start.then_some("qwen4 start"), stop, idle_minutes).unwrap()
}

fn gpu() -> EndpointName {
    EndpointName::parse("gpu").unwrap()
}

fn holder(id: &str) -> HolderId {
    HolderId::new(id)
}

const MINUTE: i64 = 60_000;

impl World {
    fn take(&self) -> Result<Place, String> {
        self.places.take(&gpu(), &mut |_| {}, &AtomicBool::new(false))
    }

    /// A take on a thread of its own, each move of its wait sent, until
    /// `cancelled`.
    fn take_off(&self, cancelled: Arc<AtomicBool>) -> (std::thread::JoinHandle<Result<Place, String>>, mpsc::Receiver<Spot>) {
        let places = self.places.clone();
        let (told, moves) = mpsc::channel();
        let taking = std::thread::spawn(move || {
            places.take(&gpu(), &mut |spot| drop(told.send(spot.clone())), &cancelled)
        });
        (taking, moves)
    }

    fn ask(&self, id: &str) -> Spot {
        self.places.ask(&gpu(), &holder(id), Asker::Here)
    }

    fn step(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// While every slot is held, places are given in the order they were
/// asked for; a place is wanted while another waits.
#[test]
fn a_full_server_seats_its_line_oldest_first() {
    let world = world(hosting(Some(1), false, None), true);
    let first = world.take().unwrap();
    assert_eq!(world.ask("second"), Spot::Waiting { ahead: 0 });
    assert_eq!(world.ask("third"), Spot::Waiting { ahead: 1 });
    assert!(first.wanted());

    drop(first);
    until("the second is seated", || world.ask("second") == Spot::Held { wanted: true });
    assert_eq!(world.ask("third"), Spot::Waiting { ahead: 0 });
    world.places.give_back(&gpu(), &holder("second"));
    until("the third is seated", || world.ask("third") == Spot::Held { wanted: false });
}

/// A server that does not answer is woken by one run of its start
/// command for every place waiting on it, each told it wakes.
#[test]
fn one_start_wakes_the_server_for_all_who_wait() {
    let world = world(hosting(None, true, None), false);
    *world.stub.starting.lock().unwrap() = Starting::Hangs;
    let takes: Vec<_> = (0..3).map(|_| world.take_off(Arc::new(AtomicBool::new(false)))).collect();
    for (_, moves) in &takes {
        until("each is told the server wakes", || moves.try_iter().any(|spot| spot == Spot::Waking));
    }
    world.stub.up.store(true, Ordering::SeqCst);
    let places: Vec<_> = takes.into_iter().map(|(taking, _)| taking.join().unwrap()).collect();
    assert!(places.iter().all(Result::is_ok), "{:?}", places.iter().map(|place| place.as_ref().err()).collect::<Vec<_>>());
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 1);
}

/// Each way a place is refused, in words: no start command for a server
/// that does not answer; a start command that fails; a server that does
/// not answer in ten minutes, refusing those in line behind with it; and
/// a server this machine is not home to.
#[test]
fn a_place_is_refused_in_words() {
    let unpowered = world(hosting(None, false, None), false);
    assert_eq!(
        unpowered.take().err().unwrap(),
        "On pc, gpu did not answer at http://127.0.0.1:9: refused. Nothing ran."
    );

    let failing = world(hosting(None, true, None), false);
    *failing.stub.starting.lock().unwrap() = Starting::Fails;
    assert_eq!(
        failing.take().err().unwrap(),
        "gpu did not start on pc: `qwen4 start` ended with 1: no GPU. Nothing ran."
    );

    let hanging = world(hosting(Some(1), true, None), false);
    *hanging.stub.starting.lock().unwrap() = Starting::Hangs;
    let (first, _) = hanging.take_off(Arc::new(AtomicBool::new(false)));
    until("its start runs", || hanging.stub.starts.load(Ordering::SeqCst) == 1);
    let (second, moves) = hanging.take_off(Arc::new(AtomicBool::new(false)));
    until("the second waits in line", || moves.try_iter().any(|spot| spot == Spot::Waiting { ahead: 0 }));
    hanging.step(9 * MINUTE);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!first.is_finished(), "nine minutes is within its time");
    hanging.step(MINUTE);
    let late = "gpu did not answer on pc within 10 minutes of `qwen4 start`. Nothing ran.";
    assert_eq!(first.join().unwrap().err().unwrap(), late);
    assert_eq!(second.join().unwrap().err().unwrap(), late, "it waited on the same wake");
    assert_eq!(hanging.stub.starts.load(Ordering::SeqCst), 1);

    let elsewhere = world(hosting(None, false, None), true);
    elsewhere.stub.home.store(false, Ordering::SeqCst);
    assert_eq!(
        elsewhere.take().err().unwrap(),
        "gpu is no self-hosted server pc is home to. Nothing ran."
    );
}

/// A wait cancelled gives back its spot: the one behind it moves up.
#[test]
fn a_cancelled_wait_frees_its_spot() {
    let world = world(hosting(Some(1), false, None), true);
    let first = world.take().unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (waiting, moves) = world.take_off(Arc::clone(&cancelled));
    until("it waits", || moves.try_iter().any(|spot| spot == Spot::Waiting { ahead: 0 }));
    cancelled.store(true, Ordering::SeqCst);
    assert!(waiting.join().unwrap().err().unwrap().contains("cancelled"));
    assert_eq!(world.ask("third"), Spot::Waiting { ahead: 0 }, "no spot is left before it");
    drop(first);
    until("the third is seated", || matches!(world.ask("third"), Spot::Held { .. }));
}

/// A server is stopped once no place was taken on it for its idle
/// minutes after the last was given back, and not before; never one no
/// place was taken on.
#[test]
fn a_server_rests_after_its_idle_minutes_and_not_before() {
    let world = world(hosting(None, true, Some(15)), true);
    world.step(60 * MINUTE);
    world.places.rest();
    drop(world.take().unwrap());
    world.step(14 * MINUTE);
    world.places.rest();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(world.stub.stops.load(Ordering::SeqCst), 0, "fourteen minutes is not idle enough");
    world.step(MINUTE);
    world.places.rest();
    until("its stop runs", || world.stub.stops.load(Ordering::SeqCst) == 1);
    world.places.rest();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(world.stub.stops.load(Ordering::SeqCst), 1, "stopped once");
}

/// A place asked for while the stop command runs waits for it to end,
/// then wakes the server again.
#[test]
fn a_place_asked_for_while_the_server_stops_wakes_it_again() {
    let world = world(hosting(None, true, Some(15)), true);
    let (release, released) = mpsc::channel();
    *world.stub.held_stop.lock().unwrap() = Some(released);
    drop(world.take().unwrap());
    world.step(15 * MINUTE);
    world.places.rest();
    until("its stop runs", || world.stub.stops.load(Ordering::SeqCst) == 1);

    let (taking, moves) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("it waits for the stop", || moves.try_iter().any(|spot| spot == Spot::Waiting { ahead: 0 }));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 0, "nothing starts while it stops");
    release.send(()).unwrap();
    assert!(taking.join().unwrap().is_ok());
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 1, "woken again");
}

/// A holder on another computer that stops asking is let go, and the
/// place it held goes to the next in line.
#[test]
fn a_silent_holder_is_let_go() {
    let world = world(hosting(Some(1), false, None), true);
    until("the other computer's holder is seated", || {
        world.places.ask(&gpu(), &holder("there"), Asker::There { holding: false }) == Spot::Held { wanted: false }
    });
    let (taking, moves) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("the Session here waits", || moves.try_iter().any(|spot| spot == Spot::Waiting { ahead: 0 }));
    world.step(SILENT_MS - 1);
    world.places.rest();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!taking.is_finished(), "heard within two asks");
    world.step(1);
    world.places.rest();
    assert!(taking.join().unwrap().is_ok());
}

/// After this Server restarts, a holder on another computer that held a
/// place gets it back while one is free, and is otherwise told it lost
/// it. One that gave its place back gets none from an ask still under
/// way; a wait parked on its spot is answered once the spot moves.
#[test]
fn a_holder_from_before_a_restart_gets_its_place_back_only_if_free() {
    let world = world(hosting(Some(1), false, None), true);
    let there = |id: &str, holding: bool| world.places.ask(&gpu(), &holder(id), Asker::There { holding });
    until("the holder from before is seated again", || there("before", true) == Spot::Held { wanted: false });
    assert_eq!(there("also-before", true), Spot::Lost, "no slot is free for it");
    assert_eq!(there("new", false), Spot::Waiting { ahead: 0 });

    let places = world.places.clone();
    let parked = std::thread::spawn(move || {
        places.hold(&gpu(), &holder("new"), false, Some(&Spot::Waiting { ahead: 0 }), Duration::from_secs(5))
    });
    std::thread::sleep(Duration::from_millis(50));
    assert!(!parked.is_finished(), "parked while its spot stands");
    world.places.release(&gpu(), &holder("before"));
    assert!(matches!(parked.join().unwrap(), Spot::Waiting { ahead: 0 } | Spot::Held { .. }));
    assert_eq!(there("before", true), Spot::Lost, "given back, it takes none again");
    until("the next is seated", || there("new", false) == Spot::Held { wanted: false });
}

/// A real start command runs detached, its output kept where its last
/// line is read when it fails; a stop command that fails says how.
#[test]
fn a_start_command_that_fails_says_its_last_line() {
    let settings = crate::tests::scratch("places-commands");
    let held = Arc::new(Accounts::open(&settings, crate::accounts::Vault::Files, ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef")));
    let host = Hosted {
        held,
        logs: settings.join("endpoints"),
    };
    let failing = Command::parse("echo loading && echo no GPU here && exit 3").unwrap();
    let mut started = host.start(&gpu(), &failing).unwrap();
    let mut ended = None;
    until("the command ends", || {
        ended = started.ended();
        ended.is_some()
    });
    assert_eq!(
        ended.unwrap(),
        Ended {
            code: Some(3),
            last: "no GPU here".into()
        }
    );
    assert!(host.stop(&Command::parse("echo stuck && exit 2").unwrap()).unwrap_err().contains("stuck"));
    assert!(host.stop(&Command::parse("echo stopped").unwrap()).is_ok());
}

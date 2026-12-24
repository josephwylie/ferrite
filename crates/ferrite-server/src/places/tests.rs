use std::sync::atomic::{AtomicI64, AtomicUsize};
use std::sync::mpsc;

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
    /// When its Endpoint was last added or changed.
    changed: AtomicI64,
    up: AtomicBool,
    starting: Mutex<Starting>,
    starts: AtomicUsize,
    stops: AtomicUsize,
    unloads: AtomicUsize,
    /// A stop or an unload waits until this is told, when it is set.
    held_stop: Mutex<Option<mpsc::Receiver<()>>>,
    /// Reading how `gpu` is hosted waits until this is told, when it is set.
    held_hosting: Mutex<Option<mpsc::Receiver<()>>>,
    /// The next ask whether it answers fails as a bug would.
    panics: AtomicBool,
    /// How many times it was asked whether it answers.
    asks: AtomicUsize,
    /// The ask so numbered waits until told, when it is set.
    held_ask: Mutex<Option<(usize, mpsc::Receiver<()>)>>,
    /// How many times how it is hosted was read.
    hostings: AtomicUsize,
}

struct StubStarted(Option<Ended>);

impl Started for StubStarted {
    fn ended(&mut self) -> Option<Ended> {
        self.0.clone()
    }
}

impl Host for Arc<Stub> {
    fn hosting(&self, name: &EndpointName) -> Result<Hosting, String> {
        self.hostings.fetch_add(1, Ordering::SeqCst);
        if !self.home.load(Ordering::SeqCst) {
            return Err(format!("{name} is no self-hosted server pc is home to."));
        }
        let held = self.held_hosting.lock().unwrap().take();
        if let Some(released) = held {
            let _ = released.recv();
        }
        Ok(self.hosting.lock().unwrap().clone())
    }

    fn changed(&self, _: &EndpointName) -> Option<i64> {
        self.home.load(Ordering::SeqCst).then(|| self.changed.load(Ordering::SeqCst))
    }

    fn reach(&self, _: &EndpointName) -> Result<(Address, Withheld), String> {
        Ok((Address::parse("http://127.0.0.1:9").unwrap(), Withheld::new("not-a-real-key")))
    }

    fn answers(&self, name: &EndpointName, address: &Address, _: &Withheld) -> Result<(), String> {
        assert!(!self.panics.swap(false, Ordering::SeqCst), "a bug in asking whether it answers");
        let asked = self.asks.fetch_add(1, Ordering::SeqCst) + 1;
        let held = self.held_ask.lock().unwrap().take_if(|(at, _)| *at == asked);
        if let Some((_, released)) = held {
            let _ = released.recv();
        }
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

    fn unload(&self, _: &EndpointName) -> Result<(), String> {
        self.unloads.fetch_add(1, Ordering::SeqCst);
        if let Some(released) = self.held_stop.lock().unwrap().take() {
            let _ = released.recv();
        }
        Ok(())
    }

    fn trim(&self, _: &dyn Fn(&EndpointName) -> bool) {}
}

struct World {
    stub: Arc<Stub>,
    /// How far the test stepped the clock, in milliseconds.
    clock: Arc<AtomicU64>,
    places: Places,
}

/// Places on `gpu`, hosted as `hosting` says, whose server answers when
/// `up`, on a clock the test steps.
fn world(hosting: Hosting, up: bool) -> World {
    let stub = Arc::new(Stub {
        hosting: Mutex::new(hosting),
        home: AtomicBool::new(true),
        changed: AtomicI64::new(1),
        up: AtomicBool::new(up),
        starting: Mutex::new(Starting::Comes),
        starts: AtomicUsize::new(0),
        stops: AtomicUsize::new(0),
        unloads: AtomicUsize::new(0),
        held_stop: Mutex::new(None),
        held_hosting: Mutex::new(None),
        panics: AtomicBool::new(false),
        asks: AtomicUsize::new(0),
        held_ask: Mutex::new(None),
        hostings: AtomicUsize::new(0),
    });
    let clock = Arc::new(AtomicU64::new(0));
    let read = Arc::clone(&clock);
    let origin = Instant::now();
    let places = Places::polling(
        Box::new(Arc::clone(&stub)),
        Arc::new(move || origin + Duration::from_millis(read.load(Ordering::SeqCst))),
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

const MINUTE: Duration = Duration::from_secs(60);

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

    /// Where the Session here numbered `id` stands.
    fn ask(&self, id: u64) -> Spot {
        self.places.ask(&gpu(), &HolderId::Here(1000 + id), false)
    }

    /// Where the holder `id` on another computer stands, `holding` once
    /// told it holds a place.
    fn there(&self, id: &str, holding: bool) -> Spot {
        self.places.ask(&gpu(), &HolderId::There(id.into()), holding)
    }

    fn step(&self, by: Duration) {
        self.clock.fetch_add(by.as_millis() as u64, Ordering::SeqCst);
    }

    fn line<T>(&self, read: impl FnOnce(&Line) -> T) -> T {
        read(self.places.lines().get(&gpu()).expect("asked"))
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
    assert_eq!(world.ask(2), Spot::Waiting { ahead: 0 });
    assert_eq!(world.ask(3), Spot::Waiting { ahead: 1 });
    assert!(first.wanted());

    drop(first);
    until("the second is seated", || world.ask(2) == Spot::Held { wanted: true });
    assert_eq!(world.ask(3), Spot::Waiting { ahead: 0 });
    world.places.give_back(&gpu(), &HolderId::Here(1002), GivenBack::Ended);
    until("the third is seated", || world.ask(3) == Spot::Held { wanted: false });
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
    assert_eq!(world.ask(3), Spot::Waiting { ahead: 0 }, "no spot is left before it");
    drop(first);
    until("the third is seated", || matches!(world.ask(3), Spot::Held { .. }));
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

/// A server Ferrite unloads is rested once its idle minutes pass, and not
/// again while nobody uses it, however long; a use and its idle minutes
/// rest it again. Nothing ever starts it: one that does not answer is
/// refused in words.
#[test]
fn a_server_ferrite_unloads_is_rested_once_for_each_use_and_never_started() {
    let world = world(Hosting::unloading(None, Some(15)).unwrap(), true);
    let unloads = || world.stub.unloads.load(Ordering::SeqCst);
    drop(world.take().unwrap());
    world.step(14 * MINUTE);
    world.places.rest();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 0, "fourteen minutes is not idle enough");
    world.step(MINUTE);
    world.places.rest();
    until("it unloads", || unloads() == 1);
    for _ in 0..3 {
        world.step(60 * MINUTE);
        world.places.rest();
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 1, "unloaded once while nobody uses it");

    drop(world.take().unwrap());
    world.step(15 * MINUTE);
    world.places.rest();
    until("a use rests it again", || unloads() == 2);
    assert_eq!(world.stub.stops.load(Ordering::SeqCst), 0, "no stop command runs");

    world.stub.up.store(false, Ordering::SeqCst);
    assert_eq!(world.take().err().unwrap(), "On pc, gpu did not answer at http://127.0.0.1:9: refused. Nothing ran.");
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 0, "nothing starts it");
}

/// Where a server stands toward its rest, as windows are told it: nothing
/// before it is used; in use while a place is held; once the last is given
/// back, the moment its rest is due, which stands as time passes and while
/// the rest runs; rested once it ran. A server nothing rests tells none,
/// held or not.
#[test]
fn a_server_tells_when_it_is_rested() {
    for hosting in [Hosting::unloading(None, Some(10)).unwrap(), hosting(None, true, Some(10))] {
        let world = world(hosting, true);
        let told = || world.places.standing().get(&gpu()).copied();
        assert_eq!(told(), None, "nothing known before a use");
        let place = world.take().unwrap();
        assert_eq!(told(), Some(Standing::InUse));
        let due = world.places.now() + 10 * MINUTE;
        drop(place);
        assert_eq!(told(), Some(Standing::Due(due)));
        world.step(4 * MINUTE);
        world.places.rest();
        assert_eq!(told(), Some(Standing::Due(due)), "the moment, not a countdown");

        let (release, released) = mpsc::channel();
        *world.stub.held_stop.lock().unwrap() = Some(released);
        world.step(6 * MINUTE);
        world.places.rest();
        assert_eq!(told(), Some(Standing::Due(due)), "while it is rested");
        release.send(()).ok();
        until("it is rested", || told() == Some(Standing::Rested));
    }

    let unrested = world(hosting(None, true, None), true);
    let place = unrested.take().unwrap();
    assert_eq!(unrested.places.standing().get(&gpu()), None, "held, and nothing rests it");
    drop(place);
    assert_eq!(unrested.places.standing().get(&gpu()), None, "nothing rests it");
}

/// A rest is told of the server as its Endpoint stood when it was rested:
/// once nothing rests it, or it is changed, or removed and added again, it
/// is no longer told rested.
#[test]
fn a_rest_is_no_longer_told_once_its_endpoint_changes() {
    for change in ["no rest", "changed", "added again"] {
        let world = world(Hosting::unloading(None, Some(10)).unwrap(), true);
        let told = || world.places.standing().get(&gpu()).copied();
        drop(world.take().unwrap());
        world.step(10 * MINUTE);
        world.places.rest();
        until("it is rested", || told() == Some(Standing::Rested));
        match change {
            "no rest" => *world.stub.hosting.lock().unwrap() = Hosting::default(),
            "changed" => world.stub.changed.store(2, Ordering::SeqCst),
            _ => {
                world.stub.home.store(false, Ordering::SeqCst);
                assert_eq!(told(), None, "removed");
                world.stub.home.store(true, Ordering::SeqCst);
                world.stub.changed.store(2, Ordering::SeqCst);
            }
        }
        assert_eq!(told(), None, "{change}");
    }
}

/// A rest due is told as its moment on the wall clock, before or after now.
#[test]
fn a_rest_is_told_as_its_moment_on_the_wall_clock() {
    use ferrite_core::endpoint::Resting;
    let now = Instant::now();
    assert_eq!(Standing::Due(now + 6 * MINUTE).told(now, 1_000_000), Resting::Due { at_ms: 1_360_000 });
    assert_eq!(Standing::Due(now).told(now + MINUTE, 1_000_000), Resting::Due { at_ms: 940_000 });
    assert_eq!(Standing::Rested.told(now, 1_000_000), Resting::Rested);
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

/// A park that gives back the last place rests its server at once, by an
/// unload or by its stop command, and is told due now while it runs, then
/// rested; it is not rested again while nobody uses it. A server nothing
/// rests is rested by no park.
#[test]
fn a_park_of_the_last_place_rests_the_server_at_once() {
    for hosting in [Hosting::unloading(None, Some(10)).unwrap(), hosting(None, true, Some(10))] {
        let world = world(hosting, true);
        let rests = || world.stub.unloads.load(Ordering::SeqCst) + world.stub.stops.load(Ordering::SeqCst);
        let told = || world.places.standing().get(&gpu()).copied();
        let place = world.take().unwrap();
        let (release, released) = mpsc::channel();
        *world.stub.held_stop.lock().unwrap() = Some(released);
        place.give_back(GivenBack::Parked);
        until("it is rested at once", || rests() == 1);
        assert_eq!(told(), Some(Standing::Due(world.places.now())), "due now while it is rested");
        release.send(()).unwrap();
        until("it is rested", || told() == Some(Standing::Rested));
        world.step(60 * MINUTE);
        world.places.rest();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(rests(), 1, "rested once while nobody uses it");
    }

    let unrested = world(hosting(None, true, None), true);
    unrested.take().unwrap().give_back(GivenBack::Parked);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unrested.stub.stops.load(Ordering::SeqCst) + unrested.stub.unloads.load(Ordering::SeqCst), 0);
}

/// A park while another holds a place on the server, or waits for one,
/// rests nothing: the one waiting is seated. A place given back any other
/// way, the last one too, waits its idle minutes.
#[test]
fn a_park_while_the_server_is_used_rests_nothing() {
    let world = world(Hosting::unloading(Some(1), Some(10)).unwrap(), true);
    let unloads = || world.stub.unloads.load(Ordering::SeqCst);
    let first = world.take().unwrap();
    let (waiting, _) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("the second waits", || first.wanted());
    first.give_back(GivenBack::Parked);
    let second = waiting.join().unwrap().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 0, "parked while another waits");

    *world.stub.hosting.lock().unwrap() = Hosting::unloading(Some(2), Some(10)).unwrap();
    let third = world.take().unwrap();
    second.give_back(GivenBack::Parked);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 0, "parked while another holds a place");

    drop(third);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 0, "the last place, given back as a Session settles");
    world.step(10 * MINUTE);
    world.places.rest();
    until("rested after its idle minutes", || unloads() == 1);
}

/// A park that leaves the server unused while a wake for a wait since
/// given up still runs rests it once that wake settles, not after its
/// idle minutes.
#[test]
fn a_park_during_a_wake_rests_the_server_once_the_wake_settles() {
    let world = world(Hosting::unloading(Some(2), Some(10)).unwrap(), true);
    let unloads = || world.stub.unloads.load(Ordering::SeqCst);
    let first = world.take().unwrap();
    let (release, released) = mpsc::channel();
    // The first take asked once; the second's wake asks a second time.
    *world.stub.held_ask.lock().unwrap() = Some((2, released));
    let cancelled = Arc::new(AtomicBool::new(false));
    let (second, _) = world.take_off(Arc::clone(&cancelled));
    until("the second's wake asks", || world.stub.asks.load(Ordering::SeqCst) == 2);
    cancelled.store(true, Ordering::SeqCst);
    assert!(second.join().unwrap().err().unwrap().contains("cancelled"));

    first.give_back(GivenBack::Parked);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 0, "nothing rests it while its wake runs");
    release.send(()).unwrap();
    until("rested once the wake settles", || unloads() == 1);
}

/// A park by a holder on another computer whose place was let go already,
/// silent too long, rests nothing: the server another used since waits its
/// idle minutes.
#[test]
fn a_park_by_a_holder_let_go_already_rests_nothing() {
    let world = world(Hosting::unloading(Some(1), Some(10)).unwrap(), true);
    let unloads = || world.stub.unloads.load(Ordering::SeqCst);
    until("the other computer's holder is seated", || world.there("there", false) == Spot::Held { wanted: false });
    world.step(SILENT);
    world.places.rest();
    drop(world.take().unwrap());

    world.places.release(&gpu(), "there".into(), GivenBack::Parked);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(unloads(), 0, "it held no place when parked");
    world.step(10 * MINUTE);
    world.places.rest();
    until("rested after its idle minutes", || unloads() == 1);
}

/// A holder on another computer that stops asking is let go, and the
/// place it held goes to the next in line.
#[test]
fn a_silent_holder_is_let_go() {
    let world = world(hosting(Some(1), false, None), true);
    until("the other computer's holder is seated", || world.there("there", false) == Spot::Held { wanted: false });
    let (taking, moves) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("the Session here waits", || moves.try_iter().any(|spot| spot == Spot::Waiting { ahead: 0 }));
    world.step(SILENT - Duration::from_millis(1));
    world.places.rest();
    std::thread::sleep(Duration::from_millis(50));
    assert!(!taking.is_finished(), "heard within two asks");
    world.step(Duration::from_millis(1));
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
    let there = |id: &str, holding: bool| world.there(id, holding);
    until("the holder from before is seated again", || there("before", true) == Spot::Held { wanted: false });
    assert_eq!(there("also-before", true), Spot::Lost, "no slot is free for it");
    assert_eq!(there("new", false), Spot::Waiting { ahead: 0 });

    let places = world.places.clone();
    let parked = std::thread::spawn(move || {
        places.hold(&gpu(), "new".into(), false, Some(&Spot::Waiting { ahead: 0 }), Duration::from_secs(5))
    });
    std::thread::sleep(Duration::from_millis(50));
    assert!(!parked.is_finished(), "parked while its spot stands");
    world.places.release(&gpu(), "before".into(), GivenBack::Ended);
    assert!(matches!(parked.join().unwrap(), Spot::Waiting { ahead: 0 } | Spot::Held { .. }));
    assert_eq!(there("before", true), Spot::Lost, "given back, it takes none again");
    until("the next is seated", || there("new", false) == Spot::Held { wanted: false });
}

/// A real start command runs detached, its output kept where its last
/// line is read when it fails; a stop command that fails says how.
#[test]
fn a_start_command_that_fails_says_its_last_line() {
    let settings = crate::tests::scratch("places-commands");
    let held = Arc::new(Accounts::open(ferrite_engine::store::Store::open(settings.join("threads")).unwrap().documents(), &settings, crate::accounts::Vault::Files, ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef")));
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

/// A server a Session runs on is never started beside it: a place taken
/// while it does not answer, busy, is asked again and then refused, and
/// those in line behind are refused as they are seated, none by a start.
#[test]
fn a_server_a_session_runs_on_is_never_started() {
    let world = world(hosting(Some(2), true, None), true);
    let first = world.take().unwrap();
    world.stub.up.store(false, Ordering::SeqCst);
    let takes: Vec<_> = (0..3).map(|_| world.take_off(Arc::new(AtomicBool::new(false))).0).collect();
    for taking in takes {
        let refused = taking.join().unwrap().err().unwrap();
        assert_eq!(refused, "On pc, gpu did not answer at http://127.0.0.1:9: refused. Nothing ran.");
    }
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 0, "never started while a Session runs on it");
    assert!(!first.wanted(), "nobody waits");
}

/// A start command still running when its wake ran out of time is never
/// run again beside itself: the next wake asks the server it starts.
#[test]
fn a_start_still_running_is_never_run_again() {
    let world = world(hosting(None, true, None), false);
    *world.stub.starting.lock().unwrap() = Starting::Hangs;
    let (first, _) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("its start runs", || world.stub.starts.load(Ordering::SeqCst) == 1);
    world.step(WAKE);
    assert!(first.join().unwrap().err().unwrap().contains("did not answer on pc within 10 minutes"));

    let (second, moves) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("the next waits on the same start", || moves.try_iter().any(|spot| spot == Spot::Waking));
    world.stub.up.store(true, Ordering::SeqCst);
    assert!(second.join().unwrap().is_ok());
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 1, "started once");
}

/// A server whose start failed never came up, and is never stopped.
#[test]
fn a_server_that_never_came_up_is_never_stopped() {
    let world = world(hosting(None, true, Some(15)), false);
    *world.stub.starting.lock().unwrap() = Starting::Fails;
    assert!(world.take().is_err());
    world.step(60 * MINUTE);
    world.places.rest();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(world.stub.stops.load(Ordering::SeqCst), 0);
}

/// A refusal its holder on another computer never came back for is let
/// go once it would have been: no line keeps it for good.
#[test]
fn an_unread_refusal_is_let_go() {
    let world = world(hosting(None, false, None), false);
    world.there("gone", false);
    until("it is refused", || world.line(|line| !line.refused.is_empty()));
    world.step(SILENT);
    world.places.rest();
    assert!(world.line(|line| line.refused.is_empty()));
}

/// A wake that fails on its way refuses the places it woke for, and the
/// next place wakes the server anew: none waits on it for good.
#[test]
fn a_wake_that_fails_on_its_way_holds_nothing_up() {
    let world = world(hosting(None, true, None), true);
    world.stub.panics.store(true, Ordering::SeqCst);
    let refused = world.take().err().unwrap();
    assert!(refused.contains("could not be woken on pc"), "{refused}");
    assert!(world.take().is_ok(), "the next is woken anew");
}

/// How a server is hosted is read with no line held: an answer that keeps
/// the accounts waiting never stops a Session asking after its place.
#[test]
fn a_slow_hosting_read_holds_no_line() {
    let world = world(hosting(None, true, Some(15)), true);
    let place = world.take().unwrap();
    drop(place);
    let (release, released) = mpsc::channel();
    *world.stub.held_hosting.lock().unwrap() = Some(released);
    let places = world.places.clone();
    let resting = std::thread::spawn(move || places.rest());
    until("the rest reads how it is hosted", || world.stub.held_hosting.lock().unwrap().is_none());
    let places = world.places.clone();
    let asking = std::thread::spawn(move || places.wanted(&gpu(), &HolderId::Here(1)));
    until("a place is asked after meanwhile", || asking.is_finished());
    release.send(()).unwrap();
    resting.join().unwrap();
}

/// A start command's output is kept while its wake may read it, and let
/// go past its tail once the server answers, though the server writes on:
/// what it writes then starts the file afresh.
#[test]
fn start_output_is_let_go_once_its_server_answers() {
    use std::io::Write;
    let settings = crate::tests::scratch("places-trim");
    let held = Arc::new(Accounts::open(ferrite_engine::store::Store::open(settings.join("threads")).unwrap().documents(), &settings, crate::accounts::Vault::Files, ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef")));
    let host = Hosted {
        held,
        logs: settings.join("endpoints"),
    };
    let path = host.log(&gpu());
    // As a server started by its command writes on through what it was given.
    let mut writing = host.output(&gpu()).unwrap();
    writing.write_all(&vec![b'x'; TAIL as usize + 1]).unwrap();
    let small = host.log(&EndpointName::parse("small").unwrap());
    std::fs::write(&small, "no GPU").unwrap();

    host.trim(&|name| *name == gpu());
    assert_eq!(std::fs::metadata(&path).unwrap().len(), TAIL + 1, "a wake may still read it");
    host.trim(&|_| false);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    writing.write_all(b"next\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "next\n", "written on from its start");
    assert_eq!(std::fs::read_to_string(&small).unwrap(), "no GPU", "a tail is kept");
}

/// A stop command runs where a start command does: in the home directory.
#[test]
fn a_stop_command_runs_in_the_home_directory() {
    let settings = crate::tests::scratch("places-stop-home");
    let held = Arc::new(Accounts::open(ferrite_engine::store::Store::open(settings.join("threads")).unwrap().documents(), &settings, crate::accounts::Vault::Files, ferrite_core::server::ServerId::new("0123456789abcdef0123456789abcdef")));
    let host = Hosted {
        held,
        logs: settings.join("endpoints"),
    };
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap();
    let said = if cfg!(windows) { "cd && exit 2" } else { "pwd && exit 2" };
    let refused = host.stop(&Command::parse(said).unwrap()).unwrap_err();
    assert!(refused.ends_with(home.trim_end_matches(['/', '\\'])), "{refused}");
}

/// The Server the fake home below answers as.
const HOME: &str = "0123456789abcdef0123456789abcdef";

/// The holders a Server names, reaching through `api` the home's API of
/// `home_api`, their waits on the system clock.
fn home(name: &str, places: Arc<Mutex<Places>>, asks: Arc<AtomicUsize>, built: Built) -> Holders {
    let (dir, api) = home_api(name, places, asks, built);
    let dial = move |_: &ferrite_core::machine::Machine| crate::tests::fake_ssh(api.clone(), Arc::default());
    holders(dir, Box::new(dial), Box::new(Instant::now))
}

/// The holders a Server names, reaching the home saved beside `dir`
/// through `dial`, their waits timed by `clock`.
fn holders(dir: std::path::PathBuf, dial: crate::peers::DialMachine, clock: Box<dyn Fn() -> Instant + Send + Sync>) -> Holders {
    std::fs::write(dir.join("settings.json"), r#"{"machines":[{"name":"pc","target":"me@pc"}]}"#).unwrap();
    let peers = Arc::new(crate::peers::Peers::with(dir, dial, clock));
    Holders::new(peers, &ferrite_core::server::ServerId::new("fedcba9876543210fedcba9876543210"))
}

/// Which Server a fake home answers as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Built {
    /// From before places: it knows neither method.
    BeforePlaces,
    /// From before a place given back said why: it reads no reason.
    BeforeReasons,
    Now,
}

/// A home's API, answering `endpoint.hold` and `endpoint.release` from
/// whatever `places` holds now, as its Server does when `built` so, but
/// waiting at most 200 ms on a spot that stands; each hold asked is
/// counted in `asks`. Its scratch directory, and where the API listens.
fn home_api(name: &str, places: Arc<Mutex<Places>>, asks: Arc<AtomicUsize>, built: Built) -> (std::path::PathBuf, std::path::PathBuf) {
    use ferrite_core::link;
    use ferrite_engine::api::schema::{EndpointHoldParams, EndpointReleaseParams};
    let dir = crate::tests::scratch(name);
    let api = dir.join("api.sock");
    let listener = link::listen(&api).unwrap();
    std::thread::spawn(move || {
        while let Ok(stream) = listener.accept() {
            let (places, asks) = (Arc::clone(&places), Arc::clone(&asks));
            std::thread::spawn(move || {
                let mut answering = link::TryClone::try_clone(&stream).unwrap();
                let mut asked = link::Lines::new(stream);
                while let Ok(Some(request)) = asked.next_message::<serde_json::Value>() {
                    let id = request["id"].clone();
                    let params = request["params"].clone();
                    let places = places.lock().unwrap().clone();
                    let result = match request["method"].as_str() {
                        Some("identity.get") => Ok(serde_json::json!({ "server_id": HOME, "endpoints": true })),
                        Some("endpoint.hold") if built != Built::BeforePlaces => {
                            asks.fetch_add(1, Ordering::SeqCst);
                            let params: EndpointHoldParams = serde_json::from_value(params).unwrap();
                            let seen = params.seen.map(remote::spot);
                            match places.hold(&gpu(), params.holder, params.holding, seen.as_ref(), Duration::from_millis(200)) {
                                Spot::Refused(why) => Err(("failed", why)),
                                spot => Ok(serde_json::json!({ "spot": remote::wire(&spot) })),
                            }
                        }
                        Some("endpoint.release") if built != Built::BeforePlaces => {
                            let params: EndpointReleaseParams = serde_json::from_value(params).unwrap();
                            let why = if built == Built::Now { params.why } else { GivenBack::Ended };
                            places.release(&gpu(), params.holder, why);
                            Ok(serde_json::json!({ "ok": true }))
                        }
                        _ => Err(("unknown_method", "no such method".to_owned())),
                    };
                    let answer = match result {
                        Ok(result) => serde_json::json!({ "id": id, "result": result }),
                        Err((code, message)) => serde_json::json!({ "id": id, "error": { "code": code, "message": message } }),
                    };
                    if link::send(&mut answering, &answer).is_err() {
                        break;
                    }
                }
            });
        }
    });
    (dir, api)
}

fn home_id() -> ferrite_core::server::ServerId {
    ferrite_core::server::ServerId::new(HOME)
}

/// A home from before places refuses in words that say what to do.
#[test]
fn a_home_from_before_places_says_to_update_it() {
    let world = world(hosting(None, false, None), true);
    let holders = home("places-older-home", Arc::new(Mutex::new(world.places.clone())), Arc::default(), Built::BeforePlaces);
    let refused = holders.take(&home_id(), &gpu(), &mut |_| {}, &AtomicBool::new(false)).err().unwrap();
    assert_eq!(refused, "Update Ferrite on pc to run gpu from here. Nothing ran.");
}

/// A place kept from another computer is asked after only as its spot
/// moves: once its home restarted and wakes the server anew, the keeper
/// waits on the wake rather than asking at once again and again. Once the
/// home gave its place to another, the place is wanted, so its Session
/// gives it up at rest.
#[test]
fn a_kept_place_waits_on_its_home_across_a_restart() {
    let before = world(hosting(Some(1), true, None), true);
    let places = Arc::new(Mutex::new(before.places.clone()));
    let asks = Arc::new(AtomicUsize::new(0));
    let holders = home("places-keeper", Arc::clone(&places), Arc::clone(&asks), Built::Now);
    let held = holders.take(&home_id(), &gpu(), &mut |_| {}, &AtomicBool::new(false)).unwrap();
    assert!(!held.wanted());

    let restarted = world(hosting(Some(1), true, None), false);
    *restarted.stub.starting.lock().unwrap() = Starting::Hangs;
    *places.lock().unwrap() = restarted.places.clone();
    until("the restarted home wakes its server for the keeper", || restarted.stub.starts.load(Ordering::SeqCst) == 1);
    let counted = asks.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(1));
    let asked = asks.load(Ordering::SeqCst) - counted;
    assert!(asked <= 10, "asked {asked} times in a second while its spot stood");
    assert!(!held.wanted(), "still held at the home");

    let taken = world(hosting(Some(1), false, None), true);
    let other = taken.take().unwrap();
    *places.lock().unwrap() = taken.places.clone();
    until("the place given to another is wanted", || held.wanted());
    drop(other);
}

/// A park on another computer reaches the home with its reason: the home
/// rests the server it leaves unused at once. A place given back any other
/// way, or parked through a home from before reasons, waits its idle
/// minutes.
#[test]
fn a_park_from_another_computer_rests_its_server_at_once() {
    for (built, given) in [
        (Built::Now, GivenBack::Parked),
        (Built::Now, GivenBack::Ended),
        (Built::BeforeReasons, GivenBack::Parked),
    ] {
        let world = world(Hosting::unloading(None, Some(10)).unwrap(), true);
        let unloads = || world.stub.unloads.load(Ordering::SeqCst);
        let name = format!("places-park-{}-{given:?}", built == Built::Now);
        let holders = home(&name, Arc::new(Mutex::new(world.places.clone())), Arc::default(), built);
        let held = holders.take(&home_id(), &gpu(), &mut |_| {}, &AtomicBool::new(false)).unwrap();
        held.give_back(given);
        if (built, given) == (Built::Now, GivenBack::Parked) {
            until("rested at once", || unloads() == 1);
            continue;
        }
        until("given back", || world.line(Line::idle));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(unloads(), 0, "built now: {}, {given:?}", built == Built::Now);
        world.step(10 * MINUTE);
        world.places.rest();
        until("rested after its idle minutes", || unloads() == 1);
    }
}

/// A server refused as busy is still up, though the Session that kept it
/// busy ended as it was asked: once idle its minutes, it is stopped.
#[test]
fn a_server_refused_as_busy_is_still_stopped_when_idle() {
    let world = world(hosting(Some(2), true, Some(15)), true);
    let first = world.take().unwrap();
    world.stub.up.store(false, Ordering::SeqCst);
    let (release, released) = mpsc::channel();
    // The first take asked once; the second's third ask is the fourth.
    *world.stub.held_ask.lock().unwrap() = Some((4, released));
    let (second, _) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("the second asks a third time", || world.stub.asks.load(Ordering::SeqCst) == 4);
    drop(first);
    release.send(()).unwrap();
    let refused = second.join().unwrap().err().unwrap();
    assert_eq!(refused, "On pc, gpu did not answer at http://127.0.0.1:9: refused. Nothing ran.");
    assert_eq!(world.stub.starts.load(Ordering::SeqCst), 0, "never started beside a Session");

    world.step(15 * MINUTE);
    world.places.rest();
    until("its stop runs", || world.stub.stops.load(Ordering::SeqCst) == 1);
}

/// A server whose stop command an edit took away, or that was removed, is
/// no longer idled: the pump stops reading how it is hosted.
#[test]
fn a_server_no_longer_stopped_is_not_idled() {
    for removed in [false, true] {
        let world = world(hosting(None, true, Some(15)), true);
        drop(world.take().unwrap());
        match removed {
            true => world.stub.home.store(false, Ordering::SeqCst),
            false => *world.stub.hosting.lock().unwrap() = hosting(None, true, None),
        }
        world.places.rest();
        let read = world.stub.hostings.load(Ordering::SeqCst);
        world.step(15 * MINUTE);
        world.places.rest();
        assert_eq!(world.stub.hostings.load(Ordering::SeqCst), read, "removed: {removed}");
        assert_eq!(world.stub.stops.load(Ordering::SeqCst), 0, "removed: {removed}");
    }
}

/// A hanging start command an edit corrected is not waited on again: the
/// next wake runs the command it has now.
#[test]
fn a_corrected_start_command_runs_in_place_of_the_hanging_one() {
    let world = world(hosting(None, true, None), false);
    *world.stub.starting.lock().unwrap() = Starting::Hangs;
    let (first, _) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("its start runs", || world.stub.starts.load(Ordering::SeqCst) == 1);
    world.step(WAKE);
    assert!(first.join().unwrap().err().unwrap().contains("within 10 minutes of `qwen4 start`"));

    *world.stub.hosting.lock().unwrap() = Hosting::parse(None, Some("qwen4 start --gpu 0"), None, None).unwrap();
    *world.stub.starting.lock().unwrap() = Starting::Comes;
    let (second, _) = world.take_off(Arc::new(AtomicBool::new(false)));
    until("the corrected command runs", || world.stub.starts.load(Ordering::SeqCst) == 2);
    assert!(second.join().unwrap().is_ok());
}

/// How the link to a home goes, as the test sets it.
#[derive(Clone)]
enum Way {
    Open,
    /// Reached, and silent: an ask on it is never answered.
    Silent,
    Failing(ferrite_core::machine::Failure),
}

/// A home whose link goes as `way` says, on a clock the test steps.
struct Switched {
    holders: Holders,
    way: Arc<Mutex<Way>>,
    /// Each link opened since it stopped going `Open`.
    dials: Arc<AtomicUsize>,
    /// What keeps each silent link silent.
    silent: Arc<Mutex<Vec<std::io::PipeWriter>>>,
    clock: Arc<AtomicU64>,
}

impl Switched {
    fn new(name: &str, places: &Places) -> Self {
        let (dir, api) = home_api(name, Arc::new(Mutex::new(places.clone())), Arc::default(), Built::Now);
        let (way, dials, silent) = (Arc::new(Mutex::new(Way::Open)), Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (going, dialled, kept) = (Arc::clone(&way), Arc::clone(&dials), Arc::clone(&silent));
        let dial = move |_: &ferrite_core::machine::Machine| -> ferrite_core::machine::Dial {
            let way = going.lock().unwrap().clone();
            if !matches!(way, Way::Open) {
                dialled.fetch_add(1, Ordering::SeqCst);
            }
            match way {
                Way::Open => crate::tests::fake_ssh(api.clone(), Arc::default()),
                Way::Silent => {
                    let kept = Arc::clone(&kept);
                    Box::new(move || {
                        let (from, writer) = std::io::pipe()?;
                        kept.lock().unwrap().push(writer);
                        Ok(ferrite_core::machine::Tunnel {
                            from: Box::new(from),
                            to: Box::new(io::sink()),
                            ended: Box::new(|| None),
                        })
                    })
                }
                Way::Failing(failure) => Box::new(move || Err(io::Error::other(failure.clone()))),
            }
        };
        let clock = Arc::new(AtomicU64::new(0));
        let (read, origin) = (Arc::clone(&clock), Instant::now());
        let holders = holders(dir, Box::new(dial), Box::new(move || origin + Duration::from_millis(read.load(Ordering::SeqCst))));
        Self { holders, way, dials, silent, clock }
    }

    fn go(&self, way: Way) {
        *self.way.lock().unwrap() = way;
    }

    fn step(&self, by: Duration) {
        self.clock.fetch_add(by.as_millis() as u64, Ordering::SeqCst);
    }
}

/// A kept place whose home goes unheard is lost once the home has let it
/// go: an ask unanswered past its deadline, or a home not reached, counts
/// as unheard until then. One whose link never answers again, an expired
/// pairing, is lost at once.
#[test]
fn a_kept_place_is_lost_once_its_home_lets_it_go() {
    let world = world(hosting(None, false, None), true);
    let take = |home: &Switched| home.holders.take(&home_id(), &gpu(), &mut |_| {}, &AtomicBool::new(false)).unwrap();

    let late = Switched::new("places-keeper-late", &world.places);
    let held = take(&late);
    late.go(Way::Silent);
    until("an ask goes out on the silent link", || late.silent.lock().unwrap().len() == 1);
    late.step(remote::ANSWER);
    until("unanswered, it is asked again", || late.silent.lock().unwrap().len() == 2);
    assert!(!held.wanted(), "unheard for less than the home keeps it");
    late.step(remote::ANSWER);
    until("unheard as long as the home keeps it, it is lost", || held.wanted());

    let unreached = Switched::new("places-keeper-unreached", &world.places);
    let held = take(&unreached);
    unreached.go(Way::Failing(ferrite_core::machine::Failure::Unreachable("no route to host".into())));
    until("the home is not reached", || unreached.dials.load(Ordering::SeqCst) >= 1);
    assert!(!held.wanted(), "it may be reached yet");
    unreached.step(SILENT);
    until("unheard as long as the home keeps it, it is lost", || held.wanted());

    let expired = Switched::new("places-keeper-expired", &world.places);
    let held = take(&expired);
    expired.go(Way::Failing(ferrite_core::machine::Failure::Revoked));
    until("lost at once", || held.wanted());
}

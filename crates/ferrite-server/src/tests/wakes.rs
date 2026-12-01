//! What the pump does at rest, on a pace no test outlives, so only a wake
//! runs a pass: an agent's words are served as they land, and an idle
//! Server runs no pass at all.
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const NEVER: Pace = Pace {
    busy: Duration::from_secs(3600),
    idle: Duration::from_secs(3600),
};

/// A Server on [`NEVER`], its passes counted, and a window watching its
/// one open Thread.
fn asleep(name: &str) -> (Harness, Window, ThreadId, doorbell::Sender<SessionEvent>, Arc<AtomicUsize>) {
    let passes = Arc::<AtomicUsize>::default();
    let counted = passes.clone();
    let configure: Configure = Box::new(move |server| {
        server.pace = NEVER;
        server.passes = counted;
    });
    let harness = serve_configured(scratch(name), None, Tuning::default(), configure);
    let mut window = attach(&harness.address);
    let (thread, agent) = open(&mut window, &harness);
    window.watch(thread, None);
    (harness, window, thread, agent, passes)
}

/// The passes once none has run for a while: what the window was last
/// sent rings as it lands here, since the test's window shares the bell.
fn settled(passes: &AtomicUsize) -> usize {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let before = passes.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        if passes.load(Ordering::SeqCst) == before {
            return before;
        }
        assert!(Instant::now() < deadline, "the pump never came to rest");
    }
}

fn heard(thread: ThreadId, text: &'static str) -> impl Fn(&Window) -> bool {
    move |window: &Window| window.said(thread).iter().any(|said| said.contains(text))
}

/// An agent speaks to a pump at rest: its event's ring wakes the pump, which
/// serves the window though no timer is due for an hour.
#[test]
fn an_agents_event_is_served_without_waiting_for_a_timer() {
    let (_harness, mut window, thread, agent, passes) = asleep("wakes-event");
    settled(&passes);
    agent.send(text("woken")).unwrap();
    window.until(heard(thread, "woken"));
}

/// An open, watched Thread whose agent finished its turn: the Server runs no
/// pass until something lands.
#[test]
fn an_idle_server_does_not_wake() {
    let (_harness, mut window, thread, agent, passes) = asleep("wakes-idle");
    agent.send(text("done")).unwrap();
    turn_ends(&agent);
    window.until(heard(thread, "done"));
    let rested = settled(&passes);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(passes.load(Ordering::SeqCst), rested, "an idle Server ran a pass");
}

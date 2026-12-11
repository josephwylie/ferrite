//! Which account a Thread's turn runs on (ADR 0055): its pin, else its
//! provider's active account on this machine, read as the turn starts. A
//! Session at rest on another account is ended and its conversation
//! resumed on the turn's; a turn already running finishes on its own.

use std::fs;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use super::*;
use ferrite_core::account::AccountId;
use ferrite_core::TurnOutcome;

/// What each Session was started on, in the order they started: its
/// account and the conversation it resumed.
type Started = Arc<Mutex<Vec<(Account, Option<String>)>>>;

/// The provider's end of each Session's events, in the same order.
type Said = Arc<Mutex<Vec<mpsc::Sender<SessionEvent>>>>;

/// A Session that takes every prompt and says what the test says.
struct Told {
    events: Receiver<SessionEvent>,
}

impl Session for Told {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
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

/// Starts a `Told` Session for each start, noting what it started on.
struct Notes {
    started: Started,
    said: Said,
}

impl Spawner for Notes {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let resume = request.resume.map(str::to_string);
        self.started.lock().unwrap().push((request.account, resume));
        let (said, events) = mpsc::channel();
        self.said.lock().unwrap().push(said);
        Ok(Box::new(Told { events }))
    }
}

struct World {
    engine: Engine,
    thread: ThreadId,
    checkout: std::path::PathBuf,
    started: Started,
    said: Said,
}

impl World {
    /// An Engine holding one open Claude Thread with no Session yet.
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ferrite-engine-account-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let checkout = root.join("checkout");
        fs::create_dir_all(&checkout).unwrap();
        let (started, said) = (Started::default(), Said::default());
        let notes = Notes {
            started: started.clone(),
            said: said.clone(),
        };
        let mut engine = Engine::try_new(Store::open(&root.join("store")).unwrap(), Box::new(notes)).unwrap();
        let binding = WorkspaceBinding::Main {
            checkout: checkout.clone(),
        };
        let (thread, _) = engine.store.create(Provider::Claude, None, binding).unwrap();
        engine.revive(thread).unwrap();
        World {
            engine,
            thread,
            checkout,
            started,
            said,
        }
    }

    /// The latest Session says `event`, and the Engine takes it.
    fn say(&mut self, event: SessionEvent) {
        self.said.lock().unwrap().last().unwrap().send(event).unwrap();
        for _ in 0..3 {
            self.engine.pump();
        }
    }

    /// Send a prompt; its Session, if new, names its conversation.
    fn turn(&mut self, text: &str) {
        let before = self.started.lock().unwrap().len();
        assert_eq!(self.engine.send(self.thread, text.into()), Admission::Delivered);
        if self.started.lock().unwrap().len() > before {
            self.say(SessionEvent::Init {
                session_id: "conversation-1".into(),
                model: "opus".into(),
            });
        }
    }

    fn end_turn(&mut self) {
        self.say(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        });
    }

    fn started(&self) -> Vec<(Account, Option<String>)> {
        self.started.lock().unwrap().clone()
    }

    fn activate(&mut self, account: &Account) {
        let mut active = ActiveAccounts::default();
        active.set(Provider::Claude, account.clone(), 0);
        self.engine.set_active_accounts(active);
    }

    /// What a window is told the Thread runs on, and its pin.
    fn wire(&self) -> (protocol::WireAccount, Option<protocol::WireAccount>) {
        let state = self.engine.threads[&self.thread].wire_state(self.thread);
        (state.account, state.pin)
    }
}

fn held(id: &str) -> Account {
    Account::Held(AccountId::new(id))
}

fn wire(id: &str) -> protocol::WireAccount {
    protocol::WireAccount::Held { id: AccountId::new(id) }
}

/// The active account moves the next turn and not the one running: that
/// turn finishes on the Session it started on, and the next ends it and
/// resumes the same conversation on the new account's credential.
#[test]
fn activating_an_account_moves_the_next_turn_and_not_the_running_one() {
    let mut world = World::new("activate");
    world.turn("first");
    assert_eq!(world.started(), vec![(Account::Cli, None)]);

    world.activate(&held("work"));
    assert_eq!(world.wire(), (protocol::WireAccount::Cli, None), "the running turn's Session keeps its account");
    world.end_turn();
    assert_eq!(world.started().len(), 1, "nothing restarts until a turn starts");

    world.turn("second");
    assert_eq!(
        world.started(),
        vec![(Account::Cli, None), (held("work"), Some("conversation-1".into()))],
        "the same conversation, resumed on the active account"
    );
    assert_eq!(world.wire(), (wire("work"), None));
    world.end_turn();
    world.turn("third");
    assert_eq!(world.started().len(), 2, "on the account already: the Session goes on");
}

/// A pin outranks the active account, and a Thread whose pin is cleared
/// follows the active account again. The pin is a fact of the log: a
/// Thread parked and revived is pinned still.
#[test]
fn a_pin_outranks_the_active_account_until_it_is_cleared() {
    let mut world = World::new("pin");
    world.activate(&held("work"));
    world.engine.pin_account(world.thread, Some(held("home"))).unwrap();
    assert_eq!(world.wire(), (wire("home"), Some(wire("home"))), "with no Session, the next turn's");
    world.turn("first");
    assert_eq!(world.started(), vec![(held("home"), None)]);
    world.end_turn();

    world.engine.park(world.thread).unwrap();
    world.engine.revive(world.thread).unwrap();
    assert_eq!(world.wire(), (wire("home"), Some(wire("home"))), "revived pinned");

    world.engine.pin_account(world.thread, None).unwrap();
    assert_eq!(world.wire(), (wire("work"), None), "following again");
    world.turn("second");
    let started = world.started();
    assert_eq!(started.last(), Some(&(held("work"), Some("conversation-1".into()))));
}

/// A draft's pin is its Thread's from the first send: the Thread is made
/// pinned and its first Session starts on the pin, whatever is active.
#[test]
fn a_draft_pinned_before_its_first_send_starts_on_its_pin() {
    let mut world = World::new("draft-pin");
    world.activate(&held("work"));
    let workspace = WorkspaceChoice::Main {
        checkout: world.checkout.clone(),
    };
    let first = protocol::Op::Bootstrap {
        provider: Provider::Claude,
        model: None,
        effort: None,
        permission_mode: None,
        account: Some(wire("home")),
        workspace: (&workspace).into(),
        prompt: "first".into(),
        group: None,
        new_group_with: None,
    };
    let thread = world
        .engine
        .bootstrap_command(DraftId::new(1), &first)
        .unwrap()
        .expect("started at once");
    assert_eq!(world.started(), vec![(held("home"), None)], "the first Session, on the pin");
    let state = world.engine.threads[&thread].wire_state(thread);
    assert_eq!((state.account, state.pin), (wire("home"), Some(wire("home"))));
}

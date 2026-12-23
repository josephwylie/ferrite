//! Which account a Thread's turn runs on (ADR 0055, ADR 0056): its served
//! model's Endpoint, else its pin, else its provider's active account on
//! this machine, read as the turn starts. A Session at rest on another
//! account is ended and its conversation resumed on the turn's; a turn
//! already running finishes on its own. A model served by another backend
//! is a Handover.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use super::*;
use ferrite_core::account::AccountId;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::TurnOutcome;

/// What each Session was started on, in the order they started: its
/// account and the conversation it resumed.
type Started = Arc<Mutex<Vec<(Account, Option<String>)>>>;

/// The provider's end of each Session's events, in the same order.
type Said = Arc<Mutex<Vec<mpsc::Sender<SessionEvent>>>>;

/// Each model a live Session was told to change to, in order.
type Retold = Arc<Mutex<Vec<Option<String>>>>;

/// Whether the place each Session holds is wanted by another.
type Wanted = Arc<AtomicBool>;

/// Why each Session ended by `Session::end` gave its place back, in order.
type Ended = Arc<Mutex<Vec<GivenBack>>>;

/// A Session that takes every prompt and model change, and says what the
/// test says.
struct Told {
    events: Receiver<SessionEvent>,
    retold: Retold,
    wanted: Wanted,
    /// It holds a place on a self-hosted server.
    placed: bool,
    ended: Ended,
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
    fn set_model(&mut self, model: Option<&str>) -> io::Result<crate::providers::SettingAck> {
        self.retold.lock().unwrap().push(model.map(str::to_string));
        let (took, ack) = mpsc::channel();
        took.send(Ok(())).unwrap();
        Ok(ack)
    }
    fn holds_place(&self) -> bool {
        self.placed
    }
    fn wanted(&self) -> bool {
        self.wanted.load(Ordering::SeqCst)
    }
    fn end(self: Box<Self>, why: GivenBack) {
        self.ended.lock().unwrap().push(why);
    }
}

/// Starts a `Told` Session for each start, noting what it started on.
struct Notes {
    started: Started,
    said: Said,
    retold: Retold,
    wanted: Wanted,
    ended: Ended,
}

impl Spawner for Notes {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let resume = request.resume.map(str::to_string);
        self.started.lock().unwrap().push((request.account, resume));
        let (said, events) = mpsc::channel();
        self.said.lock().unwrap().push(said);
        let retold = self.retold.clone();
        let wanted = self.wanted.clone();
        Ok(Box::new(Told {
            events,
            retold,
            wanted,
            placed: false,
            ended: self.ended.clone(),
        }))
    }
}

struct World {
    engine: Engine,
    thread: ThreadId,
    checkout: std::path::PathBuf,
    started: Started,
    said: Said,
    retold: Retold,
    wanted: Wanted,
    ended: Ended,
}

impl World {
    /// An Engine holding one open Claude Thread with no Session yet.
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ferrite-engine-account-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let checkout = root.join("checkout");
        fs::create_dir_all(&checkout).unwrap();
        let (started, said, retold, wanted) = (Started::default(), Said::default(), Retold::default(), Wanted::default());
        let ended = Ended::default();
        let notes = Notes {
            started: started.clone(),
            said: said.clone(),
            retold: retold.clone(),
            wanted: wanted.clone(),
            ended: ended.clone(),
        };
        let mut engine = Engine::try_new(Store::open(&root.join("store")).unwrap(), Box::new(notes)).unwrap();
        let binding = WorkspaceBinding::Main {
            checkout: checkout.clone(),
        };
        let (thread, _) = engine.store.create(Provider::Claude, None, binding).unwrap();
        engine.revive(thread, None).unwrap();
        engine.await_openings();
        World {
            engine,
            thread,
            checkout,
            started,
            said,
            retold,
            wanted,
            ended,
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

    /// Change the Thread's model, as its picker does.
    fn pick(&mut self, model: &str) {
        self.engine.set_model(self.thread, Some(model.into())).unwrap();
        self.engine.pump();
        // A switch is made once its line is on disk.
        while self.engine.threads[&self.thread].replacement.is_some() {
            std::thread::sleep(Duration::from_millis(1));
            self.engine.pump();
        }
    }

    fn end_turn(&mut self) {
        self.say(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        });
    }

    /// Start a managed Subagent of the Thread on a Session the test plays,
    /// whose place is wanted as `wanted` says, holding one when `placed`:
    /// its provider's end, and its id.
    fn subagent(&mut self, wanted: &Wanted, placed: bool) -> (mpsc::Sender<SessionEvent>, String) {
        let (said, events) = mpsc::channel();
        let subagent = Told {
            events,
            retold: Retold::default(),
            wanted: wanted.clone(),
            placed,
            ended: self.ended.clone(),
        };
        let spec = ManagedSubagentSpec {
            provider: Provider::Claude,
            model: None,
            effort: None,
            title: None,
            role: None,
            task: "look".into(),
            cwd: None,
            cap: None,
            call_id: None,
            machine: None,
            notify_on_complete: false,
        };
        let id = self.engine.start_managed_subagent(self.thread, spec, Some(Box::new(subagent))).unwrap().id;
        (said, id)
    }

    /// Whether the Subagent `id` still has its Session.
    fn runs(&mut self, id: &str) -> bool {
        self.engine.managed_subagent_get(self.thread, id, false).unwrap().can_message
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
    world.engine.revive(world.thread, None).unwrap();
    world.engine.await_openings();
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

/// A served model runs on its Endpoint. Changing to one, back, or to
/// another Endpoint is a Handover: a fresh Session that resumes no
/// conversation. Within one Endpoint the Session at rest ends, and the
/// next turn resumes the same conversation on the new model, so its
/// server is asked for it and every alias names it. A served model takes
/// an effort as any Claude model does.
#[test]
fn crossing_an_endpoint_is_a_handover_and_staying_on_one_is_not() {
    let mut world = World::new("endpoint-crossing");
    world.activate(&held("work"));
    world.turn("first");
    world.end_turn();
    assert_eq!(world.started(), vec![(held("work"), None)]);

    world.pick("@gpu/qwen4");
    assert_eq!(world.started().last(), Some(&(held("gpu"), None)), "a fresh Session on the Endpoint");
    assert_eq!(world.wire().0, wire("gpu"));
    world.say(SessionEvent::Init {
        session_id: "conversation-2".into(),
        model: "qwen4".into(),
    });

    world.pick("@gpu/coder");
    assert_eq!(world.started().len(), 2, "nothing starts until a turn does");
    assert!(world.retold.lock().unwrap().is_empty(), "no live Session is told");
    assert_eq!(world.engine.threads[&world.thread].model.as_deref(), Some("@gpu/coder"), "kept whole");
    world.engine.set_effort(world.thread, Some("high".into())).unwrap();
    assert_eq!(world.engine.threads[&world.thread].effort.as_deref(), Some("high"), "an effort, as any Claude model's");
    world.turn("second");
    assert_eq!(
        world.started().last(),
        Some(&(held("gpu"), Some("conversation-2".into()))),
        "the conversation resumed on the new model"
    );
    world.end_turn();

    world.pick("@box/qwen4");
    assert_eq!(world.started().last(), Some(&(held("box"), None)), "another Endpoint, fresh");
    world.say(SessionEvent::Init {
        session_id: "conversation-3".into(),
        model: "qwen4".into(),
    });
    world.pick("sonnet");
    assert_eq!(world.started().last(), Some(&(held("work"), None)), "back to the cloud, fresh");
    assert_eq!(world.wire().0, wire("work"));
    assert!(world.engine.set_model(world.thread, Some("@gpu".into())).is_err(), "a model written wrong");
}

/// A child on its parent's Provider runs on a served model's Endpoint, and
/// a plain one on the parent's account, unless that is its Endpoint, when
/// it runs on the parent's pin or the active account.
#[test]
fn a_plain_child_of_a_thread_on_an_endpoint_never_runs_there() {
    let mut world = World::new("endpoint-child");
    world.activate(&held("work"));
    let active = world.engine.active_accounts.clone();
    world.pick("@gpu/qwen4");
    let thread = &world.engine.threads[&world.thread];
    assert_eq!(thread.next_account(&active), held("gpu"));
    assert_eq!(thread.account_for(Provider::Claude, Some("sonnet"), &active), held("work"));
    assert_eq!(thread.account_for(Provider::Claude, None, &active), held("work"));
    assert_eq!(thread.account_for(Provider::Claude, Some("@box/coder"), &active), held("box"));
    assert_eq!(thread.account_for(Provider::Codex, None, &active), Account::Cli);
    assert_eq!(world.engine.thread(world.thread).unwrap().plain_account(), None, "a Delegate follows the active account");
    world.engine.pin_account(world.thread, Some(held("home"))).unwrap();
    let thread = &world.engine.threads[&world.thread];
    assert_eq!(thread.next_account(&active), held("gpu"), "the model outranks the pin");
    assert_eq!(thread.account_for(Provider::Claude, Some("sonnet"), &active), held("home"));
    assert_eq!(world.engine.thread(world.thread).unwrap().plain_account(), Some(&held("home")), "and a Delegate the pin");

    world.pick("sonnet");
    let thread = &world.engine.threads[&world.thread];
    assert_eq!(thread.account_for(Provider::Claude, Some("@gpu/qwen4"), &active), held("gpu"));
}

/// A Thread on an Endpoint is never titled, and what its Session
/// announces of models feeds no catalog: Claude's lists the Endpoints'
/// rows after the announced, or fallback, ones, on every surface. An
/// Endpoint is no Thread's pin.
#[test]
fn an_endpoint_thread_is_untitled_and_its_rows_join_claudes_catalog() {
    let mut world = World::new("endpoint-catalog");
    world.engine.set_endpoints(vec![(
        ferrite_core::endpoint::EndpointName::parse("gpu").unwrap(),
        vec!["qwen4".into()],
    )]);
    let claude = world.engine.model_catalog(Provider::Claude);
    assert_eq!(claude.first().map(|row| row.value.as_str()), Some("default"), "the fallback first");
    assert_eq!(claude.last().map(|row| row.value.as_str()), Some("@gpu/qwen4"));
    assert!(world.engine.model_catalog(Provider::Codex).iter().all(|row| row.endpoint.is_none()));
    let states = world.engine.provider_states();
    assert_eq!(states[0].models, claude, "a window, even one from before Endpoints, lists the same");
    assert!(states[1].models.is_empty(), "nothing announced, nothing listed: a window falls back itself");
    let pin = protocol::Op::PinAccount {
        thread: world.thread,
        account: Some(wire("gpu")),
    };
    let refused = world.engine.execute(&pin).unwrap_err();
    assert!(refused.message.contains("gpu is a self-hosted server"), "{}", refused.message);
    assert_eq!(world.engine.threads[&world.thread].pin, None, "an Endpoint is no pin");
    assert!(world.engine.pin_account(world.thread, Some(held("gpu"))).is_err(), "by any path");
    let workspace = WorkspaceChoice::Main {
        checkout: world.checkout.clone(),
    };
    let pinned_draft = protocol::Op::Bootstrap {
        provider: Provider::Claude,
        model: None,
        effort: None,
        permission_mode: None,
        account: Some(wire("gpu")),
        workspace: (&workspace).into(),
        prompt: "first".into(),
        group: None,
        new_group_with: None,
    };
    assert!(world.engine.bootstrap_command(DraftId::new(1), &pinned_draft).is_err(), "nor a draft's");

    world.pick("@gpu/qwen4");
    world.turn("first");
    world.engine.publish();
    assert!(!world.engine.threads[&world.thread].titling.writing(), "never titled");
    world.say(SessionEvent::Models {
        models: vec!["sonnet".into()],
    });
    assert!(world.engine.announced_models(Provider::Claude).is_empty(), "the CLI's menu, not Claude's");
    let state = world.engine.threads[&world.thread].wire_state(world.thread);
    assert!(state.models.is_empty(), "nor the Thread's: {:?}", state.models);
}

/// A parked Thread never spoken to keeps its effort across a model change
/// on its provider, and takes no model written wrong.
#[test]
fn a_parked_threads_model_change_keeps_its_effort() {
    let mut world = World::new("parked-effort");
    world.engine.set_effort(world.thread, Some("high".into())).unwrap();
    world.engine.park(world.thread).unwrap();
    let choice = |model: &str| ProviderChoice {
        provider: Provider::Claude,
        model: Some(model.into()),
    };
    world.engine.set_provider(world.thread, choice("sonnet")).unwrap();
    let meta = world.engine.store.peek(world.thread).unwrap();
    assert_eq!((meta.model.as_deref(), meta.effort.as_deref()), (Some("sonnet"), Some("high")));
    assert!(world.engine.set_provider(world.thread, choice("@gpu")).is_err());
    let codex = ProviderChoice {
        provider: Provider::Codex,
        model: Some("@gpu/qwen4".into()),
    };
    assert!(world.engine.set_provider(world.thread, codex).is_err(), "a served model on Codex");
}

/// A Session whose place on its self-hosted server another wants ends as
/// soon as it is at rest, a Thread's and a finished managed Subagent's
/// alike, and neither ends mid-turn.
#[test]
fn a_session_whose_place_is_wanted_ends_once_at_rest() {
    let mut world = World::new("place-wanted");
    world.turn("first");
    let wanted = world.wanted.clone();
    let (said, sub) = world.subagent(&wanted, true);
    world.wanted.store(true, Ordering::SeqCst);
    world.engine.pump();
    assert!(world.engine.threads[&world.thread].session.is_some(), "mid-turn, the Thread's runs on");
    assert!(world.runs(&sub), "mid-turn, the Subagent's runs on");

    said.send(SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    })
    .unwrap();
    world.end_turn();
    assert!(world.engine.threads[&world.thread].session.is_none(), "the Thread's ends at rest, at once");
    assert!(!world.runs(&sub), "the finished Subagent's ends");
}

/// A Thread whose place another wants gives it back between turns though
/// a Subagent the Engine runs for it works on, one that may wait in line
/// for that very place; a wake resumes its conversation, as it resumes any
/// rested Thread's.
#[test]
fn a_thread_waiting_on_its_subagent_gives_back_a_wanted_place() {
    let mut world = World::new("place-wanted-working-subagent");
    world.turn("first");
    let (_said, sub) = world.subagent(&Wanted::default(), false);
    world.wanted.store(true, Ordering::SeqCst);
    world.end_turn();
    assert!(world.engine.threads[&world.thread].session.is_none(), "given back, its Subagent at work");
    assert!(world.runs(&sub), "the Subagent works on");

    world.wanted.store(false, Ordering::SeqCst);
    let wake = ferrite_core::wake::Wake {
        text: "Completed subagent results".into(),
        outcome: ferrite_core::wake::Outcome::Completed,
        summary: "Subagent finished".into(),
        source: ferrite_core::wake::Source::Subagents,
    };
    assert_eq!(world.engine.send_wake(world.thread, &wake), WakeTaken::NotYet, "its Session starts");
    assert_eq!(world.started().last().unwrap().1.as_deref(), Some("conversation-1"), "on its conversation");

    world.wanted.store(true, Ordering::SeqCst);
    for _ in 0..3 {
        world.engine.pump();
    }
    assert!(
        world.engine.threads[&world.thread].session.is_some(),
        "started for a wake, it keeps its wanted place until the wake is its turn"
    );
}

/// A finished Subagent holding a place on its self-hosted server rests
/// its span, as a Thread's Session does, then ends, though no one waits
/// for the place; one holding no place lives on.
#[test]
fn a_finished_subagent_holding_a_place_rests_its_span_and_ends() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let mut world = World::new("place-rested");
    world.turn("first");
    let wanted = Wanted::default();
    let (placed_said, placed) = world.subagent(&wanted, true);
    let (plain_said, plain) = world.subagent(&wanted, false);
    for said in [&placed_said, &plain_said] {
        said.send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    }
    for _ in 0..3 {
        world.engine.pump();
    }
    clock.advance(ferrite_core::digest::HELD_AT_REST - std::time::Duration::from_secs(1));
    world.engine.pump();
    assert!(world.runs(&placed), "within its span");
    clock.advance(std::time::Duration::from_secs(1));
    world.engine.pump();
    assert!(!world.runs(&placed), "its span rested, its place is given back");
    assert!(world.runs(&plain), "one holding no place lives on");
}

/// A parked Thread's Session ends giving back its place as parked, so its
/// home rests a server it leaves unused at once (ADR 0058); one that rests
/// because its place is wanted gives it back as any other way does.
#[test]
fn a_park_gives_back_the_threads_place_as_parked() {
    let mut world = World::new("place-parked");
    world.turn("first");
    world.wanted.store(true, Ordering::SeqCst);
    world.end_turn();
    assert!(world.engine.threads[&world.thread].session.is_none(), "rested, its place wanted");
    assert!(!world.ended.lock().unwrap().contains(&GivenBack::Parked), "given back as any other way");

    world.wanted.store(false, Ordering::SeqCst);
    world.turn("second");
    world.end_turn();
    world.engine.park(world.thread).unwrap();
    assert_eq!(*world.ended.lock().unwrap(), vec![GivenBack::Parked]);
}

/// A parked Thread whose Subagent alone holds the place on its server,
/// Main's given back between turns, gives that place back as parked too:
/// its home rests the server at once (ADR 0058).
#[test]
fn a_park_gives_back_its_subagents_place_as_parked() {
    let mut world = World::new("place-parked-subagent");
    world.turn("first");
    let (_said, sub) = world.subagent(&Wanted::default(), true);
    world.wanted.store(true, Ordering::SeqCst);
    world.end_turn();
    assert!(world.engine.threads[&world.thread].session.is_none(), "Main gave its place back");
    assert!(world.runs(&sub), "the Subagent holds its own");

    world.engine.park(world.thread).unwrap();
    assert_eq!(*world.ended.lock().unwrap(), vec![GivenBack::Parked]);
}

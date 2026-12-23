//! A crash at every step of a prompt's life. The agent here keeps the file
//! Claude keeps of what it read, so what a prompt came to is counted at the
//! agent and in the log: once in each, whatever the step, once the operator
//! has sent again what stands in the Composer as unsent. Where the provider
//! cannot say what its agent read, a prompt it may have comes back too. The
//! operator is told so then, and only then.

use super::*;
use ferrite_core::prompt_queue::FollowUp;
use ferrite_core::thread_log::Went;
use ferrite_core::{QueueEvent, QueuedPrompt};

const PROMPT: &str = "0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12";
const AGAIN: &str = "6a1b3c5d-7e9f-4012-8345-6789abcdef01";
const TEXT: &str = "count me once";
const SESSION: &str = "crash-session";

/// What the agent is at when the prompt is sent.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Agent {
    Idle,
    /// It runs a turn the prompt joins.
    Steered,
    /// It runs a turn whose end the prompt waits for.
    Queued,
    /// It is not started yet.
    Starting,
    /// Its conversation is being rewound.
    Rewinding,
}

/// The home directory the provider keeps its session files under, beside
/// the Store in `dir`: Ferrite has no say in what it syncs.
fn home(dir: &Path) -> PathBuf {
    dir.with_extension("home")
}

fn memory(home: &Path) -> PathBuf {
    let project = home.join(".claude").join("projects").join("p");
    std::fs::create_dir_all(&project).unwrap();
    project.join(format!("{SESSION}.jsonl"))
}

/// A Server on the Store in `dir`, its agents reading on in its home.
fn serve_agents(dir: PathBuf, gate: Option<Arc<Mutex<Receiver<()>>>>) -> Harness {
    std::env::set_var("HOME", home(&dir));
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    let file = memory(&home(&dir));
    let harness = serve_in(dir, gate);
    *harness.spawn.memory.0.lock().unwrap() = Some(file);
    harness
}

/// How many times an agent read the prompt.
fn reached(dir: &Path) -> usize {
    let read = std::fs::read_to_string(memory(&home(dir))).unwrap_or_default();
    read.lines().filter(|line| line.contains(TEXT)).count()
}

/// How many times the prompt is history in the Thread's log.
fn logged(dir: &Path) -> usize {
    restart::logged(dir, FIRST, TEXT)
}

/// Whether, by the Thread's log, nobody can say that an agent did not read
/// the prompt: it was handed to one that keeps no word of what it read, or to
/// a Claude that had not named its conversation yet.
fn doubted(dir: &Path) -> bool {
    let read = Store::open(dir.join("threads")).unwrap().load(FIRST).unwrap();
    let held = read.held_prompts().into_iter().find(|held| held.id == PROMPT);
    match held.map(|held| held.went) {
        Some(Went::To(to)) if to.provider == Provider::Claude => to.session.is_none(),
        Some(Went::To(to)) => to.provider != Provider::Codex,
        _ => false,
    }
}

/// Whether the agent comes to the prompt before the crash: folds it in,
/// ends its turn, starts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    GoesOn,
    Never,
}

struct Life {
    provider: Provider,
    agent: Agent,
    then: Then,
    scene: Scene,
    gate: Sender<()>,
    /// What comes after the prompt was asked for has been set going.
    moved_on: bool,
}

impl Life {
    fn set(provider: Provider, agent: Agent, then: Then, name: &str) -> Self {
        let dir = scratch(name);
        let _ = std::fs::remove_dir_all(home(&dir));
        let (gate, opens) = mpsc::channel();
        gate.send(()).unwrap();
        let mut scene = Scene::on(serve_agents(dir, Some(Arc::new(Mutex::new(opens)))), provider);
        let thread = scene.thread;
        let init = SessionEvent::Init { session_id: SESSION.into(), model: "claude-model".into() };
        scene.provider.send(init).unwrap();
        match agent {
            Agent::Idle => scene.say("ready"),
            Agent::Steered | Agent::Queued => {
                scene.command(Op::Send { thread, text: "work".into(), prompt_id: None });
                scene.provider.send(text("working")).unwrap();
                scene.window.until(|window| window.said(thread).iter().any(|said| said.contains("working")));
            }
            Agent::Starting => {
                scene.say("ready");
                scene.command(Op::Park { thread });
                scene.command(Op::Revive { thread });
            }
            Agent::Rewinding => {
                scene.command(Op::Send { thread, text: "not this".into(), prompt_id: Some(AGAIN.into()) });
                scene.say("done");
            }
        }
        Self { provider, agent, then, scene, gate, moved_on: false }
    }

    fn asks(&self) -> Vec<Op> {
        let thread = self.scene.thread;
        let (text, prompt_id) = (TEXT.into(), Some(PROMPT.into()));
        match self.agent {
            Agent::Idle | Agent::Starting => vec![Op::Send { thread, text, prompt_id }],
            Agent::Steered => vec![Op::Queue { thread, text, prompt_id, follow_up: FollowUp::Steer }],
            Agent::Queued => vec![Op::Queue { thread, text, prompt_id, follow_up: FollowUp::Queue }],
            Agent::Rewinding => vec![
                Op::Rewind { thread, prompt: AGAIN.into(), files: false, edit: false },
                Op::Send { thread, text, prompt_id },
            ],
        }
    }

    /// The agent goes on, once, as soon as it can.
    fn goes_on(&mut self) {
        if self.moved_on {
            return;
        }
        let queued = self.scene.harness.queued.lock().unwrap().iter().any(|id| id == PROMPT);
        self.moved_on = match self.agent {
            Agent::Steered if queued => {
                let accepted = QueuedPrompt { id: "native".into(), client_id: PROMPT.into(), text: TEXT.into() };
                self.scene.provider.send(SessionEvent::Queue(QueueEvent::Accepted(accepted))).unwrap();
                if self.then == Then::GoesOn {
                    self.scene.harness.spawn.memory.read(PROMPT, TEXT);
                    reads_queued(&self.scene.provider, PROMPT.into());
                }
                true
            }
            Agent::Queued if self.then == Then::GoesOn && self.scene.replied() => {
                turn_ends(&self.scene.provider);
                true
            }
            Agent::Starting if self.then == Then::GoesOn && self.scene.replied() => {
                self.gate.send(()).unwrap();
                true
            }
            _ => false,
        };
    }

    /// Whether the provider keeps the prompt in its own queue, unread, for
    /// its next Session.
    fn keeps(&self) -> bool {
        let queued = self.scene.harness.queued.lock().unwrap().iter().any(|id| id == PROMPT);
        self.provider == Provider::Codex && queued && reached(&self.scene.harness.dir) == 0
    }

    fn over(&self) -> bool {
        let dir = &self.scene.harness.dir;
        self.scene.replied()
            && match self.then {
                Then::Never => self.moved_on || self.agent != Agent::Steered,
                Then::GoesOn => reached(dir) == 1 && logged(dir) == 1,
            }
    }
}

/// Live through a prompt's life once for every step of its saving, crash
/// there, and count what became of it.
fn lives_through(provider: Provider, agent: Agent, then: Then, crash: Crash) {
    let name = format!("prompt-{provider:?}-{agent:?}-{then:?}-{crash:?}");
    let says_what_it_read = matches!(provider, Provider::Claude | Provider::Codex);
    let (mut untold, mut returned) = (0, 0);
    for steps in 0.. {
        assert!(steps < 200, "it never ends");
        let mut life = Life::set(provider, agent, then, &format!("{name}-{steps}"));
        Store::open(life.scene.harness.dir.join("threads")).unwrap().settle_all();
        slow::crash_after(Some(steps));
        for op in life.asks() {
            life.scene.asked += 1;
            let command = Command { id: life.scene.asked, op };
            life.scene.window.client.send(&ClientMessage::Command(command)).unwrap();
        }
        let deadline = Instant::now() + PATIENCE;
        while !slow::crashed() && !life.over() {
            assert!(Instant::now() < deadline, "neither over nor stopped at step {steps}");
            std::thread::sleep(Duration::from_millis(1));
            life.scene.receive();
            life.goes_on();
        }
        life.scene.hear_out();
        let (crashed, told) = (slow::crashed(), life.scene.replied());
        let keeps = life.keeps();
        let dir = &life.scene.harness.dir;
        let after = scratch(&format!("{name}-{steps}-after"));
        let _ = std::fs::remove_dir_all(home(&after));
        copy(dir, &after, crash);
        if let Ok(read) = std::fs::read(memory(&home(dir))) {
            std::fs::write(memory(&home(&after)), read).unwrap();
        }
        slow::crash_after(None);
        let doubted = doubted(&after);

        let again = serve_agents(after.clone(), None);
        let mut window = attach(&again.address);
        window.watch(FIRST, None);
        window.until(|window| window.said(FIRST).iter().any(|block| block.contains(EARLIER)));
        let codex = (provider == Provider::Codex).then(|| resumes_codex(&again, &mut window, keeps)).flatten();
        if !keeps {
            until_none_queued(&mut window);
        }
        let back = taken_back(&mut window);
        let had = reached(&after);
        let warning = window.said(FIRST).into_iter().find(|block| block.contains("may already have it"));
        let had_warning = warning.is_some();
        println!("PROMPT {provider:?}, {agent:?}, {then:?}, {crash:?}, step {steps}: told {told}, reached {had}, kept {keeps}, given back {}, warned {had_warning}", back.len());
        assert!(back.iter().all(|text| text == TEXT), "{back:?}");
        assert!(told || had == 0, "step {steps}: it reached the agent, and the window was not told");
        let places = had + back.len() + usize::from(keeps);
        assert!(!told || places >= 1, "step {steps}: told, and lost");
        let unsure = doubted && !back.is_empty();
        assert_eq!(had_warning, unsure, "step {steps}: whether an agent may have it is in doubt: {doubted}, and told {warning:?}");
        let twice = places > 1;
        assert!(!twice || !says_what_it_read && had_warning, "step {steps}: the agent has it and the Composer too, or either twice");
        if twice {
            // The operator, warned, sees that the agent has it.
            assert_eq!((had, back.len(), logged(&after)), (1, 1, 0), "step {steps}");
            continue;
        }
        untold += usize::from(!told);
        returned += usize::from(told && had == 0);

        // The operator sends what stands unsent: what came back, or the
        // draft the window kept.
        if keeps {
            again.spawn.memory.read(PROMPT, TEXT);
            reads_queued(&codex.expect("Codex runs to say what it keeps"), PROMPT.into());
        } else if had == 0 {
            let send = Op::Send { thread: FIRST, text: TEXT.into(), prompt_id: Some(uuid_of(steps)) };
            let sent = window.command(2, send);
            assert!(matches!(sent, ServerMessage::Reply { error: None, .. }), "{sent:?}");
        }
        window.until(|window| window.said(FIRST).iter().any(|block| block.contains(TEXT)));
        window.command(3, Op::Park { thread: FIRST });
        Store::open(after.join("threads")).unwrap().settle_all();
        assert_eq!((reached(&after), logged(&after)), (1, 1), "step {steps}: at the agent, and in the log");
        if !crashed {
            assert!(untold > 0, "no crash came before it was told");
            assert!(then == Then::GoesOn || returned > 0, "no crash came between the two");
            return;
        }
    }
}

/// Wait until the Server has found out what became of what was queued.
fn until_none_queued(window: &mut Window) {
    window.until(|window| window.mirrors.view(FIRST).is_some_and(|view| view.queue().is_empty()));
}

/// What stands in the Composer as unsent.
fn taken_back(window: &mut Window) -> Vec<String> {
    let take = || match window.command(1, Op::TakeRecovered { thread: FIRST }) {
        ServerMessage::Reply { ok: Some(Done::Recovered { text, .. }), .. } => Some(text),
        _ => None,
    };
    std::iter::from_fn(take).collect()
}

/// Codex, once the Server started it again to ask what it still has: its
/// history says what it read, and then its queue what it `keeps`. None
/// where nobody had to ask.
fn resumes_codex(harness: &Harness, window: &mut Window, keeps: bool) -> Option<doorbell::Sender<SessionEvent>> {
    let provider = harness.sessions.recv_timeout(Duration::from_millis(100)).ok()?;
    let say = |event| provider.send(event).unwrap();
    say(SessionEvent::Init { session_id: SESSION.into(), model: "codex-model".into() });
    if reached(&harness.dir) > 0 {
        let read = QueueEvent::Started { historical: true, client_id: PROMPT.into(), text: Some(TEXT.into()) };
        say(SessionEvent::Queue(read));
    }
    let kept = QueuedPrompt { id: "native".into(), client_id: PROMPT.into(), text: TEXT.into() };
    say(SessionEvent::Queue(QueueEvent::Snapshot(keeps.then_some(kept).into_iter().collect())));
    say(text("queue listed"));
    window.until(|window| window.said(FIRST).iter().any(|said| said.contains("queue listed")));
    say(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    Some(provider)
}

/// An id of its own for the prompt sent again.
fn uuid_of(steps: usize) -> String {
    format!("7b2c4d6e-8f01-4123-9456-{steps:012}")
}

macro_rules! lives {
    ($($name:ident: $provider:ident, $agent:ident, $then:ident, $crash:ident;)*) => {
        $(#[test] fn $name() { lives_through(Provider::$provider, Agent::$agent, Then::$then, Crash::$crash); })*
    };
}

lives! {
    a_prompt_to_an_idle_agent_outlives_ferrite: Claude, Idle, GoesOn, Killed;
    a_prompt_to_an_idle_agent_outlives_a_power_cut: Claude, Idle, GoesOn, PowerCut;
    a_steer_outlives_ferrite: Claude, Steered, GoesOn, Killed;
    a_steer_outlives_a_power_cut: Claude, Steered, GoesOn, PowerCut;
    a_steer_its_agent_has_not_read_outlives_ferrite: Claude, Steered, Never, Killed;
    a_steer_its_agent_has_not_read_outlives_a_power_cut: Claude, Steered, Never, PowerCut;
    a_prompt_queued_for_the_turns_end_outlives_ferrite: Claude, Queued, GoesOn, Killed;
    a_prompt_queued_for_the_turns_end_outlives_a_power_cut: Claude, Queued, GoesOn, PowerCut;
    a_prompt_still_queued_outlives_ferrite: Claude, Queued, Never, Killed;
    a_prompt_still_queued_outlives_a_power_cut: Claude, Queued, Never, PowerCut;
    a_prompt_to_a_starting_agent_outlives_ferrite: Claude, Starting, GoesOn, Killed;
    a_prompt_to_a_starting_agent_outlives_a_power_cut: Claude, Starting, GoesOn, PowerCut;
    a_prompt_to_an_agent_that_never_started_outlives_ferrite: Claude, Starting, Never, Killed;
    a_prompt_to_an_agent_that_never_started_outlives_a_power_cut: Claude, Starting, Never, PowerCut;
    a_prompt_sent_during_a_rewind_outlives_ferrite: Claude, Rewinding, GoesOn, Killed;
    a_prompt_sent_during_a_rewind_outlives_a_power_cut: Claude, Rewinding, GoesOn, PowerCut;
    codex_outlives_a_crash_as_a_turn: Codex, Idle, GoesOn, Killed;
    codex_outlives_a_power_cut_as_a_turn: Codex, Idle, GoesOn, PowerCut;
    codex_outlives_a_crash_once_it_read_a_steer: Codex, Steered, GoesOn, Killed;
    codex_outlives_a_crash_with_a_prompt_in_its_queue: Codex, Steered, Never, Killed;
    codex_outlives_a_power_cut_with_a_prompt_in_its_queue: Codex, Steered, Never, PowerCut;
    codex_outlives_a_crash_with_a_prompt_for_the_turns_end: Codex, Queued, GoesOn, Killed;
    codex_outlives_a_crash_while_it_starts: Codex, Starting, GoesOn, Killed;
    grok_outlives_a_crash_as_a_turn: Grok, Idle, GoesOn, Killed;
    grok_outlives_a_crash_once_it_read_a_steer: Grok, Steered, GoesOn, Killed;
    grok_outlives_a_crash_with_a_prompt_in_its_queue: Grok, Steered, Never, Killed;
    grok_outlives_a_power_cut_with_a_prompt_for_the_turns_end: Grok, Queued, GoesOn, PowerCut;
    antigravity_outlives_a_crash_as_a_turn: Gemini, Idle, GoesOn, Killed;
    antigravity_outlives_a_crash_with_a_prompt_in_its_queue: Gemini, Steered, Never, Killed;
    antigravity_outlives_a_power_cut_with_a_prompt_for_the_turns_end: Gemini, Queued, GoesOn, PowerCut;
}

/// Two prompts sent one behind the other for the turn's end: whatever the
/// step, the agent and then the Composer have those told of, each once and
/// in the order they were sent.
#[test]
fn two_prompts_keep_their_order_across_a_crash() {
    let sent = ["the first", "the second"];
    for steps in 0.. {
        assert!(steps < 200, "it never ends");
        let mut life = Life::set(Provider::Claude, Agent::Queued, Then::GoesOn, &format!("prompt-two-{steps}"));
        Store::open(life.scene.harness.dir.join("threads")).unwrap().settle_all();
        slow::crash_after(Some(steps));
        for (nth, (said, id)) in sent.iter().zip([PROMPT, AGAIN]).enumerate() {
            let op = Op::Queue { thread: FIRST, text: said.to_string(), prompt_id: Some(id.into()), follow_up: FollowUp::Queue };
            let command = Command { id: 100 + nth as u64, op };
            life.scene.window.client.send(&ClientMessage::Command(command)).unwrap();
        }
        let heard = |life: &Life| -> Vec<String> {
            let prompts = life.scene.harness.told.lock().unwrap().prompts.clone();
            prompts.into_iter().filter(|prompt| sent.contains(&prompt.as_str())).collect()
        };
        let deadline = Instant::now() + PATIENCE;
        while !slow::crashed() && heard(&life).is_empty() {
            assert!(Instant::now() < deadline, "neither over nor stopped at step {steps}");
            std::thread::sleep(Duration::from_millis(1));
            life.scene.receive();
            if !life.moved_on && [100, 101].iter().all(|id| life.scene.answered(*id)) {
                turn_ends(&life.scene.provider);
                life.moved_on = true;
            }
        }
        life.scene.hear_out();
        let crashed = slow::crashed();
        let told = [100, 101].iter().filter(|id| life.scene.answered(**id)).count();
        let heard = heard(&life);
        let dir = &life.scene.harness.dir;
        let after = scratch(&format!("prompt-two-{steps}-after"));
        let _ = std::fs::remove_dir_all(home(&after));
        copy(dir, &after, Crash::Killed);
        std::fs::write(memory(&home(&after)), std::fs::read(memory(&home(dir))).unwrap()).unwrap();
        slow::crash_after(None);

        let again = serve_agents(after, None);
        let mut window = attach(&again.address);
        window.watch(FIRST, None);
        window.until(|window| window.said(FIRST).iter().any(|block| block.contains(EARLIER)));
        until_none_queued(&mut window);
        let all: Vec<String> = heard.into_iter().chain(taken_back(&mut window)).collect();
        println!("TWO step {steps}: told {told}, {all:?}");
        assert!(all.len() >= told, "step {steps}: told, and lost: {all:?}");
        assert_eq!(all, sent[..all.len()], "step {steps}");
        if !crashed {
            return;
        }
    }
}

/// A restart asked for while a prompt is on its way to a slow disk: its
/// sender hears it is taken, its agent gets it once, and the next Server
/// neither sends it again nor gives it back.
#[test]
fn a_prompt_in_its_save_outlives_a_restart() {
    let mut scene = Scene::on(serve_agents(scratch("prompt-restart"), None), Provider::Claude);
    slow::delay(Duration::from_millis(300));
    let send = Op::Send { thread: FIRST, text: TEXT.into(), prompt_id: Some(PROMPT.into()) };
    for (id, op) in [(100, send.clone()), (101, Op::Restart { when: ferrite_core::protocol::When::Now })] {
        scene.window.client.send(&ClientMessage::Command(Command { id, op })).unwrap();
    }
    let restart::Relaunched { taken, .. } = scene.harness.relaunched.recv_timeout(PATIENCE).unwrap();
    restart::until_let_go(&mut scene.window);
    slow::delay(Duration::ZERO);
    assert!(scene.answered(100), "told before the restart");
    let dir = scene.harness.dir.clone();
    let next = restart::serve_successor(scene.harness, taken, &dir.join("next"));
    let mut window = attach(&next.address);
    window.watch(FIRST, None);
    let again = window.command(1, send);
    assert!(matches!(again, ServerMessage::Reply { error: None, .. }), "{again:?}");
    window.until(|window| window.said(FIRST).iter().any(|block| block.contains(TEXT)));
    assert_eq!(taken_back(&mut window), Vec::<String>::new());
    window.command(3, Op::Park { thread: FIRST });
    Store::open(dir.join("threads")).unwrap().settle_all();
    assert_eq!((reached(&dir), logged(&dir)), (1, 1));
}

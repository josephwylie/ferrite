//! A crash at every step of a prompt's life. The agent here keeps the file
//! Claude keeps of what it read, so what a prompt came to is counted at the
//! agent and in the log: once in each, whatever the step, once the operator
//! has sent again what stands in the Composer as unsent.

use super::*;
use ferrite_core::prompt_queue::FollowUp;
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

/// Whether the agent comes to the prompt before the crash: folds it in,
/// ends its turn, starts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    GoesOn,
    Never,
}

struct Life {
    agent: Agent,
    then: Then,
    scene: Scene,
    gate: Sender<()>,
    /// What comes after the prompt was asked for has been set going.
    moved_on: bool,
}

impl Life {
    fn set(agent: Agent, then: Then, name: &str) -> Self {
        let dir = scratch(name);
        let _ = std::fs::remove_dir_all(home(&dir));
        let (gate, opens) = mpsc::channel();
        gate.send(()).unwrap();
        let mut scene = Scene::on(serve_agents(dir, Some(Arc::new(Mutex::new(opens)))));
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
        Self { agent, then, scene, gate, moved_on: false }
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
fn lives_through(agent: Agent, then: Then, crash: Crash) {
    let name = format!("prompt-{agent:?}-{then:?}-{crash:?}");
    let (mut untold, mut returned) = (0, 0);
    for steps in 0.. {
        assert!(steps < 200, "it never ends");
        let mut life = Life::set(agent, then, &format!("{name}-{steps}"));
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
        let dir = &life.scene.harness.dir;
        let after = scratch(&format!("{name}-{steps}-after"));
        let _ = std::fs::remove_dir_all(home(&after));
        copy(dir, &after, crash);
        if let Ok(read) = std::fs::read(memory(&home(dir))) {
            std::fs::write(memory(&home(&after)), read).unwrap();
        }
        slow::crash_after(None);

        let again = serve_agents(after.clone(), None);
        let mut window = attach(&again.address);
        window.watch(FIRST, None);
        window.until(|window| window.said(FIRST).iter().any(|block| block.contains(EARLIER)));
        let mut back = Vec::new();
        while let ServerMessage::Reply { ok: Some(Done::Recovered { text, .. }), .. } =
            window.command(1, Op::TakeRecovered { thread: FIRST })
        {
            back.push(text);
        }
        let had = reached(&after);
        println!("PROMPT {agent:?}, {then:?}, {crash:?}, step {steps}: told {told}, reached {had}, given back {}", back.len());
        assert!(back.iter().all(|text| text == TEXT), "{back:?}");
        assert!(had + back.len() <= 1, "step {steps}: the agent has it and the Composer too, or either twice");
        assert!(told || had == 0, "step {steps}: it reached the agent, and the window was not told");
        assert!(!told || had + back.len() == 1, "step {steps}: told, and lost");
        untold += usize::from(!told);
        returned += usize::from(told && had == 0);

        // The operator sends what stands unsent: what came back, or the
        // draft the window kept.
        if had == 0 {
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

/// An id of its own for the prompt sent again.
fn uuid_of(steps: usize) -> String {
    format!("7b2c4d6e-8f01-4123-9456-{steps:012}")
}

macro_rules! lives {
    ($($name:ident: $agent:ident, $then:ident, $crash:ident;)*) => {
        $(#[test] fn $name() { lives_through(Agent::$agent, Then::$then, Crash::$crash); })*
    };
}

lives! {
    a_prompt_to_an_idle_agent_outlives_ferrite: Idle, GoesOn, Killed;
    a_prompt_to_an_idle_agent_outlives_a_power_cut: Idle, GoesOn, PowerCut;
    a_steer_outlives_ferrite: Steered, GoesOn, Killed;
    a_steer_outlives_a_power_cut: Steered, GoesOn, PowerCut;
    a_steer_its_agent_has_not_read_outlives_ferrite: Steered, Never, Killed;
    a_steer_its_agent_has_not_read_outlives_a_power_cut: Steered, Never, PowerCut;
    a_prompt_queued_for_the_turns_end_outlives_ferrite: Queued, GoesOn, Killed;
    a_prompt_queued_for_the_turns_end_outlives_a_power_cut: Queued, GoesOn, PowerCut;
    a_prompt_still_queued_outlives_ferrite: Queued, Never, Killed;
    a_prompt_still_queued_outlives_a_power_cut: Queued, Never, PowerCut;
    a_prompt_to_a_starting_agent_outlives_ferrite: Starting, GoesOn, Killed;
    a_prompt_to_a_starting_agent_outlives_a_power_cut: Starting, GoesOn, PowerCut;
    a_prompt_to_an_agent_that_never_started_outlives_ferrite: Starting, Never, Killed;
    a_prompt_to_an_agent_that_never_started_outlives_a_power_cut: Starting, Never, PowerCut;
    a_prompt_sent_during_a_rewind_outlives_ferrite: Rewinding, GoesOn, Killed;
    a_prompt_sent_during_a_rewind_outlives_a_power_cut: Rewinding, GoesOn, PowerCut;
}

//! A crash at every step of a save: whatever the window or an agent was told
//! by then is there when Ferrite starts again, and whatever the operator had
//! before still is.
//!
//! Each act runs once for every step its writers take (a write, a sync, a
//! rename, or the word that it is done). They all stop at that step; the
//! Store as the drive then holds it is copied, and a Server starts on the
//! copy.

mod prompts;

use super::*;
use ferrite_core::account::AccountId;
use ferrite_core::disk::slow;
use ferrite_core::protocol::{AccountsStep, ProjectAction, Withheld};

/// What the drive holds after the crash.
#[derive(Clone, Copy, Debug)]
enum Crash {
    /// Ferrite died: all it wrote.
    Killed,
    /// The machine lost its power: of each file, what was synced.
    PowerCut,
}

struct Act {
    crash: Crash,
    /// Bring the open Thread to where it is asked, and say what to ask.
    ask: fn(&mut Scene) -> Vec<Op>,
    /// Whether the window or an agent was told that it is done.
    told: fn(&Scene) -> bool,
    /// Whether a Server started after the crash has it.
    kept: fn(&Harness, &mut Window) -> bool,
}

struct Scene {
    harness: Harness,
    window: Window,
    thread: ThreadId,
    provider: doorbell::Sender<SessionEvent>,
    /// Sessions the providers started since the Thread's own.
    started: usize,
    asked: u64,
}

/// The Thread a scene is set with: the first of its Store.
const FIRST: ThreadId = ThreadId::new(1);

const EARLIER: &str = "words from before";

impl Scene {
    fn set(name: &str) -> Self {
        Self::on(start(name), Provider::Claude)
    }

    fn on(harness: Harness, provider: Provider) -> Self {
        let mut window = attach(&harness.address);
        let (thread, provider) = open_on(&mut window, &harness, provider);
        window.watch(thread, None);
        let mut scene = Self { harness, window, thread, provider, started: 0, asked: 10 };
        scene.command(Op::Send { thread, text: "go".into(), prompt_id: None });
        scene.say(EARLIER);
        scene
    }

    fn command(&mut self, op: Op) {
        self.asked += 1;
        let reply = self.window.command(self.asked, op);
        assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    }

    /// The agent says `said` and its turn ends.
    fn say(&mut self, said: &str) {
        let thread = self.thread;
        self.provider.send(text(said)).unwrap();
        self.provider
            .send(SessionEvent::TurnEnded {
                outcome: ferrite_core::TurnOutcome::Completed,
                cost_usd: None,
            })
            .unwrap();
        self.window.until(|window| {
            window.said(thread).iter().any(|block| block.contains(said))
                && window.mirrors.view(thread).is_some_and(|view| !view.working())
        });
    }

    fn receive(&mut self) {
        self.started += self.harness.sessions.try_iter().count();
        while let Ok(message) = self.window.client.messages.try_recv() {
            self.window.receive(message);
        }
    }

    /// Hear all that is told on the strength of the steps taken so far. A
    /// pass answers what it hears before it tells what was saved, so the
    /// second answer comes after all of the first one's pass. A pump that
    /// stopped tells nothing more.
    fn hear_out(&mut self) {
        let pump = self.harness.server.thread().id();
        for id in [9_001, 9_002] {
            let op = Op::Composing { thread: self.thread, unsent: false };
            self.window.client.send(&ClientMessage::Command(Command { id, op })).unwrap();
            let deadline = Instant::now() + PATIENCE;
            while !self.answered(id) && !slow::crashed_on(pump) {
                assert!(Instant::now() < deadline, "the pump stopped answering");
                std::thread::sleep(Duration::from_millis(1));
                self.receive();
            }
        }
    }

    fn answered(&self, asked: u64) -> bool {
        self.window
            .replies
            .iter()
            .any(|reply| matches!(reply, ServerMessage::Reply { id, .. } if *id == asked))
    }

    /// Whether the window has the reply to what was asked last.
    fn replied(&self) -> bool {
        self.answered(self.asked)
    }
}

/// Ask for `act` once for every step of its saving, crash there, and start
/// again on what the drive holds.
fn crash_at_every_step(name: &str, act: Act) {
    let mut untold = 0;
    for steps in 0.. {
        assert!(steps < 200, "it never ends");
        let mut scene = Scene::set(&format!("crash-{name}-{steps}"));
        let ops = (act.ask)(&mut scene);
        Store::open(scene.harness.dir.join("threads")).unwrap().settle_all();
        slow::crash_after(Some(steps));
        for op in ops {
            scene.asked += 1;
            let command = Command { id: scene.asked, op };
            scene.window.client.send(&ClientMessage::Command(command)).unwrap();
        }
        let deadline = Instant::now() + PATIENCE;
        while !slow::crashed() && !(act.told)(&scene) {
            assert!(Instant::now() < deadline, "neither saved nor stopped at step {steps}");
            std::thread::sleep(Duration::from_millis(1));
            scene.receive();
        }
        scene.hear_out();
        let (crashed, told) = (slow::crashed(), (act.told)(&scene));
        let after = scratch(&format!("crash-{name}-{steps}-after"));
        copy(&scene.harness.dir, &after, act.crash);
        slow::crash_after(None);

        let again = serve_in(after, None);
        let mut window = attach(&again.address);
        let thread = scene.thread;
        window.watch(thread, None);
        window.until(|window| window.said(thread).iter().any(|block| block.contains(EARLIER)));
        let kept = (act.kept)(&again, &mut window);
        println!("CRASH {name} step {steps}: told {told}, kept {kept}");
        assert!(kept || !told, "{name}: told at step {steps}, and lost");
        untold += usize::from(!told);

        // The disk goes on: so does the act.
        let deadline = Instant::now() + PATIENCE;
        while !(act.told)(&scene) {
            assert!(Instant::now() < deadline, "it was not told after step {steps}");
            std::thread::sleep(Duration::from_millis(1));
            scene.receive();
        }
        if !crashed {
            assert!(untold >= 2, "{name}: it was told before anything was saved");
            return;
        }
    }
}

/// The Store and the settings at `from`, as `crash` leaves them. A
/// repository is git's to sync.
fn copy(from: &Path, to: &Path, crash: Crash) {
    let crash = if from.join(".git").exists() { Crash::Killed } else { crash };
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (path, to) = (entry.path(), to.join(entry.file_name()));
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy(&path, &to, crash);
        } else if entry.file_name() != ".lock" && kind.is_file() {
            // Gone meanwhile: the temporary of a save that went on.
            let left = match crash {
                Crash::PowerCut => slow::kept(&path),
                Crash::Killed => std::fs::read(&path),
            };
            let Ok(bytes) = left else { continue };
            std::fs::write(&to, bytes).unwrap();
        }
    }
}

/// The window's reply names the new Thread, and its agent starts, only once
/// a power cut cannot take the Thread.
#[test]
fn a_new_thread_outlives_a_power_cut_once_it_is_told() {
    crash_at_every_step(
        "new",
        Act {
            crash: Crash::PowerCut,
            ask: |scene| {
                let checkout = scene.harness.dir.join("elsewhere");
                std::fs::create_dir(&checkout).unwrap();
                vec![Op::Open { provider: Provider::Claude, workspace: WireChoice::Main { checkout } }]
            },
            told: |scene| scene.replied() || scene.started > 0,
            kept: |harness, window| {
                let checkout = harness.dir.clone();
                let another = Op::Open { provider: Provider::Claude, workspace: WireChoice::Main { checkout } };
                let opened = window.command(1, another);
                window.mirrors.view(ThreadId::new(2)).is_some()
                    && matches!(opened, ServerMessage::Reply { error: None, .. })
            },
        },
    );
}

/// What a rewind took off the conversation does not come back once the
/// window shows it gone, or the agent hears the next prompt.
#[test]
fn a_rewind_outlives_a_power_cut_once_it_is_told() {
    const PROMPT: &str = "0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12";
    const DROPPED: &str = "not this";
    // The Notice of the rewind names it too.
    fn shows_dropped(said: &[String]) -> bool {
        said.iter().any(|block| block.contains(DROPPED) && !block.contains("rewound to before"))
    }
    crash_at_every_step(
        "rewind",
        Act {
            crash: Crash::PowerCut,
            ask: |scene| {
                let thread = scene.thread;
                scene.command(Op::Send { thread, text: DROPPED.into(), prompt_id: Some(PROMPT.into()) });
                scene.say("done");
                vec![
                    Op::Rewind { thread, prompt: PROMPT.into(), files: false, edit: false },
                    Op::Send { thread, text: "after".into(), prompt_id: None },
                ]
            },
            told: |scene| {
                !shows_dropped(&scene.window.said(scene.thread))
                    || scene.harness.told.lock().unwrap().prompts.iter().any(|prompt| prompt == "after")
            },
            kept: |_, window| {
                !shows_dropped(&window.said(FIRST))
            },
        },
    );
}

/// The Thread is its new agent's once the window shows it is.
#[test]
fn a_handover_outlives_ferrite_once_it_is_told() {
    crash_at_every_step(
        "handover",
        Act {
            crash: Crash::Killed,
            ask: |scene| {
                vec![Op::SetProvider { thread: scene.thread, provider: Provider::Codex, model: None }]
            },
            told: |scene| provider(&scene.window, scene.thread) == Some(Provider::Codex),
            kept: |_, window| provider(window, FIRST) == Some(Provider::Codex),
        },
    );
}

/// A Task is on the board after a power cut once the window hears of it or
/// its Worker starts.
#[test]
fn a_task_outlives_a_power_cut_once_it_is_told() {
    crash_at_every_step(
        "task",
        Act {
            crash: Crash::PowerCut,
            ask: |scene| {
                let project = opened_project(scene);
                vec![Op::Task {
                    action: ferrite_core::protocol::TaskAction::Start {
                        project,
                        instructions: "Rename the config key".into(),
                        request: Some("ask".into()),
                        workflow: None,
                        pr: None,
                    },
                }]
            },
            told: |scene| scene.replied() || scene.started > 0,
            kept: |harness, _| {
                let listed = call(harness).answer("t", "task.list", serde_json::json!({}));
                listed["result"]["tasks"].as_array().is_some_and(|tasks| tasks.len() == 1)
            },
        },
    );
}

/// A Project keeps the name the window was told it has.
#[test]
fn a_projects_name_outlives_a_power_cut_once_it_is_told() {
    crash_at_every_step(
        "project",
        Act {
            crash: Crash::PowerCut,
            ask: |scene| vec![Op::Project {
                action: ProjectAction::Rename { project: opened_project(scene), title: "Renamed".into() },
            }],
            told: Scene::replied,
            kept: |harness, _| {
                let listed = call(harness).answer("l", "project.list", serde_json::json!({}));
                listed.to_string().contains("Renamed")
            },
        },
    );
}

/// An account held on this computer is there with its token once the window
/// was told it is.
#[test]
fn an_account_outlives_a_power_cut_once_it_is_told() {
    const TOKEN: &str = "not-a-real-token";
    crash_at_every_step(
        "account",
        Act {
            crash: Crash::PowerCut,
            ask: |_| vec![Op::Accounts {
                step: AccountsStep::Put {
                    id: AccountId::new("work"),
                    provider: Provider::Claude,
                    label: Default::default(),
                    made_ms: 1,
                    token: Withheld::new(TOKEN),
                    changed_ms: None,
                    endpoint: None,
                },
            }],
            told: Scene::replied,
            kept: |_, window| {
                let taken = window.command(1, Op::Accounts { step: AccountsStep::Take { id: AccountId::new("work") } });
                matches!(&taken, ServerMessage::Reply { ok: Some(Done::AccountToken { token, .. }), .. } if token.reveal() == TOKEN)
            },
        },
    );
}

/// The disk takes no new Thread: the window that asked hears why and is
/// shown none, no agent starts, and the open Thread goes on.
#[test]
fn a_thread_the_disk_refuses_is_reported_and_leaves_nothing() {
    let mut scene = Scene::set("refused");
    let store = scene.harness.dir.join("threads");
    let taken = store.join("2");
    std::fs::write(&taken, "in the way").unwrap();
    let checkout = scene.harness.dir.clone();
    let open = Op::Open { provider: Provider::Claude, workspace: WireChoice::Main { checkout } };
    let reply = scene.window.command(1, open);
    let ServerMessage::Reply { error: Some(error), .. } = &reply else {
        panic!("not refused: {reply:?}");
    };
    assert!(!error.message.is_empty());
    let thread = scene.thread;
    scene.command(Op::Send { thread, text: "go on".into(), prompt_id: None });
    scene.say("as before");
    scene.receive();
    assert_eq!(scene.started, 0, "no agent started");
    // What is open is told apart from what is said: either may come first.
    scene.window.until(|window| window.mirrors.view(ThreadId::new(2)).is_none());
    std::fs::remove_file(&taken).unwrap();
    let checkout = scene.harness.dir.clone();
    scene.command(Op::Open { provider: Provider::Claude, workspace: WireChoice::Main { checkout } });
}

/// What is asked of a Thread while it is read to open waits for it, in the
/// order it was asked, and an act on another Thread does not.
#[test]
fn what_is_asked_of_an_opening_thread_waits_in_order() {
    let mut scene = Scene::set("opening");
    let thread = scene.thread;
    let checkout = scene.harness.dir.clone();
    scene.command(Op::Open { provider: Provider::Claude, workspace: WireChoice::Main { checkout } });
    let beside = ThreadId::new(2);
    scene.command(Op::Park { thread });
    Store::open(scene.harness.dir.join("threads")).unwrap().settle_all();
    slow::delay(Duration::from_millis(400));
    let asked = [
        (101, Op::Revive { thread }),
        (102, Op::Rename { thread, title: "Renamed".into() }),
        (103, Op::Send { thread, text: "then this".into(), prompt_id: None }),
        (104, Op::Interrupt { thread: beside }),
    ];
    for (id, op) in asked {
        scene.window.client.send(&ClientMessage::Command(Command { id, op })).unwrap();
    }
    scene.window.until(|window| window.replies.len() == 4);
    scene.window.watch(thread, None);
    slow::delay(Duration::ZERO);
    let answered = |id| {
        scene.window.replies.iter().position(
            |reply| matches!(reply, ServerMessage::Reply { id: got, error: None, .. } if *got == id),
        )
    };
    assert_eq!(answered(104), Some(0), "the other Thread did not wait");
    assert_eq!(answered(101), Some(1), "the rest waits until the Thread is open");
    assert!(answered(102).is_some() && answered(103).is_some());
    scene.window.until(|window| {
        window.said(thread).iter().any(|block| block.contains("then this"))
    });
    let prompts = scene.harness.told.lock().unwrap().prompts.clone();
    assert_eq!(prompts, ["go", "then this"]);
    let store = Store::open(scene.harness.dir.join("threads")).unwrap();
    store.settle_all();
    let log = std::fs::read_to_string(store.dir().join("1").join("log.jsonl")).unwrap();
    assert!(log.find("Renamed") < log.find("then this"), "{log}");
}

fn opened_project(scene: &Scene) -> ferrite_core::project::ProjectId {
    let repo = repo_in(&scene.harness.dir);
    let opened = call(&scene.harness).answer("p", "project.open", serde_json::json!({ "cwd": repo }));
    let project = opened["result"]["project"]["id"].as_str().expect("the Project opens");
    serde_json::from_value(project.parse::<u64>().unwrap().into()).unwrap()
}

fn provider(window: &Window, thread: ThreadId) -> Option<Provider> {
    window.mirrors.view(thread).map(|view| view.provider())
}

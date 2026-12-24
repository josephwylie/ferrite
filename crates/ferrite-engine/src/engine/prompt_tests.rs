//! What becomes of the operator's prompts when their disk is slow or
//! refuses them, when their Session is gone, and when its provider cannot
//! say what it read: each is with an agent once, or in front of the
//! operator, never in neither.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use super::disk_tests::{scratch, until, until_shown};
use super::*;
use ferrite_core::disk::slow;
use ferrite_core::QueueEvent;

/// What every agent heard, in order, and whether one can start.
#[derive(Clone, Default)]
struct Agents {
    heard: Arc<Mutex<Vec<String>>>,
    cannot_start: Arc<AtomicBool>,
    started: Arc<Mutex<Vec<mpsc::Sender<SessionEvent>>>>,
    /// What each was asked to take out of its own queue.
    dropped: Arc<Mutex<Vec<String>>>,
}

struct Agent {
    events: mpsc::Receiver<SessionEvent>,
    heard: Arc<Mutex<Vec<String>>>,
    dropped: Arc<Mutex<Vec<String>>>,
}

impl Session for Agent {
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.events
    }
    fn send(&mut self, text: &str) -> io::Result<()> {
        self.heard.lock().unwrap().push(text.into());
        Ok(())
    }
    fn enqueue(&mut self, _: &str, text: &str) -> io::Result<()> {
        self.send(text)
    }
    fn cancel_queued(&mut self, id: &str) -> io::Result<()> {
        self.dropped.lock().unwrap().push(id.into());
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn respond_to_decision(&mut self, _: &str, _: DecisionAnswer) -> io::Result<()> {
        Ok(())
    }
}

impl Spawner for Agents {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        if self.cannot_start.load(Ordering::SeqCst) {
            return Err(io::Error::other("codex is not installed"));
        }
        let (said, events) = mpsc::channel();
        self.started.lock().unwrap().push(said);
        Ok(Box::new(Agent { events, heard: self.heard.clone(), dropped: self.dropped.clone() }))
    }
}

const FIRST: &str = "3f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const SECOND: &str = "4f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const THIRD: &str = "5f2b8c1e-5d4a-4c6b-9e7f-0a1b2c3d4e5f";
const CONVERSATION: &str = "conversation-1";

struct Scene {
    engine: Engine,
    thread: ThreadId,
    store: Store,
    agents: Agents,
}

impl Scene {
    /// A Thread on `provider`, its agent at rest on `CONVERSATION`, in a
    /// home of its own.
    fn set(name: &str, provider: Provider) -> Self {
        let dir = scratch(name);
        std::env::set_var("HOME", &dir);
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        let (store, agents) = (Store::open(dir.join("threads")).unwrap(), Agents::default());
        let mut engine = Engine::try_new(store.clone(), Box::new(agents.clone())).unwrap();
        let main = WorkspaceChoice::Main { checkout: dir };
        let thread = engine.saved(io::Error::other, |engine| engine.open(provider, main)).unwrap();
        let mut scene = Self { engine, thread, store, agents };
        scene.say(SessionEvent::Init { session_id: CONVERSATION.into(), model: "a-model".into() });
        scene.until("the agent never named its conversation", |scene| scene.state().resume_said);
        scene
    }

    /// The same, with a turn running.
    fn working(name: &str, provider: Provider) -> Self {
        let mut scene = Self::set(name, provider);
        let _ = scene.engine.send(scene.thread, "work".into());
        scene.say(SessionEvent::TextDelta { text: "working".into() });
        until_shown(&mut scene.engine, scene.thread, "working");
        scene
    }

    /// Another Ferrite on the Store, once this one died.
    fn dies(self) -> Self {
        let Self { mut engine, thread, store, agents } = self;
        engine.threads.get_mut(&thread).unwrap().writer.write_now().unwrap();
        std::mem::forget(engine);
        let dir = store.dir().to_path_buf();
        let next = dir.join("after");
        std::fs::create_dir_all(next.join(thread.to_string())).unwrap();
        let log = |dir: &Path| dir.join(thread.to_string()).join("log.jsonl");
        std::fs::copy(log(&dir), log(&next)).unwrap();
        let store = Store::open(next).unwrap();
        let engine = Engine::try_new(store.clone(), Box::new(agents.clone())).unwrap();
        Self { engine, thread, store, agents }
    }

    fn reopen(&mut self) {
        let thread = self.thread;
        self.engine.saved(|why| why, |engine| engine.revive(thread, None).map_err(|error| error.to_string())).unwrap();
    }

    fn state(&self) -> &Thread {
        &self.engine.threads[&self.thread]
    }

    fn say(&self, event: SessionEvent) {
        self.agents.started.lock().unwrap().last().unwrap().send(event).unwrap();
    }

    /// One pass of a Server's pump, which may not wait for the disk.
    fn pass(&mut self) {
        let _pump = ferrite_core::disk::pump::serving();
        self.engine.settle_saves();
        self.engine.pump();
    }

    fn until(&mut self, never: &str, met: impl Fn(&Self) -> bool) {
        until(
            || {
                self.pass();
                met(self)
            },
            never,
        );
    }

    /// Send a prompt: what its sender is told, once it is.
    fn send(&mut self, text: &str, id: &str) -> Receipt {
        let documents = self.store.documents().clone();
        let sent = documents.owing(|| Ok::<_, String>(self.engine.send_as(self.thread, text.into(), Some(id))));
        sent.split(|why| why).0.pop().expect("it is told")
    }

    fn queue(&mut self, text: &str, id: &str, follow_up: FollowUp) {
        let thread = self.thread;
        let queued = self.engine.saved(|_| (), |engine| {
            engine.queue_as(thread, text.into(), Some(id), follow_up).then_some(()).ok_or(())
        });
        queued.unwrap();
    }

    /// Send one into the running turn, and wait for no disk.
    fn steer(&mut self, text: &str, id: &str) -> Receipt {
        let documents = self.store.documents().clone();
        let follow_up = FollowUp::Steer;
        let sent = documents.owing(|| Ok::<_, String>(self.engine.queue_as(self.thread, text.into(), Some(id), follow_up)));
        sent.split(|why| why).0.pop().expect("it is told")
    }

    fn codex(&self, says: QueueEvent) {
        self.say(SessionEvent::Queue(says));
    }

    /// The prompts its log calls history.
    fn logged(&mut self) -> Vec<String> {
        let thread = self.thread;
        self.engine.threads.get_mut(&thread).unwrap().writer.write_now().unwrap();
        self.store.load(thread).unwrap().prompt_texts()
    }

    fn heard(&self) -> Vec<String> {
        self.agents.heard.lock().unwrap().clone()
    }

    /// What a window takes for its Composer.
    fn given_back(&mut self) -> Vec<String> {
        let thread = self.thread;
        std::iter::from_fn(|| self.engine.take_retrieved_prompt(thread)).map(|(text, _)| text).collect()
    }

    /// Whether the transcript says `words`.
    fn says(&self, words: &str) -> bool {
        format!("{:?}", self.state().transcript().blocks()).contains(words)
    }

    fn shown_queued(&self) -> Vec<String> {
        self.engine.thread(self.thread).unwrap().queue().into_iter().map(|item| item.text).collect()
    }
}

fn queued(id: &str, client_id: &str, text: &str) -> ferrite_core::QueuedPrompt {
    ferrite_core::QueuedPrompt { id: id.into(), client_id: client_id.into(), text: text.into() }
}

/// Escape while a prompt is on its way to the disk stops it: whoever sent it
/// hears so at once and has it still, and no agent hears it once the disk
/// has it.
#[test]
fn a_prompt_escape_took_back_during_its_save_is_not_sent() {
    let mut scene = Scene::set("prompt-escape", Provider::Claude);
    slow::crash_after(Some(0));
    let asked = scene.send("stop this", FIRST);
    scene.engine.interrupt(scene.thread);
    assert_eq!(asked.poll(), Some(Err("it was stopped before it was sent".into())));
    slow::crash_after(None);
    scene.until("its save never ended", |scene| !scene.state().native_queue.saves());
    assert_eq!(scene.heard(), Vec::<String>::new());
    let mut scene = scene.dies();
    scene.reopen();
    assert_eq!(scene.given_back(), Vec::<String>::new(), "the window has it");
}

/// Escape stops a turn while the disk still saves what steers it: that is
/// what the operator wants done next. Codex takes the steer once it is saved
/// and drops it with the turn, so it goes out again, as a turn of its own.
#[test]
fn escape_during_a_turn_keeps_what_waits_behind_it() {
    let mut scene = Scene::working("prompt-escape-turn", Provider::Codex);
    slow::crash_after(Some(0));
    let _asked = scene.steer("next", FIRST);
    scene.engine.interrupt(scene.thread);
    assert_eq!(scene.shown_queued(), ["next"]);
    assert_eq!(scene.given_back(), Vec::<String>::new());
    slow::crash_after(None);
    scene.until("Codex never got it", |scene| scene.heard().len() == 2);
    scene.codex(QueueEvent::Accepted(queued(&format!("steer:{FIRST}"), FIRST, "next")));
    scene.say(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Interrupted, cost_usd: None });
    scene.until("it stayed with a turn that is over", |scene| scene.heard().len() == 3);
    assert_eq!(scene.heard(), ["work", "next", "next"]);
    scene.pass();
    assert_eq!(scene.shown_queued(), Vec::<String>::new());
    assert_eq!(scene.logged(), ["work", "next"], "it is history once");
}

/// A disk that takes a prompt's line and never syncs it: after 30 s whoever
/// sent it hears why and has it still, no agent gets it, and once the disk
/// is well again nothing of it is left to come back.
#[test]
fn a_prompt_the_disk_never_saves_is_refused_in_time() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let mut scene = Scene::set("prompt-never-saved", Provider::Claude);
    scene.store.faults().fail_sync.store(true, Ordering::SeqCst);
    let told = scene.send("keep me", FIRST);
    for _ in 0..20 {
        scene.pass();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(told.poll(), None, "the disk may still save it");
    clock.advance(Duration::from_secs(29));
    scene.pass();
    assert_eq!(told.poll(), None);
    clock.advance(Duration::from_secs(1));
    scene.pass();
    let why = told.poll().expect("told within the bound").unwrap_err();
    assert!(why.contains("30 s"), "{why}");
    assert_eq!(scene.given_back(), Vec::<String>::new(), "its sender has it, not the Composer twice");

    scene.store.faults().fail_sync.store(false, Ordering::SeqCst);
    scene.store.flush().unwrap();
    scene.pass();
    assert_eq!(scene.heard(), Vec::<String>::new());
    let mut scene = scene.dies();
    scene.reopen();
    assert_eq!(scene.given_back(), Vec::<String>::new());
}

/// One the disk had, whose way to its agent it then does not save, goes
/// back to the Composer, and the operator hears why.
#[test]
fn a_waiting_prompt_the_disk_does_not_let_go_comes_back_in_time() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let mut scene = Scene::working("prompt-never-handed", Provider::Claude);
    scene.queue("after this", FIRST, FollowUp::Queue);
    scene.store.faults().fail_sync.store(true, Ordering::SeqCst);
    scene.say(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None });
    scene.until("it never went on its way", |scene| scene.state().native_queue.waits_for_session());
    scene.pass();
    clock.advance(Duration::from_secs(30));
    scene.pass();
    assert_eq!(scene.given_back(), ["after this"]);
    assert!(scene.says("was not sent, and is back in the Composer"));
    assert_eq!(scene.heard(), ["work"]);
    scene.store.faults().fail_sync.store(false, Ordering::SeqCst);
}

/// A prompt Codex holds for its next turn, and then no Codex to ask: it is
/// in the queue until that is known, then in the Composer, and the operator
/// hears that Codex may have it.
#[test]
fn a_prompt_codex_holds_is_given_back_when_codex_cannot_start() {
    let mut scene = Scene::working("prompt-codex-gone", Provider::Codex);
    scene.queue("then test it", FIRST, FollowUp::Steer);
    scene.until("Codex never got it", |scene| scene.heard().len() == 2);
    let mut scene = scene.dies();
    scene.agents.cannot_start.store(true, Ordering::SeqCst);
    scene.reopen();
    assert_eq!(scene.given_back(), ["then test it"]);
    assert!(scene.says("the agent may already have it"));
    assert_eq!(scene.shown_queued(), Vec::<String>::new());
}

/// The same with a Codex that starts and cannot list its queue; the prompt
/// is shown until it says so.
#[test]
fn a_prompt_codex_holds_is_given_back_when_its_queue_cannot_be_read() {
    let mut scene = Scene::working("prompt-codex-unlisted", Provider::Codex);
    scene.queue("then test it", FIRST, FollowUp::Steer);
    scene.until("Codex never got it", |scene| scene.heard().len() == 2);
    let mut scene = scene.dies();
    scene.reopen();
    assert_eq!(scene.shown_queued(), ["then test it"]);
    assert_eq!(scene.given_back(), Vec::<String>::new());
    scene.say(SessionEvent::Queue(QueueEvent::Unlisted { error: "no answer".into() }));
    scene.until("it stayed where nobody has it", |scene| scene.shown_queued().is_empty());
    assert_eq!(scene.given_back(), ["then test it"]);
    assert!(scene.says("the agent may already have it"));
}

/// One no agent was handed comes back with no such warning, whatever its
/// provider, and starts no agent.
#[test]
fn a_prompt_no_agent_was_handed_comes_back_as_unsent() {
    for provider in [Provider::Claude, Provider::Codex, Provider::Grok, Provider::Gemini] {
        let mut scene = Scene::working(&format!("prompt-unsent-{provider:?}"), provider);
        scene.queue("one", FIRST, FollowUp::Queue);
        scene.queue("two", SECOND, FollowUp::Queue);
        let mut scene = scene.dies();
        scene.agents.cannot_start.store(true, Ordering::SeqCst);
        scene.reopen();
        assert_eq!(scene.given_back(), ["one", "two"], "{provider:?}: in the order they were sent");
        assert!(!scene.says("may already have"), "{provider:?}");
        assert!(!scene.says("could not start"), "{provider:?}");
    }
}

/// Grok and Antigravity keep no record of what they read: what one was
/// handed comes back, said to be with the agent perhaps.
#[test]
fn a_prompt_nobody_can_say_was_read_comes_back_with_a_warning() {
    for provider in [Provider::Grok, Provider::Gemini] {
        let mut scene = Scene::working(&format!("prompt-unknown-{provider:?}"), provider);
        scene.queue("one", FIRST, FollowUp::Steer);
        scene.queue("two", SECOND, FollowUp::Queue);
        let before = scene.heard().len();
        scene.until("it was never handed over", |scene| scene.heard().len() >= before.max(2));
        let mut scene = scene.dies();
        scene.reopen();
        assert_eq!(scene.given_back(), ["one", "two"], "{provider:?}");
        assert!(scene.says("the agent may already have it: "), "{provider:?}");
    }
}

/// Two steers Claude was handed, and its record of the conversation, under
/// `CLAUDE_CONFIG_DIR`, with a line a power cut left no text and one that
/// says it read the first.
fn steered_with_a_damaged_record(name: &str) -> Scene {
    let mut scene = Scene::working(name, Provider::Claude);
    scene.queue("read", FIRST, FollowUp::Steer);
    scene.queue("perhaps", SECOND, FollowUp::Steer);
    scene.until("Claude never got them", |scene| scene.heard().len() == 3);
    let config = scene.store.dir().with_file_name("elsewhere");
    let project = config.join("projects").join("C--repo");
    std::fs::create_dir_all(&project).unwrap();
    let mut record = b"\xff\x00\xfe\n".to_vec();
    record.extend(format!(r#"{{"type":"user","uuid":"{FIRST}","message":{{"role":"user","content":"read"}}}}"#).bytes());
    std::fs::write(project.join(format!("{CONVERSATION}.jsonl")), record).unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", config);
    scene
}

fn is_settled_by_the_record(scene: &mut Scene) {
    scene.until("nobody read what Claude read", |scene| scene.shown_queued().is_empty());
    assert_eq!(scene.given_back(), ["perhaps"]);
    assert!(scene.says("may already have it: part of Claude's own record"));
    let thread = scene.thread;
    scene.engine.threads.get_mut(&thread).unwrap().writer.write_now().unwrap();
    assert_eq!(scene.store.load(thread).unwrap().prompt_texts(), ["work", "read"], "what it read is history");
}

/// Claude ends with two steers it never said it read: its record says which
/// it did, read off the pump, and until then they stand in the queue.
#[test]
fn a_claude_that_ends_leaves_its_steers_to_its_record() {
    let mut scene = steered_with_a_damaged_record("prompt-claude-ends");
    scene.say(SessionEvent::Closed { reason: "exited".into() });
    is_settled_by_the_record(&mut scene);
}

/// The same for the next Ferrite, after a crash.
#[test]
fn a_crash_leaves_claudes_steers_to_its_record() {
    let mut scene = steered_with_a_damaged_record("prompt-claude-crash").dies();
    scene.reopen();
    is_settled_by_the_record(&mut scene);
}

/// Claude's record, on a disk that does not answer: after 30 s nobody can
/// say what Claude read, and the operator has both back with a warning.
#[test]
fn a_record_that_cannot_be_read_in_time_gives_its_prompts_back() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let mut scene = steered_with_a_damaged_record("prompt-claude-unread");
    slow::stop_reads(true);
    scene.say(SessionEvent::Closed { reason: "exited".into() });
    scene.until("it never ended", |scene| scene.state().session.is_none());
    clock.advance(Duration::from_secs(29));
    scene.pass();
    assert_eq!(scene.shown_queued().len(), 2, "the disk may still say");
    clock.advance(Duration::from_secs(1));
    scene.pass();
    assert_eq!(scene.given_back(), ["read", "perhaps"]);
    assert!(scene.says("may already have it: "));
    slow::stop_reads(false);
}

/// The Thread goes on to Codex while Claude's record is still read: what
/// Codex says of its own queue says nothing of what Claude was handed.
#[test]
fn codex_says_nothing_of_what_claude_was_handed() {
    let mut scene = steered_with_a_damaged_record("prompt-two-agents");
    slow::stop_reads(true);
    scene.say(SessionEvent::Closed { reason: "exited".into() });
    scene.until("it never ended", |scene| scene.state().session.is_none());
    let codex = ProviderChoice { provider: Provider::Codex, model: None };
    scene.engine.set_provider(scene.thread, codex).unwrap();
    scene.until("it never went to Codex", |scene| scene.state().provider == Provider::Codex);
    let _asked = scene.send("go on", THIRD);
    scene.until("Codex never started", |scene| scene.agents.started.lock().unwrap().len() == 2);
    scene.say(SessionEvent::Init { session_id: "conversation-2".into(), model: "a-model".into() });
    scene.codex(QueueEvent::Snapshot(Vec::new()));
    scene.until("Codex was never heard", |scene| scene.state().resume.as_deref() == Some("conversation-2"));
    scene.pass();
    assert_eq!(scene.given_back(), Vec::<String>::new(), "only Claude's record can say");
    slow::stop_reads(false);
    scene.until("nobody read what Claude read", |scene| scene.heard().len() == 4);
    assert_eq!(scene.given_back(), ["perhaps"]);
    assert_eq!(scene.logged(), ["work", "read", "go on"]);
}

/// A prompt in Codex's own queue, let go of while Codex was gone: taken into
/// a Composer or dropped, here or by the Ferrite before this one. Codex
/// still lists it, and is to run it for nobody.
#[test]
fn a_prompt_let_go_while_codex_was_gone_is_dropped_there() {
    for (restore, dies) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut scene = Scene::working(&format!("prompt-let-go-{restore}-{dies}"), Provider::Codex);
        scene.queue("then test it", FIRST, FollowUp::Steer);
        scene.until("Codex never got it", |scene| scene.heard().len() == 2);
        scene.say(SessionEvent::Closed { reason: "exited".into() });
        scene.until("it never ended", |scene| scene.state().session.is_none());
        scene.engine.cancel_queued(scene.thread, Some(FIRST), restore);
        assert_eq!(scene.given_back().len(), usize::from(restore));
        scene.pass();
        if dies {
            scene = scene.dies();
            scene.reopen();
        }
        assert_eq!(scene.shown_queued(), Vec::<String>::new());
        assert_eq!(scene.given_back(), Vec::<String>::new(), "{restore} {dies}");
        let _asked = scene.send("something else", SECOND);
        scene.until("Codex never started", |scene| scene.agents.started.lock().unwrap().len() == 2);
        scene.say(SessionEvent::Init { session_id: CONVERSATION.into(), model: "a-model".into() });
        scene.codex(QueueEvent::Snapshot(vec![queued("native", FIRST, "then test it")]));
        scene.until("Codex kept it", |scene| !scene.agents.dropped.lock().unwrap().is_empty());
        scene.codex(QueueEvent::Snapshot(vec![queued("native", FIRST, "then test it")]));
        scene.pass();
        assert_eq!(*scene.agents.dropped.lock().unwrap(), ["native"], "asked once");
        assert!(!scene.shown_queued().contains(&"then test it".into()));
        scene.codex(QueueEvent::Cancelled { id: "native".into(), cancelled: true, error: None });
        scene.codex(QueueEvent::Snapshot(Vec::new()));
        scene.pass();
        assert_eq!(scene.given_back(), Vec::<String>::new());
        assert!(!scene.says("could not be cancelled"));
    }
}

/// Two prompts sent one behind the other to an agent that can take them: the
/// second says whom it goes to in its own held line, so it costs one sync
/// as the first does.
#[test]
fn a_prompt_behind_another_in_its_save_costs_one_line() {
    let mut scene = Scene::set("prompt-one-line", Provider::Claude);
    slow::crash_after(Some(0));
    let _asked = [scene.send("one", FIRST), scene.send("two", SECOND)];
    slow::crash_after(None);
    scene.until("they never went out", |scene| scene.heard().len() == 2);
    assert_eq!(scene.heard(), ["one", "two"]);
    scene.logged();
    let log = std::fs::read_to_string(scene.store.dir().join(scene.thread.to_string()).join("log.jsonl")).unwrap();
    assert_eq!(log.matches("prompt_handed").count(), 0);
}

/// A prompt on its way to the disk for one agent, when the Thread goes to
/// another: it goes to that one, once, and what the first may still have
/// refuses the switch.
#[test]
fn a_prompt_sent_before_a_provider_switch_goes_to_the_new_agent() {
    let mut scene = Scene::set("prompt-switch", Provider::Claude);
    let codex = || ProviderChoice { provider: Provider::Codex, model: None };
    slow::crash_after(Some(0));
    let _told = scene.send("for either", FIRST);
    scene.engine.set_provider(scene.thread, codex()).unwrap();
    slow::crash_after(None);
    scene.until("it never went out", |scene| scene.heard().len() == 1);
    assert_eq!(scene.state().provider, Provider::Codex);
    assert_eq!(scene.agents.started.lock().unwrap().len(), 2);

    scene.queue("steer", SECOND, FollowUp::Steer);
    let claude = ProviderChoice { provider: Provider::Claude, model: None };
    assert!(matches!(scene.engine.set_provider(scene.thread, claude), Err(ProvisionError::Busy)));
    let mut scene = scene.dies();
    scene.agents.cannot_start.store(true, Ordering::SeqCst);
    scene.reopen();
    assert_eq!(scene.given_back(), ["steer"], "the first is history");
}

/// A Thread parked while its prompt is on its way to the disk: whoever sent
/// it is told only once the disk has it, and it is there when the Thread
/// opens again.
#[test]
fn a_prompt_outlives_a_park_during_its_save() {
    let mut scene = Scene::set("prompt-parked", Provider::Claude);
    slow::crash_after(Some(0));
    let told = scene.send("remember me", FIRST);
    scene.engine.park(scene.thread).unwrap();
    scene.pass();
    assert_eq!(told.poll(), None, "the disk does not have it");
    slow::crash_after(None);
    until(
        || {
            scene.engine.settle_saves();
            told.poll().is_some()
        },
        "never told",
    );
    assert_eq!(told.poll(), Some(Ok(())));
    scene.reopen();
    scene.until("it never came back", |scene| scene.state().native_queue.recovered().next().is_some());
    assert_eq!(scene.given_back(), ["remember me"]);
    assert_eq!(scene.heard(), Vec::<String>::new());
}

/// A Thread deleted during the save takes its prompt with it, and whoever
/// sent that hears an answer all the same.
#[test]
fn a_delete_during_a_prompts_save_answers_its_sender() {
    let mut scene = Scene::set("prompt-deleted", Provider::Claude);
    slow::crash_after(Some(0));
    let told = scene.send("too late", FIRST);
    scene.engine.delete(scene.thread).unwrap();
    slow::crash_after(None);
    until(
        || {
            scene.engine.settle_saves();
            told.poll().is_some()
        },
        "never told",
    );
    assert_eq!(scene.heard(), Vec::<String>::new());
}

/// A long Thread from before a prompt was a line in the log opens at its
/// newest page, its queue moved into its log. What no agent read comes back
/// once, however often a Ferrite died before a window took it.
#[test]
fn prompts_queued_before_an_update_come_back_once_in_a_thread_opened_by_its_newest_page() {
    let dir = scratch("prompt-schema-20").join("threads");
    let thread = ThreadId::new(4);
    let home = dir.join(thread.to_string());
    std::fs::create_dir_all(&home).unwrap();
    let header = r#"{"schema":20,"provider":"claude","workspace":null,"session_project_root":null,"model":null,"project_id":null,"title":null,"effort":null}"#;
    let mut log = format!("{header}\n");
    for turn in 0..200 {
        let words = "w".repeat(10_000);
        log += &format!("{{\"type\":\"prompt\",\"text\":\"turn {turn}\"}}\n{{\"type\":\"text\",\"text\":\"{words}\"}}\n");
        log += "{\"type\":\"turn_ended\",\"outcome\":\"completed\",\"cost_usd\":null}\n";
    }
    std::fs::write(home.join("log.jsonl"), log).unwrap();
    let queue = format!(
        r#"{{"pending":{{"{FIRST}":"handed over"}},"after_turn":[{{"id":"{SECOND}","text":"after the turn"}}],"recovered":[["came back",false]]}}"#
    );
    std::fs::write(home.join("queue.json"), queue).unwrap();
    let store = Store::open(&dir).unwrap();
    let agents = Agents::default();
    let engine = Engine::try_new(store.clone(), Box::new(agents.clone())).unwrap();
    let mut scene = Scene { engine, thread, store, agents };
    scene.reopen();
    assert!(!home.join("queue.json").exists());
    assert!(scene.says("turn 199\"") && !scene.says("turn 0\""), "its newest page alone is here");

    let mut scene = scene.dies();
    scene.reopen();
    scene.until("what was read is never known", |scene| scene.shown_queued().is_empty());
    let mut back = scene.given_back();
    back.sort();
    assert_eq!(back, ["after the turn", "came back", "handed over"]);
    scene.pass();
    let mut scene = scene.dies();
    scene.reopen();
    assert_eq!(scene.given_back(), Vec::<String>::new());
    assert_eq!(scene.heard(), Vec::<String>::new());
}

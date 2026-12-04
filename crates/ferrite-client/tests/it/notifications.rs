//! Notifications through the Cockpit's public Interface: scripted Sessions
//! for the rules, and the committed Claude and Codex captures — replayed
//! through the real adapters — for the providers' own signals.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use ferrite_core::activity::{
    ActivityEvent, AgentInfo, AgentKey, AgentStatus, ExecutionEvent, Subject, TranscriptCoverage,
};
use ferrite_client::cockpit::{Cockpit, SpawnRequest, Spawner};
use ferrite_core::progress::{Phase, ProgressEvent};
use ferrite_engine::providers::{ClaudeConfig, ClaudeSession, CodexConfig, CodexSession, Session};
use ferrite_core::roster::PaneIdentity;
use ferrite_core::checkout::WorkspaceChoice;
use ferrite_core::provider::Provider;
use ferrite_core::transcript::Body;
use ferrite_engine::store::Store;
use ferrite_core::{DecisionAnswer, MachineId, SessionEvent, ThreadKey, TurnOutcome};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ferrite-notifications-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ------------------------------------------------------------ scripted

#[derive(Clone, Default)]
struct Control(Arc<Mutex<Vec<mpsc::Sender<SessionEvent>>>>);

impl Control {
    fn emit(&self, session: usize, event: SessionEvent) {
        self.0.lock().unwrap()[session].send(event).unwrap();
    }
    fn activity(&self, session: usize, event: ActivityEvent) {
        self.emit(session, SessionEvent::Activity(event));
    }
}

struct Scripted(mpsc::Receiver<SessionEvent>, mpsc::Sender<SessionEvent>);

impl Session for Scripted {
    fn enqueue(&mut self, id: &str, text: &str) -> io::Result<()> {
        self.1
            .send(SessionEvent::Queue(ferrite_core::QueueEvent::Accepted(
                ferrite_core::QueuedPrompt {
                    id: id.into(),
                    client_id: id.into(),
                    text: text.into(),
                },
            )))
            .unwrap();
        Ok(())
    }

    fn events(&self) -> &mpsc::Receiver<SessionEvent> {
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

impl Spawner for Control {
    fn spawn(&mut self, request: SpawnRequest) -> io::Result<Box<dyn Session>> {
        let (sender, events) = mpsc::channel();
        let mut sessions = self.0.lock().unwrap();
        sender
            .send(SessionEvent::Init {
                session_id: format!("main-{}", sessions.len()),
                model: request.model.unwrap_or("model").to_owned(),
            })
            .unwrap();
        sessions.push(sender.clone());
        Ok(Box::new(Scripted(events, sender)))
    }
}

struct Harness {
    cockpit: Cockpit,
    /// This computer, the one machine a Harness holds.
    here: MachineId,
    control: Control,
    threads: Vec<ThreadKey>,
    _scratch: Scratch,
}

impl Harness {
    fn new(label: &str, threads: usize) -> Self {
        let scratch = Scratch::new(label);
        let checkout = scratch.0.join("checkout");
        fs::create_dir(&checkout).unwrap();
        let control = Control::default();
        let mut cockpit = Cockpit::new(
            Store::open(scratch.0.join("store")).unwrap(),
            Box::new(control.clone()),
        );
        cockpit.set_notification_grace(Duration::ZERO);
        let here = cockpit.this_computer().unwrap();
        let threads = (0..threads)
            .map(|_| {
                cockpit
                    .open(
                        here,
                        Provider::Claude,
                        WorkspaceChoice::Main {
                            checkout: checkout.clone(),
                        },
                    )
                    .unwrap()
            })
            .collect();
        cockpit.pump();
        Self {
            cockpit,
            here,
            control,
            threads,
            _scratch: scratch,
        }
    }

    fn child(&self, session: usize, name: &str) -> AgentKey {
        let key = AgentKey::new(Provider::Claude, &format!("main-{session}"), name);
        let mut info = AgentInfo::new(key.clone());
        info.parent = Some(Subject::Main);
        info.coverage = TranscriptCoverage::Live;
        self.control
            .activity(session, ActivityEvent::Discovered(info));
        self.control.activity(
            session,
            ActivityEvent::Status {
                key: key.clone(),
                state: AgentStatus::Working,
            },
        );
        key
    }

    fn unread(&self) -> usize {
        self.cockpit.notifications(self.here).unread()
    }
    fn count(&self) -> usize {
        self.cockpit.notifications(self.here).notices().count()
    }
}

fn ended() -> SessionEvent {
    SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    }
}

fn working() -> SessionEvent {
    SessionEvent::Progress {
        event: ProgressEvent::Phase {
            phase: Phase::Working,
            detail: String::new(),
        },
    }
}

#[test]
fn a_finished_thread_the_operator_is_not_on_is_unread_until_they_land_on_it() {
    let mut h = Harness::new("unread", 2);
    let [first, second] = [h.threads[0], h.threads[1]];
    assert!(h.cockpit.focus(PaneIdentity::Thread(first)));
    let _ = h.cockpit.send(second, "go".into());
    h.control
        .emit(1, SessionEvent::TextDelta { text: "…".into() });
    h.cockpit.pump();
    assert_eq!(h.count(), 0, "a working Thread is not news");

    h.control.emit(1, ended());
    h.cockpit.pump();
    assert_eq!(h.unread(), 1);
    let notice = h.cockpit.notifications(h.here).notices().next().unwrap().clone();
    assert_eq!(notice.thread, second.thread());
    assert_eq!(notice.outcome, TurnOutcome::Completed);
    assert!(h.cockpit.notifications(h.here).attention(second.thread()));
    assert!(!h.cockpit.notifications(h.here).attention(first.thread()));

    assert!(h.cockpit.focus_thread(second));
    assert_eq!(h.unread(), 0, "landing on the Pane reads it");
    assert!(!h.cockpit.notifications(h.here).attention(second.thread()));
}

#[test]
fn a_finish_on_the_focused_thread_is_born_read() {
    let mut h = Harness::new("focused", 1);
    let thread = h.threads[0];
    let _ = h.cockpit.send(thread, "go".into());
    h.control.emit(0, ended());
    h.cockpit.pump();
    assert_eq!(h.count(), 1);
    assert_eq!(h.unread(), 0);
    assert!(!h.cockpit.notifications(h.here).attention(thread.thread()));
}

/// ADR 0017: the focused Pane is only seen while the window has focus. A
/// finish there while the operator is in another app stays unread, and
/// coming back reads it.
#[test]
fn a_finish_on_the_focused_thread_waits_while_the_window_is_away() {
    let mut h = Harness::new("away", 1);
    let thread = h.threads[0];
    h.cockpit.set_window_active(false);
    let _ = h.cockpit.send(thread, "go".into());
    h.control.emit(0, ended());
    h.cockpit.pump();
    assert_eq!(h.unread(), 1, "nobody was looking");
    assert!(h.cockpit.notifications(h.here).attention(thread.thread()));
    h.cockpit.pump();
    assert_eq!(h.unread(), 1, "pumping never reads it");

    h.cockpit.set_window_active(true);
    assert_eq!(h.unread(), 0, "coming back to the window reads it");
}

#[test]
fn notifications_wait_for_a_child_permission_before_finishing() {
    let mut h = Harness::new("waiting-permission", 1);
    let thread = h.threads[0];
    let _ = h.cockpit.send(thread, "go".into());
    let child = h.child(0, "blocked");
    h.control.activity(
        0,
        ActivityEvent::Decision {
            subject: Some(Subject::Subagent(child.clone())),
            decision: ferrite_core::Decision {
                delivery: Default::default(),
                kind: Default::default(),
                policy: Default::default(),
                id: "approval".into(),
                tool_use_id: "tool".into(),
                tool_name: "Write".into(),
                description: "file.txt".into(),
                input: serde_json::Value::Null,
                suggestions: vec![],
            },
        },
    );
    h.control.emit(0, ended());
    h.cockpit.pump();
    let activity = h.cockpit.thread(thread).unwrap().activity();
    assert_eq!(activity.children()[0].status(), AgentStatus::Waiting);
    assert_eq!(activity.pending_decisions().len(), 1);
    assert_eq!(h.count(), 0, "a child awaiting permission has not finished");
    h.cockpit.pump();
    h.cockpit.pump();
    assert_eq!(h.count(), 0, "permission must also hold off the grace");

    h.control.activity(
        0,
        ActivityEvent::DecisionCancelled {
            id: "approval".into(),
        },
    );
    h.control.activity(
        0,
        ActivityEvent::Status {
            key: child,
            state: AgentStatus::Idle,
        },
    );
    h.cockpit.pump();
    h.cockpit.pump();
    assert_eq!(
        h.count(),
        1,
        "settling the child permits the deferred finish"
    );
}

#[test]
fn notifications_discard_a_parked_deferral_but_keep_existing_notices() {
    let mut h = Harness::new("park-deferred", 1);
    let thread = h.threads[0];
    let _ = h.cockpit.send(thread, "first".into());
    h.control.emit(0, ended());
    h.cockpit.pump();
    let notice = h.cockpit.notifications(h.here).newest().unwrap();

    let _ = h.cockpit.send(thread, "delegate".into());
    h.child(0, "worker");
    h.control.emit(0, ended());
    h.cockpit.pump();
    assert_eq!(h.count(), 1, "the new finish is deferred");
    h.cockpit.park(thread).now().unwrap();
    assert!(h.cockpit.notifications(h.here).get(notice).is_some());
    h.cockpit.reopen(thread).now().unwrap();
    for _ in 0..3 {
        h.cockpit.pump();
    }
    assert_eq!(h.count(), 1, "reopening history is not a new live finish");

    let _ = h.cockpit.send(thread, "new live turn".into());
    h.control.emit(1, ended());
    h.cockpit.pump();
    assert_eq!(h.count(), 2, "a new live finish still notifies");
}

#[test]
fn a_native_pending_prompt_suppresses_finish_until_provider_consumption() {
    let mut h = Harness::new("held", 2);
    let second = h.threads[1];
    let _ = h.cockpit.send(second, "first".into());
    h.control
        .emit(1, SessionEvent::TextDelta { text: "…".into() });
    h.cockpit.pump();
    let _ = h.cockpit.queue(second, "and then this".into());
    h.control.emit(1, ended());
    h.cockpit.pump();
    assert_eq!(
        h.count(),
        0,
        "the operator queued more work and waits for that"
    );
    assert_eq!(
        h.cockpit
            .thread(second)
            .unwrap()
            .queue()
            .first()
            .map(|item| item.text.as_str()),
        Some("and then this")
    );
    // An authoritative snapshot says the provider consumed its pending entry.
    h.control.emit(
        1,
        SessionEvent::Queue(ferrite_core::QueueEvent::Snapshot(Vec::new())),
    );

    h.control
        .emit(1, SessionEvent::TextDelta { text: "…".into() });
    h.control.emit(1, ended());
    h.cockpit.pump();
    assert_eq!(h.count(), 1, "the held prompt's own turn end is the finish");
}

#[test]
fn opening_a_notice_lands_on_its_thread_and_revives_a_parked_one() {
    let mut h = Harness::new("open", 2);
    let [first, second] = [h.threads[0], h.threads[1]];
    assert!(h.cockpit.focus(PaneIdentity::Thread(first)));
    let _ = h.cockpit.send(second, "go".into());
    h.control.emit(1, ended());
    h.cockpit.pump();
    let id = h.cockpit.notifications(h.here).newest().unwrap();

    // Parked after it finished: opening the Notice brings it back.
    h.cockpit.park(second).now().unwrap();
    assert!(h.cockpit.thread(second).is_none());
    let (landed_on, landed) = h.cockpit.open_notice(h.here, id).expect("its Notice stands");
    assert_eq!(landed_on, second);
    landed.now().unwrap();
    assert_eq!(h.cockpit.roster().focused_thread(), Some(second));
    assert!(h.cockpit.thread(second).is_some(), "revived");
    assert!(h.cockpit.notifications(h.here).get(id).unwrap().read);

    assert!(h.cockpit.dismiss_notice(h.here, id));
    assert_eq!(h.count(), 0);
    assert!(h.cockpit.open_notice(h.here, id).is_none());
}

#[test]
fn a_main_that_ends_while_children_work_waits_for_its_resume() {
    let mut h = Harness::new("deferred", 2);
    let second = h.threads[1];
    let _ = h.cockpit.send(second, "go".into());
    let alpha = h.child(1, "alpha");
    let beta = h.child(1, "beta");
    // Claude: Main's own result while both background agents run.
    h.control.emit(1, ended());
    h.cockpit.pump();
    assert_eq!(h.count(), 0, "Main is waiting on its agents");

    // Alpha finishes; the CLI's per-turn init resumes Main; that turn
    // ends autonomously with beta still working.
    h.control.activity(
        1,
        ActivityEvent::Status {
            key: alpha,
            state: AgentStatus::Idle,
        },
    );
    h.control.emit(1, working());
    h.control.emit(
        1,
        SessionEvent::TextDelta {
            text: "alpha done".into(),
        },
    );
    h.control.activity(
        1,
        ActivityEvent::BackgroundTurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
    );
    h.cockpit.pump();
    assert_eq!(h.count(), 0, "beta is still working");

    // Beta finishes; the resume that follows is the finish.
    h.control.activity(
        1,
        ActivityEvent::Status {
            key: beta,
            state: AgentStatus::Idle,
        },
    );
    h.control.emit(1, working());
    h.cockpit.pump();
    assert_eq!(
        h.count(),
        0,
        "Main was resumed before the grace could run out"
    );
    h.control.emit(
        1,
        SessionEvent::TextDelta {
            text: "beta done".into(),
        },
    );
    h.control.activity(
        1,
        ActivityEvent::BackgroundTurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
    );
    h.cockpit.pump();
    assert_eq!(h.count(), 1);
    assert_eq!(h.unread(), 1);
}

#[test]
fn a_subagents_own_end_never_notifies_and_a_deleted_thread_is_forgotten() {
    let mut h = Harness::new("child", 2);
    let second = h.threads[1];
    let _ = h.cockpit.send(second, "go".into());
    h.control
        .emit(1, SessionEvent::TextDelta { text: "…".into() });
    let child = h.child(1, "helper");
    h.control.activity(
        1,
        ActivityEvent::Content {
            key: child.clone(),
            id: Some("turn".into()),
            event: ExecutionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
        },
    );
    h.control.activity(
        1,
        ActivityEvent::Status {
            key: child,
            state: AgentStatus::Idle,
        },
    );
    h.cockpit.pump();
    assert_eq!(
        h.count(),
        0,
        "a subagent finishing is its parent's business"
    );

    h.control.emit(1, ended());
    h.cockpit.pump();
    assert_eq!(h.count(), 1);
    h.cockpit.delete(second).now().unwrap();
    assert_eq!(h.count(), 0, "nothing survives its Thread");
}

// ------------------------------------------------------------- captures

/// A spawner that runs a stub CLI which answers the handshake, plays one
/// committed capture into the real adapter, then marks the end and
/// keeps stdin open so the Session stays alive.
struct Replay {
    provider: Provider,
    program: PathBuf,
    /// The capture plays for the first Session only; the other Thread —
    /// the one the operator sits on — gets a quiet scripted one.
    played: bool,
    frame: Arc<AtomicBool>,
}

const MARK: &str = "REPLAY_FINISHED";

/// Release one real adapter event per pump. Sleeping between wire lines
/// cannot enforce frame boundaries on a loaded runner: a finish and its
/// next resume may otherwise land in the same frame and correctly coalesce.
struct ReplaySession {
    inner: Box<dyn Session>,
    sender: mpsc::Sender<SessionEvent>,
    events: mpsc::Receiver<SessionEvent>,
    frame: Arc<AtomicBool>,
}

impl Session for ReplaySession {
    fn events(&self) -> &mpsc::Receiver<SessionEvent> {
        if self.frame.swap(false, Ordering::Relaxed) {
            if let Ok(event) = self.inner.events().try_recv() {
                self.sender.send(event).unwrap();
            }
        }
        &self.events
    }
    fn send(&mut self, text: &str) -> io::Result<()> {
        self.inner.send(text)
    }
    fn interrupt(&mut self) -> io::Result<()> {
        self.inner.interrupt()
    }
    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> io::Result<()> {
        self.inner.respond_to_decision(id, answer)
    }
}

impl Replay {
    fn claude(dir: &Path, fixture: &str) -> Self {
        let fixture = fixture_path(fixture);
        let program = dir.join("claude");
        let mark = serde_json::json!({"type":"stream_event","parent_tool_use_id":null,"event":{
            "type":"content_block_delta","delta":{"type":"text_delta","text":MARK}}});
        fs::write(&program, format!(
            "#!/bin/sh\ncase \"$1\" in --version) echo '2.1.261 (Claude Code)'; exit 0;; esac\n\
             echo '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"req_1\",\"response\":{{}}}}}}'\n\
             cat {}\nprintf '%s\\n' '{}'\nexec cat > /dev/null\n",
            quoted(&fixture), mark,
        ))
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            provider: Provider::Claude,
            program,
            played: false,
            frame: Arc::new(AtomicBool::new(false)),
        }
    }

    fn codex(dir: &Path, fixture: &str, root: &str) -> Self {
        let fixture = fixture_path(fixture);
        let program = dir.join("codex");
        let mark = serde_json::json!({"method":"item/agentMessage/delta","params":{
            "threadId":root,"turnId":"mark","itemId":"mark","delta":MARK}});
        fs::write(
            &program,
            format!(
                "#!/bin/sh\ncase \"$1\" in --version) echo 'codex-cli 0.153.4'; exit 0;; esac\n\
             echo '{{\"id\":3,\"result\":{{\"data\":[]}}}}'\n\
             echo '{{\"id\":1,\"result\":{{\"userAgent\":\"stub\"}}}}'\n\
             cat {}\nprintf '%s\\n' '{}'\nexec cat > /dev/null\n",
                quoted(&fixture),
                mark,
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            provider: Provider::Codex,
            program,
            played: false,
            frame: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn fixture_path(name: &str) -> PathBuf {
    // Cargo runs a crate's tests in the crate's own directory.
    std::path::absolute("../ferrite-engine/tests/fixtures/subagents")
        .unwrap()
        .join(name)
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

impl Spawner for Replay {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        if std::mem::replace(&mut self.played, true) {
            let (sender, events) = mpsc::channel();
            sender
                .send(SessionEvent::Init {
                    session_id: "quiet".into(),
                    model: "model".into(),
                })
                .unwrap();
            return Ok(Box::new(Scripted(events, sender)));
        }
        let program = self.program.display().to_string();
        let inner: Box<dyn Session> = match self.provider {
            Provider::Claude => Box::new(
                ClaudeSession::spawn(ClaudeConfig {
                    program,
                    ..Default::default()
                })
                .map_err(io::Error::other)?,
            ),
            Provider::Codex => Box::new(
                CodexSession::spawn(CodexConfig {
                    program,
                    ..Default::default()
                })
                .map_err(io::Error::other)?,
            ),
            Provider::Grok | Provider::Gemini => Box::new(
                ferrite_engine::providers::AcpSession::spawn(ferrite_engine::providers::AcpConfig {
                    program,
                    ..ferrite_engine::providers::AcpConfig::new(self.provider)
                })
                .map_err(io::Error::other)?,
            ),
        };
        let (sender, events) = mpsc::channel();
        Ok(Box::new(ReplaySession {
            inner,
            sender,
            events,
            frame: self.frame.clone(),
        }))
    }
}

fn main_text(cockpit: &Cockpit, thread: ThreadKey) -> String {
    cockpit
        .thread(thread)
        .map(|open| {
            open.transcript()
                .blocks()
                .iter()
                .filter_map(|block| match &block.body {
                    Body::Paragraph { spans } => Some(
                        spans
                            .iter()
                            .map(|span| span.text.as_str())
                            .collect::<String>(),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Two Threads so the finished one is never the focused one; the whole
/// capture pumped through the real adapter; the Notices that resulted.
fn replay(label: &str, spawner: Replay) -> Vec<TurnOutcome> {
    let scratch = Scratch::new(label);
    let checkout = scratch.0.join("checkout");
    fs::create_dir(&checkout).unwrap();
    let provider = spawner.provider;
    let frame = spawner.frame.clone();
    let mut cockpit = Cockpit::new(
        Store::open(scratch.0.join("store")).unwrap(),
        Box::new(spawner),
    );
    // These captures resume Main explicitly. Grace expiry is covered by
    // the injected-clock unit tests, not the replay runner's wall clock.
    cockpit.set_notification_grace(Duration::MAX);
    let here = cockpit.this_computer().unwrap();
    let watched = cockpit
        .open(
            here,
            provider,
            WorkspaceChoice::Main {
                checkout: checkout.clone(),
            },
        )
        .unwrap();
    let other = cockpit
        .open(here, provider, WorkspaceChoice::Main { checkout })
        .unwrap();
    assert!(cockpit.focus(PaneIdentity::Thread(other)));
    let _ = cockpit.send(watched, "go".into());
    let deadline = Instant::now() + Duration::from_secs(15);
    while !main_text(&cockpit, watched).contains(MARK) {
        assert!(
            Instant::now() < deadline,
            "the capture never finished replaying"
        );
        let before = cockpit.notifications(here).newest();
        frame.store(true, Ordering::Relaxed);
        cockpit.pump();
        if cockpit.notifications(here).newest() != before {
            let activity = cockpit.thread(watched).unwrap().activity();
            assert!(!activity.main().busy(), "Main has not finished");
            assert!(activity.pending_decisions().is_empty());
            assert!(
                activity.children().iter().all(|child| {
                    !child.fresh()
                        || !matches!(
                            child.status(),
                            AgentStatus::Working | AgentStatus::Pending | AgentStatus::Waiting
                        )
                }),
                "a Notice must not precede an unfinished child"
            );
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let notices: Vec<_> = cockpit
        .notifications(here)
        .notices()
        .map(|notice| {
            assert_eq!(notice.thread, watched.thread());
            notice.outcome.clone()
        })
        .collect();
    drop(cockpit);
    notices
}

/// Claude 2.1.261, two background agents outliving Main's own result:
/// four `result` envelopes, two of them autonomous. Exactly two finishes —
/// the operator's second turn, and the autonomous turn that reported the
/// last agent — and none while agents were still at work.
#[test]
fn the_claude_overlap_capture_finishes_twice_never_while_agents_run() {
    let scratch = Scratch::new("claude-overlap");
    let outcomes = replay(
        "claude-overlap-cockpit",
        Replay::claude(&scratch.0, "claude-overlap-2.1.261.jsonl"),
    );
    assert_eq!(
        outcomes,
        vec![TurnOutcome::Completed, TurnOutcome::Completed]
    );
}

/// Claude 2.1.261, a child and a grandchild in the foreground: Main's one
/// result comes after both, and is the one finish.
#[test]
fn the_claude_nested_capture_finishes_once() {
    let scratch = Scratch::new("claude-nested");
    let outcomes = replay(
        "claude-nested-cockpit",
        Replay::claude(&scratch.0, "claude-nested-2.1.261.jsonl"),
    );
    assert_eq!(outcomes, vec![TurnOutcome::Completed]);
}

/// Codex 0.153.4, two concurrent children and a reused one: the parent
/// waits on them inside its own turn, so its one `turn/completed` — after
/// three child turns — is the one finish.
#[test]
fn the_codex_overlap_capture_finishes_once_after_every_child() {
    let scratch = Scratch::new("codex-overlap");
    let outcomes = replay(
        "codex-overlap-cockpit",
        Replay::codex(
            &scratch.0,
            "codex-overlap-reuse-0.153.4.jsonl",
            "01a07039-dc5d-76f3-95be-b9343f62216a",
        ),
    );
    assert_eq!(outcomes, vec![TurnOutcome::Completed]);
}

/// Codex 0.153.4, child and grandchild: one finish, the root's.
#[test]
fn the_codex_nested_capture_finishes_once() {
    let scratch = Scratch::new("codex-nested");
    let outcomes = replay(
        "codex-nested-cockpit",
        Replay::codex(
            &scratch.0,
            "codex-nested-0.153.4.jsonl",
            "01a0703a-f38e-7b71-a7c8-a820c9d87bfa",
        ),
    );
    assert_eq!(outcomes, vec![TurnOutcome::Completed]);
}

#[test]
fn a_pending_question_requests_attention_and_cancellation_clears_it() {
    let mut h = Harness::new("question-attention", 2);
    let first = h.threads[0];
    let second = h.threads[1];
    h.cockpit.focus_thread(first);
    h.control.activity(1,ActivityEvent::Decision{subject:Some(Subject::Main),decision:ferrite_core::Decision{kind:ferrite_core::DecisionKind::Questions(vec![]),policy:Default::default(),delivery:Default::default(),id:"question".into(),tool_use_id:"ask".into(),tool_name:"AskUserQuestion".into(),description:"Choose a target".into(),input:serde_json::json!({"questions":[{"question":"Where?","header":"Target","options":[],"multiSelect":false}]}),suggestions:vec![]}});
    h.cockpit.pump();
    assert!(
        h.cockpit.notifications(h.here).attention(second.thread()),
        "pending question needs attention before the turn ends"
    );
    assert_eq!(h.unread(), 1);
    h.cockpit.pump();
    assert_eq!(
        h.unread(),
        1,
        "one native request must not repeatedly notify"
    );
    h.control.activity(
        1,
        ActivityEvent::DecisionCancelled {
            id: "question".into(),
        },
    );
    h.cockpit.pump();
    assert!(!h.cockpit.notifications(h.here).attention(second.thread()));
    assert_eq!(h.unread(), 0);
}

#[test]
fn contract_only_the_visible_subjects_requests_are_acknowledged() {
    let mut h = Harness::new("visible-subject-attention", 1);
    let thread = h.threads[0];
    let child = h.child(0, "visible-child");
    h.cockpit.pump();
    h.cockpit
        .set_visible_subject(thread, Subject::Subagent(child.clone()));
    h.cockpit.focus_thread(thread);
    for (id, subject) in [("main", Subject::Main), ("child", Subject::Subagent(child))] {
        h.control.activity(
            0,
            ActivityEvent::Decision {
                subject: Some(subject),
                decision: ferrite_core::Decision {
                    kind: Default::default(),
                    policy: Default::default(),
                    delivery: Default::default(),
                    id: id.into(),
                    tool_use_id: id.into(),
                    tool_name: "Bash".into(),
                    description: "Approve".into(),
                    input: serde_json::json!({}),
                    suggestions: vec![],
                },
            },
        );
    }
    h.cockpit.pump();
    let notices: Vec<_> = h.cockpit.notifications(h.here).reading().decisions().collect();
    assert!(
        notices
            .iter()
            .find(|n| n.subject == Some(Subject::Main))
            .is_some_and(|n| !n.read),
        "a hidden Main request must remain unread while its child is selected"
    );
    assert!(notices
        .iter()
        .find(|n| n.subject != Some(Subject::Main))
        .is_some_and(|n| n.read));
    assert_eq!(h.unread(), 1);
    h.cockpit.set_visible_subject(thread, Subject::Main);
    assert_eq!(h.unread(), 0);
}

/// An agent that ended unseen (ADR 0032) leaves the window looking where
/// it was: after the next prompt starts another, only the shown
/// Subagent's requests are read.
#[test]
fn an_unseen_end_keeps_the_shown_subject() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let mut h = Harness::new("unseen-end-subject", 1);
    let thread = h.threads[0];
    let child = h.child(0, "shown-child");
    h.control.activity(
        0,
        ActivityEvent::Status {
            key: child.clone(),
            state: AgentStatus::Idle,
        },
    );
    h.cockpit.pump();
    h.cockpit
        .set_visible_subject(thread, Subject::Subagent(child.clone()));
    h.cockpit.focus_thread(thread);
    clock.advance(Duration::from_secs(10 * 60));
    h.cockpit.pump();
    assert_eq!(h.control.0.lock().unwrap().len(), 1);
    let _ = h.cockpit.send(thread, "carry on".into());
    h.cockpit.pump();
    assert_eq!(
        h.control.0.lock().unwrap().len(),
        2,
        "the send started another"
    );
    for (id, subject) in [("main", Subject::Main), ("child", Subject::Subagent(child))] {
        h.control.activity(
            1,
            ActivityEvent::Decision {
                subject: Some(subject),
                decision: ferrite_core::Decision {
                    kind: Default::default(),
                    policy: Default::default(),
                    delivery: Default::default(),
                    id: id.into(),
                    tool_use_id: id.into(),
                    tool_name: "Bash".into(),
                    description: "Approve".into(),
                    input: serde_json::json!({}),
                    suggestions: vec![],
                },
            },
        );
    }
    h.cockpit.pump();
    let notices: Vec<_> = h.cockpit.notifications(h.here).reading().decisions().collect();
    assert!(
        notices
            .iter()
            .find(|n| n.subject == Some(Subject::Main))
            .is_some_and(|n| !n.read),
        "Main's request stays unread while its child is shown"
    );
}

#[test]
fn clearing_attention_dismisses_live_requests_until_they_are_replaced() {
    let mut h = Harness::new("clear-requests", 2);
    h.cockpit.focus_thread(h.threads[0]);
    let request = ActivityEvent::Decision {
        subject: Some(Subject::Main),
        decision: ferrite_core::Decision {
            delivery: Default::default(),
            kind: Default::default(),
            policy: Default::default(),
            id: "approval".into(),
            tool_use_id: "tool".into(),
            tool_name: "Bash".into(),
            description: "Run tests".into(),
            input: serde_json::Value::Null,
            suggestions: vec![],
        },
    };
    h.control.activity(1, request.clone());
    h.cockpit.pump();
    assert_eq!(h.unread(), 1);
    h.cockpit.clear_notices();
    h.cockpit.pump();
    assert_eq!(h.unread(), 0);
    assert_eq!(h.cockpit.notifications(h.here).decisions().count(), 0);
    h.control.activity(
        1,
        ActivityEvent::DecisionCancelled {
            id: "approval".into(),
        },
    );
    h.cockpit.pump();
    h.control.activity(1, request);
    h.cockpit.pump();
    assert_eq!(
        h.unread(),
        1,
        "a new handle deserves attention even when the raw request id is reused"
    );
}
#[test]
fn decision_attention_tracks_resolved_subagent_aliases() {
    let mut h = Harness::new("request-alias", 2);
    h.cockpit.focus_thread(h.threads[0]);
    let old = h.child(1, "old");
    let new = h.child(1, "new");
    h.control.activity(
        1,
        ActivityEvent::Decision {
            subject: Some(Subject::Subagent(old.clone())),
            decision: ferrite_core::Decision {
                delivery: Default::default(),
                kind: Default::default(),
                policy: Default::default(),
                id: "approval".into(),
                tool_use_id: "tool".into(),
                tool_name: "Bash".into(),
                description: "Run tests".into(),
                input: serde_json::Value::Null,
                suggestions: vec![],
            },
        },
    );
    h.cockpit.pump();
    h.control.activity(
        1,
        ActivityEvent::Alias {
            from: old,
            to: new.clone(),
        },
    );
    h.cockpit.pump();
    assert_eq!(
        h.cockpit
            .notifications(h.here)
            .decisions()
            .next()
            .unwrap()
            .subject,
        Some(Subject::Subagent(new))
    );
}

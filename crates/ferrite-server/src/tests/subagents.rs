//! Server integration tests for local and remote `spawn_subagent` / `spawn_thread`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::pr_watch::wakes_in;
use super::*;
use crate::delegates::Delegation;
use crate::peers::Peers;
use ferrite_core::activity::{AgentStatus, Subject};
use ferrite_core::machine::Machine;
use ferrite_core::wake::{Outcome as WakeOutcome, Source as WakeSource};
use ferrite_core::TurnOutcome;

const RETRY: Duration = Duration::from_millis(20);

pub(super) struct Link {
    pub(super) api: Mutex<PathBuf>,
    up: AtomicBool,
    sent: Arc<Mutex<Vec<u8>>>,
    /// How many times a call dialed it.
    pub(super) dialed: AtomicUsize,
}

impl Link {
    pub(super) fn to(peer: &Harness) -> Arc<Self> {
        Arc::new(Self {
            api: Mutex::new(peer.api.clone()),
            up: AtomicBool::new(true),
            sent: Arc::default(),
            dialed: AtomicUsize::new(0),
        })
    }
}

pub(super) fn write_settings(dir: &Path, with_pc: bool) {
    let machines = if with_pc {
        r#","machines":[{"name":"pc","target":"me@pc"}]"#
    } else {
        ""
    };
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("settings.json"),
        format!(r#"{{"labs":{{"linked_machines":true}}{machines}}}"#),
    )
    .unwrap();
}

/// Every saved machine, reached over `link` while it is up.
pub(super) fn dial(link: &Arc<Link>) -> crate::peers::DialMachine {
    let link = Arc::clone(link);
    Box::new(move |_: &Machine| -> ferrite_core::machine::Dial {
        link.dialed.fetch_add(1, Ordering::SeqCst);
        if link.up.load(Ordering::SeqCst) {
            fake_ssh(link.api.lock().unwrap().clone(), Arc::clone(&link.sent))
        } else {
            Box::new(|| Err(io::Error::other("no route to host")))
        }
    })
}

fn reaching(link: &Arc<Link>) -> Configure {
    let link = Arc::clone(link);
    Box::new(move |server: &mut Server| {
        let settings = server.settings_dir.clone();
        let peers = Peers::with(settings, dial(&link), Box::new(Instant::now));
        server.delegation = Delegation::with(Arc::new(peers), RETRY);
    })
}

fn two_servers(name: &str) -> (Harness, Harness, Window, ThreadId, doorbell::Sender<SessionEvent>) {
    let peer = start(&format!("{name}-peer"));
    write_settings(&peer.dir, false);
    let link = Link::to(&peer);
    let parent_dir = scratch(name);
    write_settings(&parent_dir, true);
    let parent = serve_configured(parent_dir, None, Tuning::default(), reaching(&link));
    let mut window = attach(&parent.address);
    let (thread, agent) = open(&mut window, &parent);
    window.watch(thread, None);
    (parent, peer, window, thread, agent)
}

pub(super) fn call_as_agent(
    harness: &Harness,
    caller_thread: ThreadId,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let mut caller = call(harness);
    let request = serde_json::json!({
        "id": "1",
        "method": method,
        "params": params,
        "caller": caller_thread,
    });
    link::send(&mut caller.stream, &request).unwrap();
    caller.next()
}

fn thread_count(harness: &Harness) -> usize {
    let listed = call(harness).answer("1", "thread.list", serde_json::json!({}));
    listed["result"]["threads"].as_array().unwrap().len()
}

pub(super) fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn local_cross_provider_spawn_subagent_stays_inside_parent_thread() {
    let harness = start("subagents-local");
    let mut window = attach(&harness.address);
    let (thread, _parent_agent) = open(&mut window, &harness);
    window.watch(thread, None);
    assert_eq!(thread_count(&harness), 1);

    let listed = call_as_agent(&harness, thread, "tools.list", serde_json::json!({}));
    let tool_names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"spawn_subagent"), "{tool_names:?}");
    assert!(tool_names.contains(&"spawn_thread"), "{tool_names:?}");

    let api = harness.api.clone();
    let call_handle = std::thread::spawn(move || {
        let mut stream = link::connect(&api).unwrap();
        let req = serde_json::json!({
            "id": "1",
            "method": "tools.call",
            "caller": thread,
            "params": {
                "tool": "spawn_subagent",
                "call_id": "call_spawn_1",
                "arguments": {
                    "provider": "codex",
                    "title": "Rust Auditor",
                    "role": "review",
                    "task": "Audit parser.rs",
                    "mode": "wait",
                    "timeoutMs": 10000
                }
            }
        });
        link::send(&mut stream, &req).unwrap();
        let mut lines = link::Lines::new(stream);
        let line = lines.next_line().unwrap().unwrap();
        serde_json::from_slice::<serde_json::Value>(&line).unwrap()
    });

    let child_session = harness.sessions.recv_timeout(PATIENCE).unwrap();
    assert_eq!(
        harness.launches.lock().unwrap().last().map(|(p, _, _)| *p),
        Some(Provider::Codex)
    );
    assert_eq!(thread_count(&harness), 1, "spawn_subagent must not create a sidebar Thread");

    child_session.send(text("Looks solid.")).unwrap();
    child_session
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    window.until(|w| {
        w.mirrors.view(thread).is_some_and(|v| {
            v.activity()
                .children()
                .iter()
                .any(|c| c.info().name.as_deref() == Some("Rust Auditor") && c.status() == AgentStatus::Idle)
        })
    });
    let view = window.mirrors.view(thread).unwrap();
    assert_eq!(view.activity().children().len(), 1);
    let invocations: Vec<String> = view.activity().invocations().map(|(id, _)| id).collect();
    assert!(invocations.contains(&"call_spawn_1".to_string()), "{invocations:?}");
    let key = view.activity().children()[0].key().clone();
    let sub_reply = view
        .activity()
        .subject(&Subject::Subagent(key))
        .and_then(|s| s.transcript().turn_result().reply);
    assert_eq!(sub_reply.as_deref(), Some("Looks solid."));

    let response = call_handle.join().unwrap();
    assert_eq!(response["result"]["is_error"], false, "{response}");
    let payload: serde_json::Value =
        serde_json::from_str(response["result"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["status"], "completed");
    assert_eq!(payload["provider"], "codex");
    assert_eq!(payload["summary"], "Looks solid.");
    assert_eq!(thread_count(&harness), 1);

    let started = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "gemini",
                "title": "Long Search",
                "task": "Search everything",
                "mode": "async"
            }
        }),
    );
    let started_payload: serde_json::Value =
        serde_json::from_str(started["result"]["text"].as_str().unwrap()).unwrap();
    let sub_id = started_payload["subagentId"].as_str().unwrap().to_string();
    let _second_child = harness.sessions.recv_timeout(PATIENCE).unwrap();
    assert_eq!(thread_count(&harness), 1);

    let stopped = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_stop",
            "arguments": { "subagentId": sub_id }
        }),
    );
    let stopped_payload: serde_json::Value =
        serde_json::from_str(stopped["result"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(stopped_payload["status"], "interrupted");
    assert_eq!(thread_count(&harness), 1);
}

#[test]
fn remote_cross_provider_spawn_subagent_hosts_without_creating_threads() {
    let (parent, peer, mut window, thread, _parent_agent) = two_servers("subagents-remote");
    assert_eq!(thread_count(&parent), 1);
    assert_eq!(thread_count(&peer), 0);

    let started = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "codex",
                "machine": "pc",
                "checkout": peer.dir,
                "title": "Remote Reviewer",
                "task": "Verify remote build",
                "mode": "async"
            }
        }),
    );
    assert_eq!(started["result"]["is_error"], false, "{started}");
    let payload: serde_json::Value =
        serde_json::from_str(started["result"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["provider"], "codex");
    assert_eq!(payload["machine"], "pc");

    let remote_session = peer.sessions.recv_timeout(PATIENCE).unwrap();
    assert_eq!(
        peer.launches.lock().unwrap().last().map(|(p, _, _)| *p),
        Some(Provider::Codex)
    );
    until("remote prompt delivered", || {
        peer.told.lock().unwrap().prompts == ["Verify remote build"]
    });
    assert_eq!(thread_count(&peer), 0, "remote subagent must NOT create a Thread on peer");
    assert_eq!(thread_count(&parent), 1, "remote subagent must NOT create a local Thread");

    remote_session.send(text("Checking remote files. ")).unwrap();
    remote_session.send(decision()).unwrap();

    window.until(|w| {
        w.mirrors
            .view(thread)
            .is_some_and(|v| !v.activity().decisions().is_empty())
    });
    let handle = pending_handle(&mut window, thread, None);
    let reply = window.command(42, allow(thread, &handle));
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");

    until("remote decision answered", || {
        peer.answers
            .lock()
            .unwrap()
            .iter()
            .any(|(id, _)| id == "perm_01")
    });

    remote_session.send(text("All remote checks passed.")).unwrap();
    remote_session
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    window.until(|w| !wakes_in(w, thread).is_empty());
    let (note, said) = wakes_in(&window, thread).remove(0);
    assert_eq!(note.source, WakeSource::Subagents);
    assert_eq!(note.outcome, WakeOutcome::Completed);
    assert!(said.contains("All remote checks passed."), "{said}");
    assert!(said.contains("on pc"), "{said}");

    assert_eq!(thread_count(&peer), 0);
    assert_eq!(thread_count(&parent), 1);
    let view = window.mirrors.view(thread).unwrap();
    let child = view
        .activity()
        .children()
        .into_iter()
        .find(|c| c.info().name.as_deref() == Some("Remote Reviewer on pc"))
        .expect("remote subagent visible in parent Lineage");
    assert_eq!(child.status(), AgentStatus::Idle);

    let second = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "gemini",
                "machine": "pc",
                "checkout": peer.dir,
                "title": "Cancel Me",
                "task": "Wait forever",
                "mode": "async"
            }
        }),
    );
    let second_payload: serde_json::Value =
        serde_json::from_str(second["result"]["text"].as_str().unwrap()).unwrap();
    let second_id = second_payload["subagentId"].as_str().unwrap().to_string();
    let _second_remote = peer.sessions.recv_timeout(PATIENCE).unwrap();
    let stopped = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_stop",
            "arguments": { "subagentId": second_id }
        }),
    );
    let stopped_payload: serde_json::Value =
        serde_json::from_str(stopped["result"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(stopped_payload["status"], "interrupted");
    assert_eq!(thread_count(&peer), 0);
}

#[test]
fn spawn_thread_opens_standalone_threads_locally_and_remotely() {
    let (parent, peer, _window, thread, _parent_agent) = two_servers("spawn-thread");
    assert_eq!(thread_count(&parent), 1);
    assert_eq!(thread_count(&peer), 0);

    let local = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_thread",
            "arguments": {
                "provider": "gemini",
                "title": "Separate Local Thread",
                "prompt": "Investigate local CI"
            }
        }),
    );
    assert_eq!(local["result"]["is_error"], false, "{local}");
    let local_payload: serde_json::Value =
        serde_json::from_str(local["result"]["text"].as_str().unwrap()).unwrap();
    assert!(local_payload["threadId"].as_u64().is_some(), "{local_payload}");
    assert_eq!(local_payload["provider"], "gemini");
    let _local_session = parent.sessions.recv_timeout(PATIENCE).unwrap();
    assert_eq!(thread_count(&parent), 2);
    until("local thread prompt delivered", || {
        parent
            .told
            .lock()
            .unwrap()
            .prompts
            .iter()
            .any(|p| p == "Investigate local CI")
    });

    let remote = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_thread",
            "arguments": {
                "machine": "pc",
                "provider": "codex",
                "cwd": peer.dir,
                "title": "Separate Remote Thread",
                "prompt": "Run remote suite"
            }
        }),
    );
    assert_eq!(remote["result"]["is_error"], false, "{remote}");
    let remote_payload: serde_json::Value =
        serde_json::from_str(remote["result"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(remote_payload["machine"], "pc");
    assert_eq!(remote_payload["provider"], "codex");
    let _remote_session = peer.sessions.recv_timeout(PATIENCE).unwrap();
    assert_eq!(thread_count(&peer), 1);
    until("remote thread prompt delivered", || {
        peer.told
            .lock()
            .unwrap()
            .prompts
            .iter()
            .any(|p| p == "Run remote suite")
    });
}

#[test]
fn remote_spawning_requires_linked_machines_and_enforces_parent_mode_cap() {
    let peer = start("subagents-gated-peer");
    let link = Link::to(&peer);
    let parent_dir = scratch("subagents-gated-parent");
    std::fs::create_dir_all(&parent_dir).unwrap();
    std::fs::write(
        parent_dir.join("settings.json"),
        r#"{"labs":{"linked_machines":false},"machines":[{"name":"pc","target":"me@pc"}]}"#,
    )
    .unwrap();
    let parent = serve_configured(parent_dir.clone(), None, Tuning::default(), reaching(&link));
    let mut window = attach(&parent.address);
    let (thread, _parent_agent) = open(&mut window, &parent);
    window.watch(thread, None);

    let sub_tool_refused = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "codex",
                "machine": "pc",
                "checkout": peer.dir,
                "task": "Blocked while linked_machines is off"
            }
        }),
    );
    assert_eq!(sub_tool_refused["result"]["is_error"], true, "{sub_tool_refused}");

    let sub_api_refused = call_as_agent(
        &parent,
        thread,
        "subagent.start",
        serde_json::json!({
            "provider": "codex",
            "machine": "pc",
            "checkout": peer.dir,
            "task": "Blocked while linked_machines is off"
        }),
    );
    assert_eq!(sub_api_refused["error"]["code"], "linked_machines_off", "{sub_api_refused}");

    let thread_api_refused = call_as_agent(
        &parent,
        thread,
        "thread.start",
        serde_json::json!({
            "provider": "codex",
            "machine": "pc",
            "cwd": peer.dir,
            "prompt": "Blocked while linked_machines is off"
        }),
    );
    assert_eq!(thread_api_refused["error"]["code"], "linked_machines_off", "{thread_api_refused}");

    let host_refused = call(&peer).answer(
        "1",
        "subagent.host_start",
        serde_json::json!({
            "task": "Blocked on peer while linked_machines is off",
            "cwd": peer.dir
        }),
    );
    assert_eq!(host_refused["error"]["code"], "linked_machines_off", "{host_refused}");

    let escalated = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_thread",
            "arguments": {
                "provider": "codex",
                "runtimeMode": "full-access",
                "prompt": "Attempt cap escalation"
            }
        }),
    );
    assert_eq!(escalated["result"]["is_error"], true, "{escalated}");
    assert_eq!(thread_count(&parent), 1, "escalated spawn_thread must not open a Thread");

    let inherited = call_as_agent(
        &parent,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_thread",
            "arguments": {
                "provider": "codex",
                "prompt": "Inherits parent cap"
            }
        }),
    );
    assert_eq!(inherited["result"]["is_error"], false, "{inherited}");
    let _child_session = parent.sessions.recv_timeout(PATIENCE).unwrap();
    assert_eq!(
        parent.told.lock().unwrap().caps.last().copied(),
        Some(Some(ferrite_core::runtime_mode::RuntimeMode::ApprovalRequired))
    );

    let unknown_caller = call_as_agent(
        &parent,
        ThreadId::new(9999),
        "thread.start",
        serde_json::json!({ "cwd": parent.dir }),
    );
    assert_eq!(unknown_caller["error"]["code"], "unknown_thread", "{unknown_caller}");
}

#[test]
fn local_and_remote_subagent_send_supports_multi_turn_and_async_default() {
    // 1. Local multi-turn (default async mode, no `mode` passed)
    let harness = start("subagents-multiturn-local");
    let mut window = attach(&harness.address);
    let (thread, parent_agent) = open(&mut window, &harness);
    window.watch(thread, None);

    let spawned = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "gemini",
                "title": "Iterative Reviewer",
                "task": "First pass audit"
            }
        }),
    );
    assert_eq!(spawned["result"]["is_error"], false, "{spawned}");
    let spawned_payload: serde_json::Value =
        serde_json::from_str(spawned["result"]["text"].as_str().unwrap()).unwrap();
    let sub_id = spawned_payload["subagentId"].as_str().unwrap().to_string();
    assert_eq!(spawned_payload["status"], "working");
    assert_eq!(spawned_payload["canMessage"], true);

    let child_session = harness.sessions.recv_timeout(PATIENCE).unwrap();
    let launches_before = harness.launches.lock().unwrap().len();
    child_session.send(text("Pass 1 complete.")).unwrap();
    child_session
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    window.until(|w| !wakes_in(w, thread).is_empty());
    let (_, wake1) = wakes_in(&window, thread).remove(0);
    assert!(wake1.contains("Pass 1 complete."), "{wake1}");

    // Follow-up turn on the SAME warm subagent session (no new launch).
    let followup = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_send",
            "arguments": {
                "subagentId": sub_id,
                "message": "Now check error paths too."
            }
        }),
    );
    assert_eq!(followup["result"]["is_error"], false, "{followup}");
    let followup_payload: serde_json::Value =
        serde_json::from_str(followup["result"]["text"].as_str().unwrap()).unwrap();
    assert_eq!(followup_payload["status"], "working");
    assert_eq!(
        harness.launches.lock().unwrap().len(),
        launches_before,
        "subagent_send must reuse the live session, not spawn a new one"
    );
    until("follow-up delivered to child", || {
        harness
            .told
            .lock()
            .unwrap()
            .prompts
            .iter()
            .any(|p| p == "Now check error paths too.")
    });

    // Mid-turn steer while the child is working on Turn 2.
    let steer = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_send",
            "arguments": {
                "subagentId": sub_id,
                "message": "Also check panics."
            }
        }),
    );
    assert_eq!(steer["result"]["is_error"], false, "{steer}");

    // Main finishes its wake-1 turn and goes idle before Turn 2 wakes it again.
    parent_agent
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    child_session.send(text("Pass 2 checked errors and panics.")).unwrap();
    child_session
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    window.until(|w| wakes_in(w, thread).len() >= 2);
    let wakes = wakes_in(&window, thread);
    assert!(wakes[1].1.contains("Pass 2 checked errors and panics."), "{wakes:?}");

    // Stopping the warm subagent tears down its session; further sends fail cleanly.
    let stopped = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_stop",
            "arguments": { "subagentId": sub_id }
        }),
    );
    assert_eq!(stopped["result"]["is_error"], false, "{stopped}");
    let after_stop = call_as_agent(
        &harness,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_send",
            "arguments": {
                "subagentId": sub_id,
                "message": "Are you still there?"
            }
        }),
    );
    assert_eq!(after_stop["result"]["is_error"], true, "{after_stop}");

    // 2. Remote multi-turn on peer machine `pc`
    let (parent, peer, mut remote_window, remote_thread, remote_parent_agent) =
        two_servers("subagents-multiturn-remote");
    let started = call_as_agent(
        &parent,
        remote_thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "codex",
                "machine": "pc",
                "checkout": peer.dir,
                "title": "Remote Multi",
                "task": "Remote step 1"
            }
        }),
    );
    assert_eq!(started["result"]["is_error"], false, "{started}");
    let remote_payload: serde_json::Value =
        serde_json::from_str(started["result"]["text"].as_str().unwrap()).unwrap();
    let remote_sub_id = remote_payload["subagentId"].as_str().unwrap().to_string();

    let remote_session = peer.sessions.recv_timeout(PATIENCE).unwrap();
    let peer_launches = peer.launches.lock().unwrap().len();
    until("remote step 1 delivered", || {
        peer.told.lock().unwrap().prompts == ["Remote step 1"]
    });
    remote_session.send(text("Remote 1 done.")).unwrap();
    remote_session
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    remote_window.until(|w| !wakes_in(w, remote_thread).is_empty());
    assert!(wakes_in(&remote_window, remote_thread)[0]
        .1
        .contains("Remote 1 done."));

    let remote_followup = call_as_agent(
        &parent,
        remote_thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_send",
            "arguments": {
                "subagentId": remote_sub_id,
                "message": "Remote step 2"
            }
        }),
    );
    assert_eq!(remote_followup["result"]["is_error"], false, "{remote_followup}");
    until("remote step 2 delivered", || {
        peer.told
            .lock()
            .unwrap()
            .prompts
            .iter()
            .any(|p| p == "Remote step 2")
    });
    assert_eq!(
        peer.launches.lock().unwrap().len(),
        peer_launches,
        "remote subagent_send must reuse the warm hosted session"
    );
    assert_eq!(thread_count(&peer), 0);

    // Main finishes its wake-1 turn and goes idle before Remote Turn 2 wakes it.
    remote_parent_agent
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    remote_session.send(text("Remote 2 done.")).unwrap();
    remote_session
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();

    remote_window.until(|w| wakes_in(w, remote_thread).len() >= 2);
    assert!(wakes_in(&remote_window, remote_thread)[1]
        .1
        .contains("Remote 2 done."));
    assert_eq!(thread_count(&peer), 0);
}

/// AC (ADR 0057): a Subagent hosted here for another machine, whose place
/// on its self-hosted server another wants, ends once its turn has, so a
/// finished one holds no slot; mid-turn it runs on.
#[test]
fn a_hosted_subagent_whose_place_is_wanted_ends_once_its_turn_has() {
    let host = start("hosted-place-wanted");
    write_settings(&host.dir, false);
    let started = call(&host).answer(
        "1",
        "subagent.host_start",
        serde_json::json!({ "task": "look", "cwd": host.dir }),
    );
    let id = started["result"]["subagent"].as_str().unwrap_or_else(|| panic!("{started}")).to_string();
    let provider = host.sessions.recv_timeout(PATIENCE).unwrap();
    let done = || {
        let polled = call(&host).answer("2", "subagent.host_poll", serde_json::json!({ "subagent": id, "after_seq": 0, "timeout_ms": 0 }));
        polled["result"]["done"].as_bool().unwrap_or_else(|| panic!("{polled}"))
    };
    host.spawn.wanted.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!done(), "mid-turn, it runs on");
    provider
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    until("the finished Subagent's Session ended", done);
}

/// AC (ADR 0057): a finished Subagent hosted here for another machine,
/// holding a place on its self-hosted server, rests its span as a Thread's
/// Session does and then ends, though no one waits for the place.
#[test]
fn a_finished_hosted_subagent_holding_a_place_rests_its_span_and_ends() {
    let clock = ferrite_core::clock::Fixture::install(chrono::Local::now());
    let host = start("hosted-place-rested");
    write_settings(&host.dir, false);
    host.spawn.placed.store(true, Ordering::SeqCst);
    let started = call(&host).answer(
        "1",
        "subagent.host_start",
        serde_json::json!({ "task": "look", "cwd": host.dir }),
    );
    let id = started["result"]["subagent"].as_str().unwrap_or_else(|| panic!("{started}")).to_string();
    let provider = host.sessions.recv_timeout(PATIENCE).unwrap();
    let polled = || call(&host).answer("2", "subagent.host_poll", serde_json::json!({ "subagent": id, "after_seq": 0, "timeout_ms": 0 }));
    let seen = polled()["result"]["next_seq"].as_u64().unwrap();
    provider
        .send(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
    until("its turn's end is taken", || polled()["result"]["next_seq"].as_u64().unwrap() > seen);
    let done = || polled()["result"]["done"].as_bool().unwrap();
    clock.advance(HELD_AT_REST - Duration::from_secs(1));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!done(), "within its span, it runs on");
    clock.advance(Duration::from_secs(1));
    until("its span rested, its Session ended", done);
}

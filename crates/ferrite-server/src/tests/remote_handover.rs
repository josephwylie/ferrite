//! A restart on either side of a remote Subagent hands it over: the
//! Server whose Thread follows it, and the Server that hosts it for that
//! Thread. Its turn goes on to its end, each event reaching the Thread
//! once and in order, and what is asked of it after the restart reaches
//! it.

use super::restart::{heard, logged, serve_successor, until_let_go, Relaunched, Taken};
use super::subagents::{call_as_agent, dial, until, write_settings, Link};
use super::*;
use crate::peers::Peers;
use std::sync::atomic::Ordering;

use ferrite_core::activity::{AgentStatus, Subject};
use ferrite_core::TurnOutcome;

/// What the remote Subagent is asked to do first.
const TASK: &str = "Review the build";

/// A Server on a new Store named `name` that reaches the machine `pc`
/// over `link` from its start, as does the Server a restart hands it to.
fn linked(name: &str, link: &Arc<Link>, configure: Configure) -> Harness {
    let dir = scratch(name);
    write_settings(&dir, true);
    let peers = Arc::new(Peers::with(dir.clone(), dial(link), Box::new(Instant::now)));
    let base = dir.join("threads");
    launch(
        dir,
        &base,
        Spawn::new(None),
        peers,
        Taken::default(),
        Tuning::default(),
        configure,
    )
}

/// The machine `pc`: a Server that hosts Subagents for others.
fn host(name: &str) -> Harness {
    let host = start(name);
    write_settings(&host.dir, false);
    host
}

/// Start a Subagent of `thread` on the machine `pc`, working in `checkout`
/// there: its id.
fn spawn_remote(caller: &Harness, thread: ThreadId, checkout: &Path) -> String {
    let started = call_as_agent(
        caller,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "spawn_subagent",
            "arguments": {
                "provider": "codex",
                "machine": "pc",
                "checkout": checkout,
                "title": "Remote Reviewer",
                "task": TASK,
                "mode": "async"
            }
        }),
    );
    assert_eq!(started["result"]["is_error"], false, "{started}");
    let payload: serde_json::Value =
        serde_json::from_str(started["result"]["text"].as_str().unwrap()).unwrap();
    payload["subagentId"].as_str().unwrap().to_string()
}

/// Send the Subagent `sub_id` of `thread` a follow-up, as its agent would.
fn follow_up(caller: &Harness, thread: ThreadId, sub_id: &str, message: &str) -> serde_json::Value {
    let sent = call_as_agent(
        caller,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_send",
            "arguments": { "subagentId": sub_id, "message": message }
        }),
    );
    assert_eq!(sent["result"]["is_error"], false, "{sent}");
    serde_json::from_str(sent["result"]["text"].as_str().unwrap()).unwrap()
}

/// The one Subagent `window` shows in `thread`: its status, and its
/// transcript as one text.
fn subagent(window: &Window, thread: ThreadId) -> Option<(AgentStatus, String)> {
    let view = window.mirrors.view(thread)?;
    let child = view.activity().children().into_iter().next()?;
    let subject = view
        .activity()
        .subject(&Subject::Subagent(child.key().clone()))?;
    let said: Vec<String> = subject
        .transcript()
        .blocks()
        .iter()
        .map(|block| format!("{:?}", block.body))
        .collect();
    Some((child.status(), said.concat()))
}

fn subagent_said(thread: ThreadId, text: &'static str) -> impl Fn(&Window) -> bool {
    move |window| subagent(window, thread).is_some_and(|(_, said)| said.contains(text))
}

fn completed() -> SessionEvent {
    SessionEvent::TurnEnded {
        outcome: TurnOutcome::Completed,
        cost_usd: None,
    }
}

/// Whether the host's provider was told `prompt`.
fn told(host: &Harness, prompt: &str) -> bool {
    host.told.lock().unwrap().prompts.iter().any(|told| told == prompt)
}

/// `thread`'s log in `dir` holds each of the Subagent's text `deltas`
/// once, and as many interruptions as `stops`.
fn logged_once(dir: &Path, thread: ThreadId, deltas: &[&str], stops: usize) {
    for delta in deltas {
        let record = format!("\"text\":\"{delta}\"");
        assert_eq!(logged(dir, thread, &record), 1, "{delta} logged once");
    }
    assert_eq!(logged(dir, thread, "\"interrupted\""), stops, "interrupted only as stopped");
}

/// Mid-turn, a restart of the Server whose Thread follows a remote
/// Subagent hands the Subagent over with the Thread: the successor follows
/// it on its host after the last event the old Server took, so what it
/// said while no Server followed it arrives once; a Decision it asks after
/// the restart is answered there, a follow-up reaches it, and `stop` still
/// stops it on its host.
#[test]
fn a_restart_of_its_caller_hands_a_remote_subagent_over_mid_turn() {
    let pc = host("handover-caller-host");
    let link = Link::to(&pc);
    let caller = linked("handover-caller", &link, Box::new(|_| {}));
    let dir = caller.dir.clone();
    let mut window = attach(&caller.address);
    let (thread, agent) = open(&mut window, &caller);
    window.watch(thread, None);
    let sub_id = spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));
    remote.send(text("BEFORE ")).unwrap();
    window.until(subagent_said(thread, "BEFORE"));

    let reply = window.command(2, Op::Restart { when: When::Now });
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    let Relaunched { taken, .. } = caller.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    // The Subagent works on at its host while no caller follows it.
    remote.send(text("DURING ")).unwrap();

    let Window {
        mut mirrors,
        boot_id,
        instance,
        ..
    } = window;
    let after = mirrors.seq(thread).unwrap();
    let successor = serve_successor(caller, taken, &dir.join("next"));
    let mut back = attach(&successor.address);
    assert_eq!(back.boot_id, boot_id, "the same boot");
    assert_ne!(back.instance, instance, "another Server process");
    std::mem::swap(&mut back.mirrors, &mut mirrors);
    back.watch(thread, Some(Resume { boot_id, after }));
    back.until(subagent_said(thread, "DURING"));
    assert_eq!(back.histories, 0, "handed over, so resumed from its ring");
    agent.send(text("MAIN CARRIED ON")).expect("its own Session was handed over");
    back.until(heard(thread, "MAIN CARRIED ON"));

    remote.send(decision()).unwrap();
    let handle = pending_handle(&mut back, thread, None);
    let answered = back.command(3, allow(thread, &handle));
    assert!(matches!(answered, ServerMessage::Reply { error: None, .. }), "{answered:?}");
    until("the answer reached the host's provider", || {
        pc.answers.lock().unwrap().iter().any(|(id, _)| id == "perm_01")
    });
    remote.send(text("AFTER")).unwrap();
    remote.send(completed()).unwrap();
    back.until(|window| {
        subagent(window, thread).is_some_and(|(status, _)| status == AgentStatus::Idle)
    });
    let (_, said) = subagent(&back, thread).unwrap();
    assert_eq!(said.matches("BEFORE").count(), 1, "{said}");
    assert_eq!(said.matches("DURING").count(), 1, "{said}");
    let at = |text| said.find(text).unwrap();
    assert!(at("BEFORE") < at("DURING") && at("DURING") < at("AFTER"), "{said}");

    let sent = follow_up(&successor, thread, &sub_id, "Check again");
    assert_eq!(sent["status"], "working", "{sent}");
    until("the follow-up reached the host's provider", || told(&pc, "Check again"));
    let stopped = call_as_agent(
        &successor,
        thread,
        "tools.call",
        serde_json::json!({
            "tool": "subagent_stop",
            "arguments": { "subagentId": sub_id }
        }),
    );
    assert_eq!(stopped["result"]["is_error"], false, "{stopped}");
    until("the host stopped its Session", || remote.send(text("UNHEARD")).is_err());

    back.command(4, Op::Stop { when: When::Now });
    assert_eq!(successor.server.join().unwrap(), 0);
    logged_once(&dir, thread, &["BEFORE ", "DURING ", "AFTER"], 1);
}

/// A restart of the caller that fails thaws the Thread here, and with it
/// the remote Subagent: the same Subagent on its host, followed on after
/// the last event taken, so its turn goes on to its end, each event once,
/// and a follow-up reaches it.
#[test]
fn a_caller_whose_restart_fails_follows_its_remote_subagent_on() {
    let pc = host("handover-caller-fails-host");
    let link = Link::to(&pc);
    let caller = linked(
        "handover-caller-fails",
        &link,
        Box::new(|server| {
            server.relaunch = Box::new(|_, _| Err(io::Error::other("no successor")));
        }),
    );
    let mut window = attach(&caller.address);
    let (thread, _agent) = open(&mut window, &caller);
    window.watch(thread, None);
    let sub_id = spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));
    remote.send(text("BEFORE ")).unwrap();
    window.until(subagent_said(thread, "BEFORE"));

    window.command(2, Op::Restart { when: When::Now });
    window.until(|window| !window.notices.is_empty());
    assert_eq!(window.notices, vec![ferrite_core::protocol::NOT_RESTARTED.to_string()]);
    remote.send(text("AFTER")).unwrap();
    remote.send(completed()).unwrap();
    window.until(|window| {
        subagent(window, thread).is_some_and(|(status, _)| status == AgentStatus::Idle)
    });
    let (_, said) = subagent(&window, thread).unwrap();
    assert_eq!(said.matches("BEFORE").count(), 1, "{said}");
    assert!(said.find("BEFORE").unwrap() < said.find("AFTER").unwrap(), "{said}");
    follow_up(&caller, thread, &sub_id, "Check again");
    until("the follow-up reached the host's provider", || told(&pc, "Check again"));

    window.command(3, Op::Stop { when: When::Now });
    assert_eq!(caller.server.join().unwrap(), 0);
    logged_once(&caller.dir, thread, &["BEFORE ", "AFTER"], 0);
}

/// A remote Subagent whose Thread the caller's successor cannot take over
/// is not left running with no owner on its host: it is stopped there.
#[test]
fn a_remote_subagent_not_taken_over_is_stopped_on_its_host() {
    let pc = host("handover-untaken-host");
    let link = Link::to(&pc);
    let caller = linked("handover-untaken", &link, Box::new(|_| {}));
    let dir = caller.dir.clone();
    let mut window = attach(&caller.address);
    let (thread, _agent) = open(&mut window, &caller);
    window.watch(thread, None);
    spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));

    let reply = window.command(2, Op::Restart { when: When::Now });
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    let Relaunched { taken, .. } = caller.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    until("the caller went", || caller.server.is_finished());
    assert!(remote.send(text("HANDED OVER")).is_ok(), "it runs on, handed over");
    // The successor finds the Thread's log written by a later Ferrite.
    let log = dir.join("threads").join(thread.to_string()).join("log.jsonl");
    std::fs::write(log, "{\"schema\":999}\n").unwrap();

    let _successor = serve_successor(caller, taken, &dir.join("next"));
    until("the host stopped its Session", || remote.send(text("UNHEARD")).is_err());
}

/// The machine `pc`, its Server built as `configure` says.
fn host_configured(name: &str, configure: Configure) -> Harness {
    let host = serve_configured(scratch(name), None, Tuning::default(), configure);
    write_settings(&host.dir, false);
    host
}

/// Ask `host` for its Subagent `id`'s events, as a caller polls them.
fn hosted(host: &Harness, id: &str) -> serde_json::Value {
    let params = serde_json::json!({ "subagent": id, "after_seq": 0, "timeout_ms": 0 });
    call(host).answer("1", "subagent.host_poll", params)
}

/// Restart `host`, and take what it hands over as `take` says: as a
/// successor takes it, or not at all. The caller's link reaches the
/// Server that replaces it from then on; `meanwhile` runs while no Server
/// is there.
fn restart_host(
    host: Harness,
    link: &Link,
    take: impl FnOnce(Taken) -> Taken,
    meanwhile: impl FnOnce(),
) -> Harness {
    let mut window = attach(&host.address);
    let reply = window.command(1, Op::Restart { when: When::Now });
    assert!(matches!(reply, ServerMessage::Reply { error: None, .. }), "{reply:?}");
    let Relaunched { taken, .. } = host.relaunched.recv_timeout(PATIENCE).unwrap();
    until_let_go(&mut window);
    meanwhile();
    let next = host.dir.join("next");
    let successor = serve_successor(host, take(taken), &next);
    *link.api.lock().unwrap() = successor.api.clone();
    successor
}

/// Mid-turn, a restart of the Server that hosts a Subagent for a Thread
/// on another machine hands the Subagent over: its provider runs on, the
/// caller asks again through the gap and takes what it said meanwhile
/// once, a Decision it asks after the restart is answered there, a
/// follow-up reaches it, the next Subagent hosted is given a new id, and
/// `stop` still stops it.
#[test]
fn a_restart_of_its_host_hands_a_remote_subagent_over_mid_turn() {
    let pc = host("handover-host");
    let link = Link::to(&pc);
    let caller = linked("handover-host-caller", &link, Box::new(|_| {}));
    let mut window = attach(&caller.address);
    let (thread, _agent) = open(&mut window, &caller);
    window.watch(thread, None);
    let sub_id = spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));
    remote.send(text("BEFORE ")).unwrap();
    window.until(subagent_said(thread, "BEFORE"));

    let pc = restart_host(pc, &link, |taken| taken, || {
        remote.send(text("DURING ")).unwrap();
    });
    window.until(subagent_said(thread, "DURING"));
    assert!(pc.sessions.try_recv().is_err(), "its Session was not started again");

    remote.send(decision()).unwrap();
    let handle = pending_handle(&mut window, thread, None);
    let answered = window.command(2, allow(thread, &handle));
    assert!(matches!(answered, ServerMessage::Reply { error: None, .. }), "{answered:?}");
    until("the answer reached the host's provider", || {
        pc.answers.lock().unwrap().iter().any(|(id, _)| id == "perm_01")
    });
    remote.send(text("AFTER")).unwrap();
    remote.send(completed()).unwrap();
    window.until(|window| {
        subagent(window, thread).is_some_and(|(status, _)| status == AgentStatus::Idle)
    });
    let (_, said) = subagent(&window, thread).unwrap();
    assert_eq!(said.matches("BEFORE").count(), 1, "{said}");
    assert_eq!(said.matches("DURING").count(), 1, "{said}");
    let at = |text| said.find(text).unwrap();
    assert!(at("BEFORE") < at("DURING") && at("DURING") < at("AFTER"), "{said}");
    follow_up(&caller, thread, &sub_id, "Check again");
    until("the follow-up reached the host's provider", || told(&pc, "Check again"));

    let second = spawn_remote(&caller, thread, &pc.dir);
    let _second_remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    let first = hosted(&pc, "rsub-1");
    assert!(first.to_string().contains("BEFORE"), "the first keeps its id: {first}");
    let next = hosted(&pc, "rsub-2");
    assert!(next["result"]["events"].is_array(), "the next has a new one: {next}");

    for id in [&sub_id, &second] {
        let stopped = call_as_agent(
            &caller,
            thread,
            "tools.call",
            serde_json::json!({
                "tool": "subagent_stop",
                "arguments": { "subagentId": id }
            }),
        );
        assert_eq!(stopped["result"]["is_error"], false, "{stopped}");
    }
    until("the host stopped its Session", || remote.send(text("UNHEARD")).is_err());
    window.command(5, Op::Stop { when: When::Now });
    assert_eq!(caller.server.join().unwrap(), 0);
    logged_once(&caller.dir, thread, &["BEFORE ", "DURING ", "AFTER"], 2);
}

/// A Decision answer and two follow-ups sent to a remote Subagent while
/// its host is between Servers wait out the gap: each reaches the host's
/// provider once, in the order they were made, after the successor is up.
#[test]
fn what_is_sent_while_its_host_restarts_arrives_once_in_order() {
    let pc = host("handover-host-gap");
    let link = Link::to(&pc);
    let caller = linked("handover-host-gap-caller", &link, Box::new(|_| {}));
    let mut window = attach(&caller.address);
    let (thread, _agent) = open(&mut window, &caller);
    window.watch(thread, None);
    let sub_id = spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));
    remote.send(decision()).unwrap();
    let handle = pending_handle(&mut window, thread, None);

    let pc = restart_host(pc, &link, |taken| taken, || {
        let dialed = link.dialed.load(Ordering::SeqCst);
        let answered = window.command(2, allow(thread, &handle));
        assert!(matches!(answered, ServerMessage::Reply { error: None, .. }), "{answered:?}");
        follow_up(&caller, thread, &sub_id, "Check again");
        follow_up(&caller, thread, &sub_id, "And once more");
        // The host is asked, and does not answer, before its successor is up.
        until("the caller tried the host", || {
            link.dialed.load(Ordering::SeqCst) >= dialed + 2
        });
    });

    until("all three reached the host's provider", || {
        let heard = &pc.told.lock().unwrap().heard;
        ["perm_01", "Check again", "And once more"]
            .iter()
            .all(|said| heard.iter().any(|heard| heard == said))
    });
    let heard = pc.told.lock().unwrap().heard.clone();
    let at = |said: &str| {
        let found: Vec<usize> = (0..heard.len()).filter(|&at| heard[at] == said).collect();
        assert_eq!(found.len(), 1, "{said} once: {heard:?}");
        found[0]
    };
    assert!(at("perm_01") < at("Check again"), "{heard:?}");
    assert!(at("Check again") < at("And once more"), "{heard:?}");
}

/// A host whose restart fails thaws its hosted Subagent in place: the
/// caller's poll, asked before the restart, is answered when the Subagent
/// speaks again, and the turn ends with each event once.
#[test]
fn a_host_whose_restart_fails_hosts_its_subagent_on() {
    let pc = host_configured(
        "handover-host-fails",
        Box::new(|server| {
            server.relaunch = Box::new(|_, _| Err(io::Error::other("no successor")));
        }),
    );
    let link = Link::to(&pc);
    let caller = linked("handover-host-fails-caller", &link, Box::new(|_| {}));
    let mut window = attach(&caller.address);
    let (thread, _agent) = open(&mut window, &caller);
    window.watch(thread, None);
    let sub_id = spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));
    remote.send(text("BEFORE ")).unwrap();
    window.until(subagent_said(thread, "BEFORE"));

    let mut at_host = attach(&pc.address);
    at_host.command(1, Op::Restart { when: When::Now });
    at_host.until(|window| !window.notices.is_empty());
    assert_eq!(at_host.notices, vec![ferrite_core::protocol::NOT_RESTARTED.to_string()]);
    remote.send(text("AFTER")).unwrap();
    remote.send(completed()).unwrap();
    window.until(|window| {
        subagent(window, thread).is_some_and(|(status, _)| status == AgentStatus::Idle)
    });
    let (_, said) = subagent(&window, thread).unwrap();
    assert_eq!(said.matches("BEFORE").count(), 1, "{said}");
    assert!(said.find("BEFORE").unwrap() < said.find("AFTER").unwrap(), "{said}");
    follow_up(&caller, thread, &sub_id, "Check again");
    until("the follow-up reached the host's provider", || told(&pc, "Check again"));
}

/// A host that restarts without handing its Subagents over, as a
/// `ferrited` from before this hand-over does, knows the Subagent no
/// more: the caller's Subagent ends its turn, failed, and does not wait
/// on it.
#[test]
fn a_host_that_restarts_without_handing_over_ends_the_subagents_turn() {
    let pc = host("handover-host-older");
    let link = Link::to(&pc);
    let caller = linked("handover-host-older-caller", &link, Box::new(|_| {}));
    let mut window = attach(&caller.address);
    let (thread, _agent) = open(&mut window, &caller);
    window.watch(thread, None);
    spawn_remote(&caller, thread, &pc.dir);
    let remote = pc.sessions.recv_timeout(PATIENCE).unwrap();
    until("its task reached the host", || told(&pc, TASK));
    remote.send(text("BEFORE ")).unwrap();
    window.until(subagent_said(thread, "BEFORE"));

    let _pc = restart_host(pc, &link, |_| Taken::default(), || {});
    window.until(|window| {
        subagent(window, thread).is_some_and(|(status, _)| status == AgentStatus::Failed)
    });
    let (_, said) = subagent(&window, thread).unwrap();
    assert!(said.contains("No hosted subagent"), "{said}");
}

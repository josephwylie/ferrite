//! The Factory through the Server (#220, ADR 0037): a one-off Task
//! started by the CLI or a window runs a Worker in its own worktree, is
//! reported finished or unable, is stopped, resumed and deleted, and the
//! windows hear what needs the operator. No window is needed for any of
//! it but the alerts.

use super::*;

/// A Project on a fresh repository: the harness, its Project's id and the
/// repository.
fn factory_project(name: &str) -> (Harness, String, PathBuf) {
    let harness = start(name);
    let repo = repo_in(&harness.dir);
    let opened = call(&harness).answer("p", "project.open", serde_json::json!({ "cwd": repo }));
    let project = opened["result"]["project"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{opened}"))
        .to_string();
    (harness, project, repo)
}

/// A call from inside `thread` that succeeds: its result.
fn ok_in(
    harness: &Harness,
    thread: ThreadId,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let (status, said, refused) = cli_in(&harness.api, thread, method, params);
    assert_eq!((status, refused.len()), (0, 0), "{method}: {refused:?}");
    said[0]["result"].clone()
}

/// Stop the Server as `ferrite server stop` does and serve its Store
/// again: a restart.
// A successor takes the store as `exec` hands it over (Unix).
#[cfg(unix)]
fn restart(harness: Harness) -> Harness {
    let mut control = attach(&harness.address);
    control.command(226, Op::Stop { when: When::Now });
    assert_eq!(harness.server.join().unwrap(), 0);
    gone(&harness.address);
    gone(&harness.api);
    serve_in(harness.dir.clone(), None)
}

/// Ask until `done` holds of the Task's JSON, for at most [`PATIENCE`].
fn task_until(
    caller: &mut Caller,
    task: &str,
    done: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let got = caller.answer("g", "task.get", serde_json::json!({ "task": task }));
        let task = got["result"]["task"].clone();
        if done(&task) {
            return task;
        }
        assert!(Instant::now() < deadline, "timed out: {got}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A Task's Worker once it has one.
fn worker_of(caller: &mut Caller, task: &str) -> ThreadId {
    let task = task_until(caller, task, |task| task["worker"].is_u64());
    ThreadId::new(task["worker"].as_u64().unwrap())
}

/// What the agent of `thread` was told, as `agent.read` gives it.
fn read(caller: &mut Caller, thread: ThreadId) -> String {
    let read = caller.answer("r", "agent.read", serde_json::json!({ "thread": thread }));
    read["result"]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Until `thread` was told `text`.
fn told(caller: &mut Caller, thread: ThreadId, text: &str) -> String {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let read = read(caller, thread);
        if read.contains(text) {
            return read;
        }
        assert!(Instant::now() < deadline, "never told {text:?}: {read}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn started(said: &[serde_json::Value]) -> String {
    said[0]["result"]["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{said:?}"))
        .to_string()
}

/// AC: a fresh Factory is empty and starts nothing; `task start` from the
/// CLI makes a Task, its worktree and branch, and one Worker owned by it
/// with its instructions; the Worker's report (naming only its own
/// Thread) completes it, and the same report again changes nothing. No
/// window is attached throughout.
#[test]
fn a_task_from_the_cli_runs_one_worker_in_its_own_worktree_with_no_window() {
    let (harness, project, repo) = factory_project("factory-cli");
    let mut caller = call(&harness);
    let listed = caller.answer("1", "task.list", serde_json::json!({ "project": project }));
    assert_eq!(listed["result"]["tasks"], serde_json::json!([]), "{listed}");
    assert!(harness.sessions.try_recv().is_err(), "nothing started");

    let (status, said, refused) = cli(
        &harness.api,
        "task.start",
        serde_json::json!({
            "instructions": "Fix the flaky test\nIt fails one run in ten.",
            "cwd": repo,
        }),
    );
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    let task = started(&said);
    assert_eq!(said[0]["result"]["task"]["title"], "Fix the flaky test");
    let _agent = harness
        .sessions
        .recv_timeout(PATIENCE)
        .expect("a Worker started");
    let worker = worker_of(&mut caller, &task);

    let info = caller.answer("2", "thread.get", serde_json::json!({ "thread": worker }));
    let info = &info["result"]["thread"];
    assert_eq!(info["owner"], serde_json::json!({ "task": task }), "{info}");
    assert_eq!(info["branch"], format!("factory/{task}"), "{info}");
    let tree = PathBuf::from(info["worktree"].as_str().expect("its own worktree"));
    assert!(tree.join("file.txt").exists(), "{info}");
    assert_eq!(
        task_until(&mut caller, &task, |_| true)["worktree"],
        serde_json::json!(tree)
    );
    let told = told(&mut caller, worker, "It fails one run in ten.");
    assert!(told.contains("outcome `finished`"), "{told}");

    let report = || {
        cli_in(
            &harness.api,
            worker,
            "report.outcome",
            serde_json::json!({ "outcome": "finished",
                "summary": "Fixed the race in setup" }),
        )
    };
    let (status, said, refused) = report();
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    assert_eq!(said[0]["result"]["changed"], true, "{said:?}");
    let done = task_until(&mut caller, &task, |task| task["status"] == "completed");
    assert_eq!(done["result"], "Fixed the race in setup");
    let (_, said, _) = report();
    assert_eq!(
        said[0]["result"]["changed"], false,
        "a repeat changes nothing"
    );
    assert!(harness.sessions.try_recv().is_err(), "and starts nothing");

    let (_, _, refused) = cli_in(
        &harness.api,
        ThreadId::new(999),
        "report.outcome",
        serde_json::json!({ "outcome": "finished", "summary": "x" }),
    );
    assert_eq!(refused[0]["error"]["code"], "not_a_worker", "{refused:?}");
}

/// AC: a Worker at rest without a report is prompted once; with still no
/// report its Task needs the operator, and the window is told (toast,
/// chime and system notification) and counts it; an unable report moves
/// a Task there with what was tried. Nothing reaches the Inbox.
#[test]
fn a_worker_that_never_reports_is_prompted_once_then_needs_the_operator() {
    let (harness, project, repo) = factory_project("factory-at-rest");
    let mut window = cockpit(&harness);
    let mut caller = call(&harness);
    let task = caller.answer(
        "1",
        "task.start",
        serde_json::json!({ "instructions": "Tidy the README", "project": project, "cwd": repo }),
    )["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let agent = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let worker = worker_of(&mut caller, &task);

    told_prompts(&harness, 1);
    turn_ends(&agent);
    let deadline = Instant::now() + PATIENCE;
    while !read(&mut caller, worker).contains("without reporting") {
        assert!(Instant::now() < deadline, "never asked to report");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        task_until(&mut caller, &task, |_| true)["status"],
        "working"
    );
    turn_ends(&agent);
    let stuck = task_until(&mut caller, &task, |task| task["status"] == "needs_human");
    assert_eq!(
        read(&mut caller, worker)
            .matches("without reporting")
            .count(),
        1,
        "asked once"
    );
    assert!(stuck["reason"].as_str().is_some(), "{stuck}");

    let project_id: ferrite_core::project::ProjectId =
        serde_json::from_value(serde_json::json!(project.parse::<u64>().unwrap())).unwrap();
    pump_until(&mut window, |window| {
        window.factory(window.first_machine()).needs_you(project_id) == 1
    });
    pump_until_asked(&mut window, |asked| {
        asked.iter().any(|asked| {
            matches!(
                asked,
                ferrite_client::cockpit::Asked::TaskAlert {
                    status: ferrite_core::factory_board::Status::NeedsHuman,
                    ..
                }
            )
        })
    });
    assert!(window.needs_you().is_empty(), "nothing in the Inbox");
}

/// A window reading one message at a time hears a Task's alert after the
/// board that shows the Task in the alert's state, and the alert says the
/// event itself: nothing it shows is read from a later board.
#[test]
fn a_task_alert_follows_its_board_and_says_its_event() {
    let (harness, project, repo) = factory_project("factory-alert-order");
    let window = attach(&harness.address);
    let mut caller = call(&harness);
    let task = caller.answer(
        "1",
        "task.start",
        serde_json::json!({ "instructions": "Migrate the data", "project": project, "cwd": repo }),
    )["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _agent = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let worker = worker_of(&mut caller, &task);
    ok_in(
        &harness,
        worker,
        "report.outcome",
        serde_json::json!({ "outcome": "unable", "summary": "No access to the staging data" }),
    );

    let mut shown = None;
    let deadline = Instant::now() + PATIENCE;
    let alert = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no alert");
        let Ok(message) = window.client.messages.recv_timeout(left) else {
            continue;
        };
        match &message {
            ServerMessage::Factory { board, .. } => {
                if let Some(found) = board.tasks.iter().find(|found| found.id == task) {
                    shown = Some(found.status);
                }
            }
            ServerMessage::TaskAlert { task: alerted, .. } if *alerted == task => break message,
            _ => {}
        }
    };
    let ServerMessage::TaskAlert { status, .. } = &alert else {
        unreachable!()
    };
    assert_eq!(*status, ferrite_core::factory_board::Status::NeedsHuman, "{alert:?}");
    assert_eq!(shown, Some(*status), "the board before the alert shows it");
    assert_eq!(
        serde_json::to_value(&alert).unwrap()["detail"],
        "No access to the staging data",
        "{alert:?}"
    );
}

/// AC (case 13): a Worker whose turn ended while a background task or a
/// Subagent still runs is not prompted to report; once both settle it is,
/// once.
#[test]
fn a_worker_with_background_work_or_a_subagent_running_is_not_prompted() {
    use ferrite_core::activity::{ActivityEvent, AgentInfo, AgentKey, AgentStatus, Subject};
    use ferrite_core::progress::{ProgressEvent, TaskStatus};
    let (harness, project, repo) = factory_project("factory-busy");
    let mut caller = call(&harness);
    let task = caller.answer(
        "1",
        "task.start",
        serde_json::json!({ "instructions": "Run the build", "project": project, "cwd": repo }),
    )["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let agent = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let worker = worker_of(&mut caller, &task);
    let background = |status| SessionEvent::Progress {
        event: ProgressEvent::Background {
            id: "shell".into(),
            label: "cargo build".into(),
            status,
            detail: String::new(),
        },
    };
    let child = AgentKey::new(ferrite_core::provider::Provider::Claude, "claude-1", "child");
    let mut info = AgentInfo::new(child.clone());
    info.parent = Some(Subject::Main);
    let subagent = |state| {
        SessionEvent::Activity(ActivityEvent::Status {
            key: child.clone(),
            state,
        })
    };
    told_prompts(&harness, 1);
    agent.send(background(TaskStatus::Working)).unwrap();
    agent
        .send(SessionEvent::Activity(ActivityEvent::Discovered(info)))
        .unwrap();
    agent.send(subagent(AgentStatus::Working)).unwrap();
    turn_ends(&agent);
    let held = |caller: &mut Caller, why: &str| {
        std::thread::sleep(Duration::from_millis(300));
        assert!(!read(caller, worker).contains("without reporting"), "{why}");
        assert_eq!(task_until(caller, &task, |_| true)["status"], "working");
    };
    held(&mut caller, "prompted while both run");

    agent.send(background(TaskStatus::Completed)).unwrap();
    held(&mut caller, "prompted while the Subagent runs");

    agent.send(subagent(AgentStatus::Idle)).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !read(&mut caller, worker).contains("without reporting") {
        assert!(Instant::now() < deadline, "never asked to report");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        read(&mut caller, worker)
            .matches("without reporting")
            .count(),
        1
    );
}

/// AC: Stop interrupts the Worker and stops the Task; Resume prompts it
/// on; what the operator says to the Worker from a window is recorded on
/// the Task; Delete is refused while it works, and removes its worktree
/// only when clean, saying so otherwise, and never its branch.
#[test]
fn a_task_is_stopped_resumed_and_deleted_leaving_dirty_work_alone() {
    use ferrite_engine::workspace::git_for_tests as git;
    let (harness, project, repo) = factory_project("factory-stop");
    let mut window = attach(&harness.address);
    let mut caller = call(&harness);
    let start = |window: &mut Window, id: u64, instructions: &str| {
        let reply = window.command(
            id,
            Op::Task {
                action: protocol::TaskAction::Start {
                    project: serde_json::from_value(serde_json::json!(project
                        .parse::<u64>()
                        .unwrap()))
                    .unwrap(),
                    instructions: instructions.into(),
                    request: Some(format!("ask-{id}")),
                    workflow: None,
                    pr: None,
                },
            },
        );
        match reply {
            ServerMessage::Reply {
                ok: Some(Done::Task { task }),
                ..
            } => task,
            reply => panic!("{reply:?}"),
        }
    };
    let task = start(&mut window, 10, "Rename the config key");
    assert_eq!(
        start(&mut window, 10, "Rename the config key"),
        task,
        "one Task per ask"
    );
    let agent = harness
        .sessions
        .recv_timeout(PATIENCE)
        .unwrap();
    let worker = worker_of(&mut caller, &task);

    let refused = caller.answer("1", "task.delete", serde_json::json!({ "task": task }));
    assert_eq!(refused["error"]["code"], "not_now", "{refused}");

    // The operator steers the Worker from its Task: recorded on the Task.
    window.command(
        11,
        Op::Send {
            thread: worker,
            text: "Keep the old key as an alias".into(),
            prompt_id: None,
        },
    );
    let said = task_until(&mut caller, &task, |task| {
        task["activity"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["text"] == "Keep the old key as an alias")
    });
    let entry = said["activity"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["text"] == "Keep the old key as an alias")
        .unwrap()
        .clone();
    assert_eq!(entry["by"], "operator");

    let stopped = caller.answer("2", "task.stop", serde_json::json!({ "task": task }));
    assert_eq!(stopped["result"]["task"]["status"], "stopped", "{stopped}");
    let again = caller.answer("3", "task.stop", serde_json::json!({ "task": task }));
    assert_eq!(again["result"]["changed"], false, "{again}");
    // The interrupt lands: the turn ends.
    let steer = harness.queued.lock().unwrap().last().unwrap().clone();
    reads_queued(&agent, steer);
    turn_ends(&agent);
    caller.answer("w", "agent.wait", serde_json::json!({ "thread": worker }));

    let resumed = caller.answer("4", "task.resume", serde_json::json!({ "task": task }));
    assert!(resumed.get("error").is_none(), "{resumed}");
    task_until(&mut caller, &task, |task| task["status"] == "working");
    let deadline = Instant::now() + PATIENCE;
    while !read(&mut caller, worker).contains("resumed this task") {
        assert!(Instant::now() < deadline, "never told to carry on");
        std::thread::sleep(Duration::from_millis(10));
    }
    turn_ends(&agent);
    caller.answer("5", "task.stop", serde_json::json!({ "task": task }));

    // Dirty: deleted, the worktree left and said so, its branch kept.
    let tree = PathBuf::from(
        task_until(&mut caller, &task, |_| true)["worktree"]
            .as_str()
            .unwrap(),
    );
    std::fs::write(tree.join("notes.txt"), "mine\n").unwrap();
    let deleted = caller.answer("6", "task.delete", serde_json::json!({ "task": task }));
    let kept = deleted["result"]["kept"]
        .as_str()
        .unwrap_or_else(|| panic!("{deleted}"));
    assert!(kept.contains("uncommitted"), "{kept}");
    assert!(tree.join("notes.txt").exists());
    assert!(
        !git(&repo, &["branch", "--list", &format!("factory/{task}")])
            .trim()
            .is_empty()
    );
    let gone = caller.answer("7", "task.get", serde_json::json!({ "task": task }));
    assert_eq!(gone["error"]["code"], "unknown_task", "{gone}");
    let parked = caller.answer("8", "thread.get", serde_json::json!({ "thread": worker }));
    assert_eq!(
        parked["error"]["code"], "unknown_thread",
        "the Worker went with its Task"
    );

    // Clean: its worktree goes, its branch stays.
    let clean = start(&mut window, 20, "Bump the version");
    worker_of(&mut caller, &clean);
    let _ = harness.sessions.recv_timeout(Duration::from_secs(5));
    caller.answer("9", "task.stop", serde_json::json!({ "task": clean }));
    let tree = PathBuf::from(
        task_until(&mut caller, &clean, |_| true)["worktree"]
            .as_str()
            .unwrap(),
    );
    let deleted = caller.answer("10", "task.delete", serde_json::json!({ "task": clean }));
    assert!(deleted["result"].get("kept").is_none(), "{deleted}");
    assert!(!tree.exists());
    assert!(
        !git(&repo, &["branch", "--list", &format!("factory/{clean}")])
            .trim()
            .is_empty()
    );
}

/// A Task deleted just before the Server stops takes its Worker and its
/// worktree with it, however slow the disk.
#[test]
fn a_task_deleted_as_the_server_stops_leaves_nothing() {
    use ferrite_core::disk::slow;
    let (harness, project, _repo) = factory_project("factory-delete-stop");
    let mut window = attach(&harness.address);
    let mut caller = call(&harness);
    let started = caller.answer("1", "task.start", serde_json::json!({ "project": project, "instructions": "Bump" }));
    let task = started["result"]["task"]["id"].as_str().unwrap_or_else(|| panic!("{started}")).to_string();
    let worker = worker_of(&mut caller, &task);
    let agent = harness.sessions.recv_timeout(PATIENCE).unwrap();
    caller.answer("2", "task.stop", serde_json::json!({ "task": task }));
    turn_ends(&agent);
    caller.answer("3", "agent.wait", serde_json::json!({ "thread": worker }));
    let tree = task_until(&mut caller, &task, |task| task["worktree"].is_string());
    let tree = PathBuf::from(tree["worktree"].as_str().unwrap());
    assert!(tree.exists());

    slow::delay(Duration::from_millis(100));
    let delete = Op::Task { action: protocol::TaskAction::Delete { task } };
    for (id, op) in [(20, delete), (21, Op::Stop { when: When::Now })] {
        window.client.send(&ClientMessage::Command(protocol::Command { id, op })).unwrap();
    }
    assert_eq!(harness.server.join().unwrap(), 0);
    slow::delay(Duration::ZERO);

    assert!(!tree.exists(), "its worktree stayed");
    assert!(!harness.dir.join("threads").join(worker.to_string()).exists(), "its Worker stayed");
}

/// G7: a save is checked against the skills the Server finds installed
/// in the Workflow's Project, the same from the CLI and from a window,
/// whatever the window believes is installed.
#[test]
fn a_save_is_checked_against_the_servers_skills_from_the_cli_and_a_window() {
    let (harness, project, _repo) = factory_project("factory-skills");
    *harness.installed.lock().unwrap() = Some(vec!["tdd".into()]);
    let mut window = attach(&harness.address);
    let (status, said, refused) = cli(
        &harness.api,
        "workflow.create",
        serde_json::json!({ "project": project, "name": "Skilled" }),
    );
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    let workflow = said[0]["result"]["workflow"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let step = said[0]["result"]["workflow"]["draft"]["steps"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let edit = |skills: serde_json::Value| {
        let (status, said, refused) = cli(
            &harness.api,
            "step.edit",
            serde_json::json!({
                "workflow": workflow, "step": step, "instructions": "Do it", "skills": skills,
            }),
        );
        assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
        said[0]["result"]["problems"].to_string()
    };
    let missing = "the skill changelog is not installed for";
    let problems = edit(serde_json::json!(["changelog"]));
    assert!(problems.contains(missing), "{problems}");

    let (_, _, refused) = cli(
        &harness.api,
        "workflow.save",
        serde_json::json!({ "workflow": workflow }),
    );
    let from_cli = refused[0]["error"]["message"].to_string();
    assert!(from_cli.contains(missing), "{refused:?}");
    let believed = vec![(ferrite_core::provider::Provider::Claude, vec!["changelog".into()])];
    let from_window = match window.command(
        1,
        Op::Workflow {
            action: protocol::WorkflowAction::Save {
                workflow: workflow.clone(),
                skills: believed,
            },
        },
    ) {
        ServerMessage::Reply {
            error: Some(error), ..
        } => error.message,
        reply => panic!("{reply:?}"),
    };
    assert!(from_window.contains(missing), "{from_window}");

    edit(serde_json::json!(["tdd"]));
    let (status, said, refused) = cli(
        &harness.api,
        "workflow.save",
        serde_json::json!({ "workflow": workflow }),
    );
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    assert_eq!(said[0]["result"]["version"], 1, "{said:?}");
}

/// AC (#221): a Workflow authored wholly from the CLI, with custom Step
/// names, is saved as version 1 and that starts nothing; a Task on it
/// runs its Steps one at a time, each Worker on its own Step's Provider,
/// model and Effort, told its instructions and skills, the Task's request
/// and the earlier Steps' results, in the Task's one worktree. Editing
/// and saving version 2 while it runs changes nothing for it, and the
/// last Step's plain (non-PR) result completes it.
#[test]
fn a_workflow_task_runs_each_step_with_its_own_agent_and_context() {
    let (harness, project, repo) = factory_project("factory-workflow");
    let mut caller = call(&harness);
    let author = |method: &str, params: serde_json::Value| {
        let (status, said, refused) = cli(&harness.api, method, params);
        assert_eq!((status, refused.len()), (0, 0), "{method}: {refused:?}");
        said[0]["result"].clone()
    };
    let made = author(
        "workflow.create",
        serde_json::json!({ "project": project, "name": "Release notes" }),
    );
    let workflow = made["workflow"]["id"].as_str().unwrap().to_string();
    assert_eq!(made["workflow"]["draft"]["name"], "Release notes", "{made}");
    let scout = made["workflow"]["draft"]["steps"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    author(
        "step.edit",
        serde_json::json!({
            "workflow": workflow, "step": scout, "name": "Scout",
            "instructions": "Map the code", "on_finished": "next",
        }),
    );
    let added = author("step.add", serde_json::json!({ "workflow": workflow }));
    let writer = added["step"].as_str().unwrap().to_string();
    let edited = author(
        "step.edit",
        serde_json::json!({
            "workflow": workflow, "step": writer, "name": "Writer",
            "instructions": "Write the changelog", "skills": ["changelog"],
            "provider": "codex", "model": "gpt-test", "effort": "high",
            "on_finished": "complete",
        }),
    );
    assert_eq!(edited["problems"], serde_json::json!([]), "{edited}");
    let saved = author("workflow.save", serde_json::json!({ "workflow": workflow }));
    assert_eq!(saved["version"], 1, "{saved}");
    assert!(
        harness.sessions.try_recv().is_err(),
        "saving starts nothing"
    );

    let (status, said, refused) = cli(
        &harness.api,
        "task.start",
        serde_json::json!({
            "instructions": "Release notes for 2.0", "cwd": repo, "workflow": workflow,
        }),
    );
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    let task = started(&said);
    let _first = harness
        .sessions
        .recv_timeout(PATIENCE)
        .expect("Scout's Worker");
    let scouting = worker_of(&mut caller, &task);
    let mapped = told(&mut caller, scouting, "Map the code");
    assert!(mapped.contains("Release notes for 2.0"), "{mapped}");
    assert!(harness.sessions.try_recv().is_err(), "one Step at a time");

    author(
        "step.edit",
        serde_json::json!({
            "workflow": workflow, "step": writer, "instructions": "Write it twice",
        }),
    );
    let again = author("workflow.save", serde_json::json!({ "workflow": workflow }));
    assert_eq!(again["version"], 2, "{again}");

    let (status, _, refused) = cli_in(
        &harness.api,
        scouting,
        "report.outcome",
        serde_json::json!({ "outcome": "finished", "summary": "Found three modules" }),
    );
    assert_eq!((status, refused.len()), (0, 0), "{refused:?}");
    let _second = harness
        .sessions
        .recv_timeout(PATIENCE)
        .expect("Writer's Worker");
    let moved = task_until(&mut caller, &task, |task| {
        task["worker"].is_u64() && task["worker"] != serde_json::json!(scouting)
    });
    assert_eq!(moved["status"], "working", "{moved}");
    assert_eq!(moved["workflow"]["version"], 1, "it keeps its version");
    let writing = ThreadId::new(moved["worker"].as_u64().unwrap());
    let told = told(&mut caller, writing, "Write the changelog");
    for expected in [
        "Write the changelog",
        "changelog",
        "Release notes for 2.0",
        "Found three modules",
        "Writer",
    ] {
        assert!(told.contains(expected), "{expected}: {told}");
    }
    assert!(!told.contains("twice"), "version 1's instructions: {told}");
    let launches = harness.launches.lock().unwrap().clone();
    assert_eq!(
        launches.last(),
        Some(&(
            Provider::Codex,
            Some("gpt-test".into()),
            Some("high".into())
        )),
        "{launches:?}"
    );
    let tree = |thread: ThreadId, caller: &mut Caller| {
        caller.answer("t", "thread.get", serde_json::json!({ "thread": thread }))["result"]
            ["thread"]["worktree"]
            .clone()
    };
    assert_eq!(
        tree(writing, &mut caller),
        tree(scouting, &mut caller),
        "one shared worktree"
    );

    cli_in(
        &harness.api,
        writing,
        "report.outcome",
        serde_json::json!({ "outcome": "finished", "summary": "Wrote CHANGELOG.md" }),
    );
    let done = task_until(&mut caller, &task, |task| task["status"] == "completed");
    assert_eq!(done["result"], "Wrote CHANGELOG.md");
    assert!(harness.sessions.try_recv().is_err(), "nothing more started");
}

/// A Step due while a restart is pending waits for it: nothing starts
/// meanwhile, and the Server the restart hands over to starts its Worker.
/// Its Task is never stopped (ADR 0054).
#[test]
fn a_step_due_while_a_restart_is_pending_starts_after_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = scratch("factory-restart-step");
    let passes = Arc::<AtomicUsize>::default();
    let counted = passes.clone();
    let harness = serve_configured(
        dir.clone(),
        None,
        Tuning::default(),
        Box::new(move |server| server.passes = counted),
    );
    let repo = repo_in(&harness.dir);
    let mut caller = call(&harness);
    let opened = caller.answer("p", "project.open", serde_json::json!({ "cwd": repo }));
    let project = opened["result"]["project"]["id"].as_str().unwrap().to_string();
    let author = |method: &str, params: serde_json::Value| {
        let (status, said, refused) = cli(&harness.api, method, params);
        assert_eq!((status, refused.len()), (0, 0), "{method}: {refused:?}");
        said[0]["result"].clone()
    };
    let made = author(
        "workflow.create",
        serde_json::json!({ "project": project, "name": "Two steps" }),
    );
    let workflow = made["workflow"]["id"].as_str().unwrap().to_string();
    let scout = made["workflow"]["draft"]["steps"][0]["id"].as_str().unwrap().to_string();
    author(
        "step.edit",
        serde_json::json!({
            "workflow": workflow, "step": scout, "name": "Scout",
            "instructions": "Map the code", "on_finished": "next",
        }),
    );
    let added = author("step.add", serde_json::json!({ "workflow": workflow }));
    let writer = added["step"].as_str().unwrap().to_string();
    author(
        "step.edit",
        serde_json::json!({
            "workflow": workflow, "step": writer, "name": "Writer",
            "instructions": "Write it up", "on_finished": "complete",
        }),
    );
    author("workflow.save", serde_json::json!({ "workflow": workflow }));
    let (_, said, _) = cli(
        &harness.api,
        "task.start",
        serde_json::json!({ "instructions": "Notes", "cwd": repo, "workflow": workflow }),
    );
    let task = started(&said);
    let _scout = harness.sessions.recv_timeout(PATIENCE).expect("Scout's Worker");
    let scouting = worker_of(&mut caller, &task);

    // Its Session cannot be frozen yet: the restart is due and waits.
    harness.spawn.parked.busy.lock().unwrap().insert(0);
    let mut window = attach(&harness.address);
    window.command(1, Op::Restart { when: When::Now });
    // The pass that heard it has ended, the restart due.
    let heard = passes.load(Ordering::SeqCst);
    let deadline = Instant::now() + PATIENCE;
    while passes.load(Ordering::SeqCst) <= heard {
        assert!(Instant::now() < deadline, "the pump never passed again");
        std::thread::sleep(Duration::from_millis(5));
    }
    ok_in(
        &harness,
        scouting,
        "report.outcome",
        serde_json::json!({ "outcome": "finished", "summary": "Found three modules" }),
    );
    let due = task_until(&mut caller, &task, |_| true);
    assert_eq!(due["status"], "working", "not stopped: {due}");
    assert!(harness.sessions.try_recv().is_err(), "nothing starts while it is due");

    harness.spawn.parked.busy.lock().unwrap().remove(&0);
    let restart::Relaunched { taken, .. } = harness.relaunched.recv_timeout(PATIENCE).unwrap();
    let successor = restart::serve_successor(harness, taken, &dir.join("next"));
    let _writer = successor
        .sessions
        .recv_timeout(PATIENCE)
        .expect("the successor starts Writer's Worker");
    let mut caller = call(&successor);
    let moved = task_until(&mut caller, &task, |task| {
        task["worker"].is_u64() && task["worker"] != serde_json::json!(scouting)
    });
    assert_eq!(moved["status"], "working", "{moved}");
    told(&mut caller, ThreadId::new(moved["worker"].as_u64().unwrap()), "Write it up");
}

mod coordinator;
mod direction;
#[cfg(unix)]
mod interrogate_core;
mod merging;
mod recovery;
#[cfg(unix)]
mod review_server;

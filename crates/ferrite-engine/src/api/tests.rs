//! The API without a Server: the wait rules, the operations' one
//! declaration and the wire it makes — frozen like the client contract,
//! one request fixture per operation under `fixtures/v1`, append-only —
//! and the CLI read from it. The Server answering over its socket is in
//! `server::tests`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::cli::{self, Context};
use super::schema::*;
use super::*;
use ferrite_core::drive;
use ferrite_core::endpoint::GivenBack;
use ferrite_core::protocol::{WireAnswer, WireSound};

// ------------------------------------------------------------ waiting

fn seen(attention: Attention) -> Seen {
    Seen {
        attention,
        starting: false,
        ended: false,
    }
}

fn starting() -> Seen {
    Seen {
        attention: Attention::Idle,
        starting: true,
        ended: false,
    }
}

fn at(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}

/// Herdr's rule: the idle a prompt was sent from never answers its wait;
/// the agent must be seen at work first, and then settle.
#[test]
fn a_prompts_wait_settles_only_after_its_agent_was_seen_working() {
    let start = Instant::now();
    let mut wait = Wait::after_prompt(None, start);

    assert_eq!(wait.observe(seen(Attention::Idle), start), None);
    assert_eq!(wait.observe(seen(Attention::Done), at(start, 100)), None);
    assert_eq!(wait.observe(seen(Attention::Working), at(start, 200)), None);
    assert_eq!(
        wait.observe(seen(Attention::Working), at(start, 60_000)),
        None
    );
    assert_eq!(
        wait.observe(seen(Attention::Done), at(start, 61_000)),
        Some(Settled::Reached)
    );
}

/// An agent that stops at a Decision was at work: the wait settles
/// `blocked`, at once.
#[test]
fn a_prompts_wait_settles_blocked_when_its_agent_asks_a_decision() {
    let start = Instant::now();
    let mut wait = Wait::after_prompt(None, start);

    assert_eq!(
        wait.observe(seen(Attention::Blocked), at(start, 300)),
        Some(Settled::Reached)
    );
}

#[test]
fn a_prompt_whose_agent_shows_no_work_stalls_after_five_seconds() {
    let start = Instant::now();
    let mut wait = Wait::after_prompt(None, start);

    assert_eq!(wait.observe(seen(Attention::Idle), start), None);
    assert_eq!(wait.observe(seen(Attention::Idle), at(start, 4_999)), None);
    assert_eq!(
        wait.observe(seen(Attention::Idle), at(start, 5_000)),
        Some(Settled::Stalled)
    );
}

/// A Session still starting holds the prompt: the five seconds count
/// from when it is up, not from the request.
#[test]
fn the_stall_clock_waits_for_the_session_to_be_up() {
    let start = Instant::now();
    let mut wait = Wait::after_prompt(None, start);

    assert_eq!(wait.observe(starting(), start), None);
    assert_eq!(wait.observe(starting(), at(start, 20_000)), None);
    assert_eq!(wait.observe(seen(Attention::Idle), at(start, 21_000)), None);
    assert_eq!(wait.observe(seen(Attention::Idle), at(start, 25_999)), None);
    assert_eq!(
        wait.observe(seen(Attention::Idle), at(start, 26_000)),
        Some(Settled::Stalled)
    );
}

#[test]
fn a_timeout_shorter_than_the_stall_comes_first() {
    let start = Instant::now();
    let mut wait = Wait::after_prompt(Some(Duration::from_secs(2)), start);

    assert_eq!(wait.observe(seen(Attention::Idle), at(start, 1_999)), None);
    assert_eq!(
        wait.observe(seen(Attention::Idle), at(start, 2_000)),
        Some(Settled::TimedOut)
    );
}

/// The timeout counts from the request, through the work.
#[test]
fn a_prompts_wait_times_out_while_its_agent_still_works() {
    let start = Instant::now();
    let mut wait = Wait::after_prompt(Some(Duration::from_secs(30)), start);

    assert_eq!(wait.observe(seen(Attention::Working), start), None);
    assert_eq!(
        wait.observe(seen(Attention::Working), at(start, 30_000)),
        Some(Settled::TimedOut)
    );
}

/// `agent.wait` has no prompt to see land: an agent already at rest
/// answers at once.
#[test]
fn a_plain_wait_answers_at_once_when_the_agent_is_settled() {
    let start = Instant::now();
    for attention in [Attention::Idle, Attention::Done, Attention::Blocked] {
        let mut wait = Wait::until(Until::Settled, None, start);
        assert_eq!(wait.observe(seen(attention), start), Some(Settled::Reached));
    }
    let mut wait = Wait::until(Until::Settled, None, start);
    assert_eq!(wait.observe(seen(Attention::Working), start), None);
    assert_eq!(
        wait.observe(starting(), at(start, 60_000)),
        Some(Settled::Reached)
    );
}

#[test]
fn a_wait_until_one_attention_passes_every_other() {
    let start = Instant::now();
    let mut wait = Wait::until(Until::Attention(Attention::Blocked), None, start);

    for (ms, attention) in [
        (0, Attention::Idle),
        (100, Attention::Working),
        (200, Attention::Done),
        (60_000, Attention::Idle),
    ] {
        assert_eq!(wait.observe(seen(attention), at(start, ms)), None);
    }
    assert_eq!(
        wait.observe(seen(Attention::Blocked), at(start, 60_100)),
        Some(Settled::Reached)
    );
}

// ------------------------------------------------------ the declaration

/// The operations, in the order declared. Names are append-only: a
/// script written against one Ferrite keeps working against the next.
#[test]
fn the_operations_are_the_ones_declared_and_never_renamed() {
    let names: Vec<&str> = Method::OPERATIONS.iter().map(|op| op.name).collect();
    assert_eq!(
        names,
        [
            "thread.start",
            "thread.list",
            "thread.get",
            "thread.focus",
            "thread.rename",
            "thread.close",
            "agent.prompt",
            "agent.wait",
            "agent.read",
            "agent.interrupt",
            "decision.list",
            "decision.answer",
            "project.list",
            "project.get",
            "project.open",
            "project.rename",
            "project.close",
            "worktree.create",
            "worktree.remove",
            "machine.list",
            "events.subscribe",
            "notification.show",
            "project.focus",
            "thread.revive",
            "task.start",
            "task.list",
            "task.get",
            "task.stop",
            "task.resume",
            "task.delete",
            "report.outcome",
            "workflow.create",
            "workflow.list",
            "workflow.get",
            "workflow.rename",
            "workflow.save",
            "step.add",
            "step.edit",
            "step.move",
            "step.delete",
            "report.question",
            "task.answer",
            "task.approve",
            "task.rework",
            "task.redirect",
            "workflow.approval",
            "workflow.start",
            "workflow.automation",
            "workflow.backlog",
            "task.submit",
            "report.revision",
            "report.evidence",
            "proposal.raise",
            "proposal.list",
            "proposal.accept",
            "proposal.dismiss",
            "coordinator.say",
            "coordinator.set",
            "task.clear",
            "window.key",
            "window.type",
            "window.click",
            "window.find",
            "window.shot",
            "window.attach",
            "window.resize",
            "window.drag",
            "window.scroll",
            "window.text",
            "window.focus",
            "identity.get",
            "thread.stop",
            "provider.list",
            "agent.result",
            "pr.watch",
            "pr.unwatch",
            "delegate.start",
            "delegate.get",
            "delegate.list",
            "delegate.cancel",
            "delegate.defaults",
            "subagent.start",
            "subagent.get",
            "subagent.list",
            "subagent.stop",
            "subagent.send",
            "subagent.host_start",
            "subagent.host_poll",
            "subagent.host_answer",
            "subagent.host_stop",
            "subagent.host_send",
            "endpoint.hold",
            "endpoint.release",
            "endpoint.address",
            "tools.list",
            "tools.call",
            "machine.load",
        ]
    );
}

#[test]
fn every_operation_is_a_group_and_a_verb_whose_positionals_are_its_parameters() {
    for op in Method::OPERATIONS {
        let (group, verb) = op.words();
        assert!(
            !group.is_empty() && !verb.is_empty() && !verb.contains('.'),
            "{}",
            op.name
        );
        let schema = (op.params)().to_value();
        for name in op.positional {
            assert!(
                schema["properties"].get(*name).is_some(),
                "{}: positional `{name}` is not a parameter",
                op.name
            );
        }
        assert!(!op.summary.is_empty(), "{}", op.name);
    }
}

/// The smallest value a schema admits, for the sample requests below.
/// After Herdr's `operation_catalog_matches_every_wire_method` sampler
/// (Apache-2.0).
fn sample_value(schema: &Value, defs: &Value) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        return sample_value(&defs[reference.rsplit('/').next().unwrap()], defs);
    }
    if let Some(value) = schema.get("const") {
        return value.clone();
    }
    if let Some(example) = schema["examples"].get(0) {
        return example.clone();
    }
    if let Some(values) = schema["enum"].as_array() {
        return values[0].clone();
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema[key].as_array() {
            return sample_value(&branches[0], defs);
        }
    }
    let kind = match &schema["type"] {
        Value::Array(kinds) => kinds[0].as_str(),
        kind => kind.as_str(),
    };
    match kind {
        Some("object") => {
            let mut object = serde_json::Map::new();
            for name in schema["required"].as_array().into_iter().flatten() {
                let name = name.as_str().unwrap();
                object.insert(name.into(), sample_value(&schema["properties"][name], defs));
            }
            Value::Object(object)
        }
        Some("array") => json!([]),
        Some("string") => json!("sample"),
        Some("integer" | "number") => json!(1),
        Some("boolean") => json!(false),
        _ => Value::Null,
    }
}

/// Each operation's schema describes what its method decodes: the least
/// request it admits is one this Server reads, under that name. The
/// whole API's schema names every method.
#[test]
fn every_operations_schema_admits_a_request_this_server_reads() {
    let whole = serde_json::to_string(&schemars::schema_for!(Request)).unwrap();
    for op in Method::OPERATIONS {
        let schema = (op.params)().to_value();
        let params = sample_value(&schema, &schema["$defs"]);
        let request: Request = serde_json::from_value(json!({
            "id": "sample",
            "method": op.name,
            "params": params,
        }))
        .unwrap_or_else(|error| panic!("{}: {error}", op.name));
        assert_eq!(request.method.name(), op.name);
        assert!(whole.contains(&format!("\"{}\"", op.name)), "{}", op.name);
    }
}

fn request(method: Method) -> Request {
    Request {
        id: "1".into(),
        method,
        caller: None,
    }
}

fn thread() -> ThreadId {
    ThreadId::new(12)
}

/// One request per operation, as the fixture of its name freezes it.
fn samples() -> Vec<Request> {
    vec![
        request(Method::ThreadStart(ThreadStartParams {
            title: Some("reviewer".into()),
            ..thread_start()
        })),
        request(Method::ThreadList(Empty {})),
        request(Method::ThreadGet(ThreadParams { thread: thread() })),
        request(Method::ThreadFocus(ThreadParams { thread: thread() })),
        request(Method::ThreadRename(ThreadRenameParams {
            thread: thread(),
            title: "reviewer".into(),
        })),
        request(Method::ThreadClose(ThreadParams { thread: thread() })),
        request(Method::AgentPrompt(AgentPromptParams {
            thread: thread(),
            text: "Review the diff".into(),
            wait: true,
            timeout_ms: Some(120_000),
            until: Vec::new(),
        })),
        request(Method::AgentWait(AgentWaitParams {
            thread: thread(),
            until: Some(Attention::Blocked),
            turn_ended: false,
            timeout_ms: Some(60_000),
        })),
        request(Method::AgentRead(AgentReadParams {
            thread: thread(),
            lines: Some(200),
        })),
        request(Method::AgentInterrupt(ThreadParams { thread: thread() })),
        request(Method::DecisionList(DecisionListParams {
            thread: Some(thread()),
        })),
        request(Method::DecisionAnswer(DecisionAnswerParams {
            thread: thread(),
            decision: "perm_01".into(),
            answer: WireAnswer::Allow { input: json!({}) },
        })),
        request(Method::ProjectList(MachineParams::default())),
        request(Method::ProjectGet(ProjectParams {
            project: "3".into(),
        })),
        request(Method::ProjectOpen(ProjectOpenParams {
            cwd: PathBuf::from("/work/app"),
            label: Some("billing".into()),
            focus: true,
        })),
        request(Method::ProjectRename(ProjectRenameParams {
            project: "3".into(),
            label: "billing".into(),
        })),
        request(Method::ProjectClose(ProjectParams {
            project: "3".into(),
        })),
        request(Method::WorktreeCreate(WorktreeCreateParams {
            cwd: PathBuf::from("/work/app"),
            branch: "hp/billing/t-0001".into(),
            base: Some("origin/main".into()),
        })),
        request(Method::WorktreeRemove(WorktreeRemoveParams {
            path: PathBuf::from("/work/.worktrees/app/hp-billing-t-0001"),
        })),
        request(Method::MachineList(MachineListParams::default())),
        request(Method::IdentityGet(Empty {})),
        request(Method::EventsSubscribe(EventsSubscribeParams {
            threads: vec![thread(), ThreadId::new(14)],
        })),
        request(Method::NotificationShow(NotificationShowParams {
            title: "Review ready".into(),
            body: Some("3 findings".into()),
            sound: WireSound::None,
            important: false,
        })),
        request(Method::ProjectFocus(ProjectParams {
            project: "3".into(),
        })),
        request(Method::ThreadRevive(ThreadReviveParams {
            thread: thread(),
            launch_provider: None,
            args: vec!["--model".into(), "opus".into()],
            resume: Some("4f2a".into()),
            env: [("TOOL_DATA_DIR".into(), "/data".into())].into(),
            launcher: Vec::new(),
            ready: true,
            timeout_ms: Some(60_000),
        })),
        request(Method::TaskStart(TaskStartParams {
            instructions: "Fix the flaky login test".into(),
            project: Some("3".into()),
            cwd: Some(PathBuf::from("/work/app")),
            workflow: None,
            pr: None,
        })),
        request(Method::TaskList(TaskListParams {
            project: Some("3".into()),
        })),
        request(Method::TaskGet(TaskParams { task: "t-1".into() })),
        request(Method::TaskStop(TaskParams { task: "t-1".into() })),
        request(Method::TaskResume(TaskParams { task: "t-1".into() })),
        request(Method::TaskDelete(TaskParams { task: "t-1".into() })),
        request(Method::ReportOutcome(ReportOutcomeParams {
            outcome: ReportedOutcome::Finished,
            summary: "Fixed the race in the login fixture".into(),
        })),
        request(Method::WorkflowCreate(WorkflowCreateParams {
            template: Some(ferrite_core::factory_board::Template::IssueToReviewedPr),
            name: Some("Docs fixes".into()),
            project: Some("3".into()),
            cwd: Some(PathBuf::from("/work/app")),
        })),
        request(Method::WorkflowList(TaskListParams {
            project: Some("3".into()),
        })),
        request(Method::WorkflowGet(WorkflowParams {
            workflow: "w-1".into(),
        })),
        request(Method::WorkflowRename(WorkflowRenameParams {
            workflow: "w-1".into(),
            name: "Docs fixes".into(),
        })),
        request(Method::WorkflowSave(WorkflowParams {
            workflow: "w-1".into(),
        })),
        request(Method::StepAdd(StepAddParams {
            workflow: "w-1".into(),
            after: Some("s-1".into()),
        })),
        request(Method::StepEdit(StepEditParams {
            workflow: "w-1".into(),
            step: "s-2".into(),
            change: ferrite_core::factory_board::StepChange {
                name: Some("Reviewer".into()),
                instructions: Some("Review the PR".into()),
                skills: Some(vec!["code-review".into()]),
                provider: Some(Provider::Claude),
                model: Some("claude-opus-4".into()),
                effort: Some("high".into()),
                on_finished: Some(ferrite_core::factory_board::Destination::Complete),
                on_unable: Some(ferrite_core::factory_board::Destination::Step("s-1".into())),
                fresh: Some(true),
                ..Default::default()
            },
        })),
        request(Method::StepMove(StepMoveParams {
            workflow: "w-1".into(),
            step: "s-2".into(),
            to: 0,
        })),
        request(Method::StepDelete(StepParams {
            workflow: "w-1".into(),
            step: "s-2".into(),
        })),
        request(Method::ReportQuestion(ReportQuestionParams {
            text: "Which flag name should it use?".into(),
        })),
        request(Method::TaskAnswer(TaskAnswerParams {
            task: "t-1".into(),
            text: "Call it --fast".into(),
            question: Some(1),
        })),
        request(Method::TaskApprove(TaskParams { task: "t-1".into() })),
        request(Method::TaskRework(TaskReworkParams {
            task: "t-1".into(),
            feedback: "Add a test for the flag".into(),
            to: Some("step:s-3".into()),
        })),
        request(Method::TaskRedirect(TaskRedirectParams {
            task: "t-1".into(),
            to: "s-3".into(),
            skip: vec!["s-2".into()],
            then: Some(ferrite_core::factory_board::ThenReturn::Me),
            note: Some("Only the docs changed".into()),
        })),
        request(Method::WorkflowApproval(WorkflowApprovalParams {
            workflow: "w-1".into(),
            change: ferrite_core::factory_board::ApprovalChange {
                by: Some(ferrite_core::factory_board::Approver::Agent),
                step: Some("s-4".into()),
                instructions: Some("Approve when the checks pass".into()),
                after: Some(ferrite_core::factory_board::Destination::Complete),
                rework_to: Some(ferrite_core::factory_board::Destination::Step("s-3".into())),
            },
        })),
        request(Method::WorkflowStart(WorkflowStartParams {
            workflow: "w-1".into(),
            start: ferrite_core::factory_board::Start {
                kind: ferrite_core::factory_board::StartKind::GithubIssue,
                schedule: Default::default(),
                github: ferrite_core::factory_board::GitHubSource {
                    repository: Some("acme/app".into()),
                    trigger: ferrite_core::factory_board::Trigger::Labelled,
                    label: Some("ready-for-agent".into()),
                    extra_instructions: "Open a PR that closes the issue".into(),
                },
            },
        })),
        request(Method::WorkflowAutomation(WorkflowAutomationParams {
            workflow: "w-1".into(),
            turn: ferrite_core::factory_board::Turn::On,
        })),
        request(Method::WorkflowBacklog(WorkflowBacklogParams {
            workflow: "w-1".into(),
            take: false,
        })),
        request(Method::TaskSubmit(TaskSubmitParams {
            workflow: "w-1".into(),
            identity: "JIRA-12".into(),
            instructions: "Fix the CSV export".into(),
        })),
        request(Method::ReportRevision(ReportRevisionParams {
            head: "1111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            pr: Some("acme/widgets#12".into()),
        })),
        request(Method::ReportEvidence(ReportEvidenceParams {
            text: "cargo test: 12 passed".into(),
        })),
        request(Method::ProposalRaise(ProposalRaiseParams {
            act: ProposedAct::Redirect,
            instructions: None,
            workflow: None,
            task: Some("t-1".into()),
            to: Some("s-3".into()),
            skip: vec!["s-2".into()],
            then: Some(ferrite_core::factory_board::ThenReturn::Me),
            note: Some("Only the docs changed".into()),
        })),
        request(Method::ProposalList(TaskListParams {
            project: Some("3".into()),
        })),
        request(Method::ProposalAccept(ProposalParams {
            proposal: "p-1".into(),
        })),
        request(Method::ProposalDismiss(ProposalParams {
            proposal: "p-2".into(),
        })),
        request(Method::CoordinatorSay(CoordinatorSayParams {
            text: "What is left?".into(),
            project: Some("3".into()),
            cwd: None,
        })),
        request(Method::CoordinatorSet(CoordinatorSetParams {
            provider: Provider::Codex,
            model: Some("gpt-5-codex".into()),
            effort: Some("high".into()),
            project: Some("3".into()),
            cwd: None,
        })),
        request(Method::TaskClear(TaskClearParams {
            project: Some("3".into()),
            cwd: None,
        })),
        request(Method::WindowKey(drive::Keys {
            keys: vec!["cmd-,".into()],
        })),
        request(Method::WindowType(drive::Text {
            text: "hello".into(),
        })),
        request(Method::WindowClick(drive::Click {
            at: drive::Target::Selector("settings-close".into()),
            press: drive::Press::Single,
            command: false,
        })),
        request(Method::WindowFind(drive::Find {
            selector: "settings-close".into(),
        })),
        request(Method::WindowShot(drive::Shot {
            path: PathBuf::from("/tmp/shot.png"),
        })),
        request(Method::WindowAttach(drive::Attach {
            paths: vec![PathBuf::from("/tmp/screenshot.png")],
        })),
        request(Method::WindowResize(drive::Resize {
            width: 700,
            height: 900,
        })),
        request(Method::WindowDrag(drive::Drag {
            from: drive::Target::Selector("panel-edge".into()),
            to: drive::Target::Point { x: 900, y: 400 },
        })),
        request(Method::WindowScroll(drive::Scroll {
            at: drive::Target::Selector("terminal".into()),
            lines: 3,
            up: true,
        })),
        request(Method::WindowText(drive::Find {
            selector: "composer-block".into(),
        })),
        request(Method::WindowFocus(Empty {})),
        request(Method::ThreadStop(ThreadParams { thread: thread() })),
        request(Method::ProviderList(MachineParams::default())),
        request(Method::AgentResult(ThreadParams { thread: thread() })),
        request(Method::PrWatch(PrWatchParams {
            pr: PrParams {
                thread: Some(ThreadId::new(14)),
                url: Some("https://github.com/acme/app/pull/7".into()),
                ..PrParams::default()
            },
            until: Some(PrWatchUntil::Merged),
        })),
        request(Method::PrUnwatch(PrParams {
            repository: Some("acme/app".into()),
            number: Some(7),
            ..PrParams::default()
        })),
        request(Method::DelegateStart(DelegateStartParams {
            thread: Some(ThreadId::new(14)),
            machine: "pc".into(),
            task: "Fix the flaky login test.".into(),
            checkout: Some("/home/me/app".into()),
            project: Some("p-1".into()),
            title: Some("Login test".into()),
            provider: Some(ferrite_core::provider::Provider::Codex),
            request: Some("k-1".into()),
            ..DelegateStartParams::default()
        })),
        request(Method::DelegateGet(DelegateParams {
            thread: Some(ThreadId::new(14)),
            delegate: ferrite_core::delegate::DelegateId::new(1),
        })),
        request(Method::DelegateList(DelegateListParams {
            thread: Some(ThreadId::new(14)),
        })),
        request(Method::DelegateCancel(DelegateCancelParams {
            delegate: DelegateParams {
                thread: None,
                delegate: ferrite_core::delegate::DelegateId::new(1),
            },
            reason: Some("not needed".into()),
        })),
        request(Method::DelegateDefaults(ThreadParams { thread: thread() })),
        request(Method::SubagentStart(SubagentStartParams {
            thread: Some(thread()),
            task: "Audit the parser for edge cases.".into(),
            provider: Some(Provider::Codex),
            model: Some("gpt-5.5".into()),
            effort: Some("high".into()),
            title: Some("Parser audit".into()),
            role: Some("review".into()),
            machine: Some("pc".into()),
            project: None,
            checkout: None,
            mode: Some(ferrite_core::runtime_mode::RuntimeMode::AutoAcceptEdits),
            call_id: Some("call_1".into()),
            notify: true,
        })),
        request(Method::SubagentGet(SubagentParams {
            thread: Some(thread()),
            subagent: "sub-1".into(),
            notify: false,
        })),
        request(Method::SubagentList(SubagentListParams {
            thread: Some(thread()),
        })),
        request(Method::SubagentStop(SubagentParams {
            thread: Some(thread()),
            subagent: "sub-1".into(),
            notify: false,
        })),
        request(Method::SubagentSend(SubagentSendParams {
            thread: Some(thread()),
            subagent: "sub-1".into(),
            message: "Also check edge cases.".into(),
            notify: true,
        })),
        request(Method::SubagentHostStart(SubagentHostStartParams {
            task: "Run cargo test.".into(),
            cwd: PathBuf::from("/work/app"),
            provider: Some(Provider::Claude),
            model: Some("opus".into()),
            effort: Some("high".into()),
            title: Some("Test runner".into()),
            mode: Some(ferrite_core::runtime_mode::RuntimeMode::AutoAcceptEdits),
            account: None,
        })),
        request(Method::SubagentHostPoll(SubagentHostPollParams {
            subagent: "rsub-1".into(),
            after_seq: 0,
            timeout_ms: Some(30_000),
        })),
        request(Method::SubagentHostAnswer(SubagentHostAnswerParams {
            subagent: "rsub-1".into(),
            decision: "perm_1".into(),
            answer: WireAnswer::Allow {
                input: json!({ "command": "cargo test" }),
            },
        })),
        request(Method::SubagentHostStop(SubagentHostParams {
            subagent: "rsub-1".into(),
        })),
        request(Method::SubagentHostSend(SubagentHostSendParams {
            subagent: "rsub-1".into(),
            message: "Also check edge cases.".into(),
        })),
        request(Method::EndpointHold(EndpointHoldParams {
            endpoint: "gpu".into(),
            holder: "0123456789abcdef0123456789abcdef-1".into(),
            holding: false,
            seen: Some(HoldSpot::Waiting { ahead: 2 }),
            timeout_ms: Some(25_000),
        })),
        request(Method::EndpointRelease(EndpointReleaseParams {
            endpoint: "gpu".into(),
            holder: "0123456789abcdef0123456789abcdef-1".into(),
            why: GivenBack::Ended,
        })),
        request(Method::EndpointAddress(EndpointParams { endpoint: "gpu".into() })),
        request(Method::ToolsList(ToolsListParams {
            thread: Some(thread()),
        })),
        request(Method::ToolsCall(ToolsCallParams {
            thread: Some(thread()),
            tool: "spawn_subagent".into(),
            arguments: json!({ "task": "Check tests", "provider": "codex" }),
            call_id: Some("call_2".into()),
            main: true,
        })),
        request(Method::MachineLoad(MachineParams::default())),
    ]
}

/// `thread.start` as the frozen fixture has it, every later parameter
/// absent.
fn thread_start() -> ThreadStartParams {
    ThreadStartParams {
        cwd: PathBuf::from("/work/app"),
        provider: Some(Provider::Codex),
        worktree: true,
        title: None,
        focus: false,
        args: Vec::new(),
        branch: None,
        base: None,
        project: None,
        machine: None,
        ready: false,
        timeout_ms: None,
        resume: None,
        env: Default::default(),
        launcher: Vec::new(),
        owner: None,
        request: None,
        prompt: None,
        mode: None,
        delegated_from: None,
    }
}

/// Requests a later parameter changed, frozen beside the operations' own.
fn later_samples() -> Vec<(&'static str, Request)> {
    vec![
        (
            "delegate_start_by_repository",
            request(Method::DelegateStart(DelegateStartParams {
                machine: "pc".into(),
                task: "Fix the flaky login test.".into(),
                provider: Some(ferrite_core::provider::Provider::Claude),
                model: Some("opus".into()),
                effort: Some(Some("high".into())),
                mode: Some(ferrite_core::runtime_mode::RuntimeMode::AutoAcceptEdits),
                ..DelegateStartParams::default()
            })),
        ),
        (
            "delegate_start_no_effort",
            request(Method::DelegateStart(DelegateStartParams {
                machine: "pc".into(),
                task: "Fix the flaky login test.".into(),
                effort: Some(None),
                ..DelegateStartParams::default()
            })),
        ),
        (
            "machine_list_reach",
            request(Method::MachineList(MachineListParams { reach: true })),
        ),
        (
            "provider_list_machine",
            request(Method::ProviderList(MachineParams {
                machine: Some("pc".into()),
            })),
        ),
        (
            "project_list_machine",
            request(Method::ProjectList(MachineParams {
                machine: Some("pc".into()),
            })),
        ),
        (
            "task_start_pr",
            request(Method::TaskStart(TaskStartParams {
                instructions: "Ship the flag".into(),
                project: Some("3".into()),
                cwd: None,
                workflow: Some("w-1".into()),
                pr: Some("https://github.com/acme/widgets/pull/12".into()),
            })),
        ),
        (
            "report_outcome_merge",
            request(Method::ReportOutcome(ReportOutcomeParams {
                outcome: ReportedOutcome::HeadChanged,
                summary: "The head is 2222222, not the approved 1111111".into(),
            })),
        ),
        (
            "step_edit_merge_routes",
            request(Method::StepEdit(StepEditParams {
                workflow: "w-1".into(),
                step: "s-5".into(),
                change: ferrite_core::factory_board::StepChange {
                    by_merge_result: Some(true),
                    on_conflict: Some(ferrite_core::factory_board::Destination::Step("s-6".into())),
                    on_pending: Some(ferrite_core::factory_board::Destination::Wait),
                    ..Default::default()
                },
            })),
        ),
        (
            "task_start_workflow",
            request(Method::TaskStart(TaskStartParams {
                instructions: "Fix the flaky login test".into(),
                project: Some("3".into()),
                cwd: None,
                workflow: Some("w-1".into()),
                pr: None,
            })),
        ),
        (
            "thread_start_options",
            request(Method::ThreadStart(ThreadStartParams {
                title: Some("t-0001".into()),
                focus: true,
                args: vec![
                    "--dangerously-bypass-approvals-and-sandbox".into(),
                    "--model".into(),
                    "gpt-5.5".into(),
                ],
                branch: Some("hp/demo/t-0001".into()),
                base: Some("main".into()),
                project: Some("3".into()),
                ready: true,
                timeout_ms: Some(20_000),
                ..thread_start()
            })),
        ),
        (
            "thread_start_resume",
            request(Method::ThreadStart(ThreadStartParams {
                worktree: false,
                resume: Some("4f2a".into()),
                ..thread_start()
            })),
        ),
        (
            "agent_prompt_until",
            request(Method::AgentPrompt(AgentPromptParams {
                thread: thread(),
                text: "Review the diff".into(),
                wait: false,
                timeout_ms: Some(8_000),
                until: vec![Attention::Working, Attention::Blocked],
            })),
        ),
        (
            "notification_show_chime",
            request(Method::NotificationShow(NotificationShowParams {
                title: "Review ready".into(),
                body: None,
                sound: WireSound::Request,
                important: true,
            })),
        ),
        (
            "thread_start_launch",
            request(Method::ThreadStart(ThreadStartParams {
                worktree: false,
                env: [
                    ("TOOL_CONFIG_DIR".into(), "/config".into()),
                    ("TOOL_DATA_DIR".into(), "/data".into()),
                ]
                .into(),
                launcher: [
                    "bwrap",
                    "--dev-bind",
                    "/",
                    "/",
                    "--ro-bind",
                    "/r",
                    "/r",
                    "--",
                ]
                .map(String::from)
                .into(),
                ..thread_start()
            })),
        ),
        (
            "thread_start_owner",
            request(Method::ThreadStart(ThreadStartParams {
                worktree: false,
                owner: Some(Owner::Task("t-1".into())),
                ..thread_start()
            })),
        ),
        (
            "agent_wait_turn_ended",
            request(Method::AgentWait(AgentWaitParams {
                thread: thread(),
                until: None,
                turn_ended: true,
                timeout_ms: Some(600_000),
            })),
        ),
        (
            "thread_start_delegated",
            request(Method::ThreadStart(ThreadStartParams {
                worktree: false,
                title: Some("Fix the flaky login test".into()),
                request: Some("delegate:5f3a9c:12:k-1".into()),
                prompt: Some("Fix the flaky login test, then say what changed.".into()),
                mode: Some(ferrite_core::runtime_mode::RuntimeMode::AutoAcceptEdits),
                delegated_from: Some(ferrite_core::DelegatedFrom {
                    server: ferrite_core::server::ServerId::new("5f3a9c"),
                    label: "mac".into(),
                    thread: ThreadId::new(12),
                    title: "Release checklist".into(),
                    account: None,
                }),
                ..thread_start()
            })),
        ),
        (
            "endpoint_release_parked",
            request(Method::EndpointRelease(EndpointReleaseParams {
                endpoint: "gpu".into(),
                holder: "0123456789abcdef0123456789abcdef-1".into(),
                why: GivenBack::Parked,
            })),
        ),
    ]
}

/// `thread start --owner`: a Worker's Task or a Coordinator's Factory,
/// written as JSON (#219).
#[test]
fn an_owner_is_given_as_json() {
    for (written, owner) in [
        (r#"{"task":"t-1"}"#, Owner::Task("t-1".into())),
        (r#"{"factory":"3"}"#, Owner::Factory("3".into())),
    ] {
        match parse("thread.start", &["--owner", written]) {
            Ok(Method::ThreadStart(params)) => assert_eq!(params.owner, Some(owner)),
            other => panic!("{other:?}"),
        }
    }
}

/// A later parameter freezes as its own fixture: what a script sends with
/// it today is read the same by every later Server.
#[test]
fn every_later_parameter_has_a_frozen_request_that_round_trips() {
    for (name, sample) in later_samples() {
        let path = fixtures().join(format!("{name}.json"));
        let encoded = protocol::encode(&sample);
        let frozen = std::fs::read(&path).unwrap_or_else(|_| panic!("no fixture {name}"));
        assert_eq!(
            String::from_utf8_lossy(&encoded),
            String::from_utf8_lossy(&frozen),
            "{name}"
        );
        assert_eq!(
            decode(frozen.strip_suffix(b"\n").unwrap()).as_ref(),
            Ok(&sample)
        );
    }
}

fn fixtures() -> PathBuf {
    // Cargo runs a crate's tests in the crate's own directory.
    std::path::absolute("src/api/fixtures/v1").unwrap()
}

fn fixture_name(request: &Request) -> String {
    request.method.name().replace('.', "_")
}

/// A request a script sends today is read by every later Server: each
/// operation's fixture decodes to its sample and re-encodes byte for byte.
/// A missing one is written by running with `FERRITE_BLESS_FIXTURES=1`,
/// which never overwrites one.
#[test]
fn every_operation_has_a_frozen_request_that_round_trips() {
    let bless = std::env::var_os("FERRITE_BLESS_FIXTURES").is_some();
    let samples = samples();
    let mut missing = Vec::new();
    for op in Method::OPERATIONS {
        let sample = samples
            .iter()
            .find(|sample| sample.method.name() == op.name)
            .unwrap_or_else(|| panic!("no sample for {}", op.name));
        let path = fixtures().join(format!("{}.json", fixture_name(sample)));
        let encoded = protocol::encode(sample);
        let Ok(frozen) = std::fs::read(&path) else {
            if bless {
                std::fs::write(&path, &encoded).unwrap();
            } else {
                missing.push(op.name);
            }
            continue;
        };
        assert_eq!(
            String::from_utf8_lossy(&encoded),
            String::from_utf8_lossy(&frozen),
            "{}: this build no longer encodes the frozen request",
            op.name
        );
        assert_eq!(
            decode(frozen.strip_suffix(b"\n").unwrap()).as_ref(),
            Ok(sample),
            "{}",
            op.name
        );
    }
    assert!(
        missing.is_empty(),
        "no fixture for {missing:?}: run with FERRITE_BLESS_FIXTURES=1"
    );
}

/// A fixture outlives its sample: every one on disk still decodes.
#[test]
fn every_frozen_request_still_decodes() {
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let path = entry.unwrap().path();
        let frozen = std::fs::read(&path).unwrap();
        let request = decode(frozen.strip_suffix(b"\n").unwrap());
        assert!(request.is_ok(), "{path:?}: {request:?}");
    }
}

/// What comes back is frozen too: an answer, a refusal and an event.
#[test]
fn answers_refusals_and_events_keep_their_shape() {
    let info = ThreadInfo {
        thread: thread(),
        title: Some("reviewer".into()),
        provider: Provider::Codex,
        model: None,
        effort: None,
        attention: Attention::Done,
        cwd: Some(PathBuf::from("/work/app")),
        focused: true,
        project: Some("3".into()),
        provider_session: Some("4f2a".into()),
        attention_seq: 7,
        completion_seq: Some(6),
        boot: "1f-2a".into(),
        held_prompt: false,
        queued_prompts: 1,
        draft: true,
        worktree: Some(PathBuf::from("/work/.worktrees/app/invoices")),
        branch: Some("hp/billing/invoices".into()),
        owner: None,
        delegated_from: None,
        turn: None,
    };
    let answer = Response::Result {
        id: "1".into(),
        result: json!({ "thread": info }),
    };
    assert_eq!(
        serde_json::to_value(&answer).unwrap(),
        json!({"id": "1", "result": {"thread": {
            "thread": 12,
            "title": "reviewer",
            "provider": "codex",
            "attention": "done",
            "cwd": "/work/app",
            "focused": true,
            "project": "3",
            "provider_session": "4f2a",
            "attention_seq": 7,
            "completion_seq": 6,
            "boot": "1f-2a",
            "held_prompt": false,
            "queued_prompts": 1,
            "draft": true,
            "worktree": "/work/.worktrees/app/invoices",
            "branch": "hp/billing/invoices",
        }}})
    );
    let not_ready = Response::Error {
        id: "1".into(),
        error: ApiError::new(Code::AgentNotReady, "blocked").on(thread()),
    };
    assert_eq!(
        serde_json::to_value(&not_ready).unwrap(),
        json!({"id": "1", "error": {"code": "agent_not_ready", "message": "blocked", "thread": 12}})
    );
    let project = ProjectInfo {
        id: "3".into(),
        label: "billing".into(),
        focused: false,
        thread_count: 2,
        directory: PathBuf::from("/work/app"),
        worktree: Some(ProjectCheckout {
            repo_key: PathBuf::from("/work/app"),
            checkout_path: PathBuf::from("/work/app"),
            is_linked_worktree: false,
            repository: Some("github.com/acme/app".into()),
        }),
    };
    assert_eq!(
        serde_json::to_value(&project).unwrap(),
        json!({
            "id": "3",
            "label": "billing",
            "focused": false,
            "thread_count": 2,
            "directory": "/work/app",
            "worktree": {
                "repo_key": "/work/app",
                "checkout_path": "/work/app",
                "is_linked_worktree": false,
                "repository": "github.com/acme/app",
            },
        })
    );
    let refusal = Response::Error {
        id: "1".into(),
        error: ApiError::new(Code::AgentPromptStalled, "no work"),
    };
    assert_eq!(
        serde_json::to_value(&refusal).unwrap(),
        json!({"id": "1", "error": {"code": "agent_prompt_stalled", "message": "no work"}})
    );
    let events = [
        (
            Event::Attention {
                thread: thread(),
                attention: Attention::Working,
            },
            json!({"event": "attention", "thread": 12, "attention": "working"}),
        ),
        (
            Event::ThreadClosed { thread: thread() },
            json!({"event": "thread_closed", "thread": 12}),
        ),
        (
            Event::DecisionClosed {
                thread: thread(),
                handle: WireHandle {
                    generation: 2,
                    serial: 5,
                    request_id: "perm_01".into(),
                },
                by: ClosedBy::Answered { client: 1 << 32 },
            },
            json!({
                "event": "decision_closed",
                "thread": 12,
                "handle": {"generation": 2, "serial": 5, "request_id": "perm_01"},
                "by": {"kind": "answered", "client": 4_294_967_296_u64},
            }),
        ),
    ];
    for (event, shape) in events {
        let told = Response::Event {
            id: "7".into(),
            event,
        };
        assert_eq!(
            serde_json::to_value(&told).unwrap(),
            json!({"id": "7", "event": shape})
        );
    }
}

#[test]
fn a_line_that_is_not_a_request_is_answered_with_why() {
    let unknown = decode(br#"{"id":"9","method":"agent.dance","params":{}}"#);
    assert!(matches!(
        unknown,
        Err(Response::Error { ref id, ref error }) if id == "9" && error.code == Code::UnknownMethod
    ));
    let wrong = decode(br#"{"id":"4","method":"agent.prompt","params":{"thread":"x"}}"#);
    assert!(matches!(
        wrong,
        Err(Response::Error { ref id, ref error }) if id == "4" && error.code == Code::InvalidRequest
    ));
    let numbered = decode(br#"{"id":7,"method":"thread.list","params":{}}"#);
    assert!(matches!(
        numbered,
        Err(Response::Error { ref id, ref error }) if id == "7" && error.code == Code::InvalidRequest
    ));
    let garbage = decode(b"not json");
    assert!(matches!(
        garbage,
        Err(Response::Error { ref id, ref error }) if id.is_empty() && error.code == Code::InvalidRequest
    ));
}

// ---------------------------------------------------------------- the CLI

fn op(name: &str) -> &'static Operation {
    Method::OPERATIONS
        .iter()
        .find(|op| op.name == name)
        .unwrap()
}

fn context() -> Context {
    Context {
        thread: Some("7".into()),
        cwd: Some(PathBuf::from("/work/app")),
    }
}

fn parse(name: &str, args: &[&str]) -> Result<Method, String> {
    cli::parse(op(name), args, &context()).map(|request| request.method)
}

#[test]
fn positionals_come_in_their_declared_order_and_flags_by_their_type() {
    assert_eq!(
        parse(
            "agent.prompt",
            &["12", "Review the diff", "--wait", "--timeout-ms", "5000"]
        ),
        Ok(Method::AgentPrompt(AgentPromptParams {
            thread: thread(),
            text: "Review the diff".into(),
            wait: true,
            timeout_ms: Some(5000),
            until: Vec::new(),
        }))
    );
    assert_eq!(
        parse("agent.wait", &["12", "--until=blocked"]),
        Ok(Method::AgentWait(AgentWaitParams {
            thread: thread(),
            until: Some(Attention::Blocked),
            turn_ended: false,
            timeout_ms: None,
        }))
    );
    assert_eq!(
        parse("events.subscribe", &["--threads", "12", "--threads", "14"]),
        Ok(Method::EventsSubscribe(EventsSubscribeParams {
            threads: vec![thread(), ThreadId::new(14)],
        }))
    );
    assert_eq!(
        parse(
            "decision.answer",
            &[
                "12",
                "perm_01",
                "--answer",
                r#"{"kind":"deny","message":"not now"}"#
            ]
        ),
        Ok(Method::DecisionAnswer(DecisionAnswerParams {
            thread: thread(),
            decision: "perm_01".into(),
            answer: WireAnswer::Deny {
                message: "not now".into(),
            },
        }))
    );
}

#[test]
fn current_names_the_calling_thread_and_frees_its_position() {
    assert_eq!(
        parse("agent.prompt", &["--current", "status?"]),
        Ok(Method::AgentPrompt(AgentPromptParams {
            thread: ThreadId::new(7),
            text: "status?".into(),
            wait: false,
            timeout_ms: None,
            until: Vec::new(),
        }))
    );
    let outside = Context {
        thread: None,
        ..context()
    };
    let refused = cli::parse(op("thread.get"), &["--current"], &outside).unwrap_err();
    assert!(refused.contains("FERRITE_THREAD_ID"), "{refused}");
    let refused = cli::parse(op("thread.list"), &["--current"], &context()).unwrap_err();
    assert!(refused.contains("takes no Thread"), "{refused}");
}

/// A Worker's report carries the Thread it runs in as the request's
/// caller, so its Task is known without being named, and no report can
/// name another Worker: the CLI takes no `--worker`.
#[test]
fn a_report_names_the_worker_it_runs_in() {
    let request = cli::parse(
        op("report.outcome"),
        &["unable", "Tried X; blocked on Y"],
        &context(),
    )
    .unwrap();
    assert_eq!(request.caller, Some(ThreadId::new(7)));
    assert_eq!(
        request.method,
        Method::ReportOutcome(ReportOutcomeParams {
            outcome: ReportedOutcome::Unable,
            summary: "Tried X; blocked on Y".into(),
        })
    );
    let named = parse("report.outcome", &["finished", "done", "--worker", "8"]);
    assert!(named.is_err(), "{named:?}");
    assert_eq!(
        parse("task.start", &["Fix it"]),
        Ok(Method::TaskStart(TaskStartParams {
            instructions: "Fix it".into(),
            project: None,
            cwd: Some(PathBuf::from("/work/app")),
            workflow: None,
            pr: None,
        }))
    );
}

/// Every authoring act is a CLI command: a Step's routes and skills
/// as flags, its place as a number.
/// The automatic starts' operations as the bundled skill writes them.
#[test]
fn automatic_starts_parse_from_the_cli() {
    assert_eq!(
        parse(
            "workflow.start",
            &["w-1", r#"{"type":"schedule","schedule":{"time":"09:00"}}"#]
        ),
        Ok(Method::WorkflowStart(WorkflowStartParams {
            workflow: "w-1".into(),
            start: ferrite_core::factory_board::Start {
                kind: ferrite_core::factory_board::StartKind::Schedule,
                schedule: ferrite_core::factory_board::Schedule {
                    time: Some("09:00".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        }))
    );
    assert_eq!(
        parse("workflow.automation", &["w-1", "pause"]),
        Ok(Method::WorkflowAutomation(WorkflowAutomationParams {
            workflow: "w-1".into(),
            turn: ferrite_core::factory_board::Turn::Pause,
        }))
    );
    assert_eq!(
        parse("workflow.backlog", &["w-1", "false"]),
        Ok(Method::WorkflowBacklog(WorkflowBacklogParams {
            workflow: "w-1".into(),
            take: false,
        }))
    );
    assert_eq!(
        parse("task.submit", &["w-1", "JIRA-12", "Fix the CSV export"]),
        Ok(Method::TaskSubmit(TaskSubmitParams {
            workflow: "w-1".into(),
            identity: "JIRA-12".into(),
            instructions: "Fix the CSV export".into(),
        }))
    );
}

/// The Coordinator's proposals name its own Thread from where it runs;
/// accepting and dismissing name the proposal.
#[test]
fn proposals_parse_from_the_cli() {
    assert_eq!(
        parse(
            "proposal.raise",
            &[
                "start",
                "--instructions",
                "Fix the toolbar",
                "--workflow",
                "w-1"
            ]
        ),
        Ok(Method::ProposalRaise(ProposalRaiseParams {
            act: ProposedAct::Start,
            instructions: Some("Fix the toolbar".into()),
            workflow: Some("w-1".into()),
            task: None,
            to: None,
            skip: Vec::new(),
            then: None,
            note: None,
        }))
    );
    assert_eq!(
        parse("proposal.accept", &["p-1"]),
        Ok(Method::ProposalAccept(ProposalParams {
            proposal: "p-1".into()
        }))
    );
    assert_eq!(
        parse("coordinator.set", &["codex", "--model", "gpt-5-codex"]),
        Ok(Method::CoordinatorSet(CoordinatorSetParams {
            provider: Provider::Codex,
            model: Some("gpt-5-codex".into()),
            effort: None,
            project: None,
            cwd: Some(PathBuf::from("/work/app")),
        }))
    );
}

#[test]
fn workflow_authoring_parses_from_the_cli() {
    assert_eq!(
        parse(
            "step.edit",
            &[
                "w-1",
                "s-2",
                "--name",
                "Reviewer",
                "--skills",
                "code-review",
                "--on-unable",
                "step:s-1",
                "--fresh",
            ]
        ),
        Ok(Method::StepEdit(StepEditParams {
            workflow: "w-1".into(),
            step: "s-2".into(),
            change: ferrite_core::factory_board::StepChange {
                name: Some("Reviewer".into()),
                skills: Some(vec!["code-review".into()]),
                on_unable: Some(ferrite_core::factory_board::Destination::Step("s-1".into())),
                fresh: Some(true),
                ..Default::default()
            },
        }))
    );
    assert_eq!(
        parse("step.move", &["w-1", "s-2", "0"]),
        Ok(Method::StepMove(StepMoveParams {
            workflow: "w-1".into(),
            step: "s-2".into(),
            to: 0,
        }))
    );
    assert_eq!(
        parse("workflow.create", &["--template", "issue_to_reviewed_pr"]),
        Ok(Method::WorkflowCreate(WorkflowCreateParams {
            template: Some(ferrite_core::factory_board::Template::IssueToReviewedPr),
            name: None,
            project: None,
            cwd: Some(PathBuf::from("/work/app")),
        }))
    );
}

/// A Worker asks from where it runs; the operator's answer, rework,
/// redirect and a Workflow's approval settings are CLI commands too.
#[test]
fn questions_approval_and_direction_parse_from_the_cli() {
    assert_eq!(
        parse("report.question", &["Which flag name?"]),
        Ok(Method::ReportQuestion(ReportQuestionParams {
            text: "Which flag name?".into(),
        }))
    );
    assert_eq!(
        parse("report.outcome", &["rejected", "No changelog entry"]),
        Ok(Method::ReportOutcome(ReportOutcomeParams {
            outcome: ReportedOutcome::Rejected,
            summary: "No changelog entry".into(),
        }))
    );
    assert_eq!(
        parse(
            "task.redirect",
            &[
                "t-1",
                "s-3",
                "--skip",
                "s-2",
                "--then",
                "me",
                "--note",
                "Docs only"
            ]
        ),
        Ok(Method::TaskRedirect(TaskRedirectParams {
            task: "t-1".into(),
            to: "s-3".into(),
            skip: vec!["s-2".into()],
            then: Some(ferrite_core::factory_board::ThenReturn::Me),
            note: Some("Docs only".into()),
        }))
    );
    assert_eq!(
        parse(
            "workflow.approval",
            &[
                "w-1",
                "--by",
                "agent",
                "--step",
                "s-4",
                "--rework-to",
                "step:s-3"
            ]
        ),
        Ok(Method::WorkflowApproval(WorkflowApprovalParams {
            workflow: "w-1".into(),
            change: ferrite_core::factory_board::ApprovalChange {
                by: Some(ferrite_core::factory_board::Approver::Agent),
                step: Some("s-4".into()),
                rework_to: Some(ferrite_core::factory_board::Destination::Step("s-3".into())),
                ..Default::default()
            },
        }))
    );
}

/// `--machine` is the CLI's own, anywhere before `--`; it never names a
/// Thread with `--current`, whose id is this computer's Store's.
#[test]
fn machine_is_a_global_flag_before_the_arguments() {
    let split = cli::machine_flag;
    assert_eq!(
        split(&["--machine", "box", "thread", "list"]),
        Ok((Some("box"), vec!["thread", "list"]))
    );
    assert_eq!(
        split(&["thread", "get", "3", "--machine=me@box"]),
        Ok((Some("me@box"), vec!["thread", "get", "3"]))
    );
    assert_eq!(
        split(&["agent", "prompt", "3", "--", "--machine", "box"]),
        Ok((None, vec!["agent", "prompt", "3", "--", "--machine", "box"]))
    );
    assert_eq!(
        split(&["agent", "prompt", "--current", "hi"]),
        Ok((None, vec!["agent", "prompt", "--current", "hi"]))
    );
    assert!(split(&["thread", "list", "--machine"]).is_err());
    assert!(split(&["--machine", "a", "--machine", "b", "thread", "list"]).is_err());
    let refused = split(&["--machine", "box", "agent", "read", "--current"]).unwrap_err();
    assert!(refused.contains("by id"), "{refused}");
    assert_eq!(
        split(&[
            "--machine",
            "box",
            "agent",
            "prompt",
            "3",
            "--",
            "--current"
        ]),
        Ok((Some("box"), vec!["agent", "prompt", "3", "--", "--current"]))
    );
}

/// A machine is found among the saved ones by name or ssh target; one
/// unknown is a wrong command line, one turned off is refused, and neither
/// is dialed.
#[test]
fn machine_names_a_saved_enabled_machine() {
    let dir = std::env::temp_dir().join(format!("ferrite-cli-machines-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("settings.json"),
        r#"{"machines":[{"name":"box","target":"me@box","enabled":false}]}"#,
    )
    .unwrap();
    let run = |words: &[&str]| {
        let args: Vec<String> = std::iter::once("ferrite")
            .chain(words.iter().copied())
            .map(String::from)
            .collect();
        cli::run(&args, &dir.join("threads"), &dir)
    };
    assert_eq!(run(&["--machine", "elsewhere", "thread", "list"]), Some(2));
    assert_eq!(run(&["--machine", "box", "thread", "list"]), Some(1));
    assert_eq!(run(&["--machine", "me@box", "thread", "list"]), Some(1));
    assert_eq!(run(&["--machine", "box", "--skill"]), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

/// After `--` nothing is a flag: a prompt may start with dashes.
#[test]
fn after_a_double_dash_every_word_is_an_argument() {
    assert_eq!(
        parse("agent.prompt", &["--wait", "12", "--", "--dry-run first"]),
        Ok(Method::AgentPrompt(AgentPromptParams {
            thread: thread(),
            text: "--dry-run first".into(),
            wait: true,
            timeout_ms: None,
            until: Vec::new(),
        }))
    );
    let refused = parse("agent.prompt", &["12", "--dry-run first"]).unwrap_err();
    assert!(refused.contains("takes no --dry-run first"), "{refused}");
}

#[test]
fn a_thread_starts_where_the_cli_runs_unless_told() {
    let started = |args: &[&str]| match parse("thread.start", args) {
        Ok(Method::ThreadStart(params)) => params,
        other => panic!("{other:?}"),
    };
    assert_eq!(started(&[]).cwd, PathBuf::from("/work/app"));
    assert_eq!(
        started(&["--cwd", "web"]).cwd,
        PathBuf::from("/work/app/web")
    );
    assert_eq!(
        started(&["--cwd", "/elsewhere"]).cwd,
        PathBuf::from("/elsewhere")
    );
    let reviewer = started(&["--provider", "codex", "--worktree", "--title", "reviewer"]);
    assert_eq!(reviewer.provider, Some(Provider::Codex));
    assert!(reviewer.worktree);
    assert_eq!(reviewer.title.as_deref(), Some("reviewer"));
}

/// The headless window's keys come as every word left; a click is at a
/// selector or a point, single, double or right, and nothing else; a
/// resize is a width and a height; a drag is from a selector or a point to
/// a selector or a point; a scroll is a number of lines over either; a shot's path is read from where the CLI runs.
#[test]
fn window_actions_read_as_the_window_takes_them() {
    assert_eq!(
        parse("window.attach", &["/tmp/screenshot.png", "/tmp/notes.txt"]),
        Ok(Method::WindowAttach(drive::Attach {
            paths: vec![
                PathBuf::from("/tmp/screenshot.png"),
                PathBuf::from("/tmp/notes.txt"),
            ],
        }))
    );
    assert_eq!(
        parse("window.key", &["cmd-k", "cmd-s"]),
        Ok(Method::WindowKey(drive::Keys {
            keys: vec!["cmd-k".into(), "cmd-s".into()],
        }))
    );
    assert_eq!(
        parse(
            "window.click",
            &["--selector", "settings-close", "--double"]
        ),
        Ok(Method::WindowClick(drive::Click {
            at: drive::Target::Selector("settings-close".into()),
            press: drive::Press::Double,
            command: false,
        }))
    );
    assert_eq!(
        parse("window.click", &["--x", "40", "--y", "12", "--right"]),
        Ok(Method::WindowClick(drive::Click {
            at: drive::Target::Point { x: 40, y: 12 },
            press: drive::Press::Right,
            command: false,
        }))
    );
    for wrong in [
        &["--x", "40"][..],
        &["--selector", "a", "--x", "1", "--y", "2"],
        &["--selector", "a", "--double", "--right"],
        &[],
    ] {
        assert!(parse("window.click", wrong).is_err(), "{wrong:?}");
    }
    assert_eq!(
        parse("window.resize", &["700", "900"]),
        Ok(Method::WindowResize(drive::Resize {
            width: 700,
            height: 900,
        }))
    );
    assert!(parse("window.resize", &["700"]).is_err(), "a height too");
    assert_eq!(
        parse(
            "window.drag",
            &["--from-selector", "panel-edge", "--to-x", "900", "--to-y", "400"]
        ),
        Ok(Method::WindowDrag(drive::Drag {
            from: drive::Target::Selector("panel-edge".into()),
            to: drive::Target::Point { x: 900, y: 400 },
        }))
    );
    assert_eq!(
        parse(
            "window.drag",
            &["--from-x", "10", "--from-y", "20", "--to-selector", "panel-tab-Overview"]
        ),
        Ok(Method::WindowDrag(drive::Drag {
            from: drive::Target::Point { x: 10, y: 20 },
            to: drive::Target::Selector("panel-tab-Overview".into()),
        }))
    );
    for wrong in [
        &["--from-selector", "a"][..],
        &["--to-x", "1", "--to-y", "2"],
        &["--from-x", "1", "--to-selector", "b"],
        &["--from-selector", "a", "--from-x", "1", "--from-y", "2", "--to-selector", "b"],
    ] {
        assert!(parse("window.drag", wrong).is_err(), "{wrong:?}");
    }
    assert_eq!(
        parse("window.scroll", &["6", "--selector", "terminal", "--up"]),
        Ok(Method::WindowScroll(drive::Scroll {
            at: drive::Target::Selector("terminal".into()),
            lines: 6,
            up: true,
        }))
    );
    assert_eq!(
        parse("window.scroll", &["3", "--x", "900", "--y", "400"]),
        Ok(Method::WindowScroll(drive::Scroll {
            at: drive::Target::Point { x: 900, y: 400 },
            lines: 3,
            up: false,
        }))
    );
    for wrong in [&["3"][..], &["--selector", "terminal"]] {
        assert!(parse("window.scroll", wrong).is_err(), "{wrong:?}");
    }
    assert_eq!(
        parse("window.shot", &["shots/settings.png"]),
        Ok(Method::WindowShot(drive::Shot {
            path: PathBuf::from("/work/app/shots/settings.png"),
        }))
    );
}

/// A worktree is named by its directory, read from where the CLI runs, as
/// Herdr's `worktree remove` names its Space.
#[test]
fn a_worktree_is_removed_by_its_directory() {
    let removed = |args: &[&str]| match parse("worktree.remove", args) {
        Ok(Method::WorktreeRemove(params)) => params.path,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        removed(&["../t-0001"]),
        PathBuf::from("/work/app/../t-0001")
    );
    assert_eq!(
        removed(&["--path", "/wt/t-0001"]),
        PathBuf::from("/wt/t-0001")
    );
    match parse(
        "worktree.create",
        &["--branch", "hp/demo/t-0001", "--base", "main"],
    ) {
        Ok(Method::WorktreeCreate(params)) => {
            assert_eq!(params.cwd, PathBuf::from("/work/app"));
            assert_eq!(params.branch, "hp/demo/t-0001");
            assert_eq!(params.base.as_deref(), Some("main"));
        }
        other => panic!("{other:?}"),
    }
}

/// On a machine this computer's directory and Thread mean nothing: a
/// `cwd` is the machine's own absolute path, and never left out, and the
/// calling Thread is no `caller` there.
#[test]
fn on_a_machine_a_cwd_is_given_whole() {
    let remote = Context::on_machine();
    let start = |name: &str, args: &[&str]| cli::parse(op(name), args, &remote);
    match start("thread.start", &["--cwd", "/srv/app"]) {
        Ok(Request {
            method: Method::ThreadStart(params),
            caller: None,
            ..
        }) => assert_eq!(params.cwd, PathBuf::from("/srv/app")),
        other => panic!("{other:?}"),
    }
    for (name, args) in [
        ("thread.start", &[][..]),
        ("thread.start", &["--cwd", "app"][..]),
    ] {
        let refused = start(name, args).unwrap_err();
        assert!(
            refused.contains("absolute path there"),
            "{name} {args:?}: {refused}"
        );
    }
    assert!(start("thread.list", &[]).is_ok(), "no cwd, none asked");
}

#[test]
fn a_wrong_command_line_says_what_is_wrong() {
    for (name, args, says) in [
        ("thread.get", &["12", "--wait"][..], "takes no --wait"),
        ("thread.get", &["12", "13"][..], "takes no more arguments"),
        ("thread.get", &["twelve"][..], "not a whole number"),
        ("thread.get", &[][..], "thread"),
        ("agent.wait", &["12", "--until", "soon"][..], "soon"),
        ("agent.read", &["12", "--lines"][..], "needs a value"),
    ] {
        let refused = parse(name, args).unwrap_err();
        assert!(refused.contains(says), "{name} {args:?}: {refused}");
    }
}

#[test]
fn help_lists_every_command_with_its_arguments() {
    let help = cli::usage(None);
    for op in Method::OPERATIONS {
        let (group, verb) = op.words();
        assert!(
            help.contains(&format!("ferrite {group} {verb}")),
            "{}",
            op.name
        );
        assert!(help.contains(op.summary), "{}", op.name);
    }
    assert!(help.contains("<thread> <text>"));
    assert!(help.contains("[--wait]"));
    assert!(help.contains("[--timeout-ms <n>]"));
    assert!(help.contains("[--until <idle|working|done|blocked>]"));
    assert!(help.contains("--answer <json>"));
    assert!(help.contains("--machine <name>"));
    let agent = cli::usage(Some("agent"));
    assert!(agent.contains("ferrite agent wait") && !agent.contains("ferrite thread"));
}

#[test]
fn the_cli_leaves_the_apps_own_arguments_alone() {
    let args = |words: &[&str]| -> Vec<String> {
        std::iter::once("ferrite")
            .chain(words.iter().copied())
            .map(String::from)
            .collect()
    };
    let store = Path::new("/nonexistent");
    for app in [
        &[][..],
        &["--demo"][..],
        &["--import", "a.jsonl"][..],
        &["server"][..],
    ] {
        assert_eq!(cli::run(&args(app), store, store), None, "{app:?}");
    }
    assert_eq!(cli::run(&args(&["thread"]), store, store), Some(0));
    assert_eq!(cli::run(&args(&["thread", "dance"]), store, store), Some(2));
}

#[test]
fn the_bundled_skill_names_the_safety_rules() {
    assert!(cli::SKILL.starts_with("---\nname: ferrite\n"));
    for rule in [
        "Never answer another agent's Decision without the user",
        "does not prove the prompt was not delivered",
        "Never resend a prompt blindly",
    ] {
        assert!(cli::SKILL.contains(rule), "{rule}");
    }
    for op in Method::OPERATIONS {
        let (group, verb) = op.words();
        assert!(
            cli::SKILL.contains(&format!("\"$F\" {group} {verb}")),
            "the skill never shows `{}`",
            op.name
        );
    }
}

/// `ferrite --version` reads as Herdr's does: the name, then the version.
#[test]
fn the_version_is_the_name_then_semver() {
    let version = cli::version();
    let semver = version.strip_prefix("ferrite ").unwrap();
    let parts: Vec<&str> = semver
        .split(['-', '+'])
        .next()
        .unwrap()
        .split('.')
        .collect();
    assert_eq!(parts.len(), 3, "{version}");
    assert!(
        parts.iter().all(|part| part.parse::<u64>().is_ok()),
        "{version}"
    );
}

/// A Thread's start with every option, its prompt confirmed working or
/// blocked, a Project by id and label.
#[test]
fn the_launch_options_read_as_their_parameters() {
    match parse(
        "thread.start",
        &[
            "--worktree",
            "--branch",
            "hp/demo/t-0001",
            "--base",
            "main",
            "--project",
            "3",
            "--ready",
            "--timeout-ms",
            "20000",
            "--focus",
            "--args",
            "--model",
            "--args",
            "opus",
        ],
    ) {
        Ok(Method::ThreadStart(params)) => {
            assert_eq!(params.branch.as_deref(), Some("hp/demo/t-0001"));
            assert_eq!(params.base.as_deref(), Some("main"));
            assert_eq!(params.project.as_deref(), Some("3"));
            assert!(params.ready && params.focus && params.worktree);
            assert_eq!(params.timeout_ms, Some(20_000));
            assert_eq!(params.args, ["--model", "opus"]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        parse(
            "agent.prompt",
            &["12", "go", "--until", "working", "--until", "blocked"]
        ),
        Ok(Method::AgentPrompt(AgentPromptParams {
            thread: thread(),
            text: "go".into(),
            wait: false,
            timeout_ms: None,
            until: vec![Attention::Working, Attention::Blocked],
        }))
    );
    assert_eq!(
        parse("project.rename", &["3", "billing"]),
        Ok(Method::ProjectRename(ProjectRenameParams {
            project: "3".into(),
            label: "billing".into(),
        }))
    );
    // Retired: the CLI offers neither.
    assert!(parse("thread.start", &["--env", r#"{"TOOL_DATA_DIR":"/data"}"#]).is_err());
    assert!(parse("thread.start", &["--launcher", "bwrap"]).is_err());
    assert_eq!(
        parse("thread.revive", &["12", "--resume", "4f2a", "--ready"]),
        Ok(Method::ThreadRevive(ThreadReviveParams {
            thread: thread(),
            launch_provider: None,
            args: Vec::new(),
            resume: Some("4f2a".into()),
            env: Default::default(),
            launcher: Vec::new(),
            ready: true,
            timeout_ms: None,
        }))
    );
    assert_eq!(
        parse("project.focus", &["3"]),
        Ok(Method::ProjectFocus(ProjectParams {
            project: "3".into()
        }))
    );
    assert_eq!(
        parse(
            "notification.show",
            &["Review ready", "--sound", "done", "--important"]
        ),
        Ok(Method::NotificationShow(NotificationShowParams {
            title: "Review ready".into(),
            body: None,
            sound: WireSound::Done,
            important: true,
        }))
    );
    match parse("project.open", &["--label", "demo"]) {
        Ok(Method::ProjectOpen(params)) => {
            assert_eq!(params.cwd, PathBuf::from("/work/app"));
            assert_eq!(params.label.as_deref(), Some("demo"));
        }
        other => panic!("{other:?}"),
    }
}

/// Herdr's delivery confirmation: a prompt's wait `until` working or
/// blocked answers as soon as the agent is seen so, never on the idle it
/// was sent from, and stalls as any prompt's wait does.
#[test]
fn a_prompts_wait_until_working_answers_once_the_prompt_is_taken() {
    let start = Instant::now();
    let until = || Until::AnyOf(vec![Attention::Working, Attention::Blocked]);
    let mut wait = Wait::after_prompt_until(until(), None, start);
    assert_eq!(wait.observe(seen(Attention::Idle), start), None);
    assert_eq!(
        wait.observe(seen(Attention::Working), at(start, 100)),
        Some(Settled::Reached)
    );

    let mut wait = Wait::after_prompt_until(until(), None, start);
    assert_eq!(
        wait.observe(seen(Attention::Blocked), at(start, 100)),
        Some(Settled::Reached)
    );

    let mut wait = Wait::after_prompt_until(until(), None, start);
    assert_eq!(wait.observe(seen(Attention::Idle), start), None);
    assert_eq!(
        wait.observe(seen(Attention::Idle), at(start, 5_000)),
        Some(Settled::Stalled)
    );
}

/// `thread.start --ready`, as Herdr's `agent start`: answered once the
/// Session is up and idle or done; a blocked agent (a trust dialog) or one
/// not up in time is not ready.
#[test]
fn a_ready_wait_answers_once_the_agent_is_up_and_at_rest() {
    let start = Instant::now();
    let ready = || Wait::until(Until::Ready, Some(Duration::from_secs(20)), start);

    let mut wait = ready();
    assert_eq!(wait.observe(starting(), start), None);
    assert_eq!(wait.observe(seen(Attention::Working), at(start, 100)), None);
    assert_eq!(
        wait.observe(seen(Attention::Idle), at(start, 200)),
        Some(Settled::Reached)
    );

    let mut wait = ready();
    assert_eq!(
        wait.observe(seen(Attention::Blocked), at(start, 100)),
        Some(Settled::NotReady)
    );

    let mut wait = ready();
    assert_eq!(wait.observe(starting(), at(start, 19_999)), None);
    assert_eq!(
        wait.observe(starting(), at(start, 20_000)),
        Some(Settled::NotReady)
    );
}

/// A Task's PR at start, a Worker's revisions, evidence and merge
/// results, and a Step's routes by merge result are CLI commands (#223).
#[test]
fn pull_requests_and_merging_parse_from_the_cli() {
    assert_eq!(
        parse(
            "task.start",
            &["Ship it", "--workflow", "w-1", "--pr", "acme/widgets#12"]
        ),
        Ok(Method::TaskStart(TaskStartParams {
            instructions: "Ship it".into(),
            project: None,
            cwd: Some(PathBuf::from("/work/app")),
            workflow: Some("w-1".into()),
            pr: Some("acme/widgets#12".into()),
        }))
    );
    assert_eq!(
        parse("report.revision", &["abc1234", "--pr", "acme/widgets#12"]),
        Ok(Method::ReportRevision(ReportRevisionParams {
            head: "abc1234".into(),
            pr: Some("acme/widgets#12".into()),
        }))
    );
    assert_eq!(
        parse("report.evidence", &["cargo test: 12 passed"]),
        Ok(Method::ReportEvidence(ReportEvidenceParams {
            text: "cargo test: 12 passed".into(),
        }))
    );
    for (word, outcome) in [
        ("merged", ReportedOutcome::Merged),
        ("conflict", ReportedOutcome::Conflict),
        ("pending", ReportedOutcome::Pending),
        ("denied", ReportedOutcome::Denied),
        ("head_changed", ReportedOutcome::HeadChanged),
        ("unknown", ReportedOutcome::Unknown),
    ] {
        assert_eq!(
            parse("report.outcome", &[word, "what gh said"]),
            Ok(Method::ReportOutcome(ReportOutcomeParams {
                outcome,
                summary: "what gh said".into(),
            }))
        );
    }
    assert_eq!(
        parse(
            "step.edit",
            &[
                "w-1",
                "s-5",
                "--by-merge-result",
                "--on-conflict",
                "step:s-6",
                "--on-pending",
                "wait",
            ]
        ),
        Ok(Method::StepEdit(StepEditParams {
            workflow: "w-1".into(),
            step: "s-5".into(),
            change: ferrite_core::factory_board::StepChange {
                by_merge_result: Some(true),
                on_conflict: Some(ferrite_core::factory_board::Destination::Step("s-6".into())),
                on_pending: Some(ferrite_core::factory_board::Destination::Wait),
                ..Default::default()
            },
        }))
    );
}

/// An answer the Server gives later (`pr.watch` after its fresh read)
/// reaches a caller that hung up first, as an agent's tool call does at
/// once, and then lets it go.
#[test]
fn an_owed_answer_reaches_a_caller_that_hung_up() {
    let mut api = Api::default();
    let (answers, answer) = std::sync::mpsc::channel();
    api.join(1, answers);
    api.hold(1, "7");
    api.hang_up(1);
    api.reply(1, "7".into(), Ok(json!({ "watching": true })));
    let line = String::from_utf8(answer.try_recv().unwrap()).unwrap();
    assert!(line.contains(r#""watching":true"#), "{line}");
    assert_eq!(
        answer.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected),
        "let go once answered"
    );
}

/// `ferrite delegate start <machine> <task> --checkout <dir>` and
/// `ferrite delegate cancel <delegate>`: for the Thread the call runs in
/// unless `--thread` names one, and the checkout is the machine's, never
/// resolved here.
#[test]
fn a_delegate_is_started_on_a_machine_and_named_by_its_id() {
    assert_eq!(
        parse(
            "delegate.start",
            &["pc", "Fix the test.", "--checkout", "srv/app", "--title", "Test"]
        ),
        Ok(Method::DelegateStart(DelegateStartParams {
            machine: "pc".into(),
            task: "Fix the test.".into(),
            checkout: Some("srv/app".into()),
            title: Some("Test".into()),
            ..DelegateStartParams::default()
        }))
    );
    assert_eq!(
        parse("delegate.cancel", &["d2", "--reason", "done elsewhere"]),
        Ok(Method::DelegateCancel(DelegateCancelParams {
            delegate: DelegateParams {
                thread: None,
                delegate: ferrite_core::delegate::DelegateId::new(2),
            },
            reason: Some("done elsewhere".into()),
        }))
    );
    assert!(parse("delegate.get", &["2"]).is_err(), "an id reads d2");
}

/// `ferrite pr watch <url> --until merged`: the PR by its url, for the
/// Thread the call runs in unless `--thread` names one.
#[test]
fn a_pr_is_watched_by_its_url() {
    assert_eq!(
        parse(
            "pr.watch",
            &["https://github.com/acme/app/pull/7", "--until", "merged"]
        ),
        Ok(Method::PrWatch(PrWatchParams {
            pr: PrParams {
                url: Some("https://github.com/acme/app/pull/7".into()),
                ..PrParams::default()
            },
            until: Some(PrWatchUntil::Merged),
        }))
    );
    assert_eq!(
        parse("pr.unwatch", &["--repository", "acme/app", "--number", "7"]),
        Ok(Method::PrUnwatch(PrParams {
            repository: Some("acme/app".into()),
            number: Some(7),
            ..PrParams::default()
        }))
    );
}

// ---------------------------------------------- through a restart's gap

/// A socket of its own for one test, nothing listening on it yet.
fn gap_socket(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-api-gap-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("api.sock")
}

/// Mark `socket` restarting, as a Server that restarts does, `age` ago.
fn mark_restarting(socket: &Path, age: Duration) {
    let mark = std::fs::File::create(ferrite_core::server::restart::mark(socket)).unwrap();
    mark.set_modified(std::time::SystemTime::now() - age).unwrap();
}

/// A Server on `socket` from `after` on (listening already when it is
/// zero), taking one connection for each of `answers`: it reads the
/// request, which it hands back on the channel answered, then answers with
/// the line given and waits for the caller to hang up, or on `None` hangs
/// up first, a moment later, as a Server that restarts does.
fn stand_in(socket: &Path, after: Duration, answers: Vec<Option<Value>>) -> std::sync::mpsc::Receiver<Value> {
    use ferrite_core::link::{self, Lines, TryClone};
    let (heard, requests) = std::sync::mpsc::channel();
    let socket = socket.to_path_buf();
    let listening = after.is_zero().then(|| link::listen(&socket).unwrap());
    std::thread::spawn(move || {
        let listener = listening.unwrap_or_else(|| {
            std::thread::sleep(after);
            link::listen(&socket).unwrap()
        });
        for answer in answers {
            let mut stream = listener.accept().unwrap();
            let mut lines = Lines::new(stream.try_clone().unwrap());
            let request = lines.next_line().unwrap().unwrap();
            heard.send(serde_json::from_slice(&request).unwrap()).unwrap();
            match answer {
                Some(answer) => {
                    link::send(&mut stream, &answer).unwrap();
                    while let Ok(Some(_)) = lines.next_line() {}
                }
                None => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    });
    requests
}

/// A stop that cannot wake its listener leaves it taking connections, as
/// they are still heard, so resuming starts no second one beside it.
#[test]
fn a_stop_that_cannot_wake_its_listener_leaves_it_taking() {
    let socket = gap_socket("unwoken");
    let (heard, hear) = std::sync::mpsc::channel();
    let mut accepting = accept_all(link::listen(&socket).unwrap(), &socket, heard).unwrap();
    accepting.address = socket.with_file_name("nobody.sock");

    accepting.stop();
    assert!(accepting.taking.is_some(), "unwoken, it takes connections");
    accepting.resume().unwrap();

    let _caller = link::connect(&socket).unwrap();
    let joined = hear.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(joined, connection::Heard::Api(Heard::Joined(..))));
    accepting.address = socket;
    accepting.stop();
    assert!(accepting.taking.is_none(), "woken, it has gone");
}

/// A stop wakes the listener whenever it comes: just after a caller was
/// taken too, when a Windows accept has yet to wait on its instance and
/// keeps a spare beside it. A stop that missed it would wait for ever.
#[test]
fn a_stop_just_after_a_caller_still_wakes_the_listener() {
    let (stopped, stops) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for round in 0..200 {
            let socket = gap_socket(&format!("woken-{round}"));
            let (heard, hear) = std::sync::mpsc::channel();
            let mut accepting = accept_all(link::listen(&socket).unwrap(), &socket, heard).unwrap();
            let _caller = link::connect(&socket).unwrap();
            hear.recv_timeout(Duration::from_secs(10)).unwrap();
            accepting.stop();
            assert!(accepting.taking.is_none(), "round {round}: woken, it has gone");
        }
        let _ = stopped.send(());
    });
    stops
        .recv_timeout(Duration::from_secs(60))
        .expect("every stop woke its listener");
}

/// A caller connected before the stop, though not taken yet, is served as
/// those taken are, not hung up on as the stop's own connection.
#[test]
fn a_caller_waiting_to_be_taken_when_a_stop_comes_is_served() {
    for round in 0..20 {
        let socket = gap_socket(&format!("waiting-{round}"));
        let (heard, hear) = std::sync::mpsc::channel();
        let listener = link::listen(&socket).unwrap();
        let mut caller = link::connect(&socket).unwrap();
        let mut accepting = accept_all(listener, &socket, heard).unwrap();
        let asked_to_stop = Instant::now();
        accepting.stop();
        let took = asked_to_stop.elapsed();
        assert!(took < Duration::from_secs(1), "round {round}: the stop took {took:?}");

        link::send(&mut caller, &asked("thread.list", json!({})))
            .unwrap_or_else(|error| panic!("round {round}: hung up on: {error}"));
        loop {
            match hear.recv_timeout(Duration::from_secs(10)).unwrap() {
                connection::Heard::Api(Heard::Request(_, request)) => {
                    assert!(matches!(request.method, Method::ThreadList(_)));
                    break;
                }
                _ => {}
            }
        }
    }
}

fn asked(method: &str, params: Value) -> Request {
    serde_json::from_value(json!({ "id": "1", "method": method, "params": params })).unwrap()
}

/// One CLI call: its exit status, and the JSON lines it printed to stdout
/// and to stderr.
fn called(request: &Request, socket: &Path) -> (i32, Vec<Value>, Vec<Value>) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = cli::call(request, socket, &mut out, &mut err);
    let lines = |printed: Vec<u8>| {
        String::from_utf8(printed)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    (status, lines(out), lines(err))
}

/// A call refused in a restart's gap is asked again until the Server that
/// follows takes it: a prompt too, since a refused connection carried
/// nothing.
#[test]
fn a_call_refused_in_a_restarts_gap_is_answered_by_the_server_that_follows() {
    let socket = gap_socket("refused");
    mark_restarting(&socket, Duration::ZERO);
    let answer = json!({ "id": "1", "result": { "delivered": true } });
    let heard = stand_in(&socket, Duration::from_millis(400), vec![Some(answer.clone())]);
    let prompt = asked("agent.prompt", json!({ "thread": 3, "text": "go on" }));

    let (status, out, err) = called(&prompt, &socket);

    assert_eq!((status, out, err), (0, vec![answer], vec![]));
    assert_eq!(heard.try_iter().count(), 1, "asked once it was taken");
}

/// A read or a wait whose connection drops before its answer as a
/// restart begins is asked again, and a wait has only what is left of its
/// timeout.
#[test]
fn a_wait_whose_connection_drops_before_its_answer_is_asked_again() {
    let socket = gap_socket("wait");
    mark_restarting(&socket, Duration::ZERO);
    let answer = json!({ "id": "1", "result": { "thread": { "thread": 3 } } });
    let heard = stand_in(&socket, Duration::ZERO, vec![None, Some(answer.clone())]);
    let wait = asked("agent.wait", json!({ "thread": 3, "timeout_ms": 60_000 }));

    let (status, out, err) = called(&wait, &socket);

    assert_eq!((status, out, err), (0, vec![answer], vec![]));
    let heard: Vec<Value> = heard.try_iter().collect();
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(heard[1]["method"], "agent.wait");
    let timeout = |request: &Value| request["params"]["timeout_ms"].as_u64().unwrap();
    assert!(
        timeout(&heard[1]) <= timeout(&heard[0]) - 100,
        "the second asking waits only what is left: {heard:?}"
    );
}

/// A change whose connection drops before its answer may have been
/// carried out: even as a restart begins, it is not asked again, and fails.
#[test]
fn a_prompt_whose_connection_drops_before_its_answer_is_not_sent_again() {
    let socket = gap_socket("prompt");
    mark_restarting(&socket, Duration::ZERO);
    let answer = json!({ "id": "1", "result": { "delivered": true } });
    let heard = stand_in(&socket, Duration::ZERO, vec![None, Some(answer)]);
    let prompt = asked("agent.prompt", json!({ "thread": 3, "text": "go on" }));

    let (status, out, err) = called(&prompt, &socket);

    assert_eq!((status, out.len()), (1, 0), "{out:?}");
    assert_eq!(err[0]["error"]["code"], "server_unavailable");
    let message = err[0]["error"]["message"].as_str().unwrap();
    assert!(message.contains("may still have been carried out"), "{message}");
    assert_eq!(heard.try_iter().count(), 1, "sent once");
}

/// While a restart stands and no Server follows, a call fails once its
/// window has passed, having asked again throughout it.
#[test]
fn a_call_refused_while_a_restart_stands_fails_once_its_window_has_passed() {
    let socket = gap_socket("absent");
    mark_restarting(&socket, Duration::ZERO);
    let window = Duration::from_millis(600);
    let started = Instant::now();

    let failed = client::ask_within(&socket, &asked("thread.list", json!({})), window);

    assert!(matches!(failed, Err(client::Unanswered::Unreached(_))), "{:?}", failed.err());
    let took = started.elapsed();
    assert!(took >= window && took < window + Duration::from_secs(2), "{took:?}");
}

/// With no restart under way, a call fails at once: one no Server
/// takes, one whose restart's mark is stale (its Server died
/// mid-restart), and a read whose connection drops before its answer.
#[test]
fn with_no_restart_under_way_a_call_fails_at_once() {
    let at_once = Duration::from_secs(1);
    let list = asked("thread.list", json!({}));

    let socket = gap_socket("no-restart");
    let started = Instant::now();
    let refused = client::ask(&socket, &list);
    assert!(matches!(refused, Err(client::Unanswered::Unreached(_))), "{:?}", refused.err());
    assert!(started.elapsed() < at_once, "{:?}", started.elapsed());

    mark_restarting(&socket, client::WINDOW);
    let started = Instant::now();
    let refused = client::ask(&socket, &list);
    assert!(matches!(refused, Err(client::Unanswered::Unreached(_))), "{:?}", refused.err());
    assert!(started.elapsed() < at_once, "a stale mark: {:?}", started.elapsed());

    let socket = gap_socket("no-restart-dropped");
    let heard = stand_in(&socket, Duration::ZERO, vec![None, Some(json!({ "id": "1", "result": {} }))]);
    let dropped = client::ask(&socket, &list);
    assert!(matches!(dropped, Err(client::Unanswered::Lost(_))), "{:?}", dropped.err());
    assert_eq!(heard.try_iter().count(), 1, "asked once");
}

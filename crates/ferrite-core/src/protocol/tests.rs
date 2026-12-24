//! The generation-1 contract, frozen: every message and every `live` input
//! kind has a fixture under `fixtures/gen1`, and each decodes to what this
//! build means by it and re-encodes byte for byte. Fixtures are append-only:
//! never edit one; a new optional field gets a new fixture beside the old.
//! A missing fixture is written by running with `FERRITE_BLESS_FIXTURES=1`,
//! which never overwrites one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::activity::{ActivityInput, AgentKey, ExecutionEvent};
use crate::prompt_queue::{Delivery, QueueItem};
use crate::pull_request::{MergeMethod, Merging, PrWrite, ReviewThread, Verdict};
use crate::server::ServerId;
use crate::usage_history::{Kind, Speed, Spent, Tokens, UsageHistory};

fn fixtures(kind: &str) -> PathBuf {
    // Cargo runs a crate's tests in the crate's own directory.
    std::path::absolute("src/protocol/fixtures")
        .unwrap()
        .join(kind)
}

enum Sample {
    Client(ClientMessage),
    Server(ServerMessage),
}

impl Sample {
    fn encode(&self) -> Vec<u8> {
        match self {
            Sample::Client(message) => encode(message),
            Sample::Server(message) => encode(message),
        }
    }

    /// Decode `line` as this sample's direction and compare.
    fn decodes_from(&self, line: &[u8]) -> bool {
        let line = line.strip_suffix(b"\n").expect("a fixture is one line");
        match self {
            Sample::Client(message) => decode::<ClientMessage>(line).unwrap() == *message,
            Sample::Server(message) => decode::<ServerMessage>(line).unwrap() == *message,
        }
    }
}

fn handle() -> WireHandle {
    WireHandle {
        generation: 3,
        serial: 1,
        request_id: "perm_01".into(),
    }
}

fn decision() -> WireDecision {
    WireDecision {
        id: "perm_01".into(),
        delivery: WireDelivery::Blocking,
        kind: WireDecisionKind::Approval,
        policy: WirePolicy {
            allow: true,
            deny: true,
            prefer_deny: false,
            interaction_required: false,
        },
        tool_use_id: "toolu_01".into(),
        tool_name: "Write".into(),
        description: "ferrite-perm.txt".into(),
        input: json!({"file_path": "ferrite-perm.txt"}),
        suggestions: vec![WireDecisionChoice {
            label: "always in this folder".into(),
            value: json!({"rule": "Write(./*)"}),
            standing: true,
        }],
    }
}

fn question_decision() -> WireDecision {
    WireDecision {
        kind: WireDecisionKind::Questions {
            questions: vec![WireQuestion {
                id: Some("q1".into()),
                question: "Which approach?".into(),
                header: "Approach".into(),
                options: vec![
                    WireQuestionChoice {
                        label: "A".into(),
                        description: "the first".into(),
                        preview: Some("fn a() {}".into()),
                    },
                    WireQuestionChoice {
                        label: "B".into(),
                        description: String::new(),
                        preview: None,
                    },
                ],
                multi_select: false,
                secret: false,
                allow_other: true,
            }],
        },
        tool_name: "AskUserQuestion".into(),
        suggestions: vec![],
        ..decision()
    }
}

fn form_decision() -> WireDecision {
    WireDecision {
        delivery: WireDelivery::Async,
        kind: WireDecisionKind::Form {
            fields: vec![
                WireFormField {
                    id: "name".into(),
                    label: "Name".into(),
                    description: String::new(),
                    required: true,
                    kind: WireFieldKind::String {
                        min_length: Some(1),
                        max_length: None,
                        default: None,
                    },
                },
                WireFormField {
                    id: "size".into(),
                    label: "Size".into(),
                    description: "how many".into(),
                    required: false,
                    kind: WireFieldKind::Enum {
                        options: vec![WireFormChoice {
                            value: "s".into(),
                            label: "Small".into(),
                        }],
                        multi_select: false,
                        min_items: None,
                        max_items: None,
                        default: Some(json!("s")),
                    },
                },
            ],
        },
        suggestions: vec![],
        ..decision()
    }
}

/// Literal, so a fixture never follows the display-name grooming.
fn model(value: &str) -> crate::ModelInfo {
    crate::ModelInfo {
        value: value.into(),
        display: value.to_uppercase(),
        detail: String::new(),
        resolved: None,
        efforts: vec!["low".into(), "high".into()],
        default_effort: Some("high".into()),
        endpoint: None,
    }
}

fn machine_load() -> crate::machine_load::MachineLoad {
    use crate::machine_load::{Agent, Cpu, Disk, Gauge, MachineLoad, Pressure};
    let gauge = |used, total, pressure| Gauge { used, total, pressure };
    MachineLoad {
        cpu: Some(Cpu { percent: 97, tasks_per_core: Some(1.75), pressure: Some(Pressure::Elevated) }),
        memory: Some(gauge(58_000_000_000, 64_000_000_000, Pressure::Elevated)),
        virtual_memory: Some(gauge(92_000_000_000, 96_000_000_000, Pressure::Severe)),
        disks: vec![Disk { name: Some("C:".into()), space: gauge(200, 1000, Pressure::None) }],
        heaviest: vec![Agent { thread: ThreadId::new(12), title: Some("Probe".into()), memory: 4_000_000_000, cores: 2.5 }],
        agents_memory: Some(9_000_000_000),
        ..Default::default()
    }
    .judged()
}

/// Minted only by the registry; a fixture names one by its number.
fn project_id() -> ProjectId {
    serde_json::from_value(json!(2)).unwrap()
}

/// A parked Thread as a machine's Server lists it.
fn parked_row() -> ParkedThread {
    ParkedThread {
        thread: ThreadId::new(2),
        provider: Some(Provider::Codex),
        title: None,
        prompt_title: Some("Tidy the release notes".into()),
        workspace: Some(WireBinding::Main {
            checkout: "/src/ferrite".into(),
        }),
        session_project_root: None,
        project: Some(project_id()),
        last_used_ms: Some(1_759_990_000_000),
        turns: Some(11),
        subagents: Some(2),
        owner: None,
    }
}

fn record(input: Input) -> WireRecord {
    WireRecord::Known(Box::new(
        LogRecord::of(&input, None).expect("the log keeps it"),
    ))
}

fn digest() -> crate::digest::Digest {
    use crate::digest::{Digest, Finish, ShownWall, WallCard, WallLine};
    let line = |text: &str, wraps: bool| WallLine {
        text: text.into(),
        wraps,
    };
    Digest {
        status: WireStatus::Streaming,
        outcome: Some(WireOutcome::Completed),
        turn_started_ms: Some(61_000),
        working: true,
        operator_turn: true,
        working_descendants: 1,
        background_work: true,
        at_work: false,
        pending: vec![PendingEntry {
            thread: ThreadId::new(4),
            subject: None,
            handle: handle(),
            decision: decision(),
        }],
        wall: WallCard {
            tests_failing: true,
            failing_count: Some(2),
            working: "Thinking".into(),
            context: "Bash \u{b7} cargo test".into(),
            done_after: Some("3m 12s".into()),
            lines: vec![
                line("\u{25cf} Reading the spike notes", true),
                line("\u{25cf} Bash(cargo test)", false),
            ],
        },
        shown: Some(ShownWall {
            subject: WireSubject::Subagent {
                key: "agent-a1".into(),
            },
            wall: WallCard::default(),
        }),
        prompt_title: Some("Make the suite pass".into()),
        active_ms: None,
        written_ms: None,
        branch: None,
        model: None,
        turns: 3,
        subagents: 1,
        changed_files: vec![crate::docview::FileChange {
            path: "src/nav.rs".into(),
            added: 31,
            removed: 9,
        }],
        finish: Finish {
            failing_tests: Some("357 passed; 2 failed".into()),
            answer: Some("Renamed it everywhere.".into()),
            worked_ms: Some(192_000),
        },
        watching: Default::default(),
        delegating: Default::default(),
        delegated_from: None,
    }
}

fn state() -> ThreadState {
    ThreadState {
        thread: ThreadId::new(4),
        generation: 3,
        provider: Provider::Claude,
        project: None,
        model: Some("sonnet".into()),
        effort: Some("high".into()),
        title: Some("Fix the parser".into()),
        snooze: None,
        owner: None,
        workspace: Some(WireBinding::Worktree {
            repo: "/src/ferrite".into(),
            path: "/src/ferrite-wt/4".into(),
        }),
        session_project_root: None,
        first_prompt_sent: true,
        has_prompt_history: true,
        resume_lost: false,
        starting: false,
        waiting: None,
        working: true,
        tuning: false,
        native_queue_pending: false,
        steers: None,
        queued: vec!["and then the tests".into()],
        queue: vec![],
        suggestion: None,
        commands: vec![WireCommand {
            name: "review".into(),
            description: "Review the diff".into(),
            path: None,
            source: None,
        }],
        models: vec![model("sonnet")],
        permission_mode: Some("default".into()),
        sandbox: None,
        permission_modes: vec![WirePermissionMode {
            value: "default".into(),
            label: "Default".into(),
        }],
        controls: vec![WireControlKind::RefreshContext, WireControlKind::StopTask],
        store_error: None,
        for_draft: false,
        recovered: vec![],
        wants_listing: false,
        history_errors: vec![],
        titling: false,
        account: WireAccount::Cli,
        pin: None,
    }
}

fn held_wire_account() -> WireHeldAccount {
    WireHeldAccount {
        id: crate::account::AccountId::new("work"),
        provider: Provider::Claude,
        label: crate::account::AccountLabel {
            name: Some("work@example.com".into()),
            plan: None,
        },
        made_ms: 1_796_000_000_000,
        expires_ms: 1_827_536_000_000,
        status: WireHeldStatus::Active,
        changed_ms: None,
    }
}

fn held_wire_endpoint() -> WireHeldEndpoint {
    WireHeldEndpoint {
        id: crate::account::AccountId::new("gpu"),
        endpoint: WireEndpoint {
            address: "http://100.64.0.7:8080".into(),
            models: vec!["Qwen4-35B-A3B".into()],
            context: Some(65_536),
            home: ServerId::new("0123456789abcdef0123456789abcdef"),
        },
        made_ms: 1_796_000_000_000,
        changed_ms: 1_796_000_000_500,
        hosting: None,
        reported: None,
        resting: None,
    }
}

/// The same, as its home lists it: with how it runs it.
fn hosted_wire_endpoint() -> WireHeldEndpoint {
    WireHeldEndpoint {
        hosting: Some(WireHosting {
            slots: Some(1),
            start: Some("qwen4 start".into()),
            stop: Some("qwen4 stop".into()),
            idle_minutes: Some(15),
            unloads: false,
        }),
        ..held_wire_endpoint()
    }
}

fn held_account() -> WireAccount {
    WireAccount::Held {
        id: crate::account::AccountId::new("work"),
    }
}

fn input(seq: u64, input: WireInput) -> Sample {
    Sample::Server(ServerMessage::Input {
        thread: ThreadId::new(4),
        seq,
        at_ms: 1_250 + seq,
        input,
    })
}

fn live(seq: u64, live: Live) -> Sample {
    input(seq, WireInput::Live(live))
}

fn server_defaults() -> crate::settings::ServerDefaults {
    crate::settings::ServerDefaults {
        claude_permission_mode: Some("plan".into()),
        grok_permission_mode: None,
        gemini_permission_mode: None,
        codex_approval_policy: "on-request".into(),
        codex_sandbox: Some("workspace-write".into()),
        placeholder_suggestions: true,
        auto_title: true,
        keep_awake: true,
        factory_tasks_at_once: 3,
        linked_machines: false,
    }
}

fn command(id: u64, op: Op) -> Sample {
    Sample::Client(ClientMessage::Command(Command { id, op }))
}

fn samples() -> Vec<(&'static str, Sample)> {
    let thread = ThreadId::new(4);
    let group = GroupId::new(1);
    let project = project_id();
    let checkout = || WireChoice::Main {
        checkout: "/src/ferrite".into(),
    };
    vec![
        (
            "hello_browser_dispatch",
            Sample::Client(ClientMessage::Hello {
                generation: 1,
                client: Peer { name: "ferrite".into(), version: "0.9.0".into() },
                capabilities: vec![Capability::ConversationBrowser, Capability::BrowserDispatch],
            }),
        ),
        (
            "browser_dispatch",
            Sample::Client(ClientMessage::Command(Command {
                id: 9,
                op: Op::BrowserDispatch {
                    request: 2, boot_id: "b-1".into(), thread, owner: crate::browser::Owner { window: 3, epoch: 1 },
                    document: crate::browser::Document { tab: crate::browser::TabId(5), generation: 1 },
                    revision: 0,
                },
            })),
        ),
        (
            "browser_dispatch_granted",
            Sample::Server(ServerMessage::Reply {
                id: 9, ok: Some(Done::BrowserDispatch { remaining_ms: 24000 }), error: None,
            }),
        ),
        (
            "browser_request_dispatch",
            Sample::Server(ServerMessage::BrowserRequest {
                request: 2, thread, owner: crate::browser::Owner { window: 3, epoch: 1 },
                document: crate::browser::Document { tab: crate::browser::TabId(5), generation: 1 },
                revision: 0, control: crate::browser::Control::Observe, dispatch: Some("b-1".into()),
            }),
        ),
        (
            "browser_request_legacy",
            Sample::Server(ServerMessage::BrowserRequest {
                request: 2, thread, owner: crate::browser::Owner { window: 3, epoch: 1 },
                document: crate::browser::Document { tab: crate::browser::TabId(5), generation: 1 },
                revision: 0, control: crate::browser::Control::Observe, dispatch: None,
            }),
        ),
        (
            "hello",
            Sample::Client(ClientMessage::Hello {
                generation: 1,
                client: Peer {
                    name: "ferrite".into(),
                    version: "0.9.0".into(),
                },
                capabilities: vec![Capability::RenderVisual],
            }),
        ),
        (
            "hello_parked_threads",
            Sample::Client(ClientMessage::Hello {
                generation: 1,
                client: Peer {
                    name: "ferrite".into(),
                    version: "0.9.0".into(),
                },
                capabilities: vec![Capability::ParkedThreads],
            }),
        ),
        (
            "watch",
            Sample::Client(ClientMessage::Watch {
                thread,
                resume: None,
            }),
        ),
        (
            "watch_resume",
            Sample::Client(ClientMessage::Watch {
                thread,
                resume: Some(Resume {
                    boot_id: "b-1".into(),
                    after: 41,
                }),
            }),
        ),
        ("unwatch", Sample::Client(ClientMessage::Unwatch { thread })),
        (
            "rendered",
            Sample::Client(ClientMessage::Rendered {
                request: 9,
                png: Some(WirePng {
                    base64: "iVBORw0KGgo=".into(),
                    width: 640,
                    height: 480,
                }),
                error: None,
            }),
        ),
        (
            "rendered_error",
            Sample::Client(ClientMessage::Rendered {
                request: 9,
                png: None,
                error: Some("no window is open".into()),
            }),
        ),
        (
            "hello_driven",
            Sample::Client(ClientMessage::Hello {
                generation: 1,
                client: Peer {
                    name: "ferrite".into(),
                    version: "0.9.0".into(),
                },
                capabilities: vec![Capability::ParkedThreads, Capability::Driven],
            }),
        ),
        (
            "driven_shot",
            Sample::Client(ClientMessage::Driven {
                request: 4,
                ok: Some(crate::drive::Answer::Shot {
                    path: "/tmp/shot.png".into(),
                    width: 2880,
                    height: 1800,
                    scale: 2.0,
                }),
                error: None,
            }),
        ),
        (
            "driven_error",
            Sample::Client(ClientMessage::Driven {
                request: 4,
                ok: None,
                error: Some("nothing drawn as `settings-close`".into()),
            }),
        ),
        (
            "command_open",
            command(
                1,
                Op::Open {
                    provider: Provider::Claude,
                    workspace: checkout(),
                },
            ),
        ),
        (
            "command_bootstrap",
            command(
                2,
                Op::Bootstrap {
                    provider: Provider::Codex,
                    model: Some("gpt-5.6".into()),
                    effort: Some("high".into()),
                    permission_mode: None,
                    account: None,
                    workspace: WireChoice::NewWorktree {
                        repo: "/src/ferrite".into(),
                    },
                    prompt: "fix the parser".into(),
                    group: Some(group),
                    new_group_with: None,
                },
            ),
        ),
        (
            "command_bootstrap_new_group",
            command(
                27,
                Op::Bootstrap {
                    provider: Provider::Claude,
                    model: None,
                    effort: None,
                    permission_mode: None,
                    account: None,
                    workspace: checkout(),
                    prompt: "pair with this".into(),
                    group: None,
                    new_group_with: Some(thread),
                },
            ),
        ),
        (
            "command_bootstrap_pinned",
            command(
                29,
                Op::Bootstrap {
                    provider: Provider::Claude,
                    model: None,
                    effort: None,
                    permission_mode: None,
                    account: Some(held_account()),
                    workspace: checkout(),
                    prompt: "on the work account".into(),
                    group: None,
                    new_group_with: None,
                },
            ),
        ),
        (
            "command_cancel_bootstrap",
            command(28, Op::CancelBootstrap { request: 27 }),
        ),
        (
            "command_send",
            command(
                3,
                Op::Send {
                    thread,
                    text: "go on".into(),
                    prompt_id: None,
                },
            ),
        ),
        (
            "command_send_prompt_id",
            command(
                3,
                Op::Send {
                    thread,
                    text: "go on".into(),
                    prompt_id: Some("0f8e2c1a-5b7d-4e3f-9a10-2c4b6d8e0f12".into()),
                },
            ),
        ),
        (
            "command_queue",
            command(
                4,
                Op::Queue {
                    thread,
                    text: "and then the tests".into(),
                    prompt_id: None,
                    follow_up: Default::default(),
                },
            ),
        ),
        (
            "command_queue_prompt_id",
            command(
                4,
                Op::Queue {
                    thread,
                    text: "and then the tests".into(),
                    prompt_id: Some("6a1b3c5d-7e9f-4012-8345-6789abcdef01".into()),
                    follow_up: Default::default(),
                },
            ),
        ),
        (
            "command_queue_follow_up",
            command(
                4,
                Op::Queue {
                    thread,
                    text: "and then the tests".into(),
                    prompt_id: Some("6a1b3c5d-7e9f-4012-8345-6789abcdef01".into()),
                    follow_up: crate::prompt_queue::FollowUp::Queue,
                },
            ),
        ),
        ("command_unqueue", command(5, Op::Unqueue { thread })),
        (
            "command_cancel_queued",
            command(
                6,
                Op::CancelQueued {
                    thread,
                    restore: true,
                    edit: false,
                    item: None,
                },
            ),
        ),
        (
            "command_cancel_queued_edit",
            command(
                29,
                Op::CancelQueued {
                    thread,
                    restore: true,
                    edit: true,
                    item: None,
                },
            ),
        ),
        (
            "command_cancel_queued_item",
            command(
                31,
                Op::CancelQueued {
                    thread,
                    restore: true,
                    edit: false,
                    item: Some("0000beef-0003-4000-8001-000000000001".into()),
                },
            ),
        ),
        (
            "command_send_queued_now",
            command(
                54,
                Op::SendQueuedNow {
                    thread,
                    item: "0000beef-0003-4000-8001-000000000001".into(),
                },
            ),
        ),
        (
            "command_take_recovered",
            command(30, Op::TakeRecovered { thread }),
        ),
        (
            "command_rewind",
            command(
                52,
                Op::Rewind {
                    thread,
                    prompt: "0000beef-0003-4000-8001-000000000001".into(),
                    files: true,
                    edit: true,
                },
            ),
        ),
        (
            "command_fork",
            command(
                53,
                Op::Fork {
                    thread,
                    prompt: Some("0000beef-0003-4000-8001-000000000001".into()),
                    draft: None,
                },
            ),
        ),
        (
            "command_fork_whole",
            command(
                53,
                Op::Fork {
                    thread,
                    prompt: None,
                    draft: Some("> a passage".into()),
                },
            ),
        ),
        (
            "command_notice_unseen",
            command(
                22,
                Op::Notice {
                    action: NoticeAction::Unseen { thread },
                },
            ),
        ),
        (
            "command_recall",
            command(
                31,
                Op::Recall {
                    thread,
                    direction: WireDirection::Older,
                    draft: "half a thought".into(),
                },
            ),
        ),
        (
            "command_revive_group",
            command(32, Op::ReviveGroup { group }),
        ),
        (
            "command_cli_replaced",
            command(
                33,
                Op::CliReplaced {
                    provider: Provider::Codex,
                },
            ),
        ),
        (
            "command_worktrees_listed",
            command(
                34,
                Op::WorktreesListed {
                    thread,
                    listed: vec!["/src/ferrite".into(), "/src/ferrite-wt/4".into()],
                    age_ms: 120,
                },
            ),
        ),
        (
            "command_load_subject",
            command(
                35,
                Op::LoadSubject {
                    thread,
                    subject: WireSubject::Subagent {
                        key: "claude:root:agent-1".into(),
                    },
                    retry: true,
                },
            ),
        ),
        (
            "command_show_subject",
            command(
                36,
                Op::ShowSubject {
                    thread,
                    subject: WireSubject::Main,
                },
            ),
        ),
        (
            "command_say",
            command(
                37,
                Op::Say {
                    thread,
                    text: "model unchanged: a turn is running".into(),
                },
            ),
        ),
        ("command_interrupt", command(7, Op::Interrupt { thread })),
        ("command_start_fresh", command(52, Op::StartFresh { thread })),
        (
            "command_stop_subagent",
            command(
                51,
                Op::StopSubagent {
                    thread,
                    key: "claude:root:agent-1".into(),
                },
            ),
        ),
        (
            "command_answer",
            command(
                8,
                Op::Answer {
                    thread,
                    handle: handle(),
                    answer: WireAnswer::Allow {
                        input: json!({"file_path": "ferrite-perm.txt"}),
                    },
                },
            ),
        ),
        (
            "command_answer_questions",
            command(
                9,
                Op::Answer {
                    thread,
                    handle: handle(),
                    answer: WireAnswer::Questions {
                        answers: vec![WireQuestionAnswer {
                            picks: vec![0],
                            other: Some("both, really".into()),
                        }],
                    },
                },
            ),
        ),
        (
            "command_control",
            command(
                10,
                Op::Control {
                    thread,
                    control: WireControl::ReconnectMcp {
                        server: "github".into(),
                    },
                },
            ),
        ),
        (
            "command_set_model",
            command(
                11,
                Op::SetModel {
                    thread,
                    model: Some("opus".into()),
                },
            ),
        ),
        (
            "command_set_effort",
            command(
                12,
                Op::SetEffort {
                    thread,
                    effort: None,
                },
            ),
        ),
        (
            "command_set_provider",
            command(
                13,
                Op::SetProvider {
                    thread,
                    provider: Provider::Codex,
                    model: None,
                },
            ),
        ),
        (
            "command_rename",
            command(
                14,
                Op::Rename {
                    thread,
                    title: "Parser".into(),
                },
            ),
        ),
        ("command_park", command(15, Op::Park { thread })),
        ("command_revive", command(16, Op::Revive { thread })),
        ("command_delete", command(17, Op::Delete { thread })),
        (
            "command_import",
            command(
                18,
                Op::Import {
                    path: "/tmp/session.jsonl".into(),
                },
            ),
        ),
        (
            "command_group",
            command(
                19,
                Op::Group {
                    change: WireGroupChange::Join {
                        thread,
                        group,
                        index: Some(0),
                    },
                },
            ),
        ),
        (
            "command_layout",
            command(
                20,
                Op::Layout {
                    group,
                    tree: Some(crate::layout::Tree {
                        root: Some(crate::layout::Node::Leaf(thread)),
                    }),
                },
            ),
        ),
        (
            "command_project",
            command(
                21,
                Op::Project {
                    action: ProjectAction::Rename {
                        project,
                        title: "Ferrite".into(),
                    },
                },
            ),
        ),
        (
            "command_task_start",
            command(
                21,
                Op::Task {
                    action: TaskAction::Start {
                        project,
                        instructions: "Fix the flaky login test".into(),
                        request: Some("board-1".into()),
                        workflow: None,
                        pr: None,
                    },
                },
            ),
        ),
        (
            "command_task_delete",
            command(
                21,
                Op::Task {
                    action: TaskAction::Delete { task: "t-1".into() },
                },
            ),
        ),
        (
            "factory",
            Sample::Server(ServerMessage::Factory {
                revision: 3,
                board: crate::factory_board::Board {
                    tasks: vec![crate::factory_board::Task {
                        id: "t-1".into(),
                        project,
                        title: "Fix the flaky login test".into(),
                        instructions: "Fix the flaky login test".into(),
                        status: crate::factory_board::Status::NeedsHuman,
                        agent: crate::factory_board::Agent {
                            provider: crate::provider::Provider::Claude,
                            model: Some("claude-opus-4".into()),
                            effort: None,
                        },
                        branch: "factory/t-1".into(),
                        worker: Some(thread),
                        worktree: Some("/src/ferrite/.worktrees/factory/t-1".into()),
                        result: None,
                        reason: Some("No access to the staging database".into()),
                        activity: vec![crate::factory_board::Entry {
                            at_ms: 1_700_000_000_000,
                            by: crate::factory_board::Actor::Agent,
                            text: "Unable to finish: No access to the staging database".into(),
                            revision: None,
                        }],
                        created_ms: 1_700_000_000_000,
                        request: None,
                        watch: Default::default(),
                        workflow: None,
                        step: None,
                        results: Vec::new(),
                        workers: Vec::new(),
                        oversight: Default::default(),
                        source: None,
                        delivery: Default::default(),
                        keeping: Default::default(),
                    }],
                    workflows: Vec::new(),
                    ..Default::default()
                },
            }),
        ),
        (
            "command_task_start_workflow",
            command(
                21,
                Op::Task {
                    action: TaskAction::Start {
                        project,
                        instructions: "Fix the flaky login test".into(),
                        request: Some("board-2".into()),
                        workflow: Some("w-1".into()),
                        pr: None,
                    },
                },
            ),
        ),
        (
            "command_workflow_edit_step",
            command(
                22,
                Op::Workflow {
                    action: WorkflowAction::EditStep {
                        workflow: "w-1".into(),
                        step: "s-2".into(),
                        change: crate::factory_board::StepChange {
                            instructions: Some("Review the PR".into()),
                            on_unable: Some(crate::factory_board::Destination::Step("s-1".into())),
                            fresh: Some(true),
                            ..Default::default()
                        },
                    },
                },
            ),
        ),
        (
            "command_workflow_save",
            command(
                22,
                Op::Workflow {
                    action: WorkflowAction::Save {
                        workflow: "w-1".into(),
                        skills: vec![(crate::provider::Provider::Claude, vec!["code-review".into()])],
                    },
                },
            ),
        ),
        (
            "command_task_answer",
            command(
                23,
                Op::Task {
                    action: TaskAction::Answer {
                        task: "t-1".into(),
                        text: "Call the flag --fast".into(),
                        question: Some(1),
                    },
                },
            ),
        ),
        (
            "command_task_rework",
            command(
                24,
                Op::Task {
                    action: TaskAction::Rework {
                        task: "t-1".into(),
                        feedback: "Add a test for the flag".into(),
                        to: Some(crate::factory_board::Destination::Step("s-3".into())),
                    },
                },
            ),
        ),
        (
            "command_task_redirect",
            command(
                25,
                Op::Task {
                    action: TaskAction::Redirect {
                        task: "t-1".into(),
                        direction: crate::factory_board::Override {
                            to: "s-3".into(),
                            skip: vec!["s-2".into()],
                            then: crate::factory_board::ThenReturn::Me,
                            note: "Only the docs changed".into(),
                        },
                    },
                },
            ),
        ),
        (
            "command_workflow_edit_approval",
            command(
                26,
                Op::Workflow {
                    action: WorkflowAction::EditApproval {
                        workflow: "w-1".into(),
                        change: crate::factory_board::ApprovalChange {
                            by: Some(crate::factory_board::Approver::Agent),
                            step: Some("s-4".into()),
                            instructions: Some("Approve when the checks pass".into()),
                            after: Some(crate::factory_board::Destination::Complete),
                            rework_to: Some(crate::factory_board::Destination::Step("s-3".into())),
                        },
                    },
                },
            ),
        ),
        (
            "reply_version",
            Sample::Server(ServerMessage::Reply {
                id: 22,
                ok: Some(Done::Version { version: 2 }),
                error: None,
            }),
        ),
        (
            "command_workflow_edit_start",
            command(
                23,
                Op::Workflow {
                    action: WorkflowAction::EditStart {
                        workflow: "w-1".into(),
                        start: crate::factory_board::Start {
                            kind: crate::factory_board::StartKind::Schedule,
                            schedule: crate::factory_board::Schedule {
                                recurrence: crate::factory_board::Recurrence::Weekdays,
                                time: Some("09:00".into()),
                                instructions: "Triage new issues".into(),
                                missed: crate::factory_board::Missed::RunOnce,
                                overlap: crate::factory_board::Overlap::Queue,
                                ..Default::default()
                            },
                            github: crate::factory_board::GitHubSource {
                                repository: Some("acme/app".into()),
                                ..Default::default()
                            },
                        },
                    },
                },
            ),
        ),
        (
            "command_workflow_automation",
            command(
                24,
                Op::Workflow {
                    action: WorkflowAction::Automation {
                        workflow: "w-1".into(),
                        turn: crate::factory_board::Turn::Pause,
                    },
                },
            ),
        ),
        (
            "command_workflow_backlog",
            command(
                25,
                Op::Workflow {
                    action: WorkflowAction::Backlog {
                        workflow: "w-1".into(),
                        take: true,
                    },
                },
            ),
        ),
        (
            "command_github_labels",
            command(
                26,
                Op::GitHub {
                    ask: crate::protocol::GitHubAsk::Labels {
                        repository: "acme/app".into(),
                    },
                },
            ),
        ),
        (
            "reply_names",
            Sample::Server(ServerMessage::Reply {
                id: 26,
                ok: Some(Done::Names {
                    names: vec!["bug".into(), "ready-for-agent".into()],
                }),
                error: None,
            }),
        ),
        (
            "factory_automation",
            Sample::Server(ServerMessage::Factory {
                revision: 5,
                board: serde_json::from_value(serde_json::json!({
                    "tasks": [{
                        "id": "t-2", "project": 3, "title": "Login fails",
                        "instructions": "Login fails\n\nGitHub issue: https://github.com/acme/app/issues/7",
                        "status": "queued", "agent": { "provider": "claude" },
                        "branch": "factory/t-2", "activity": [], "created_ms": 1_700_000_000_000_i64,
                        "request": "https://github.com/acme/app/issues/7",
                        "source": {
                            "kind": "issue", "repository": "acme/app", "number": 7,
                            "url": "https://github.com/acme/app/issues/7",
                        },
                    }],
                    "workflows": [{
                        "id": "w-1", "project": 3, "next_step": 2,
                        "draft": { "name": "Intake", "steps": [], "start": {
                            "type": "github_issue",
                            "github": { "repository": "acme/app", "trigger": "opened" },
                        }},
                        "automation": {
                            "switch": "on", "error": "gh: HTTP 502", "primed": true,
                            "seen": ["https://github.com/acme/app/issues/7"],
                        },
                    }],
                }))
                .unwrap(),
            }),
        ),
        (
            "command_coordinator_say",
            command(
                27,
                Op::Coordinator {
                    action: crate::protocol::CoordinatorAction::Say {
                        project,
                        text: "What is left on the board?".into(),
                    },
                },
            ),
        ),
        (
            "command_coordinator_agent",
            command(
                28,
                Op::Coordinator {
                    action: crate::protocol::CoordinatorAction::Agent {
                        project,
                        agent: crate::factory_board::Agent {
                            provider: Provider::Codex,
                            model: Some("gpt-5-codex".into()),
                            effort: Some("high".into()),
                        },
                    },
                },
            ),
        ),
        (
            "command_coordinator_accept",
            command(
                29,
                Op::Coordinator {
                    action: crate::protocol::CoordinatorAction::Accept {
                        proposal: "p-1".into(),
                        skills: vec![(Provider::Claude, vec!["code-review".into()])],
                    },
                },
            ),
        ),
        (
            "command_coordinator_dismiss",
            command(
                30,
                Op::Coordinator {
                    action: crate::protocol::CoordinatorAction::Dismiss {
                        proposal: "p-2".into(),
                    },
                },
            ),
        ),
        (
            "reply_proposal",
            Sample::Server(ServerMessage::Reply {
                id: 31,
                ok: Some(Done::Proposal {
                    proposal: "p-1".into(),
                }),
                error: None,
            }),
        ),
        (
            "factory_coordinator",
            Sample::Server(ServerMessage::Factory {
                revision: 6,
                board: serde_json::from_value(serde_json::json!({
                    "tasks": [],
                    "coordinators": [{
                        "project": 3, "thread": 12,
                        "agent": { "provider": "codex", "model": "gpt-5-codex", "effort": "high" },
                    }],
                    "proposals": [
                        {
                            "id": "p-1", "project": 3, "status": "accepted", "raised_ms": 1_700_000_000_000_i64,
                            "act": { "kind": "start", "instructions": "Fix the toolbar overflow" },
                            "task": "t-4",
                        },
                        {
                            "id": "p-2", "project": 3, "status": "pending", "raised_ms": 1_700_000_000_001_i64,
                            "act": {
                                "kind": "redirect", "task": "t-1",
                                "direction": { "to": "s-3", "skip": ["s-2"], "then": "me", "note": "Docs only" },
                            },
                        },
                        {
                            "id": "p-3", "project": 3, "status": "dismissed", "raised_ms": 1_700_000_000_002_i64,
                            "act": { "kind": "automation", "workflow": "w-1" },
                        },
                    ],
                }))
                .unwrap(),
            }),
        ),
        (
            "factory_troubles",
            Sample::Server(ServerMessage::Factory {
                revision: 7,
                board: crate::factory_board::Board {
                    troubles: [(
                        project_id(),
                        "The Factory could not be saved: No space left on device".to_string(),
                    )]
                    .into(),
                    ..Default::default()
                },
            }),
        ),
        (
            "factory_workflows",
            Sample::Server(ServerMessage::Factory {
                revision: 4,
                board: crate::factory_board::Board {
                    tasks: Vec::new(),
                    trouble: None,
                    workflows: vec![crate::factory_board::Workflow {
                        id: "w-1".into(),
                        project,
                        draft: crate::factory_board::Definition {
                            name: "Docs fixes".into(),
                            steps: vec![crate::factory_board::Step {
                                id: "s-1".into(),
                                name: "Writer".into(),
                                instructions: "Fix the docs".into(),
                                skills: vec!["docs".into()],
                                agent: crate::factory_board::Agent {
                                    provider: crate::provider::Provider::Codex,
                                    model: Some("gpt-5.5".into()),
                                    effort: Some("high".into()),
                                },
                                on_finished: crate::factory_board::Destination::Complete,
                                on_unable: crate::factory_board::Destination::Human,
                                fresh: false,
                                outcome_routes: None,
                            }],
                            approval: Default::default(),
                            start: Default::default(),
                        },
                        versions: Vec::new(),
                        next_step: 2,
                        automation: Default::default(),
                    }],
                    ..Default::default()
                },
            }),
        ),
        (
            "task_alert",
            Sample::Server(ServerMessage::TaskAlert {
                project,
                task: "t-1".into(),
                status: crate::factory_board::Status::Completed,
                title: "Task completed: Fix the flaky login test".into(),
                detail: None,
            }),
        ),
        (
            "task_alert_detail",
            Sample::Server(ServerMessage::TaskAlert {
                project,
                task: "t-1".into(),
                status: crate::factory_board::Status::NeedsHuman,
                title: "Task needs you: Fix the flaky login test".into(),
                detail: Some("No access to the staging data".into()),
            }),
        ),
        (
            "reply_task",
            Sample::Server(ServerMessage::Reply {
                id: 21,
                ok: Some(Done::Task { task: "t-1".into() }),
                error: None,
            }),
        ),
        (
            "reply_deleted_kept",
            Sample::Server(ServerMessage::Reply {
                id: 21,
                ok: Some(Done::Deleted {
                    kept: Some("The worktree has uncommitted changes, so it was left in place.".into()),
                }),
                error: None,
            }),
        ),
        (
            "command_notice",
            command(
                22,
                Op::Notice {
                    action: NoticeAction::DismissDecision {
                        thread,
                        handle: handle(),
                    },
                },
            ),
        ),
        ("command_settings_changed", command(23, Op::SettingsChanged)),
        (
            "command_server_defaults",
            command(230, Op::ServerDefaults { set: None }),
        ),
        (
            "command_server_defaults_set",
            command(
                231,
                Op::ServerDefaults {
                    set: Some(server_defaults()),
                },
            ),
        ),
        (
            "command_cli_versions",
            command(
                232,
                Op::Cli {
                    action: CliAction::Versions,
                },
            ),
        ),
        (
            "command_cli_update",
            command(
                233,
                Op::Cli {
                    action: CliAction::Update {
                        provider: crate::provider::Provider::Codex,
                    },
                },
            ),
        ),
        (
            "reply_server_defaults",
            Sample::Server(ServerMessage::Reply {
                id: 230,
                ok: Some(Done::ServerDefaults {
                    defaults: server_defaults(),
                }),
                error: None,
            }),
        ),
        (
            "reply_server_defaults_linked_machines",
            Sample::Server(ServerMessage::Reply {
                id: 234,
                ok: Some(Done::ServerDefaults {
                    defaults: crate::settings::ServerDefaults {
                        linked_machines: true,
                        ..server_defaults()
                    },
                }),
                error: None,
            }),
        ),
        (
            "reply_server_defaults_titles_off",
            Sample::Server(ServerMessage::Reply {
                id: 235,
                ok: Some(Done::ServerDefaults {
                    defaults: crate::settings::ServerDefaults {
                        auto_title: false,
                        ..server_defaults()
                    },
                }),
                error: None,
            }),
        ),
        (
            "reply_server_defaults_keep_awake_off",
            Sample::Server(ServerMessage::Reply {
                id: 238,
                ok: Some(Done::ServerDefaults {
                    defaults: crate::settings::ServerDefaults {
                        keep_awake: false,
                        ..server_defaults()
                    },
                }),
                error: None,
            }),
        ),
        (
            "command_list_commands",
            command(
                236,
                Op::ListCommands {
                    provider: Provider::Codex,
                    cwd: "/src/ferrite".into(),
                },
            ),
        ),
        (
            "reply_commands",
            Sample::Server(ServerMessage::Reply {
                id: 236,
                ok: Some(Done::Commands {
                    commands: vec![WireCommand {
                        name: "review".into(),
                        description: "Review the diff".into(),
                        path: Some("/src/ferrite/.codex/skills/review/SKILL.md".into()),
                        source: Some(crate::CommandSource::Skill),
                    }],
                }),
                error: None,
            }),
        ),
        ("command_list_sessions", command(237, Op::ListSessions { cap: 200 })),
        ("command_usage_history", command(239, Op::UsageHistory)),
        (
            "reply_usage_history",
            Sample::Server(ServerMessage::Reply {
                id: 239,
                ok: Some(Done::UsageHistory {
                    history: UsageHistory {
                        spent: vec![
                            Spent {
                                at: 1_764_000_000,
                                kind: Kind {
                                    provider: Provider::Claude,
                                    model: "claude-opus-5-6".into(),
                                    speed: Speed::Standard,
                                    long: false,
                                },
                                tokens: Tokens { input: 12, cached: 90_000, written: 400, written_long: 1_800, output: 640 },
                            },
                            Spent {
                                at: 1_764_001_800,
                                kind: Kind {
                                    provider: Provider::Codex,
                                    model: "gpt-6.3-astra".into(),
                                    speed: Speed::Fast,
                                    long: true,
                                },
                                tokens: Tokens { input: 300_000, output: 90, ..Default::default() },
                            },
                        ],
                        unread: 3,
                        reading: true,
                        origin: 7,
                    },
                }),
                error: None,
            }),
        ),
        (
            "command_read_transcript",
            command(238, Op::ReadTranscript { thread: ThreadId::new(4) }),
        ),
        (
            "reply_sessions",
            Sample::Server(ServerMessage::Reply {
                id: 237,
                ok: Some(Done::Sessions {
                    sessions: vec![
                        WireSession {
                            provider: Provider::Claude,
                            path: "/srv/me/.claude/projects/-src-ferrite/aaaa.jsonl".into(),
                            modified_ms: Some(1_764_000_000_000),
                            title: Some("Fix the parser".into()),
                            cwd: Some("/src/ferrite".into()),
                            session_id: Some("aaaa".into()),
                        },
                        WireSession {
                            provider: Provider::Codex,
                            path: "/srv/me/.codex/sessions/2026/11/24/rollout-bbbb.jsonl".into(),
                            modified_ms: None,
                            title: None,
                            cwd: None,
                            session_id: None,
                        },
                    ],
                    roots: vec![
                        "/srv/me/.claude/projects".into(),
                        "/srv/me/.codex/sessions".into(),
                    ],
                }),
                error: None,
            }),
        ),
        (
            "reply_clis",
            Sample::Server(ServerMessage::Reply {
                id: 232,
                ok: Some(Done::Clis {
                    clis: vec![CliReport {
                        provider: crate::provider::Provider::Claude,
                        binary: Some(CliBinary {
                            version: "2.1.259".into(),
                            path: "/opt/box/bin/claude".into(),
                        }),
                        status: Some(CliStatus::UpToDate {
                            current: "2.1.259".into(),
                        }),
                    }],
                }),
                error: None,
            }),
        ),
        (
            "reply_cli_updated",
            Sample::Server(ServerMessage::Reply {
                id: 233,
                ok: Some(Done::CliUpdated {
                    provider: crate::provider::Provider::Codex,
                    binary: CliBinary {
                        version: "0.160.0".into(),
                        path: "/opt/box/bin/codex".into(),
                    },
                }),
                error: None,
            }),
        ),
        (
            "command_sign_in_status",
            command(
                240,
                Op::SignIn {
                    provider: Provider::Claude,
                    step: SignInStep::Status,
                },
            ),
        ),
        (
            "command_sign_in_start",
            command(
                241,
                Op::SignIn {
                    provider: Provider::Codex,
                    step: SignInStep::Start,
                },
            ),
        ),
        (
            "command_sign_in_finish",
            command(
                242,
                Op::SignIn {
                    provider: Provider::Codex,
                    step: SignInStep::Finish { code: None },
                },
            ),
        ),
        (
            "command_sign_in_finish_code",
            command(
                243,
                Op::SignIn {
                    provider: Provider::Claude,
                    step: SignInStep::Finish {
                        code: Some(Withheld::new("pasted-code#state")),
                    },
                },
            ),
        ),
        (
            "command_sign_in_cancel",
            command(
                244,
                Op::SignIn {
                    provider: Provider::Claude,
                    step: SignInStep::Cancel,
                },
            ),
        ),
        (
            "reply_sign_in_status",
            Sample::Server(ServerMessage::Reply {
                id: 240,
                ok: Some(Done::SignInStatus {
                    provider: Provider::Claude,
                    signed_in: Some(false),
                }),
                error: None,
            }),
        ),
        (
            "reply_sign_in_status_unknown",
            Sample::Server(ServerMessage::Reply {
                id: 240,
                ok: Some(Done::SignInStatus {
                    provider: Provider::Codex,
                    signed_in: None,
                }),
                error: None,
            }),
        ),
        (
            "reply_sign_in_page_paste",
            Sample::Server(ServerMessage::Reply {
                id: 241,
                ok: Some(Done::SignInPage {
                    provider: Provider::Claude,
                    url: "https://claude.ai/oauth/authorize?state=abc".into(),
                    user_code: None,
                    paste: true,
                }),
                error: None,
            }),
        ),
        (
            "reply_sign_in_page_user_code",
            Sample::Server(ServerMessage::Reply {
                id: 241,
                ok: Some(Done::SignInPage {
                    provider: Provider::Codex,
                    url: "https://auth.openai.com/codex/device".into(),
                    user_code: Some(Withheld::new("WXYZ-12345")),
                    paste: false,
                }),
                error: None,
            }),
        ),
        (
            "reply_signed_in",
            Sample::Server(ServerMessage::Reply {
                id: 242,
                ok: Some(Done::SignedIn {
                    provider: Provider::Codex,
                }),
                error: None,
            }),
        ),
        (
            "reply_code_refused",
            Sample::Server(ServerMessage::Reply {
                id: 242,
                ok: Some(Done::CodeRefused {
                    provider: Provider::Claude,
                    said: "That doesn't look like the full code.".into(),
                }),
                error: None,
            }),
        ),
        ("command_accounts_list", command(250, Op::Accounts { step: AccountsStep::List })),
        ("command_accounts_start", command(251, Op::Accounts { step: AccountsStep::Start { name: None } })),
        (
            "command_accounts_start_named",
            command(
                251,
                Op::Accounts {
                    step: AccountsStep::Start {
                        name: Some("Work Max".into()),
                    },
                },
            ),
        ),
        (
            "command_accounts_finish",
            command(
                252,
                Op::Accounts {
                    step: AccountsStep::Finish {
                        code: Withheld::new("pasted-code#state"),
                    },
                },
            ),
        ),
        ("command_accounts_cancel", command(253, Op::Accounts { step: AccountsStep::Cancel })),
        (
            "command_accounts_take",
            command(
                254,
                Op::Accounts {
                    step: AccountsStep::Take {
                        id: crate::account::AccountId::new("work"),
                    },
                },
            ),
        ),
        (
            "command_accounts_put",
            command(
                255,
                Op::Accounts {
                    step: AccountsStep::Put {
                        id: crate::account::AccountId::new("work"),
                        provider: Provider::Claude,
                        label: crate::account::AccountLabel {
                            name: Some("work@example.com".into()),
                            plan: Some("Max".into()),
                        },
                        made_ms: 1_796_000_000_000,
                        token: Withheld::new("not-a-real-token"),
                        changed_ms: None,
                        endpoint: None,
                    },
                },
            ),
        ),
        (
            "command_accounts_remove",
            command(
                256,
                Op::Accounts {
                    step: AccountsStep::Remove {
                        id: crate::account::AccountId::new("work"),
                        changed_ms: None,
                    },
                },
            ),
        ),
        (
            "reply_held_accounts",
            Sample::Server(ServerMessage::Reply {
                id: 250,
                ok: Some(Done::HeldAccounts {
                    accounts: vec![held_wire_account()],
                    active: vec![],
                    endpoints: vec![],
                }),
                error: None,
            }),
        ),
        (
            "reply_account_added",
            Sample::Server(ServerMessage::Reply {
                id: 252,
                ok: Some(Done::AccountAdded {
                    account: held_wire_account(),
                }),
                error: None,
            }),
        ),
        (
            "reply_account_token",
            Sample::Server(ServerMessage::Reply {
                id: 254,
                ok: Some(Done::AccountToken {
                    id: crate::account::AccountId::new("work"),
                    token: Withheld::new("not-a-real-token"),
                }),
                error: None,
            }),
        ),
        (
            "held_accounts",
            Sample::Server(ServerMessage::HeldAccounts {
                accounts: vec![held_wire_account()],
                active: vec![],
                removed: None,
                endpoints: vec![],
            }),
        ),
        (
            "held_accounts_active",
            Sample::Server(ServerMessage::HeldAccounts {
                accounts: vec![held_wire_account()],
                active: vec![WireActiveAccount {
                    provider: Provider::Claude,
                    account: held_account(),
                    set_ms: None,
                }],
                removed: None,
                endpoints: vec![],
            }),
        ),
        (
            "command_accounts_activate",
            command(
                257,
                Op::Accounts {
                    step: AccountsStep::Activate {
                        provider: Provider::Claude,
                        account: held_account(),
                        set_ms: None,
                    },
                },
            ),
        ),
        (
            "command_accounts_activate_cli",
            command(
                258,
                Op::Accounts {
                    step: AccountsStep::Activate {
                        provider: Provider::Claude,
                        account: WireAccount::Cli,
                        set_ms: None,
                    },
                },
            ),
        ),
        (
            "held_accounts_shared",
            Sample::Server(ServerMessage::HeldAccounts {
                accounts: vec![WireHeldAccount {
                    changed_ms: Some(1_796_000_000_500),
                    ..held_wire_account()
                }],
                active: vec![WireActiveAccount {
                    provider: Provider::Claude,
                    account: WireAccount::Cli,
                    set_ms: Some(1_796_000_001_000),
                }],
                removed: Some(vec![WireRemovedAccount {
                    id: crate::account::AccountId::new("home"),
                    changed_ms: 1_796_000_002_000,
                }]),
                endpoints: vec![],
            }),
        ),
        (
            "command_accounts_connect",
            command(
                290,
                Op::Accounts {
                    step: AccountsStep::Connect {
                        name: "Studio GPU".into(),
                        address: "http://100.64.0.7:8080".into(),
                        key: Some(Withheld::new("not-a-real-key")),
                        context: Some(65_536),
                        hosting: Some(WireHosting {
                            slots: Some(1),
                            start: Some("qwen4 start".into()),
                            stop: Some("qwen4 stop".into()),
                            idle_minutes: Some(15),
                            unloads: false,
                        }),
                    },
                },
            ),
        ),
        (
            "command_accounts_connect_keyless",
            command(
                291,
                Op::Accounts {
                    step: AccountsStep::Connect {
                        name: "gpu".into(),
                        address: "http://127.0.0.1:8080".into(),
                        key: None,
                        context: None,
                        hosting: None,
                    },
                },
            ),
        ),
        (
            "command_accounts_refresh",
            command(
                292,
                Op::Accounts {
                    step: AccountsStep::Refresh {
                        id: crate::account::AccountId::new("gpu"),
                    },
                },
            ),
        ),
        (
            "command_accounts_edit",
            command(
                294,
                Op::Accounts {
                    step: AccountsStep::Edit {
                        id: crate::account::AccountId::new("gpu"),
                        address: "http://127.0.0.1:8080".into(),
                        key: None,
                        context: Some(65_536),
                        hosting: WireHosting {
                            slots: Some(1),
                            ..WireHosting::default()
                        },
                    },
                },
            ),
        ),
        (
            "command_accounts_edit_unloads",
            command(
                296,
                Op::Accounts {
                    step: AccountsStep::Edit {
                        id: crate::account::AccountId::new("gpu"),
                        address: "http://127.0.0.1:8095".into(),
                        key: None,
                        context: None,
                        hosting: WireHosting {
                            idle_minutes: Some(10),
                            unloads: true,
                            ..WireHosting::default()
                        },
                    },
                },
            ),
        ),
        (
            "command_accounts_put_endpoint",
            command(
                293,
                Op::Accounts {
                    step: AccountsStep::Put {
                        id: crate::account::AccountId::new("gpu"),
                        provider: Provider::Claude,
                        label: Default::default(),
                        made_ms: 1_796_000_000_000,
                        token: Withheld::new("not-a-real-key"),
                        changed_ms: Some(1_796_000_000_500),
                        endpoint: Some(held_wire_endpoint().endpoint),
                    },
                },
            ),
        ),
        (
            "reply_endpoint",
            Sample::Server(ServerMessage::Reply {
                id: 290,
                ok: Some(Done::Endpoint {
                    endpoint: hosted_wire_endpoint(),
                }),
                error: None,
            }),
        ),
        (
            "reply_endpoint_reported",
            Sample::Server(ServerMessage::Reply {
                id: 290,
                ok: Some(Done::Endpoint {
                    endpoint: WireHeldEndpoint {
                        reported: Some(WireReported {
                            kind: None,
                            context: Some(131_072),
                            slots: Some(1),
                            unloads: false,
                        }),
                        ..hosted_wire_endpoint()
                    },
                }),
                error: None,
            }),
        ),
        (
            "reply_endpoint_reported_kind",
            Sample::Server(ServerMessage::Reply {
                id: 290,
                ok: Some(Done::Endpoint {
                    endpoint: WireHeldEndpoint {
                        reported: Some(WireReported {
                            kind: Some(crate::endpoint::Kind::LlamaCpp),
                            context: Some(131_072),
                            slots: Some(1),
                            unloads: false,
                        }),
                        ..hosted_wire_endpoint()
                    },
                }),
                error: None,
            }),
        ),
        (
            "reply_endpoint_reported_unloads",
            Sample::Server(ServerMessage::Reply {
                id: 290,
                ok: Some(Done::Endpoint {
                    endpoint: WireHeldEndpoint {
                        hosting: Some(WireHosting {
                            idle_minutes: Some(10),
                            unloads: true,
                            ..WireHosting::default()
                        }),
                        reported: Some(WireReported {
                            kind: Some(crate::endpoint::Kind::PolyStrata),
                            context: Some(131_072),
                            slots: Some(1),
                            unloads: true,
                        }),
                        ..held_wire_endpoint()
                    },
                }),
                error: None,
            }),
        ),
        (
            "command_accounts_whose",
            command(
                295,
                Op::Accounts {
                    step: AccountsStep::Whose {
                        address: "http://100.64.0.7:8080".into(),
                    },
                },
            ),
        ),
        (
            "reply_whose",
            Sample::Server(ServerMessage::Reply {
                id: 295,
                ok: Some(Done::Whose {
                    whose: crate::endpoint::Whose::Here,
                }),
                error: None,
            }),
        ),
        (
            "command_accounts_find",
            command(297, Op::Accounts { step: AccountsStep::Find }),
        ),
        (
            "reply_servers_found",
            Sample::Server(ServerMessage::Reply {
                id: 297,
                ok: Some(Done::ServersFound {
                    servers: vec![
                        crate::endpoint::Found {
                            address: crate::endpoint::Address::parse("http://127.0.0.1:8095").unwrap(),
                            kind: Some(crate::endpoint::Kind::PolyStrata),
                            models: vec![],
                            context: Some(131_072),
                            slots: None,
                            keyed: true,
                            unloads: true,
                        },
                        crate::endpoint::Found {
                            address: crate::endpoint::Address::parse("http://127.0.0.1:11434").unwrap(),
                            kind: Some(crate::endpoint::Kind::Ollama),
                            models: vec!["qwen4:latest".into()],
                            context: None,
                            slots: None,
                            keyed: false,
                            unloads: true,
                        },
                        crate::endpoint::Found {
                            address: crate::endpoint::Address::parse("http://[::1]:9000").unwrap(),
                            kind: None,
                            models: vec!["coder".into()],
                            context: Some(32_768),
                            slots: std::num::NonZeroU32::new(2),
                            keyed: false,
                            unloads: false,
                        },
                    ],
                }),
                error: None,
            }),
        ),
        (
            "reply_held_accounts_endpoints",
            Sample::Server(ServerMessage::Reply {
                id: 250,
                ok: Some(Done::HeldAccounts {
                    accounts: vec![held_wire_account()],
                    active: vec![],
                    endpoints: vec![hosted_wire_endpoint()],
                }),
                error: None,
            }),
        ),
        (
            "held_accounts_endpoints",
            Sample::Server(ServerMessage::HeldAccounts {
                accounts: vec![held_wire_account()],
                active: vec![],
                removed: Some(vec![]),
                endpoints: vec![held_wire_endpoint()],
            }),
        ),
        (
            "held_accounts_endpoints_resting",
            Sample::Server(ServerMessage::HeldAccounts {
                accounts: vec![],
                active: vec![],
                removed: Some(vec![]),
                endpoints: vec![
                    WireHeldEndpoint {
                        resting: Some(crate::endpoint::Resting::Due { at_ms: 1_796_000_600_000 }),
                        ..hosted_wire_endpoint()
                    },
                    WireHeldEndpoint {
                        id: crate::account::AccountId::new("studio"),
                        resting: Some(crate::endpoint::Resting::InUse),
                        ..hosted_wire_endpoint()
                    },
                    WireHeldEndpoint {
                        id: crate::account::AccountId::new("coder"),
                        resting: Some(crate::endpoint::Resting::Rested),
                        ..hosted_wire_endpoint()
                    },
                ],
            }),
        ),
        (
            "welcome_endpoints",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![Capability::BootstrapAccount, Capability::Endpoints],
                error: None,
                uptime_ms: Some(61_000),
                server_id: Some(ServerId::new("0123456789abcdef0123456789abcdef")),
                now_ms: Some(1_790_000_000_000),
                instance: Some("4f2c-18b0a6e1d2c3f400".into()),
                instance_uptime_ms: Some(4_000),
            }),
        ),
        (
            "welcome_gives_back",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![Capability::Endpoints, Capability::GivesBack],
                error: None,
                uptime_ms: Some(61_000),
                server_id: Some(ServerId::new("0123456789abcdef0123456789abcdef")),
                now_ms: Some(1_790_000_000_000),
                instance: Some("4f2c-18b0a6e1d2c3f400".into()),
                instance_uptime_ms: Some(4_000),
            }),
        ),
        (
            "command_accounts_put_changed",
            command(
                260,
                Op::Accounts {
                    step: AccountsStep::Put {
                        id: crate::account::AccountId::new("work"),
                        provider: Provider::Claude,
                        label: Default::default(),
                        made_ms: 1_796_000_000_000,
                        token: Withheld::new("not-a-real-token"),
                        changed_ms: Some(1_796_000_000_500),
                        endpoint: None,
                    },
                },
            ),
        ),
        (
            "command_accounts_remove_changed",
            command(
                261,
                Op::Accounts {
                    step: AccountsStep::Remove {
                        id: crate::account::AccountId::new("home"),
                        changed_ms: Some(1_796_000_002_000),
                    },
                },
            ),
        ),
        (
            "command_accounts_activate_set",
            command(
                262,
                Op::Accounts {
                    step: AccountsStep::Activate {
                        provider: Provider::Claude,
                        account: held_account(),
                        set_ms: Some(1_796_000_001_000),
                    },
                },
            ),
        ),
        (
            "command_accounts_renew",
            command(
                263,
                Op::Accounts {
                    step: AccountsStep::Renew {
                        id: crate::account::AccountId::new("work"),
                    },
                },
            ),
        ),
        ("command_accounts_read_usage", command(264, Op::Accounts { step: AccountsStep::ReadUsage })),
        (
            "command_pin_account",
            command(
                259,
                Op::PinAccount {
                    thread,
                    account: Some(held_account()),
                },
            ),
        ),
        (
            "command_pin_account_cleared",
            command(260, Op::PinAccount { thread, account: None }),
        ),
        (
            "account_expiring",
            Sample::Server(ServerMessage::AccountExpiring {
                id: crate::account::AccountId::new("work"),
                provider: Provider::Claude,
                name: Some("work@example.com".into()),
                expires_ms: 1_827_536_000_000,
                days: 14,
            }),
        ),
        (
            "command_search_files",
            command(
                24,
                Op::SearchFiles {
                    thread,
                    query: "pars".into(),
                },
            ),
        ),
        (
            "command_restart",
            command(25, Op::Restart { when: When::Idle }),
        ),
        ("command_stop", command(26, Op::Stop { when: When::Now })),
        ("command_attachment_begin", command(310, Op::Attachment { request: crate::attachment_transfer::Request::Begin { name: "shot.png".into(), size: 3 } })),
        ("command_attachment_chunk", command(311, Op::Attachment { request: crate::attachment_transfer::Request::Chunk { upload: 1, offset: 0, data: "YWJj".into() } })),
        ("command_attachment_finish", command(312, Op::Attachment { request: crate::attachment_transfer::Request::Finish { upload: 1, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into() } })),
        ("command_attachment_cancel", command(313, Op::Attachment { request: crate::attachment_transfer::Request::Cancel { upload: 1 } })),
        ("command_attachment_read", command(314, Op::Attachment { request: crate::attachment_transfer::Request::Read { path: "/store/attachments/hash/shot.png".into(), offset: 0 } })),
        ("reply_attachment_begin", Sample::Server(ServerMessage::Reply { id: 310, ok: Some(Done::Attachment { reply: crate::attachment_transfer::Reply::Begun { upload: 1 } }), error: None })),
        ("reply_attachment_chunk", Sample::Server(ServerMessage::Reply { id: 311, ok: Some(Done::Attachment { reply: crate::attachment_transfer::Reply::Written { offset: 3 } }), error: None })),
        ("reply_attachment_finish", Sample::Server(ServerMessage::Reply { id: 312, ok: Some(Done::Attachment { reply: crate::attachment_transfer::Reply::Retained(crate::attachment_transfer::Retained { path: "/store/attachments/hash/shot.png".into(), sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(), size: 3 }) }), error: None })),
        ("reply_attachment_cancel", Sample::Server(ServerMessage::Reply { id: 313, ok: Some(Done::Attachment { reply: crate::attachment_transfer::Reply::Cancelled }), error: None })),
        ("reply_attachment_read", Sample::Server(ServerMessage::Reply { id: 314, ok: Some(Done::Attachment { reply: crate::attachment_transfer::Reply::Bytes { data: "YWJj".into(), size: 3 } }), error: None })),
        ("command_tree_scan", command(320, Op::Tree { request: crate::tree::Request::Scan { root: crate::tree::Root::Path { path: "~/projects/app".into() }, skip: vec!["target".into()], after: None } })),
        ("command_tree_scan_page", command(328, Op::Tree { request: crate::tree::Request::Scan { root: crate::tree::Root::Path { path: "~/projects/app".into() }, skip: Vec::new(), after: Some("bin/run".into()) } })),
        ("command_tree_begin", command(321, Op::Tree { request: crate::tree::Request::Begin { write: 1, root: crate::tree::Root::Path { path: "~/projects/app".into() }, path: "bin/run".into(), size: 3, mode: Some(0o755) } })),
        ("command_tree_chunk", command(322, Op::Tree { request: crate::tree::Request::Chunk { write: 1, offset: 0, data: "YWJj".into() } })),
        ("command_tree_finish", command(323, Op::Tree { request: crate::tree::Request::Finish { write: 1, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into() } })),
        ("command_tree_read", command(324, Op::Tree { request: crate::tree::Request::Read { root: crate::tree::Root::Path { path: "~/projects/app".into() }, path: "bin/run".into(), offset: 0 } })),
        ("command_tree_make_dir", command(325, Op::Tree { request: crate::tree::Request::MakeDir { root: crate::tree::Root::Path { path: "~/projects/app".into() }, path: "bin".into() } })),
        ("command_tree_link", command(326, Op::Tree { request: crate::tree::Request::Link { root: crate::tree::Root::Path { path: "~/projects/app".into() }, path: "latest".into(), target: "bin/run".into() } })),
        ("command_tree_remove", command(327, Op::Tree { request: crate::tree::Request::Remove { root: crate::tree::Root::Path { path: "~/projects/app".into() }, path: "old".into() } })),
        ("reply_tree_scan", Sample::Server(ServerMessage::Reply { id: 320, ok: Some(Done::Tree { reply: crate::tree::Reply::Scanned { manifest: crate::tree::Manifest {
            entries: [
                ("bin".to_string(), crate::tree::Entry::Dir),
                ("bin/run".to_string(), crate::tree::Entry::File { size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(), mode: Some(0o755), modified: None, text: None }),
                ("latest".to_string(), crate::tree::Entry::Symlink { target: "bin/run".into() }),
            ].into_iter().collect(),
            problems: Default::default(),
            links: Default::default(),
        }, more: false } }), error: None })),
        ("reply_tree_scan_page", Sample::Server(ServerMessage::Reply { id: 328, ok: Some(Done::Tree { reply: crate::tree::Reply::Scanned { manifest: crate::tree::Manifest {
            entries: [("notes.txt".to_string(), crate::tree::Entry::File { size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(), mode: None, modified: None, text: None })].into_iter().collect(),
            problems: [("private".to_string(), "Permission denied (os error 13)".to_string())].into_iter().collect(),
            links: Default::default(),
        }, more: true } }), error: None })),
        ("command_tree_scan_setup", command(329, Op::Tree { request: crate::tree::Request::Scan { root: crate::tree::Root::FirstSetup, skip: Vec::new(), after: None } })),
        ("reply_tree_scan_setup", Sample::Server(ServerMessage::Reply { id: 329, ok: Some(Done::Tree { reply: crate::tree::Reply::Scanned { manifest: crate::tree::Manifest {
            entries: [
                (".claude/skills/shared".to_string(), crate::tree::Entry::Dir),
                (".claude/skills/shared/SKILL.md".to_string(), crate::tree::Entry::File { size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(), mode: Some(0o644), modified: Some(1_764_000_000_000), text: None }),
            ].into_iter().collect(),
            problems: Default::default(),
            links: [".claude/skills/shared".to_string()].into_iter().collect(),
        }, more: false } }), error: None })),
        ("command_tree_scan_setup_table", command(330, Op::Tree { request: crate::tree::Request::Scan { root: crate::tree::Root::Setup { table: 2 }, skip: Vec::new(), after: None } })),
        ("command_tree_link_setup", command(331, Op::Tree { request: crate::tree::Request::Link { root: crate::tree::Root::Setup { table: 2 }, path: ".claude/skills/shared".into(), target: "../../.agents/skills/shared".into() } })),
        ("command_tree_hold", command(332, Op::Tree { request: crate::tree::Request::Hold { root: crate::tree::Root::Setup { table: 3 } } })),
        ("reply_tree_busy", Sample::Server(ServerMessage::Reply { id: 332, ok: Some(Done::Tree { reply: crate::tree::Reply::Busy }), error: None })),
        ("reply_tree_scan_setup_table", Sample::Server(ServerMessage::Reply { id: 330, ok: Some(Done::Tree { reply: crate::tree::Reply::Scanned { manifest: crate::tree::Manifest {
            entries: [
                (".agents/skills/shared/SKILL.md".to_string(), crate::tree::Entry::File { size: 4, sha256: "8b0e6e6d1b11a26f4a3ad7e5d6b2d4b1c4b0b7b3c5f2a6c6e2a0f0d3f1b8d5e2".into(), mode: Some(0o644), modified: Some(1_764_000_000_000), text: Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()) }),
                (".claude/settings.json#enabledPlugins/pstack@cursor-plugins".to_string(), crate::tree::Entry::File { size: 4, sha256: "b5bea41b6c623f7c09f1bf24dcae58ebab3c0cdd90ad966bc43a45b44867e12b".into(), mode: None, modified: Some(1_764_000_000_000), text: None }),
                (".claude/skills/shared".to_string(), crate::tree::Entry::Symlink { target: "../../.agents/skills/shared".into() }),
            ].into_iter().collect(),
            problems: [(".claude/plugins/pstack@cursor-plugins".to_string(), "Plugin \"pstack\" not found in marketplace \"cursor-plugins\".".to_string())].into_iter().collect(),
            links: Default::default(),
        }, more: false } }), error: None })),
        ("reply_tree_chunk", Sample::Server(ServerMessage::Reply { id: 322, ok: Some(Done::Tree { reply: crate::tree::Reply::Written { offset: 3 } }), error: None })),
        ("reply_tree_read", Sample::Server(ServerMessage::Reply { id: 324, ok: Some(Done::Tree { reply: crate::tree::Reply::Bytes { data: "YWJj".into(), size: 3 } }), error: None })),
        ("reply_tree_done", Sample::Server(ServerMessage::Reply { id: 325, ok: Some(Done::Tree { reply: crate::tree::Reply::Done }), error: None })),
        ("reply_tree_unchanged", Sample::Server(ServerMessage::Reply { id: 327, ok: Some(Done::Tree { reply: crate::tree::Reply::Unchanged }), error: None })),
        ("reply_tree_unmade", Sample::Server(ServerMessage::Reply { id: 326, ok: Some(Done::Tree { reply: crate::tree::Reply::Unmade(crate::tree::Refusal::LeadsOut) }), error: None })),
        ("reply_tree_unmade_failed", Sample::Server(ServerMessage::Reply { id: 325, ok: Some(Done::Tree { reply: crate::tree::Reply::Unmade(crate::tree::Refusal::Failed { error: "Access is denied. (os error 5)".into() }) }), error: None })),
        ("command_changes_read", command(315, Op::Changes { request: crate::changes::Request::Read { root: "/workspace".into(), scope: crate::changes::Scope::Against("main".into()) } })),
        ("command_changes_stage", command(316, Op::Changes { request: crate::changes::Request::SetStaged { root: "/workspace".into(), path: "a.rs".into(), staged: true } })),
        ("reply_changes_read", Sample::Server(ServerMessage::Reply { id: 315, ok: Some(Done::Changes { reply: crate::changes::Reply::Read { files: vec![], branches: vec!["main".into()], staged: vec!["a.rs".into()], revision: None } }), error: None })),
        ("command_changes_revision", command(317, Op::Changes { request: crate::changes::Request::Revision { root: "/workspace".into() } })),
        ("reply_changes_read_revision", Sample::Server(ServerMessage::Reply { id: 318, ok: Some(Done::Changes { reply: crate::changes::Reply::Read { files: vec![], branches: vec![], staged: vec![], revision: Some("1766400000000000000".into()) } }), error: None })),
        ("reply_changes_revision", Sample::Server(ServerMessage::Reply { id: 317, ok: Some(Done::Changes { reply: crate::changes::Reply::Revision { revision: Some("1766400000000000000".into()) } }), error: None })),
        ("command_search_find", command(319, Op::Search { request: crate::search::Request::Find { query: "port forward".into() } })),
        ("command_search_around", command(320, Op::Search { request: crate::search::Request::Around { thread: ThreadId::new(12), at: 4096 } })),
        ("reply_search_found", Sample::Server(ServerMessage::Reply { id: 319, ok: Some(Done::Search { reply: crate::search::Reply::Found(crate::search::Found {
            hits: vec![crate::search::Hit { thread: ThreadId::new(12), at: 4096, who: crate::search::Who::Agent, line: "the port forward stays open".into(), said_ms: Some(1766400000000), together: true }],
            total: 7,
        }) }), error: None })),
        ("reply_search_around", Sample::Server(ServerMessage::Reply { id: 320, ok: Some(Done::Search { reply: crate::search::Reply::Around { passage: Some(crate::search::Passage {
            records: vec![WireRecord::Known(Box::new(LogRecord::of(&Input::Prompt("keep the port forward open".into()), None).unwrap()))],
            message: 0..1,
            earlier: true,
            later: false,
        }) } }), error: None })),
        ("reply_search_gone", Sample::Server(ServerMessage::Reply { id: 321, ok: Some(Done::Search { reply: crate::search::Reply::Around { passage: None } }), error: None })),
        ("reply_changes_stage", Sample::Server(ServerMessage::Reply { id: 316, ok: Some(Done::Changes { reply: crate::changes::Reply::Staged }), error: None })),
        ("command_file_operation_read", command(301, Op::FileOperation {
            request: crate::file_operations::Request::Read { root: "/workspace".into(), path: "/workspace/main.rs".into() },
        })),
        ("command_file_operation_write", command(302, Op::FileOperation {
            request: crate::file_operations::Request::Write { root: "/workspace".into(), path: "/workspace/main.rs".into(), text: "edited".into(), expected: Some(crate::file_operations::fingerprint(b"original")) },
        })),
        ("command_file_operation_snapshot", command(303, Op::FileOperation {
            request: crate::file_operations::Request::Snapshot { root: "/workspace".into(), directories: vec!["/workspace".into()], search: true },
        })),
        (
            "command_list_dir",
            command(
                38,
                Op::ListDir {
                    path: "~/src".into(),
                },
            ),
        ),
        ("command_list_repo", command(39, Op::ListRepo { project })),
        ("command_repositories", command(41, Op::Repositories)),
        ("command_machine_load", command(42, Op::MachineLoad)),
        (
            "command_review_diff",
            command(
                40,
                Op::ReviewDiff {
                    path: "/home/me/src/ferrite".into(),
                    scope: WireScope::Uncommitted,
                    commit: None,
                },
            ),
        ),
        (
            "command_review_diff_commit",
            command(
                41,
                Op::ReviewDiff {
                    path: "/home/me/src/ferrite".into(),
                    scope: WireScope::Commit,
                    commit: Some("9a31c76e0d4b5f1a2c3d4e5f60718293a4b5c6d7".into()),
                },
            ),
        ),
        (
            "command_review_read_commits",
            command(
                47,
                Op::ReviewRead {
                    path: "/home/me/src/ferrite".into(),
                    scope: WireScope::Commit,
                    commit: Some("9a31c76e0d4b5f1a2c3d4e5f60718293a4b5c6d7".into()),
                    since: Some("1f2e3d4c5b6a79880716253443526170f8e9dacb".into()),
                },
            ),
        ),
        (
            "command_list_commits",
            command(
                42,
                Op::ListCommits {
                    path: "/home/me/src/ferrite".into(),
                },
            ),
        ),
        (
            "command_review_read_last_turn",
            command(
                43,
                Op::ReviewRead {
                    path: "/home/me/src/ferrite".into(),
                    scope: WireScope::LastTurn,
                    commit: None,
                    since: None,
                },
            ),
        ),
        (
            "command_search_repo",
            command(
                44,
                Op::SearchRepo {
                    path: "/home/me/src/ferrite".into(),
                    query: "pars".into(),
                },
            ),
        ),
        (
            "command_read_file",
            command(
                45,
                Op::ReadFile {
                    path: "/home/me/src/ferrite".into(),
                    file: "docs/adr/0021-review-slot.md".into(),
                },
            ),
        ),
        (
            "command_review_pull_request",
            command(
                46,
                Op::ReviewPullRequest {
                    path: "/home/me/src/ferrite".into(),
                    number: None,
                    url: None,
                },
            ),
        ),
        (
            "command_write_pull_request_merge",
            command(
                47,
                Op::WritePullRequest {
                    path: "/home/me/src/ferrite".into(),
                    url: "https://github.com/o/r/pull/118".into(),
                    write: PrWrite::Merge {
                        method: MergeMethod::Squash,
                        auto: true,
                        head: "9f3c1e07".into(),
                    },
                },
            ),
        ),
        (
            "command_write_pull_request_close",
            command(
                47,
                Op::WritePullRequest {
                    path: "/home/me/src/ferrite".into(),
                    url: "https://github.com/o/r/pull/118".into(),
                    write: PrWrite::Close,
                },
            ),
        ),
        (
            "command_write_pull_request_review",
            command(
                47,
                Op::WritePullRequest {
                    path: "/home/me/src/ferrite".into(),
                    url: "https://github.com/o/r/pull/118".into(),
                    write: PrWrite::Review {
                        verdict: Verdict::RequestChanges,
                        body: "One question.".into(),
                    },
                },
            ),
        ),
        (
            "command_write_pull_request_reply",
            command(
                47,
                Op::WritePullRequest {
                    path: "/home/me/src/ferrite".into(),
                    url: "https://github.com/o/r/pull/118".into(),
                    write: PrWrite::Reply {
                        thread: "PRRT_1".into(),
                        body: "Fixed.".into(),
                    },
                },
            ),
        ),
        (
            "command_read_check_log",
            command(
                47,
                Op::ReadCheckLog {
                    path: "/home/me/src/ferrite".into(),
                    url: "https://github.com/o/r/actions/runs/12/job/345".into(),
                },
            ),
        ),
        (
            "command_list_files",
            command(
                48,
                Op::ListFiles {
                    path: "/home/me/src/ferrite".into(),
                },
            ),
        ),
        (
            "command_list_bases",
            command(
                49,
                Op::ListBases {
                    path: "/home/me/src/ferrite".into(),
                },
            ),
        ),
        (
            "command_pick_base",
            command(
                50,
                Op::PickBase {
                    path: "/home/me/src/ferrite".into(),
                    base: "develop".into(),
                },
            ),
        ),
        (
            "command_pull_request",
            command(
                43,
                Op::PullRequest {
                    path: "/home/me/src/ferrite".into(),
                },
            ),
        ),
        (
            "welcome",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![],
                error: None,
                uptime_ms: None,
                server_id: None,
                now_ms: None,
                instance: None,
                instance_uptime_ms: None,
            }),
        ),
        (
            "welcome_uptime",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![],
                error: None,
                uptime_ms: Some(61_000),
                server_id: None,
                now_ms: None,
                instance: None,
                instance_uptime_ms: None,
            }),
        ),
        (
            "welcome_server_id",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![],
                error: None,
                uptime_ms: Some(61_000),
                server_id: Some(ServerId::new("0123456789abcdef0123456789abcdef")),
                now_ms: Some(1_790_000_000_000),
                instance: None,
                instance_uptime_ms: None,
            }),
        ),
        (
            "snapshot",
            Sample::Server(ServerMessage::Snapshot(Snapshot {
                boot_id: "b-1".into(),
                revision: 7,
                threads: vec![state()],
                roster: SharedRoster {
                    open: vec![thread],
                    parked: vec![ThreadId::new(2)],
                },
                decisions: vec![PendingEntry {
                    thread,
                    subject: None,
                    handle: handle(),
                    decision: decision(),
                }],
                groups: Some(json!({"groups": [], "version": 1})),
                registry: None,
                notices: Some(vec![WireNotice::Finished {
                    id: 1,
                    thread,
                    outcome: WireOutcome::Completed,
                    at_ms: 1_760_000_000_000,
                    read: false,
                }]),
                providers: Some(vec![ProviderState {
                    provider: Provider::Claude,
                    live_sessions: 1,
                    models: vec![],
                    limits: Some(crate::RateLimits::from([crate::RateLimitWindow::new(crate::LimitWindow::five_hour(), 0.5, Some(1_760_003_600))])),
                    accounts: vec![],
                }]),
                parked: None,
                digests: None,
                factory: None,
            })),
        ),
        (
            "snapshot_digests",
            Sample::Server(ServerMessage::Snapshot(Snapshot {
                boot_id: "b-1".into(),
                revision: 7,
                threads: vec![state()],
                roster: SharedRoster {
                    open: vec![thread],
                    parked: vec![],
                },
                decisions: vec![],
                groups: None,
                registry: None,
                notices: None,
                providers: None,
                parked: None,
                digests: Some(vec![ThreadDigest {
                    thread,
                    digest: digest(),
                }]),
                factory: None,
            })),
        ),
        (
            "snapshot_parked",
            Sample::Server(ServerMessage::Snapshot(Snapshot {
                boot_id: "b-1".into(),
                revision: 7,
                threads: vec![],
                roster: SharedRoster {
                    open: vec![],
                    parked: vec![ThreadId::new(2)],
                },
                decisions: vec![],
                groups: None,
                registry: None,
                notices: None,
                providers: None,
                parked: Some(vec![parked_row()]),
                digests: None,
                factory: None,
            })),
        ),
        (
            "history",
            Sample::Server(ServerMessage::History {
                thread,
                after: 0,
                inputs: vec![
                    WireInput::Replay(record(Input::Prompt("fix the parser".into()))),
                    WireInput::Replay(record(Input::Event(SessionEvent::TextDelta {
                        text: "On it.".into(),
                    }))),
                ],
            }),
        ),
        (
            "history_end",
            Sample::Server(ServerMessage::HistoryEnd {
                thread,
                seq: 41,
                live: vec![
                    WireInput::Live(Live::Connect { generation: 3 }),
                    WireInput::Live(Live::DecisionRequested {
                        decision: decision(),
                    }),
                ],
            }),
        ),
        (
            "decision",
            Sample::Server(ServerMessage::Decision {
                thread,
                subject: Some(WireSubject::Main),
                handle: handle(),
                decision: question_decision(),
            }),
        ),
        (
            "decision_closed",
            Sample::Server(ServerMessage::DecisionClosed {
                thread,
                handle: handle(),
                by: ClosedBy::Answered { client: 2 },
            }),
        ),
        (
            "decision_closed_restart",
            Sample::Server(ServerMessage::DecisionClosed {
                thread,
                handle: handle(),
                by: ClosedBy::ServerRestart,
            }),
        ),
        (
            "reply_ok",
            Sample::Server(ServerMessage::Reply {
                id: 1,
                ok: Some(Done::Thread { thread }),
                error: None,
            }),
        ),
        (
            "reply_files",
            Sample::Server(ServerMessage::Reply {
                id: 24,
                ok: Some(Done::Files {
                    files: vec![WireFile {
                        path: "src/parser.rs".into(),
                        is_directory: false,
                        matched: vec![4, 5, 6, 7],
                    }],
                }),
                error: None,
            }),
        ),
        ("reply_file_operation_text", Sample::Server(ServerMessage::Reply {
            id: 301, ok: Some(Done::FileOperation { reply: crate::file_operations::Reply::Text { text: "original".into(), fingerprint: crate::file_operations::fingerprint(b"original") } }), error: None,
        })),
        ("reply_file_operation_written", Sample::Server(ServerMessage::Reply {
            id: 302, ok: Some(Done::FileOperation { reply: crate::file_operations::Reply::Written { fingerprint: crate::file_operations::fingerprint(b"edited") } }), error: None,
        })),
        ("reply_file_operation_conflict", Sample::Server(ServerMessage::Reply {
            id: 303, ok: Some(Done::FileOperation { reply: crate::file_operations::Reply::Conflict }), error: None,
        })),
        ("reply_file_operation_binary", Sample::Server(ServerMessage::Reply {
            id: 304, ok: Some(Done::FileOperation { reply: crate::file_operations::Reply::Binary }), error: None,
        })),
        ("reply_file_operation_snapshot", Sample::Server(ServerMessage::Reply {
            id: 305, ok: Some(Done::FileOperation { reply: crate::file_operations::Reply::Snapshot(crate::file_operations::Snapshot::default()) }), error: None,
        })),
        (
            "reply_listing",
            Sample::Server(ServerMessage::Reply {
                id: 38,
                ok: Some(Done::Listing {
                    path: "/home/me/src".into(),
                    entries: vec![
                        WireEntry {
                            name: "ferrite".into(),
                            directory: true,
                        },
                        WireEntry {
                            name: "notes.md".into(),
                            directory: false,
                        },
                    ],
                }),
                error: None,
            }),
        ),
        (
            "reply_repo_listing",
            Sample::Server(ServerMessage::Reply {
                id: 39,
                ok: Some(Done::RepoListing {
                    checked_out: Some("main".into()),
                    worktrees: vec![
                        WireWorktree {
                            path: "/home/me/src/ferrite/.worktrees/fix".into(),
                            branch: Some("fix".into()),
                        },
                        WireWorktree {
                            path: "/home/me/src/ferrite/.worktrees/bisect".into(),
                            branch: None,
                        },
                    ],
                    branches: vec!["main".into(), "fix".into()],
                }),
                error: None,
            }),
        ),
        (
            "reply_repositories",
            Sample::Server(ServerMessage::Reply {
                id: 41,
                ok: Some(Done::Repositories {
                    projects: vec![WireRepository {
                        project,
                        repository: "github.com/acme/app".into(),
                    }],
                }),
                error: None,
            }),
        ),
        (
            "reply_machine_load",
            Sample::Server(ServerMessage::Reply {
                id: 42,
                ok: Some(Done::MachineLoad { load: machine_load() }),
                error: None,
            }),
        ),
        (
            "reply_diff",
            Sample::Server(ServerMessage::Reply {
                id: 40,
                ok: Some(Done::Diff {
                    text: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-one\n+two\n"
                        .into(),
                }),
                error: None,
            }),
        ),
        (
            "reply_commits",
            Sample::Server(ServerMessage::Reply {
                id: 42,
                ok: Some(Done::Commits {
                    commits: vec![WireCommit {
                        id: "9a31c76e0d4b5f1a2c3d4e5f60718293a4b5c6d7".into(),
                        subject: "Clippy: the Herdr lanes' mechanical warnings".into(),
                        author: None,
                        time: None,
                    }],
                }),
                error: None,
            }),
        ),
        (
            "reply_commits_author",
            Sample::Server(ServerMessage::Reply {
                id: 42,
                ok: Some(Done::Commits {
                    commits: vec![WireCommit {
                        id: "9a31c76e0d4b5f1a2c3d4e5f60718293a4b5c6d7".into(),
                        subject: "Review: the vendored core".into(),
                        author: Some("Joseph".into()),
                        time: Some(1_792_000_000),
                    }],
                }),
                error: None,
            }),
        ),
        (
            "reply_review",
            Sample::Server(ServerMessage::Reply {
                id: 40,
                ok: Some(Done::Review {
                    files: vec![
                        WireReviewFile {
                            path: "src/a.rs".into(),
                            change: WireChange::Modified,
                            previous_path: None,
                            additions: 1,
                            deletions: 1,
                            old: Some("one\n".into()),
                            new: Some("two\n".into()),
                            notice: None,
                        },
                        WireReviewFile {
                            path: "logo.png".into(),
                            change: WireChange::Renamed,
                            previous_path: Some("old.png".into()),
                            additions: 0,
                            deletions: 0,
                            old: None,
                            new: None,
                            notice: Some(WireFileNotice::Binary),
                        },
                    ],
                }),
                error: None,
            }),
        ),
        (
            "reply_found",
            Sample::Server(ServerMessage::Reply {
                id: 44,
                ok: Some(Done::Found {
                    files: vec![WireFileHit {
                        path: "src/parse.rs".into(),
                        spans: vec![(4, 8)],
                    }],
                    code: vec![WireCodeHit {
                        path: "src/lib.rs".into(),
                        line: 12,
                        text: "mod parse;".into(),
                        spans: vec![(4, 8)],
                    }],
                    file_total: 1,
                    code_more: false,
                }),
                error: None,
            }),
        ),
        (
            "reply_all_files",
            Sample::Server(ServerMessage::Reply {
                id: 48,
                ok: Some(Done::AllFiles {
                    entries: vec![
                        WireTreeEntry {
                            path: "src/lib.rs".into(),
                            ignored: false,
                            dir: false,
                        },
                        WireTreeEntry {
                            path: "target".into(),
                            ignored: true,
                            dir: true,
                        },
                    ],
                }),
                error: None,
            }),
        ),
        (
            "reply_bases",
            Sample::Server(ServerMessage::Reply {
                id: 49,
                ok: Some(Done::Bases {
                    bases: vec![
                        WireBase {
                            name: "main".into(),
                            default: true,
                            current: false,
                            tip: 1_760_000_000,
                            oid: None,
                        },
                        WireBase {
                            name: "develop".into(),
                            default: false,
                            current: true,
                            tip: 1_760_500_000,
                            oid: None,
                        },
                    ],
                    picked: Some("main".into()),
                }),
                error: None,
            }),
        ),
        (
            "reply_review_pull_request",
            Sample::Server(ServerMessage::Reply {
                id: 46,
                ok: Some(Done::ReviewPullRequest {
                    noun: "PR".into(),
                    pr: Some(WirePr {
                        number: 118,
                        title: "Vendor herdr-reviewr".into(),
                        url: "https://github.com/josephwylie/ferrite/pull/118".into(),
                        body: "The Review slot's core.".into(),
                        author: None,
                        author_avatar_url: None,
                        updated_at: None,
                        changed_files: None,
                        additions: None,
                        deletions: None,
                        state: WirePrState::Open,
                        draft: false,
                        head_oid: None,
                        viewer_is_author: false,
                        head: "vendor/reviewr".into(),
                        base: "main".into(),
                        merge: WireMerge::Clean,
                        merging: Default::default(),
                        sync: WireSync::Unpushed { commits: 2 },
                        checks: vec![WireCheck {
                            name: "macOS (Metal)".into(),
                            status: WireCheckStatus::Running,
                            url: None,
                        }],
                        comments: vec![WirePrComment {
                            id: None,
                            author_is_bot: false,
                            place: None,
                            kind: WirePrCommentKind::Finding,
                            author: "reviewer".into(),
                            anchor: "src/a.rs:3-4".into(),
                            verdict: None,
                            body: "Off by one?".into(),
                            snippet: Some("@@ -1,4 +1,4 @@\n-a\n+b".into()),
                            created_at: "2026-10-15T09:00:00Z".into(),
                            resolved: false,
                            outdated: false,
                            thread: None,
                            replies: vec![WireReply {
                                id: None,
                                author_is_bot: false,
                                author: "joseph".into(),
                                body: "Fixed.".into(),
                                created_at: "2026-10-15T10:00:00Z".into(),
                            }],
                        }],
                        truncated: false,
                        checks_truncated: false,
                        comments_truncated: false,
                    }),
                    note: None,
                    unread: None,
                }),
                error: None,
            }),
        ),
        (
            "reply_review_pull_request_merging",
            Sample::Server(ServerMessage::Reply {
                id: 46,
                ok: Some(Done::ReviewPullRequest {
                    noun: "PR".into(),
                    pr: Some(WirePr {
                        number: 118,
                        title: "Merge from the Panel".into(),
                        url: "https://github.com/o/r/pull/118".into(),
                        body: String::new(),
                        author: None,
                        author_avatar_url: None,
                        updated_at: None,
                        changed_files: None,
                        additions: None,
                        deletions: None,
                        state: WirePrState::Open,
                        draft: false,
                        head_oid: Some("9f3c1e07".into()),
                        viewer_is_author: false,
                        head: "feat/merge".into(),
                        base: "main".into(),
                        merge: WireMerge::Blocked,
                        merging: Merging {
                            methods: vec![MergeMethod::Squash, MergeMethod::Rebase],
                            auto_allowed: true,
                            auto: Some(MergeMethod::Squash),
                            queued: false,
                        },
                        sync: WireSync::InSync,
                        checks: Vec::new(),
                        comments: Vec::new(),
                        truncated: false,
                        checks_truncated: false,
                        comments_truncated: false,
                    }),
                    note: None,
                    unread: None,
                }),
                error: None,
            }),
        ),
        (
            "reply_review_pull_request_thread",
            Sample::Server(ServerMessage::Reply {
                id: 46,
                ok: Some(Done::ReviewPullRequest {
                    noun: "PR".into(),
                    pr: Some(WirePr {
                        number: 118,
                        title: "Reply from the Panel".into(),
                        url: "https://github.com/o/r/pull/118".into(),
                        body: String::new(),
                        author: None,
                        author_avatar_url: None,
                        updated_at: None,
                        changed_files: None,
                        additions: None,
                        deletions: None,
                        state: WirePrState::Open,
                        draft: false,
                        head_oid: None,
                        head: "feat/reply".into(),
                        base: "main".into(),
                        merge: WireMerge::Clean,
                        merging: Default::default(),
                        viewer_is_author: true,
                        sync: WireSync::InSync,
                        checks: Vec::new(),
                        comments: vec![WirePrComment {
                            id: None,
                            author_is_bot: false,
                            place: None,
                            kind: WirePrCommentKind::Finding,
                            author: "reviewer".into(),
                            anchor: "src/a.rs:3".into(),
                            verdict: None,
                            body: "Off by one?".into(),
                            snippet: None,
                            created_at: "2026-10-15T09:00:00Z".into(),
                            resolved: false,
                            outdated: false,
                            thread: Some(ReviewThread {
                                id: "PRRT_1".into(),
                                can_reply: true,
                                can_resolve: true,
                                can_unresolve: false,
                            }),
                            replies: Vec::new(),
                        }],
                        truncated: false,
                        checks_truncated: false,
                        comments_truncated: false,
                    }),
                    note: None,
                    unread: None,
                }),
                error: None,
            }),
        ),
        (
            "reply_check_log",
            Sample::Server(ServerMessage::Reply {
                id: 47,
                ok: Some(Done::CheckLog {
                    log: "test\tRun\terror: one failed\n".into(),
                }),
                error: None,
            }),
        ),
        (
            "reply_pull_request",
            Sample::Server(ServerMessage::Reply {
                id: 43,
                ok: Some(Done::PullRequest {
                    json: Some(r#"{"number":48,"state":"OPEN","isDraft":false,"url":"https://github.com/o/r/pull/48","statusCheckRollup":[]}"#.into()),
                }),
                error: None,
            }),
        ),
        (
            "reply_review_pull_request_note",
            Sample::Server(ServerMessage::Reply {
                id: 46,
                ok: Some(Done::ReviewPullRequest {
                    noun: "MR".into(),
                    pr: None,
                    note: Some("No MR yet. Ready to ship?".into()),
                    unread: None,
                }),
                error: None,
            }),
        ),
        (
            "reply_no_pull_request",
            Sample::Server(ServerMessage::Reply {
                id: 43,
                ok: Some(Done::PullRequest { json: None }),
                error: None,
            }),
        ),
        (
            "reply_text",
            Sample::Server(ServerMessage::Reply {
                id: 5,
                ok: Some(Done::Text {
                    text: "and then the tests".into(),
                }),
                error: None,
            }),
        ),
        (
            "reply_error",
            Sample::Server(ServerMessage::Reply {
                id: 8,
                ok: None,
                error: Some(WireError {
                    code: ErrorCode::AlreadyAnswered,
                    message: "another window answered first".into(),
                }),
            }),
        ),
        (
            "thread",
            Sample::Server(ServerMessage::Thread {
                revision: 8,
                state: state(),
            }),
        ),
        (
            "digest",
            Sample::Server(ServerMessage::Digest {
                thread,
                digest: digest(),
            }),
        ),
        (
            "digest_watching",
            Sample::Server(ServerMessage::Digest {
                thread,
                digest: crate::digest::Digest {
                    watching: crate::pull_request::Watching {
                        prs: vec![crate::pull_request::WatchedPr {
                            url: "https://github.com/o/r/pull/48".into(),
                            number: 48,
                            holds: true,
                        }],
                        wake_waiting: true,
                    },
                    ..digest()
                },
            }),
        ),
        (
            "digest_active",
            Sample::Server(ServerMessage::Digest {
                thread,
                digest: crate::digest::Digest {
                    active_ms: Some(1_763_900_000_000),
                    ..digest()
                },
            }),
        ),
        (
            "digest_written",
            Sample::Server(ServerMessage::Digest {
                thread,
                digest: crate::digest::Digest {
                    active_ms: Some(1_763_900_000_000),
                    written_ms: Some(1_763_900_004_000),
                    ..digest()
                },
            }),
        ),
        (
            "command_watch_pr",
            command(
                44,
                Op::WatchPr {
                    thread,
                    url: "https://github.com/o/r/pull/48".into(),
                    watching: false,
                },
            ),
        ),
        (
            "digest_delegating",
            Sample::Server(ServerMessage::Digest {
                thread,
                digest: crate::digest::Digest {
                    delegating: crate::delegate::Delegating {
                        delegates: vec![crate::delegate::Delegated {
                            id: crate::delegate::DelegateId::new(1),
                            server: crate::server::ServerId::new("s-pc"),
                            machine: "pc".into(),
                            thread: ThreadId::new(7),
                            title: Some("Fix the tests".into()),
                            provider: Some(crate::provider::Provider::Claude),
                            status: crate::delegate::Status::Running,
                            problem: Some("pc did not answer".into()),
                            stop_owed: true,
                            result: Some("Cancelled.".into()),
                            started_at: Some("2026-11-23T09:00:00+10:30".into()),
                            ended_at: Some("2026-11-23T09:04:10+10:30".into()),
                        }],
                        holds: true,
                    },
                    delegated_from: Some(crate::DelegatedFrom {
                        server: crate::server::ServerId::new("s-mac"),
                        label: "mac".into(),
                        thread: ThreadId::new(3),
                        title: "Ship it".into(),
                        account: None,
                    }),
                    ..digest()
                },
            }),
        ),
        (
            "command_cancel_delegate",
            command(
                45,
                Op::CancelDelegate {
                    thread,
                    delegate: crate::delegate::DelegateId::new(1),
                },
            ),
        ),
        ("command_local_servers", command(46, Op::LocalServers { thread })),
        (
            "reply_local_servers",
            Sample::Server(ServerMessage::Reply {
                id: 46,
                ok: Some(Done::LocalServers {
                    servers: vec![crate::local_server::LocalServer { port: 5173, process: "node".into() }],
                }),
                error: None,
            }),
        ),
        (
            "reply_pr_watch",
            Sample::Server(ServerMessage::Reply {
                id: 44,
                ok: Some(Done::PrWatch { watching: false }),
                error: None,
            }),
        ),
        (
            "thread_starting",
            Sample::Server(ServerMessage::Thread {
                revision: 15,
                state: ThreadState {
                    for_draft: true,
                    recovered: vec![WireRecovered {
                        text: "and then the tests".into(),
                        prepend: true,
                    }],
                    wants_listing: true,
                    history_errors: vec![WireHistoryError {
                        agent: "claude:root:agent-1".into(),
                        error: "the log is gone".into(),
                    }],
                    ..state()
                },
            }),
        ),
        (
            "thread_steers",
            Sample::Server(ServerMessage::Thread {
                revision: 15,
                state: ThreadState {
                    steers: Some(true),
                    ..state()
                },
            }),
        ),
        (
            "thread_held_account",
            Sample::Server(ServerMessage::Thread {
                revision: 18,
                state: ThreadState {
                    account: held_account(),
                    ..state()
                },
            }),
        ),
        (
            "thread_pinned_account",
            Sample::Server(ServerMessage::Thread {
                revision: 19,
                state: ThreadState {
                    account: held_account(),
                    pin: Some(held_account()),
                    ..state()
                },
            }),
        ),
        (
            "thread_waiting_for_a_place",
            Sample::Server(ServerMessage::Thread {
                revision: 20,
                state: ThreadState {
                    starting: true,
                    waiting: Some(WireWait::Place { ahead: 2 }),
                    working: false,
                    ..state()
                },
            }),
        ),
        (
            "thread_waiting_for_its_server",
            Sample::Server(ServerMessage::Thread {
                revision: 21,
                state: ThreadState {
                    starting: true,
                    waiting: Some(WireWait::Waking),
                    working: false,
                    ..state()
                },
            }),
        ),
        (
            "thread_titling",
            Sample::Server(ServerMessage::Thread {
                revision: 17,
                state: ThreadState {
                    title: None,
                    titling: true,
                    ..state()
                },
            }),
        ),
        (
            "thread_queue",
            Sample::Server(ServerMessage::Thread {
                revision: 16,
                state: ThreadState {
                    queue: [
                        Delivery::Holding,
                        Delivery::Sending,
                        Delivery::Steering,
                        Delivery::Queued,
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(at, delivery)| QueueItem {
                        id: format!("0000beef-0003-4000-8001-00000000000{at}"),
                        text: "and then the tests".into(),
                        delivery,
                    })
                    .collect(),
                    ..state()
                },
            }),
        ),
        (
            "allowance_warning",
            Sample::Server(ServerMessage::AllowanceWarning {
                provider: Provider::Claude,
                account: WireAccount::Cli,
                name: None,
                window: WireLimitWindow::FiveHour,
                other: None,
                threshold: 80,
                used_fraction: 0.5,
            }),
        ),
        (
            "allowance_warning_named",
            Sample::Server(ServerMessage::AllowanceWarning {
                provider: Provider::Claude,
                account: held_account(),
                name: Some("work@example.com".into()),
                window: WireLimitWindow::Weekly,
                other: None,
                threshold: 95,
                used_fraction: 0.96,
            }),
        ),
        (
            "reply_changed",
            Sample::Server(ServerMessage::Reply {
                id: 34,
                ok: Some(Done::Changed { changed: true }),
                error: None,
            }),
        ),
        (
            "reply_threads",
            Sample::Server(ServerMessage::Reply {
                id: 32,
                ok: Some(Done::Threads {
                    threads: vec![thread, ThreadId::new(2)],
                }),
                error: None,
            }),
        ),
        (
            "reply_recovered",
            Sample::Server(ServerMessage::Reply {
                id: 30,
                ok: Some(Done::Recovered {
                    text: "and then the tests".into(),
                    prepend: false,
                }),
                error: None,
            }),
        ),
        (
            "reply_grouped",
            Sample::Server(ServerMessage::Reply {
                id: 19,
                ok: Some(Done::Grouped {
                    group: Some(group),
                    dissolved: vec![WireDissolved {
                        group: GroupId::new(2),
                        survivor: ThreadId::new(2),
                    }],
                }),
                error: None,
            }),
        ),
        (
            "tool_draft",
            Sample::Server(ServerMessage::ToolDraft {
                thread,
                id: "toolu_09".into(),
                name: "show_visual".into(),
                input: json!({"html": "<div>", "title": "Chart"}),
            }),
        ),
        (
            "roster",
            Sample::Server(ServerMessage::Roster {
                revision: 9,
                roster: SharedRoster {
                    open: vec![thread, ThreadId::new(2)],
                    parked: vec![],
                },
            }),
        ),
        (
            "groups",
            Sample::Server(ServerMessage::Groups {
                revision: 10,
                groups: json!({"groups": [], "version": 1}),
            }),
        ),
        (
            "dissolved",
            Sample::Server(ServerMessage::Dissolved {
                group: GroupId::new(3),
                survivor: thread,
            }),
        ),
        (
            "registry",
            Sample::Server(ServerMessage::Registry {
                revision: 11,
                registry: json!({"projects": []}),
            }),
        ),
        (
            "notices",
            Sample::Server(ServerMessage::Notices {
                revision: 12,
                notices: vec![WireNotice::Request {
                    thread,
                    handle: handle(),
                    subject: None,
                    question: false,
                    read: false,
                    at_ms: 1_760_000_000_000,
                    seq: 1,
                    dismissed: false,
                }],
            }),
        ),
        (
            "notices_dismissed",
            Sample::Server(ServerMessage::Notices {
                revision: 14,
                notices: vec![WireNotice::Request {
                    thread,
                    handle: handle(),
                    subject: None,
                    question: true,
                    read: true,
                    at_ms: 1_760_000_000_000,
                    seq: 2,
                    dismissed: true,
                }],
            }),
        ),
        (
            "providers",
            Sample::Server(ServerMessage::Providers {
                revision: 13,
                providers: vec![ProviderState {
                    provider: Provider::Codex,
                    live_sessions: 0,
                    models: vec![model("gpt-5.6")],
                    limits: None,
                    accounts: vec![],
                }],
            }),
        ),
        (
            "providers_accounts",
            Sample::Server(ServerMessage::Providers {
                revision: 19,
                providers: vec![ProviderState {
                    provider: Provider::Claude,
                    live_sessions: 2,
                    models: vec![],
                    limits: Some(crate::RateLimits::from([crate::RateLimitWindow { saved_at: Some(1_760_000_000), ..crate::RateLimitWindow::new(crate::LimitWindow::five_hour(), 0.5, Some(1_760_003_600)) }])),
                    accounts: vec![
                        WireAccountState {
                            account: WireAccount::Cli,
                            label: crate::account::AccountLabel::default(),
                            limits: crate::RateLimits::from([crate::RateLimitWindow { saved_at: Some(1_760_000_000), ..crate::RateLimitWindow::new(crate::LimitWindow::five_hour(), 0.5, Some(1_760_003_600)) }]),
                            reading: false,
                            sign_in_expired: false,
                        },
                        WireAccountState {
                            account: held_account(),
                            label: crate::account::AccountLabel {
                                name: Some("work@example.com".into()),
                                plan: Some("Max".into()),
                            },
                            limits: crate::RateLimits::from([crate::RateLimitWindow { saved_at: Some(1_760_000_100), ..crate::RateLimitWindow::new(crate::LimitWindow::weekly(), 0.9, None) }]),
                            reading: false,
                            sign_in_expired: false,
                        },
                    ],
                }],
            }),
        ),
        (
            "providers_account_reading",
            Sample::Server(ServerMessage::Providers {
                revision: 20,
                providers: vec![ProviderState {
                    provider: Provider::Codex,
                    live_sessions: 0,
                    models: vec![],
                    limits: Some(crate::RateLimits::default()),
                    accounts: vec![WireAccountState {
                        account: WireAccount::Cli,
                        label: crate::account::AccountLabel::default(),
                        limits: crate::RateLimits::default(),
                        reading: true,
                        sign_in_expired: false,
                    }],
                }],
            }),
        ),
        (
            "providers_account_expired",
            Sample::Server(ServerMessage::Providers {
                revision: 21,
                providers: vec![ProviderState {
                    provider: Provider::Codex,
                    live_sessions: 0,
                    models: vec![],
                    limits: Some(crate::RateLimits::default()),
                    accounts: vec![WireAccountState {
                        account: WireAccount::Cli,
                        label: crate::account::AccountLabel::default(),
                        limits: crate::RateLimits::default(),
                        reading: false,
                        sign_in_expired: true,
                    }],
                }],
            }),
        ),
        (
            "parked",
            Sample::Server(ServerMessage::Parked {
                revision: 14,
                threads: vec![
                    parked_row(),
                    ParkedThread {
                        thread: ThreadId::new(3),
                        provider: None,
                        title: None,
                        prompt_title: None,
                        workspace: None,
                        session_project_root: None,
                        project: None,
                        last_used_ms: Some(1_760_000_000_000),
                        turns: None,
                        subagents: None,
                        owner: None,
                    },
                ],
            }),
        ),
        (
            "render",
            Sample::Server(ServerMessage::Render {
                request: 9,
                id: "toolu_09".into(),
                title: "Chart".into(),
                html: "<div>chart</div>".into(),
            }),
        ),
        (
            "drive_key",
            Sample::Server(ServerMessage::Drive {
                request: 4,
                action: crate::drive::Action::Key(crate::drive::Keys {
                    keys: vec!["cmd-,".into(), "escape".into()],
                }),
            }),
        ),
        (
            "drive_click",
            Sample::Server(ServerMessage::Drive {
                request: 5,
                action: crate::drive::Action::Click(crate::drive::Click {
                    at: crate::drive::Target::Selector("settings-close".into()),
                    press: crate::drive::Press::Double,
                    command: false,
                }),
            }),
        ),
        (
            "drive_resize",
            Sample::Server(ServerMessage::Drive {
                request: 6,
                action: crate::drive::Action::Resize(crate::drive::Resize {
                    width: 700,
                    height: 900,
                }),
            }),
        ),
        (
            "driven_resized",
            Sample::Client(ClientMessage::Driven {
                request: 6,
                ok: Some(crate::drive::Answer::Resized {
                    width: 700.0,
                    height: 900.0,
                }),
                error: None,
            }),
        ),
        (
            "drive_drag",
            Sample::Server(ServerMessage::Drive {
                request: 7,
                action: crate::drive::Action::Drag(crate::drive::Drag {
                    from: crate::drive::Target::Selector("panel-edge".into()),
                    to: crate::drive::Target::Point { x: 900, y: 400 },
                }),
            }),
        ),
        (
            "driven_dragged",
            Sample::Client(ClientMessage::Driven {
                request: 7,
                ok: Some(crate::drive::Answer::Dragged {
                    from_x: 1000.0,
                    from_y: 400.0,
                    to_x: 900.0,
                    to_y: 400.0,
                }),
                error: None,
            }),
        ),
        (
            "drive_scroll",
            Sample::Server(ServerMessage::Drive {
                request: 9,
                action: crate::drive::Action::Scroll(crate::drive::Scroll {
                    at: crate::drive::Target::Selector("terminal".into()),
                    lines: 6,
                    up: true,
                }),
            }),
        ),
        (
            "driven_scrolled",
            Sample::Client(ClientMessage::Driven {
                request: 9,
                ok: Some(crate::drive::Answer::Scrolled { x: 1100.0, y: 400.0 }),
                error: None,
            }),
        ),
        (
            "drive_read",
            Sample::Server(ServerMessage::Drive {
                request: 8,
                action: crate::drive::Action::Read(crate::drive::Find {
                    selector: "composer-block".into(),
                }),
            }),
        ),
        (
            "driven_read",
            Sample::Client(ClientMessage::Driven {
                request: 8,
                ok: Some(crate::drive::Answer::Read {
                    lines: vec!["Reply with MANGO".into()],
                }),
                error: None,
            }),
        ),
        (
            "drive_focus",
            Sample::Server(ServerMessage::Drive {
                request: 9,
                action: crate::drive::Action::Focus,
            }),
        ),
        (
            "driven_focused",
            Sample::Client(ClientMessage::Driven {
                request: 9,
                ok: Some(crate::drive::Answer::Focused(crate::drive::Focused {
                    contexts: vec!["Workspace".into(), "PanelControl".into()],
                    selector: Some("panel-tab-files".into()),
                    label: Some("Files".into()),
                })),
                error: None,
            }),
        ),
        (
            "restarting",
            Sample::Server(ServerMessage::Restarting { when: When::Idle }),
        ),
        ("stopping", Sample::Server(ServerMessage::Stopping)),
        (
            "starting",
            Sample::Server(ServerMessage::Starting {
                request: 12,
                thread: ThreadId::new(7),
            }),
        ),
        (
            "focus",
            Sample::Server(ServerMessage::Focus {
                thread: ThreadId::new(7),
                fork_of: None,
            }),
        ),
        (
            "focus_fork_of",
            Sample::Server(ServerMessage::Focus {
                thread: ThreadId::new(8),
                fork_of: Some(ThreadId::new(7)),
            }),
        ),
        (
            "welcome_fork_of",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![Capability::BrowserDispatch, Capability::ForkOf],
                error: None,
                uptime_ms: Some(61_000),
                server_id: None,
                now_ms: None,
                instance: None,
                instance_uptime_ms: None,
            }),
        ),
        (
            "welcome_instance",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![Capability::BrowserDispatch, Capability::ForkOf],
                error: None,
                uptime_ms: Some(61_000),
                server_id: Some(ServerId::new("0123456789abcdef0123456789abcdef")),
                now_ms: Some(1_790_000_000_000),
                instance: Some("4f2c-18b0a6e1d2c3f400".into()),
                instance_uptime_ms: None,
            }),
        ),
        (
            "welcome_prompt_ids",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![
                    Capability::BrowserDispatch,
                    Capability::ForkOf,
                    Capability::PromptIds,
                ],
                error: None,
                uptime_ms: Some(61_000),
                server_id: Some(ServerId::new("0123456789abcdef0123456789abcdef")),
                now_ms: Some(1_790_000_000_000),
                instance: Some("4f2c-18b0a6e1d2c3f400".into()),
                instance_uptime_ms: Some(1_000),
            }),
        ),
        (
            "welcome_instance_uptime",
            Sample::Server(ServerMessage::Welcome {
                generation: 1,
                server: ServerInfo {
                    version: "0.9.0".into(),
                    executable: "/Applications/Ferrite.app/Contents/MacOS/ferrite".into(),
                },
                boot_id: "b-1".into(),
                capabilities: vec![Capability::BrowserDispatch, Capability::ForkOf],
                error: None,
                uptime_ms: Some(61_000),
                server_id: Some(ServerId::new("0123456789abcdef0123456789abcdef")),
                now_ms: Some(1_790_000_000_000),
                instance: Some("4f2c-18b0a6e1d2c3f400".into()),
                instance_uptime_ms: Some(4_000),
            }),
        ),
        (
            "notification",
            Sample::Server(ServerMessage::Notification {
                title: "Review ready".into(),
                body: Some("3 findings".into()),
                sound: WireSound::None,
                important: false,
            }),
        ),
        (
            "notification_title_only",
            Sample::Server(ServerMessage::Notification {
                title: "Review ready".into(),
                body: None,
                sound: WireSound::None,
                important: false,
            }),
        ),
        (
            "notification_chime",
            Sample::Server(ServerMessage::Notification {
                title: "Review ready".into(),
                body: None,
                sound: WireSound::Request,
                important: true,
            }),
        ),
        (
            "command_focused",
            command(
                40,
                Op::Focused {
                    thread: Some(thread),
                },
            ),
        ),
        (
            "command_focused_away",
            command(41, Op::Focused { thread: None }),
        ),
        (
            "command_composing",
            command(
                42,
                Op::Composing {
                    thread,
                    unsent: true,
                },
            ),
        ),
        (
            "command_open_named_worktree",
            command(
                43,
                Op::Open {
                    provider: Provider::Codex,
                    workspace: WireChoice::NamedWorktree {
                        repo: "/src/ferrite".into(),
                        branch: "hp/demo/t-0001".into(),
                        base: Some("main".into()),
                    },
                },
            ),
        ),
        (
            "input_record_text",
            input(
                1,
                WireInput::Record(record(Input::Event(SessionEvent::TextDelta {
                    text: "Reading the parser".into(),
                }))),
            ),
        ),
        (
            "input_record_prompt",
            input(2, WireInput::Record(record(Input::Prompt("go on".into())))),
        ),
        (
            "input_record_subagent",
            input(
                3,
                WireInput::Record(record(Input::Event(SessionEvent::Activity(
                    ActivityEvent::Content {
                        key: AgentKey::from_stored("[\"claude\",\"root\",\"a1\"]".into()),
                        id: Some("m1".into()),
                        event: ExecutionEvent::TextDelta {
                            text: "child text".into(),
                        },
                    },
                )))),
            ),
        ),
        (
            "input_record_tool_summary",
            input(
                25,
                WireInput::Record(record(Input::Event(SessionEvent::ToolSummary {
                    ids: vec!["toolu_01".into(), "toolu_02".into()],
                    summary: "Read the parser and its tests".into(),
                }))),
            ),
        ),
        (
            "input_record_prompt_observation",
            input(
                42,
                WireInput::Record(record(Input::PromptObservation {
                    sent_at: "7:31 pm".into(),
                    prompt_id: Some("0000beef-0003-4000-8001-000000000001".into()),
                })),
            ),
        ),
        (
            "input_record_rewind",
            input(
                43,
                WireInput::Record(record(Input::Rewind {
                    prompt: "0000beef-0003-4000-8001-000000000001".into(),
                    dropped: 2,
                })),
            ),
        ),
        (
            "input_replay",
            input(
                4,
                WireInput::Replay(record(Input::Event(SessionEvent::TurnEnded {
                    outcome: crate::TurnOutcome::Completed,
                    cost_usd: Some(0.04),
                }))),
            ),
        ),
        (
            "live_notice",
            live(
                5,
                Live::Notice {
                    text: "send failed: broken pipe".into(),
                    replayed: false,
                },
            ),
        ),
        (
            "live_notice_replayed",
            live(
                24,
                Live::Notice {
                    text: "continued on Codex · default".into(),
                    replayed: true,
                },
            ),
        ),
        ("live_revived", live(6, Live::Revived)),
        ("live_connect", live(7, Live::Connect { generation: 3 })),
        ("live_disconnect", live(8, Live::Disconnect)),
        (
            "live_answer_submitted",
            live(9, Live::AnswerSubmitted { handle: handle() }),
        ),
        (
            "live_answered",
            live(
                10,
                Live::Answered {
                    handle: handle(),
                    allowed: true,
                },
            ),
        ),
        (
            "live_decision_requested",
            live(
                11,
                Live::DecisionRequested {
                    decision: decision(),
                },
            ),
        ),
        (
            "live_decision",
            live(
                12,
                Live::Decision {
                    pending: false,
                    subject: Some(WireSubject::Subagent {
                        key: "[\"codex\",\"root\",\"t2\"]".into(),
                    }),
                    decision: form_decision(),
                },
            ),
        ),
        (
            "live_decision_reply",
            live(
                13,
                Live::DecisionReply {
                    id: "q_01".into(),
                    error: Some("rejected".into()),
                },
            ),
        ),
        (
            "live_decision_cancelled",
            live(
                14,
                Live::DecisionCancelled {
                    id: "perm_01".into(),
                },
            ),
        ),
        (
            "live_commands",
            live(
                15,
                Live::Commands {
                    commands: vec![WireCommand {
                        name: "skill".into(),
                        description: "A skill".into(),
                        path: Some("/skills/a/SKILL.md".into()),
                        source: None,
                    }],
                },
            ),
        ),
        (
            "live_permission_mode",
            live(
                16,
                Live::PermissionMode {
                    mode: "acceptEdits".into(),
                },
            ),
        ),
        (
            "live_models",
            live(
                17,
                Live::Models {
                    models: vec![model("opus")],
                },
            ),
        ),
        (
            "live_rate_limits",
            live(
                18,
                Live::RateLimits {
                    limits: crate::RateLimits::from([crate::RateLimitWindow::new(crate::LimitWindow::weekly(), 0.25, None)]),
                },
            ),
        ),
        (
            "live_mcp_servers",
            live(
                19,
                Live::McpServers {
                    servers: vec![WireMcpServer {
                        name: "github".into(),
                        status: WireMcpStatus::NeedsAuth,
                        error: None,
                    }],
                },
            ),
        ),
        (
            "live_mcp_authorization",
            live(
                20,
                Live::McpAuthorization {
                    server: "github".into(),
                    url: Some("https://example.com/auth".into()),
                },
            ),
        ),
        (
            "live_restore_timings",
            live(
                21,
                Live::RestoreTimings {
                    subject: WireSubject::Main,
                    timings: [("toolu_01".to_string(), 1234)].into_iter().collect(),
                },
            ),
        ),
        (
            "live_prompted",
            live(
                24,
                Live::Prompted {
                    subject: WireSubject::Main,
                },
            ),
        ),
        (
            "live_retain",
            live(
                22,
                Live::Retain {
                    subject: WireSubject::Main,
                },
            ),
        ),
        (
            "live_evict",
            live(
                23,
                Live::Evict {
                    subject: WireSubject::Subagent {
                        key: "[\"claude\",\"root\",\"a1\"]".into(),
                    },
                },
            ),
        ),
        (
            "command_task_clear",
            command(
                22,
                Op::Task {
                    action: TaskAction::Clear { project },
                },
            ),
        ),
        (
            "command_task_start_pr",
            command(
                21,
                Op::Task {
                    action: TaskAction::Start {
                        project,
                        instructions: "Ship the flag".into(),
                        request: Some("board-3".into()),
                        workflow: Some("w-1".into()),
                        pr: Some("acme/widgets#12".into()),
                    },
                },
            ),
        ),
        (
            "factory_pull_request",
            Sample::Server(ServerMessage::Factory {
                revision: 5,
                board: serde_json::from_value(serde_json::json!({
                    "tasks": [{
                        "id": "t-1",
                        "project": project,
                        "title": "Ship the flag",
                        "instructions": "Ship the flag",
                        "status": "completed",
                        "agent": { "provider": "claude" },
                        "branch": "factory/t-1",
                        "activity": [{
                            "at_ms": 1_700_000_000_000_i64,
                            "by": "tool",
                            "text": "Build reported: cargo test: 12 passed",
                            "revision": 1,
                        }],
                        "created_ms": 1_700_000_000_000_i64,
                        "workflow": {
                            "id": "w-1",
                            "version": 1,
                            "definition": {
                                "name": "Ship it",
                                "steps": [{
                                    "id": "s-1",
                                    "name": "Merge agent",
                                    "instructions": "Merge it",
                                    "skills": [],
                                    "provider": "claude",
                                    "on_finished": "complete",
                                    "on_unable": "human",
                                    "fresh": false,
                                    "outcome_routes": {
                                        "merged": "complete",
                                        "conflict": "step:s-2",
                                        "pending": "wait",
                                        "denied": "human",
                                        "head_changed": "human",
                                        "unknown": "coordinator",
                                    },
                                }],
                            },
                        },
                        "results": [{
                            "step": "s-1",
                            "name": "Merge agent",
                            "outcome": { "merge": { "result": "merged", "summary": "MERGED" } },
                        }],
                        "pr": {
                            "repository": "acme/widgets",
                            "number": 12,
                            "revisions": [{
                                "revision": 1,
                                "head": "1111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                                "by": "Build",
                                "at_ms": 1_700_000_000_000_i64,
                            }],
                            "approved": 1,
                            "merged": true,
                        },
                        "evidence": [{
                            "kind": "decision",
                            "by": "You",
                            "text": "Approved",
                            "revision": 1,
                            "at_ms": 1_700_000_000_000_i64,
                        }],
                        "kept": "The worktree has uncommitted changes, so it was left in place.",
                    }],
                }))
                .unwrap(),
            }),
        ),
    ]
}

#[test]
fn every_gen1_message_has_a_frozen_fixture_that_round_trips_byte_for_byte() {
    let dir = fixtures("gen1");
    let bless = std::env::var_os("FERRITE_BLESS_FIXTURES").is_some();
    let mut missing = Vec::new();
    for (name, sample) in samples() {
        let path = dir.join(format!("{name}.json"));
        let encoded = sample.encode();
        let Ok(frozen) = std::fs::read(&path) else {
            if bless {
                std::fs::write(&path, &encoded).unwrap();
            } else {
                missing.push(name);
            }
            continue;
        };
        assert_eq!(
            String::from_utf8_lossy(&encoded),
            String::from_utf8_lossy(&frozen),
            "{name}: this build no longer encodes the frozen fixture"
        );
        assert!(
            sample.decodes_from(&frozen),
            "{name} decodes to something else"
        );
    }
    assert!(
        missing.is_empty(),
        "no fixture for {missing:?}: run with FERRITE_BLESS_FIXTURES=1"
    );
}

/// A fixture outlives the sample that wrote it: every one on disk still
/// decodes and re-encodes as it was frozen.
#[test]
fn every_frozen_fixture_still_decodes() {
    for entry in std::fs::read_dir(fixtures("gen1")).unwrap() {
        let path = entry.unwrap().path();
        let frozen = std::fs::read(&path).unwrap();
        let line = frozen.strip_suffix(b"\n").unwrap();
        let reencoded = if decode::<ClientMessage>(line)
            .is_ok_and(|message| message != ClientMessage::Unknown)
        {
            encode(&decode::<ClientMessage>(line).unwrap())
        } else {
            let message = decode::<ServerMessage>(line).unwrap();
            assert_ne!(message, ServerMessage::Unknown, "{path:?}");
            encode(&message)
        };
        assert_eq!(reencoded, frozen, "{path:?}");
    }
}

/// A Server from before an account's name reads a named start as the
/// start it knew, and adds the account unnamed.
#[test]
fn a_named_start_is_a_plain_start_to_a_server_before_names() {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Before {
        Start,
    }
    let named = serde_json::to_string(&AccountsStep::Start {
        name: Some("Work Max".into()),
    })
    .unwrap();
    assert_eq!(serde_json::from_str::<Before>(&named).unwrap(), Before::Start, "{named}");
}

fn tolerance(name: &str) -> Vec<u8> {
    let bytes = std::fs::read(fixtures("tolerance").join(format!("{name}.json"))).unwrap();
    bytes.strip_suffix(b"\n").unwrap().to_vec()
}

#[test]
fn unknown_fields_are_ignored() {
    let hello: ClientMessage = decode(&tolerance("unknown_field")).unwrap();
    assert!(matches!(hello, ClientMessage::Hello { generation: 1, .. }));
}

#[test]
fn an_unknown_enum_value_decodes_to_unknown() {
    let ClientMessage::Hello { capabilities, .. } = decode(&tolerance("unknown_enum")).unwrap()
    else {
        panic!("a hello");
    };
    assert_eq!(
        capabilities,
        vec![Capability::RenderVisual, Capability::Unknown]
    );
}

#[test]
fn a_cli_status_from_a_newer_server_decodes_to_unknown() {
    let report: CliReport = serde_json::from_str(
        r#"{"provider":"claude","status":{"kind":"quarantined","since":"yesterday"}}"#,
    )
    .unwrap();
    assert_eq!(report.status, Some(CliStatus::Unknown));
    assert_eq!(report.status.and_then(CliStatus::known), None);
}

/// A Server before accounts sends one provider's `limits`, which every
/// Session then took on the CLI's own sign-in.
#[test]
fn a_server_before_accounts_has_its_limits_read_as_the_cli_accounts() {
    let ServerMessage::Providers { providers, .. } = decode(
        br#"{"type":"providers","revision":1,"providers":[{"provider":"claude","live_sessions":0,"limits":{"five_hour":{"used_fraction":0.4}}}]}"#,
    )
    .unwrap() else {
        panic!("a providers message");
    };
    let cli = crate::account::Account::Cli;
    let held = crate::account::Account::Held(crate::account::AccountId::new("work"));
    let window = providers[0].limits_of(&cli).and_then(|limits| limits.get(&crate::LimitWindow::five_hour())).unwrap();
    assert_eq!((window.used_fraction, window.saved_at), (0.4, None));
    assert_eq!(providers[0].limits_of(&held), None);
}

/// A Server with accounts gives each its own limits, whatever the `limits`
/// it keeps for a window before accounts.
#[test]
fn each_account_reads_its_own_limits() {
    let Sample::Server(ServerMessage::Providers { providers, .. }) = samples()
        .into_iter()
        .find(|(name, _)| *name == "providers_accounts")
        .unwrap()
        .1
    else {
        panic!("a providers sample");
    };
    let held = crate::account::Account::Held(crate::account::AccountId::new("work"));
    let state = &providers[0];
    let weekly = crate::LimitWindow::weekly();
    assert_eq!(
        state.limits_of(&held).and_then(|limits| limits.get(&weekly)).map(|window| window.used_fraction),
        Some(0.9)
    );
    assert_eq!(
        state.limits_of(&crate::account::Account::Cli).and_then(|limits| limits.get(&weekly)),
        None
    );
    let other = crate::account::Account::Held(crate::account::AccountId::new("home"));
    assert_eq!(state.limits_of(&other), None);
}

#[test]
fn an_account_of_a_kind_from_a_newer_server_is_unknown_and_shown_nowhere() {
    let ServerMessage::Providers { providers, .. } = decode(
        br#"{"type":"providers","revision":1,"providers":[{"provider":"claude","live_sessions":0,"accounts":[{"account":{"kind":"api_key","key_id":"k"},"limits":{"five_hour":{"used_fraction":0.4}}}]}]}"#,
    )
    .unwrap() else {
        panic!("a providers message");
    };
    assert_eq!(providers[0].accounts[0].account, WireAccount::Unknown);
    assert_eq!(providers[0].limits_of(&crate::account::Account::Cli), None);
}

#[test]
fn a_sign_in_step_from_a_newer_window_decodes_to_unknown_and_keeps_its_command() {
    let line = br#"{"type":"command","id":9,"op":"sign_in","provider":"claude","step":{"kind":"api_key","key":"sk"}}"#;
    assert_eq!(
        decode::<ClientMessage>(line).unwrap(),
        ClientMessage::Command(Command {
            id: 9,
            op: Op::SignIn {
                provider: Provider::Claude,
                step: SignInStep::Unknown,
            },
        })
    );
}

/// A Server from before accounts reads the op as one it does not know,
/// and answers it `unsupported` (`Op::Unknown`).
#[test]
fn an_accounts_op_reads_as_unknown_to_a_server_before_it() {
    #[derive(Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum Older {
        SignIn {},
        #[serde(other)]
        Unknown,
    }
    let line = serde_json::to_string(&Op::Accounts { step: AccountsStep::List }).unwrap();
    assert!(matches!(serde_json::from_str::<Older>(&line).unwrap(), Older::Unknown));
    let newer = br#"{"type":"command","id":9,"op":"accounts","step":{"kind":"rename","id":"work"}}"#;
    assert_eq!(
        decode::<ClientMessage>(newer).unwrap(),
        ClientMessage::Command(Command {
            id: 9,
            op: Op::Accounts {
                step: AccountsStep::Unknown
            },
        })
    );
}

/// A Server from before the active account reads `activate` as a step it
/// does not know, and `pin_account` as an op it does not know: both are
/// answered `unsupported`. A window before them reads the active accounts
/// and a Thread's pin as nothing.
#[test]
fn activating_and_pinning_read_as_unknown_to_a_server_before_them() {
    #[derive(Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum OlderStep {
        List,
        Remove {},
        #[serde(other)]
        Unknown,
    }
    let activate = AccountsStep::Activate {
        provider: Provider::Claude,
        account: held_account(),
        set_ms: None,
    };
    let line = serde_json::to_string(&activate).unwrap();
    assert!(matches!(serde_json::from_str::<OlderStep>(&line).unwrap(), OlderStep::Unknown));
    let renew = AccountsStep::Renew {
        id: crate::account::AccountId::new("work"),
    };
    let line = serde_json::to_string(&renew).unwrap();
    assert!(matches!(serde_json::from_str::<OlderStep>(&line).unwrap(), OlderStep::Unknown));

    #[derive(Deserialize)]
    #[serde(tag = "op", rename_all = "snake_case")]
    enum OlderOp {
        SetModel {},
        #[serde(other)]
        Unknown,
    }
    let pin = Op::PinAccount {
        thread: ThreadId::new(4),
        account: Some(held_account()),
    };
    let line = serde_json::to_string(&pin).unwrap();
    assert!(matches!(serde_json::from_str::<OlderOp>(&line).unwrap(), OlderOp::Unknown));

    #[derive(Deserialize)]
    struct OlderHeld {
        accounts: Vec<WireHeldAccount>,
    }
    let held = ServerMessage::HeldAccounts {
        accounts: vec![held_wire_account()],
        active: vec![WireActiveAccount {
            provider: Provider::Claude,
            account: held_account(),
            set_ms: None,
        }],
        removed: None,
        endpoints: vec![],
    };
    let older: OlderHeld = serde_json::from_value(serde_json::to_value(&held).unwrap()).unwrap();
    assert_eq!(older.accounts, vec![held_wire_account()]);
    let before: ServerMessage =
        serde_json::from_str(r#"{"type":"held_accounts","accounts":[]}"#).unwrap();
    assert_eq!(
        before,
        ServerMessage::HeldAccounts {
            accounts: vec![],
            active: vec![],
            removed: None,
            endpoints: vec![],
        },
        "a Server before it: every provider on its CLI"
    );
    assert_eq!(
        crate::account::AccountSet::from_wire(&[held_wire_account()], &[], None, &[]),
        None,
        "a Server that sends no removals does not share its set"
    );
    let shared = crate::account::AccountSet::from_wire(&[held_wire_account()], &[], Some(&[]), &[]).unwrap();
    let work = crate::account::AccountId::new("work");
    assert_eq!(shared.record(&work).map(|record| record.changed_ms), Some(1_796_000_000_000), "changed when made");
}

/// An Endpoint rides `held_accounts` beside the subscriptions, never
/// among them, so a window before Endpoints never takes one for a Claude
/// subscription to carry; a window after them merges it into the set. A
/// model row it adds reads as a plain row to a window before the marker.
#[test]
fn an_endpoint_is_never_a_subscription_to_a_window_before_endpoints() {
    #[derive(Deserialize)]
    struct OlderHeld {
        accounts: Vec<WireHeldAccount>,
    }
    let held = ServerMessage::HeldAccounts {
        accounts: vec![],
        active: vec![],
        removed: Some(vec![]),
        endpoints: vec![held_wire_endpoint()],
    };
    let older: OlderHeld = serde_json::from_value(serde_json::to_value(&held).unwrap()).unwrap();
    assert!(older.accounts.is_empty());
    let set = crate::account::AccountSet::from_wire(&[], &[held_wire_endpoint()], Some(&[]), &[]).unwrap();
    let names: Vec<String> = set.endpoints().map(|(name, endpoint)| format!("{name} {}", endpoint.address)).collect();
    assert_eq!(names, ["gpu http://100.64.0.7:8080"]);
    assert_eq!(set.endpoints_wire(), vec![held_wire_endpoint()], "and back as it came");
    let row = crate::endpoint::rows(&crate::endpoint::EndpointName::parse("gpu").unwrap(), &["qwen4".into()]);
    let older: serde_json::Value = serde_json::to_value(&row[0]).unwrap();
    assert_eq!(older["value"], "@gpu/qwen4");
    assert_eq!(older["display"], "qwen4");
}

#[test]
fn a_held_accounts_token_never_reaches_a_log() {
    let token = "sk-ant-oat01-not-a-real-token";
    let put = AccountsStep::Put {
        id: crate::account::AccountId::new("work"),
        provider: Provider::Claude,
        label: Default::default(),
        made_ms: 0,
        token: Withheld::new(token),
        changed_ms: None,
        endpoint: None,
    };
    let taken = Done::AccountToken {
        id: crate::account::AccountId::new("work"),
        token: Withheld::new(token),
    };
    assert!(!format!("{put:?}").contains("not-a-real"));
    assert!(!format!("{taken:?}").contains("not-a-real"));
}

#[test]
fn a_sign_ins_codes_never_reach_a_log() {
    let finish = SignInStep::Finish {
        code: Some(Withheld::new("pasted-code#state")),
    };
    let page = Done::SignInPage {
        provider: Provider::Codex,
        url: "https://auth.openai.com/codex/device".into(),
        user_code: Some(Withheld::new("WXYZ-12345")),
        paste: false,
    };
    assert!(!format!("{finish:?}").contains("pasted-code"));
    assert!(!format!("{page:?}").contains("WXYZ"));
}

#[test]
fn a_tree_root_from_a_newer_window_decodes_to_unknown_and_keeps_its_command() {
    let line = br#"{"type":"command","id":9,"op":"tree","request":{"action":"scan","root":{"kind":"vault","path":{"group":"skills"},"home":"~"}}}"#;
    assert_eq!(
        decode::<ClientMessage>(line).unwrap(),
        ClientMessage::Command(Command {
            id: 9,
            op: Op::Tree {
                request: crate::tree::Request::Scan {
                    root: crate::tree::Root::Unknown,
                    skip: Vec::new(),
                    after: None,
                },
            },
        })
    );
}

#[test]
fn server_defaults_a_server_leaves_out_take_their_defaults() {
    let sparse: crate::settings::ServerDefaults =
        serde_json::from_str(r#"{"factory_tasks_at_once":5}"#).unwrap();
    assert_eq!(
        sparse,
        crate::settings::ServerDefaults {
            factory_tasks_at_once: 5,
            ..Default::default()
        }
    );
    assert_eq!(
        serde_json::from_str::<crate::settings::ServerDefaults>("{}").unwrap(),
        Default::default()
    );
}

#[test]
fn an_unknown_message_type_is_ignored() {
    let message: ServerMessage = decode(&tolerance("unknown_message")).unwrap();
    assert_eq!(message, ServerMessage::Unknown);
    let message: ClientMessage = decode(&tolerance("unknown_message")).unwrap();
    assert_eq!(message, ClientMessage::Unknown);
}

#[test]
fn an_unknown_command_keeps_its_id_to_be_answered_unsupported() {
    let message: ClientMessage = decode(&tolerance("unknown_command")).unwrap();
    assert_eq!(
        message,
        ClientMessage::Command(Command {
            id: 77,
            op: Op::Unknown
        })
    );
}

#[test]
fn absent_optional_fields_take_their_defaults() {
    let ServerMessage::Welcome {
        capabilities,
        error,
        ..
    } = decode(&tolerance("absent_optional")).unwrap()
    else {
        panic!("a welcome");
    };
    assert!(capabilities.is_empty());
    assert_eq!(error, None);
}

#[test]
fn a_newer_generation_is_refused_with_unsupported_generation() {
    let ClientMessage::Hello { generation, .. } = decode(&tolerance("newer_generation")).unwrap()
    else {
        panic!("a hello");
    };
    let server = ServerInfo {
        version: "0.9.0".into(),
        executable: "/bin/ferrite".into(),
    };
    let ServerMessage::Welcome { error, .. } = welcome(generation, server.clone(), "b-1".into(), 0, ServerId::new("s-1"), 0, "i-1".into(), 0)
    else {
        panic!("a welcome");
    };
    assert_eq!(error.unwrap().code, ErrorCode::UnsupportedGeneration);
    let ServerMessage::Welcome { error, .. } = welcome(GENERATION, server, "b-1".into(), 0, ServerId::new("s-1"), 0, "i-1".into(), 0) else {
        panic!("a welcome");
    };
    assert_eq!(error, None);
}

/// A record kind from a newer Store schema is skipped by an older window,
/// not a reason to drop the connection.
#[test]
fn an_unknown_record_kind_decodes_and_is_skipped() {
    let ServerMessage::Input { input, .. } = decode(&tolerance("unknown_record")).unwrap() else {
        panic!("an input");
    };
    assert_eq!(input, WireInput::Record(WireRecord::Unknown));
    assert_eq!(incoming(&input, 1, crate::clock::instant()), None);
}

#[test]
fn an_unknown_live_kind_decodes_and_is_skipped() {
    let ServerMessage::HistoryEnd { live, .. } = decode(&tolerance("unknown_live")).unwrap() else {
        panic!("a history end");
    };
    assert_eq!(live, vec![WireInput::Live(Live::Unknown)]);
    assert_eq!(incoming(&live[0], 1, crate::clock::instant()), None);
}

/// Every input kind the Engine applies comes back out of the wire as the
/// same input: what lets a mirror equal the Engine.
#[test]
fn applied_inputs_survive_the_wire() {
    let at = crate::clock::instant();
    let core_decision = crate::Decision::try_from(&question_decision()).unwrap();
    let subject = Subject::Subagent(AgentKey::from_stored("[\"claude\",\"r\",\"a\"]".into()));
    let main = |event| ActivityInput::Main {
        input: Input::Event(event),
        at,
    };
    let observe = |event| ActivityInput::Observe {
        generation: 3,
        event,
        at,
    };
    let cases = vec![
        main(SessionEvent::TextDelta { text: "hi".into() }),
        ActivityInput::Main {
            input: Input::Prompt("go".into()),
            at,
        },
        ActivityInput::Main {
            input: Input::Notice("note".into()),
            at,
        },
        ActivityInput::Main {
            input: Input::Revived,
            at,
        },
        main(SessionEvent::DecisionRequested {
            decision: core_decision.clone(),
        }),
        main(SessionEvent::Commands {
            commands: vec![crate::SessionCommand {
                name: "review".into(),
                description: "Review".into(),
                path: None,
                source: None,
            }],
        }),
        main(SessionEvent::PermissionMode {
            mode: "plan".into(),
        }),
        main(SessionEvent::Models {
            models: vec![model("opus")],
        }),
        main(SessionEvent::RateLimits(crate::RateLimits::from([crate::RateLimitWindow::new(crate::LimitWindow::five_hour(), 0.5, Some(9))]))),
        main(SessionEvent::McpServers {
            servers: vec![crate::McpServer {
                name: "github".into(),
                status: crate::McpStatus::Failed,
                error: Some("refused".into()),
            }],
        }),
        main(SessionEvent::McpAuthorization {
            server: "github".into(),
            url: None,
        }),
        observe(ActivityEvent::Content {
            key: AgentKey::from_stored("[\"claude\",\"r\",\"a\"]".into()),
            id: None,
            event: ExecutionEvent::TextDelta {
                text: "child".into(),
            },
        }),
        observe(ActivityEvent::Decision {
            subject: Some(subject.clone()),
            decision: core_decision,
        }),
        observe(ActivityEvent::DecisionReply {
            id: "q".into(),
            error: None,
        }),
        observe(ActivityEvent::DecisionCancelled { id: "q".into() }),
        ActivityInput::Replay(Input::Prompt("before".into())),
        ActivityInput::Replay(Input::Notice("continued on Codex".into())),
        ActivityInput::ReplayEvent(ActivityEvent::Status {
            key: AgentKey::from_stored("[\"claude\",\"r\",\"a\"]".into()),
            state: crate::activity::AgentStatus::Idle,
        }),
        ActivityInput::Connect { generation: 3, at },
        ActivityInput::Disconnect { at },
        ActivityInput::Prompted(subject.clone()),
        ActivityInput::AnswerSubmitted {
            handle: (&handle()).into(),
        },
        ActivityInput::Answered {
            handle: (&handle()).into(),
            allowed: false,
            at,
        },
        ActivityInput::RestoreTimings {
            subject: subject.clone(),
            timings: [("t".to_string(), Duration::from_millis(1500))]
                .into_iter()
                .collect(),
        },
        ActivityInput::Running {
            subject: subject.clone(),
            turn: Some(Duration::from_millis(2500)),
            calls: [("t".to_string(), Duration::from_millis(1500))]
                .into_iter()
                .collect(),
            at,
        },
        ActivityInput::Retain(subject.clone()),
        ActivityInput::Evict(subject),
    ];
    for case in cases {
        let Outgoing::Input(wire) = outgoing(&case, None) else {
            panic!("{case:?} crosses as an input");
        };
        let line = encode(&wire);
        let wire: WireInput = decode(line.strip_suffix(b"\n").unwrap()).unwrap();
        assert_eq!(incoming(&wire, 3, at).as_ref(), Some(&case), "{wire:?}");
    }
}

#[test]
fn a_tool_draft_crosses_as_its_own_latest_wins_message() {
    let draft = ActivityInput::Main {
        input: Input::Event(SessionEvent::ToolDraft {
            id: "toolu_09".into(),
            name: "show_visual".into(),
            input: json!({"html": "<p"}),
        }),
        at: crate::clock::instant(),
    };
    assert_eq!(
        outgoing(&draft, None),
        Outgoing::ToolDraft {
            id: "toolu_09".into(),
            name: "show_visual".into(),
            input: json!({"html": "<p"}),
        }
    );
    assert_eq!(
        outgoing(&ActivityInput::DrainHighlights, None),
        Outgoing::Local
    );
}

#[test]
fn answers_and_decisions_convert_both_ways() {
    for decision in [decision(), question_decision(), form_decision()] {
        let core = crate::Decision::try_from(&decision).unwrap();
        assert_eq!(WireDecision::from(&core), decision);
    }
    for answer in [
        WireAnswer::Allow { input: json!({}) },
        WireAnswer::Deny {
            message: "no".into(),
        },
        WireAnswer::AllowAlways {
            input: json!({}),
            suggestion: json!("rule"),
        },
        WireAnswer::Choose { value: json!(2) },
        WireAnswer::Questions {
            answers: vec![WireQuestionAnswer {
                picks: vec![1],
                other: None,
            }],
        },
        WireAnswer::Form {
            values: json!({"name": "x"}),
        },
        WireAnswer::Cancel,
    ] {
        let core = crate::DecisionAnswer::try_from(&answer).unwrap();
        assert_eq!(WireAnswer::from(&core), answer);
    }
    assert!(crate::DecisionAnswer::try_from(&WireAnswer::Unknown).is_err());
}

/// A Decision of a kind this window does not know is still one it can
/// see and refuse.
#[test]
fn an_unknown_decision_kind_reads_as_one_this_window_cannot_draw() {
    let decision = WireDecision {
        kind: WireDecisionKind::Unknown,
        ..decision()
    };
    let core = crate::Decision::try_from(&decision).unwrap();
    assert!(matches!(core.kind, crate::DecisionKind::Unsupported { .. }));
}

/// A review's commit scope reads commit ids and nothing else: an option
/// or a revision range is refused before git sees it.
#[test]
fn a_review_reads_only_commit_ids() {
    let id = "9a31c76e0d4b5f1a2c3d4e5f60718293a4b5c6d7";
    let oldest = "1f2e3d4c5b6a79880716253443526170f8e9dacb";
    assert_eq!(
        WireScope::Commit.read(Some(id.into()), None),
        Some(Read::Commits(CommitPick::single(id)))
    );
    assert_eq!(
        WireScope::Commit.read(Some(id.into()), Some(oldest.into())),
        Some(Read::Commits(CommitPick {
            oldest: oldest.into(),
            newest: id.into(),
        }))
    );
    for refused in ["--output=/tmp/x", "main..HEAD", ""] {
        assert_eq!(
            WireScope::Commit.read(Some(refused.into()), None),
            None,
            "{refused}"
        );
        assert_eq!(
            WireScope::Commit.read(Some(id.into()), Some(refused.into())),
            None,
            "since {refused}"
        );
    }
    assert_eq!(WireScope::Commit.read(None, None), None);
    assert_eq!(WireScope::LastTurn.read(None, None), Some(Read::LastTurn));
    assert_eq!(WireScope::Unknown.read(None, None), None);
}

/// A run of commits goes over the wire as its two ends and comes back the
/// same pick; one commit sends no `since`.
#[test]
fn a_commit_run_round_trips_through_review_read() {
    let path = Path::new("/home/me/src/ferrite");
    for pick in [
        CommitPick::single("9a31c76e"),
        CommitPick {
            oldest: "1f2e3d4c".into(),
            newest: "9a31c76e".into(),
        },
    ] {
        let read = Read::Commits(pick);
        let Op::ReviewRead {
            scope,
            commit,
            since,
            ..
        } = Op::review_read(path, &read)
        else {
            unreachable!("review_read builds a ReviewRead");
        };
        assert_eq!(scope.read(commit, since), Some(read));
    }
}

/// A `review_diff` names only what a Server from before `review_read`
/// reads: a last turn or a run of commits is never sent as something less.
#[test]
fn review_diff_names_only_what_an_older_server_reads() {
    let path = Path::new("/home/me/src/ferrite");
    let single = Read::Commits(CommitPick::single("9a31c76e"));
    for read in [Read::Uncommitted, Read::Branch, single] {
        let Some(Op::ReviewDiff { scope, commit, .. }) = Op::review_diff(path, &read) else {
            panic!("{read:?} is a review_diff");
        };
        assert_eq!(scope.read(commit, None), Some(read));
    }
    let run = Read::Commits(CommitPick {
        oldest: "1f2e3d4c".into(),
        newest: "9a31c76e".into(),
    });
    assert_eq!(Op::review_diff(path, &run), None);
    assert_eq!(Op::review_diff(path, &Read::LastTurn), None);
}

/// A Server that names the sandbox its provider announced sends it with the
/// Thread; an older one sends none, and the card then claims none.
#[test]
fn a_threads_announced_sandbox_crosses_the_wire_and_may_be_absent() {
    let mut said = state();
    said.sandbox = Some("workspace-write".into());
    let wire = serde_json::to_value(&said).unwrap();
    assert_eq!(wire["sandbox"], "workspace-write");
    let heard: ThreadState = serde_json::from_value(wire).unwrap();
    assert_eq!(heard.sandbox.as_deref(), Some("workspace-write"));
    let older = serde_json::to_value(state()).unwrap();
    assert!(older.get("sandbox").is_none());
    let heard: ThreadState = serde_json::from_value(older).unwrap();
    assert_eq!(heard.sandbox, None);
}

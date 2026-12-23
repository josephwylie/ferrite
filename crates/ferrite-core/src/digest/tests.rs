use std::time::Duration;

use super::*;
use crate::activity::{
    Activity, ActivityEvent, ActivityInput, AgentInfo, AgentKey, ExecutionEvent, Subject,
};
use crate::protocol::{WireOutcome, WireStatus, WireSubject};
use crate::provider::Provider;
use crate::transcript::Input;
use crate::{SessionEvent, ThreadId, ToolResult};

/// The Wall card of a Thread that holds all of its history.
fn wall_card(transcript: &Transcript, decision: Option<&Decision>) -> WallCard {
    let rows: Vec<Row> = transcript.rows().collect();
    WallCard::of(transcript, &rows, decision)
}

/// A Thread's Activity with a live Session, the operator's prompt out.
fn asked(prompt: &str) -> Activity {
    let mut activity = Activity::default();
    activity.apply(ActivityInput::Connect { generation: 1 });
    activity.apply(ActivityInput::Main {
        input: Input::Prompt(prompt.into()),
        at: crate::clock::instant(),
    });
    activity
}

fn said(activity: &mut Activity, event: SessionEvent) {
    activity.apply(ActivityInput::Main {
        input: Input::Event(event),
        at: crate::clock::instant(),
    });
}

fn ran(activity: &mut Activity, id: &str, command: &str, output: Option<&str>) {
    said(
        activity,
        SessionEvent::ToolStarted {
            id: id.into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
        },
    );
    if let Some(output) = output {
        said(
            activity,
            SessionEvent::ToolCompleted {
                id: id.into(),
                output: output.into(),
                is_error: output.contains("FAILED"),
                result: ToolResult::Opaque,
            },
        );
    }
}

fn bash_decision(call: &str, command: &str) -> Decision {
    Decision {
        delivery: Default::default(),
        kind: Default::default(),
        policy: Default::default(),
        id: "perm".into(),
        tool_use_id: call.into(),
        tool_name: "Bash".into(),
        description: String::new(),
        input: serde_json::json!({ "command": command }),
        suggestions: vec![],
    }
}

/// The nav row, the Wall card and the clocks read a working Thread from
/// its digest alone: what Main does, since when, and its tile.
#[test]
fn a_working_thread_digests_its_turn_and_its_tile() {
    let _clock = crate::clock::ThreadFixture::install(chrono::Local::now());
    let boot = crate::clock::instant();
    let mut activity = asked("make the suite pass");
    ran(
        &mut activity,
        "t1",
        "cargo test",
        Some("test result: FAILED. 357 passed; 2 failed"),
    );
    ran(&mut activity, "t2", "cargo test -p ferrite", None);

    let digest = Digest::of(ThreadId::new(1), activity.view(), None, boot);

    assert_eq!(digest.status, WireStatus::Streaming);
    assert!(digest.working);
    assert!(digest.operator_turn);
    assert_eq!(digest.turn_started_ms, Some(0));
    assert_eq!(digest.turns, 1);
    assert!(digest.pending.is_empty());
    assert_eq!(digest.wall.failing_count, Some(2));
}

/// A Decision reaches every surface that answers or counts it — the bell,
/// ⌘D, a tile's quick answers — through the digest, its handle with it.
#[test]
fn a_pending_decision_is_in_the_digest_with_its_handle() {
    let boot = crate::clock::instant();
    let mut activity = asked("tidy the issues");
    ran(&mut activity, "t3", "gh issue close 212", None);
    said(
        &mut activity,
        SessionEvent::DecisionRequested {
            decision: bash_decision("t3", "gh issue close 212"),
        },
    );

    let digest = Digest::of(ThreadId::new(1), activity.view(), None, boot);

    let pending = activity.view().decisions();
    assert_eq!(digest.pending.len(), 1);
    assert_eq!(digest.pending[0].thread, ThreadId::new(1));
    assert_eq!(digest.pending[0].handle, (&pending[0].handle).into());
    assert_eq!(digest.pending[0].decision, (&pending[0].decision).into());
    assert_eq!(digest.wall.context, "Bash \u{b7} gh issue close 212");
}

/// The bell and a toast word a finished turn from its digest: its one
/// paragraph answer and how long it worked, or the tests it left failing.
#[test]
fn a_finished_turn_digests_its_answer_or_its_failing_tests() {
    let boot = crate::clock::instant();
    let mut activity = asked("rename the flag");
    said(
        &mut activity,
        SessionEvent::TextDelta {
            text: "Renamed it everywhere.".into(),
        },
    );
    said(
        &mut activity,
        SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
    );

    let done = Digest::of(ThreadId::new(1), activity.view(), None, boot);

    assert_eq!(done.status, WireStatus::Idle);
    assert!(!done.working);
    assert_eq!(done.outcome, Some(WireOutcome::Completed));
    assert_eq!(
        done.finish.answer.as_deref(),
        Some("Renamed it everywhere.")
    );
    assert_eq!(done.finish.failing_tests, None);

    activity.apply(ActivityInput::Main {
        input: Input::Prompt("and run the tests".into()),
        at: crate::clock::instant(),
    });
    ran(
        &mut activity,
        "t4",
        "cargo test",
        Some("test result: FAILED. 40 passed; 1 failed; 0 ignored"),
    );
    said(
        &mut activity,
        SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
    );

    let red = Digest::of(ThreadId::new(1), activity.view(), None, boot);

    assert_eq!(red.turns, 2);
    assert_eq!(
        red.finish.failing_tests.as_deref(),
        Some("40 passed; 1 failed")
    );
}

/// The bell words a turn's answer whole: a plan update and the next-steps box
/// after the report leave it the answer, and a closing line after the box
/// is part of it, never the answer alone.
#[test]
fn a_finished_turns_answer_reads_across_a_plan_update_and_the_next_steps() {
    let boot = crate::clock::instant();
    let finished = |closing: Option<&str>| {
        let mut activity = asked("fix the parser");
        ran(&mut activity, "t1", "cargo test", Some("ok"));
        said(
            &mut activity,
            SessionEvent::TextDelta {
                text: "Fixed the parser.".into(),
            },
        );
        for (id, name, input) in [
            (
                "p1",
                "TodoWrite",
                serde_json::json!({ "todos": [{ "content": "Fix it", "status": "completed" }] }),
            ),
            (
                "w1",
                crate::next_steps::CLAUDE_NAME,
                serde_json::json!({ "next": ["Commit these changes"] }),
            ),
        ] {
            said(
                &mut activity,
                SessionEvent::ToolStarted {
                    id: id.into(),
                    name: name.into(),
                    input,
                },
            );
            said(
                &mut activity,
                SessionEvent::ToolCompleted {
                    id: id.into(),
                    output: "done".into(),
                    is_error: false,
                    result: ToolResult::Opaque,
                },
            );
        }
        if let Some(closing) = closing {
            said(
                &mut activity,
                SessionEvent::TextDelta {
                    text: closing.into(),
                },
            );
        }
        said(
            &mut activity,
            SessionEvent::TurnEnded {
                outcome: TurnOutcome::Completed,
                cost_usd: None,
            },
        );
        Digest::of(ThreadId::new(1), activity.view(), None, boot).finish.answer
    };
    assert_eq!(finished(None).as_deref(), Some("Fixed the parser."));
    assert_eq!(finished(Some("The buttons below commit it.")), None);
}

/// A tile showing a Subagent reads that Subagent's card, so the digest
/// carries the card of the Subject the windows show beside Main's: none
/// of its words, as Main's has none.
#[test]
fn a_shown_subagent_digests_its_own_tile() {
    let boot = crate::clock::instant();
    let mut activity = asked("split the work");
    let key = AgentKey::new(Provider::Claude, "root", "child");
    let mut info = AgentInfo::new(key.clone());
    info.parent = Some(Subject::Main);
    activity.apply(ActivityInput::Observe {
        generation: 1,
        event: ActivityEvent::Discovered(info),
        at: crate::clock::instant(),
    });
    activity.apply(ActivityInput::Observe {
        generation: 1,
        event: ActivityEvent::Content {
            key: key.clone(),
            id: None,
            event: ExecutionEvent::TextDelta {
                text: "Reading the spike notes".into(),
            },
        },
        at: crate::clock::instant(),
    });
    let subject = Subject::Subagent(key);

    let digest = Digest::of(ThreadId::new(1), activity.view(), Some(&subject), boot);

    assert_eq!(digest.subagents, 1);
    let shown = digest.shown.expect("the shown Subagent's card");
    assert_eq!(shown.subject, WireSubject::from(&subject));
    assert_eq!(shown.wall.working, "Working");
    assert!(!format!("{shown:?}").contains("spike notes"));
    assert_eq!(
        Digest::of(
            ThreadId::new(1),
            activity.view(),
            Some(&Subject::Main),
            boot
        )
        .shown,
        None
    );
}

/// The wall card folds everything the L3 recipe needs that is not an
/// O(1) read — built on change, never per frame.
#[test]
fn the_wall_card_folds_progress_result_and_context_lines() {
    let mut transcript = Transcript::default();
    for (id, subject) in [("1", "a"), ("2", "b"), ("3", "c"), ("4", "d")] {
        transcript.apply(Input::Event(SessionEvent::Progress {
            event: crate::progress::ProgressEvent::Task {
                id: id.into(),
                subject: subject.into(),
                status: Some(crate::progress::StepStatus::Pending),
                deleted: false,
            },
        }));
    }
    for task in ["1", "2", "3"] {
        transcript.apply(Input::Event(SessionEvent::Progress {
            event: crate::progress::ProgressEvent::Task {
                id: task.into(),
                subject: String::new(),
                status: Some(crate::progress::StepStatus::Completed),
                deleted: false,
            },
        }));
    }
    let plan = &transcript.progress().plan;
    assert_eq!(plan.len(), 4);
    assert_eq!(
        plan.iter()
            .filter(|step| step.status == crate::progress::StepStatus::Completed)
            .count(),
        3
    );
    let card = wall_card(&transcript, None);
    assert_eq!(card.working.as_str(), "Working");

    // A red suite flips the folded flag and folds the failing line —
    // with the run's own count when its output reported one.
    transcript.apply(Input::Event(SessionEvent::ToolStarted {
        id: "test1".into(),
        name: "Bash".into(),
        input: serde_json::json!({ "command": "cargo test" }),
    }));
    transcript.apply(Input::Event(SessionEvent::ToolCompleted {
        id: "test1".into(),
        output: "test result: FAILED. 357 passed; 2 failed".into(),
        is_error: true,
        result: ToolResult::Opaque,
    }));
    let red = wall_card(&transcript, None);
    assert!(red.tests_failing);
    assert_eq!(red.failing_count, Some(2));

    // A Decision's subject becomes the alert's second line, wearing the
    // tool prefix every Decision surface shares (#22 C7).
    let decision = Decision {
        delivery: Default::default(),
        kind: Default::default(),
        policy: Default::default(),
        id: "perm".into(),
        tool_use_id: "toolu".into(),
        tool_name: "Bash".into(),
        description: "gh issue close 212".into(),
        input: serde_json::Value::Null,
        suggestions: vec![],
    };
    assert_eq!(
        wall_card(&transcript, Some(&decision))
            .context
            .as_str(),
        "Bash \u{b7} gh issue close 212"
    );

    // A closed Session's reason is promoted into the alert line itself
    // (#22 C14).
    let mut closed = Transcript::default();
    closed.apply(Input::Event(SessionEvent::Closed {
        reason: "claude CLI exited with code 1".into(),
    }));
    assert_eq!(
        wall_card(&closed, None).context.as_str(),
        "claude CLI exited with code 1"
    );
}

/// One derivation for every surface that names a Decision (L1 card, L2
/// cell, wall alert) — and the unreadable-request fallback holds even
/// when the provider names no tool at all.
#[test]
fn every_decision_surface_shares_one_subject_derivation() {
    let decision = |tool: &str, description: &str| Decision {
        delivery: Default::default(),
        kind: Default::default(),
        policy: Default::default(),
        id: "perm".into(),
        tool_use_id: "toolu".into(),
        tool_name: tool.into(),
        description: description.into(),
        input: serde_json::Value::Null,
        suggestions: vec![],
    };
    let full = decision("Bash", "gh issue close 212");
    assert_eq!(
        decision_subject(&full).as_str(),
        "Bash \u{b7} gh issue close 212"
    );
    assert!(!decision_subject(&full).contains(':'), "no colon label");
    // No description: the tool's name is the subject.
    let bare = decision("Write", "");
    assert_eq!(decision_subject(&bare).as_str(), "Write");
    // No tool at all: the honest fallback, on both lines.
    let unreadable = decision("", "");
    assert_eq!(
        decision_subject(&unreadable).as_str(),
        "unreadable permission request"
    );
    // The wall's alert context runs through the same derivation.
    let transcript = Transcript::default();
    assert_eq!(
        wall_card(&transcript, Some(&unreadable))
            .context
            .as_str(),
        "unreadable permission request"
    );
}

/// #173, F-A2: a reply streaming as one long paragraph is in every
/// digest the Server folds while it streams, and every window that does
/// not draw the Thread is sent it, so the digest carries none of the
/// reply: the same small digest at 8 KB of reply as at 400 KB.
#[test]
fn a_long_streaming_reply_digests_none_of_itself() {
    let boot = crate::clock::instant();
    let mut activity = asked("write it all down");
    let mut words = 0;
    let mut stream_to = |activity: &mut Activity, bytes: usize| {
        while words * "word ".len() < bytes {
            // A delta of a few hundred words: the fold re-reads the open
            // paragraph on each one.
            let text = "word ".repeat(200);
            words += 200;
            said(activity, SessionEvent::TextDelta { text });
        }
    };

    stream_to(&mut activity, 8 << 10);
    let early = Digest::of(ThreadId::new(1), activity.view(), None, boot);
    stream_to(&mut activity, 400 << 10);
    let late = Digest::of(ThreadId::new(1), activity.view(), None, boot);

    assert_eq!(early, late);
    assert!(!format!("{late:?}").contains("word"), "{late:?}");
    assert!(serde_json::to_vec(&late).unwrap().len() < 512);

    // Done, it is no answer a toast can word.
    said(
        &mut activity,
        SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        },
    );
    let done = Digest::of(ThreadId::new(1), activity.view(), None, boot);
    assert_eq!(done.finish.answer, None);
    assert!(serde_json::to_vec(&done).unwrap().len() < 512);
}

#[test]
fn a_finished_turn_reads_its_length_as_the_tile_says_it() {
    assert_eq!(worked_label(Duration::from_secs(192)), "3m 12s");
    assert_eq!(worked_label(Duration::from_secs(41)), "41s");
}

#[test]
fn a_failing_run_is_summed_up_by_its_two_counts() {
    assert_eq!(
        failing_tests("running 359 tests\ntest result: FAILED. 357 passed; 2 failed; 0 ignored"),
        Some("357 passed; 2 failed".into())
    );
    assert_eq!(
        failing_tests("test result: ok. 38 passed; 0 failed; 0 ignored"),
        None,
        "a green run is no failure"
    );
    assert_eq!(failing_tests("nothing ran"), None);
}

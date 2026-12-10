//! A turn's next steps (HD58): the agent's `next_steps` call becomes the
//! turn's closing box under its whole answer, never a tool row.

use ferrite_core::transcript::{Body, Input, Transcript};
use ferrite_core::next_steps::{NextSteps, ANSWER, CLAUDE_NAME};
use ferrite_core::{SessionEvent, ToolResult, TurnOutcome};

fn event(transcript: &mut Transcript, event: SessionEvent) {
    transcript.apply(Input::Event(event));
}

fn next_steps(transcript: &mut Transcript, id: &str, input: serde_json::Value) {
    event(
        transcript,
        SessionEvent::ToolStarted {
            id: id.into(),
            name: CLAUDE_NAME.into(),
            input,
        },
    );
    event(
        transcript,
        SessionEvent::ToolCompleted {
            id: id.into(),
            output: ANSWER.into(),
            is_error: false,
            result: ToolResult::Opaque,
        },
    );
}

fn end_turn(transcript: &mut Transcript, outcome: TurnOutcome) {
    event(
        transcript,
        SessionEvent::TurnEnded {
            outcome,
            cost_usd: None,
        },
    );
}

/// Each Block as the operator reads it, in order.
fn read(transcript: &Transcript) -> Vec<String> {
    transcript
        .blocks()
        .iter()
        .map(|block| match (&block.body, &block.markdown) {
            (Body::Prompt(line), _) => format!("prompt: {line}"),
            (Body::NextSteps(steps), _) => format!("next-steps: {}", steps.text()),
            (Body::TurnEnd(end), _) => format!("end: {}", end.text()),
            (_, Some(markdown)) => markdown.trim().to_owned(),
            (body, None) => format!("{body:?}"),
        })
        .collect()
}

/// A log from when the tool also took a recap and a question still reads:
/// the box offers its steps, at most two.
#[test]
fn a_next_steps_call_is_the_turns_box_not_a_tool_row() {
    let mut transcript = Transcript::default();
    transcript.apply(Input::Prompt("fix it".into()));
    next_steps(
        &mut transcript,
        "w",
        serde_json::json!({
            "recap": "Fixed the parser; tests pass.",
            "ask": "Should I also bump the version?",
            "next": ["Commit these changes", "Open a PR", "Merge it"],
        }),
    );
    end_turn(&mut transcript, TurnOutcome::Completed);
    let bodies: Vec<&Body> = transcript.blocks().iter().map(|block| &block.body).collect();
    assert!(
        !bodies.iter().any(|body| matches!(body, Body::Tool(_) | Body::Notice(_))),
        "{bodies:?}"
    );
    let offers: Vec<&NextSteps> = bodies
        .iter()
        .filter_map(|body| match body {
            Body::NextSteps(steps) => Some(steps),
            _ => None,
        })
        .collect();
    assert_eq!(
        offers,
        [&NextSteps {
            call: "w".into(),
            next: vec!["Commit these changes".into(), "Open a PR".into()],
        }]
    );
}

/// Agents call it `next_steps`; a log written when they called it
/// `wrap_up` holds its calls under that name, and a transcript rebuilt from
/// that log still makes them the box, never a tool row.
#[test]
fn a_call_under_either_name_is_the_box() {
    for name in ["mcp__ferrite__next_steps", "mcp__ferrite__wrap_up"] {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("fix it".into()));
        called(
            &mut transcript,
            "w",
            name,
            serde_json::json!({"next": ["Commit these changes"]}),
        );
        end_turn(&mut transcript, TurnOutcome::Completed);
        assert_eq!(
            read(&transcript),
            ["prompt: fix it", "next-steps: Commit these changes"],
            "{name}"
        );
    }
}

/// Agents call the tool before their last words as often as after: the box
/// waits for the turn to end and lands under the whole answer.
#[test]
fn next_steps_land_under_the_answer_written_after_them() {
    let mut transcript = Transcript::default();
    transcript.apply(Input::Prompt("fix it".into()));
    event(
        &mut transcript,
        SessionEvent::TextDelta {
            text: "Fixing the parser.".into(),
        },
    );
    next_steps(
        &mut transcript,
        "w",
        serde_json::json!({"next": ["Commit these changes"]}),
    );
    event(
        &mut transcript,
        SessionEvent::TextDelta {
            text: "Fixed: the parser reads nested lists now.".into(),
        },
    );
    assert_eq!(
        read(&transcript),
        [
            "prompt: fix it",
            "Fixing the parser.",
            "Fixed: the parser reads nested lists now.",
        ],
        "no box while the turn runs"
    );
    end_turn(&mut transcript, TurnOutcome::Completed);
    assert_eq!(
        read(&transcript),
        [
            "prompt: fix it",
            "Fixing the parser.",
            "Fixed: the parser reads nested lists now.",
            "next-steps: Commit these changes",
        ]
    );
}

/// A call that ran and succeeded.
fn called(transcript: &mut Transcript, id: &str, name: &str, input: serde_json::Value) {
    event(
        transcript,
        SessionEvent::ToolStarted {
            id: id.into(),
            name: name.into(),
            input,
        },
    );
    event(
        transcript,
        SessionEvent::ToolCompleted {
            id: id.into(),
            output: "done".into(),
            is_error: false,
            result: ToolResult::Opaque,
        },
    );
}

const REPORT: &str = "Fixed the parser; the suite passes.";
const POSTSCRIPT: &str = "The buttons below commit it.";

/// What an agent does at the end of a turn, in the order it does it.
#[derive(Clone, Copy, Debug)]
enum Step {
    Report,
    Postscript,
    NextSteps,
    /// A plan update, which draws no row of its own.
    Plan,
    Thought,
    Command,
}

fn take(transcript: &mut Transcript, id: &str, step: Step) {
    let said = |transcript: &mut Transcript, text: &str| {
        event(transcript, SessionEvent::TextDelta { text: text.into() })
    };
    match step {
        Step::Report => said(transcript, REPORT),
        Step::Postscript => said(transcript, POSTSCRIPT),
        Step::NextSteps => next_steps(
            transcript,
            id,
            serde_json::json!({"next": ["Commit these changes"]}),
        ),
        Step::Plan => called(
            transcript,
            id,
            "TodoWrite",
            serde_json::json!({"todos": [{"content": "Fix the parser", "status": "completed"}]}),
        ),
        Step::Thought => event(
            transcript,
            SessionEvent::ThinkingDelta {
                text: "Say what the buttons do.".into(),
            },
        ),
        Step::Command => called(
            transcript,
            id,
            "Bash",
            serde_json::json!({"command": "cargo test"}),
        ),
    }
}

/// A turn's reply is everything its agent said after its last work: the
/// box, a plan update or a thought between the report and a closing line
/// neither cuts the report off nor stands in for it. A turn that ended on
/// work has no reply.
#[test]
fn the_reply_reads_across_the_box_a_plan_update_and_a_thought() {
    use Step::*;
    let whole = format!("{REPORT}\n\n{POSTSCRIPT}");
    let shapes: [(&[Step], Option<&str>); 8] = [
        (&[Command, Report, NextSteps], Some(REPORT)),
        (&[Command, Report, NextSteps, Postscript], Some(&whole)),
        (&[Command, Report, Plan, NextSteps, Postscript], Some(&whole)),
        (&[Command, Report, NextSteps, Thought, Postscript], Some(&whole)),
        (&[Command, Report, Plan, NextSteps], Some(REPORT)),
        (&[Command, Plan, Thought, NextSteps, Report], Some(REPORT)),
        (&[Command, Report], Some(REPORT)),
        (&[Report, Command], None),
    ];
    for (steps, reply) in shapes {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("fix it".into()));
        for (at, step) in steps.iter().enumerate() {
            take(&mut transcript, &format!("call-{at}"), *step);
        }
        end_turn(&mut transcript, TurnOutcome::Completed);
        assert_eq!(
            transcript.turn_result().reply.as_deref(),
            reply,
            "{steps:?}"
        );
    }
}

/// A stopped turn's box stands over its `You stopped` row, which its
/// timing then completes.
#[test]
fn a_stopped_turns_next_steps_stand_over_its_end() {
    let mut transcript = Transcript::default();
    transcript.apply(Input::Prompt("fix it".into()));
    next_steps(
        &mut transcript,
        "w",
        serde_json::json!({"next": ["Try again"]}),
    );
    end_turn(&mut transcript, TurnOutcome::Interrupted);
    transcript.apply(Input::CompletionObservation {
        elapsed_ms: 4_100,
        completed_at: "7:31 pm".into(),
        input_tokens: None,
        output_tokens: None,
        account: None,
    });
    assert_eq!(
        read(&transcript),
        [
            "prompt: fix it",
            "next-steps: Try again",
            "end: You stopped after 4.1s",
        ]
    );
}

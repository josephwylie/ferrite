//! A turn's wrap-up box (HD58): the agent's `wrap_up` call becomes the
//! turn's closing box under its whole answer, never a tool row.

use ferrite_core::transcript::{Body, Input, Transcript};
use ferrite_core::wrap_up::{WrapUp, ANSWER, CLAUDE_NAME};
use ferrite_core::{SessionEvent, ToolResult, TurnOutcome};

fn event(transcript: &mut Transcript, event: SessionEvent) {
    transcript.apply(Input::Event(event));
}

fn wrap_up(transcript: &mut Transcript, id: &str, input: serde_json::Value) {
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
            (Body::WrapUp(wrap), _) => format!("wrap-up: {}", wrap.text()),
            (Body::TurnEnd(end), _) => format!("end: {}", end.text()),
            (_, Some(markdown)) => markdown.trim().to_owned(),
            (body, None) => format!("{body:?}"),
        })
        .collect()
}

/// A log from when the tool also took a recap and a question still reads:
/// the box offers its steps, at most two.
#[test]
fn a_wrap_up_call_is_the_turns_box_not_a_tool_row() {
    let mut transcript = Transcript::default();
    transcript.apply(Input::Prompt("fix it".into()));
    wrap_up(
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
    let wraps: Vec<&WrapUp> = bodies
        .iter()
        .filter_map(|body| match body {
            Body::WrapUp(wrap) => Some(wrap),
            _ => None,
        })
        .collect();
    assert_eq!(
        wraps,
        [&WrapUp {
            call: "w".into(),
            next: vec!["Commit these changes".into(), "Open a PR".into()],
        }]
    );
}

/// Agents call `wrap_up` before their last words as often as after: the box
/// waits for the turn to end and lands under the whole answer.
#[test]
fn a_wrap_up_lands_under_the_answer_written_after_it() {
    let mut transcript = Transcript::default();
    transcript.apply(Input::Prompt("fix it".into()));
    event(
        &mut transcript,
        SessionEvent::TextDelta {
            text: "Fixing the parser.".into(),
        },
    );
    wrap_up(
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
            "wrap-up: Commit these changes",
        ]
    );
}

/// A stopped turn's box stands over its `You stopped` row, which its
/// timing then completes.
#[test]
fn a_stopped_turns_wrap_up_stands_over_its_end() {
    let mut transcript = Transcript::default();
    transcript.apply(Input::Prompt("fix it".into()));
    wrap_up(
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
    });
    assert_eq!(
        read(&transcript),
        [
            "prompt: fix it",
            "wrap-up: Try again",
            "end: You stopped after 4.1s",
        ]
    );
}

//! `next_steps`: the steps an agent offers at the end of a turn that did
//! work (HD58, Claude's turn box, `claude-desktop-transcript-handoff.md`
//! §13). At most two, each a button under the turn's answer whose words are
//! exactly what is sent. The answer itself stays in the agent's message.
//!
//! Offered to agents as `next_steps` on Ferrite's in-band server beside
//! `show_visual` (`providers::claude::mcp`); the transcript folds the call
//! into its own row (`Body::NextSteps`), never a tool row, and places it at
//! the turn's end whenever the agent called it. Like a visual, it needs no
//! persistence of its own: the call's input is durable history.

use serde_json::{json, Value};

use crate::transcript::{Block, Body};

/// The tool's name inside Ferrite's server (`visual::SERVER`).
pub const TOOL: &str = "next_steps";
/// What Claude calls it.
pub const CLAUDE_NAME: &str = "mcp__ferrite__next_steps";
/// What Claude called it before, as older logs hold its calls.
const FORMER_CLAUDE_NAME: &str = "mcp__ferrite__wrap_up";

/// How many next steps a box offers; the first is the one recommended.
pub const MAX_NEXT: usize = 2;

/// Whether a call (as the provider names it) is this tool, under either
/// name: a transcript is rebuilt from its log.
pub fn is_tool(name: &str) -> bool {
    name == CLAUDE_NAME || name == FORMER_CLAUDE_NAME
}

/// A turn's next steps, as its row shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NextSteps {
    /// The call it came from.
    pub call: String,
    /// What the operator can send next, recommended first; never more than
    /// `MAX_NEXT`, never empty words.
    pub next: Vec<String>,
}

impl NextSteps {
    /// Read off the call's input. Anything malformed is dropped rather than
    /// refused: the box shows what is usable. A log written when the tool
    /// also took a recap and a question still reads; only its steps count.
    pub fn from_input(call: String, input: &Value) -> Self {
        Self {
            call,
            next: input["next"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|step| !step.is_empty())
                // A label is sent back as the next prompt: one that would
                // run a command or a `!` shell line is not a next step.
                .filter(|step| !step.starts_with(['/', '!']))
                .take(MAX_NEXT)
                .map(str::to_owned)
                .collect(),
        }
    }

    /// Whether the turn gets a box: only a step to press makes one.
    pub fn shows_box(&self) -> bool {
        !self.next.is_empty()
    }

    /// Its words for copy and search: each step.
    pub fn text(&self) -> String {
        self.next.join("\n")
    }
}

/// The next steps on offer: the last a turn placed, with a step and no
/// prompt after it. The operator has gone past any other: it is spent.
pub fn offered<'a>(
    blocks: impl IntoIterator<Item = &'a Block, IntoIter: DoubleEndedIterator>,
) -> Option<&'a NextSteps> {
    blocks
        .into_iter()
        .rev()
        .find_map(|block| match &block.body {
            Body::Prompt(_) => Some(None),
            Body::NextSteps(steps) => Some(Some(steps)),
            _ => None,
        })
        .flatten()
        .filter(|steps| steps.shows_box())
}

/// The tool's description, as the agent reads it. It names no moment to call
/// and asks for no silence afterwards: a turn cannot end on a tool call, so
/// an agent always writes after one, and the transcript places the buttons
/// under the whole answer either way.
pub const DESCRIPTION: &str = "Offers the operator one or two next-step buttons. They appear at the \
bottom of your reply when your turn ends, wherever in the turn you call this, so call it when it suits \
you; just before your final message works well. It never replaces or shortens your reply: say what you \
did, what you found and any question for the operator in your message, as you normally would. Use it \
only when there is an obvious next step.";

/// The tool's input schema.
pub fn input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "next": {
                "type": "array",
                "items": {"type": "string"},
                "maxItems": MAX_NEXT,
                "description": "One or two buttons, best first. A pressed button sends its words to you as the operator's next prompt, so write each as that instruction: \"Commit these changes\", \"Run the full test suite\"."
            }
        },
        "required": ["next"],
        "additionalProperties": false
    })
}

/// What the call is answered with: the box is drawn from its input.
pub const ANSWER: &str = "The buttons will appear at the bottom of your reply when your turn ends.";

#[cfg(test)]
mod tests {
    use super::*;

    /// Two usable steps at most; blank words and a step that would run a
    /// command are not steps. A log's recap and question are not shown.
    #[test]
    fn next_steps_keep_two_usable_steps() {
        let read = |input: Value| NextSteps::from_input("c".into(), &input);
        let kept = read(json!({
            "recap": "Fixed the parser.",
            "ask": "Commit?",
            "next": [" Commit ", " ", "/clear", "!rm x", "Push", "Merge"],
        }));
        assert_eq!(kept.next, ["Commit", "Push"]);
        assert_eq!(kept.text(), "Commit\nPush");
        assert!(kept.shows_box());
        let stepless = read(json!({"recap": "Done.", "ask": "Commit?", "blocked": true}));
        assert!(stepless.next.is_empty() && !stepless.shows_box());
    }
}

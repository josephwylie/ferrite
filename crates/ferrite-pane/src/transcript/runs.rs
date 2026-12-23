//! How a Block reads among its neighbours: the run it folds into, whether it
//! draws at all, and its call's standing.

use ferrite_core::transcript::tools::{self, ToolKind};
use ferrite_core::transcript::{Block, Body, ToolBlock, ToolState};

use super::rows::RowShape;

/// The run a step folds into with the steps beside it: the prototype's
/// work groups, one per kind of work. Steps of different runs never share
/// a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Run {
    /// Thoughts: `Thought (×3)`.
    Thoughts,
    /// Routine calls that look: reads, listings, searches, fetches — `Read
    /// 3 files`.
    Looks,
    /// Routine calls that act: commands, edits, an MCP call — `Ran 4
    /// commands and changed 9 files`.
    Acts,
    /// Agent calls: Claude's `Ran 2 agents` card.
    Agents,
}

/// The run a call folds into, by its policy. A question, a visual or a
/// checklist call that failed has none: it keeps a row of its own and ends
/// the group before it. Decided by the tool's policy, never by a result
/// still to come; a `delegate_task` call joins the agents' once its
/// Delegate answers for it (`RowShape::agents`).
pub(super) fn run_of(tool: &ToolBlock, shape: &RowShape) -> Option<Run> {
    if shape.agents.draws(tool) {
        return Some(Run::Agents);
    }
    let policy = tools::policy(&tool.name);
    (policy.grouping == tools::Grouping::RollsUp).then_some(match policy.kind {
        ToolKind::Read | ToolKind::List | ToolKind::Search | ToolKind::Fetch | ToolKind::WebSearch => Run::Looks,
        _ => Run::Acts,
    })
}

/// The run a block folds into with its neighbours (`Run`): a call's
/// (`run_of`), though a routine call that failed stands on a row of its
/// own while a failed agent stays on its card, which counts it; a
/// thought, the thoughts'.
pub(super) fn run_at(block: &Block, shape: &RowShape) -> Option<Run> {
    if block.markdown.is_some() {
        return None;
    }
    match &block.body {
        Body::Tool(tool) => run_of(tool, shape)
            .filter(|run| *run == Run::Agents || !matches!(tool.state, ToolState::Failed(_))),
        Body::Thinking(_) => Some(Run::Thoughts),
        _ => None,
    }
}

/// A block that projects to no row: blank thinking, an answered
/// request's record, the `opened in` note, the call a pending Decision
/// gates, a checklist call that did not fail (`ToolBlock::draws_row`) and
/// a completed turn's end (its fold says how long it worked). A group of
/// calls reads across it.
pub(super) fn draws_nothing(block: &Block, shape: &RowShape) -> bool {
    if block.markdown.is_some() {
        return false;
    }
    match &block.body {
        Body::Thinking(text) => text.trim().is_empty(),
        Body::Meta(text) => ferrite_core::transcript::is_decision_record(text),
        Body::Notice(text) => ferrite_core::transcript::is_opened_notice(text),
        Body::Tool(tool) => is_gated(tool, shape) || !tool.draws_row(),
        Body::TurnEnd(end) => end.completed(),
        _ => false,
    }
}

/// The call a pending Decision gates waits in the Decision itself; it
/// shows once answered.
fn is_gated(tool: &ToolBlock, shape: &RowShape) -> bool {
    tool.state == ToolState::Running
        && shape
            .pending_call
            .as_deref()
            .is_some_and(|pending| gated(&tool.call, pending))
}

/// Whether `call` is the call a pending Decision gates: the same id, or the
/// provider's item id inside an attributed key (`["turn","item"]`).
pub fn gated(call: &str, pending: &str) -> bool {
    call == pending || call.ends_with(&format!("\"{pending}\"]"))
}

/// Whether `stand` changes `block`.
pub(super) fn stands_otherwise(block: &Block, shape: &RowShape) -> bool {
    matches!(&block.body, Body::Tool(tool) if shape.agents.get(&tool.call).is_some()
        || shape.workspace.as_deref().is_some_and(|root| super::relative_argument(tool, root).is_some()))
}

/// `block` as its rows read it: an agent's call with its agent's standing,
/// a path under the checkout relative to it.
pub(super) fn stand(block: &mut Block, shape: &RowShape) {
    let Body::Tool(tool) = &mut block.body else {
        return;
    };
    shape.agents.stand(tool);
    if let Some(root) = &shape.workspace {
        super::relative_call(tool, root);
    }
}

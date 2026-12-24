//! What a provider's work says, of whichever Subject does it.

use super::*;

/// Deliberately nonrecursive: execution cannot initialize or close a Session.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecutionEvent {
    Progress {
        event: crate::progress::ProgressEvent,
    },
    ContentBoundary,
    ReasoningSummaryPart {
        item_id: String,
        summary_index: u64,
        text: String,
        snapshot: bool,
    },
    ToolOutputDelta {
        id: String,
        text: String,
    },
    FileChanges {
        id: String,
        edits: Vec<crate::FileEdit>,
    },
    TurnDiff {
        turn_id: String,
        diff: String,
    },
    TextDelta {
        text: String,
    },
    ThinkingDelta {
        text: String,
    },
    ReasoningSummaryDelta {
        text: String,
        summary_index: u64,
    },
    /// Completed block. Content.id identifies the delivery frame, not message.id.
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    /// Authoritative completed item. Content.id matches the delta stream/item.
    TextSnapshot {
        text: String,
    },
    ThinkingSnapshot {
        text: String,
    },
    /// Removes previously attributed content by its provider-owned identity.
    Retract {
        ids: Vec<String>,
    },
    Prompt {
        text: String,
    },
    Notice {
        text: String,
    },
    /// The operator's answer to a Decision that held the work.
    Answered {
        allowed: bool,
        tool_name: String,
    },
    ToolStarted {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolCompleted {
        id: String,
        output: String,
        is_error: bool,
        result: ToolResult,
    },
    TurnEnded {
        outcome: TurnOutcome,
        cost_usd: Option<f64>,
    },
    TokenUsage {
        total_tokens: u64,
        input_tokens: u64,
        cached_input_tokens: u64,
        output_tokens: u64,
        reasoning_output_tokens: u64,
        context_window: Option<u64>,
    },
    ContextUsage {
        total_tokens: u64,
        context_window: Option<u64>,
    },
    UsageDetails {
        details: crate::UsageDetails,
    },
}

impl ExecutionEvent {
    pub fn from_session(event: &SessionEvent) -> Option<Self> {
        Some(match event {
            SessionEvent::Progress { event } => Self::Progress {
                event: event.clone(),
            },
            SessionEvent::ContentBoundary => Self::ContentBoundary,
            SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            } => Self::ReasoningSummaryPart {
                item_id: item_id.clone(),
                summary_index: *summary_index,
                text: text.clone(),
                snapshot: *snapshot,
            },
            SessionEvent::ToolOutputDelta { id, text } => Self::ToolOutputDelta {
                id: id.clone(),
                text: text.clone(),
            },
            SessionEvent::FileChanges { id, edits } => Self::FileChanges {
                id: id.clone(),
                edits: edits.clone(),
            },
            SessionEvent::TurnDiff { turn_id, diff } => Self::TurnDiff {
                turn_id: turn_id.clone(),
                diff: diff.clone(),
            },
            SessionEvent::TextDelta { text } => Self::TextDelta { text: text.clone() },
            SessionEvent::ThinkingDelta { text } => Self::ThinkingDelta { text: text.clone() },
            SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            } => Self::ReasoningSummaryDelta {
                text: text.clone(),
                summary_index: *summary_index,
            },
            SessionEvent::ToolStarted { id, name, input } => Self::ToolStarted {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            },
            SessionEvent::ToolCompleted {
                id,
                output,
                is_error,
                result,
            } => Self::ToolCompleted {
                id: id.clone(),
                output: output.clone(),
                is_error: *is_error,
                result: result.clone(),
            },
            SessionEvent::TurnEnded { outcome, cost_usd } => Self::TurnEnded {
                outcome: outcome.clone(),
                cost_usd: *cost_usd,
            },
            SessionEvent::TokenUsage {
                total_tokens,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
                context_window,
            } => Self::TokenUsage {
                total_tokens: *total_tokens,
                input_tokens: *input_tokens,
                cached_input_tokens: *cached_input_tokens,
                output_tokens: *output_tokens,
                reasoning_output_tokens: *reasoning_output_tokens,
                context_window: *context_window,
            },
            SessionEvent::ContextUsage {
                total_tokens,
                context_window,
            } => Self::ContextUsage {
                total_tokens: *total_tokens,
                context_window: *context_window,
            },
            SessionEvent::UsageDetails { details } => Self::UsageDetails {
                details: details.clone(),
            },
            _ => return None,
        })
    }

    pub fn into_input(self) -> Input {
        Input::Event(match self {
            Self::Progress { event } => SessionEvent::Progress { event },
            Self::ContentBoundary => SessionEvent::ContentBoundary,
            Self::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            } => SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            },
            Self::ToolOutputDelta { id, text } => SessionEvent::ToolOutputDelta { id, text },
            Self::FileChanges { id, edits } => SessionEvent::FileChanges { id, edits },
            Self::TurnDiff { turn_id, diff } => SessionEvent::TurnDiff { turn_id, diff },
            Self::TextDelta { text } | Self::TextSnapshot { text } => {
                SessionEvent::TextDelta { text }
            }
            Self::Text { text } => SessionEvent::TextDelta {
                text: format!("{text}\n\n"),
            },
            Self::ThinkingDelta { text }
            | Self::Thinking { text }
            | Self::ThinkingSnapshot { text } => SessionEvent::ThinkingDelta { text },
            Self::Retract { .. } => unreachable!("retractions are folded before transcript input"),
            Self::ReasoningSummaryDelta {
                text,
                summary_index,
            } => SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            },
            Self::Prompt { text } => return Input::Prompt(text),
            Self::Notice { text } => return Input::Notice(text),
            Self::Answered { allowed, tool_name } => {
                return Input::Answered { allowed, tool_name }
            }
            Self::ToolStarted { id, name, input } => SessionEvent::ToolStarted { id, name, input },
            Self::ToolCompleted {
                id,
                output,
                is_error,
                result,
            } => SessionEvent::ToolCompleted {
                id,
                output,
                is_error,
                result,
            },
            Self::TurnEnded { outcome, cost_usd } => SessionEvent::TurnEnded { outcome, cost_usd },
            Self::TokenUsage {
                total_tokens,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
                context_window,
            } => SessionEvent::TokenUsage {
                total_tokens,
                input_tokens,
                cached_input_tokens,
                output_tokens,
                reasoning_output_tokens,
                context_window,
            },
            Self::ContextUsage {
                total_tokens,
                context_window,
            } => SessionEvent::ContextUsage {
                total_tokens,
                context_window,
            },
            Self::UsageDetails { details } => SessionEvent::UsageDetails { details },
        })
    }
}

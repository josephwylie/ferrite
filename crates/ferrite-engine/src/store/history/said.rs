//! What one record of a log says of its Subject, whichever of the schema's
//! two spellings (a bare Main record or an attributed observation) says it.

use ferrite_core::activity::AgentStatus;
use ferrite_core::thread_log::activity::{Coverage, Execution, PersistedActivity};
use ferrite_core::thread_log::{
    Outcome, PersistedProgress, PersistedToolResult, Record, StoredPhase, StoredRunState,
};
use ferrite_core::UsageScope;

/// Something said of one Subject's conversation.
pub(super) struct Said<'a> {
    /// The Subagent's key as the line gives it; `None` for Main.
    pub key: Option<&'a str>,
    /// The item it belongs to, which a retraction names it by.
    pub item: Option<&'a str>,
    pub what: What<'a>,
    /// Told of the past (`HistoryContent`): it draws, and leaves what the
    /// Subject is doing alone.
    pub past: bool,
    /// An observation of what the Subject did, which says its history is
    /// covered from here.
    pub attributed: bool,
}

pub(super) enum What<'a> {
    Text(&'a str),
    Thought(&'a str),
    /// The whole of an item, in place of what streamed of it.
    Whole {
        thinking: bool,
    },
    /// One part of a reasoning summary, by its item and number.
    Part {
        item: &'a str,
        number: u64,
        text: &'a str,
        whole: bool,
    },
    Retract(&'a [String]),
    /// A complete message, delivered once.
    Message {
        thinking: bool,
    },
    Boundary,
    Prompt {
        wake: bool,
    },
    PromptSent {
        id: Option<&'a str>,
    },
    Clock,
    Notice,
    Start {
        call: &'a str,
        name: &'a str,
        input: &'a serde_json::Value,
    },
    /// Anything else about one call: output, edits.
    Call(&'a str),
    CallProgress {
        call: &'a str,
        message: bool,
        elapsed: Option<u64>,
    },
    Denied(&'a str),
    Finish {
        call: &'a str,
        background: bool,
        failed: bool,
    },
    Caption(&'a [String]),
    Phase {
        phase: StoredPhase,
        detail: &'a str,
    },
    Compacted,
    /// A whole list of a kind, which the changes before it do not outlive.
    List(&'static str),
    ListChange(&'static str),
    Usage {
        input: u64,
        output: u64,
        window: bool,
    },
    /// The newest of its kind is all that counts.
    Latest(&'static str),
    Ended(&'a Outcome),
    RunState(StoredRunState),
    Closed,
    Completed,
    Status(AgentStatus),
    Detached,
    /// Named, with nothing said of what its history covers.
    Introduced,
    Coverage(&'a Coverage),
    Session,
    Rewind(&'a str),
}

impl<'a> Said<'a> {
    fn main(what: What<'a>) -> Self {
        Self {
            key: None,
            item: None,
            what,
            past: false,
            attributed: false,
        }
    }

    fn child(key: &'a str, what: What<'a>) -> Self {
        Self {
            key: Some(key),
            ..Self::main(what)
        }
    }

    /// `None` for the store's bookkeeping, and for what no one Subject's
    /// conversation holds: two names for one Subagent, or a new conversation.
    pub(super) fn of(record: &'a Record) -> Option<Self> {
        let what = match record {
            Record::Facts { .. }
            | Record::Mark { .. }
            | Record::ResumeAt { .. }
            | Record::ConversationReset { .. } => return None,
            Record::Activity { observation } => return Self::observed(observation),
            Record::SummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            } => What::Part {
                item: item_id,
                number: *summary_index,
                text,
                whole: *snapshot,
            },
            Record::Progress { event } => What::progress(event),
            Record::ToolOutput { id, .. } | Record::FileChanges { id, .. } => What::Call(id),
            Record::TurnDiff { .. } => What::Latest("turn_diff"),
            Record::ContentBoundary => What::Boundary,
            Record::Init { .. } => What::Session,
            Record::ModelChanged { .. } => What::Latest("model"),
            Record::Prompt { .. } => What::Prompt { wake: false },
            Record::Wake { .. } => What::Prompt { wake: true },
            Record::Text { text } => What::Text(text),
            Record::Thinking { text } | Record::ReasoningSummary { text, .. } => {
                What::Thought(text)
            }
            Record::TokenUsage {
                input_tokens,
                output_tokens,
                context_window,
                ..
            } => What::Usage {
                input: *input_tokens,
                output: *output_tokens,
                window: context_window.is_some(),
            },
            Record::ContextUsage { context_window, .. } => What::context(context_window),
            Record::UsageDetails { details } => What::details(details),
            Record::ContextDetails { .. } => What::Latest("context_details"),
            Record::ToolStarted { id, name, input } => What::Start {
                call: id,
                name,
                input,
            },
            Record::ToolCompleted {
                id,
                is_error,
                result,
                ..
            } => What::finish(id, *is_error, result),
            Record::ToolSummary { ids, .. } => What::Caption(ids),
            Record::ToolDenied { id } => What::Denied(id),
            Record::TurnEnded { outcome, .. } => What::Ended(outcome),
            Record::RunState { state } => What::RunState(*state),
            Record::CompletionObservation { .. } => What::Completed,
            Record::PromptObservation { prompt_id, .. } => What::PromptSent {
                id: prompt_id.as_deref(),
            },
            Record::Clock { .. } => What::Clock,
            Record::Rewind { prompt, .. } => What::Rewind(prompt),
            Record::Closed { .. } => What::Closed,
            Record::Handover { .. } => What::Notice,
        };
        Some(Self::main(what))
    }

    fn observed(observation: &'a PersistedActivity) -> Option<Self> {
        Some(match observation {
            PersistedActivity::Alias { .. } => return None,
            PersistedActivity::Discovered { key, coverage, .. } => Self::child(
                key,
                match coverage {
                    Coverage::Unavailable => What::Introduced,
                    coverage => What::Coverage(coverage),
                },
            ),
            PersistedActivity::Status { key, state } => {
                Self::child(key, What::Status(state.live()))
            }
            PersistedActivity::Coverage { key, coverage } => {
                Self::child(key, What::Coverage(coverage))
            }
            PersistedActivity::Detached { key } => Self::child(key, What::Detached),
            PersistedActivity::Content { key, id, event, .. } => Self {
                item: id.as_deref(),
                attributed: true,
                ..Self::child(key, What::execution(event))
            },
            PersistedActivity::HistoryContent { key, id, event, .. } => Self {
                item: id.as_deref(),
                past: true,
                attributed: true,
                ..Self::child(key, What::execution(event))
            },
            PersistedActivity::MainContent { id, event, .. } => Self {
                item: id.as_deref(),
                attributed: true,
                ..Self::main(What::execution(event))
            },
            PersistedActivity::BackgroundTurnEnded { outcome, .. } => Self {
                attributed: true,
                ..Self::main(What::Ended(outcome))
            },
            PersistedActivity::CompletionObservation { subject, .. } => Self {
                key: subject.key(),
                ..Self::main(What::Completed)
            },
        })
    }

    /// The kind of delivery this is, for what a provider may send twice
    /// under one id and Activity takes once.
    pub(super) fn delivery(&self) -> Option<&'static str> {
        Some(match &self.what {
            What::Message { thinking: false } => "text",
            What::Message { thinking: true } => "thinking",
            What::Prompt { .. } => "prompt",
            What::Notice => "notice",
            What::Start { .. } => "tool-start",
            What::Finish { .. } => "tool-end",
            What::Ended(_) => "turn-end",
            _ => return None,
        })
    }
}

impl<'a> What<'a> {
    fn execution(event: &'a Execution) -> Self {
        match event {
            Execution::FileChanges { id, .. } | Execution::ToolOutputDelta { id, .. } => {
                Self::Call(id)
            }
            Execution::TurnDiff { .. } => Self::Latest("turn_diff"),
            Execution::Progress { event } => Self::progress(event),
            Execution::ContentBoundary => Self::Boundary,
            Execution::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            } => Self::Part {
                item: item_id,
                number: *summary_index,
                text,
                whole: *snapshot,
            },
            Execution::TextDelta { text } => Self::Text(text),
            Execution::ThinkingDelta { text } | Execution::ReasoningSummaryDelta { text, .. } => {
                Self::Thought(text)
            }
            Execution::Text { .. } => Self::Message { thinking: false },
            Execution::Thinking { .. } => Self::Message { thinking: true },
            Execution::TextSnapshot { .. } => Self::Whole { thinking: false },
            Execution::ThinkingSnapshot { .. } => Self::Whole { thinking: true },
            Execution::Retract { ids } => Self::Retract(ids),
            Execution::Prompt { .. } => Self::Prompt { wake: false },
            Execution::Notice { .. } => Self::Notice,
            Execution::ToolStarted { id, name, input } => Self::Start {
                call: id,
                name,
                input,
            },
            Execution::ToolCompleted {
                id,
                is_error,
                result,
                ..
            } => Self::finish(id, *is_error, result),
            Execution::TurnEnded { outcome, .. } => Self::Ended(outcome),
            Execution::TokenUsage {
                input_tokens,
                output_tokens,
                context_window,
                ..
            } => Self::Usage {
                input: *input_tokens,
                output: *output_tokens,
                window: context_window.is_some(),
            },
            Execution::ContextUsage { context_window, .. } => Self::context(context_window),
            Execution::UsageDetails { details } => Self::details(details),
        }
    }

    fn progress(event: &'a PersistedProgress) -> Self {
        match event {
            PersistedProgress::Phase { phase, detail } => Self::Phase {
                phase: *phase,
                detail,
            },
            PersistedProgress::Tool {
                id,
                message,
                elapsed_ms,
            } => Self::CallProgress {
                call: id,
                message: !message.is_empty(),
                elapsed: *elapsed_ms,
            },
            PersistedProgress::Compacted { .. } => Self::Compacted,
            PersistedProgress::Plan { .. } => Self::List("plan"),
            PersistedProgress::PlanSteps { .. } | PersistedProgress::PlanSettled => {
                Self::ListChange("plan")
            }
            PersistedProgress::TasksSnapshot { .. } => Self::List("tasks"),
            PersistedProgress::Task { .. } => Self::ListChange("tasks"),
            PersistedProgress::BackgroundSnapshot { .. } => Self::List("background"),
            PersistedProgress::Background { .. } => Self::ListChange("background"),
        }
    }

    fn context(window: &Option<u64>) -> Self {
        Self::Latest(if window.is_some() {
            "context_window"
        } else {
            "context"
        })
    }

    fn details(details: &ferrite_core::UsageDetails) -> Self {
        Self::Latest(match details.scope {
            UsageScope::Turn => "turn_details",
            _ => "details",
        })
    }

    fn finish(call: &'a str, failed: bool, result: &PersistedToolResult) -> Self {
        Self::Finish {
            call,
            background: matches!(result, PersistedToolResult::Background { .. }),
            failed,
        }
    }
}

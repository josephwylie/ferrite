//! What a record of an input holds, and which Blocks are its own.

use super::*;

pub(super) fn delivery_id(event: &ExecutionEvent, id: Option<&str>) -> Option<String> {
    let kind = match event {
        ExecutionEvent::Text { .. } => "text",
        ExecutionEvent::Thinking { .. } => "thinking",
        ExecutionEvent::Prompt { .. } => "prompt",
        ExecutionEvent::Notice { .. } | ExecutionEvent::Answered { .. } => "notice",
        ExecutionEvent::ToolStarted { .. } => "tool-start",
        ExecutionEvent::ToolCompleted { .. } => "tool-end",
        ExecutionEvent::TurnEnded { .. } => "turn-end",
        _ => return None,
    };
    id.map(|id| format!("{kind}:{id}"))
}

/// Note what one record's input wrote, for trimming it later: name it the
/// author of every Block it gave content, and answer the newest Block it
/// wrote at all. `newest` is the newest Block before the input applied.
///
/// The record is its `serial`.
pub(super) fn attribute(
    authors: &mut BTreeMap<BlockId, u64>,
    transcript: &Transcript,
    serial: u64,
    input: &Input,
    update: &transcript::Update,
    newest: Option<BlockId>,
) -> Option<BlockId> {
    let extends = extends(input);
    for id in &update.dirty {
        if extends || newest.is_none_or(|newest| *id > newest) {
            authors.insert(*id, serial);
        }
    }
    // A repeated start, or a summary part's unchanged snapshot, changes
    // nothing here; a replay without the Block it found would begin one.
    let consulted = match input {
        _ if !update.dirty.is_empty() => None,
        Input::Event(SessionEvent::ToolStarted { id, .. }) => transcript
            .blocks()
            .iter()
            .rev()
            .find(|block| matches!(&block.body, transcript::Body::Tool(tool) if &tool.call == id))
            .map(|block| block.id),
        Input::Event(SessionEvent::ReasoningSummaryPart {
            item_id,
            summary_index,
            ..
        }) => transcript.reasoning_part(item_id, *summary_index),
        _ => None,
    };
    if let Some(id) = consulted {
        authors.insert(id, serial);
    }
    let drawn = update.dirty.iter().copied().max().max(consulted);
    drawn.or(update.unseen)
}

/// A result that came before its call's row wrote nothing; the start that
/// settles it writes the row for both. The result reaches that row too, so
/// trimming it rebuilds instead of leaving the row settled by a record no
/// longer retained. The transcript holds such a result for the turn only.
pub(super) fn adopt_orphans(records: &mut VecDeque<Record>, at: usize) {
    let Record {
        input: Input::Event(SessionEvent::ToolStarted { id: call, .. }),
        reach: Some(reach),
        ..
    } = &records[at]
    else {
        return;
    };
    let (call, reach) = (call.clone(), *reach);
    for record in records.range_mut(..at).rev() {
        match &record.input {
            Input::Event(SessionEvent::TurnEnded { .. } | SessionEvent::Closed { .. }) => break,
            Input::Event(SessionEvent::ToolCompleted { id, .. })
                if *id == call && record.reach.is_none() =>
            {
                record.reach = Some(reach);
            }
            _ => {}
        }
    }
}

/// What a live Session says and no log keeps, that draws no row. It is no
/// record either: a rebuild goes on without it, as a reload does.
pub(super) fn unlogged(input: &Input) -> bool {
    matches!(
        input,
        Input::Event(
            SessionEvent::DecisionRequested { .. }
                | SessionEvent::HookRan { .. }
                | SessionEvent::ThinkingTokens { .. }
                | SessionEvent::RateLimits(_)
                | SessionEvent::AccountLabel(_)
                | SessionEvent::Handshake { .. }
                | SessionEvent::ControlRefused { .. }
                | SessionEvent::Commands { .. }
                | SessionEvent::PermissionMode { .. }
                | SessionEvent::Models { .. }
                | SessionEvent::McpServers { .. }
                | SessionEvent::McpAuthorization { .. }
                | SessionEvent::Queue(_)
                | SessionEvent::ScheduledWork { .. }
        )
    )
}

/// Whether `input` only reports on the run (its phase, its token usage)
/// and so can never write a Block when it carries none.
pub(super) fn reports(input: &Input) -> bool {
    matches!(
        input,
        Input::Event(
            SessionEvent::Progress { .. }
                | SessionEvent::TokenUsage { .. }
                | SessionEvent::UsageDetails { .. }
                | SessionEvent::ContextUsage { .. }
                | SessionEvent::ContextDetails { .. }
        )
    )
}

/// Whether `record` parts what was said before it from what is said after.
pub(super) fn says(record: &Record) -> bool {
    record.reach.is_some() || !reports(&record.input)
}

/// Whether `input` can grow a Block an earlier record began (streamed
/// prose, a thought, a summary, a turn's completion stamp) rather than
/// only settle it. Replayed without that Block, it would begin its own.
pub(super) fn extends(input: &Input) -> bool {
    matches!(
        input,
        Input::CompletionObservation { .. }
            | Input::Event(
                SessionEvent::TextDelta { .. }
                    | SessionEvent::ThinkingDelta { .. }
                    | SessionEvent::ReasoningSummaryDelta { .. }
                    | SessionEvent::ReasoningSummaryPart { .. }
            )
    )
}

/// The call `input` says is being written.
pub(super) fn drafted(input: &Input) -> Option<&String> {
    match input {
        Input::Event(SessionEvent::ToolDraft { id, .. }) => Some(id),
        _ => None,
    }
}

/// Take `next` in place of `previous`, when both are drafts of one call: each
/// is all that is written so far.
pub(super) fn redraft(previous: &mut Input, next: &Input) -> bool {
    let same = drafted(previous).is_some() && drafted(previous) == drafted(next);
    if same {
        previous.clone_from(next);
    }
    same
}

pub(super) fn append_delta(previous: &mut Input, next: &Input) -> bool {
    match (previous, next) {
        (
            Input::Event(SessionEvent::ToolOutputDelta { id, text }),
            Input::Event(SessionEvent::ToolOutputDelta {
                id: next,
                text: more,
            }),
        ) if id == next => {
            text.push_str(more);
            true
        }
        (
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot: false,
            }),
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id: next,
                summary_index: part,
                text: more,
                snapshot: false,
            }),
        ) if item_id == next && summary_index == part => {
            text.push_str(more);
            true
        }
        (
            Input::Event(SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            }),
            Input::Event(SessionEvent::ReasoningSummaryDelta {
                text: more,
                summary_index: part,
            }),
        ) if summary_index == part => {
            text.push_str(more);
            true
        }
        (
            Input::Event(SessionEvent::TextDelta { text: a }),
            Input::Event(SessionEvent::TextDelta { text: b }),
        )
        | (
            Input::Event(SessionEvent::ThinkingDelta { text: a }),
            Input::Event(SessionEvent::ThinkingDelta { text: b }),
        ) => {
            a.push_str(b);
            true
        }
        _ => false,
    }
}

pub fn input_bytes(input: &Input) -> usize {
    match input {
        Input::Prompt(text) | Input::Notice(text) => text.len(),
        Input::Wake(wake) => wake.text.len() + wake.summary.len(),
        Input::Event(event) => match event {
            SessionEvent::ReasoningSummaryPart { item_id, text, .. } => item_id.len() + text.len(),
            SessionEvent::ToolOutputDelta { id, text } => id.len() + text.len(),
            SessionEvent::Progress { event } => event.retained_bytes(),
            SessionEvent::TextDelta { text }
            | SessionEvent::ThinkingDelta { text }
            | SessionEvent::ReasoningSummaryDelta { text, .. } => text.len(),
            SessionEvent::ToolStarted { id, name, input } => {
                id.len() + name.len() + input.to_string().len()
            }
            SessionEvent::ToolCompleted {
                id, output, result, ..
            } => {
                id.len()
                    + output.len()
                    + match result {
                        ToolResult::Command { stdout, stderr, .. } => stdout.len() + stderr.len(),
                        ToolResult::Structured { value, .. } => value.to_string().len(),
                        ToolResult::Preview {
                            preview,
                            result_line,
                            ..
                        } => {
                            preview.as_ref().map_or(0, |preview| preview.text.len())
                                + result_line.as_ref().map_or(0, String::len)
                        }
                        ToolResult::FileEdit { path, hunks } => {
                            path.len()
                                + hunks
                                    .iter()
                                    .flat_map(|hunk| &hunk.lines)
                                    .map(String::len)
                                    .sum::<usize>()
                        }
                        ToolResult::FileEdits { edits } => edits
                            .iter()
                            .map(|edit| {
                                edit.path.len()
                                    + edit
                                        .hunks
                                        .iter()
                                        .flat_map(|hunk| &hunk.lines)
                                        .map(String::len)
                                        .sum::<usize>()
                            })
                            .sum(),
                        ToolResult::Background { task } => task.len(),
                        ToolResult::Opaque | ToolResult::Image => 0,
                    }
            }
            _ => 64,
        },
        _ => 64,
    }
}

/// What a record keeps of an input the row has taken: a settled call's
/// provider payload only as the row holds it (`ToolResult::Preview`), so a
/// rebuild reads the same row without the payload (ADR 0032).
pub(super) fn held_input(input: Input, transcript: &Transcript) -> Input {
    let Input::Event(SessionEvent::ToolCompleted {
        id,
        output,
        is_error,
        result: ToolResult::Structured { value, duration_ms },
    }) = input
    else {
        return input;
    };
    let result = match transcript.tool(&id) {
        Some(row) => ToolResult::Preview {
            preview: row.structured_preview.clone(),
            result_line: row.result_line.clone(),
            duration_ms,
        },
        None => ToolResult::Structured { value, duration_ms },
    };
    Input::Event(SessionEvent::ToolCompleted {
        id,
        output,
        is_error,
        result,
    })
}

pub(super) fn bounded_input(input: &Input, capacity: usize) -> Input {
    fn tail(text: &str, capacity: usize) -> String {
        let mut start = text.len().saturating_sub(capacity);
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        text[start..].to_string()
    }
    match input {
        Input::Event(SessionEvent::TextDelta { text }) => Input::Event(SessionEvent::TextDelta {
            text: tail(text, capacity),
        }),
        Input::Event(SessionEvent::ThinkingDelta { text }) => {
            Input::Event(SessionEvent::ThinkingDelta {
                text: tail(text, capacity),
            })
        }
        Input::Prompt(text) => Input::Prompt(tail(text, capacity)),
        Input::Wake(wake) => Input::Wake(crate::wake::Wake {
            text: tail(&wake.text, capacity),
            ..wake.clone()
        }),
        Input::Notice(text) => Input::Notice(tail(text, capacity)),
        _ => Input::Notice(
            "Earlier output omitted from the live view"
                .chars()
                .take(capacity)
                .collect(),
        ),
    }
}

pub(super) fn merge_updates(mut first: transcript::Update, second: transcript::Update) -> transcript::Update {
    first.dirty.extend(second.dirty);
    first.evicted.extend(second.evicted);
    first.boundary = second.boundary.or(first.boundary);
    first
}

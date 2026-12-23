//! A line of a Claude Code session file (2.1.354): each `assistant` line
//! carries its message's `usage`, and a message is written once for each of
//! its content blocks, the early ones with less output than was billed.

use ferrite_core::usage_history::{Speed, Tokens};
use serde::Deserialize;

use super::{holds, key, unix_seconds, Request};

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type", borrow)]
    kind: std::borrow::Cow<'a, str>,
    timestamp: String,
    #[serde(rename = "requestId", default)]
    request: Option<String>,
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    id: Option<String>,
    model: String,
    usage: Usage,
}

#[derive(Deserialize)]
struct Usage {
    #[serde(flatten)]
    counts: Counts,
    #[serde(default)]
    speed: Option<String>,
    #[serde(default)]
    iterations: Option<Vec<Iteration>>,
}

#[derive(Default, Deserialize)]
struct Counts {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cache_creation: Option<Creation>,
}

#[derive(Default, Deserialize)]
struct Creation {
    #[serde(default)]
    ephemeral_1h_input_tokens: Option<u64>,
}

/// A part of a message. An advisor's ran on a model of its own and is in
/// none of the message's own counts.
#[derive(Deserialize)]
struct Iteration {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(flatten)]
    counts: Counts,
}

impl Counts {
    fn tokens(&self) -> Tokens {
        let written = self.cache_creation_input_tokens.unwrap_or(0);
        let long = self.cache_creation.as_ref().and_then(|split| split.ephemeral_1h_input_tokens).unwrap_or(0).min(written);
        Tokens {
            input: self.input_tokens.unwrap_or(0),
            cached: self.cache_read_input_tokens.unwrap_or(0),
            written: written - long,
            written_long: long,
            output: self.output_tokens.unwrap_or(0),
        }
    }
}

/// What Claude Code calls itself where it wrote a message no model did.
const SYNTHETIC: &str = "<synthetic>";

pub(super) fn read(line: &[u8], keep: &mut impl FnMut(Request)) {
    if !holds(line, "\"usage\"") || !holds(line, "\"assistant\"") {
        return;
    }
    let Ok(line) = serde_json::from_slice::<Line>(line) else {
        return;
    };
    let Some(at) = unix_seconds(&line.timestamp).filter(|_| line.kind == "assistant") else {
        return;
    };
    let Message { id, model, usage } = line.message;
    let speed = match usage.speed.as_deref() {
        Some("fast") => Speed::Fast,
        _ => Speed::Standard,
    };
    let (id, request) = (id.unwrap_or_default(), line.request.unwrap_or_default());
    // With neither, nothing says two lines are one request but their time.
    let time = if id.is_empty() && request.is_empty() { line.timestamp } else { String::new() };
    let mut put = |model: String, tokens: Tokens, part: &str| {
        if model != SYNTHETIC && tokens.total() > 0 {
            let key = key(&[b"claude", id.as_bytes(), request.as_bytes(), time.as_bytes(), part.as_bytes()]);
            keep(Request { at, model, speed, key, tokens });
        }
    };
    put(model, usage.counts.tokens(), "");
    for (part, iteration) in usage.iterations.into_iter().flatten().enumerate() {
        if let (Some("advisor_message"), Some(model)) = (iteration.kind.as_deref(), &iteration.model) {
            put(model.clone(), iteration.counts.tokens(), &part.to_string());
        }
    }
}

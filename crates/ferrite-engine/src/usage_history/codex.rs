//! A Codex session file (0.171.0), read in order: a `token_count` names no
//! model and no speed, so both come from the lines before it, and it says
//! the session's total so far beside the last request's own counts.

use ferrite_core::usage_history::{Speed, Tokens};
use serde::{Deserialize, Serialize};

use super::{holds, key, Request};

/// What the lines of a session so far say of the next.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Session {
    id: Option<String>,
    model: String,
    speed: Speed,
    /// The session's total at the last count.
    total: Option<Counts>,
    /// When that was, in milliseconds.
    total_at: i64,
    /// It is a fork, whose file starts with a copy of its parent's: when
    /// the last copied line was written.
    copying: Option<i64>,
    /// Its requests are named one by one (`token_usage_record`), which the
    /// counts then only repeat.
    named: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Counts {
    /// The cached and written in it included.
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type", default)]
    kind: String,
    timestamp: String,
    payload: Payload,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    session_id: Option<String>,
    forked_from_id: Option<String>,
    source: Option<serde_json::Value>,
    model: Option<String>,
    thread_settings: Option<Settings>,
    response_id: Option<String>,
    usage: Option<Counts>,
    info: Option<Info>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Settings {
    service_tier: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Info {
    last_token_usage: Option<Counts>,
    total_token_usage: Option<Counts>,
}

/// Codex writes a fork's copy of its parent in one burst; a request of its
/// own takes a model seconds.
const COPY_GAP_MS: i64 = 1000;

const WORDS: [&str; 5] =
    ["\"token_count\"", "\"token_usage_record\"", "\"turn_context\"", "\"thread_settings_applied\"", "\"session_meta\""];

impl Counts {
    fn each(self, other: Counts, change: impl Fn(u64, u64) -> Option<u64>) -> Option<Counts> {
        Some(Counts {
            input_tokens: change(self.input_tokens, other.input_tokens)?,
            cached_input_tokens: change(self.cached_input_tokens, other.cached_input_tokens)?,
            cache_write_input_tokens: change(self.cache_write_input_tokens, other.cache_write_input_tokens)?,
            output_tokens: change(self.output_tokens, other.output_tokens)?,
        })
    }

    fn since(self, before: Counts) -> Option<Counts> {
        self.each(before, u64::checked_sub)
    }

    fn plus(self, more: Counts) -> Counts {
        self.each(more, |a, b| Some(a.saturating_add(b))).unwrap_or(self)
    }

    fn tokens(self) -> Tokens {
        let cached = self.cached_input_tokens.min(self.input_tokens);
        let written = self.cache_write_input_tokens.min(self.input_tokens - cached);
        Tokens {
            input: self.input_tokens - cached - written,
            cached,
            written,
            written_long: 0,
            output: self.output_tokens,
        }
    }
}

impl Session {
    pub(super) fn read(&mut self, line: &[u8], keep: &mut impl FnMut(Request)) {
        if !WORDS.iter().any(|word| holds(line, word)) {
            return;
        }
        let Ok(Line { kind, timestamp, payload }) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        let Some(at) = chrono::DateTime::parse_from_rfc3339(&timestamp).ok().map(|at| at.timestamp_millis()) else {
            return;
        };
        match (kind.as_str(), payload.kind.as_deref()) {
            // A fork's file holds its parent's too, after its own.
            ("session_meta", _) if self.id.is_none() => {
                if payload.forked_from_id.is_some() || spawned(payload.source.as_ref()) {
                    self.copying = Some(at);
                }
                self.id = Some(payload.id.or(payload.session_id).unwrap_or_default());
            }
            ("turn_context", _) => {
                self.named = false;
                if let Some(model) = payload.model {
                    self.model = model;
                }
            }
            ("token_usage_record", _) => {
                let (Some(usage), Some(response)) = (payload.usage, payload.response_id) else {
                    return;
                };
                if self.copied(at) {
                    return;
                }
                self.named = true;
                self.total = Some(self.total.unwrap_or_default().plus(usage));
                self.total_at = self.total_at.max(at);
                self.request(at, usage, response.as_bytes(), keep);
            }
            (_, Some("thread_settings_applied")) => {
                self.speed = match payload.thread_settings.and_then(|settings| settings.service_tier).as_deref() {
                    Some("priority" | "fast") => Speed::Fast,
                    Some("ultrafast") => Speed::Ultrafast,
                    _ => Speed::Standard,
                };
            }
            (_, Some("token_count")) => {
                if let Some(info) = payload.info {
                    self.count(at, info, keep);
                }
            }
            _ => {}
        }
    }

    /// Whether what was written `at` is still the parent's.
    fn copied(&mut self, at: i64) -> bool {
        self.copying = self.copying.filter(|last| at - last < COPY_GAP_MS).map(|_| at);
        self.copying.is_some()
    }

    fn count(&mut self, at: i64, info: Info, keep: &mut impl FnMut(Request)) {
        let copied = self.copied(at);
        let (before, before_at) = (self.total, self.total_at);
        let last = info.last_token_usage.filter(|last| last.tokens().total() > 0);
        let total = info.total_token_usage.or_else(|| Some(before.unwrap_or_default().plus(last?)));
        let Some(total) = total.filter(|total| Some(*total) != before) else {
            return;
        };
        let since = before.and_then(|before| total.since(before));
        // A total from before the last one, written again.
        if before.is_some() && since.is_none() && at <= before_at {
            return;
        }
        self.total = Some(total);
        self.total_at = self.total_at.max(at);
        let Some(last) = last.filter(|_| !copied && !self.named) else {
            return;
        };
        // What the total grew by has in it any request no count told of. It
        // says nothing where the session starts over or a fork starts from
        // its parent's.
        let spent = since.filter(|since| since.since(last).is_some()).unwrap_or(last);
        let place = serde_json::to_vec(&(at, total)).unwrap_or_default();
        self.request(at, spent, &place, keep);
    }

    fn request(&self, at: i64, spent: Counts, name: &[u8], keep: &mut impl FnMut(Request)) {
        let tokens = spent.tokens();
        if self.model.is_empty() || tokens.total() == 0 {
            return;
        }
        let session = self.id.as_deref().unwrap_or_default();
        keep(Request {
            at: at / 1000,
            model: self.model.clone(),
            speed: self.speed,
            key: key(&[b"codex", session.as_bytes(), name]),
            tokens,
        });
    }
}

/// A subagent's session, which starts with its parent's as a fork does.
fn spawned(source: Option<&serde_json::Value>) -> bool {
    source.and_then(|source| source.pointer("/subagent/thread_spawn/parent_thread_id")).is_some_and(|parent| parent.is_string())
}

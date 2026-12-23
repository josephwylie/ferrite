//! Folds SessionEvents into stable-identity Blocks.
//!
//! Events in, Blocks out — no window, no timers. Every apply reports exactly
//! which Blocks changed. That is the seam the wall will repaint through; the
//! single Pane shipping today still redraws whole and drops the report.

use std::ops::Range;
use std::sync::Arc;

use crate::progress::{Phase, Progress, ProgressEvent};
use crate::thread_log::page::Place;
use crate::{Hunk, RateLimits, SessionEvent, ToolResult, TurnOutcome};

mod highlight;
mod markdown;
mod standing;
pub mod tools;
pub use highlight::{language_for_path, tokens as highlight_tokens, Lexer};
use markdown::OpenSection;
pub(crate) use standing::{Open, Standing};
pub use tools::display_tool_name;
use tools::{result_summary, tool_summary};

/// Names a row for good, whether its line was heard live, read with a page or
/// replayed, and orders it among its Subject's: a row further down is a
/// greater one.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(from = "StoredBlockId", into = "StoredBlockId")]
pub struct BlockId {
    /// Where the line that began it stands in the log. A row no line began (a
    /// call still being written) takes a place within the last line heard,
    /// where none starts. 0, the header's, in an Activity that hears no
    /// places (`Activity::apply`), which counts its rows.
    line: u64,
    /// How many rows that line began before it.
    nth: u32,
}

impl BlockId {
    /// The line that began it.
    pub fn line(self) -> Place {
        Place::at(self.line)
    }
}

/// A counted row is the number it always was in a file, so that one saved
/// before rows were named by their line is a counted row still, and names
/// none of a log's.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum StoredBlockId {
    Counted(u32),
    Begun(u64, u32),
}

impl From<StoredBlockId> for BlockId {
    fn from(stored: StoredBlockId) -> Self {
        let (line, nth) = match stored {
            StoredBlockId::Counted(nth) => (0, nth),
            StoredBlockId::Begun(line, nth) => (line, nth),
        };
        Self { line, nth }
    }
}

impl From<BlockId> for StoredBlockId {
    fn from(BlockId { line, nth }: BlockId) -> Self {
        match line {
            0 => Self::Counted(nth),
            line => Self::Begun(line, nth),
        }
    }
}

/// One rendered unit of the transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: BlockId,
    pub body: Body,
    /// Exact Markdown for answer sections. The renderer can join adjacent
    /// sections without losing links, nesting, HTML or list numbering.
    /// Provider events remain the durable source; replay rebuilds this cache.
    pub markdown: Option<String>,
    /// Original identity of adjacent Markdown sections. Carried by every
    /// section so history eviction cannot remount a streaming document.
    pub markdown_run: Option<BlockId>,
    /// When the operator sent a prompt, a stamp (`clock::now_stamp`; a log
    /// from before stamps were kept holds the time it printed, `7:31 pm`):
    /// stamped by the `Input::PromptObservation` that follows the prompt,
    /// live and on replay alike. `None` for every other Block and for a
    /// prompt from a log written before the time was kept.
    pub sent_at: Option<String>,
    /// When a block other than a prompt began: the stamp of the latest
    /// `Input::ClockObservation` before it, live and on replay alike. `None`
    /// for a block from a log written before the clock was kept, and for an
    /// answer section.
    pub at: Option<String>,
    /// The prompt's own id (`Input::PromptObservation`), which a rewind
    /// names it by: `None` for every other Block and for a prompt sent
    /// before Ferrite kept one, which cannot be rewound to.
    pub prompt_id: Option<String>,
    /// A prompt sent while its turn ran, folded into that turn (a steer):
    /// it splits the turn's work rather than starting a turn. Set as the
    /// prompt applies, so a replay marks it as the live thread did; false
    /// for every other Block.
    pub steer: bool,
    /// A prompt the Server sent on its own (`Input::Wake`): what its
    /// notice row draws in place of the operator's bubble. `None` for every
    /// other Block.
    pub wake: Option<crate::wake::WakeNote>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Paragraph {
        spans: Vec<Span>,
    },
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Bullet {
        spans: Vec<Span>,
    },
    Code {
        language: Option<String>,
        source: String,
        /// Filled in when the injected highlighter answers; None until then,
        /// so a Pane renders plain code immediately and never waits.
        tokens: Option<Vec<Token>>,
    },
    Tool(ToolBlock),
    /// An agent's `show_visual` page (see `crate::visual`): a tool call the
    /// Pane draws as the page itself, live while its input streams.
    Visual(crate::visual::Visual),
    /// An agent's `next_steps` (see `crate::next_steps`): a tool call the Pane
    /// draws as the turn's closing box, its next steps to send with one
    /// press. Always its turn's last Block before the turn's end, whenever
    /// the agent called it.
    NextSteps(crate::next_steps::NextSteps),
    /// A line the operator sent.
    Prompt(String),
    /// Extended thinking, kept apart from the answer.
    Thinking(String),
    /// Something Ferrite or the provider says out of band: a closed session,
    /// a Decision, a failure.
    Notice(String),
    /// Bookkeeping the operator glances at — a turn's cost.
    Meta(String),
    /// How a turn ended: its completion stamp, or the note that it was
    /// interrupted. Typed so the turn footer can be drawn and searched
    /// without reparsing its words; `TurnEnd::text` is what it says.
    TurnEnd(TurnEnd),
    /// The provider compacting the context, and once it has, what it
    /// reported (T3's compaction divider).
    Compaction(Compaction),
}

impl Body {
    /// The call the row shows, a page's included.
    pub(crate) fn call(&self) -> Option<&String> {
        match self {
            Body::Tool(tool) => Some(&tool.call),
            Body::Visual(visual) => Some(&visual.id),
            _ => None,
        }
    }
}

/// A context compaction: running until the provider moves on, then what
/// it reported. A count it did not report stays `None`, never guessed.
#[derive(Debug, Clone, PartialEq)]
pub struct Compaction {
    pub running: bool,
    pub report: Compacted,
}

/// What a provider reports when a compaction ends: the context's tokens
/// before and after it, or why it failed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compacted {
    pub before: Option<u64>,
    pub after: Option<u64>,
    pub failure: Option<String>,
}

impl Compaction {
    /// Its title (T3's `contextCompactionLabel`): `Compacting context`
    /// while it runs, `Context compaction failed`, else `Context compacted`.
    pub fn title(&self) -> &'static str {
        match () {
            _ if self.running => "Compacting context",
            _ if self.report.failure.is_some() => "Context compaction failed",
            _ => "Context compacted",
        }
    }

    /// Both counts, formatted (`367K`, `27.7K`), once it compacted and the
    /// provider reported both.
    pub fn counts(&self) -> Option<(String, String)> {
        let report = &self.report;
        (!self.running && report.failure.is_none())
            .then_some(())
            .and(report.before.zip(report.after))
            .map(|(before, after)| (format_tokens(before), format_tokens(after)))
    }

    /// What copy and search see: `Context compacted 367K → 27.7K tokens`,
    /// `Context compaction failed · <reason>`.
    pub fn text(&self) -> String {
        let mut text = self.title().to_owned();
        if let Some((before, after)) = self.counts() {
            text = format!("{text} {before} \u{2192} {after} tokens");
        }
        if let Some(reason) = self.report.failure.as_deref().filter(|r| !r.is_empty()) {
            text = format!("{text} \u{b7} {reason}");
        }
        text
    }
}

/// A token count as T3 writes it (`formatTokens`): K, M, B and T with 2
/// decimals under 10, 1 under 100 and none from 100, an all-zero fraction
/// dropped (`367K`, `27.7K`, `1.25M`, `9.99K`); whole under a thousand.
pub fn format_tokens(count: u64) -> String {
    let value = count as f64;
    let Some((scale, unit)) = [(1e12, "T"), (1e9, "B"), (1e6, "M"), (1e3, "K")]
        .into_iter()
        .find(|(scale, _)| value >= *scale)
    else {
        return count.to_string();
    };
    let scaled = value / scale;
    let digits = match scaled {
        s if s >= 100. => 0,
        s if s >= 10. => 1,
        _ => 2,
    };
    let fixed = format!("{scaled:.digits$}");
    let fixed = match fixed.split_once('.') {
        Some((whole, fraction)) if fraction.bytes().all(|b| b == b'0') => whole.to_owned(),
        _ => fixed,
    };
    format!("{fixed}{unit}")
}

/// The row a finished turn leaves behind.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEnd {
    pub outcome: TurnOutcome,
    /// Wall time from the prompt to the end, when observed.
    pub elapsed_ms: Option<u64>,
    /// The local clock when it completed, as the stamp shows it.
    pub completed_at: Option<String>,
    /// The turn's input and output tokens (`↑ 3.2k ↓ 1.1k`), as the
    /// provider's usage reports summed over the turn; `None` from a log
    /// written before they were kept, or a turn that reported none.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl TurnEnd {
    /// What the row says, and what copy and search see: `41s · 1.1k
    /// tokens` (whole seconds, `<1s` under one, `3m 12s` past a minute; the
    /// tokens the turn wrote), `You stopped after 4.1s`, `failed · 4.1s · <the
    /// provider's message>`. State words are always lowercase, even leading
    /// a row (`INTERRUPTED`/`FAILED`: the app's lexicon, `theme::words`,
    /// asserts they agree). A time or a count that was never observed (an
    /// older log) is left out rather than guessed.
    pub fn text(&self) -> String {
        let elapsed = self.elapsed_ms.map(std::time::Duration::from_millis);
        let mut parts: Vec<String> = Vec::new();
        match &self.outcome {
            TurnOutcome::Completed => {
                parts.extend(elapsed.map(crate::progress::settled_duration_label));
                parts.extend(
                    self.output_tokens
                        .map(|output| format!("{} tokens", crate::progress::token_label(output))),
                );
                if parts.is_empty() {
                    parts.push("Done".into());
                }
            }
            // The operator's stop, in Codex's words, once its time is
            // known; a turn that only ended (a log that stopped, a
            // crash) cannot say who stopped it.
            TurnOutcome::Interrupted => match elapsed {
                Some(elapsed) => parts.push(format!(
                    "You stopped after {}",
                    crate::progress::duration_label(elapsed)
                )),
                None => parts.push(Self::INTERRUPTED.into()),
            },
            TurnOutcome::Error(message) => {
                parts.push(Self::FAILED.into());
                parts.extend(elapsed.map(crate::progress::duration_label));
                parts.extend((!message.is_empty()).then(|| message.clone()));
            }
        }
        parts.join(" \u{b7} ")
    }

    pub fn completed(&self) -> bool {
        self.outcome == TurnOutcome::Completed
    }

    /// The lead word of a turn the operator stopped.
    pub const INTERRUPTED: &'static str = "interrupted";
    /// The lead word of a turn that failed.
    pub const FAILED: &'static str = "failed";
    /// Why a turn failed whose Session closed before its result.
    pub const UNFINISHED: &'static str = "ended before the turn finished";
}

/// A tool call as one row: what ran, on what, how it went, and the bounded
/// provider output an L1 Pane may disclose.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolBlock {
    /// The provider's id for this call — what a later result quotes.
    pub call: String,
    pub name: String,
    /// Provider-authored purpose when supplied; the input remains in `summary`.
    pub title: Option<String>,
    /// One line naming what the call touched, for a row that never wraps.
    pub summary: String,
    pub state: ToolState,
    /// Every file this call changed.
    pub diffs: Vec<Diff>,
    /// An unmodelled provider result, as its bounded, selectable JSON
    /// preview for disclosure: never the payload itself, which only the log
    /// keeps (ADR 0032).
    pub structured_preview: Option<ToolOutput>,
    /// The first line of the tool's output, trimmed to a row — what the
    /// Pane's `⎿` continuation shows (DirectionDense). Errors carry their
    /// message in `state` instead; disclosure reads `output`.
    pub result_line: Option<String>,
    /// Exact provider output retained for inline disclosure, bounded so one
    /// noisy call cannot dominate a many-Pane cockpit.
    pub output: Option<ToolOutput>,
    /// A test run's count while it streams (`212/357`): its total from the
    /// runner's own announcement (`running 357 tests`), and how many result
    /// lines have arrived. `None` for anything that is not a test run, or a
    /// run whose output never said how many tests it holds.
    pub progress: Option<TestProgress>,
    /// The provider's own summary of the calls up to this one
    /// (`tool_use_summary`), on the last call it names. Its provenance is
    /// the provider: it never stands in for a failure Ferrite knows of.
    pub caption: Option<String>,
    /// The work this call launched into the background
    /// (`ToolResult::Background`, HD64): the row runs on past its turn's
    /// end, and the call's later result (its handback) settles it, leaving a
    /// line where it completed. A Session that ends first takes the work
    /// with it. `None` for a call that ran in the foreground.
    pub background: Option<Background>,
    /// The call read a picture (`ToolResult::Image`): the row draws the
    /// file its `summary` names under its line, as the provider's own
    /// transcript does. Only a settled success sets it.
    pub image: bool,
    /// What a `ReportFindings` call reported (HD70), from its input; empty
    /// for any other call.
    pub findings: Vec<tools::Finding>,
}

/// Work a call launched into the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Background {
    /// The provider's id for the work, which a stop names.
    pub task: String,
}

/// A running test suite's count, folded from its streamed output. `total`
/// is 0 while the runner's announcement is unknown: Codex's stream drops a
/// command's first moments (0.160 sends no delta for what printed before
/// its first poll), so a fast `cargo test` can stream its result lines
/// without the `running 342 tests` that counted them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TestProgress {
    pub done: u32,
    pub total: u32,
}

impl TestProgress {
    /// Whether the runner said how many tests it holds.
    pub fn known(&self) -> bool {
        self.total > 0
    }
}

impl ToolBlock {
    /// Running in the background: launched there, and not handed back.
    pub fn in_background(&self) -> bool {
        self.background.is_some() && self.state == ToolState::Running
    }

    /// Whether the call draws a row at all: a [`tools::Grouping::StateOnly`]
    /// call shows only when it failed, since what it did is drawn elsewhere.
    pub fn draws_row(&self) -> bool {
        tools::policy(&self.name).grouping != tools::Grouping::StateOnly
            || matches!(self.state, ToolState::Failed(_))
    }

    /// The call line as it reads: `Name(args)`, the name as Claude Code
    /// prints it (`Update`, `Bash`), a shell command out of its `bash -lc
    /// '…'` wrapper.
    pub fn label(&self) -> String {
        let name = display_tool_name(&self.name);
        if self.summary.is_empty() {
            name.to_string()
        } else {
            format!("{name}({})", self.argument())
        }
    }

    /// The call line's argument. It never lays out hard line breaks: the
    /// original command stays in the ToolBlock and becomes selectable in
    /// the disclosed details.
    pub fn argument(&self) -> std::borrow::Cow<'_, str> {
        // A command reads as the command (`Bash(cargo test)`), as Claude
        // Code prints it, whatever purpose the model wrote beside it
        // (Claude's Bash `description`: "Run cargo test to identify failing
        // tests").
        let summary = if tools::is_command_run(&self.name) && !self.summary.is_empty() {
            crate::shell::unwrap_shell(&self.summary)
        } else {
            std::borrow::Cow::Borrowed(self.title.as_deref().unwrap_or(&self.summary))
        };
        if summary.contains(['\n', '\r']) {
            let first = summary
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("");
            format!("{} \u{2026}", first.trim()).into()
        } else {
            summary
        }
    }
}

/// A command's head: the words before its first option (`gh issue close
/// 212 --reason x` → `gh issue close 212`), the whole command when it has
/// none.
pub fn command_head(command: &str) -> &str {
    let command = command.trim();
    let mut at = 0;
    for word in command.split_whitespace() {
        let start = at + command[at..].find(word).unwrap_or(0);
        if word.starts_with('-') {
            return command[..start].trim_end();
        }
        at = start + word.len();
    }
    command
}

/// What `@@ … @@` names for a hunk, trimmed to the item's head the way the
/// transcript draws it: `fn thread_row(&self, …) -> Div {` → `fn
/// thread_row`, `impl Canvas {` → `impl Canvas`. `None` for an empty one.
pub fn section_head(line: &str) -> Option<String> {
    let line = line.trim();
    let cut = [" where ", "(", "{", "<", " = ", " =", ";"]
        .iter()
        .filter_map(|stop| line.find(stop))
        .min()
        .unwrap_or(line.len());
    let head = line[..cut].trim_end().trim_end_matches(':').trim_end();
    (!head.is_empty()).then(|| head.to_string())
}

/// git's default funcname rule over a hunk's own leading context: the
/// nearest context line above its first change that begins with a letter,
/// `_` or `$` (an unindented item: `fn …`, `impl …`, `def …`), as its
/// head (`section_head`). `None` when the context holds no such line.
pub fn hunk_section(lines: &[String]) -> Option<String> {
    let leading = lines
        .iter()
        .take_while(|line| !line.starts_with('+') && !line.starts_with('-'));
    leading
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|line| line.strip_prefix(' ').unwrap_or(line.as_str()))
        .find(|body| funcname_line(body))
        .and_then(section_head)
}

/// Whether a line starts an item by git's default funcname rule.
pub fn funcname_line(line: &str) -> bool {
    line.chars()
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_' || ch == '$')
}

/// What a Thread did to one file, folded from its tool rows' diffs: the
/// hover card's `modified in this thread · +9 −4 · 2 min ago`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub added: usize,
    pub removed: usize,
    /// The first changed line of the most recent edit, on the new side.
    pub last_change_line: Option<u32>,
    /// When that edit landed, where a live fold saw it.
    pub at: Option<std::time::SystemTime>,
}

/// What `blocks` did to `path` (`Transcript::file_stat` over a render
/// window): matched whole or by a path suffix in either direction, the added
/// and removed lines across every edit, the first changed line of the latest
/// edit, and when that edit settled (`settled_at`, by call). `None` when no
/// block changed the file.
pub fn file_stat_in(
    blocks: &[Block],
    settled_at: &std::collections::BTreeMap<String, std::time::SystemTime>,
    path: &str,
) -> Option<FileStat> {
    let mut stat: Option<FileStat> = None;
    for block in blocks {
        let Body::Tool(tool) = &block.body else {
            continue;
        };
        for diff in tool.diffs.iter().filter(|diff| same_file(&diff.path, path)) {
            let entry = stat.get_or_insert(FileStat {
                added: 0,
                removed: 0,
                last_change_line: None,
                at: None,
            });
            entry.added += diff.added;
            entry.removed += diff.removed;
            if let Some(line) = first_changed_line(diff) {
                entry.last_change_line = Some(line);
            }
            if let Some(at) = settled_at.get(&tool.call) {
                entry.at = Some(*at);
            }
        }
    }
    stat
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub omitted_bytes: usize,
}
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurnDiff {
    pub turn_id: String,
    pub diff: String,
    pub omitted_bytes: usize,
}

/// A file edit, ready to draw red and green.
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
}

/// The change an edit approval asks to make, drawn as the diff it would
/// leave (Claude's `Edit`, `MultiEdit` and `Write` carry the text itself,
/// before the call runs; its row's `structuredPatch` comes only after).
/// Each replacement is one hunk: its old text against its new, line by
/// line, placed where the old text stands in the file today. `path` reads
/// relative to `workspace` when it is inside it. `None` for any other tool,
/// or an input that names no change.
pub fn proposed_diff(
    tool_name: &str,
    input: &serde_json::Value,
    workspace: Option<&std::path::Path>,
) -> Option<Diff> {
    let path = input.get("file_path").and_then(serde_json::Value::as_str)?;
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let full = match workspace {
        Some(root) if !std::path::Path::new(path).is_absolute() => root.join(path),
        _ => std::path::PathBuf::from(path),
    };
    let current = std::fs::read_to_string(&full).ok();
    let replacements: Vec<(String, String)> = match tool_name {
        "Edit" => vec![(text(input, "old_string")?, text(input, "new_string")?)],
        "MultiEdit" => input
            .get("edits")?
            .as_array()?
            .iter()
            .filter_map(|edit| Some((text(edit, "old_string")?, text(edit, "new_string")?)))
            .collect(),
        "Write" => vec![(current.clone().unwrap_or_default(), text(input, "content")?)],
        _ => return None,
    };
    if replacements.is_empty() {
        return None;
    }
    let hunks = replacements
        .iter()
        .map(|(old, new)| {
            // Where the old text starts in the file, counted in lines.
            let start = current
                .as_deref()
                .filter(|_| !old.is_empty())
                .and_then(|file| file.find(old.as_str()))
                .and_then(|at| {
                    current
                        .as_deref()
                        .map(|file| file[..at].matches('\n').count())
                })
                .map_or(1, |before| before as u32 + 1);
            let lines = line_diff(old, new);
            let count =
                |mark: char| lines.iter().filter(|line| !line.starts_with(mark)).count() as u32;
            Hunk {
                old_start: start,
                old_lines: count('+'),
                new_start: start,
                new_lines: count('-'),
                section: hunk_section(&lines),
                lines,
            }
        })
        .collect();
    let shown = workspace
        .and_then(|root| full.strip_prefix(root).ok())
        .map(|inside| inside.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    Some(Diff::new(shown, hunks))
}

/// `old` against `new`, line by line, each line marked as a hunk's are
/// (`' '` kept, `'-'` removed, `'+'` added): the longest common run kept,
/// removals before the additions that replace them. Past a few hundred
/// lines a side the whole of `old` is removed and `new` added.
pub fn line_diff(old: &str, new: &str) -> Vec<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let (n, m) = (a.len(), b.len());
    if n.saturating_mul(m) > 250_000 {
        return a
            .iter()
            .map(|line| format!("-{line}"))
            .chain(b.iter().map(|line| format!("+{line}")))
            .collect();
    }
    // `keep[i][j]`: the longest common run of `a[i..]` and `b[j..]`.
    let width = m + 1;
    let mut keep = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            keep[i * width + j] = if a[i] == b[j] {
                keep[(i + 1) * width + j + 1] + 1
            } else {
                keep[(i + 1) * width + j].max(keep[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut lines = Vec::with_capacity(n.max(m));
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            lines.push(format!(" {}", a[i]));
            i += 1;
            j += 1;
        } else if i < n && (j == m || keep[(i + 1) * width + j] >= keep[i * width + j + 1]) {
            lines.push(format!("-{}", a[i]));
            i += 1;
        } else {
            lines.push(format!("+{}", b[j]));
            j += 1;
        }
    }
    lines
}

impl Diff {
    fn new(path: String, hunks: Vec<Hunk>) -> Self {
        let (added, removed) = hunks.iter().fold((0, 0), |(added, removed), hunk| {
            let (a, r) = hunk_stat(hunk);
            (added + a, removed + r)
        });
        Self {
            added,
            removed,
            path,
            hunks,
        }
    }
}

/// A hunk's change size: its `+` and `-` lines, or what its header counts
/// when the lines a provider sent were cut short of it (`@@ -208,7
/// +208,11 @@` over four context lines is `+7 −3`, however many rows came).
fn hunk_stat(hunk: &Hunk) -> (usize, usize) {
    let count = |mark: char| {
        hunk.lines
            .iter()
            .filter(|line| line.starts_with(mark))
            .count()
    };
    let (added, removed, context) = (count('+'), count('-'), count(' '));
    // Only a change (lines both sides) reads its header: a pure insertion
    // or deletion whose header is rough keeps its own count.
    if added == 0 || removed == 0 {
        return (added, removed);
    }
    let from_header = |lines: u32| (lines as usize).saturating_sub(context);
    (
        added.max(from_header(hunk.new_lines)),
        removed.max(from_header(hunk.old_lines)),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToolState {
    Running,
    Ok,
    /// The stream ended before the provider reported this call’s result.
    Unavailable,
    /// The operator stopped it: the call was denied, or the turn was
    /// stopped while it ran. Not a failure, so never red.
    Stopped,
    /// The provider handed the model a failure; the operator sees why.
    Failed(String),
}

/// Whether a call named `name` that ran `command` (its row's summary)
/// commits, pushes or works a pull request: a shell's `git commit`, `git
/// push`, `gh pr …`.
fn publishes(name: &str, command: &str) -> bool {
    tools::policy(name).kind == tools::ToolKind::Command
        && ["git commit", "git push", "gh pr "]
            .iter()
            .any(|verb| command.contains(verb))
}

/// The purpose a call's input states, when the provider wrote one.
fn call_title(input: &serde_json::Value) -> Option<String> {
    ["title", "description", "reason"]
        .into_iter()
        .find_map(|key| {
            input
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        })
        .map(str::to_owned)
}

/// Whether `name`'s row opens while its input still streams (HD39): an
/// edit's input is the change itself, often long, and its row should not
/// wait for all of it.
pub fn drafts_edit(name: &str) -> bool {
    matches!(name, "Edit" | "MultiEdit" | "Write")
}

/// What an edit's draft (its input so far) would change, read off the
/// input alone — no file is read on a draft: each replacement is one hunk,
/// its old text against its new (a Write's all added). Its numbers wait
/// for the call's result, which brings the real patch.
fn draft_diffs(name: &str, input: &serde_json::Value) -> Vec<Diff> {
    let Some(path) = input.get("file_path").and_then(serde_json::Value::as_str) else {
        return Vec::new();
    };
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let pairs: Vec<(String, String)> = match name {
        "Write" => vec![(String::new(), text(input, "content"))],
        "Edit" => vec![(text(input, "old_string"), text(input, "new_string"))],
        "MultiEdit" => input
            .get("edits")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .map(|edit| (text(edit, "old_string"), text(edit, "new_string")))
            .collect(),
        _ => Vec::new(),
    };
    let hunks: Vec<Hunk> = pairs
        .iter()
        .filter(|(old, new)| !(old.is_empty() && new.is_empty()))
        .map(|(old, new)| {
            let lines = line_diff(old, new);
            let count =
                |mark: char| lines.iter().filter(|line| !line.starts_with(mark)).count() as u32;
            Hunk {
                old_start: 0,
                old_lines: count('+'),
                new_start: 0,
                new_lines: count('-'),
                section: None,
                lines,
            }
        })
        .collect();
    if hunks.is_empty() {
        return Vec::new();
    }
    vec![Diff::new(path.to_owned(), hunks)]
}

/// Which running calls a stream's end retires.
#[derive(Clone, Copy)]
enum Retire {
    /// A turn ended: background work runs on.
    Foreground,
    /// A turn the operator stopped: as `Foreground`, but the calls it cut
    /// off read as stopped, not as lost.
    Stopped,
    /// The Session (or its log) ended: nothing runs on.
    All,
}

/// The muted line a handback leaves where it completed, in Claude's words:
/// `Background command completed · <its description>`, or for an agent
/// `Background task completed · Agent "<its task>" · took 22m 55s`.
fn handback_line(tool: &ToolBlock, elapsed_ms: Option<u64>) -> String {
    let outcome = match tool.state {
        ToolState::Failed(_) => "failed",
        ToolState::Stopped => "stopped",
        _ => "completed",
    };
    let label = tool.title.as_deref().unwrap_or(&tool.summary);
    if tools::policy(&tool.name).kind == tools::ToolKind::Agent {
        let mut line = format!("Background task {outcome} \u{b7} Agent \"{label}\"");
        if let Some(elapsed) = elapsed_ms {
            line.push_str(" \u{b7} took ");
            line.push_str(&crate::progress::settled_duration_label(
                std::time::Duration::from_millis(elapsed),
            ));
        }
        line
    } else {
        format!("Background command {outcome} \u{b7} {label}")
    }
}

/// A run of text with one inline style.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    /// Backticked inline code.
    Code,
    /// `**emphasized**` prose.
    Bold,
    /// A markdown link's text. The target is dropped at the fold: v1
    /// renders links inert, and a URL nobody can follow is noise.
    Link,
}

/// A highlighted run of code.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub text: String,
    pub class: Class,
}

/// What a highlighter can say about a run — small on purpose: a Pane maps
/// these to colours, and a bigger vocabulary would be a theme, not a fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Plain,
    Keyword,
    Str,
    Comment,
    Number,
    /// A called name: `name(`, and Rust's `name!`.
    Function,
    /// A capitalised name.
    Type,
    /// ASCII punctuation and operators.
    Punct,
}

/// Syntax highlighting, injected. Ferrite never blocks a frame on it: the
/// implementation may answer whenever it likes, and its answer re-enters the
/// Transcript as an ordinary `Input::Highlighted`.
pub trait Highlighter: Send + Sync {
    fn request(&self, request: HighlightRequest);
}

#[derive(Debug, Clone, PartialEq)]
pub struct HighlightRequest {
    pub block: BlockId,
    pub language: Option<String>,
    pub source: String,
}

/// The highlighter a Transcript uses until one is injected: none at all.
struct Unhighlighted;

impl Highlighter for Unhighlighted {
    fn request(&self, _request: HighlightRequest) {}
}

/// The running turn's output as the working line counts it while it
/// streams, the way Claude Code's spinner does: about a token for every
/// `CHARS_PER_TOKEN` characters streamed (answer text, tool input and
/// thinking), the provider's thinking estimate (`SessionEvent::
/// ThinkingTokens`) standing in for thinking it does not stream, snapped
/// up to the provider's usage whenever that reports more. It never goes
/// backwards within a turn. Only a count for the line: never usage or cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct LiveOutput {
    /// Characters of answer text and tool input streamed this turn.
    chars: u64,
    /// Characters of thinking streamed this turn.
    thinking_chars: u64,
    /// The provider's thinking estimates of the turn's earlier messages.
    thought_before: u64,
    /// Its estimate of the message the model thinks in now.
    thinking: u64,
    /// The last usage snapped to, and the estimate when it was.
    snap: u64,
    snapped_at: u64,
}

impl LiveOutput {
    /// Claude Code's own rule of thumb for streamed text.
    const CHARS_PER_TOKEN: u64 = 4;

    /// What the streamed characters and the thinking estimate come to.
    fn estimate(&self) -> u64 {
        let thought =
            (self.thinking_chars / Self::CHARS_PER_TOKEN).max(self.thought_before + self.thinking);
        self.chars / Self::CHARS_PER_TOKEN + thought
    }

    /// The count now: the last usage snapped to, and what streamed since.
    fn tokens(&self) -> u64 {
        self.snap + self.estimate().saturating_sub(self.snapped_at)
    }

    /// The provider's estimate of the message it thinks in: a smaller one
    /// is the next message's, the last one's then counted as thought.
    fn think(&mut self, estimated: u64) {
        if estimated < self.thinking {
            self.thought_before += self.thinking;
        }
        self.thinking = estimated;
    }

    /// The provider reported the turn's output: the count snaps up to it,
    /// and never down.
    fn report(&mut self, reported: u64) {
        if reported > self.tokens() {
            self.snap = reported;
            self.snapped_at = self.estimate();
        }
    }
}

/// What a Transcript folds: provider events, and answers to its own requests.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Event(SessionEvent),
    /// A line the operator just sent. Not a SessionEvent: it is Ferrite's own
    /// act, and the provider will never echo it back.
    Prompt(String),
    /// A prompt the Server just sent on its own (`crate::wake`): a turn
    /// begins as for a prompt, its Block marked as the Server's.
    Wake(crate::wake::Wake),
    /// Something Ferrite itself needs to say — a send that failed, a session
    /// that was never spawned. Also not the provider's word.
    Notice(String),
    /// The operator answered a Decision. The provider will say what happens
    /// next; this is the record that they were the one who unblocked it.
    Answered {
        allowed: bool,
        tool_name: String,
    },
    /// This Thread's history was replayed from the log: it reopened.
    /// Never recorded — a log that replayed itself would grow one revival
    /// line per restart.
    Revived,
    /// Nothing the Subject ran runs any more: it settled, went away or lost
    /// its Session. Never recorded: the log holds what said so.
    Retired,
    /// Another name of the Subject brought its records in among these. What
    /// one name still ran when the other's turn ended runs no more from
    /// here, and the Subject stands as the name heard from last did, in a
    /// turn that has its prompt or not. `None` once a third name joins: this
    /// says nothing of how that one stood. `join` tells this join from the
    /// Subject's others.
    /// Never recorded: the log holds the alias.
    Joined {
        stood: Option<Stood>,
        join: u64,
    },
    /// A highlighter's answer, arriving whenever it is ready.
    Highlighted {
        block: BlockId,
        tokens: Vec<Token>,
    },
    /// A completion fact observed while the turn was live. Replay must use
    /// these stored values, never a fresh clock or wall time.
    CompletionObservation {
        elapsed_ms: u64,
        completed_at: String,
        /// The turn's token counts, as observed; `None` in older logs.
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        /// The account Main's turn ran on, which its log line keeps.
        /// `None` for a Subagent's turn, which runs on its Thread's, and in
        /// older logs.
        account: Option<crate::account::Account>,
    },
    /// When the prompt just before it was sent (`7:31 pm`), observed live
    /// and recorded right after the prompt. Replay restores the stored
    /// value; a log from before it was kept draws no time.
    PromptObservation {
        sent_at: String,
        /// The id the prompt was sent under (Claude's message uuid), from
        /// the prompt ids' first release on; `None` in older logs.
        prompt_id: Option<String>,
    },
    /// The wall clock where the log stands (`clock::minute_stamp`),
    /// observed live whenever its minute moves and recorded before the
    /// event it heads: what the blocks after it are stamped with
    /// (`Block::at`). Replay restores the stored value.
    ClockObservation {
        at: String,
    },
    /// The conversation went back to before the prompt `prompt` names:
    /// that prompt and everything after it are gone (`truncate_from`).
    /// `dropped` counts the prompts it took, for the log's turn count.
    Rewind {
        prompt: String,
        dropped: u64,
    },
}

/// What one apply changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Update {
    /// Exactly the Blocks whose content changed.
    pub dirty: Vec<BlockId>,
    /// The newest that changed of those that do not show (`Transcript::hide`).
    pub(crate) held: Option<BlockId>,
    /// Blocks that fell off the far end of the transcript and no longer exist.
    pub evicted: Vec<BlockId>,
    /// A point the log is worth flushing at — never mid-delta.
    pub boundary: Option<Boundary>,
}

/// Latest provider-reported context occupancy and the model's window limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub total_tokens: u64,
    pub context_window: Option<u64>,
}

/// What the Session is doing, as the transcript last saw it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Status {
    #[default]
    Idle,
    Streaming,
    /// Stopped on a Decision only the operator can answer.
    Blocked,
    Closed,
}

/// Somewhere the transcript is consistent enough to persist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    TurnEnded,
    Closed,
}

pub struct Transcript {
    /// Everything folded, the first `hidden` of it unseen: rows of an older
    /// page not loaded yet, held for what still lands on them (`hide`).
    blocks: Vec<Block>,
    hidden: usize,
    /// The held rows that changed (`landed`).
    landed: std::collections::BTreeSet<BlockId>,
    /// The line that is heard, which names what it draws (`BlockId`).
    line: u64,
    /// The name given last.
    last_id: BlockId,
    /// The calls still being written: no line has their rows yet, nor says
    /// that a turn runs.
    drafts: std::collections::BTreeSet<String>,
    /// Monotonic presentation version for cached transcript renderers.
    revision: u64,
    /// The answer section still growing, and its Block.
    section: OpenSection,
    highlighter: Arc<dyn Highlighter>,
    /// How many Blocks a Pane keeps before the oldest fall away.
    capacity: usize,
    /// The turn that runs has its prompt, here or fallen away.
    prompted: bool,
    /// The same of the turn last heard of among what is over (`swap_past`).
    past_prompted: bool,
    status: Status,
    /// While a Decision blocks: how it stands but for that, which is what its
    /// log says.
    covered: Option<Status>,
    model: Option<String>,
    session_id: Option<String>,
    last_cost: Option<f64>,
    /// The current turn's result, cleared when another turn starts. Cost
    /// cannot stand in for this: Codex completes without reporting dollars.
    turn_outcome: Option<TurnOutcome>,
    turn_diff: Option<TurnDiff>,
    usage: Option<Usage>,
    usage_details: Option<crate::UsageDetails>,
    context_details: Option<crate::ContextDetails>,
    session: SessionFacts,
    /// When the running turn began — the operator's prompt went out — for
    /// the working line's clock. None between turns.
    turn_started: Option<std::time::Instant>,
    /// Output tokens the running turn has produced, summed across the
    /// messages it streams. Adapters normalize current reports to a per-turn
    /// total; the smaller-report fallback supports older stored events.
    turn_output_tokens: u64,
    last_report: u64,
    /// The running turn's output as counted live (`turn_output_live`).
    live: LiveOutput,
    /// Input tokens the running (or last) turn consumed, summed the same way
    /// as `turn_output_tokens` (a running total grows; a smaller report is a
    /// new message's own count).
    turn_input_tokens: u64,
    last_input_report: u64,
    /// When each edit settled, where a live fold saw it (`note_settled_at`):
    /// the hover card's `2 min ago`. Replay never stamps one.
    settled_at: std::collections::BTreeMap<String, std::time::SystemTime>,
    /// Which reasoning summary part the tail Block belongs to.
    summary_index: Option<u64>,
    progress: Progress,
    output_tails: std::collections::BTreeMap<String, OutputTail>,
    /// Calls the provider refused by its permission mode (HD22), kept by id:
    /// the refusal can arrive before the call's row does.
    denied: std::collections::BTreeSet<String>,
    /// Each running test call's count, folded line by line from its stream.
    test_counts: std::collections::BTreeMap<String, TestCounter>,
    thinking_open: bool,
    /// The thought still growing at the tail, and how far its heading has
    /// been read for the live status.
    thought: Option<(BlockId, crate::progress::HeadingScan)>,
    latest_reasoning_part: Option<BlockId>,
    reasoning_parts: std::collections::BTreeMap<(String, u64), BlockId>,
    /// Results that arrived before their call's row (a denial can), oldest
    /// first, waiting for it within the turn.
    orphan_results: Vec<(String, SessionEvent)>,
    /// The running turn's next steps, the latest the agent called, held until
    /// the turn ends so it lands under the turn's whole answer
    /// (`place_next_steps`).
    pending_next_steps: Option<crate::next_steps::NextSteps>,
    /// How many settled calls may have moved the workspace's git or forge
    /// state behind the agent's own edits (`published`).
    published: u64,
    /// The latest `Input::ClockObservation`'s stamp: what a new block's
    /// `at` reads.
    clock: Option<String>,
    /// The oldest Blocks were dropped, by the Block limit or the owner's
    /// content budget: what shows is not where the conversation began.
    earlier_dropped: bool,
    /// While an input that settled another name of this Subject applies
    /// (`apply_sparing`): the calls it does not end, each with the join that
    /// brings the two names together.
    spared: Option<Spared>,
    /// Calls that ran on under one name when another's turn ended, by the
    /// join of the two, and what each reads from there if nothing has
    /// settled it by then.
    cut: std::collections::BTreeMap<(u64, String), ToolState>,
    /// The calls a join ended (`cut`): a later result still settles them.
    cut_off: std::collections::BTreeSet<String>,
}

/// A test runner's progress, read off its output one complete line at a
/// time: the total it announces and the result lines it prints.
///
/// - cargo: `running N tests` per test binary (summed), one `test <name> ...
///   ok|FAILED|ignored` per test.
/// - pytest: `collected N items`, then `path::test PASSED` (verbose) or a
///   row of `.FsExX` per file.
/// - jest/vitest: per-test `✓`/`✕` lines; `Tests: … N total` at the end.
/// - `go test -v`: each `=== RUN` announces one, each `--- PASS|FAIL|SKIP`
///   settles one.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TestCounter {
    partial: String,
    done: u32,
    total: u32,
}

impl TestCounter {
    fn push(&mut self, text: &str) {
        for ch in text.chars() {
            if matches!(ch, '\n' | '\r') {
                let line = std::mem::take(&mut self.partial);
                self.line(&line);
            } else if self.partial.len() < 4096 {
                self.partial.push(ch);
            }
        }
    }

    fn line(&mut self, line: &str) {
        let line = crate::progress::one_line(line, 4096);
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let count_before = |line: &str, word: &str| -> Option<u32> {
            let words: Vec<&str> = line.split_whitespace().collect();
            words.windows(2).find_map(|pair| {
                (pair[1].trim_end_matches([',', '.', ';']) == word)
                    .then(|| pair[0].parse().ok())
                    .flatten()
            })
        };
        // cargo
        if let Some(rest) = line.strip_prefix("running ") {
            if let Some(count) = rest
                .strip_suffix(" tests")
                .or_else(|| rest.strip_suffix(" test"))
                .and_then(|count| count.trim().parse::<u32>().ok())
            {
                self.total = self.total.saturating_add(count);
                return;
            }
        }
        if test_result_line(line).is_some() {
            self.done = self.done.saturating_add(1);
            return;
        }
        // pytest
        if let Some(rest) = line.strip_prefix("collected ") {
            if let Some(count) = rest
                .split_whitespace()
                .next()
                .and_then(|count| count.parse::<u32>().ok())
            {
                self.total = count;
                return;
            }
        }
        if line.contains("::")
            && [
                " PASSED", " FAILED", " SKIPPED", " ERROR", " XFAIL", " XPASS",
            ]
            .iter()
            .any(|word| line.contains(word))
        {
            self.done = self.done.saturating_add(1);
            return;
        }
        if let Some((path, marks)) = line.split_once(".py ") {
            let marks = marks.split('[').next().unwrap_or("").trim();
            if !path.contains(' ')
                && !marks.is_empty()
                && marks
                    .chars()
                    .all(|ch| matches!(ch, '.' | 'F' | 's' | 'E' | 'x' | 'X'))
            {
                self.done = self.done.saturating_add(marks.chars().count() as u32);
                return;
            }
        }
        // jest / vitest
        if let Some(rest) = line.strip_prefix("Tests:") {
            if let Some(total) = count_before(rest, "total") {
                self.total = total;
            }
            return;
        }
        if ["\u{2713} ", "\u{2715} ", "\u{221a} ", "\u{d7} "]
            .iter()
            .any(|mark| line.starts_with(mark))
        {
            self.done = self.done.saturating_add(1);
            return;
        }
        // go test -v
        if line.starts_with("=== RUN ") {
            self.total = self.total.saturating_add(1);
        } else if line.starts_with("--- PASS")
            || line.starts_with("--- FAIL")
            || line.starts_with("--- SKIP")
        {
            self.done = self.done.saturating_add(1);
        }
    }

    fn progress(&self) -> Option<TestProgress> {
        if self.total > 0 {
            return Some(TestProgress {
                done: self.done.min(self.total),
                total: self.total,
            });
        }
        // Results with no announcement: the count, against no total.
        (self.done > 0).then_some(TestProgress {
            done: self.done,
            total: 0,
        })
    }
}

/// The record an answered request leaves (`allowed Bash`, `denied Edit`):
/// history and search keep it; the transcript draws the call's own row
/// instead.
pub fn is_decision_record(text: &str) -> bool {
    [ANSWER_ALLOWED, ANSWER_DENIED].iter().any(|verb| {
        text.strip_prefix(verb)
            .is_some_and(|rest| rest.starts_with(' '))
    })
}

/// Those words.
pub(crate) fn answered(allowed: bool, tool_name: &str) -> String {
    let verb = if allowed { ANSWER_ALLOWED } else { ANSWER_DENIED };
    format!("{verb} {tool_name}")
}

const ANSWER_ALLOWED: &str = "allowed";
const ANSWER_DENIED: &str = "denied";

/// The note a first send leaves of where the Thread works (`opened in
/// ~/ferrite`): the head names the Thread's Project and the Panel its
/// checkout, so no row repeats it.
pub fn is_opened_notice(text: &str) -> bool {
    text.starts_with(OPENED_IN)
}

/// The words `is_opened_notice` reads, as the first send writes them.
pub const OPENED_IN: &str = "opened in ";

/// One cargo test result line (`test nav::rows ... ok`), as `(name,
/// verdict)`: `ok`, `FAILED` or `ignored` (an `ignored, reason` counts as
/// ignored). Shared with the transcript's elbow (`test_run_summary`).
pub fn test_result_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix("test ")?;
    let (name, verdict) = rest.rsplit_once(" ... ")?;
    let verdict = verdict.trim();
    let verdict = match verdict {
        "ok" | "FAILED" | "ignored" => verdict,
        other if other.starts_with("ignored") => "ignored",
        _ => return None,
    };
    Some((name.trim(), verdict))
}

/// Keep the latest output line even after the disclosed prefix reaches its
/// byte limit. A line can span native chunks; carriage returns replace it.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct OutputTail {
    line: String,
    last: String,
}
impl OutputTail {
    /// The most of an open line kept: its latest bytes.
    const KEPT: usize = 2048;

    fn push(&mut self, text: &str) -> Option<String> {
        let mut segments = text.split(['\n', '\r']).peekable();
        while let Some(segment) = segments.next() {
            self.extend(segment);
            if segments.peek().is_some() {
                let line = crate::progress::one_line(&self.line, RESULT_CHARS);
                if !line.is_empty() {
                    self.last = line;
                }
                self.line.clear();
            }
        }
        let line = crate::progress::one_line(&self.line, RESULT_CHARS);
        let line = if line.is_empty() { &self.last } else { &line };
        (!line.is_empty()).then(|| line.clone())
    }

    /// Add to the open line, keeping its latest `KEPT` bytes: one copy of
    /// what is kept, never one per character past it.
    fn extend(&mut self, segment: &str) {
        let segment = tail_of(segment, Self::KEPT);
        self.line.push_str(segment);
        if self.line.len() > Self::KEPT {
            let start = self.line.len() - tail_of(&self.line, Self::KEPT).len();
            self.line.drain(..start);
        }
    }
}

/// The last `bytes` of `text` at most, from a character boundary.
fn tail_of(text: &str, bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// What a live Session says that is no part of the conversation and that no
/// log keeps. It outlives the rows: a rebuild, a page shown again and a
/// restart all carry it over whole.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SessionFacts {
    mcp_servers: Vec<crate::McpServer>,
    mcp_authorizations: std::collections::BTreeMap<String, String>,
    /// A persisted percentage would mislead as soon as its rolling window
    /// resets.
    rate_limits: RateLimits,
    /// The account's plan, as the provider names it (`SessionEvent::AccountLabel`).
    plan: Option<String>,
    /// The CLI's version, as it announced it (HD75).
    cli_version: Option<String>,
    /// The tools the CLI had loaded at its handshake (HD14).
    cli_tools: Vec<String>,
    /// How each user hook the CLI ran ended, by id (`None` while it runs):
    /// the name and the outcome (HD18).
    hooks: std::collections::BTreeMap<String, (String, Option<String>)>,
    /// Background tasks the provider refused to stop, by task id: how many
    /// times, and the last reason.
    stop_refusals: std::collections::BTreeMap<String, (u32, String)>,
}

/// Runtime observations travel separately from replayable content. Activity
/// preserves these while rebuilding an item or loading older child history.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Runtime {
    progress: Progress,
    output_tails: std::collections::BTreeMap<String, OutputTail>,
    running_calls: std::collections::BTreeSet<String>,
    status: Status,
    #[serde(default)]
    covered: Option<Status>,
    /// `None` from a Server that did not say: the log's replay does.
    #[serde(default)]
    prompted: Option<bool>,
    model: Option<String>,
    session_id: Option<String>,
    last_cost: Option<f64>,
    turn_outcome: Option<TurnOutcome>,
    usage: Option<Usage>,
    #[serde(with = "crate::clock::carried::option")]
    turn_started: Option<std::time::Instant>,
    turn_output_tokens: u64,
    last_report: u64,
    live: LiveOutput,
    turn_input_tokens: u64,
    last_input_report: u64,
    settled_at: std::collections::BTreeMap<String, std::time::SystemTime>,
    test_counts: std::collections::BTreeMap<String, TestCounter>,
    turn_diff: Option<TurnDiff>,
    usage_details: Option<crate::UsageDetails>,
    context_details: Option<crate::ContextDetails>,
    #[serde(flatten)]
    session: SessionFacts,
}

impl Runtime {
    /// Its status, and whether the turn that runs has its prompt.
    pub(crate) fn stood(&self) -> Stood {
        Stood {
            status: self.covered.unwrap_or(self.status),
            prompted: self.prompted == Some(true),
        }
    }

    /// Another name of the same Subject joins: what it runs runs on here, and
    /// its turn is this one's.
    pub(crate) fn join(&mut self, other: Runtime) {
        self.prompted = self.prompted.max(other.prompted);
        self.running_calls.extend(other.running_calls);
        self.output_tails.extend(other.output_tails);
    }
}

/// What the end of one name's turn leaves of another name of its Subject.
#[derive(Debug, Clone, Default)]
pub(crate) struct Spared {
    /// Its calls, each with the join (its sequence) that brought it in.
    pub(crate) calls: std::collections::BTreeMap<String, u64>,
    /// How it stood, and goes on.
    pub(crate) stood: Stood,
}

/// What of a turn runs.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stood {
    pub(crate) status: Status,
    /// It has its prompt, so another only steers it.
    pub(crate) prompted: bool,
}

impl Stood {
    pub(crate) fn runs(self) -> bool {
        matches!(self.status, Status::Streaming | Status::Blocked)
    }

    /// How two names of one Subject stand together.
    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            status: if self.runs() { self.status } else { other.status },
            prompted: self.prompted || other.prompted,
        }
    }
}

/// Whether a turn that has its prompt runs after `input`, which ended one
/// name's turn alone when it `spared` another's. `None`: it says nothing of
/// that.
pub(crate) fn prompts(input: &Input, spared: Option<&Spared>) -> Option<bool> {
    match input {
        Input::Prompt(_) | Input::Wake(_) => Some(true),
        Input::Retired => Some(spared.is_some_and(|spared| spared.stood.prompted)),
        Input::Revived
        | Input::Event(SessionEvent::TurnEnded { .. } | SessionEvent::Closed { .. }) => Some(false),
        Input::Joined { stood, .. } => stood.map(|stood| stood.prompted),
        _ => None,
    }
}

/// Blocks a long-running Thread keeps in memory. Generous enough that a Pane
/// streaming all day scrolls back through the Thread's own history rather
/// than a recent sliver of it.
const DEFAULT_CAPACITY: usize = 2000;

impl Default for Transcript {
    fn default() -> Self {
        Self::new(Arc::new(Unhighlighted))
    }
}

impl Transcript {
    pub fn turn_diff(&self) -> Option<&TurnDiff> {
        self.turn_diff.as_ref()
    }
    pub fn new(highlighter: Arc<dyn Highlighter>) -> Self {
        Self::with_capacity(highlighter, DEFAULT_CAPACITY)
    }

    pub fn with_capacity(highlighter: Arc<dyn Highlighter>, capacity: usize) -> Self {
        Self {
            blocks: Vec::new(),
            hidden: 0,
            landed: Default::default(),
            line: 0,
            last_id: BlockId { line: 0, nth: 0 },
            drafts: Default::default(),
            revision: 0,
            section: OpenSection::default(),
            highlighter,
            capacity,
            prompted: false,
            past_prompted: false,
            status: Status::default(),
            covered: None,
            model: None,
            session_id: None,
            last_cost: None,
            turn_outcome: None,
            turn_diff: None,
            usage: None,
            usage_details: None,
            context_details: None,
            session: SessionFacts::default(),
            turn_started: None,
            turn_output_tokens: 0,
            last_report: 0,
            live: LiveOutput::default(),
            turn_input_tokens: 0,
            last_input_report: 0,
            settled_at: Default::default(),
            summary_index: None,
            progress: Progress::default(),
            output_tails: Default::default(),
            denied: Default::default(),
            test_counts: Default::default(),
            published: 0,
            thinking_open: false,
            thought: None,
            latest_reasoning_part: None,
            reasoning_parts: Default::default(),
            orphan_results: Vec::new(),
            pending_next_steps: None,
            clock: None,
            earlier_dropped: false,
            spared: None,
            cut: Default::default(),
            cut_off: Default::default(),
        }
    }

    /// Whether the oldest Blocks were dropped to keep the rest: the Thread
    /// began before the first Block here. A rewind's cut does not count, it
    /// removes the end.
    pub fn earlier_dropped(&self) -> bool {
        self.earlier_dropped
    }

    /// Say whether there is more before these Blocks: the owner dropped it
    /// beyond this Transcript's sight, or has not loaded it.
    pub(crate) fn set_earlier_dropped(&mut self, dropped: bool) {
        self.earlier_dropped = dropped;
    }

    /// The latest clock observation's stamp, which new blocks are stamped
    /// with.
    pub fn clock(&self) -> Option<&str> {
        self.clock.as_deref()
    }

    /// The calls that launched background work, oldest first, while their
    /// rows are kept: running until handed back (`ToolBlock::background`).
    pub fn background_calls(&self) -> impl Iterator<Item = &ToolBlock> {
        self.blocks.iter().filter_map(|block| match &block.body {
            Body::Tool(tool) if tool.background.is_some() => Some(tool),
            _ => None,
        })
    }

    /// Whether `call`'s work runs on in the background, not yet handed back.
    pub fn running_in_background(&self, call: &str) -> bool {
        self.tool(call).is_some_and(ToolBlock::in_background)
    }

    pub fn status(&self) -> Status {
        self.status
    }

    /// Advances whenever transcript-owned presentation state may have changed.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn set_attention(&mut self, pending: bool, busy: bool) {
        if pending {
            self.block();
        } else if self.status == Status::Blocked {
            let rests = if busy { Status::Streaming } else { Status::Idle };
            self.status = self.covered.take().unwrap_or(rests);
        }
        self.advance_revision();
    }

    /// A Decision waits here.
    fn block(&mut self) {
        if self.status != Status::Blocked {
            self.covered = Some(self.status);
            self.status = Status::Blocked;
        }
    }

    /// How it stands but for a Decision that waits.
    fn stands(&mut self) -> &mut Status {
        self.covered.as_mut().unwrap_or(&mut self.status)
    }

    pub(crate) fn stood(&self) -> Stood {
        Stood {
            status: self.covered.unwrap_or(self.status),
            prompted: self.prompted,
        }
    }

    pub(crate) fn runtime(&self) -> Runtime {
        Runtime {
            progress: self.progress.clone(),
            output_tails: self.output_tails.clone(),
            running_calls: self
                .blocks
                .iter()
                .filter_map(|block| match &block.body {
                    Body::Tool(tool) if tool.state == ToolState::Running => Some(tool.call.clone()),
                    _ => None,
                })
                .collect(),
            status: self.status,
            covered: self.covered,
            prompted: Some(self.prompted),
            model: self.model.clone(),
            session_id: self.session_id.clone(),
            last_cost: self.last_cost,
            turn_outcome: self.turn_outcome.clone(),
            usage: self.usage,
            turn_started: self.turn_started,
            turn_output_tokens: self.turn_output_tokens,
            last_report: self.last_report,
            live: self.live,
            turn_input_tokens: self.turn_input_tokens,
            last_input_report: self.last_input_report,
            settled_at: self.settled_at.clone(),
            test_counts: self.test_counts.clone(),
            turn_diff: self.turn_diff.clone(),
            usage_details: self.usage_details.clone(),
            context_details: self.context_details.clone(),
            session: self.session.clone(),
        }
    }

    /// The calls and visuals still running here.
    fn running(&self) -> std::collections::BTreeSet<String> {
        use crate::visual::Status;
        self.blocks
            .iter()
            .filter_map(|block| match &block.body {
                Body::Tool(tool) if tool.state == ToolState::Running => Some(tool.call.clone()),
                Body::Visual(visual)
                    if matches!(visual.status, Status::Drawing | Status::Checking) =>
                {
                    Some(visual.id.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// The calls and visuals drawn here, however they stand.
    pub(crate) fn calls(&self) -> std::collections::BTreeSet<String> {
        self.blocks
            .iter()
            .filter_map(|block| block.body.call().cloned())
            .collect()
    }

    /// Two names have joined at `join`: what the end of one's turn cut short
    /// under the other ends, keeping what it said until now.
    fn end_cut(&mut self, join: u64) -> Vec<BlockId> {
        use crate::visual::Status;
        let cut = &self.cut;
        let cut_off = &mut self.cut_off;
        self.blocks
            .iter_mut()
            .filter_map(|block| {
                match &mut block.body {
                    Body::Tool(tool) if tool.state == ToolState::Running => {
                        tool.state = cut.get(&(join, tool.call.clone()))?.clone();
                        cut_off.insert(tool.call.clone());
                    }
                    Body::Visual(visual)
                        if matches!(visual.status, Status::Drawing | Status::Checking)
                            && cut.contains_key(&(join, visual.id.clone())) =>
                    {
                        visual.status = Status::Failed(VISUAL_UNFINISHED.into())
                    }
                    _ => return None,
                }
                Some(block.id)
            })
            .collect()
    }

    pub(crate) fn restore_runtime(&mut self, runtime: Runtime) {
        self.progress = runtime.progress;
        self.output_tails = runtime.output_tails;
        for block in &mut self.blocks {
            if let Body::Tool(tool) = &mut block.body {
                match tool.state {
                    ToolState::Running if !runtime.running_calls.contains(&tool.call) => {
                        tool.state = ToolState::Unavailable
                    }
                    ToolState::Unavailable
                        if runtime.running_calls.contains(&tool.call)
                            && !self.cut_off.contains(&tool.call) =>
                    {
                        tool.state = ToolState::Running
                    }
                    _ => {}
                }
            }
        }
        self.status = runtime.status;
        self.covered = runtime.covered;
        self.prompted = runtime.prompted.unwrap_or(self.prompted);
        self.model = runtime.model;
        self.session_id = runtime.session_id;
        self.last_cost = runtime.last_cost;
        self.turn_outcome = runtime.turn_outcome;
        self.usage = runtime.usage;
        self.turn_started = runtime.turn_started;
        self.turn_output_tokens = runtime.turn_output_tokens;
        self.last_report = runtime.last_report;
        self.live = runtime.live;
        self.turn_input_tokens = runtime.turn_input_tokens;
        self.last_input_report = runtime.last_input_report;
        // An edit's time is a live observation the rebuilt content cannot
        // replay: keep what was seen.
        for (call, at) in runtime.settled_at {
            self.settled_at.entry(call).or_insert(at);
        }
        for (call, count) in runtime.test_counts {
            self.test_counts.entry(call).or_insert(count);
        }
        self.turn_diff = runtime.turn_diff;
        self.usage_details = runtime.usage_details;
        self.context_details = runtime.context_details;
        self.session = runtime.session;
        self.advance_revision();
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn last_cost(&self) -> Option<f64> {
        self.last_cost
    }

    /// The current turn's result; None before a turn ends or after new
    /// activity. Session closure and revival preserve the recorded result.
    pub fn turn_outcome(&self) -> Option<&TurnOutcome> {
        let waits = self.status == Status::Blocked;
        self.turn_outcome.as_ref().filter(|_| !waits)
    }

    /// How the latest turn ended and the answer it ended on
    /// (`final_reply`).
    pub fn turn_result(&self) -> TurnResult {
        TurnResult {
            outcome: self.turn_outcome.clone(),
            reply: final_reply(self.blocks()),
        }
    }

    /// At rest after a successful turn, independent of whether its provider
    /// reported a cost. A closed Session still needs attention.
    pub fn turn_completed(&self) -> bool {
        self.status == Status::Idle && self.turn_outcome == Some(TurnOutcome::Completed)
    }

    /// The context in use now. Claude names its window on some reports
    /// and not others: one that does not leaves the window last named.
    fn report_usage(&mut self, total_tokens: u64, context_window: Option<u64>) {
        let context_window =
            context_window.or_else(|| self.usage.and_then(|usage| usage.context_window));
        self.usage = Some(Usage {
            total_tokens,
            context_window,
        });
    }

    pub fn usage(&self) -> Option<Usage> {
        self.usage
    }

    pub fn usage_details(&self) -> Option<&crate::UsageDetails> {
        self.usage_details.as_ref()
    }

    pub fn context_details(&self) -> Option<&crate::ContextDetails> {
        self.context_details.as_ref()
    }

    pub fn mcp_servers(&self) -> &[crate::McpServer] {
        &self.session.mcp_servers
    }

    pub fn mcp_authorizations(&self) -> &std::collections::BTreeMap<String, String> {
        &self.session.mcp_authorizations
    }

    pub fn rate_limits(&self) -> &RateLimits {
        &self.session.rate_limits
    }

    /// The account's plan (`Max`), when the provider named it.
    pub fn plan(&self) -> Option<&str> {
        self.session.plan.as_deref()
    }

    /// The user hooks the CLI ran, by id: name, and outcome once it ended
    /// (HD18).
    pub fn hooks(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.session
            .hooks
            .values()
            .map(|(name, outcome)| (name.as_str(), outcome.as_deref()))
    }

    /// How many times the provider has refused to stop background task
    /// `id`, and why the last time. A caller that sent a stop compares the
    /// count with the one it saw before, to learn its own was refused.
    pub fn stop_refusal(&self, id: &str) -> Option<(u32, &str)> {
        self.session
            .stop_refusals
            .get(id)
            .map(|(count, why)| (*count, why.as_str()))
    }

    /// The tools the CLI had loaded, when the live Session announced them
    /// (HD14): what the model could call, never inferred from what it did.
    pub fn cli_tools(&self) -> &[String] {
        &self.session.cli_tools
    }

    /// The CLI's version, when the live Session announced it (HD75).
    pub fn cli_version(&self) -> Option<&str> {
        self.session.cli_version.as_deref()
    }

    /// Grows each time a settled call may have moved the workspace's git
    /// or forge state where the agent's own edits do not show it (HD27): a
    /// commit, a push or a pull request run as a command, or background
    /// work handed back. Whoever shows Changes reads the forge again when
    /// it moves.
    pub fn published(&self) -> u64 {
        self.published
    }

    /// When the running turn started; None between turns.
    pub fn turn_started(&self) -> Option<std::time::Instant> {
        self.turn_started
    }

    /// How long the running turn has been going; None between turns. Read
    /// off `clock::instant`, so a fixture freezes it.
    pub fn turn_elapsed(&self) -> Option<std::time::Duration> {
        self.turn_started
            .map(|started| crate::clock::instant().saturating_duration_since(started))
    }

    /// Output tokens the running (or last) turn produced.
    pub fn turn_output_tokens(&self) -> u64 {
        self.turn_output_tokens
    }

    /// The running turn's output as the working line counts it, live
    /// ([`LiveOutput`]): from what has streamed, snapped up to the usage
    /// reported, never going backwards. The last turn's, between turns.
    pub fn turn_output_live(&self) -> u64 {
        self.live.tokens()
    }

    /// Input tokens the running (or last) turn consumed.
    pub fn turn_input_tokens(&self) -> u64 {
        self.turn_input_tokens
    }

    /// When the Thread's first prompt in this window was sent, as its band
    /// prints it (`7:18 pm`).
    pub fn started_at(&self) -> Option<&str> {
        self.blocks()
            .iter()
            .find(|block| matches!(block.body, Body::Prompt(_)))
            .and_then(|block| block.sent_at.as_deref())
    }

    /// When the newest prompt went out or turn ended, in milliseconds since
    /// the epoch on the clock that stamped it: what `Store::last_activity`
    /// reads off a log's tail, for a Thread whose log is on another machine.
    pub fn last_activity_ms(&self) -> Option<i64> {
        self.blocks().iter().rev().find_map(|block| {
            let stamp = match &block.body {
                Body::Prompt(_) => block.sent_at.as_deref(),
                Body::TurnEnd(end) => end.completed_at.as_deref(),
                _ => None,
            }?;
            crate::clock::parse_local(stamp).map(|at| at.timestamp_millis())
        })
    }

    /// How many turns have ended in this window.
    pub fn turn_count(&self) -> usize {
        self.blocks()
            .iter()
            .filter(|block| matches!(block.body, Body::TurnEnd(_)))
            .count()
    }

    /// The latest completed turn's settled time (`41s`).
    pub fn last_working_ms(&self) -> Option<u64> {
        self.blocks()
            .iter()
            .rev()
            .find_map(|block| match &block.body {
                Body::TurnEnd(end) if end.completed() => end.elapsed_ms,
                _ => None,
            })
    }

    /// Record when an edit settled, observed live (`activity` calls this for
    /// a live completion only): the hover card's age.
    pub(crate) fn note_settled_at(&mut self, call: &str, at: std::time::SystemTime) {
        self.settled_at.insert(call.to_owned(), at);
    }

    /// What this Thread did to `path` (matched whole, or by a path suffix in
    /// either direction, so `crates/x.rs` meets `/repo/crates/x.rs`): its
    /// added and removed lines across every edit, the first changed line of
    /// the latest edit, and when that edit landed. `None` when the Thread
    /// never changed the file.
    pub fn file_stat(&self, path: &str) -> Option<FileStat> {
        file_stat_in(self.blocks(), &self.settled_at, path)
    }

    /// When each edit settled, where a live fold saw it, by call: what a
    /// render window's `file_stat_in` reads.
    pub fn settled_at(&self) -> &std::collections::BTreeMap<String, std::time::SystemTime> {
        &self.settled_at
    }

    /// The Thread's plan, once it has made one.
    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    /// #11: whether this Thread still offers adopting a CLI session — no
    /// conversation yet (nothing here beyond Ferrite's own notices and
    /// bookkeeping) and at rest. One predicate for every surface that
    /// opens the door — the placeholder hint, the `/` menu's local entry,
    /// and the pick that closes the blank Thread — so no two can disagree.
    pub fn offers_import(&self) -> bool {
        self.status() == Status::Idle
            && self.blocks().iter().all(|block| {
                matches!(
                    block.body,
                    Body::Notice(_) | Body::Meta(_) | Body::TurnEnd(_)
                )
            })
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks[self.hidden..]
    }

    pub fn apply(&mut self, input: Input) -> Update {
        let prompted = prompts(&input, self.spared.as_ref());
        let update = self.apply_inner(input);
        self.prompted = prompted.unwrap_or(self.prompted);
        if self.status != Status::Blocked {
            self.covered = None;
        }
        // Activity can resume without a prompt in this window (replay or a
        // revived Session). The previous turn's result must not follow it.
        if self.stood().runs() {
            self.turn_outcome = None;
        }
        // The turn's clock starts with the prompt — or, for a Thread revived
        // mid-turn with no prompt of this turn in its window, with the
        // first thing that streams.
        match self.status {
            Status::Streaming if self.turn_started.is_none() => {
                self.turn_started = Some(crate::clock::instant());
            }
            Status::Idle => self.turn_started = None,
            _ => {}
        }
        self.finish(update)
    }

    /// `update` of the rows that show. What it did to held ones is `landed`.
    fn finish(&mut self, mut update: Update) -> Update {
        if self.hidden > 0 {
            let held = update.dirty.extract_if(.., |id| self.hides(*id));
            let held: Vec<_> = held.collect();
            update.held = held.iter().max().copied();
            self.landed.extend(held);
        }
        self.advance_revision();
        update
    }

    /// Apply what settled another name of this Subject, which left `spared`.
    pub(crate) fn apply_sparing(&mut self, input: Input, spared: &Spared) -> Update {
        self.spared = Some(spared.clone());
        let update = self.apply(input);
        self.spared = None;
        update
    }

    fn apply_inner(&mut self, input: Input) -> Update {
        // No Decision waits on in what these end.
        if matches!(
            &input,
            Input::Rewind { .. }
                | Input::Retired
                | Input::Revived
                | Input::Event(SessionEvent::Closed { .. })
        ) {
            self.status = self.covered.take().unwrap_or(self.status);
        }
        let started = match &input {
            Input::Event(SessionEvent::ToolStarted { id, .. }) => Some(id.clone()),
            _ => None,
        };
        let mut update = self.fold(input);
        if let Some(call) = started {
            self.settle_orphan(&call, &mut update);
        }
        // What the fold cut (a rewind) stays evicted beside what the limit
        // trims.
        update.evicted.extend(self.evict());
        update
    }

    /// Whether a prompt is out here with its turn not yet ended.
    pub(crate) fn prompted(&self) -> bool {
        self.prompted
    }

    /// The turn that runs has its prompt (`ActivityInput::Prompted`).
    pub(crate) fn mark_prompted(&mut self) {
        self.prompted = true;
    }

    /// Hear `input` of a Subject whose rows are not kept.
    pub(crate) fn hear_unshown(&mut self, input: &Input) {
        self.prompted = prompts(input, self.spared.as_ref()).unwrap_or(self.prompted);
    }

    /// Turn to the turn that what is over tells of, and back: its prompts and
    /// ends are not those of the turn that runs.
    pub(crate) fn swap_past(&mut self) {
        std::mem::swap(&mut self.prompted, &mut self.past_prompted);
    }

    /// Whether `input`, just applied, is a prompt that joined a turn.
    pub(crate) fn steered(&self, input: &Input) -> bool {
        matches!(input, Input::Prompt(_) | Input::Wake(_))
            && self.blocks.last().is_some_and(|block| block.steer)
    }

    /// The prompt just applied joined a turn whose own prompt is gone.
    pub(crate) fn mark_steer(&mut self) {
        if let Some(block) = self.blocks.last_mut() {
            block.steer = true;
        }
    }

    /// Drop every Block up to `through`, oldest first: the history its
    /// owner trimmed by its own limit. Ids, Markdown runs and the
    /// presentation of what remains are untouched, exactly as for the
    /// oldest Blocks falling away; prose still streaming into a dropped
    /// Block begins a new one, as a replay of what remains would.
    pub(crate) fn evict_through(&mut self, through: BlockId) -> Update {
        let end = self.blocks.partition_point(|block| block.id <= through);
        if end == 0 {
            return Update::default();
        }
        let evicted = self.drop_blocks(0..end);
        self.earlier_dropped = true;
        if self.section.block().is_some_and(|open| open <= through) {
            self.section.clear();
        }
        if self.latest_reasoning_part.is_some_and(|id| id <= through) {
            self.latest_reasoning_part = None;
        }
        if self.blocks.is_empty() {
            self.thinking_open = false;
        }
        self.forget_evicted();
        self.advance_revision();
        Update {
            evicted,
            ..Update::default()
        }
    }

    /// Drop the prompt `prompt` names and every Block after it: a rewind.
    /// The first prompt under that id: an older log can hold one prompt
    /// twice under it (its echo, a779f0e3), and the cut takes both. A
    /// prompt no longer here fell away with the oldest Blocks, so all
    /// that remains came after it and goes too. What the dropped turns
    /// left behind — their diff, their outcome, an open section or
    /// thought — goes with them; the next prompt starts clean.
    pub fn truncate_from(&mut self, prompt: &str) -> Update {
        let start = self
            .blocks
            .iter()
            .position(|block| block.prompt_id.as_deref() == Some(prompt))
            .unwrap_or(0);
        if start == self.blocks.len() {
            return Update::default();
        }
        let evicted = self.drop_blocks(start..self.blocks.len());
        self.rewound();
        // What replaced the last visual left went with the rest.
        let last = self.blocks.iter_mut().rev().find_map(|block| match &mut block.body {
            Body::Visual(visual) => Some((block.id, visual)),
            _ => None,
        });
        let back = last.filter(|(_, visual)| visual.replaced).map(|(block, visual)| {
            visual.replaced = false;
            block
        });
        Update {
            dirty: back.into_iter().collect(),
            evicted,
            ..Update::default()
        }
    }

    /// Forget what the turns a rewind dropped left behind.
    fn rewound(&mut self) {
        self.section.clear();
        self.thinking_open = false;
        self.thought = None;
        self.latest_reasoning_part = None;
        self.orphan_results.clear();
        self.pending_next_steps = None;
        self.turn_diff = None;
        self.turn_outcome = None;
        self.prompted = false;
        self.forget_evicted();
        self.advance_revision();
    }

    /// Take Blocks out, answering those that showed.
    fn drop_blocks(&mut self, range: Range<usize>) -> Vec<BlockId> {
        let hidden = range.len().min(self.hidden.saturating_sub(range.start));
        self.hidden -= hidden;
        for held in &self.blocks[range.start..range.start + hidden] {
            self.landed.remove(&held.id);
        }
        self.blocks
            .drain(range)
            .skip(hidden)
            .map(|block| block.id)
            .collect()
    }

    /// The calls still being written.
    pub(crate) fn drafts(&self) -> &std::collections::BTreeSet<String> {
        &self.drafts
    }

    /// What the last line that wrote a row wrote.
    fn last_said(&self) -> Option<&Body> {
        let written = |body: &&Body| !body.call().is_some_and(|call| self.drafts.contains(call));
        self.blocks.iter().rev().map(|block| &block.body).find(written)
    }

    /// The calls of `settled` are no longer being written: take out their
    /// rows, answering those that showed.
    pub(crate) fn undraw(&mut self, settled: &[String]) -> Vec<BlockId> {
        self.drafts.retain(|call| !settled.contains(call));
        let of = |block: &Block| block.body.call().is_some_and(|call| settled.contains(call));
        let mut shown = Vec::new();
        while let Some(at) = self.blocks.iter().rposition(of) {
            shown.extend(self.drop_blocks(at..at + 1));
        }
        shown
    }

    /// The rows held unseen.
    pub(crate) fn unseen(&self) -> &[Block] {
        &self.blocks[..self.hidden]
    }

    /// Whether `id` is one of them.
    fn hides(&self, id: BlockId) -> bool {
        self.unseen().last().is_some_and(|last| id <= last.id)
    }

    /// The line at `line` is heard now, and begins what is drawn next.
    pub(crate) fn begin(&mut self, line: u64) {
        self.line = line;
    }

    /// Everything folded so far belongs to an older page: hold it unseen.
    pub(crate) fn hide(&mut self) {
        self.hidden = self.blocks.len();
        // Nothing shown goes on from words unseen.
        if let Some(last) = self.blocks.last_mut() {
            last.markdown_run = None;
        }
    }

    /// The Block a reasoning summary part streams into, while it lives.
    pub(crate) fn reasoning_part(&self, item_id: &str, summary_index: u64) -> Option<BlockId> {
        self.reasoning_parts
            .get(&(item_id.to_owned(), summary_index))
            .copied()
    }

    /// Release what only evicted Blocks needed. One pass over the Blocks
    /// left, however many calls are remembered.
    fn forget_evicted(&mut self) {
        let blocks = &self.blocks;
        self.reasoning_parts
            .retain(|_, id| blocks.binary_search_by_key(id, |block| block.id).is_ok());
        let mut calls = std::collections::HashSet::new();
        let mut running = std::collections::HashSet::new();
        for block in &self.blocks {
            if let Body::Tool(tool) = &block.body {
                calls.insert(tool.call.as_str());
                if tool.state == ToolState::Running {
                    running.insert(tool.call.as_str());
                }
            }
        }
        self.output_tails
            .retain(|id, _| running.contains(id.as_str()));
        self.test_counts
            .retain(|id, _| running.contains(id.as_str()));
        self.settled_at.retain(|id, _| calls.contains(id.as_str()));
    }

    /// Exhaustive by construction: a new SessionEvent variant fails to compile
    /// here until someone decides what a Pane shows for it. That is the point
    /// of a superset event model — a wildcard would silently render nothing.
    fn fold(&mut self, input: Input) -> Update {
        match input {
            Input::Wake(wake) => {
                let note = wake.note();
                let update = self.fold(Input::Prompt(wake.text));
                if let Some(block) = self.blocks.last_mut() {
                    block.wake = Some(note);
                }
                update
            }
            Input::CompletionObservation {
                elapsed_ms,
                completed_at,
                input_tokens,
                output_tokens,
                account: _,
            } => {
                // An interrupted or failed turn already left its row; the
                // observation times it. A completed turn ends without a row,
                // so the observation is its stamp.
                if let Some(block) = self.blocks.last_mut() {
                    if let Body::TurnEnd(end) = &mut block.body {
                        if !end.completed() && end.elapsed_ms.is_none() {
                            end.elapsed_ms = Some(elapsed_ms);
                            end.completed_at = Some(completed_at);
                            end.input_tokens = input_tokens;
                            end.output_tokens = output_tokens;
                            return Update {
                                dirty: vec![block.id],
                                ..Update::default()
                            };
                        }
                    }
                }
                let id = self.push(Body::TurnEnd(TurnEnd {
                    outcome: TurnOutcome::Completed,
                    elapsed_ms: Some(elapsed_ms),
                    completed_at: Some(completed_at),
                    input_tokens,
                    output_tokens,
                }));
                Update {
                    dirty: vec![id],
                    ..Update::default()
                }
            }
            Input::PromptObservation { sent_at, prompt_id } => {
                // The prompt it was recorded right after: the latest one.
                let Some(block) = self
                    .blocks
                    .iter_mut()
                    .rev()
                    .find(|block| matches!(block.body, Body::Prompt(_)))
                else {
                    return Update::default();
                };
                if block.sent_at.as_deref() == Some(sent_at.as_str())
                    && block.prompt_id == prompt_id
                {
                    return Update::default();
                }
                block.sent_at = Some(sent_at);
                block.prompt_id = prompt_id;
                Update {
                    dirty: vec![block.id],
                    ..Update::default()
                }
            }
            Input::ClockObservation { at } => {
                self.clock = Some(at);
                Update::default()
            }
            Input::Rewind { prompt, .. } => {
                // A turn is stopped before it is rewound. What came late from
                // one the rewind drops leaves nothing running.
                if matches!(self.status, Status::Streaming | Status::Blocked) {
                    self.status = Status::Idle;
                }
                self.progress.end_turn();
                self.truncate_from(&prompt)
            }
            Input::Event(SessionEvent::ReasoningSummaryPart {
                item_id,
                summary_index,
                text,
                snapshot,
            }) => {
                if text.is_empty() && !snapshot {
                    return Update::default();
                }
                let key = (item_id, summary_index);
                let existing = self.reasoning_parts.get(&key).copied();
                let (id, changed) = if let Some(id) = existing {
                    let block = self
                        .blocks
                        .iter_mut()
                        .rev()
                        .find(|block| block.id == id)
                        .expect("pruned with blocks");
                    let Body::Thinking(thought) = &mut block.body else {
                        unreachable!()
                    };
                    if snapshot {
                        let changed = *thought != text;
                        *thought = text;
                        (id, changed)
                    } else {
                        thought.push_str(&text);
                        (id, true)
                    }
                } else {
                    if text.is_empty() {
                        return Update::default();
                    }
                    let id = self.push(Body::Thinking(text));
                    self.latest_reasoning_part = Some(id);
                    self.reasoning_parts.insert(key, id);
                    (id, true)
                };
                if changed
                    && self.latest_reasoning_part == Some(id)
                    && !(snapshot && (self.turn_outcome.is_some() || self.status == Status::Closed))
                {
                    if let Some(Block {
                        body: Body::Thinking(thought),
                        ..
                    }) = self.blocks.iter().rev().find(|block| block.id == id)
                    {
                        self.progress.summary(thought);
                    }
                    self.progress.phase(Phase::Thinking);
                    self.status = Status::Streaming;
                }
                Update {
                    dirty: if changed { vec![id] } else { vec![] },
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::Progress { event }) => {
                if let ProgressEvent::Tool { id, .. } = &event {
                    // One that ended, or was never here, runs no turn.
                    let runs = self.tool(id).is_some_and(|tool| tool.state == ToolState::Running);
                    if !runs || self.turn_outcome.is_some() || self.status == Status::Closed {
                        return Update::default();
                    }
                }
                if matches!(
                    &event,
                    ProgressEvent::Phase { .. } | ProgressEvent::Tool { .. }
                ) {
                    let stands = self.stands();
                    if !matches!(stands, Status::Blocked | Status::Closed) {
                        *stands = Status::Streaming;
                    }
                }
                if let ProgressEvent::Compacted(report) = &event {
                    return Update {
                        dirty: vec![self.compacted(report.clone())],
                        ..Update::default()
                    };
                }
                let changed = match &event {
                    ProgressEvent::Phase { phase, detail } => {
                        self.progress.phase != Some(*phase)
                            || self.progress.detail != crate::progress::one_line(detail, 512)
                    }
                    _ => false,
                };
                self.progress.apply(&event);
                // Keep exceptional waits in history, but periodic ticks never
                // append rows or interrupt the Markdown currently streaming.
                let mut dirty = vec![];
                if changed {
                    // The provider moved on from compacting: its row settles.
                    if !matches!(event, ProgressEvent::Phase { phase: Phase::Compacting, .. }) {
                        dirty.extend(self.settle_compaction());
                    }
                    if let ProgressEvent::Phase {
                        phase: Phase::Compacting,
                        ..
                    } = event
                    {
                        if !self.compacting() {
                            dirty.push(self.push(Body::Compaction(Compaction {
                                running: true,
                                report: Compacted::default(),
                            })));
                        }
                    } else if let ProgressEvent::Phase {
                        phase: phase @ (Phase::Retrying | Phase::Waiting),
                        detail,
                    } = event
                    {
                        let detail = crate::progress::one_line(&detail, 512);
                        if crate::progress::decision_wait(phase, &detail) {
                            return Update {
                                dirty,
                                ..Update::default()
                            };
                        }
                        let text = if detail.is_empty() {
                            phase.label().to_string()
                        } else {
                            format!("{} — {detail}", phase.label())
                        };
                        dirty.push(self.push(Body::Notice(text)));
                    }
                }
                Update {
                    dirty,
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::ContentBoundary) => {
                if let Some(block) = self.section.block() {
                    self.ask_to_highlight(block);
                }
                self.section.clear();
                self.summary_index = None;
                self.thinking_open = false;
                Update::default()
            }
            Input::Event(SessionEvent::ToolOutputDelta { id, text }) => {
                let Some(block) = self.blocks.iter_mut().rev().find(|block| matches!(&block.body, Body::Tool(tool) if tool.call == id && tool.state == ToolState::Running)) else { return Update::default(); };
                let Body::Tool(tool) = &mut block.body else {
                    unreachable!()
                };
                let output = tool.output.get_or_insert_with(|| ToolOutput {
                    text: String::new(),
                    omitted_bytes: 0,
                });
                let mut end = if output.omitted_bytes > 0 {
                    0
                } else {
                    text.len()
                        .min(TOOL_OUTPUT_BYTES.saturating_sub(output.text.len()))
                };
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                output.text.push_str(&text[..end]);
                output.omitted_bytes = output.omitted_bytes.saturating_add(text.len() - end);
                // A test run counts its results as they stream: the row's
                // `running 357 tests` bar and `212/357`.
                if crate::docview::is_test_run(tool) {
                    let counter = self.test_counts.entry(id.clone()).or_default();
                    counter.push(&text);
                    tool.progress = counter.progress();
                }
                // The latest complete/partial output line is visible while the
                // bounded full output stays available through disclosure.
                tool.result_line = self.output_tails.entry(id).or_default().push(&text);
                Update {
                    dirty: vec![block.id],
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::FileChanges { id, edits }) => {
                let Some(block) = self
                    .blocks
                    .iter_mut()
                    .find(|block| matches!(&block.body, Body::Tool(tool) if tool.call == id))
                else {
                    return Update::default();
                };
                let Body::Tool(tool) = &mut block.body else {
                    unreachable!()
                };
                tool.diffs = edits
                    .into_iter()
                    .map(|edit| Diff::new(edit.path, edit.hunks))
                    .collect();
                Update {
                    dirty: vec![block.id],
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::TurnDiff { turn_id, diff }) => {
                self.turn_diff = retained_output(&diff).map(|output| TurnDiff {
                    turn_id,
                    diff: output.text,
                    omitted_bytes: output.omitted_bytes,
                });
                Update::default()
            }
            // Activity owns attribution and feeds each subject's execution
            // into its own Transcript. Legacy callers cannot fold children
            // into Main by accidentally replaying an attributed observation.
            Input::Event(SessionEvent::Activity(_)) => Update::default(),
            Input::Event(SessionEvent::TextDelta { text }) => {
                self.live.chars += text.chars().count() as u64;
                self.progress.phase(Phase::Answering);
                self.status = Status::Streaming;
                Update {
                    dirty: self.grow(&text),
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::ThinkingDelta { text }) => {
                self.live.thinking_chars += text.chars().count() as u64;
                self.progress.phase(Phase::Thinking);
                self.status = Status::Streaming;
                self.summary_index = None;
                // Claude sends an empty thinking delta for every redacted
                // thinking block — a signature with no words. It is a sign
                // the model is working, not a paragraph: no Block, or the
                // transcript fills with blank gaps between tool rows.
                if text.is_empty() {
                    return Update::default();
                }
                Update {
                    dirty: vec![self.grow_thinking(&text)],
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::ReasoningSummaryDelta {
                text,
                summary_index,
            }) => {
                self.status = Status::Streaming;
                self.progress.phase(Phase::Thinking);
                // The provider decides where its reasoning breaks; a new index
                // is a new paragraph, not a continuation of the last one.
                if self.summary_index != Some(summary_index) {
                    self.summary_index = Some(summary_index);
                    return Update {
                        dirty: vec![{
                            self.thinking_open = false;
                            self.grow_thinking(&text)
                        }],
                        ..Update::default()
                    };
                }
                Update {
                    dirty: vec![self.grow_thinking(&text)],
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::TokenUsage {
                total_tokens,
                context_window,
                input_tokens,
                output_tokens,
                ..
            }) => {
                self.report_usage(total_tokens, context_window);
                // A report that grew continues the last message (a running
                // total); one that shrank is a new message's own count.
                if output_tokens >= self.last_report {
                    self.turn_output_tokens += output_tokens - self.last_report;
                } else {
                    self.turn_output_tokens += output_tokens;
                }
                self.last_report = output_tokens;
                self.live.report(self.turn_output_tokens);
                // Input the same way: Claude's per-turn usage and Codex's
                // cumulative counters both land as the turn's own total.
                if input_tokens >= self.last_input_report {
                    self.turn_input_tokens += input_tokens - self.last_input_report;
                } else {
                    self.turn_input_tokens += input_tokens;
                }
                self.last_input_report = input_tokens;
                Update::default()
            }
            Input::Event(SessionEvent::ContextUsage {
                total_tokens,
                context_window,
            }) => {
                self.report_usage(total_tokens, context_window);
                Update::default()
            }
            Input::Event(SessionEvent::UsageDetails { details }) => {
                // A turn's own report (Claude's `result`) is the turn's
                // count, whatever the running reports summed to.
                if details.scope == crate::UsageScope::Turn {
                    self.turn_input_tokens = details.input_tokens;
                    if details.output_tokens > 0 {
                        self.turn_output_tokens = details.output_tokens;
                        self.live.report(details.output_tokens);
                    }
                }
                self.usage_details = Some(details);
                Update::default()
            }
            Input::Event(SessionEvent::RateLimits(limits)) => {
                self.session.rate_limits = limits;
                Update::default()
            }
            Input::Event(SessionEvent::AccountLabel(label)) => {
                if label.plan.is_some() {
                    self.session.plan = label.plan;
                }
                Update::default()
            }
            Input::Event(SessionEvent::HookRan { id, name, outcome }) => {
                self.session.hooks.insert(id, (name, outcome));
                Update::default()
            }
            Input::Event(SessionEvent::ControlRefused { control, message }) => match control {
                crate::SessionControl::StopTask { id } => {
                    let refusals = self.session.stop_refusals.entry(id).or_default();
                    *refusals = (refusals.0 + 1, message);
                    Update::default()
                }
                crate::SessionControl::SetPermissionMode { .. } => {
                    if matches!(self.blocks.last(), Some(Block { body: Body::Notice(last), .. }) if *last == message)
                    {
                        Update::default()
                    } else {
                        Update {
                            dirty: vec![self.push(Body::Notice(message))],
                            ..Update::default()
                        }
                    }
                }
                _ => Update::default(),
            },
            Input::Event(SessionEvent::Handshake { version, tools }) => {
                self.session.cli_version = Some(version);
                self.session.cli_tools = tools;
                Update::default()
            }
            Input::Event(SessionEvent::ThinkingTokens { estimated }) => {
                self.live.think(estimated);
                Update::default()
            }
            Input::Event(SessionEvent::ContextDetails { details }) => {
                self.context_details = Some(details);
                Update::default()
            }
            Input::Answered { allowed, tool_name } => {
                self.status = Status::Streaming;
                // A denied call never ran: the call the request held is the
                // newest one of its name still going.
                let denied = (!allowed)
                    .then(|| {
                        self.blocks.iter_mut().rev().find_map(|block| match &mut block.body {
                            Body::Tool(tool)
                                if tool.name == tool_name && tool.state == ToolState::Running =>
                            {
                                tool.state = ToolState::Stopped;
                                Some(block.id)
                            }
                            _ => None,
                        })
                    })
                    .flatten();
                let mut dirty = vec![self.push(Body::Meta(answered(allowed, &tool_name)))];
                dirty.extend(denied);
                Update {
                    dirty,
                    ..Update::default()
                }
            }
            Input::Retired => {
                if !self.spared.as_ref().is_some_and(|spared| spared.stood.runs()) {
                    if matches!(self.status, Status::Streaming | Status::Blocked) {
                        self.status = Status::Idle;
                    }
                    // A closed Session stays closed, and its turn is over too.
                    self.turn_started = None;
                    self.progress.disconnected();
                }
                Update {
                    dirty: self.retire_tools(Retire::All),
                    ..Update::default()
                }
            }
            Input::Joined { stood, join } => {
                if let Some(stood) = stood {
                    self.status = stood.status;
                }
                Update {
                    dirty: self.end_cut(join),
                    ..Update::default()
                }
            }
            Input::Revived => {
                self.session.mcp_servers.clear();
                self.session.mcp_authorizations.clear();
                self.session.stop_refusals.clear();
                self.progress.disconnected();
                self.turn_started = None;
                let mut dirty = self.retire_tools(Retire::All);
                // The log ended inside a turn (a crash, a kill, a restart):
                // that turn will never end, so it reads as interrupted
                // rather than idle with no outcome. Nothing is logged.
                if matches!(self.status, Status::Streaming | Status::Blocked) {
                    self.status = Status::Idle;
                    self.progress.end_turn();
                    self.latest_reasoning_part = None;
                    self.turn_outcome = Some(TurnOutcome::Interrupted);
                    dirty.extend(self.place_next_steps());
                    dirty.push(self.push(Body::TurnEnd(TurnEnd {
                        outcome: TurnOutcome::Interrupted,
                        elapsed_ms: None,
                        completed_at: None,
                        input_tokens: None,
                        output_tokens: None,
                    })));
                }
                Update {
                    dirty,
                    ..Update::default()
                }
            }
            // The same notice again, nothing between, says nothing new: a
            // start that fails the same way on every send shows it once.
            Input::Notice(line)
                if matches!(self.last_said(), Some(Body::Notice(last)) if *last == line) =>
            {
                Update::default()
            }
            // Effort stepped a rung at a time says only where it came to.
            Input::Notice(line)
                if crate::models::is_effort_notice(&line)
                    && matches!(self.blocks.last(), Some(Block { body: Body::Notice(last), .. }) if crate::models::is_effort_notice(last)) =>
            {
                let clock = self.clock.clone();
                let last = self.blocks.last_mut().expect("matched above");
                last.body = Body::Notice(line);
                last.at = clock;
                Update {
                    dirty: vec![last.id],
                    ..Update::default()
                }
            }
            Input::Notice(line) => Update {
                dirty: vec![self.push(Body::Notice(line))],
                ..Update::default()
            },
            // Folded into the running turn (a steer, HD5/QS4): the turn goes
            // on, its clock, count, plan and diff still its own. A turn that
            // ran before any prompt (a subagent, working before its brief
            // lands) takes the first as its own prompt, not a steer.
            Input::Prompt(line) if self.stood().runs() => {
                let steer = self.prompted;
                let id = self.push(Body::Prompt(line));
                if let Some(block) = self.blocks.last_mut() {
                    block.steer = steer;
                }
                Update {
                    dirty: vec![id],
                    ..Update::default()
                }
            }
            Input::Prompt(line) => {
                self.turn_diff = None;
                self.turn_outcome = None;
                self.pending_next_steps = None;
                // A new turn (not a steer folded into the running one):
                // the last turn's live state ends.
                self.progress.end_turn();
                self.latest_reasoning_part = None;
                self.progress.phase(Phase::Working);
                // A Closed session stays closed: nothing streams in it.
                if self.stood().status == Status::Idle {
                    *self.stands() = Status::Streaming;
                    self.turn_started = Some(crate::clock::instant());
                    self.turn_output_tokens = 0;
                    self.last_report = 0;
                    self.live = LiveOutput::default();
                    // The last input report carries over: Codex's counter
                    // is cumulative, so the turn's input is what it grows
                    // by from here.
                    self.turn_input_tokens = 0;
                }
                Update {
                    dirty: vec![self.push(Body::Prompt(line))],
                    ..Update::default()
                }
            }
            // Its answer is ours (`next_steps::ANSWER`): the box already says it.
            Input::Event(SessionEvent::ToolCompleted { id, .. }) if self.is_next_steps_call(&id) => {
                self.progress.finish_tool(&id);
                Update::default()
            }
            Input::Event(SessionEvent::ToolCompleted {
                id,
                output,
                is_error,
                ..
            }) if self.visual_index(&id).is_some() => {
                self.progress.finish_tool(&id);
                Update {
                    dirty: self.settle_visual(&id, &output, is_error),
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::ToolCompleted {
                id,
                output,
                is_error,
                result,
            }) => {
                self.progress.finish_tool(&id);
                if self.tool(&id).is_none() {
                    if self.orphan_results.len() == ORPHAN_RESULTS {
                        self.orphan_results.remove(0);
                    }
                    let result = SessionEvent::ToolCompleted {
                        id: id.clone(),
                        output,
                        is_error,
                        result,
                    };
                    self.orphan_results.push((id, result));
                    return Update::default();
                }
                if let ToolResult::Background { task } = result {
                    // Only the launch: the row runs on, now in the background.
                    let block = self.blocks.iter_mut().find(|block| {
                        matches!(&block.body, Body::Tool(tool) if tool.call == id && tool.state == ToolState::Running)
                    });
                    let Some(Block {
                        id: block,
                        body: Body::Tool(tool),
                        ..
                    }) = block
                    else {
                        return Update::default();
                    };
                    tool.background.get_or_insert(Background { task });
                    return Update {
                        dirty: vec![*block],
                        ..Update::default()
                    };
                }
                // It ran on after all, and settles as any running call does.
                if self.cut_off.remove(&id) {
                    self.resume(&id);
                }
                // A stop of the work reaches its call just before the handback.
                let handback = self.tool(&id).is_some_and(|tool| {
                    tool.background.is_some()
                        && matches!(tool.state, ToolState::Running | ToolState::Stopped)
                });
                let elapsed_ms = result.duration_ms();
                // A call the operator stopped stays stopped, whatever the
                // provider says of it after (its refusal is no failure).
                let stopped = self
                    .tool(&id)
                    .is_some_and(|tool| tool.state == ToolState::Stopped);
                let state = if stopped {
                    ToolState::Stopped
                } else if is_error {
                    ToolState::Failed(trim(&output, ERROR_CHARS))
                } else {
                    ToolState::Ok
                };
                let shows_image = !is_error && result == ToolResult::Image;
                self.output_tails.remove(&id);
                self.test_counts.remove(&id);
                let name = self.tool(&id).map(|tool| tool.name.clone());
                // A failure already carries its message in the state; a
                // success keeps its summary (`412 lines`, `6 matches in 2
                // files`) or its first output line for the `└` row.
                let row_line = |payload: Option<&serde_json::Value>| {
                    (!is_error)
                        .then(|| {
                            name.as_deref()
                                .and_then(|name| result_summary(name, payload, &output))
                                .or_else(|| result_line(&output))
                        })
                        .flatten()
                };
                // A payload Ferrite does not model is kept only as its bounded
                // preview, made once here (ADR 0032); a record's `Preview`
                // brings the preview and row line it settled with.
                let (diffs, structured_preview, result_line) = match result {
                    ToolResult::Preview {
                        preview,
                        result_line,
                        ..
                    } => (Vec::new(), preview, result_line),
                    ToolResult::FileEdit { path, hunks } => {
                        (vec![Diff::new(path, hunks)], None, row_line(None))
                    }
                    ToolResult::FileEdits { edits } => (
                        edits
                            .into_iter()
                            .map(|edit| Diff::new(edit.path, edit.hunks))
                            .collect(),
                        None,
                        row_line(None),
                    ),
                    ToolResult::Structured { value, .. } => (
                        Vec::new(),
                        serde_json::to_string_pretty(&value)
                            .ok()
                            .and_then(|text| retained_output(&text)),
                        row_line(Some(&value)),
                    ),
                    ToolResult::Image => (Vec::new(), None, None),
                    _ => (Vec::new(), None, row_line(None)),
                };
                // The picture is the result (its `[image]` stand-in is no
                // output to disclose), and a refusal has nothing to show;
                // work stopped in the background keeps what it printed.
                let output = if shows_image || (stopped && !handback) {
                    None
                } else {
                    retained_output(&output)
                };
                let mut dirty: Vec<BlockId> = self
                    .settle_tool(&id, state, diffs, structured_preview, result_line, output)
                    .into_iter()
                    .collect();
                if let Some(block) = shows_image.then(|| self.mark_image(&id)).flatten() {
                    if !dirty.contains(&block) {
                        dirty.push(block);
                    }
                }
                if handback
                    || self
                        .tool(&id)
                        .is_some_and(|tool| publishes(&tool.name, &tool.summary))
                {
                    self.published += 1;
                }
                if handback {
                    let line = self
                        .tool(&id)
                        .map(|tool| handback_line(tool, elapsed_ms))
                        .expect("a handback settles a row that exists");
                    dirty.push(self.push(Body::Notice(line)));
                }
                Update {
                    dirty,
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::ToolDraft { id, name, input }) => {
                let drawn = if drafts_edit(&name) {
                    self.draft_edit(id.clone(), name, &input)
                } else if crate::visual::is_tool(&name) {
                    self.draw_visual(&id, &input, crate::visual::Status::Drawing)
                } else {
                    return Update::default();
                };
                self.progress.phase(Phase::Working);
                if drawn.is_some() {
                    self.drafts.insert(id);
                }
                Update {
                    dirty: drawn.into_iter().collect(),
                    ..Update::default()
                }
            }
            // Agents call it before their last words as often as after:
            // held, it lands when the turn ends (`place_next_steps`). A later
            // call replaces it; a repeated start of the same call does not.
            // Like any call, it ends the prose before it.
            Input::Event(SessionEvent::ToolStarted { id, name, input })
                if crate::next_steps::is_tool(&name) =>
            {
                if !self.is_next_steps_call(&id) {
                    self.pending_next_steps = Some(crate::next_steps::NextSteps::from_input(id, &input));
                }
                self.fold(Input::Event(SessionEvent::ContentBoundary))
            }
            Input::Event(SessionEvent::ToolStarted { id, name, input })
                if crate::visual::is_tool(&name) =>
            {
                self.status = Status::Streaming;
                self.progress.phase(Phase::Working);
                Update {
                    dirty: self
                        .draw_visual(&id, &input, crate::visual::Status::Checking)
                        .into_iter()
                        .collect(),
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::ToolStarted { id, name, input }) => {
                // A completed-message snapshot can repeat an already streamed
                // tool. Its native id owns one row and one lifecycle.
                if let Some(block) = self
                    .blocks
                    .iter_mut()
                    .find(|block| matches!(&block.body, Body::Tool(tool) if tool.call == id))
                {
                    let Body::Tool(tool) = &mut block.body else {
                        unreachable!()
                    };
                    if tool.state != ToolState::Running {
                        return Update::default();
                    }
                    let summary = tool_summary(&name, &input);
                    let title = call_title(&input);
                    if tool.summary == summary && tool.title == title {
                        return Update::default();
                    }
                    tool.summary = summary;
                    tool.title = title;
                    return Update {
                        dirty: vec![block.id],
                        ..Update::default()
                    };
                }
                // The model wrote the call's input: it counts as output.
                self.live.chars += input.to_string().chars().count() as u64;
                self.status = Status::Streaming;
                self.progress.phase(Phase::Working);
                // Its row (and an approval it waits on) shows the diff the
                // edit would make, which Codex's patch item names up front.
                let diffs = if name == "fileChange" {
                    crate::file_change::file_change_diffs(&input)
                        .into_iter()
                        .map(|(path, hunks)| Diff::new(path, hunks))
                        .collect()
                } else if drafts_edit(&name) {
                    draft_diffs(&name, &input)
                } else {
                    Vec::new()
                };
                let refused = self.denied.remove(&id);
                let block = self.push(Body::Tool(ToolBlock {
                    call: id,
                    summary: tool_summary(&name, &input),
                    title: call_title(&input),
                    name,
                    state: if refused {
                        ToolState::Stopped
                    } else {
                        ToolState::Running
                    },
                    diffs,
                    structured_preview: None,
                    result_line: None,
                    output: None,
                    progress: None,
                    caption: None,
                    background: None,
                    image: false,
                    findings: tools::findings_of(&input),
                }));
                Update {
                    dirty: vec![block],
                    ..Update::default()
                }
            }
            Input::Highlighted { block, tokens } => Update {
                dirty: self.highlight(block, tokens).into_iter().collect(),
                ..Update::default()
            },
            Input::Event(SessionEvent::Init { session_id, model }) => {
                self.session_id = Some(session_id);
                self.model = Some(model);
                Update::default()
            }
            Input::Event(SessionEvent::ModelChanged { model }) => {
                self.model = Some(model);
                Update::default()
            }
            Input::Event(SessionEvent::ConversationReset { .. }) => Update::default(),
            Input::Event(SessionEvent::TurnEnded { outcome, cost_usd }) => {
                self.progress.end_turn();
                self.orphan_results.clear();
                self.latest_reasoning_part = None;
                self.status = Status::Idle;
                self.last_cost = cost_usd;
                self.turn_started = None;
                let mut dirty = self.retire_tools(if outcome == TurnOutcome::Interrupted {
                    Retire::Stopped
                } else {
                    Retire::Foreground
                });
                let completed = outcome == TurnOutcome::Completed;
                dirty.extend(self.place_next_steps());
                // The cost is kept (`last_cost`) but never rendered — no
                // dollar value appears anywhere (#22 operator amendment); a
                // completed turn ends without a row.
                if !completed {
                    dirty.push(self.push(Body::TurnEnd(TurnEnd {
                        outcome: outcome.clone(),
                        elapsed_ms: None,
                        completed_at: None,
                        input_tokens: None,
                        output_tokens: None,
                    })));
                }
                self.turn_outcome = Some(outcome);
                Update {
                    dirty,
                    boundary: Some(Boundary::TurnEnded),
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::RunState { state }) => {
                self.status = match state {
                    crate::RunState::Running => Status::Streaming,
                    crate::RunState::RequiresAction => Status::Blocked,
                    crate::RunState::Idle => Status::Idle,
                };
                self.covered = self.covered.map(|_| self.status);
                Update::default()
            }
            Input::Event(SessionEvent::DecisionRequested { decision }) => {
                if decision.blocks_execution() {
                    // The Decision itself says what waits — it is the
                    // transcript's last row while it pends (the app's tail
                    // row) — so no notice repeats `Bash needs approval`.
                    self.block();
                    return Update::default();
                }
                // What it tells the operator is a notice (`Activity::event`).
                Update::default()
            }
            // The Session's command menu, permission mode and model menu are
            // cockpit state for the Composer's chrome, not conversation: no
            // Block, nothing dirty.
            Input::Event(SessionEvent::Commands { .. }) => Update::default(),
            Input::Event(SessionEvent::PermissionMode { .. }) => Update::default(),
            Input::Event(
                SessionEvent::Models { .. }
                | SessionEvent::Queue(_)
                | SessionEvent::ScheduledWork { .. },
            ) => Update::default(),
            // A refusal by the permission mode is the operator's side of the
            // call, as a denied Decision is: stopped, never red.
            Input::Event(SessionEvent::ToolDenied { id }) => {
                let stopped = self.blocks.iter_mut().find_map(|block| match &mut block.body {
                    Body::Tool(tool) if tool.call == id && tool.state == ToolState::Running => {
                        tool.state = ToolState::Stopped;
                        Some(block.id)
                    }
                    _ => None,
                });
                if stopped.is_none() {
                    self.denied.insert(id);
                }
                Update {
                    dirty: stopped.into_iter().collect(),
                    ..Update::default()
                }
            }
            // The summary captions the calls it names, on the last of them
            // with a row; one naming no call here is not drawn.
            Input::Event(SessionEvent::ToolSummary { ids, summary }) => {
                let caption = Some(summary);
                let block = self
                    .blocks
                    .iter_mut()
                    .rev()
                    .find_map(|block| match &mut block.body {
                        Body::Tool(tool) if ids.contains(&tool.call) => Some((block.id, tool)),
                        _ => None,
                    });
                Update {
                    dirty: block
                        .filter(|(_, tool)| tool.caption != caption)
                        .map(|(id, tool)| {
                            tool.caption = caption;
                            id
                        })
                        .into_iter()
                        .collect(),
                    ..Update::default()
                }
            }
            Input::Event(SessionEvent::McpServers { servers }) => {
                self.session.mcp_servers = servers;
                Update::default()
            }
            Input::Event(SessionEvent::McpAuthorization { server, url }) => {
                if let Some(url) = url {
                    self.session.mcp_authorizations.insert(server, url);
                } else {
                    self.session.mcp_authorizations.remove(&server);
                }
                Update::default()
            }
            Input::Event(SessionEvent::Closed { reason }) => {
                self.orphan_results.clear();
                self.session.mcp_servers.clear();
                self.session.mcp_authorizations.clear();
                self.progress.disconnected();
                self.session.mcp_servers.clear();
                self.latest_reasoning_part = None;
                let mut dirty = self.retire_tools(Retire::All);
                // The stream ended inside a turn with no result: that turn
                // failed, and says so, before the Session says why it closed.
                if matches!(self.status, Status::Streaming | Status::Blocked) {
                    let outcome = TurnOutcome::Error(TurnEnd::UNFINISHED.into());
                    self.turn_outcome = Some(outcome.clone());
                    dirty.extend(self.place_next_steps());
                    dirty.push(self.push(Body::TurnEnd(TurnEnd {
                        outcome,
                        elapsed_ms: None,
                        completed_at: None,
                        input_tokens: None,
                        output_tokens: None,
                    })));
                }
                self.status = Status::Closed;
                dirty.push(self.push(Body::Notice(reason)));
                Update {
                    dirty,
                    boundary: Some(Boundary::Closed),
                    ..Update::default()
                }
            }
        }
    }

    /// Text streams into the Block it belongs to, not a Block per delta.
    fn grow(&mut self, text: &str) -> Vec<BlockId> {
        let (line, last_id) = (self.line, &mut self.last_id);
        let grown = self
            .section
            .grow(text, &mut self.blocks, || next_id(line, last_id));
        // A closed section is worth highlighting even if it closed unchanged.
        for id in grown.closed {
            self.ask_to_highlight(id);
        }
        grown.dirty
    }

    /// Calls with no result yet are over: their stream ended. A turn's end
    /// leaves background work running (`Retire::Foreground`); the Session's
    /// end does not.
    fn retire_tools(&mut self, retire: Retire) -> Vec<BlockId> {
        let mut kept: std::collections::HashSet<String> = match retire {
            Retire::Foreground | Retire::Stopped => self
                .background_calls()
                .filter(|tool| tool.in_background())
                .map(|tool| tool.call.clone())
                .collect(),
            Retire::All => Default::default(),
        };
        let ended = if matches!(retire, Retire::Stopped) {
            ToolState::Stopped
        } else {
            ToolState::Unavailable
        };
        if let Some(spared) = &self.spared {
            // Only a turn's end cuts calls short, and the first one does.
            if !matches!(retire, Retire::All) {
                for call in self.running() {
                    if let Some(join) = spared.calls.get(&call) {
                        self.cut.entry((*join, call)).or_insert(ended.clone());
                    }
                }
            }
            kept.extend(spared.calls.keys().cloned());
        }
        self.output_tails.retain(|call, _| kept.contains(call));
        self.test_counts.retain(|call, _| kept.contains(call));
        self.blocks
            .iter_mut()
            .filter_map(|block| match &mut block.body {
                Body::Tool(tool)
                    if tool.state == ToolState::Running && !kept.contains(&tool.call) =>
                {
                    tool.state = ended.clone();
                    Some(block.id)
                }
                Body::Visual(visual)
                    if matches!(
                        visual.status,
                        crate::visual::Status::Drawing | crate::visual::Status::Checking
                    ) && !kept.contains(&visual.id) =>
                {
                    visual.status = crate::visual::Status::Failed(VISUAL_UNFINISHED.into());
                    Some(block.id)
                }
                _ => None,
            })
            .collect()
    }

    /// A replay retires every call its log leaves open (`retire_tools`):
    /// `call` runs on where the log is written. None for one that has settled.
    pub(crate) fn resume_tool(&mut self, call: &str) -> Option<Update> {
        let (id, tool) = self.blocks.iter_mut().rev().find_map(|block| match &mut block.body {
            Body::Tool(tool) if tool.call == call => Some((block.id, tool)),
            _ => None,
        })?;
        if !matches!(tool.state, ToolState::Running | ToolState::Unavailable) {
            return None;
        }
        tool.state = ToolState::Running;
        Some(self.finish(Update {
            dirty: vec![id],
            ..Update::default()
        }))
    }

    /// The turn that runs began at `since`, before this Transcript heard of it.
    pub(crate) fn resume_turn(&mut self, since: std::time::Instant) {
        if self.turn_started.is_some() {
            self.turn_started = Some(since);
            self.advance_revision();
        }
    }

    /// Thinking streams like prose but never shares a Block with the answer.
    fn grow_thinking(&mut self, text: &str) -> BlockId {
        if let Some(Block {
            id,
            body: Body::Thinking(thought),
            ..
        }) = self.blocks.last_mut().filter(|_| self.thinking_open)
        {
            thought.push_str(text);
            let id = *id;
            let scan = match &mut self.thought {
                Some((owner, scan)) if *owner == id => scan,
                slot => &mut slot.insert((id, Default::default())).1,
            };
            self.progress.thought_heading(scan.read(thought));
            self.section.clear();
            return id;
        }
        let id = self.push(Body::Thinking(text.to_string()));
        let mut scan = crate::progress::HeadingScan::default();
        self.progress.thought_heading(scan.read(text));
        self.thought = Some((id, scan));
        self.thinking_open = true;
        id
    }

    /// An edit's row while its input streams (HD39): opened by its first
    /// draft, running, its words and its would-be change following the
    /// input; the settled call (`ToolStarted`) and its result finish it.
    fn draft_edit(&mut self, id: String, name: String, input: &serde_json::Value) -> Option<BlockId> {
        let summary = tool_summary(&name, input);
        let diffs = draft_diffs(&name, input);
        if let Some(block) = self
            .blocks
            .iter_mut()
            .find(|block| matches!(&block.body, Body::Tool(tool) if tool.call == id))
        {
            let Body::Tool(tool) = &mut block.body else {
                unreachable!()
            };
            if tool.state != ToolState::Running || (tool.summary == summary && tool.diffs == diffs)
            {
                return None;
            }
            tool.summary = summary;
            tool.diffs = diffs;
            return Some(block.id);
        }
        Some(self.push(Body::Tool(ToolBlock {
            call: id,
            summary,
            title: call_title(input),
            name,
            state: ToolState::Running,
            diffs,
            structured_preview: None,
            result_line: None,
            output: None,
            progress: None,
            caption: None,
            background: None,
            image: false,
            findings: Vec::new(),
        })))
    }

    /// Drop the oldest Blocks once the Pane holds more than it keeps.
    fn evict(&mut self) -> Vec<BlockId> {
        let over = self.blocks().len().saturating_sub(self.capacity);
        let evicted = self.drop_blocks(self.hidden..self.hidden + over);
        if !evicted.is_empty() {
            self.earlier_dropped = true;
            self.forget_evicted();
        }
        evicted
    }

    /// A code Block stops changing the moment its fence closes — that is when
    /// highlighting it is worth doing.
    fn ask_to_highlight(&self, id: BlockId) {
        let Some(block) = self.blocks.iter().find(|block| block.id == id) else {
            return;
        };
        let Body::Code {
            language, source, ..
        } = &block.body
        else {
            return;
        };
        self.highlighter.request(HighlightRequest {
            block: id,
            language: language.clone(),
            source: source.clone(),
        });
    }

    fn highlight(&mut self, id: BlockId, answer: Vec<Token>) -> Option<BlockId> {
        let block = self.blocks.iter_mut().find(|block| block.id == id)?;
        let Body::Code { tokens, .. } = &mut block.body else {
            return None;
        };
        *tokens = Some(answer);
        Some(id)
    }

    /// The result that came before call `call`'s row, now that it has one.
    fn settle_orphan(&mut self, call: &str, update: &mut Update) {
        let Some(at) = self.orphan_results.iter().position(|(id, _)| id == call) else {
            return;
        };
        let (_, result) = self.orphan_results.remove(at);
        for block in self.fold(Input::Event(result)).dirty {
            if !update.dirty.contains(&block) {
                update.dirty.push(block);
            }
        }
    }

    /// Call `call` ended only because the turn of another name of its
    /// Subject did.
    fn resume(&mut self, call: &str) {
        for block in &mut self.blocks {
            if let Body::Tool(tool) = &mut block.body {
                if tool.call == call {
                    tool.state = ToolState::Running;
                }
            }
        }
    }

    /// A result lands on the row that started the call — which is rarely the
    /// tail by the time it arrives.
    fn settle_tool(
        &mut self,
        call: &str,
        state: ToolState,
        diffs: Vec<Diff>,
        structured_preview: Option<ToolOutput>,
        result_line: Option<String>,
        output: Option<ToolOutput>,
    ) -> Option<BlockId> {
        let block = self
            .blocks
            .iter_mut()
            .find(|block| matches!(&block.body, Body::Tool(tool) if tool.call == call))?;
        let Body::Tool(tool) = &mut block.body else {
            return None;
        };
        if tool.state == state
            && tool.diffs == diffs
            && tool.structured_preview == structured_preview
            && tool.result_line == result_line
            && tool.output == output
        {
            return None;
        }
        let was_running = tool.state == ToolState::Running;
        tool.state = state;
        tool.diffs = diffs;
        tool.structured_preview = structured_preview;
        if result_line.is_some() || !was_running {
            tool.result_line = result_line;
        }
        if output.is_some() || !was_running {
            tool.output = output;
        }
        Some(block.id)
    }

    /// A settled call's row shows the picture it read.
    fn mark_image(&mut self, call: &str) -> Option<BlockId> {
        let block = self
            .blocks
            .iter_mut()
            .find(|block| matches!(&block.body, Body::Tool(tool) if tool.call == call))?;
        let Body::Tool(tool) = &mut block.body else {
            return None;
        };
        (!std::mem::replace(&mut tool.image, true)).then_some(block.id)
    }

    /// Whether a row of call `id` is here.
    pub(crate) fn draws(&self, id: &str) -> bool {
        self.tool(id).is_some() || self.visual_index(id).is_some()
    }

    /// The row of call `call`, newest first.
    pub fn tool(&self, call: &str) -> Option<&ToolBlock> {
        self.blocks
            .iter()
            .rev()
            .find_map(|block| match &block.body {
                Body::Tool(tool) if tool.call == call => Some(tool),
                _ => None,
            })
    }

    /// Whether call `id` is a `next_steps` call, held or placed.
    fn is_next_steps_call(&self, id: &str) -> bool {
        self.pending_next_steps.as_ref().is_some_and(|steps| steps.call == id)
            || self
                .blocks
                .iter()
                .rev()
                .any(|block| matches!(&block.body, Body::NextSteps(steps) if steps.call == id))
    }

    /// The running turn's held next steps, placed as it ends.
    fn place_next_steps(&mut self) -> Option<BlockId> {
        let steps = self.pending_next_steps.take()?;
        Some(self.push(Body::NextSteps(steps)))
    }

    fn visual_index(&self, id: &str) -> Option<usize> {
        self.blocks
            .iter()
            .rposition(|block| matches!(&block.body, Body::Visual(visual) if visual.id == id))
    }

    /// A `show_visual` call's input, as far as it has arrived (`Drawing`) or
    /// whole (`Checking`), into its Block — begun by the first of them. A
    /// visual that has already settled is not drawn back: a completed
    /// message repeating the call changes nothing.
    fn draw_visual(
        &mut self,
        id: &str,
        input: &serde_json::Value,
        status: crate::visual::Status,
    ) -> Option<BlockId> {
        let next = crate::visual::Visual::from_input(id, input, status);
        let Some(index) = self.visual_index(id) else {
            return Some(self.push(Body::Visual(next)));
        };
        let block = &mut self.blocks[index];
        let Body::Visual(visual) = &mut block.body else {
            return None;
        };
        let open = matches!(
            visual.status,
            crate::visual::Status::Drawing | crate::visual::Status::Checking
        );
        if !open || *visual == next {
            return None;
        }
        *visual = next;
        Some(block.id)
    }

    /// The call's result: shown, or why not. A shown visual that asked to
    /// replace the one before it folds that one away.
    fn settle_visual(&mut self, id: &str, output: &str, is_error: bool) -> Vec<BlockId> {
        let mut dirty = Vec::new();
        let Some(index) = self.visual_index(id) else {
            return dirty;
        };
        let Body::Visual(visual) = &mut self.blocks[index].body else {
            return dirty;
        };
        let status = if is_error {
            crate::visual::Status::Failed(trim(output, ERROR_CHARS))
        } else {
            crate::visual::Status::Shown
        };
        // Said again, it replaces no other.
        let shown = visual.status == crate::visual::Status::Shown;
        let replaces = !is_error && visual.replace && !shown;
        if visual.status != status {
            visual.status = status;
            dirty.push(self.blocks[index].id);
        }
        if replaces {
            let previous = self.blocks[..index]
                .iter_mut()
                .rev()
                .find_map(|block| match &mut block.body {
                    Body::Visual(visual) if !visual.replaced => Some((block.id, visual)),
                    _ => None,
                });
            if let Some((block, visual)) = previous {
                visual.replaced = true;
                dirty.push(block);
            }
        }
        dirty
    }

    /// Append a Block that no further text can join.
    /// Whether a compaction runs.
    fn compacting(&self) -> bool {
        self.blocks
            .iter()
            .any(|block| matches!(&block.body, Body::Compaction(c) if c.running))
    }

    /// The running compaction settles, the provider having moved on.
    fn settle_compaction(&mut self) -> Option<BlockId> {
        self.blocks.iter_mut().rev().find_map(|block| match &mut block.body {
            Body::Compaction(compaction) if compaction.running => {
                compaction.running = false;
                Some(block.id)
            }
            _ => None,
        })
    }

    /// A compaction's report lands on the last one of this turn while that
    /// runs, or has settled with nothing reported (Claude says it is done
    /// before it gives the counts); else on a row of its own.
    fn compacted(&mut self, report: Compacted) -> BlockId {
        let turn = self
            .blocks
            .iter()
            .rposition(|block| matches!(block.body, Body::Prompt(_)))
            .map_or(0, |at| at + 1);
        let last = self.blocks[turn..].iter_mut().rev().find_map(|block| match &mut block.body {
            Body::Compaction(compaction) => Some((block.id, compaction)),
            _ => None,
        });
        let open = |it: &Compaction| it.running || it.report == Compacted::default();
        if let Some((id, compaction)) = last.filter(|(_, last)| open(last)) {
            compaction.running = false;
            compaction.report = report;
            return id;
        }
        self.push(Body::Compaction(Compaction {
            running: false,
            report,
        }))
    }

    fn push(&mut self, body: Body) -> BlockId {
        if matches!(body, Body::TurnEnd(_)) {
            let settled = self.settle_compaction();
            let held = settled.filter(|id| self.hides(*id));
            self.landed.extend(held);
        }
        self.thinking_open = false;
        let id = self.mint();
        let at = (!matches!(body, Body::Prompt(_)))
            .then(|| self.clock.clone())
            .flatten();
        self.blocks.push(Block {
            id,
            body,
            markdown: None,
            markdown_run: None,
            sent_at: None,
            at,
            prompt_id: None,
            steer: false,
            wake: None,
        });
        self.section.clear();
        id
    }

    fn mint(&mut self) -> BlockId {
        next_id(self.line, &mut self.last_id)
    }

    fn advance_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
}

/// The name of the next row that `line` begins, after `last_id`'s.
fn next_id(line: u64, last_id: &mut BlockId) -> BlockId {
    let nth = if last_id.line == line { last_id.nth + 1 } else { 0 };
    *last_id = BlockId { line, nth };
    *last_id
}

/// How many early results wait for their rows; the oldest gives way.
const ORPHAN_RESULTS: usize = 16;

/// How much of a tool failure a row carries; the model got all of it.
const ERROR_CHARS: usize = 200;

/// Why a visual that never got its result failed: its turn ended (or its
/// Session closed) while it was still drawing or being checked.
pub const VISUAL_UNFINISHED: &str = "not shown: the turn ended before it finished";

/// How much of a tool's output its `⎿` continuation row carries: one line
/// the row cuts by width, never wrapping.
const RESULT_CHARS: usize = crate::progress::ROW_CHARS;

pub(crate) const TOOL_OUTPUT_BYTES: usize = 64 * 1024;

fn retained_output(output: &str) -> Option<ToolOutput> {
    if output.trim().is_empty() {
        return None;
    }
    let mut end = output.len().min(TOOL_OUTPUT_BYTES);
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    Some(ToolOutput {
        text: output[..end].to_string(),
        omitted_bytes: output.len() - end,
    })
}

/// Cut to `limit` characters, marking the cut.
fn trim(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).chain(['…']).collect()
}

/// The one line a settled tool row keeps of its output — the first
/// non-blank line, trimmed. Whitespace-only output keeps nothing.
fn result_line(output: &str) -> Option<String> {
    let line = output.lines().find(|line| !line.trim().is_empty())?;
    Some(trim(line.trim_end(), RESULT_CHARS))
}

/// Whether two spellings of a path name one file: equal, or one is the
/// other's tail at a path boundary (`crates/x.rs` and `/repo/crates/x.rs`).
fn same_file(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_start_matches("./"), b.trim_start_matches("./"));
    if a == b {
        return true;
    }
    let (long, short) = if a.len() > b.len() { (a, b) } else { (b, a) };
    !short.is_empty()
        && long.ends_with(short)
        && long.as_bytes()[long.len() - short.len() - 1] == b'/'
}

/// A diff's first changed line, on the new side: the line a hover card
/// opens on.
/// Where an edit landed, as the hover card opens on it (R10): its first
/// hunk's new-side start — `Updated nav.rs at 211`, the prototype's `:211`.
fn first_changed_line(diff: &Diff) -> Option<u32> {
    let hunk = diff.hunks.first()?;
    Some(hunk.new_start.max(1))
}

/// A transcript as plain text, the way the operator would paste it
/// somewhere else and the API's `agent.read` hands it to an agent: prompts
/// quoted, prose flat, code fenced, tool rows as their one line plus the
/// result line indented under it. Thinking stays out — it is not the
/// conversation.
pub fn plain_text(blocks: &[Block]) -> String {
    let flat = |spans: &[Span]| -> String { spans.iter().map(|span| span.text.as_str()).collect() };
    let mut out = String::new();
    for block in blocks {
        let piece = match &block.body {
            Body::Prompt(text) => format!("> {text}"),
            Body::Paragraph { spans } => flat(spans),
            Body::Heading { spans, .. } => format!("## {}", flat(spans)),
            Body::Bullet { spans } => format!("• {}", flat(spans)),
            Body::Code {
                language, source, ..
            } => format!(
                "```{}\n{source}\n```",
                language.as_deref().unwrap_or_default()
            ),
            Body::Tool(tool) => {
                let mut line = format!("● {}", tool.name);
                if !tool.summary.is_empty() {
                    line.push_str(&format!(" ({})", tool.summary));
                }
                // The elbow is painted, never text: the result hangs at
                // its column, as a sweep across the row copies it.
                if let Some(result) = &tool.result_line {
                    line.push_str(&format!("\n    {result}"));
                }
                line
            }
            Body::Thinking(_) => continue,
            Body::Notice(text) | Body::Meta(text) => text.clone(),
            Body::TurnEnd(end) => end.text(),
            Body::Compaction(compaction) => compaction.text(),
            // The page is a picture; its words are its title and caption.
            Body::Visual(visual) => format!("● Visual ({})", visual.text().replace('\n', " · ")),
            Body::NextSteps(steps) => steps.text(),
        };
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&piece);
    }
    out
}

/// How a Thread's latest turn ended and the answer it ended on: what
/// the API's `agent.result` reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TurnResult {
    pub outcome: Option<TurnOutcome>,
    pub reply: Option<String>,
}

/// The answer the latest turn ended on, whole: the Markdown sections after
/// its last work, prompt or page (`final_answer`), joined as the Pane joins
/// a run; `None` when the turn ended on no answer.
pub fn final_reply(blocks: &[Block]) -> Option<String> {
    let mut reply = String::new();
    for markdown in blocks[final_answer(blocks)?]
        .iter()
        .filter_map(|block| block.markdown.as_ref())
    {
        if !reply.is_empty() && !reply.ends_with('\n') {
            reply.push_str("\n\n");
        }
        reply.push_str(markdown);
    }
    (!reply.is_empty()).then_some(reply)
}

/// The blocks of the answer the latest turn ended on (`answer_run`). What
/// trails it (the turn's footer, a notice, a compaction, and what an answer
/// reads across) is passed over; `None` when the turn ended on work.
pub fn final_answer(blocks: &[Block]) -> Option<Range<usize>> {
    let trails = |block: &Block| {
        answer_reads_across(block)
            || matches!(
                block.body,
                Body::TurnEnd(_) | Body::Meta(_) | Body::Notice(_) | Body::Compaction(_)
            )
    };
    let last = blocks.iter().rposition(|block| !trails(block))?;
    blocks[last]
        .markdown
        .is_some()
        .then(|| answer_run(blocks, last))
}

/// The answer whose last section is `blocks[last]`, as the blocks it spans:
/// back from it across its sections and what it reads across, up to the
/// first block that is neither (a call that draws a row, a prompt, a page,
/// a notice).
pub fn answer_run(blocks: &[Block], last: usize) -> Range<usize> {
    let start = blocks[..last]
        .iter()
        .rposition(|block| block.markdown.is_none() && !answer_reads_across(block))
        .map_or(0, |at| at + 1);
    start..last + 1
}

/// What an answer reads across, neither its words nor work that ends it: a
/// thought, a call that draws no row (`ToolBlock::draws_row`), and the
/// turn's next-steps box, which stands under the answer and never splits it.
fn answer_reads_across(block: &Block) -> bool {
    match &block.body {
        Body::Thinking(_) | Body::NextSteps(_) => true,
        Body::Tool(tool) => !tool.draws_row(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::markdown::spans;
    use super::*;

    #[test]
    fn token_counts_read_as_t3_writes_them() {
        for (count, text) in [
            (367_000, "367K"),
            (27_700, "27.7K"),
            (1_250_000, "1.25M"),
            (9_990, "9.99K"),
            (1_000, "1K"),
            (20_000, "20K"),
            (999, "999"),
            (3_400_000_000, "3.40B"),
        ] {
            assert_eq!(format_tokens(count), text, "{count}");
        }
    }

    /// Claude's order: compacting, done (no counts yet), then the boundary
    /// with them. One row runs, settles and takes the counts; a failure
    /// says why; a report with no compaction running is a row of its own.
    #[test]
    fn a_compaction_is_one_row_that_runs_settles_and_reports() {
        let phase = |phase| {
            Input::Event(SessionEvent::Progress {
                event: ProgressEvent::Phase {
                    phase,
                    detail: String::new(),
                },
            })
        };
        let compacted = |report| {
            Input::Event(SessionEvent::Progress {
                event: ProgressEvent::Compacted(report),
            })
        };
        let compactions = |t: &Transcript| -> Vec<Compaction> {
            t.blocks()
                .iter()
                .filter_map(|block| match &block.body {
                    Body::Compaction(compaction) => Some(compaction.clone()),
                    _ => None,
                })
                .collect()
        };
        let mut t = Transcript::default();
        t.apply(Input::Prompt("go".into()));
        t.apply(phase(Phase::Compacting));
        t.apply(phase(Phase::Compacting));
        let running = compactions(&t);
        assert_eq!(running.len(), 1);
        assert!(running[0].running);
        assert_eq!(running[0].title(), "Compacting context");
        t.apply(phase(Phase::Working));
        assert!(!compactions(&t)[0].running);
        t.apply(compacted(Compacted {
            before: Some(367_000),
            after: Some(27_700),
            failure: None,
        }));
        let done = compactions(&t);
        assert_eq!(done.len(), 1, "the counts land on the row that settled");
        assert_eq!(done[0].text(), "Context compacted 367K \u{2192} 27.7K tokens");

        t.apply(phase(Phase::Compacting));
        t.apply(compacted(Compacted {
            failure: Some("prompt too long".into()),
            ..Default::default()
        }));
        let failed = &compactions(&t)[1];
        assert!(!failed.running);
        assert_eq!(failed.counts(), None);
        assert_eq!(failed.text(), "Context compaction failed \u{b7} prompt too long");

        t.apply(compacted(Compacted {
            before: Some(1_000),
            ..Default::default()
        }));
        let alone = &compactions(&t)[2];
        assert_eq!(alone.counts(), None, "a count not reported is never guessed");
        assert_eq!(alone.text(), "Context compacted");
    }

    use crate::Decision;

    /// The live count climbs with what streams, about four characters a
    /// token (text, tool input, thinking), with the provider's thinking
    /// estimate; a stale small report leaves it be, a bigger one snaps it
    /// up, and nothing takes it back down until the next turn.
    #[test]
    fn the_live_count_climbs_with_the_stream_and_never_falls() {
        let mut t = Transcript::default();
        t.apply(Input::Prompt("go".into()));
        let usage = |output_tokens| {
            Input::Event(SessionEvent::TokenUsage {
                total_tokens: 0,
                input_tokens: 0,
                cached_input_tokens: 0,
                output_tokens,
                reasoning_output_tokens: 0,
                context_window: None,
            })
        };
        let turn = |output_tokens| {
            Input::Event(SessionEvent::UsageDetails {
                details: crate::UsageDetails {
                    scope: crate::UsageScope::Turn,
                    input_tokens: 0,
                    cached_input_tokens: 0,
                    output_tokens,
                    reasoning_output_tokens: 0,
                },
            })
        };
        t.apply(Input::Event(SessionEvent::TextDelta {
            text: "a".repeat(400),
        }));
        assert_eq!(t.turn_output_live(), 100);
        t.apply(Input::Event(SessionEvent::ThinkingTokens { estimated: 50 }));
        assert_eq!(t.turn_output_live(), 150);
        // `{"command":"…"}`: 404 characters of input.
        t.apply(Input::Event(SessionEvent::ToolStarted {
            id: "c".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": "x".repeat(390) }),
        }));
        assert_eq!(t.turn_output_live(), 251);
        // Mid-stream usage is the message's start: it says less.
        t.apply(usage(5));
        assert_eq!(t.turn_output_live(), 251);
        t.apply(turn(900));
        assert_eq!(t.turn_output_live(), 900);
        t.apply(Input::Event(SessionEvent::TextDelta {
            text: "b".repeat(40),
        }));
        assert_eq!(t.turn_output_live(), 910);
        t.apply(turn(600));
        assert_eq!(t.turn_output_live(), 910);
        // The stamp keeps the provider's own figure.
        assert_eq!(t.turn_output_tokens(), 600);
    }

    /// A command's output tail reads its latest line, however long the
    /// output, keeping the last 2 KB of a line with no end yet.
    #[test]
    fn an_output_tail_takes_a_long_line_in_its_stride() {
        let mut tail = OutputTail::default();
        let long = "x".repeat(4 * 1024 * 1024);
        assert!(tail.push(&long).is_some());
        assert_eq!(tail.line.len(), 2048);
        assert_eq!(
            tail.push("tail end\nnext").as_deref(),
            Some("next"),
            "the open line after the newline"
        );
        assert_eq!(tail.push("\n").as_deref(), Some("next"));
        assert_eq!(tail.last, "next");
        assert_eq!(tail.push("caf\u{e9}").as_deref(), Some("caf\u{e9}"));

        // Cut at a character, never inside one; a carriage return starts
        // the line over.
        let mut tail = OutputTail::default();
        tail.push(&"\u{e9}".repeat(2000));
        assert!(
            (2047..=2048).contains(&tail.line.len()),
            "{}",
            tail.line.len()
        );
        assert_eq!(tail.push("\rnew").as_deref(), Some("new"));
    }

    /// Codex's patch item names its file and its edit before it runs (and
    /// before an approval it waits on is answered): `Update(NOTES.md)` and
    /// the diff, as 0.160 sends it.
    #[test]
    fn a_codex_patch_names_its_file_and_edit_as_it_starts() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "exec-1".into(),
            name: "fileChange".into(),
            input: serde_json::json!({
                "type": "fileChange", "id": "exec-1", "status": "inProgress",
                "changes": [{ "path": "/repo/NOTES.md", "kind": { "type": "add" }, "diff": "hello\n" }],
            }),
        }));
        let Body::Tool(tool) = &transcript.blocks()[0].body else {
            panic!("a tool row");
        };
        assert_eq!(tool.summary, "/repo/NOTES.md");
        assert_eq!(tool.diffs.len(), 1);
        assert_eq!((tool.diffs[0].added, tool.diffs[0].removed), (1, 0));
    }

    /// An edit approval reads as the diff it would leave, placed where its
    /// old text stands in the file.
    #[test]
    fn an_edit_approval_reads_as_its_diff() {
        assert_eq!(
            line_diff("a\nb\nc", "a\nB\nc\nd"),
            [" a", "-b", "+B", " c", "+d"]
        );
        let root = std::env::temp_dir().join(format!("ferrite-proposed-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/stats.rs"),
            "one\ntwo\n    let mid = 1;\nfour\n",
        )
        .unwrap();
        let input = serde_json::json!({
            "file_path": root.join("src/stats.rs").display().to_string(),
            "old_string": "    let mid = 1;",
            "new_string": "    let len = 2;\n    let mid = len / 2;",
        });
        let diff = proposed_diff("Edit", &input, Some(&root)).unwrap();
        assert_eq!(diff.path, "src/stats.rs");
        assert_eq!((diff.added, diff.removed), (2, 1));
        assert_eq!(diff.hunks[0].new_start, 3, "the old text stands on line 3");
        assert!(proposed_diff("Bash", &input, Some(&root)).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CT-10/11: every call is its own Block under its own name — adjacent
    /// calls are never folded into a summary — and the names read as Claude
    /// Code prints them.
    #[test]
    fn every_call_keeps_its_own_block_and_display_name() {
        let mut transcript = Transcript::default();
        transcript.apply(text("Checking the files."));
        for (id, name) in [
            ("read", "Read"),
            ("mcp", "mcp__docs__search"),
            ("edit", "Edit"),
            ("shell", "Bash"),
        ] {
            transcript.apply(started(
                id,
                name,
                serde_json::json!({"file_path": "src/main.rs"}),
            ));
        }
        let tools: Vec<_> = transcript
            .blocks()
            .iter()
            .filter_map(|block| match &block.body {
                Body::Tool(tool) => Some(tool.call.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(tools, ["read", "mcp", "edit", "shell"]);
        for (name, shown) in [
            ("Edit", "Update"),
            ("MultiEdit", "Update"),
            ("fileChange", "Update"),
            ("commandExecution", "Bash"),
            ("Write", "Write"),
            ("Read", "Read"),
            ("mcp__docs__search", "mcp__docs__search"),
        ] {
            assert_eq!(display_tool_name(name), shown, "{name}");
        }
    }

    /// CT-12: a search names its pattern, then where it looked.
    #[test]
    fn a_search_names_its_pattern_then_its_path() {
        for (name, input, summary) in [
            (
                "Grep",
                serde_json::json!({"pattern": "status_line", "path": "crates/ferrite/src"}),
                "status_line, crates/ferrite/src",
            ),
            (
                "Grep",
                serde_json::json!({"pattern": "status_line"}),
                "status_line",
            ),
            (
                "Glob",
                serde_json::json!({"pattern": "**/*.rs", "path": "crates"}),
                "**/*.rs, crates",
            ),
            (
                "Read",
                serde_json::json!({"file_path": "crates/ferrite/src/nav.rs"}),
                "crates/ferrite/src/nav.rs",
            ),
        ] {
            assert_eq!(tool_summary(name, &input), summary, "{name} {input}");
        }
    }

    /// CT-13: a Read reports its line count, a Grep its matches and files.
    #[test]
    fn reads_and_searches_summarize_what_they_found() {
        let read =
            serde_json::json!({"type": "text", "file": {"filePath": "/w/nav.rs", "numLines": 412}});
        assert_eq!(
            result_summary("Read", Some(&read), "ignored").as_deref(),
            Some("412 lines")
        );
        assert_eq!(
            result_summary("Read", None, "     1\u{2192}a\n     2\u{2192}b").as_deref(),
            Some("2 lines")
        );
        let content = serde_json::json!({"mode": "content", "numFiles": 2, "filenames": [], "content": "a.rs:1:x\na.rs:9:x\nb.rs:3:x\nb.rs:4:x\nb.rs:5:x\nb.rs:6:x", "numLines": 6});
        assert_eq!(
            result_summary("Grep", Some(&content), "").as_deref(),
            Some("6 matches in 2 files")
        );
        let counted_files =
            serde_json::json!({"mode": "content", "numFiles": 0, "content": "a.rs:1:x\nb.rs:3:x"});
        assert_eq!(
            result_summary("Grep", Some(&counted_files), "").as_deref(),
            Some("2 matches in 2 files")
        );
        let files = serde_json::json!({"mode": "files_with_matches", "filenames": ["a.rs", "b.rs"], "numFiles": 2});
        assert_eq!(
            result_summary("Grep", Some(&files), "").as_deref(),
            Some("2 files")
        );
        let count =
            serde_json::json!({"mode": "count", "numFiles": 2, "content": "a.rs:2\nb.rs:4"});
        assert_eq!(
            result_summary("Grep", Some(&count), "").as_deref(),
            Some("6 matches")
        );
        assert_eq!(result_summary("Bash", None, "anything"), None);

        // Through the fold: the row's `└` line.
        let mut transcript = Transcript::default();
        transcript.apply(started(
            "r",
            "Read",
            serde_json::json!({"file_path": "crates/ferrite/src/canvas.rs"}),
        ));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "r".into(),
            output: "     1\u{2192}fn main() {}".into(),
            is_error: false,
            result: crate::ToolResult::Structured {
                value: serde_json::json!({"type": "text", "file": {"numLines": 640}}),
                duration_ms: None,
            },
        }));
        let Body::Tool(tool) = &transcript.blocks()[0].body else {
            panic!("a tool row")
        };
        assert_eq!(tool.result_line.as_deref(), Some("640 lines"));
    }

    #[test]
    fn a_command_head_stops_at_its_first_option() {
        assert_eq!(
            command_head("gh issue close 212 --reason \"not planned\""),
            "gh issue close 212"
        );
        assert_eq!(command_head("cargo test -p ferrite nav::"), "cargo test");
        assert_eq!(command_head("  ls  "), "ls");
        assert_eq!(command_head("--help"), "");
    }

    /// CT-20: a hunk's section is its header's tail, trimmed to the item's
    /// head, or git's funcname rule over its leading context.
    #[test]
    fn a_hunk_names_its_enclosing_section() {
        assert_eq!(
            section_head("fn thread_row(&self, t: &ThreadRow, cx: &App) -> Div {").as_deref(),
            Some("fn thread_row")
        );
        assert_eq!(
            section_head("impl Canvas {").as_deref(),
            Some("impl Canvas")
        );
        assert_eq!(section_head("  ").as_deref(), None);
        let lines = |lines: &[&str]| {
            lines
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            hunk_section(&lines(&[
                " fn thread_row(&self, t: &ThreadRow, cx: &App) -> Div {",
                "     let facts = self.facts.get(&t.id);",
                "-    let mut row = div();",
                "+    let live = t.session.is_some();",
            ]))
            .as_deref(),
            Some("fn thread_row")
        );
        // Indented context names no item; a change with no context neither.
        assert_eq!(
            hunk_section(&lines(&["     let facts = 1;", "-a", "+b"])),
            None
        );
        assert_eq!(
            hunk_section(&lines(&["-pub const RUNNING: u32 = 0x7fbf95;", "+x"])),
            None
        );
    }

    /// CT-24: the turn's stamp is its time and the tokens it wrote, never a
    /// clock time; a settled span past a minute reads `3m 12s`.
    #[test]
    fn the_turn_stamp_reads_its_time_and_tokens() {
        let end = TurnEnd {
            outcome: crate::TurnOutcome::Completed,
            elapsed_ms: Some(192_000),
            completed_at: Some("7:33 pm".into()),
            input_tokens: None,
            output_tokens: None,
        };
        assert_eq!(end.text(), "3m 12s");
        let end = TurnEnd {
            elapsed_ms: Some(41_000),
            completed_at: Some("7:32 pm".into()),
            input_tokens: Some(3_200),
            output_tokens: Some(1_100),
            ..end
        };
        assert_eq!(end.text(), "41s \u{b7} 1.1k tokens");
        let end = TurnEnd {
            elapsed_ms: Some(12_000),
            completed_at: Some("7:19 pm".into()),
            input_tokens: Some(1_800),
            output_tokens: Some(620),
            ..end
        };
        assert_eq!(end.text(), "12s \u{b7} 620 tokens");
    }

    /// A rewind takes its prompt and everything after it; the turns before
    /// it stay as they were, ids and all.
    #[test]
    fn a_rewind_drops_its_prompt_and_everything_after_it() {
        let mut transcript = Transcript::default();
        let turn = |transcript: &mut Transcript, prompt: &str, id: &str, answer: &str| {
            transcript.apply(Input::Prompt(prompt.into()));
            transcript.apply(Input::PromptObservation {
                sent_at: "7:18 pm".into(),
                prompt_id: Some(id.into()),
            });
            transcript.apply(Input::Event(SessionEvent::TextDelta {
                text: format!("{answer}\n\n"),
            }));
            transcript.apply(Input::Event(SessionEvent::TurnEnded {
                outcome: crate::TurnOutcome::Completed,
                cost_usd: None,
            }));
        };
        turn(&mut transcript, "first", "p1", "one");
        let kept: Vec<_> = transcript.blocks().iter().map(|block| block.id).collect();
        turn(&mut transcript, "second", "p2", "two");
        turn(&mut transcript, "third", "p3", "three");
        let update = transcript.apply(Input::Rewind {
            prompt: "p2".into(),
            dropped: 2,
        });
        let left: Vec<_> = transcript.blocks().iter().map(|block| block.id).collect();
        assert_eq!(left, kept);
        assert!(!update.evicted.is_empty());
        assert!(update.evicted.iter().all(|id| !kept.contains(id)));
        // One no longer here went with the oldest: everything left is after it.
        transcript.apply(Input::Rewind {
            prompt: "gone".into(),
            dropped: 1,
        });
        assert!(transcript.blocks().is_empty());
    }

    /// Work is stamped with the clock the log last observed, so a replay
    /// of the same log lines stamps it alike; work before any observation
    /// (an older log) has no time.
    #[test]
    fn work_takes_its_time_from_the_clock_line_before_it() {
        let stamp = "2026-11-10T20:01:00+00:00";
        let inputs = vec![
            Input::Prompt("go".into()),
            Input::Event(SessionEvent::ToolStarted {
                id: "early".into(),
                name: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
            }),
            Input::ClockObservation { at: stamp.into() },
            Input::Event(SessionEvent::ThinkingDelta {
                text: "Weighing it".into(),
            }),
            Input::Event(SessionEvent::ToolStarted {
                id: "late".into(),
                name: "Read".into(),
                input: serde_json::json!({"file_path": "a.rs"}),
            }),
        ];
        let stamps = |transcript: &Transcript| -> Vec<Option<String>> {
            transcript.blocks().iter().map(|block| block.at.clone()).collect()
        };
        let mut live = Transcript::default();
        for input in &inputs {
            live.apply(input.clone());
        }
        let at = Some(stamp.to_owned());
        assert_eq!(stamps(&live), vec![None, None, at.clone(), at]);
        let mut replayed = Transcript::default();
        for input in &inputs {
            let line = crate::thread_log::LogRecord::of(input, None).expect("the log keeps it");
            let line: crate::thread_log::LogRecord =
                serde_json::from_str(&serde_json::to_string(&line).unwrap()).unwrap();
            replayed.apply(line.input().expect("it replays"));
        }
        assert_eq!(stamps(&replayed), stamps(&live));
    }

    /// CT-3: a prompt's send time rides the observation recorded after it;
    /// a prompt with none draws no time, never a fresh clock.
    #[test]
    fn a_prompt_takes_its_send_time_from_the_observation() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("first".into()));
        assert_eq!(transcript.blocks()[0].sent_at, None);
        let update = transcript.apply(Input::PromptObservation {
            sent_at: "7:18 pm".into(),
            prompt_id: None,
        });
        assert_eq!(update.dirty, vec![transcript.blocks()[0].id]);
        assert_eq!(transcript.blocks()[0].sent_at.as_deref(), Some("7:18 pm"));
        assert_eq!(transcript.started_at(), Some("7:18 pm"));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Completed,
            cost_usd: None,
        }));
        transcript.apply(Input::CompletionObservation {
            elapsed_ms: 12_000,
            completed_at: "7:19 pm".into(),
            input_tokens: Some(1_800),
            output_tokens: Some(620),
            account: None,
        });
        transcript.apply(Input::Prompt("second".into()));
        transcript.apply(Input::PromptObservation {
            sent_at: "7:31 pm".into(),
            prompt_id: None,
        });
        let prompts: Vec<_> = transcript
            .blocks()
            .iter()
            .filter(|block| matches!(block.body, Body::Prompt(_)))
            .map(|block| block.sent_at.as_deref())
            .collect();
        assert_eq!(prompts, [Some("7:18 pm"), Some("7:31 pm")]);
        assert_eq!(transcript.started_at(), Some("7:18 pm"));
        assert_eq!(transcript.turn_count(), 1);
        assert_eq!(transcript.last_working_ms(), Some(12_000));
    }

    /// CT-25: a streamed cargo run counts its results against the total
    /// its binaries announce.
    #[test]
    fn a_streaming_test_run_counts_its_results() {
        let mut transcript = Transcript::default();
        transcript.apply(started(
            "t",
            "Bash",
            serde_json::json!({"command": "cargo test --workspace"}),
        ));
        let delta = |text: &str| {
            Input::Event(SessionEvent::ToolOutputDelta {
                id: "t".into(),
                text: text.into(),
            })
        };
        let progress = |transcript: &Transcript| match &transcript.blocks()[0].body {
            Body::Tool(tool) => tool.progress,
            _ => None,
        };
        transcript.apply(delta("   Compiling ferrite v0.4.0\n"));
        assert_eq!(progress(&transcript), None, "no total yet");
        transcript.apply(delta("\nrunning 300 tests\ntest a ... ok\ntest b ... FAI"));
        assert_eq!(
            progress(&transcript),
            Some(TestProgress {
                done: 1,
                total: 300
            })
        );
        transcript.apply(delta("LED\ntest c ... ignored, slow\n\nrunning 57 tests\n"));
        assert_eq!(
            progress(&transcript),
            Some(TestProgress {
                done: 3,
                total: 357
            })
        );
        // A command that is not a test run counts nothing.
        let mut other = Transcript::default();
        other.apply(started("t", "Bash", serde_json::json!({"command": "ls"})));
        other.apply(delta("running 3 tests\ntest a ... ok\n"));
        assert_eq!(progress(&other), None);

        let mut counter = TestCounter::default();
        counter.push(
            "collected 4 items\n\ntests/test_a.py ..F\ntests/test_b.py::test_x PASSED [100%]\n",
        );
        assert_eq!(counter.progress(), Some(TestProgress { done: 4, total: 4 }));
        let mut go = TestCounter::default();
        go.push("=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n");
        assert_eq!(go.progress(), Some(TestProgress { done: 1, total: 2 }));
        // Codex's stream lost the announcement: the count, total unknown.
        let mut cut = TestCounter::default();
        cut.push("test case_005 ... ok\ntest case_003 ... ok\n");
        let cut = cut.progress().unwrap();
        assert_eq!((cut.done, cut.known()), (2, false));
    }

    /// CT-31: what a Thread did to a file, for the hover card.
    #[test]
    fn a_file_stat_folds_every_edit_to_one_file() {
        let mut transcript = Transcript::default();
        for (id, start, lines) in [
            ("e1", 208u32, vec![" fn a() {", "-old", "+new", "+more"]),
            ("e2", 210, vec!["     ctx", "+added"]),
        ] {
            transcript.apply(started(
                id,
                "Edit",
                serde_json::json!({"file_path": "/repo/crates/ferrite/src/nav.rs"}),
            ));
            transcript.note_settled_at(id, std::time::SystemTime::UNIX_EPOCH);
            transcript.apply(Input::Event(SessionEvent::ToolCompleted {
                id: id.into(),
                output: String::new(),
                is_error: false,
                result: crate::ToolResult::FileEdit {
                    path: "/repo/crates/ferrite/src/nav.rs".into(),
                    hunks: vec![crate::Hunk {
                        old_start: start,
                        old_lines: 1,
                        new_start: start,
                        new_lines: 1,
                        lines: lines.into_iter().map(String::from).collect(),
                        section: None,
                    }],
                },
            }));
        }
        let stat = transcript
            .file_stat("crates/ferrite/src/nav.rs")
            .expect("the file was changed");
        assert_eq!((stat.added, stat.removed), (3, 1));
        assert_eq!(stat.last_change_line, Some(210));
        assert_eq!(stat.at, Some(std::time::SystemTime::UNIX_EPOCH));
        assert_eq!(transcript.file_stat("crates/ferrite/src/facts.rs"), None);
        assert_eq!(transcript.file_stat("nav.rs").map(|s| s.added), Some(3));
        assert!(!same_file("/repo/xnav.rs", "nav.rs"));
    }

    fn started(id: &str, name: &str, input: serde_json::Value) -> Input {
        Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: name.into(),
            input,
        })
    }

    fn completed(id: &str, output: &str, is_error: bool) -> Input {
        Input::Event(SessionEvent::ToolCompleted {
            id: id.into(),
            output: output.into(),
            is_error,
            result: crate::ToolResult::Opaque,
        })
    }

    fn text(s: &str) -> Input {
        Input::Event(SessionEvent::TextDelta { text: s.into() })
    }

    fn body_text(block: &Block) -> String {
        match &block.body {
            Body::Paragraph { spans } | Body::Heading { spans, .. } | Body::Bullet { spans } => {
                spans.iter().map(|s| s.text.as_str()).collect()
            }
            Body::Code { source, .. } => source.clone(),
            Body::Tool(tool) => tool.summary.clone(),
            Body::Prompt(line) => line.clone(),
            Body::Thinking(thought) => thought.clone(),
            Body::Notice(text) | Body::Meta(text) => text.clone(),
            Body::TurnEnd(end) => end.text(),
            Body::Compaction(compaction) => compaction.text(),
            Body::Visual(visual) => visual.text(),
            Body::NextSteps(steps) => steps.text(),
        }
    }

    #[test]
    fn streamed_text_folds_into_one_growing_paragraph() {
        let mut transcript = Transcript::default();

        let first = transcript.apply(text("Reading "));
        let second = transcript.apply(text("the composer."));

        assert_eq!(transcript.blocks().len(), 1);
        assert_eq!(first.dirty.len(), 1);
        assert_eq!(first.dirty, second.dirty); // the same block grew
        assert_eq!(body_text(&transcript.blocks()[0]), "Reading the composer.");
    }

    #[test]
    fn a_name_saved_before_rows_were_named_by_their_line_names_none_of_a_logs() {
        let saved: BlockId = serde_json::from_str("912").unwrap();
        assert_eq!(serde_json::to_string(&saved).unwrap(), "912");
        let mut transcript = Transcript::default();
        transcript.begin(912);
        let prompt = Input::Prompt("the line at 912 begins it".into());
        let drawn = transcript.apply(prompt).dirty;
        assert_ne!(drawn, [saved]);
        let again = serde_json::to_string(&drawn).unwrap();
        assert_eq!(serde_json::from_str::<Vec<BlockId>>(&again).unwrap(), drawn);
    }

    #[test]
    fn presentation_revision_tracks_changes_without_reminting_blocks() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.revision(), 0);
        let _ = (transcript.blocks(), transcript.status(), transcript.usage());
        assert_eq!(transcript.revision(), 0);

        transcript.apply(text("Reading"));
        let id = transcript.blocks()[0].id;
        assert_eq!(transcript.revision(), 1);

        transcript.apply(Input::Event(SessionEvent::TokenUsage {
            total_tokens: 12,
            input_tokens: 8,
            cached_input_tokens: 0,
            output_tokens: 4,
            reasoning_output_tokens: 0,
            context_window: Some(128),
        }));

        assert_eq!(transcript.revision(), 2);
        assert_eq!(transcript.blocks()[0].id, id);
    }

    #[test]
    fn a_blank_line_starts_a_new_paragraph() {
        let mut transcript = Transcript::default();
        transcript.apply(text("first para"));

        // Deltas split words and newlines wherever the provider felt like it.
        transcript.apply(text("\n"));
        let update = transcript.apply(text("\nsecond para"));

        assert_eq!(transcript.blocks().len(), 2);
        assert_eq!(body_text(&transcript.blocks()[0]), "first para");
        assert_eq!(body_text(&transcript.blocks()[1]), "second para");
        assert_eq!(
            update.dirty,
            vec![transcript.blocks()[0].id, transcript.blocks()[1].id]
        );
    }

    #[test]
    fn a_heading_is_its_own_block_without_a_blank_line() {
        let mut transcript = Transcript::default();

        transcript.apply(text("## Plan\nfirst step"));

        assert_eq!(transcript.blocks().len(), 2);
        assert!(matches!(
            transcript.blocks()[0].body,
            Body::Heading { level: 2, .. }
        ));
        assert_eq!(body_text(&transcript.blocks()[0]), "Plan");
        assert_eq!(body_text(&transcript.blocks()[1]), "first step");
    }

    #[test]
    fn each_bullet_is_its_own_block_and_ends_the_paragraph_above_it() {
        let mut transcript = Transcript::default();

        transcript.apply(text("what I found:\n- one\n- two\nback to prose"));

        let bodies: Vec<&Body> = transcript.blocks().iter().map(|b| &b.body).collect();
        assert!(matches!(bodies[0], Body::Paragraph { .. }));
        assert!(matches!(bodies[1], Body::Bullet { .. }));
        assert!(matches!(bodies[2], Body::Bullet { .. }));
        assert!(matches!(bodies[3], Body::Paragraph { .. }));
        assert_eq!(body_text(&transcript.blocks()[1]), "one");
        assert_eq!(body_text(&transcript.blocks()[3]), "back to prose");
    }

    #[test]
    fn rich_markdown_source_survives_stream_chunk_boundaries() {
        let source = "# Result\n\n1. first\n   - nested **bold**\n2. second\n\n| Name | Value |\n| --- | --- |\n| café | [link](https://example.com) |\n\n```html\n<h2>Preview</h2>\n<p>Exact text</p>\n```\n\nlast\n\n";
        for chunks in [
            vec![source.to_string()],
            source.chars().map(|ch| ch.to_string()).collect(),
        ] {
            let mut transcript = Transcript::default();
            for chunk in chunks {
                transcript.apply(text(&chunk));
            }
            let restored: String = transcript
                .blocks()
                .iter()
                .filter_map(|block| block.markdown.as_deref())
                .collect();
            assert_eq!(
                restored, source,
                "rich rendering needs the original structure and URLs"
            );
        }
    }

    #[test]
    fn markdown_run_identity_survives_core_eviction_and_changes_at_boundaries() {
        let mut transcript = Transcript::with_capacity(Arc::new(Unhighlighted), 2);
        transcript.apply(text("first\n\n"));
        let original = transcript.blocks()[0].markdown_run;
        for index in 0..8 {
            transcript.apply(text(&format!("paragraph {index}\n\n")));
            assert!(transcript
                .blocks()
                .iter()
                .all(|block| block.markdown_run == original));
        }
        assert!(transcript
            .blocks()
            .iter()
            .all(|block| Some(block.id) != original));
        transcript.apply(Input::Prompt("next answer".into()));
        transcript.apply(text("new\n\n"));
        assert_ne!(transcript.blocks().last().unwrap().markdown_run, original);
    }

    #[test]
    fn a_fenced_block_becomes_code_not_prose() {
        let mut transcript = Transcript::default();

        transcript.apply(text(
            "run this:\n```rust\nfn main() {\n    ok();\n}\n```\nthen go",
        ));

        assert_eq!(transcript.blocks().len(), 3);
        assert!(matches!(
            transcript.blocks()[0].body,
            Body::Paragraph { .. }
        ));
        match &transcript.blocks()[1].body {
            Body::Code {
                language, source, ..
            } => {
                assert_eq!(language.as_deref(), Some("rust"));
                assert_eq!(source, "fn main() {\n    ok();\n}");
            }
            other => panic!("expected code, got {other:?}"),
        }
        assert!(matches!(
            transcript.blocks()[2].body,
            Body::Paragraph { .. }
        ));
    }

    #[test]
    fn inline_code_is_its_own_span() {
        let mut transcript = Transcript::default();

        transcript.apply(text("run `cargo test` now"));

        match &transcript.blocks()[0].body {
            Body::Paragraph { spans } => {
                assert_eq!(
                    spans,
                    &[
                        Span {
                            text: "run ".into(),
                            style: Style::Plain
                        },
                        Span {
                            text: "cargo test".into(),
                            style: Style::Code
                        },
                        Span {
                            text: " now".into(),
                            style: Style::Plain
                        },
                    ]
                );
            }
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    /// #22 C13: `**bold**` and `[text](url)` fold to their own styles; a
    /// link keeps only its text, and an unclosed marker stays literal.
    #[test]
    fn bold_and_links_are_their_own_spans() {
        let mut transcript = Transcript::default();
        transcript.apply(text(
            "keep **stable identities** per [the fold](https://example.com) — a ** stray stays",
        ));
        match &transcript.blocks()[0].body {
            Body::Paragraph { spans } => {
                assert_eq!(
                    spans,
                    &[
                        Span {
                            text: "keep ".into(),
                            style: Style::Plain
                        },
                        Span {
                            text: "stable identities".into(),
                            style: Style::Bold
                        },
                        Span {
                            text: " per ".into(),
                            style: Style::Plain
                        },
                        Span {
                            text: "the fold".into(),
                            style: Style::Link
                        },
                        Span {
                            text: " — a ** stray stays".into(),
                            style: Style::Plain
                        },
                    ]
                );
            }
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    #[test]
    fn a_tool_call_becomes_a_row_naming_what_it_touched() {
        let mut transcript = Transcript::default();

        transcript.apply(started(
            "toolu_1",
            "Read",
            serde_json::json!({ "file_path": "/workspace/CONTEXT.md" }),
        ));

        match &transcript.blocks()[0].body {
            Body::Tool(tool) => {
                assert_eq!(tool.name, "Read");
                assert_eq!(tool.summary, "/workspace/CONTEXT.md");
                assert_eq!(tool.state, ToolState::Running);
            }
            other => panic!("expected a tool row, got {other:?}"),
        }

        // A planning call's subject is a subject too — TaskCreate(land the
        // diff) reads like every other row, never a bare bold name.
        transcript.apply(started(
            "toolu_2",
            "TaskCreate",
            serde_json::json!({ "subject": "land the diff" }),
        ));
        match &transcript.blocks()[1].body {
            Body::Tool(tool) => assert_eq!(tool.summary, "land the diff"),
            other => panic!("expected a tool row, got {other:?}"),
        }
    }

    #[test]
    fn a_tool_result_mutates_its_own_row_long_after_the_tail_moved_on() {
        let mut transcript = Transcript::default();
        transcript.apply(started(
            "toolu_1",
            "Bash",
            serde_json::json!({ "command": "cargo test" }),
        ));
        transcript.apply(text("running the suite\n\nwhile that goes"));
        let row = transcript.blocks()[0].id;
        let tail = transcript.blocks().last().unwrap().id;
        assert_ne!(row, tail);

        let update = transcript.apply(completed("toolu_1", "42 passed", false));

        assert_eq!(update.dirty, vec![row]);
        match &transcript.blocks()[0].body {
            Body::Tool(tool) => assert_eq!(tool.state, ToolState::Ok),
            other => panic!("expected a tool row, got {other:?}"),
        }
        assert_eq!(transcript.blocks().last().unwrap().id, tail);
    }

    #[test]
    fn a_prompt_is_echoed_as_its_own_block_and_starts_the_turn() {
        let mut transcript = Transcript::default();
        transcript.apply(text("an earlier answer"));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Completed,
            cost_usd: None,
        }));
        assert_eq!(transcript.status(), Status::Idle);

        let update = transcript.apply(Input::Prompt("run the tests".into()));

        let echo = transcript.blocks().last().unwrap();
        assert_eq!(update.dirty, vec![echo.id]);
        assert!(matches!(echo.body, Body::Prompt(_)));
        assert_eq!(body_text(echo), "run the tests");
        // The turn is under way from here, not from the first delta.
        assert_eq!(transcript.status(), Status::Streaming);
    }

    #[test]
    fn a_turn_working_before_any_prompt_takes_the_first_as_its_own() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::Progress {
            event: ProgressEvent::Phase {
                phase: Phase::Working,
                detail: String::new(),
            },
        }));
        assert_eq!(transcript.status(), Status::Streaming);

        transcript.apply(Input::Prompt("audit the nav".into()));
        transcript.apply(Input::Prompt("and the panel".into()));

        let steers: Vec<bool> = transcript.blocks().iter().map(|block| block.steer).collect();
        assert_eq!(steers, [false, true], "the brief opens the turn; the next steers it");
    }

    #[test]
    fn init_names_the_session_the_header_shows() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.model(), None);

        transcript.apply(Input::Event(SessionEvent::Init {
            session_id: "4f2a1c9e-7b30".into(),
            model: "claude-sonnet-4-5".into(),
        }));

        assert_eq!(transcript.model(), Some("claude-sonnet-4-5"));
        assert_eq!(transcript.session_id(), Some("4f2a1c9e-7b30"));
        assert!(transcript.blocks().is_empty()); // identity is not content
    }

    #[test]
    fn a_closed_session_says_why_and_stops() {
        let mut transcript = Transcript::default();
        transcript.apply(text("mid-answer"));

        let update = transcript.apply(Input::Event(SessionEvent::Closed {
            reason: "claude CLI exited with code 1".into(),
        }));

        assert_eq!(transcript.status(), Status::Closed);
        assert_eq!(update.boundary, Some(Boundary::Closed));
        // #12: the stream ended with no result, so the turn failed.
        let unfinished = TurnOutcome::Error(TurnEnd::UNFINISHED.into());
        assert_eq!(transcript.turn_outcome(), Some(&unfinished));
        let [.., end, last] = transcript.blocks() else {
            panic!("a turn end and a notice");
        };
        assert!(matches!(&end.body, Body::TurnEnd(end) if end.outcome == unfinished));
        assert_eq!(update.dirty, vec![end.id, last.id]);
        assert!(matches!(last.body, Body::Notice(_)));
        assert_eq!(body_text(last), "claude CLI exited with code 1");
    }

    /// A Session that closes between turns ends no turn: only the reason.
    #[test]
    fn a_session_closed_at_rest_fails_no_turn() {
        let mut transcript = Transcript::default();
        transcript.apply(text("answer"));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        }));

        transcript.apply(Input::Event(SessionEvent::Closed {
            reason: "closed".into(),
        }));

        assert_eq!(transcript.turn_outcome(), Some(&TurnOutcome::Completed));
        assert!(!transcript
            .blocks()
            .iter()
            .any(|block| matches!(block.body, Body::TurnEnd(_))));
    }

    /// Fixture 3: the end of a call's argument block is not its end.
    #[test]
    fn a_call_runs_past_the_end_of_its_arguments() {
        let mut transcript = Transcript::default();
        transcript.apply(started("a", "Bash", serde_json::json!({"command": "ls"})));

        transcript.apply(Input::Event(SessionEvent::ContentBoundary));

        assert_eq!(transcript.tool("a").unwrap().state, ToolState::Running);
    }

    /// Fixture 4: parallel calls settle by id, whatever order they return.
    #[test]
    fn parallel_calls_returning_in_reverse_settle_their_own_rows() {
        let mut transcript = Transcript::default();
        transcript.apply(started(
            "a",
            "Read",
            serde_json::json!({"file_path": "a.rs"}),
        ));
        transcript.apply(started(
            "b",
            "Bash",
            serde_json::json!({"command": "false"}),
        ));

        transcript.apply(completed("b", "boom", true));
        transcript.apply(completed("a", "fn a() {}", false));

        let calls: Vec<(&str, &ToolState)> = transcript
            .blocks()
            .iter()
            .filter_map(|block| match &block.body {
                Body::Tool(tool) => Some((tool.call.as_str(), &tool.state)),
                _ => None,
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("a", &ToolState::Ok),
                ("b", &ToolState::Failed("boom".into()))
            ]
        );
    }

    /// Fixture 7: a result that comes before its call's row (a denial)
    /// waits for the row instead of being lost.
    #[test]
    fn an_early_result_settles_its_row_when_the_row_arrives() {
        let mut transcript = Transcript::default();
        transcript.apply(text("trying"));
        let early = transcript.apply(completed("a", "permission denied", true));
        assert!(early.dirty.is_empty());

        let update = transcript.apply(started("a", "Bash", serde_json::json!({"command": "rm x"})));

        let row = transcript.blocks().last().unwrap();
        assert_eq!(update.dirty, vec![row.id]);
        assert_eq!(
            transcript.tool("a").unwrap().state,
            ToolState::Failed("permission denied".into())
        );

        // Within its turn only: a row in a later turn starts clean.
        transcript.apply(completed("b", "late", true));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        }));
        transcript.apply(started("b", "Bash", serde_json::json!({"command": "ls"})));
        assert_eq!(transcript.tool("b").unwrap().state, ToolState::Running);
    }

    /// Fixture 25: the provider's summary captions the last call it names,
    /// and only that one.
    #[test]
    fn a_tool_summary_captions_the_last_call_it_names() {
        let mut transcript = Transcript::default();
        for id in ["a", "b", "c"] {
            transcript.apply(started(id, "Read", serde_json::json!({"file_path": id})));
        }

        let update = transcript.apply(Input::Event(SessionEvent::ToolSummary {
            ids: vec!["a".into(), "b".into(), "gone".into()],
            summary: "Read the two configs".into(),
        }));

        let caption = |call| transcript.tool(call).unwrap().caption.as_deref();
        assert_eq!(
            [caption("a"), caption("b"), caption("c")],
            [None, Some("Read the two configs"), None]
        );
        assert_eq!(update.dirty.len(), 1);
    }

    /// A checklist call draws no row of its own unless it failed.
    #[test]
    fn todo_calls_draw_a_row_only_when_they_fail() {
        let mut transcript = Transcript::default();
        transcript.apply(started(
            "t",
            "TaskCreate",
            serde_json::json!({"subject": "x"}),
        ));
        assert!(!transcript.tool("t").unwrap().draws_row());
        transcript.apply(completed("t", "no such list", true));
        assert!(transcript.tool("t").unwrap().draws_row());
        transcript.apply(started("r", "Read", serde_json::json!({"file_path": "a"})));
        assert!(transcript.tool("r").unwrap().draws_row());
    }

    /// The cost is data, never a row: `last_cost` records it and no dollar
    /// value reaches the transcript (#22 operator amendment).
    #[test]
    fn a_paid_turn_records_its_cost_without_rendering_it() {
        let mut transcript = Transcript::default();
        transcript.apply(text("done"));
        let before = transcript.blocks().len();

        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Completed,
            cost_usd: Some(0.038),
        }));

        assert_eq!(transcript.last_cost(), Some(0.038));
        assert_eq!(
            transcript.blocks().len(),
            before,
            "a completed turn ends without a row"
        );
    }

    #[test]
    fn turn_completion_reads_the_outcome_independently_of_cost() {
        for cost_usd in [None, Some(0.038)] {
            for outcome in [
                TurnOutcome::Completed,
                TurnOutcome::Interrupted,
                TurnOutcome::Error("model overloaded".into()),
            ] {
                let mut transcript = Transcript::default();
                assert_eq!(transcript.turn_outcome(), None);
                assert!(!transcript.turn_completed());
                transcript.apply(Input::Prompt("go".into()));
                let update = transcript.apply(Input::Event(SessionEvent::TurnEnded {
                    outcome: outcome.clone(),
                    cost_usd,
                }));

                assert_eq!(transcript.turn_outcome(), Some(&outcome));
                assert_eq!(
                    transcript.turn_completed(),
                    outcome == TurnOutcome::Completed,
                    "{outcome:?}, cost {cost_usd:?}"
                );
                assert_eq!(transcript.last_cost(), cost_usd);
                assert_eq!(transcript.status(), Status::Idle);
                assert_eq!(transcript.turn_elapsed(), None);
                assert_eq!(update.boundary, Some(Boundary::TurnEnded));

                transcript.apply(Input::Prompt("next turn".into()));
                assert_eq!(transcript.turn_outcome(), None);
                assert!(!transcript.turn_completed());
                assert_eq!(transcript.status(), Status::Streaming);
                assert!(transcript.turn_elapsed().is_some());
                assert_eq!(transcript.last_cost(), cost_usd, "cost remains history");
            }
        }
    }

    #[test]
    fn revived_activity_retires_the_previous_turns_outcome() {
        let activities = [
            text("more answer"),
            Input::Event(SessionEvent::ThinkingDelta { text: "".into() }),
            reasoning("more reasoning", 0),
            started(
                "toolu_1",
                "Read",
                serde_json::json!({ "path": "README.md" }),
            ),
            Input::Event(SessionEvent::DecisionRequested {
                decision: Decision {
                    delivery: Default::default(),
                    kind: Default::default(),
                    policy: Default::default(),
                    id: "perm_01".into(),
                    tool_use_id: "toolu_01".into(),
                    tool_name: "AskUserQuestion".into(),
                    description: "which approach?".into(),
                    input: serde_json::Value::Null,
                    suggestions: vec![],
                },
            }),
            Input::Answered {
                allowed: true,
                tool_name: "Read".into(),
            },
        ];
        for closed in [false, true] {
            for activity in &activities {
                let mut transcript = Transcript::default();
                transcript.apply(Input::Event(SessionEvent::TurnEnded {
                    outcome: TurnOutcome::Completed,
                    cost_usd: Some(0.038),
                }));
                if closed {
                    transcript.apply(Input::Event(SessionEvent::Closed {
                        reason: "Session exited".into(),
                    }));
                }
                transcript.apply(Input::Revived);
                assert_eq!(transcript.turn_outcome(), Some(&TurnOutcome::Completed));
                assert_eq!(transcript.turn_completed(), !closed);

                transcript.apply(activity.clone());

                assert_eq!(transcript.turn_outcome(), None, "{activity:?}");
                assert!(!transcript.turn_completed(), "{activity:?}");
                assert_eq!(transcript.last_cost(), Some(0.038));
                if matches!(
                    activity,
                    Input::Event(SessionEvent::DecisionRequested { .. })
                ) {
                    assert_eq!(transcript.status(), Status::Blocked);
                } else {
                    assert_eq!(transcript.status(), Status::Streaming);
                    assert!(transcript.turn_elapsed().is_some());
                }
            }
        }
    }

    /// CT-40: a blocking Decision blocks the Session and leaves no notice —
    /// the Decision row is what says it waits, once.
    #[test]
    fn a_decision_blocks_the_session_without_a_second_notice() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("write the file".into()));

        let update = transcript.apply(Input::Event(SessionEvent::DecisionRequested {
            decision: Decision {
                delivery: Default::default(),
                kind: Default::default(),
                policy: Default::default(),
                id: "perm_01".into(),
                tool_use_id: "toolu_01".into(),
                tool_name: "Write".into(),
                description: "ferrite-perm.txt".into(),
                input: serde_json::Value::Null,
                suggestions: vec![],
            },
        }));

        assert_eq!(transcript.status(), Status::Blocked);
        assert!(update.dirty.is_empty());
        assert!(transcript
            .blocks()
            .iter()
            .all(|block| !matches!(block.body, Body::Notice(_))));
    }

    #[test]
    fn a_blocking_question_leaves_no_notice_either() {
        let questions = crate::questions::parse(&serde_json::json!({"questions": [{
            "question": "Which approach?",
            "header": "Approach",
            "options": [{"label": "A"}, {"label": "B"}]
        }]}))
        .unwrap();
        for kind in [
            crate::DecisionKind::Questions(questions),
            crate::DecisionKind::Approval,
        ] {
            let mut transcript = Transcript::default();
            transcript.apply(Input::Event(SessionEvent::DecisionRequested {
                decision: Decision {
                    delivery: Default::default(),
                    kind,
                    policy: Default::default(),
                    id: "q_01".into(),
                    tool_use_id: "toolu_02".into(),
                    tool_name: "Bash".into(),
                    description: String::new(),
                    input: serde_json::Value::Null,
                    suggestions: vec![],
                },
            }));
            assert!(transcript.blocks().is_empty());
            assert_eq!(transcript.status(), Status::Blocked);
        }
    }

    /// ADR 0032: which Session serves a Thread is not the operator's
    /// concern, so a revive adds nothing to a settled transcript.
    #[test]
    fn a_revived_thread_reads_as_it_was_left() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("from before the restart".into()));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: TurnOutcome::Completed,
            cost_usd: None,
        }));
        let before = transcript.blocks().to_vec();

        let update = transcript.apply(Input::Revived);

        assert!(update.dirty.is_empty());
        assert_eq!(transcript.blocks(), before.as_slice());
    }

    #[test]
    fn a_turn_the_log_left_open_revives_as_interrupted() {
        for blocked in [false, true] {
            let mut transcript = Transcript::default();
            transcript.apply(Input::Prompt("cut off mid-turn".into()));
            transcript.apply(text("half a thou"));
            if blocked {
                transcript.apply(Input::Event(SessionEvent::RunState {
                    state: crate::RunState::RequiresAction,
                }));
            }

            let update = transcript.apply(Input::Revived);

            assert_eq!(transcript.status(), Status::Idle);
            assert_eq!(
                transcript.turn_outcome(),
                Some(&crate::TurnOutcome::Interrupted)
            );
            let last = transcript.blocks().last().unwrap();
            assert_eq!(body_text(last), "interrupted");
            assert_eq!(update.dirty, vec![last.id]);
        }
    }

    #[test]
    fn a_settled_thread_revives_without_an_interruption() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Prompt("done before the restart".into()));
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Completed,
            cost_usd: None,
        }));

        transcript.apply(Input::Revived);

        assert_eq!(
            transcript.turn_outcome(),
            Some(&crate::TurnOutcome::Completed)
        );
        assert!(transcript
            .blocks()
            .iter()
            .all(|block| !matches!(block.body, Body::TurnEnd(_))));
    }

    #[test]
    fn ferrite_can_say_something_of_its_own() {
        let mut transcript = Transcript::default();

        let update = transcript.apply(Input::Notice("send failed: broken pipe".into()));

        let last = transcript.blocks().last().unwrap();
        assert_eq!(update.dirty, vec![last.id]);
        assert!(matches!(last.body, Body::Notice(_)));
        assert_eq!(body_text(last), "send failed: broken pipe");
    }

    #[test]
    fn a_notice_repeated_back_to_back_shows_once() {
        let mut transcript = Transcript::default();
        let failed = || Input::Notice("could not start: the CLI exited".into());

        transcript.apply(failed());
        let repeat = transcript.apply(failed());

        assert!(repeat.dirty.is_empty());
        let notices = |transcript: &Transcript| {
            transcript.blocks().iter().filter(|block| matches!(block.body, Body::Notice(_))).count()
        };
        assert_eq!(notices(&transcript), 1);
        transcript.apply(Input::Notice("send failed: broken pipe".into()));
        transcript.apply(failed());
        assert_eq!(notices(&transcript), 3, "a notice after another says something new");
    }

    #[test]
    fn effort_changes_in_a_row_show_as_the_latest() {
        let effort = |level| Input::Notice(crate::models::effort_notice(Some(level)));
        let notices = |transcript: &Transcript| {
            transcript.blocks().iter().filter_map(|block| match &block.body {
                Body::Notice(line) => Some(line.clone()),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let mut transcript = Transcript::default();
        transcript.apply(effort("medium"));
        transcript.apply(effort("high"));
        let last = transcript.apply(effort("xhigh"));

        assert_eq!(notices(&transcript), ["effort changed to Extra high"]);
        assert_eq!(last.dirty, [transcript.blocks()[0].id], "the line is drawn again");
        transcript.apply(Input::Notice("model changed to Opus 5.6".into()));
        transcript.apply(effort("low"));
        assert_eq!(notices(&transcript).len(), 3, "one after something else is its own line");
    }

    #[test]
    fn a_refused_permission_mode_change_becomes_a_notice() {
        let mut transcript = Transcript::default();
        let refusal = || {
            Input::Event(SessionEvent::ControlRefused {
                control: crate::SessionControl::SetPermissionMode {
                    mode: "plan".into(),
                },
                message: "Plan mode is off in this folder.".into(),
            })
        };

        let first = transcript.apply(refusal());
        assert_eq!(first.dirty.len(), 1);
        let last = transcript.blocks().last().unwrap();
        assert!(matches!(last.body, Body::Notice(_)));
        assert_eq!(body_text(last), "Plan mode is off in this folder.");

        let repeat = transcript.apply(refusal());
        assert!(repeat.dirty.is_empty(), "back-to-back identical refusals dedupe");
    }

    fn reasoning(text: &str, summary_index: u64) -> Input {
        Input::Event(SessionEvent::ReasoningSummaryDelta {
            text: text.into(),
            summary_index,
        })
    }

    #[test]
    fn answering_a_decision_records_it_and_unblocks_the_status() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::DecisionRequested {
            decision: Decision {
                delivery: Default::default(),
                kind: Default::default(),
                policy: Default::default(),
                id: "perm_01".into(),
                tool_use_id: "toolu_01".into(),
                tool_name: "Write".into(),
                description: "ferrite-perm.txt".into(),
                input: serde_json::Value::Null,
                suggestions: vec![],
            },
        }));
        assert_eq!(transcript.status(), Status::Blocked);

        let update = transcript.apply(Input::Answered {
            allowed: true,
            tool_name: "Write".into(),
        });

        // The turn runs again the moment the answer goes out.
        assert_eq!(transcript.status(), Status::Streaming);
        let last = transcript.blocks().last().unwrap();
        assert_eq!(update.dirty, vec![last.id]);
        assert!(matches!(last.body, Body::Meta(_)));
        assert_eq!(body_text(last), "allowed Write");
    }

    #[test]
    fn a_call_the_mode_refused_is_stopped_even_if_the_refusal_comes_first() {
        let state = |refusal_first: bool| {
            let mut t = Transcript::default();
            let start = Input::Event(SessionEvent::ToolStarted {
                id: "w".into(),
                name: "Write".into(),
                input: serde_json::json!({"file_path": "a.txt"}),
            });
            let deny = Input::Event(SessionEvent::ToolDenied { id: "w".into() });
            if refusal_first {
                t.apply(deny);
                t.apply(start);
            } else {
                t.apply(start);
                t.apply(deny);
            }
            t.apply(completed("w", "Permission to use Write has been denied", true));
            t.tool("w").map(|tool| tool.state.clone())
        };
        assert_eq!(state(false), Some(ToolState::Stopped));
        assert_eq!(state(true), Some(ToolState::Stopped));
    }

    #[test]
    fn a_denied_decision_says_so() {
        let mut transcript = Transcript::default();

        transcript.apply(Input::Answered {
            allowed: false,
            tool_name: "Bash".into(),
        });

        assert_eq!(
            body_text(transcript.blocks().last().unwrap()),
            "denied Bash"
        );
    }

    #[test]
    fn a_reasoning_summary_breaks_where_the_provider_broke_it() {
        let mut transcript = Transcript::default();

        transcript.apply(reasoning("Considering ", 0));
        transcript.apply(reasoning("the options.", 0));
        transcript.apply(reasoning("Now checking the tests.", 1));

        assert_eq!(transcript.blocks().len(), 2);
        assert!(matches!(transcript.blocks()[0].body, Body::Thinking(_)));
        assert_eq!(
            body_text(&transcript.blocks()[0]),
            "Considering the options."
        );
        assert_eq!(
            body_text(&transcript.blocks()[1]),
            "Now checking the tests."
        );
    }

    fn native_task(id: &str, subject: &str, status: crate::progress::StepStatus) -> Input {
        Input::Event(SessionEvent::Progress {
            event: crate::progress::ProgressEvent::Task {
                id: id.into(),
                subject: subject.into(),
                status: Some(status),
                deleted: false,
            },
        })
    }

    /// The plan's done and total steps.
    fn counted(transcript: &Transcript) -> (usize, usize) {
        let plan = &transcript.progress().plan;
        let done = plan
            .iter()
            .filter(|step| step.status == crate::progress::StepStatus::Completed)
            .count();
        (done, plan.len())
    }

    #[test]
    fn a_planned_todo_list_is_counted_as_it_is_worked() {
        use crate::progress::StepStatus::*;
        let mut transcript = Transcript::default();
        assert!(!transcript.progress().has_plan);
        for (id, subject) in [("1", "init git"), ("2", "add docs"), ("3", "make dirs")] {
            transcript.apply(native_task(id, subject, Pending));
        }
        transcript.apply(native_task("1", "", Completed));
        assert_eq!(counted(&transcript), (1, 3));
        transcript.apply(native_task("2", "", InProgress));
        assert_eq!(counted(&transcript), (1, 3));
        transcript.apply(native_task("1", "", Completed));
        assert_eq!(counted(&transcript), (1, 3));
    }

    #[test]
    fn the_current_step_is_the_first_unfinished_subject() {
        use crate::progress::StepStatus::*;
        let mut transcript = Transcript::default();
        assert_eq!(transcript.progress().current_step(), None);
        for (id, subject) in [
            ("1", "read the recipe"),
            ("2", "run the suite"),
            ("3", "land the diff"),
        ] {
            transcript.apply(native_task(id, subject, Pending));
        }
        assert_eq!(transcript.progress().current_step(), Some("read the recipe"));
        transcript.apply(native_task("1", "", Completed));
        assert_eq!(transcript.progress().current_step(), Some("run the suite"));
        for id in ["2", "3"] {
            transcript.apply(native_task(id, "", Completed));
        }
        assert_eq!(transcript.progress().current_step(), None);
    }

    #[test]
    fn finished_work_never_outruns_the_plan() {
        use crate::progress::StepStatus::*;
        let mut transcript = Transcript::default();
        transcript.apply(native_task("1", "the only step", Pending));
        for id in ["1", "2", "3"] {
            transcript.apply(native_task(id, "", Completed));
        }
        assert_eq!(counted(&transcript), (1, 1));
    }

    #[test]
    fn token_usage_is_kept_for_the_status_line() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.usage(), None);

        transcript.apply(Input::Event(SessionEvent::TokenUsage {
            total_tokens: 12_400,
            input_tokens: 11_000,
            cached_input_tokens: 8_000,
            output_tokens: 1_400,
            reasoning_output_tokens: 900,
            context_window: Some(200_000),
        }));

        let usage = transcript
            .usage()
            .expect("usage after the provider reports");
        assert_eq!(usage.total_tokens, 12_400);
        assert_eq!(usage.context_window, Some(200_000));
    }

    /// Claude reports its window on `/context` and on some messages, not
    /// on every one: a message that does not name it leaves the window
    /// known, as thread 851's did (`132k / 400k`, then `132k tokens`).
    #[test]
    fn a_report_without_a_window_keeps_the_known_one() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ContextUsage {
            total_tokens: 132_666,
            context_window: Some(400_000),
        }));
        transcript.apply(Input::Event(SessionEvent::TokenUsage {
            total_tokens: 147_148,
            input_tokens: 147_145,
            cached_input_tokens: 146_927,
            output_tokens: 19,
            reasoning_output_tokens: 0,
            context_window: None,
        }));
        assert_eq!(
            transcript.usage(),
            Some(Usage {
                total_tokens: 147_148,
                context_window: Some(400_000),
            })
        );
        transcript.apply(Input::Event(SessionEvent::ContextUsage {
            total_tokens: 150_000,
            context_window: Some(1_000_000),
        }));
        assert_eq!(
            transcript.usage().unwrap().context_window,
            Some(1_000_000),
            "a window reported anew replaces it"
        );
    }

    #[test]
    fn live_rate_limits_are_kept_separately_from_persisted_token_usage() {
        let mut transcript = Transcript::default();
        let limits = RateLimits::from([
            crate::RateLimitWindow::new(crate::LimitWindow::five_hour(), 0.52, Some(11)),
            crate::RateLimitWindow::new(crate::LimitWindow::weekly().of("Opus"), 0.08, Some(22)),
        ]);
        transcript.apply(Input::Event(SessionEvent::RateLimits(limits.clone())));

        assert_eq!(transcript.rate_limits(), &limits);
        assert_eq!(transcript.usage(), None, "limits do not invent token usage");
    }

    #[test]
    fn thinking_never_joins_the_answer() {
        let mut transcript = Transcript::default();

        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "weighing ".into(),
        }));
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "options".into(),
        }));
        transcript.apply(text("Here is the answer"));

        assert_eq!(transcript.blocks().len(), 2);
        assert!(matches!(transcript.blocks()[0].body, Body::Thinking(_)));
        assert_eq!(body_text(&transcript.blocks()[0]), "weighing options");
        assert!(matches!(
            transcript.blocks()[1].body,
            Body::Paragraph { .. }
        ));
    }

    fn thinking(text: &str) -> Input {
        Input::Event(SessionEvent::ThinkingDelta { text: text.into() })
    }

    /// The live status reads a thought's first bold heading, however the
    /// stream splits it: the marks, the words between them, or a heading
    /// arriving late in a long thought.
    #[test]
    fn a_streamed_thought_finds_its_heading_wherever_the_deltas_split() {
        let caption = |deltas: &[&str]| {
            let mut transcript = Transcript::default();
            for delta in deltas {
                transcript.apply(thinking(delta));
            }
            transcript.progress().caption()
        };
        let heading = Some("Planning the fix".to_string());
        assert_eq!(caption(&["**Planning the fix** then more"]), heading);
        assert_eq!(caption(&["*", "*Planning", " the fix*", "* more"]), heading);
        assert_eq!(
            caption(&["no heading yet ", "**Planning the fix**"]),
            heading
        );
        assert_eq!(caption(&["**Planning the fix**", " **Later**"]), heading);
        assert_eq!(
            caption(&["界**", "Planning the fix", "**"]),
            heading,
            "a mark right after a multi-byte character"
        );
        assert_eq!(
            caption(&["***Planning the fix**"]),
            Some("*Planning the fix".into())
        );
        assert_eq!(
            caption(&["** **", " **Later**"]),
            Some("Working".into()),
            "a blank heading names none, and no later one stands in"
        );
        assert_eq!(
            caption(&["an open **mark ", "never closed"]),
            Some("Working".into())
        );
        // A new thought reads its own heading.
        let mut transcript = Transcript::default();
        transcript.apply(thinking("**First**"));
        transcript.apply(text("answer\n\n"));
        transcript.apply(thinking("plain words, ending with **Second**"));
        assert_eq!(transcript.progress().caption(), Some("Second".into()));
    }

    /// Claude streams a thought in thousands of small deltas. Each delta
    /// must cost what it adds, not a re-read of the whole thought so far.
    #[test]
    fn a_long_thought_streams_in_time_linear_in_its_length() {
        let mut transcript = Transcript::default();
        let delta = format!("{} ", "w".repeat(127));
        let started = std::time::Instant::now();
        for _ in 0..16_000 {
            transcript.apply(thinking(&delta));
        }
        transcript.apply(thinking("**Heading at last**"));
        let elapsed = started.elapsed();
        assert_eq!(
            transcript.progress().caption(),
            Some("Heading at last".into())
        );
        assert!(
            elapsed < std::time::Duration::from_millis(1500),
            "a 2 MB thought in 16,000 deltas took {elapsed:?}"
        );
    }

    /// An answer streams the same way: one long paragraph, styled as it
    /// goes, costs each delta what it adds. It folds to the Block the whole
    /// text folds to at once.
    #[test]
    fn a_long_paragraph_streams_in_time_linear_in_its_length() {
        let mut transcript = Transcript::default();
        let delta = format!("{} `c` **b** [l](u) ", "w".repeat(108));
        let budget = std::time::Duration::from_millis(1500);
        let started = std::time::Instant::now();
        for sent in 1..=8_000 {
            transcript.apply(text(&delta));
            assert!(
                started.elapsed() < budget,
                "{sent} deltas of one paragraph took {:?}",
                started.elapsed()
            );
        }
        let mut whole = Transcript::default();
        whole.apply(text(&delta.repeat(8_000)));
        assert_eq!(transcript.blocks().len(), 1);
        assert_eq!(transcript.blocks()[0].body, whole.blocks()[0].body);
        assert_eq!(transcript.blocks()[0].markdown, whole.blocks()[0].markdown);
    }

    /// A long fenced block streams the same way: each delta costs what it
    /// adds, and the block folds to what the whole text folds to, open and
    /// closed.
    #[test]
    fn a_long_code_block_streams_in_time_linear_in_its_length() {
        let mut transcript = Transcript::default();
        transcript.apply(text("```rust\n"));
        let delta = format!(
            "    let w = {}; // `c` **b**\n{} ",
            "w".repeat(60),
            "w".repeat(40)
        );
        let budget = std::time::Duration::from_millis(1500);
        let started = std::time::Instant::now();
        for sent in 1..=8_000 {
            transcript.apply(text(&delta));
            assert!(
                started.elapsed() < budget,
                "{sent} deltas of one code block took {:?}",
                started.elapsed()
            );
        }
        let fold = |t: &Transcript| -> Vec<(Body, Option<String>)> {
            t.blocks()
                .iter()
                .map(|b| (b.body.clone(), b.markdown.clone()))
                .collect()
        };
        let mut whole = Transcript::default();
        whole.apply(text(&format!("```rust\n{}", delta.repeat(8_000))));
        assert_eq!(fold(&transcript), fold(&whole));
        transcript.apply(text("\n```\nafter"));
        whole.apply(text("\n```\nafter"));
        assert_eq!(fold(&transcript), fold(&whole));
    }

    /// A marker that never closes — a lone backtick, `**`, an index's `[` —
    /// does not hold the rest of its paragraph to be read again on every
    /// delta.
    #[test]
    fn a_marker_that_never_closes_streams_in_time_linear_in_its_length() {
        for opener in ["a lone ` tick", "a lone ** star", "array[i] reads"] {
            let mut transcript = Transcript::default();
            transcript.apply(text(opener));
            let delta = format!(" {}", "w".repeat(125));
            let budget = std::time::Duration::from_millis(1500);
            let started = std::time::Instant::now();
            for sent in 1..=8_000 {
                transcript.apply(text(&delta));
                assert!(
                    started.elapsed() < budget,
                    "{sent} deltas after {opener:?} took {:?}",
                    started.elapsed()
                );
            }
            let mut whole = Transcript::default();
            whole.apply(text(&format!("{opener}{}", delta.repeat(8_000))));
            assert_eq!(transcript.blocks()[0].body, whole.blocks()[0].body);
        }
    }

    /// Nor do markers back to back, one space between them: the space is
    /// where the prose before them settles.
    #[test]
    fn markers_back_to_back_stream_in_time_linear_in_their_length() {
        for delta in ["`a` ", "**b** ", "[l](u) "] {
            let mut transcript = Transcript::default();
            let budget = std::time::Duration::from_millis(1500);
            let started = std::time::Instant::now();
            for sent in 1..=8_000 {
                transcript.apply(text(delta));
                assert!(
                    started.elapsed() < budget,
                    "{sent} deltas of {delta:?} took {:?}",
                    started.elapsed()
                );
            }
            let mut whole = Transcript::default();
            whole.apply(text(&delta.repeat(8_000)));
            assert_eq!(transcript.blocks()[0].body, whole.blocks()[0].body);
        }
    }

    /// A link however long its target — a signed URL, a data URL — is a
    /// link, and streams like the rest.
    #[test]
    fn a_link_with_a_long_url_streams_in_time_linear_in_its_length() {
        let link = format!("see [the file](https://x.y/{}) and ", "u".repeat(4096));
        let mut transcript = Transcript::default();
        let budget = std::time::Duration::from_millis(1500);
        let started = std::time::Instant::now();
        for (sent, delta) in link.repeat(100).as_bytes().chunks(32).enumerate() {
            transcript.apply(text(std::str::from_utf8(delta).unwrap()));
            assert!(
                started.elapsed() < budget,
                "{sent} deltas of long links took {:?}",
                started.elapsed()
            );
        }
        let mut whole = Transcript::default();
        whole.apply(text(&link.repeat(100)));
        assert_eq!(transcript.blocks()[0].body, whole.blocks()[0].body);
        let Body::Paragraph { spans } = &transcript.blocks()[0].body else {
            panic!("a paragraph");
        };
        let links: Vec<_> = spans
            .iter()
            .filter(|span| span.style == Style::Link)
            .collect();
        assert_eq!(links.len(), 100);
        assert!(links.iter().all(|span| span.text == "the file"));
    }

    /// However the provider splits an answer, every delta leaves the Blocks
    /// the text so far folds to in one piece: markers that close late, or
    /// never; sections that open as one kind and turn out another.
    #[test]
    fn an_answer_folds_the_same_however_its_deltas_split() {
        let answers = [
            "plain words that run on and on without a mark",
            "a `code` span, **bold `with code` inside**, and [a link](https://x.y) end",
            "an unclosed `tick runs on and on, then closes` later",
            "an unclosed **star runs on and on, then closes** later",
            "a [bracket runs on and on](then a target) later",
            "array[i] and [x] then words then ](late) closes it",
            "a``b and ****, then *one* star, ** spaced ** and `` `` done",
            "line one\nline two `spans\nlines` **and\nbold** too\n\nnext paragraph",
            "  leading spaces\n\n# A heading `x`\n- a bullet **b**\n* star bullet\n## \nafter",
            "```rust\nfn main() {}\n\n```\nprose after code\n```\nopen code",
            "caf\u{e9} \u{1f600} [\u{e9}](u) **\u{e9}** `\u{e9}` \u{e9}",
            "trailing spaces   \n  \n\n\n- \n-x\n#x\n``\n```",
            "crlf\r\nline\r\n\r\npara",
            "a lone * then *more* and [a] [b](c) `d` **e `f** g` h [i](j k",
            "```rust\nfn a() {}\r\n    indented\r\n\r\n\nlast\r``\nmore `x`\n``` \nafter",
            "```\n\n\nx\n\r\n```",
            "`a` `b` **c** **d** [e](f) [g](h)`i` j `k`l ``m`` *n*`o`",
        ];
        // Markers whose closer comes far on, or never, with more markers
        // waiting between: each closes however far it has to look.
        let far = "w ".repeat(700);
        let long = "w".repeat(1500);
        let edges = [
            format!("a lone ` tick {far} then `x` y"),
            format!("a lone ** star {far} then **b** y"),
            format!("array[i] {far} then [l](u) and ](late) y"),
            format!("a ` b **c** {far} d"),
            format!("a ` b {far} **c `d` [e {far} f` g** h"),
            format!("`{long}` then `x` done"),
            format!("**{long}** then **b** done"),
            format!("[l](https://x.y/{long}) then [m](u) done"),
            format!("[{far}](u) a [](x) [b [c {far} ](d) e) f"),
        ];
        for answer in answers
            .iter()
            .copied()
            .chain(edges.iter().map(String::as_str))
        {
            let chars: Vec<char> = answer.chars().collect();
            for size in [1, 2, 3, 5, 8, 13] {
                let mut transcript = Transcript::default();
                let mut sent = String::new();
                for chunk in chars.chunks(size) {
                    let chunk: String = chunk.iter().collect();
                    sent.push_str(&chunk);
                    transcript.apply(text(&chunk));
                    let mut whole = Transcript::default();
                    whole.apply(text(&sent));
                    let fold = |t: &Transcript| -> Vec<(Body, Option<String>)> {
                        t.blocks()
                            .iter()
                            .map(|b| (b.body.clone(), b.markdown.clone()))
                            .collect()
                    };
                    assert_eq!(fold(&transcript), fold(&whole), "{sent:?} in {size}s");
                }
            }
        }
    }

    /// The working line's clock runs from the prompt to the turn's end,
    /// and its token count sums the turn's messages whether the provider
    /// reports each message's own count or a running total.
    #[test]
    fn a_turn_has_a_clock_and_a_token_count() {
        let mut transcript = Transcript::new(std::sync::Arc::new(Unhighlighted));
        assert_eq!(transcript.turn_elapsed(), None);
        transcript.apply(Input::Prompt("go".into()));
        assert!(transcript.turn_elapsed().is_some());
        let usage = |output| {
            Input::Event(SessionEvent::TokenUsage {
                total_tokens: 100,
                input_tokens: 90,
                cached_input_tokens: 0,
                output_tokens: output,
                reasoning_output_tokens: 0,
                context_window: None,
            })
        };
        // A running total: 10, then 25 — the turn has 25.
        transcript.apply(usage(10));
        transcript.apply(usage(25));
        assert_eq!(transcript.turn_output_tokens(), 25);
        // A new message's own count of 8 — the turn has 33.
        transcript.apply(usage(8));
        assert_eq!(transcript.turn_output_tokens(), 33);
        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Completed,
            cost_usd: None,
        }));
        assert_eq!(transcript.turn_elapsed(), None);
        assert_eq!(
            transcript.turn_output_tokens(),
            33,
            "the count outlives the turn"
        );
        transcript.apply(Input::Prompt("again".into()));
        assert_eq!(
            transcript.turn_output_tokens(),
            0,
            "a new turn starts at nothing"
        );

        // A revived Thread mid-turn: no prompt in the window, but the
        // first streamed word starts the clock.
        let mut revived = Transcript::new(std::sync::Arc::new(Unhighlighted));
        revived.apply(Input::Event(SessionEvent::TextDelta { text: "…".into() }));
        assert!(revived.turn_elapsed().is_some());
    }

    /// Bold that wraps inline code stays bold on both sides of it, and a
    /// `**` inside code never opens bold.
    #[test]
    fn bold_may_wrap_inline_code() {
        assert_eq!(
            spans("1. **Drop the `// MARK:` lines** in X."),
            vec![
                Span {
                    text: "1. ".into(),
                    style: Style::Plain
                },
                Span {
                    text: "Drop the ".into(),
                    style: Style::Bold
                },
                Span {
                    text: "// MARK:".into(),
                    style: Style::Code
                },
                Span {
                    text: " lines".into(),
                    style: Style::Bold
                },
                Span {
                    text: " in X.".into(),
                    style: Style::Plain
                },
            ]
        );
        assert_eq!(
            spans("use `**kwargs` here"),
            vec![
                Span {
                    text: "use ".into(),
                    style: Style::Plain
                },
                Span {
                    text: "**kwargs".into(),
                    style: Style::Code
                },
                Span {
                    text: " here".into(),
                    style: Style::Plain
                },
            ]
        );
    }

    /// Claude's redacted thinking arrives as empty deltas — one per
    /// signature-only block. They must not become Blocks: a run of tool
    /// calls with a blank paragraph between each read as gaps.
    #[test]
    fn an_empty_thinking_delta_makes_no_block() {
        let mut transcript = Transcript::new(std::sync::Arc::new(Unhighlighted));
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: String::new(),
        }));
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: String::new(),
        }));
        assert!(transcript.blocks().is_empty());
        assert_eq!(transcript.status(), Status::Streaming);
        transcript.apply(Input::Event(SessionEvent::ThinkingDelta {
            text: "now words".into(),
        }));
        assert_eq!(transcript.blocks().len(), 1);
    }

    #[test]
    fn an_overlong_transcript_drops_its_oldest_blocks_and_says_which() {
        let mut transcript = Transcript::with_capacity(std::sync::Arc::new(Unhighlighted), 2);
        transcript.apply(text("one\n\ntwo\n\n"));
        let oldest = transcript.blocks()[0].id;
        assert_eq!(transcript.blocks().len(), 2);

        let update = transcript.apply(text("three\n\n"));

        assert_eq!(update.evicted, vec![oldest]);
        assert_eq!(transcript.blocks().len(), 2);
        assert_eq!(body_text(&transcript.blocks()[0]), "two");
    }

    /// The long-history boundary (transcript-002): a Thread past
    /// `DEFAULT_CAPACITY` blocks drops its oldest, and the Transcript says
    /// so, for the pane to show where the kept history starts.
    #[test]
    fn a_history_past_the_cap_records_that_its_start_was_dropped() {
        let mut transcript = Transcript::default();
        assert!(!transcript.earlier_dropped());
        let mut evicted = 0;
        for n in 0..DEFAULT_CAPACITY {
            evicted += transcript
                .apply(Input::Prompt(format!("question {n}")))
                .evicted
                .len();
        }
        assert_eq!(evicted, 0);
        assert!(!transcript.earlier_dropped(), "everything still fits");

        for n in DEFAULT_CAPACITY..DEFAULT_CAPACITY + 100 {
            evicted += transcript
                .apply(Input::Prompt(format!("question {n}")))
                .evicted
                .len();
        }
        assert_eq!(transcript.blocks().len(), DEFAULT_CAPACITY);
        assert_eq!(evicted, 100);
        assert_eq!(body_text(&transcript.blocks()[0]), "question 100");
        assert!(transcript.earlier_dropped());
    }

    /// The memory claim behind a cockpit left running all day: a Thread that
    /// never stops talking stops growing, and says which Blocks it dropped.
    #[test]
    fn a_thread_that_streams_forever_stops_growing() {
        let mut transcript = Transcript::with_capacity(std::sync::Arc::new(Unhighlighted), 50);
        let mut evicted = 0;

        for n in 0..500 {
            let update = transcript.apply(text(&format!("paragraph {n}\n\n")));
            evicted += update.evicted.len();
        }

        assert_eq!(transcript.blocks().len(), 50, "the cap is the whole point");
        assert_eq!(evicted, 450, "and every drop was reported, not silent");
        // What is left is the newest end of the Thread, not the oldest.
        assert_eq!(
            body_text(transcript.blocks().last().unwrap()),
            "paragraph 499"
        );
    }

    #[test]
    fn a_turn_ending_marks_a_boundary_and_streaming_text_does_not() {
        let mut transcript = Transcript::default();

        let streaming = transcript.apply(text("still going"));
        assert_eq!(streaming.boundary, None);

        let ended = transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Completed,
            cost_usd: Some(0.01),
        }));

        assert_eq!(ended.boundary, Some(Boundary::TurnEnded));
    }

    #[test]
    fn a_file_edit_settles_its_row_into_a_diff_card_with_counts() {
        let mut transcript = Transcript::default();
        transcript.apply(started(
            "toolu_1",
            "Edit",
            serde_json::json!({ "file_path": "/workspace/x.txt" }),
        ));
        let row = transcript.blocks()[0].id;

        let update = transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "toolu_1".into(),
            output: "applied".into(),
            is_error: false,
            result: crate::ToolResult::FileEdit {
                path: "/workspace/x.txt".into(),
                hunks: vec![crate::Hunk {
                    old_start: 1,
                    old_lines: 3,
                    new_start: 1,
                    new_lines: 3,
                    lines: vec![
                        " alpha".into(),
                        "-bravo".into(),
                        "+delta".into(),
                        " charlie".into(),
                    ],
                    section: None,
                }],
            },
        }));

        assert_eq!(update.dirty, vec![row]);
        match &transcript.blocks()[0].body {
            Body::Tool(tool) => {
                let diff = tool.diffs.first().expect("an edit carries a diff card");
                assert_eq!(diff.path, "/workspace/x.txt");
                assert_eq!((diff.added, diff.removed), (1, 1));
                assert_eq!(diff.hunks.len(), 1);
            }
            other => panic!("expected a tool row, got {other:?}"),
        }
    }

    #[test]
    fn a_settled_tool_retains_exact_bounded_output_on_its_stable_row() {
        let mut transcript = Transcript::default();
        transcript.apply(started("before", "Read", serde_json::Value::Null));
        transcript.apply(started("toolu_1", "Edit", serde_json::Value::Null));
        let row = transcript.blocks()[1].id;
        transcript.apply(Input::Notice("later tail block".into()));
        let output = format!("first line\n{}éTAIL", "x".repeat(65_524));

        let update = transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "toolu_1".into(),
            output: output.clone(),
            is_error: false,
            result: crate::ToolResult::FileEdit {
                path: "/workspace/x.txt".into(),
                hunks: vec![crate::Hunk {
                    old_start: 1,
                    old_lines: 1,
                    new_start: 1,
                    new_lines: 1,
                    lines: vec!["-old".into(), "+new".into()],
                    section: None,
                }],
            },
        }));

        assert_eq!(update.dirty, vec![row]);
        let Body::Tool(tool) = &transcript.blocks()[1].body else {
            panic!("expected the settled tool row")
        };
        assert_eq!(tool.result_line.as_deref(), Some("first line"));
        let retained = tool.output.as_ref().expect("non-blank output is retained");
        assert_eq!(retained.text.as_bytes(), &output.as_bytes()[..65_535]);
        assert!(retained.text.is_char_boundary(retained.text.len()));
        assert_eq!(retained.omitted_bytes, output.len() - retained.text.len());
        let diff = tool.diffs.first().expect("structured diff stays folded");
        assert_eq!((diff.added, diff.removed), (1, 1));

        let failure = transcript.apply(completed("toolu_1", "line one\nline two", true));
        assert_eq!(failure.dirty, vec![row]);
        let Body::Tool(tool) = &transcript.blocks()[1].body else {
            panic!("expected the same tool row")
        };
        assert!(
            matches!(&tool.state, ToolState::Failed(message) if message == "line one\nline two")
        );
        assert_eq!(tool.result_line, None);
        assert_eq!(
            tool.output.as_ref().map(|output| output.text.as_str()),
            Some("line one\nline two")
        );
    }

    /// DirectionDense's `⎿` continuation: a settled tool keeps the first
    /// line of its output, trimmed to a row — folded here, never parsed by
    /// the Pane (#22).
    #[test]
    fn a_tool_result_keeps_its_first_line_for_the_continuation_row() {
        let mut transcript = Transcript::default();
        transcript.apply(started("toolu_1", "Bash", serde_json::Value::Null));

        transcript.apply(completed(
            "toolu_1",
            "\n  \nexit 0 · 3.1s\nand 400 more lines nobody keeps",
            false,
        ));

        let Body::Tool(tool) = &transcript.blocks()[0].body else {
            panic!("expected a tool row")
        };
        assert_eq!(
            tool.result_line.as_deref(),
            Some("exit 0 · 3.1s"),
            "the first non-blank line, without the rest"
        );

        // A line longer than a narrow row stays whole: the row cuts it by
        // width, not this fold.
        let mut wide = Transcript::default();
        wide.apply(started("toolu_3", "Bash", serde_json::Value::Null));
        wide.apply(completed("toolu_3", &"y".repeat(150), false));
        let Body::Tool(tool) = &wide.blocks()[0].body else {
            panic!("expected a tool row")
        };
        assert_eq!(tool.result_line.as_deref(), Some("y".repeat(150).as_str()));

        // Only a line past what any row can show is cut, marked.
        let mut long = Transcript::default();
        long.apply(started("toolu_2", "Bash", serde_json::Value::Null));
        long.apply(completed("toolu_2", &"x".repeat(500), false));
        let Body::Tool(tool) = &long.blocks()[0].body else {
            panic!("expected a tool row")
        };
        let line = tool.result_line.as_deref().unwrap();
        assert_eq!(line.chars().count(), RESULT_CHARS + 1);
        assert!(line.ends_with('…'));
    }

    /// The other halves of the fold: whitespace-only output keeps nothing,
    /// and a failure keeps its message in the state, not a second copy here.
    #[test]
    fn blank_or_failed_output_leaves_no_continuation_row() {
        let mut blank = Transcript::default();
        blank.apply(started("toolu_1", "Read", serde_json::Value::Null));
        blank.apply(completed("toolu_1", "  \n \n", false));
        let Body::Tool(tool) = &blank.blocks()[0].body else {
            panic!("expected a tool row")
        };
        assert_eq!(tool.result_line, None);
        assert_eq!(tool.output, None);

        let mut failed = Transcript::default();
        failed.apply(started("toolu_2", "Bash", serde_json::Value::Null));
        failed.apply(completed("toolu_2", "boom", true));
        let Body::Tool(tool) = &failed.blocks()[0].body else {
            panic!("expected a tool row")
        };
        assert_eq!(tool.result_line, None);
        assert!(matches!(&tool.state, ToolState::Failed(m) if m == "boom"));
    }

    #[test]
    fn a_failed_tool_carries_its_error_trimmed_to_a_row() {
        let mut transcript = Transcript::default();
        transcript.apply(started("toolu_1", "Bash", serde_json::Value::Null));

        transcript.apply(completed("toolu_1", &"x".repeat(500), true));

        let Body::Tool(tool) = &transcript.blocks()[0].body else {
            panic!("expected a tool row")
        };
        let ToolState::Failed(message) = &tool.state else {
            panic!("expected a failure, got {:?}", tool.state)
        };
        assert_eq!(message.chars().count(), 201);
        assert!(message.ends_with('…'));
    }

    #[test]
    fn an_interrupted_turn_says_so_and_carries_no_cost() {
        let mut transcript = Transcript::default();
        transcript.apply(text("half a thou"));

        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Interrupted,
            cost_usd: None,
        }));

        assert_eq!(transcript.status(), Status::Idle);
        assert_eq!(transcript.last_cost(), None);
        let last = transcript.blocks().last().unwrap();
        assert!(matches!(
            &last.body,
            Body::TurnEnd(TurnEnd {
                outcome: crate::TurnOutcome::Interrupted,
                ..
            })
        ));
        // No observation timed it here, so the row claims no elapsed.
        assert_eq!(body_text(last), "interrupted");
    }

    #[test]
    fn a_failed_turn_surfaces_the_providers_message() {
        let mut transcript = Transcript::default();

        transcript.apply(Input::Event(SessionEvent::TurnEnded {
            outcome: crate::TurnOutcome::Error("model overloaded".into()),
            cost_usd: None,
        }));

        assert_eq!(transcript.status(), Status::Idle);
        let last = transcript.blocks().last().unwrap();
        assert!(matches!(
            &last.body,
            Body::TurnEnd(TurnEnd {
                outcome: crate::TurnOutcome::Error(_),
                ..
            })
        ));
        assert_eq!(body_text(last), "failed · model overloaded");
    }

    #[test]
    fn an_observation_times_the_interrupted_or_failed_turn_it_follows() {
        for (outcome, said) in [
            (crate::TurnOutcome::Interrupted, "You stopped after 4.1s"),
            (
                crate::TurnOutcome::Error("model overloaded".into()),
                "failed · 4.1s · model overloaded",
            ),
            (crate::TurnOutcome::Completed, "4s"),
        ] {
            let mut transcript = Transcript::default();
            transcript.apply(Input::Prompt("go".into()));
            transcript.apply(Input::Event(SessionEvent::TurnEnded {
                outcome,
                cost_usd: None,
            }));
            let rows = transcript.blocks().len();
            let update = transcript.apply(Input::CompletionObservation {
                elapsed_ms: 4_100,
                completed_at: "8:53 pm".into(),
                input_tokens: None,
                output_tokens: None,
                account: None,
            });
            let ends: Vec<_> = transcript
                .blocks()
                .iter()
                .filter(|block| matches!(block.body, Body::TurnEnd(_)))
                .collect();
            assert_eq!(ends.len(), 1, "one row per turn end, never two");
            assert_eq!(body_text(ends[0]), said);
            assert_eq!(update.dirty, vec![ends[0].id]);
            assert!(transcript.blocks().len() <= rows + 1);
        }
    }

    #[test]
    fn a_sub_second_turn_worked_for_under_a_second() {
        let end = TurnEnd {
            outcome: crate::TurnOutcome::Completed,
            elapsed_ms: Some(400),
            completed_at: Some("8:53 pm".into()),
            input_tokens: None,
            output_tokens: None,
        };
        assert_eq!(end.text(), "<1s");
        let end = TurnEnd {
            elapsed_ms: Some(18_900),
            completed_at: None,
            ..end
        };
        assert_eq!(end.text(), "18s");
    }

    #[test]
    fn prompting_a_closed_or_blocked_session_never_shows_streaming() {
        let mut closed = Transcript::default();
        closed.apply(Input::Event(SessionEvent::Closed {
            reason: "claude CLI exited".into(),
        }));
        closed.apply(Input::Prompt("anyone there?".into()));
        assert_eq!(closed.status(), Status::Closed);

        let mut blocked = Transcript::default();
        blocked.apply(Input::Event(SessionEvent::DecisionRequested {
            decision: Decision {
                delivery: Default::default(),
                kind: Default::default(),
                policy: Default::default(),
                id: "perm_01".into(),
                tool_use_id: "toolu_01".into(),
                tool_name: "Write".into(),
                description: "ferrite-perm.txt".into(),
                input: serde_json::Value::Null,
                suggestions: vec![],
            },
        }));
        blocked.apply(Input::Prompt("go ahead".into()));
        // The Decision is still what the Session waits on, not this prompt.
        assert_eq!(blocked.status(), Status::Blocked);
    }

    #[test]
    fn a_rust_fence_comes_back_highlighted_through_the_apply_path() {
        let (lexer, answers) = Lexer::new();
        let mut transcript = Transcript::new(std::sync::Arc::new(lexer));

        transcript.apply(text("```rust\nfn main() { let x = 1; }\n```\n\n"));

        // The lexer answered on its own channel; a pump feeds that back in.
        let answer = answers.try_recv().expect("the lexer answered");
        let update = transcript.apply(answer);

        let code = transcript
            .blocks()
            .iter()
            .find(|block| matches!(block.body, Body::Code { .. }))
            .expect("a code block");
        assert_eq!(update.dirty, vec![code.id]);
        let Body::Code { tokens, .. } = &code.body else {
            unreachable!()
        };
        let tokens = tokens.as_deref().expect("tokens for a settled fence");
        assert!(
            tokens
                .iter()
                .any(|token| token.class == Class::Keyword && token.text == "fn"),
            "no keyword in {tokens:?}"
        );
        // The Pane maps tokens onto the source by length, so they must cover it.
        let covered: String = tokens.iter().map(|token| token.text.as_str()).collect();
        assert_eq!(covered, "fn main() { let x = 1; }");
    }

    #[derive(Default)]
    struct Recorder {
        seen: std::sync::Mutex<Vec<HighlightRequest>>,
    }

    impl Highlighter for Recorder {
        fn request(&self, request: HighlightRequest) {
            self.seen.lock().unwrap().push(request);
        }
    }

    #[test]
    fn a_settled_code_block_is_highlighted_through_the_same_apply_path() {
        let recorder = std::sync::Arc::new(Recorder::default());
        let mut transcript = Transcript::new(recorder.clone());

        transcript.apply(text("```rust\nfn main() {}\n```\nafter"));

        // The module asked the injected highlighter — it never highlights itself.
        let asked = recorder.seen.lock().unwrap().clone();
        let code = transcript.blocks()[0].id;
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].block, code);
        assert_eq!(asked[0].language.as_deref(), Some("rust"));
        assert_eq!(asked[0].source, "fn main() {}");

        // The answer arrives later, as an input like any other.
        let update = transcript.apply(Input::Highlighted {
            block: code,
            tokens: vec![Token {
                text: "fn".into(),
                class: Class::Keyword,
            }],
        });

        assert_eq!(update.dirty, vec![code]);
        match &transcript.blocks()[0].body {
            Body::Code { tokens, .. } => {
                assert_eq!(tokens.as_deref().unwrap()[0].class, Class::Keyword)
            }
            other => panic!("expected code, got {other:?}"),
        }
    }

    mod visuals {
        use super::super::*;
        use crate::visual::{Status as Shown, CLAUDE_NAME, CODEX_NAME};
        use serde_json::json;

        fn draft(t: &mut Transcript, id: &str, input: serde_json::Value) -> Update {
            t.apply(Input::Event(SessionEvent::ToolDraft {
                id: id.into(),
                name: CLAUDE_NAME.into(),
                input,
            }))
        }

        fn start(t: &mut Transcript, id: &str, input: serde_json::Value) -> Update {
            t.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: CLAUDE_NAME.into(),
                input,
            }))
        }

        fn complete(t: &mut Transcript, id: &str, output: &str, is_error: bool) -> Update {
            t.apply(Input::Event(SessionEvent::ToolCompleted {
                id: id.into(),
                output: output.into(),
                is_error,
                result: ToolResult::Opaque,
            }))
        }

        fn visuals(t: &Transcript) -> Vec<(BlockId, crate::visual::Visual)> {
            t.blocks()
                .iter()
                .filter_map(|block| match &block.body {
                    Body::Visual(visual) => Some((block.id, visual.clone())),
                    _ => None,
                })
                .collect()
        }

        #[test]
        fn a_read_picture_marks_its_row_and_keeps_no_output() {
            let mut t = Transcript::default();
            t.apply(Input::Prompt("look".into()));
            t.apply(Input::Event(SessionEvent::ToolStarted {
                id: "r1".into(),
                name: "Read".into(),
                input: json!({"file_path": "/work/icon.png"}),
            }));
            let update = t.apply(Input::Event(SessionEvent::ToolCompleted {
                id: "r1".into(),
                output: "[image]".into(),
                is_error: false,
                result: ToolResult::Image,
            }));
            let tool = t.tool("r1").unwrap();
            assert!(tool.image);
            assert_eq!(tool.state, ToolState::Ok);
            assert_eq!(tool.output, None);
            assert_eq!(tool.result_line, None);
            assert_eq!(update.dirty.len(), 1, "one row, once");
        }

        #[test]
        fn a_stopped_turn_marks_the_calls_it_cut_off_as_stopped() {
            let mut t = Transcript::default();
            t.apply(Input::Prompt("run it".into()));
            t.apply(Input::Event(SessionEvent::ToolStarted {
                id: "c1".into(),
                name: "Bash".into(),
                input: json!({"command": "sleep 30"}),
            }));
            t.apply(Input::Event(SessionEvent::TurnEnded {
                outcome: TurnOutcome::Interrupted,
                cost_usd: None,
            }));
            assert_eq!(t.tool("c1").unwrap().state, ToolState::Stopped);
        }

        #[test]
        fn a_denied_call_stays_stopped_when_its_refusal_arrives() {
            let mut t = Transcript::default();
            t.apply(Input::Prompt("run it".into()));
            t.apply(Input::Event(SessionEvent::ToolStarted {
                id: "c1".into(),
                name: "Bash".into(),
                input: json!({"command": "rm -rf build"}),
            }));
            t.apply(Input::Answered {
                allowed: false,
                tool_name: "Bash".into(),
            });
            assert_eq!(t.tool("c1").unwrap().state, ToolState::Stopped);
            t.apply(Input::Event(SessionEvent::ToolCompleted {
                id: "c1".into(),
                output: "denied".into(),
                is_error: true,
                result: ToolResult::Opaque,
            }));
            let tool = t.tool("c1").unwrap();
            assert_eq!(tool.state, ToolState::Stopped);
            assert_eq!(tool.output, None, "a refusal has nothing to show");
        }

        #[test]
        fn a_failed_read_draws_no_picture() {
            let mut t = Transcript::default();
            t.apply(Input::Prompt("look".into()));
            t.apply(Input::Event(SessionEvent::ToolStarted {
                id: "r1".into(),
                name: "Read".into(),
                input: json!({"file_path": "/work/gone.png"}),
            }));
            t.apply(Input::Event(SessionEvent::ToolCompleted {
                id: "r1".into(),
                output: "File does not exist.".into(),
                is_error: true,
                result: ToolResult::Image,
            }));
            assert!(!t.tool("r1").unwrap().image);
        }

        #[test]
        fn a_visual_draws_checks_and_shows_in_one_row() {
            let mut t = Transcript::default();
            t.apply(Input::Prompt("show me".into()));
            let first = draft(&mut t, "v1", json!({"title": "Sal"}));
            let [(row, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(first.dirty, vec![row]);
            assert_eq!(visual.status, Shown::Drawing);
            assert_eq!(visual.title, "Sal");

            let grown = draft(&mut t, "v1", json!({"title": "Sales", "html": "<p>"}));
            assert_eq!(grown.dirty, vec![row]);
            let again = draft(&mut t, "v1", json!({"title": "Sales", "html": "<p>"}));
            assert!(again.dirty.is_empty(), "an unchanged draft changes nothing");

            let full = json!({"title": "Sales", "caption": "Q3", "html": "<p>done</p>"});
            assert_eq!(start(&mut t, "v1", full.clone()).dirty, vec![row]);
            let [(_, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(visual.status, Shown::Checking);
            assert_eq!(visual.caption.as_deref(), Some("Q3"));
            assert_eq!(visual.html, "<p>done</p>");

            assert_eq!(
                complete(&mut t, "v1", "Shown.\n[image]", false).dirty,
                vec![row]
            );
            // A completed message repeating the call draws nothing back.
            assert!(start(&mut t, "v1", full).dirty.is_empty());
            let [(_, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(visual.status, Shown::Shown);
            assert!(
                !t.blocks()
                    .iter()
                    .any(|block| matches!(block.body, Body::Tool(_))),
                "never a tool row as well"
            );
        }

        #[test]
        fn a_codex_call_arrives_whole_and_starts_checking() {
            let mut t = Transcript::default();
            t.apply(Input::Event(SessionEvent::ToolStarted {
                id: "call_1".into(),
                name: CODEX_NAME.into(),
                input: json!({"title": "Map", "html": "<svg/>"}),
            }));
            let [(_, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(visual.status, Shown::Checking);
            assert_eq!(visual.id, "call_1");
        }

        #[test]
        fn a_failed_call_says_why() {
            let mut t = Transcript::default();
            start(&mut t, "v1", json!({"title": "T", "html": "<p>"}));
            complete(
                &mut t,
                "v1",
                "The visual could not be rendered: engine crashed",
                true,
            );
            let [(_, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(
                visual.status,
                Shown::Failed("The visual could not be rendered: engine crashed".into())
            );
        }

        #[test]
        fn a_shown_replacement_folds_the_previous_visual_away() {
            let mut t = Transcript::default();
            start(&mut t, "v1", json!({"title": "A", "html": "<p>1</p>"}));
            complete(&mut t, "v1", "ok", false);
            start(&mut t, "other", json!({"title": "B", "html": "<p>b</p>"}));
            complete(&mut t, "other", "ok", false);
            // A replacement that fails replaces nothing.
            start(
                &mut t,
                "v2",
                json!({"title": "B2", "html": "<p>", "replace": true}),
            );
            complete(&mut t, "v2", "bad", true);
            assert!(visuals(&t).iter().all(|(_, visual)| !visual.replaced));
            // One that shows replaces the visual before it, not older ones.
            start(
                &mut t,
                "v3",
                json!({"title": "B3", "html": "<p>3</p>", "replace": true}),
            );
            let update = complete(&mut t, "v3", "ok", false);
            let rows = visuals(&t);
            let replaced: Vec<&str> = rows
                .iter()
                .filter(|(_, visual)| visual.replaced)
                .map(|(_, visual)| visual.id.as_str())
                .collect();
            assert_eq!(replaced, vec!["v2"]);
            assert_eq!(update.dirty.len(), 2, "the new row and the one it replaced");
            // The next replacement skips what is already replaced.
            start(
                &mut t,
                "v4",
                json!({"title": "B4", "html": "<p>4</p>", "replace": true}),
            );
            complete(&mut t, "v4", "ok", false);
            let replaced: Vec<String> = visuals(&t)
                .into_iter()
                .filter(|(_, visual)| visual.replaced)
                .map(|(_, visual)| visual.id)
                .collect();
            assert_eq!(replaced, vec!["v2".to_string(), "v3".to_string()]);
        }

        #[test]
        fn a_result_said_again_replaces_no_second_visual() {
            let mut t = Transcript::default();
            for (id, replace) in [("v1", false), ("v2", false), ("v3", true)] {
                start(&mut t, id, json!({"title": "A", "html": "<p>", "replace": replace}));
                complete(&mut t, id, "ok", false);
            }
            complete(&mut t, "v3", "ok", false);
            let rows = visuals(&t);
            let replaced: Vec<bool> = rows.iter().map(|(_, visual)| visual.replaced).collect();
            assert_eq!(replaced, [false, true, false]);
        }

        #[test]
        fn a_turn_that_ends_first_leaves_the_visual_failed() {
            let mut t = Transcript::default();
            draft(&mut t, "v1", json!({"title": "T", "html": "<p"}));
            t.apply(Input::Event(SessionEvent::TurnEnded {
                outcome: TurnOutcome::Interrupted,
                cost_usd: None,
            }));
            let [(_, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(visual.status, Shown::Failed(VISUAL_UNFINISHED.into()));
            // A result arriving after that is still honoured.
            complete(&mut t, "v1", "ok", false);
            let [(_, visual)] = visuals(&t).try_into().unwrap();
            assert_eq!(visual.status, Shown::Shown);
        }

        #[test]
        fn other_tools_never_draft() {
            let mut t = Transcript::default();
            let update = t.apply(Input::Event(SessionEvent::ToolDraft {
                id: "b".into(),
                name: "Bash".into(),
                input: json!({"command": "ls"}),
            }));
            assert!(update.dirty.is_empty());
            assert!(t.blocks().is_empty());
        }
    }
}

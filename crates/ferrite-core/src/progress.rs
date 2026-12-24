//! Provider-reported work, shared by every semantic zoom. No inference,
//! timers or provider calls: this is a bounded projection of native events.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    Working,
    Thinking,
    Answering,
    Compacting,
    Retrying,
    Waiting,
}

impl Phase {
    /// The working line's word. Thinking and answering are both work: the
    /// line says `Working` for either, and names only the phases that are
    /// something else (compacting, retrying, waiting).
    pub fn label(self) -> &'static str {
        match self {
            Self::Working | Self::Thinking | Self::Answering => "Working",
            Self::Compacting => "Compacting context",
            Self::Retrying => "Retrying",
            Self::Waiting => "Waiting",
        }
    }
}

/// The waits a provider reports while a Decision stands (Codex's
/// `waitingOnApproval`, `waitingOnUserInput`): the Decision row is their
/// whole account, so they leave no notice in the transcript.
pub const APPROVAL_NEEDED: &str = "Approval needed";
pub const ANSWER_NEEDED: &str = "Answer needed";

/// Whether a wait is one of a standing Decision's (`APPROVAL_NEEDED`).
pub fn decision_wait(phase: Phase, detail: &str) -> bool {
    phase == Phase::Waiting && (detail == APPROVAL_NEEDED || detail == ANSWER_NEEDED)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlanStep {
    pub text: String,
    pub status: StepStatus,
}

/// One authoritative provider task, with a stable native identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTask {
    pub id: String,
    pub text: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TaskStatus {
    Working,
    Completed,
    Failed,
    Stopped,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressEvent {
    Phase {
        phase: Phase,
        detail: String,
    },
    Tool {
        id: String,
        message: String,
        elapsed_ms: Option<u64>,
    },
    Plan {
        steps: Vec<PlanStep>,
        explanation: String,
    },
    /// Step changes on the plan as it stands, as an older log holds them
    /// (Ferrite's retired `update_plan`).
    PlanSteps(Steps),
    /// The turn that moved the plan offered its next steps, as an older log
    /// holds it: its unfinished steps are done. What the agent itself last
    /// said is kept, so a later step change applies to that, not to the
    /// settling.
    PlanSettled,
    Task {
        id: String,
        subject: String,
        status: Option<StepStatus>,
        deleted: bool,
    },
    /// The provider's authoritative task list. It replaces the current plan.
    TasksSnapshot {
        tasks: Vec<PlanTask>,
    },
    /// A patch to one background task: an empty `label` or `detail`, or an
    /// `Unknown` status, leaves a known task's own as it was.
    Background {
        id: String,
        label: String,
        status: TaskStatus,
        detail: String,
    },
    /// One authoritative provider snapshot. It replaces the visible
    /// background set without inventing lifecycle events for its entries.
    BackgroundSnapshot {
        tasks: Vec<BackgroundTask>,
    },
    /// The provider compacted the context: the token counts it reported
    /// before and after, or why it failed (`transcript::Compaction`).
    Compacted(crate::transcript::Compacted),
}

/// Step changes by 1-based number, applied in this order: `done`, `start`,
/// then `advance`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Steps {
    pub done: Vec<usize>,
    pub start: Option<usize>,
    pub advance: bool,
}

impl Steps {
    /// Apply to a plan's statuses: `advance` completes the first step in
    /// progress, then starts the next pending step after it, or else the
    /// first pending one. Numbers past the plan's end change nothing.
    fn apply(&self, statuses: &mut [StepStatus]) {
        for &number in &self.done {
            if let Some(status) = number.checked_sub(1).and_then(|at| statuses.get_mut(at)) {
                *status = StepStatus::Completed;
            }
        }
        let start = self.start.and_then(|number| number.checked_sub(1));
        if let Some(status) = start.and_then(|at| statuses.get_mut(at)) {
            *status = StepStatus::InProgress;
        }
        if self.advance {
            let current = statuses
                .iter()
                .position(|status| *status == StepStatus::InProgress);
            if let Some(at) = current {
                statuses[at] = StepStatus::Completed;
            }
            let after = current.map_or(0, |at| at + 1);
            let next = statuses[after.min(statuses.len())..]
                .iter()
                .position(|status| *status == StepStatus::Pending)
                .map(|offset| after + offset)
                .or_else(|| {
                    statuses
                        .iter()
                        .position(|status| *status == StepStatus::Pending)
                });
            if let Some(at) = next {
                statuses[at] = StepStatus::InProgress;
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolProgress {
    pub message: String,
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub label: String,
    pub status: TaskStatus,
    pub detail: String,
}

/// Limits apply to the rendered projection, not the durable native event log.
const MAX_ENTRIES: usize = 128;
const MAX_TEXT: usize = 512;

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Progress {
    pub phase: Option<Phase>,
    pub detail: String,
    pub plan: Vec<PlanStep>,
    pub explanation: String,
    pub has_plan: bool,
    /// The plan as the agent left it before a `PlanSettled` marked it done.
    before_settling: Option<Vec<PlanStep>>,
    summary: String,
    tools: BTreeMap<String, ToolProgress>,
    latest_tool: Option<String>,
    task_ids: Vec<String>,
    tasks: Vec<BackgroundTask>,
}

impl Progress {
    pub fn apply(&mut self, event: &ProgressEvent) {
        match event {
            ProgressEvent::Phase { phase, detail } => {
                self.phase = Some(*phase);
                self.detail = one_line(detail, MAX_TEXT);
            }
            ProgressEvent::Tool {
                id,
                message,
                elapsed_ms,
            } => {
                if self.tools.len() < MAX_ENTRIES || self.tools.contains_key(id) {
                    self.latest_tool = Some(id.clone());
                    let tool = self.tools.entry(id.clone()).or_default();
                    if !message.is_empty() {
                        tool.message = one_line(message, MAX_TEXT);
                    }
                    if let Some(elapsed) = elapsed_ms {
                        tool.elapsed_ms = Some(tool.elapsed_ms.unwrap_or(0).max(*elapsed));
                    }
                }
                self.phase = Some(Phase::Working);
                self.detail.clear();
            }
            ProgressEvent::Plan { steps, explanation } => {
                self.has_plan = true;
                self.before_settling = None;
                self.task_ids.clear();
                self.plan = steps
                    .iter()
                    .take(MAX_ENTRIES)
                    .map(|step| PlanStep {
                        text: one_line(&step.text, MAX_TEXT),
                        status: step.status,
                    })
                    .collect();
                self.explanation = one_line(explanation, MAX_TEXT);
            }
            ProgressEvent::PlanSteps(steps) => {
                // A native task list is the CLI's, not a step change's to move.
                if !self.task_ids.is_empty() {
                    return;
                }
                if let Some(before) = self.before_settling.take() {
                    self.plan = before;
                }
                let mut statuses: Vec<_> = self.plan.iter().map(|step| step.status).collect();
                steps.apply(&mut statuses);
                for (step, status) in self.plan.iter_mut().zip(statuses) {
                    step.status = status;
                }
            }
            ProgressEvent::PlanSettled => {
                let unfinished = self
                    .plan
                    .iter()
                    .any(|step| step.status != StepStatus::Completed);
                if self.task_ids.is_empty() && unfinished && self.before_settling.is_none() {
                    self.before_settling = Some(self.plan.clone());
                    for step in &mut self.plan {
                        step.status = StepStatus::Completed;
                    }
                }
            }
            ProgressEvent::Task {
                id,
                subject,
                status,
                deleted,
            } => {
                self.has_plan = true;
                self.before_settling = None;
                if let Some(at) = self.task_ids.iter().position(|key| key == id) {
                    if *deleted {
                        self.task_ids.remove(at);
                        self.plan.remove(at);
                    } else {
                        if !subject.is_empty() {
                            self.plan[at].text = one_line(subject, MAX_TEXT);
                        }
                        if let Some(status) = status {
                            self.plan[at].status = *status;
                        }
                    }
                } else if !deleted && !subject.is_empty() && self.plan.len() < MAX_ENTRIES {
                    // The first native task receipt supersedes any plan snapshot.
                    if self.task_ids.is_empty() {
                        self.plan.clear();
                    }
                    self.task_ids.push(id.clone());
                    self.plan.push(PlanStep {
                        text: one_line(subject, MAX_TEXT),
                        status: status.unwrap_or(StepStatus::Pending),
                    });
                }
            }
            ProgressEvent::TasksSnapshot { tasks } => {
                self.has_plan = true;
                self.before_settling = None;
                self.task_ids = tasks
                    .iter()
                    .take(MAX_ENTRIES)
                    .map(|task| task.id.clone())
                    .collect();
                self.plan = tasks
                    .iter()
                    .take(MAX_ENTRIES)
                    .map(|task| PlanStep {
                        text: one_line(&task.text, MAX_TEXT),
                        status: task.status,
                    })
                    .collect();
            }
            ProgressEvent::Background {
                id,
                label,
                status,
                detail,
            } => {
                // An event is a patch: what it leaves empty, or `Unknown`, it
                // says nothing about, and the task keeps what it had.
                if let Some(task) = self.tasks.iter_mut().find(|task| task.id == *id) {
                    if !label.is_empty() {
                        task.label = one_line(label, MAX_TEXT);
                    }
                    if !detail.is_empty() {
                        task.detail = one_line(detail, MAX_TEXT);
                    }
                    if *status != TaskStatus::Unknown {
                        task.status = *status;
                    }
                } else {
                    if self.tasks.len() == MAX_ENTRIES {
                        // Retire settled history first; never evict a live task
                        // to make room for another settled notification.
                        if let Some(at) = self
                            .tasks
                            .iter()
                            .position(|task| task.status != TaskStatus::Working)
                        {
                            self.tasks.remove(at);
                        } else {
                            return;
                        }
                    }
                    self.tasks.push(BackgroundTask {
                        id: id.clone(),
                        label: one_line(label, MAX_TEXT),
                        status: *status,
                        detail: one_line(detail, MAX_TEXT),
                    });
                }
            }
            ProgressEvent::BackgroundSnapshot { tasks } => {
                self.tasks = tasks
                    .iter()
                    .take(MAX_ENTRIES)
                    .map(|task| BackgroundTask {
                        id: task.id.clone(),
                        label: one_line(&task.label, MAX_TEXT),
                        status: task.status,
                        detail: one_line(&task.detail, MAX_TEXT),
                    })
                    .collect();
            }
            // History, not live state: the transcript keeps it.
            ProgressEvent::Compacted(_) => {}
        }
    }

    /// Native summary text, shortened for the always-visible status line.
    /// Markdown emphasis is presentation, not part of the heading's words.
    pub fn summary(&mut self, text: &str) {
        self.summary = headline(text);
    }

    /// Raw thinking (Claude's) as the live status: only a heading it bolds
    /// (`**Planning the fix**`, as Codex's summaries do). Its first sentence
    /// is the model talking to itself, not a status, so without a heading
    /// the line keeps the turn's verb (`Reticulating…`).
    pub fn thinking(&mut self, text: &str) {
        self.thought_heading(bold_heading(text));
    }

    /// `thinking` for a thought whose heading was read as it streamed
    /// (`HeadingScan`).
    pub(crate) fn thought_heading(&mut self, heading: Option<String>) {
        self.summary = heading.unwrap_or_default();
    }
    pub fn caption(&self) -> Option<String> {
        let phase = self.phase?;
        if matches!(phase, Phase::Retrying | Phase::Compacting | Phase::Waiting) {
            return Some(if self.detail.is_empty() {
                phase.label().into()
            } else {
                format!("{} · {}", phase.label(), self.detail)
            });
        }
        if !self.summary.is_empty() {
            return Some(self.summary.clone());
        }
        if !self.detail.is_empty() {
            return Some(self.detail.clone());
        }
        self.latest_tool()
            .filter(|tool| !tool.message.is_empty())
            .map(|tool| tool.message.clone())
            .or_else(|| Some(phase.label().into()))
    }

    pub fn phase(&mut self, phase: Phase) {
        self.phase = Some(phase);
        self.detail.clear();
    }

    pub fn finish_tool(&mut self, id: &str) {
        self.tools.remove(id);
        if self.latest_tool.as_deref() == Some(id) {
            self.latest_tool = None;
        }
    }
    pub fn latest_tool(&self) -> Option<&ToolProgress> {
        self.latest_tool.as_ref().and_then(|id| self.tools.get(id))
    }
    pub fn tool(&self, id: &str) -> Option<&ToolProgress> {
        self.tools.get(id)
    }
    pub fn background(&self) -> &[BackgroundTask] {
        &self.tasks
    }
    pub fn working_background(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Working)
            .count()
    }
    pub fn current_step(&self) -> Option<&str> {
        self.plan
            .iter()
            .find(|step| step.status == StepStatus::InProgress)
            .or_else(|| {
                self.plan
                    .iter()
                    .find(|step| step.status == StepStatus::Pending)
            })
            .map(|step| step.text.as_str())
    }
    pub fn end_turn(&mut self) {
        self.phase = None;
        self.detail.clear();
        self.summary.clear();
        self.tools.clear();
        self.latest_tool = None;
        // Background work may outlive Main. Only explicit native task facts
        // or losing the owning Session retires its live indication.
    }
    pub fn disconnected(&mut self) {
        self.end_turn();
        for task in &mut self.tasks {
            if task.status == TaskStatus::Working {
                task.status = TaskStatus::Unknown;
            }
        }
    }
}

/// An elapsed time in compact units, the way the turn stamp and the working
/// line print it: `0.3s`, `8.2s`, `42s`, `2m14s`. It never reads `0.0s`: a
/// blip rounds up to the first tenth.
pub fn duration_label(elapsed: std::time::Duration) -> String {
    let secs = elapsed.as_secs_f64().max(0.1);
    if secs < 10.0 {
        format!("{secs:.1}s")
    } else if secs < 60.0 {
        format!("{}s", secs as u64)
    } else if secs < 3600.0 {
        let whole = secs as u64;
        format!("{}m{:02}s", whole / 60, whole % 60)
    } else {
        let whole = secs as u64;
        format!("{}h{:02}m", whole / 3600, whole % 3600 / 60)
    }
}

/// The local wall clock as a turn's end stamps it (`7:41 pm`): the window's
/// bottom bar reads it. Through `clock`, so a fixture freezes it.
pub fn clock_label() -> String {
    crate::clock::now_label()
}

/// A token count the way Claude Code prints it: `620`, `1.8k`, `3.2k`,
/// `12k` (one decimal under ten thousand, whole thousands from there).
pub fn token_label(tokens: u64) -> String {
    if tokens >= 9_950 {
        format!("{}k", tokens.max(10_000) / 1000)
    } else if tokens >= 1000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

/// The working line's caption while the model thinks or writes with no
/// call running and no heading of its own (a running call speaks in its
/// own words): a Claude-Code-style verb, picked once per turn
/// (`spinner_verb`).
pub const SPINNER_VERBS: &[&str] = &[
    "Reticulating",
    "Instrumenting",
    "Pondering",
    "Percolating",
    "Simmering",
    "Tinkering",
    "Untangling",
    "Calibrating",
    "Assembling",
    "Composing",
    "Distilling",
    "Forging",
    "Honing",
    "Mulling",
    "Noodling",
    "Spelunking",
    "Synthesizing",
    "Whittling",
    "Brewing",
    "Cogitating",
];

/// The verb a turn's working line wears (`Reticulating…`): chosen from
/// `SPINNER_VERBS` by the Thread and the turn's ordinal, so it holds still
/// for the whole turn and differs from one turn to the next.
pub fn spinner_verb(thread: u64, turn: usize) -> &'static str {
    let mut hash = thread
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add((turn as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    hash ^= hash >> 31;
    SPINNER_VERBS[(hash % SPINNER_VERBS.len() as u64) as usize]
}

/// A settled call shows its time only from two seconds up (the prototype's
/// `Bash(…) 2s`, and no time on a one-second `Read`); anything quicker is
/// noise on every row.
pub const DURATION_MIN_MS: u128 = 2_000;

/// A live counter's reading, ticked at 1Hz (T3's `Working for` timer):
/// whole seconds, floored, so it never runs ahead of the clock — `0s` …
/// `59s`, then its parts spaced with the zero ones dropped (`1m 4s`, `5m`,
/// `1h 5s`, `3h 11m 16s`). A frozen fact keeps its tenths
/// (`duration_label`).
pub fn live_seconds(elapsed: std::time::Duration) -> String {
    clock_parts(elapsed.as_secs())
}

/// Whole seconds as `Xh Ym Zs`, zero parts dropped, single spaces between.
fn clock_parts(whole: u64) -> String {
    if whole < 60 {
        return format!("{whole}s");
    }
    let parts = [(whole / 3600, 'h'), (whole % 3600 / 60, 'm'), (whole % 60, 's')];
    parts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count}{unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A settled turn's span, as the look's fold prints it (`Worked for 6m
/// 42s`, `You stopped after 3s`): `340ms` under a second (never `0ms` for
/// a real one), then whole seconds — rounded before the unit is chosen, so
/// 59.5s reads `1m`, never `60s` — as `4s`, `24m 55s`, `5m`, `1h 2m`.
/// Nonsense (negative, not finite) reads `0ms`.
pub fn format_duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0. {
        return "0ms".into();
    }
    if ms < 1_000. {
        return format!("{}ms", ms.round().max(1.));
    }
    clock_parts((ms / 1_000.).round() as u64)
}

/// A settled span, printed once the work is over: `<1s` for anything under
/// a second (never `0s`, which reads as nothing happened), whole seconds
/// under a minute (`3s`), then minutes and seconds apart — `3m 12s` — the
/// way a turn's stamp reads (a live counter keeps `1m04s`).
pub fn settled_duration_label(elapsed: std::time::Duration) -> String {
    let whole = elapsed.as_secs();
    if elapsed < std::time::Duration::from_secs(1) {
        "<1s".to_string()
    } else if whole < 60 {
        format!("{whole}s")
    } else if whole < 3600 {
        format!("{}m {}s", whole / 60, whole % 60)
    } else {
        format!("{}h {}m", whole / 3600, whole % 3600 / 60)
    }
}

/// A live counter coarsened for a Pane that does not hold the keyboard:
/// whole minutes from a minute up (`1m`), whole seconds under (`8s`).
pub fn coarse_seconds(elapsed: std::time::Duration) -> String {
    let whole = elapsed.as_secs();
    if whole < 60 {
        format!("{whole}s")
    } else if whole < 3600 {
        format!("{}m", whole / 60)
    } else {
        format!("{}h{:02}m", whole / 3600, whole % 3600 / 60)
    }
}

/// The bound on a one-line row's text: wider than any row can show, so a
/// row cuts its line by width (an ellipsis at its edge) and this only caps
/// what a pathological line costs to shape. Never a display length.
pub const ROW_CHARS: usize = 256;

/// A status line is one readable line. Bound Unicode by characters, and
/// remove control characters. ANSI CSI/OSC escapes are discarded too.
pub fn one_line(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let clean = strip_ansi(text);
    for word in clean.split_whitespace() {
        if !out.is_empty() {
            if count == max {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
        }
        for c in word.chars().filter(|c| !c.is_control()) {
            if count == max {
                out.push('…');
                return out;
            }
            out.push(c);
            count += 1;
        }
    }
    out
}

/// Only a provider-authored first paragraph/heading is used. No summarizer.
pub fn headline(text: &str) -> String {
    // Codex's CLI uses the first complete bold heading as its live status.
    if let Some(heading) = bold_heading(text) {
        return heading;
    }
    let text = text.trim_start().trim_start_matches('#').trim_start();
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    one_line(line.trim_matches(|c| matches!(c, '*' | '_' | '`')), 160)
}

/// The first complete bold heading in `text` (`**Instrumenting**`).
fn bold_heading(text: &str) -> Option<String> {
    let (_, rest) = text.split_once("**")?;
    let (heading, _) = rest.split_once("**")?;
    (!heading.trim().is_empty()).then(|| one_line(heading, 160))
}

/// `bold_heading` over a text that only grows, as a thought streams: each
/// read covers what was appended since the last, so a thought of n deltas
/// costs its length once, not n times. Once both marks have arrived the
/// heading can no longer change.
#[derive(Debug, Clone, Default)]
pub(crate) struct HeadingScan {
    /// Bytes searched so far; a mark may straddle the last of them.
    read: usize,
    /// Where the heading begins, once its opening mark has arrived.
    open: Option<usize>,
    /// The answer, once the closing mark has arrived.
    found: Option<Option<String>>,
}

impl HeadingScan {
    /// The first complete bold heading in `text`, which extends the text
    /// this scan last read.
    pub(crate) fn read(&mut self, text: &str) -> Option<String> {
        loop {
            if let Some(found) = &self.found {
                return found.clone();
            }
            let mut from = self.read.saturating_sub(1).max(self.open.unwrap_or(0));
            while !text.is_char_boundary(from) {
                from -= 1;
            }
            let Some(at) = text[from..].find("**").map(|at| from + at) else {
                self.read = text.len();
                return None;
            };
            match self.open {
                None => {
                    self.open = Some(at + 2);
                    self.read = at + 2;
                }
                Some(open) => {
                    let heading = &text[open..at];
                    self.found = Some((!heading.trim().is_empty()).then(|| one_line(heading, 160)));
                }
            }
        }
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(1024));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next() == Some('\\')) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

impl ProgressEvent {
    pub(crate) fn retained_bytes(&self) -> usize {
        match self {
            Self::Phase { detail, .. } => detail.len(),
            Self::Tool { id, message, .. } => id.len() + message.len(),
            Self::Plan { steps, explanation } => {
                explanation.len() + steps.iter().map(|step| step.text.len() + 16).sum::<usize>()
            }
            Self::PlanSteps(steps) => steps.done.len() * 8,
            Self::PlanSettled => 0,
            Self::Task { id, subject, .. } => id.len() + subject.len(),
            Self::TasksSnapshot { tasks } => tasks
                .iter()
                .map(|task| task.id.len() + task.text.len() + 16)
                .sum(),
            Self::Background {
                id, label, detail, ..
            } => id.len() + label.len() + detail.len(),
            Self::BackgroundSnapshot { tasks } => tasks
                .iter()
                .map(|task| task.id.len() + task.label.len() + task.detail.len() + 16)
                .sum(),
            Self::Compacted(report) => report.failure.as_ref().map_or(16, |f| f.len() + 16),
        }
        .saturating_add(64)
    }
}

#[cfg(test)]
mod duration_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn durations_read_in_compact_units() {
        assert_eq!(duration_label(Duration::from_millis(340)), "0.3s");
        assert_eq!(duration_label(Duration::from_millis(8_200)), "8.2s");
        assert_eq!(duration_label(Duration::from_secs(42)), "42s");
        assert_eq!(duration_label(Duration::from_secs(134)), "2m14s");
    }

    /// The working line says `Working` for thinking and answering alike,
    /// and names only the phases that are something else.
    #[test]
    fn a_heading_scan_reads_a_growing_text_as_the_whole_text_reads() {
        const PIECES: &[&str] = &["*", "**", "***", " ", "word", "界", "\n", "Plan", "  "];
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % n
        };
        for _ in 0..2000 {
            let mut scan = HeadingScan::default();
            let mut text = String::new();
            for _ in 0..next(12) {
                for _ in 0..1 + next(3) {
                    text.push_str(PIECES[next(PIECES.len())]);
                }
                assert_eq!(scan.read(&text), bold_heading(&text), "{text:?}");
            }
        }
    }

    #[test]
    fn thinking_and_answering_read_as_working() {
        assert_eq!(Phase::Thinking.label(), "Working");
        assert_eq!(Phase::Answering.label(), "Working");
        assert_eq!(Phase::Working.label(), "Working");
        assert_eq!(Phase::Compacting.label(), "Compacting context");
        assert_eq!(Phase::Retrying.label(), "Retrying");
        assert_eq!(Phase::Waiting.label(), "Waiting");
    }

    #[test]
    fn a_live_counter_floors_to_whole_seconds() {
        assert_eq!(live_seconds(Duration::from_millis(340)), "0s");
        assert_eq!(live_seconds(Duration::from_millis(1_600)), "1s");
        assert_eq!(live_seconds(Duration::from_millis(8_200)), "8s");
        assert_eq!(live_seconds(Duration::from_millis(9_900)), "9s");
        assert_eq!(live_seconds(Duration::from_millis(59_999)), "59s");
        assert_eq!(live_seconds(Duration::from_secs(64)), "1m 4s");
        assert_eq!(live_seconds(Duration::from_secs(134)), "2m 14s");
        assert_eq!(live_seconds(Duration::from_secs(684)), "11m 24s");
        assert_eq!(live_seconds(Duration::from_secs(300)), "5m");
        assert_eq!(live_seconds(Duration::from_secs(3_720)), "1h 2m");
        assert_eq!(live_seconds(Duration::from_secs(3_605)), "1h 5s");
        assert_eq!(live_seconds(Duration::from_secs(11_476)), "3h 11m 16s");
    }

    /// ms under a second, then whole seconds rounded before the unit is
    /// chosen, zero parts dropped.
    #[test]
    fn a_settled_turn_reads_in_whole_seconds() {
        for (ms, label) in [
            (-5., "0ms"),
            (f64::NAN, "0ms"),
            (0.2, "1ms"),
            (340., "340ms"),
            (2_000., "2s"),
            (4_100., "4s"),
            (1_900., "2s"),
            (9_960., "10s"),
            (59_000., "59s"),
            (59_500., "1m"),
            (60_000., "1m"),
            (1_495_000., "24m 55s"),
            (3_720_000., "1h 2m"),
            (3_605_000., "1h 5s"),
        ] {
            assert_eq!(format_duration(ms), label, "{ms}");
        }
    }

    #[test]
    fn a_settled_span_never_reads_zero() {
        assert_eq!(settled_duration_label(Duration::ZERO), "<1s");
        assert_eq!(settled_duration_label(Duration::from_millis(200)), "<1s");
        assert_eq!(settled_duration_label(Duration::from_millis(300)), "<1s");
        assert_eq!(settled_duration_label(Duration::from_millis(999)), "<1s");
        assert_eq!(settled_duration_label(Duration::from_secs(1)), "1s");
        assert_eq!(settled_duration_label(Duration::from_millis(3_800)), "3s");
        assert_eq!(settled_duration_label(Duration::from_secs(64)), "1m 4s");
        assert_eq!(settled_duration_label(Duration::from_secs(192)), "3m 12s");
    }

    #[test]
    fn an_unfocused_counter_coarsens_past_a_minute() {
        assert_eq!(coarse_seconds(Duration::from_secs(8)), "8s");
        assert_eq!(coarse_seconds(Duration::from_secs(75)), "1m");
        assert_eq!(live_seconds(Duration::from_secs(75)), "1m 15s");
    }

    #[test]
    fn token_counts_read_compactly() {
        assert_eq!(token_label(620), "620");
        assert_eq!(token_label(1_800), "1.8k");
        assert_eq!(token_label(3_200), "3.2k");
        assert_eq!(token_label(1_100), "1.1k");
        assert_eq!(token_label(4_100), "4.1k");
        assert_eq!(token_label(9_960), "10k");
        assert_eq!(token_label(12_400), "12k");
    }

    #[test]
    fn a_turn_keeps_one_spinner_verb() {
        let first = spinner_verb(7, 1);
        assert_eq!(spinner_verb(7, 1), first);
        assert!(SPINNER_VERBS.contains(&first));
        let verbs: std::collections::BTreeSet<_> =
            (0..12).map(|turn| spinner_verb(7, turn)).collect();
        assert!(verbs.len() > 1, "turns vary their verb");
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    use StepStatus::*;

    /// The plan's statuses after `events`, from a plan of `statuses`.
    fn after(statuses: &[StepStatus], events: &[ProgressEvent]) -> Vec<StepStatus> {
        let mut progress = Progress::default();
        progress.apply(&ProgressEvent::Plan {
            steps: statuses
                .iter()
                .map(|&status| PlanStep {
                    text: "step".into(),
                    status,
                })
                .collect(),
            explanation: String::new(),
        });
        for event in events {
            progress.apply(event);
        }
        progress.plan.iter().map(|step| step.status).collect()
    }

    fn steps(done: &[usize], start: Option<usize>, advance: bool) -> ProgressEvent {
        ProgressEvent::PlanSteps(Steps {
            done: done.to_vec(),
            start,
            advance,
        })
    }

    #[test]
    fn advance_completes_the_current_step_and_starts_the_next() {
        let advance = [steps(&[], None, true)];
        assert_eq!(
            after(&[Completed, InProgress, Pending, Pending], &advance),
            [Completed, Completed, InProgress, Pending]
        );
        // Nothing in progress: the first pending step starts.
        assert_eq!(
            after(&[Pending, Completed, Pending], &advance),
            [InProgress, Completed, Pending]
        );
        // Nothing pending after the current step: wrap to the first.
        assert_eq!(
            after(&[Pending, InProgress], &advance),
            [InProgress, Completed]
        );
    }

    #[test]
    fn done_and_start_set_steps_by_number() {
        assert_eq!(
            after(&[InProgress, Pending, Pending], &[steps(&[1], Some(3), false)]),
            [Completed, Pending, InProgress]
        );
        // A number past the plan is no change.
        assert_eq!(
            after(&[InProgress, Pending], &[steps(&[9], None, false)]),
            [InProgress, Pending]
        );
    }

    /// Settling completes the plan; a step change after it applies to the
    /// plan as the agent left it, not as the settling marked it.
    #[test]
    fn a_step_change_after_settling_applies_to_the_plan_as_left() {
        assert_eq!(
            after(&[InProgress, Pending], &[ProgressEvent::PlanSettled]),
            [Completed, Completed]
        );
        assert_eq!(
            after(
                &[InProgress, Pending],
                &[ProgressEvent::PlanSettled, steps(&[], None, true)]
            ),
            [Completed, InProgress]
        );
    }
}
